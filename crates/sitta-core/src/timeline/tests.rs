use super::*;

fn project() -> (tempfile::TempDir, Store, Task) {
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    let mut store = Store::open(&root.path().join("tasks.sqlite")).unwrap();
    let task = store
        .create_task("Inspect the actual task history", &workspace)
        .unwrap();
    (root, store, task)
}
#[test]
fn replay_cursor_survives_reopen_and_does_not_skip_new_commits() {
    let (root, mut store, task) = project();
    let first = store.timeline(task.id, None, 1).unwrap();
    assert_eq!(first.entries.len(), 1);
    assert_eq!(first.entries[0].kind, TimelineKind::Task);
    let reader = TimelineReader::open(&root.path().join("tasks.sqlite")).unwrap();
    let tx = store.db.transaction().unwrap();
    append(&tx, task.id, entry(TimelineKind::Waiting, "First question")).unwrap();
    tx.commit().unwrap();
    let second = reader.page(task.id, Some(&first.cursor), 1).unwrap();
    assert_eq!(second.entries[0].text, "First question");
    drop(store);
    let mut store = Store::open(&root.path().join("tasks.sqlite")).unwrap();
    let tx = store.db.transaction().unwrap();
    append(&tx, task.id, entry(TimelineKind::Result, "Saved result")).unwrap();
    tx.commit().unwrap();
    let third = reader.page(task.id, Some(&second.cursor), 10).unwrap();
    assert_eq!(third.entries.len(), 1);
    assert_eq!(third.entries[0].seq, second.cursor.seq + 1);
    assert!(reader
        .page(task.id, Some(&third.cursor), 10)
        .unwrap()
        .entries
        .is_empty());
    let other = store.create_task("another task", &task.workspace).unwrap();
    assert!(reader.page(other.id, Some(&third.cursor), 10).is_err());
    let mut forged = third.cursor;
    forged.journal = "another database".into();
    assert!(reader.page(task.id, Some(&forged), 10).is_err());
}
#[test]
fn history_survives_past_the_former_retention_limit() {
    let (_root, mut store, task) = project();
    let initial = store.timeline(task.id, None, 10).unwrap();
    let tx = store.db.transaction().unwrap();
    for n in 0..2058 {
        append(
            &tx,
            task.id,
            entry(TimelineKind::Explanation, format!("part {n}")),
        )
        .unwrap();
    }
    tx.commit().unwrap();
    let count: i64 = store
        .db
        .query_row(
            "SELECT count(*) FROM timeline_entries WHERE task_id=?1",
            [task.id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(count, 2059);
    let first = store.timeline(task.id, Some(&initial.cursor), 17).unwrap();
    assert_eq!(first.omitted_through, None);
    assert_eq!(first.entries[0].seq, 2);
    assert!(first.has_more);
    let mut cursor = first.cursor;
    let mut total = first.entries.len();
    loop {
        let page = store.timeline(task.id, Some(&cursor), 200).unwrap();
        assert!(page.omitted_through.is_none());
        total += page.entries.len();
        cursor = page.cursor;
        if !page.has_more {
            break;
        }
    }
    assert_eq!(total, 2058);
    let tx = store.db.transaction().unwrap();
    append(&tx, task.id, entry(TimelineKind::Task, "after retention")).unwrap();
    tx.commit().unwrap();
    let next = store.timeline(task.id, Some(&cursor), 10).unwrap();
    assert_eq!(next.entries[0].seq, cursor.seq + 1);
}
#[test]
fn journal_failure_rolls_back_the_state_change_and_its_cursor() {
    let (_root, mut store, task) = project();
    let before = store.timeline(task.id, None, 10).unwrap();
    store.db.execute_batch("CREATE TRIGGER fail_timeline BEFORE INSERT ON timeline_entries BEGIN SELECT RAISE(FAIL,'injected journal failure'); END;").unwrap();
    assert!(store
        .create_task("must roll back", &task.workspace)
        .is_err());
    assert_eq!(
        store
            .db
            .query_row("SELECT count(*) FROM tasks", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        1
    );
    assert_eq!(
        store.timeline(task.id, None, 10).unwrap().cursor,
        before.cursor
    );
    store
        .db
        .execute_batch("DROP TRIGGER fail_timeline")
        .unwrap();
    assert_eq!(
        store
            .create_task("next valid task", &task.workspace)
            .unwrap()
            .id,
        task.id + 1
    );
}
#[test]
fn readers_cannot_modify_tasks_and_old_tasks_show_missing_history() {
    let (root, store, task) = project();
    let path = root.path().join("tasks.sqlite");
    let reader = TimelineReader::open(&path).unwrap();
    assert!(reader
        .db
        .execute("UPDATE tasks SET request='changed'", [])
        .is_err());
    assert!(TimelineReader::open(&root.path().join("absent.sqlite")).is_err());
    assert!(!root.path().join("absent.sqlite").exists());
    drop(reader);
    store.db.execute_batch("DROP TABLE IF EXISTS task_model_changes; DROP TABLE IF EXISTS task_limits; DROP TABLE IF EXISTS team_roles; DROP TABLE IF EXISTS role_revisions; DROP TABLE IF EXISTS roles; DROP TABLE task_trash; DROP TRIGGER task_sequence_insert; DROP TABLE task_sequence; DROP TABLE timeline_entries;DROP TABLE timeline_heads;DROP TABLE timeline_meta; DROP TABLE user_messages; DROP TABLE publications;DROP TABLE IF EXISTS workspace_files; DROP TABLE IF EXISTS workspace_texts; DROP TABLE IF EXISTS workspace_baselines; PRAGMA user_version=13;").unwrap();
    drop(store);
    assert!(TimelineReader::open(&path).is_err());
    let store = Store::open(&path).unwrap();
    let page = store.timeline(task.id, None, 10).unwrap();
    assert!(page.prior_history_unavailable);
    assert!(page.entries.is_empty());
    assert_eq!(page.task.request, task.request);
}
#[test]
fn bounded_utf8_records_and_invalid_page_requests() {
    let (_root, mut store, task) = project();
    let mut e = entry(TimelineKind::Explanation, "한".repeat(TEXT_LIMIT));
    e.detail = "é".repeat(DETAIL_LIMIT);
    let tx = store.db.transaction().unwrap();
    append(&tx, task.id, e).unwrap();
    tx.commit().unwrap();
    let page = store.timeline(task.id, None, 10).unwrap();
    let e = page.entries.last().unwrap();
    assert!(e.truncated);
    assert!(e.text.len() <= TEXT_LIMIT);
    assert!(e.detail.len() <= DETAIL_LIMIT);
    assert!(store.timeline(task.id, None, 0).is_err());
    assert!(store.timeline(task.id, None, 201).is_err());
    let mut cursor = page.cursor;
    cursor.seq += 1;
    assert!(store.timeline(task.id, Some(&cursor), 10).is_err());
}
#[cfg(target_os = "macos")]
#[test]
fn unfinished_capture_remains_visible_after_reopen() {
    let (root, mut store, task) = project();
    store.begin_timeline_turn(task.id).unwrap();
    drop(store);
    let mut store = Store::open(&root.path().join("tasks.sqlite")).unwrap();
    assert!(
        store
            .timeline(task.id, None, 10)
            .unwrap()
            .capture_unfinished
    );
    store.begin_timeline_turn(task.id).unwrap();
    store.end_timeline_turn(task.id).unwrap();
    let page = store.timeline(task.id, None, 10).unwrap();
    assert!(!page.capture_unfinished);
    assert!(page.entries.iter().any(|e| e.kind == TimelineKind::Gap));
}
#[cfg(target_os = "macos")]
#[test]
fn stream_chunks_are_batched_without_losing_utf8_at_chunk_boundaries() {
    use crate::orchestration::{Activity, ProviderEvent};
    let (_root, mut store, task) = project();
    // No provider process is needed to exercise presentation transport.
    let attempt = observed_attempt(task.id);
    let before = store.timeline(task.id, None, 10).unwrap().cursor;
    store.capture.since = std::time::Instant::now() + Duration::from_secs(60);
    for _ in 0..100 {
        let event = crate::codex::CodexEvent::Content(crate::content::ContentEvent::new(
            "turn",
            "summary",
            crate::content::ContentKind::Thinking,
            crate::content::ContentOperation::Append,
            "한",
        ));
        store
            .capture_activity(&Activity::Provider {
                attempt: &attempt,
                event: ProviderEvent::Codex(&event),
            })
            .unwrap();
    }
    assert!(store
        .timeline(task.id, Some(&before), 10)
        .unwrap()
        .entries
        .is_empty());
    let text = "한".repeat(6000);
    let event = crate::codex::CodexEvent::Content(crate::content::ContentEvent::new(
        "turn",
        "summary",
        crate::content::ContentKind::Thinking,
        crate::content::ContentOperation::Append,
        text.clone(),
    ));
    store
        .capture_activity(&Activity::Provider {
            attempt: &attempt,
            event: ProviderEvent::Codex(&event),
        })
        .unwrap();
    store.flush_timeline().unwrap();
    let page = store.timeline(task.id, Some(&before), 10).unwrap();
    assert!(page.entries.len() < 10);
    assert!(page.entries.iter().all(|e| !e.truncated));
    assert_eq!(
        page.entries
            .iter()
            .map(|e| e.text.as_str())
            .collect::<String>(),
        format!("{}{text}", "한".repeat(100))
    );
}

#[cfg(target_os = "macos")]
#[test]
fn streamed_output_storage_and_replay_bytes_grow_with_new_text() {
    use crate::content::{ContentEvent, ContentKind, ContentOperation, ContentStatus};
    use crate::orchestration::{Activity, ProviderEvent};

    fn measure(chunks: usize) -> (usize, usize) {
        let (root, mut store, task) = project();
        let attempt = observed_attempt(task.id);
        store.begin_timeline_turn(task.id).unwrap();
        let cursor = store.timeline(task.id, None, 200).unwrap().cursor;
        let chunk = "한🙂".repeat(16);
        for _ in 0..chunks {
            // Control the time boundary so this checks byte batching, not machine speed.
            store.capture.since = std::time::Instant::now() + Duration::from_secs(60);
            let event = crate::codex::CodexEvent::Content(ContentEvent::new(
                "turn",
                "output",
                ContentKind::Output,
                ContentOperation::Append,
                chunk.clone(),
            ));
            store
                .capture_activity(&Activity::Provider {
                    attempt: &attempt,
                    event: ProviderEvent::Codex(&event),
                })
                .unwrap();
        }
        store.end_timeline_turn(task.id).unwrap();
        let stored_bytes: i64 = store.db.query_row(
            "SELECT sum(length(CAST(data AS BLOB))) FROM timeline_entries WHERE task_id=?1 AND seq>?2",
            params![task.id, cursor.seq], |r| r.get(0),
        ).unwrap();
        drop(store);

        // A reader that was disconnected during the whole turn gets each byte
        // once, without intermediate cumulative snapshots or lost UTF-8 boundaries.
        let reader = TimelineReader::open(&root.path().join("tasks.sqlite")).unwrap();
        let page = reader.page(task.id, Some(&cursor), 200).unwrap();
        assert!(!page.has_more);
        assert!(!page.capture_unfinished);
        assert_eq!(
            page.entries
                .iter()
                .map(|e| e.text.as_str())
                .collect::<String>(),
            chunk.repeat(chunks)
        );
        assert!(page
            .entries
            .iter()
            .all(|e| !e.truncated && e.text.len() <= TEXT_LIMIT));
        assert!(page.entries.len() <= (chunks * chunk.len()).div_ceil(TEXT_LIMIT) + 2);
        let end = page.entries.last().unwrap().stream.as_ref().unwrap();
        assert_eq!(end.operation, ContentOperation::End);
        assert_eq!(end.status, ContentStatus::Interrupted);
        (
            stored_bytes.try_into().unwrap(),
            serde_json::to_vec(&page).unwrap().len(),
        )
    }

    let (small_store, small_wire) = measure(256);
    let (large_store, large_wire) = measure(512);
    for (small, large) in [(small_store, large_store), (small_wire, large_wire)] {
        assert!(large > small);
        assert!(large * 10 < small * 22, "{small} -> {large} bytes");
    }
}

#[cfg(target_os = "macos")]
fn observed_attempt(task_id: i64) -> Attempt {
    serde_json::from_value(serde_json::json!({"id":42,"task_id":task_id,"assignment":{"model":{"provider":"openai","account":"local","product":"codex","model":"fixture"},"role":"review","billing":"Subscription","writes_workspace":false},"reason":"test capture","started_ms":0,"ended_ms":null,"last_seq":0,"stop_requested":null,"outcome":null,"stop":null,"previous_attempt":null,"previous_seq":null,"input_checkpoint":null})).unwrap()
}
#[cfg(target_os = "macos")]
#[test]
fn snapshots_commit_atomically_and_unfinished_blocks_end_as_interrupted() {
    use crate::content::{ContentEvent, ContentKind, ContentOperation, ContentStatus};
    use crate::orchestration::{Activity, ProviderEvent};
    let (_root, mut store, task) = project();
    let attempt = observed_attempt(task.id);
    store.begin_timeline_turn(task.id).unwrap();
    let send = |store: &mut Store, operation, text: &str| {
        let event = crate::codex::CodexEvent::Content(ContentEvent::new(
            "turn-1",
            "thought",
            ContentKind::Thinking,
            operation,
            text,
        ));
        store.capture_activity(&Activity::Provider {
            attempt: &attempt,
            event: ProviderEvent::Codex(&event),
        })
    };
    send(&mut store, ContentOperation::Start, "").unwrap();
    send(&mut store, ContentOperation::Append, "streamed text").unwrap();
    store.flush_timeline().unwrap();
    let before = store.timeline(task.id, None, 200).unwrap().cursor;
    store.db.execute_batch(&format!("CREATE TRIGGER fail_snapshot BEFORE INSERT ON timeline_entries WHEN NEW.seq={} BEGIN SELECT RAISE(FAIL,'injected snapshot failure'); END;", before.seq + 2)).unwrap();
    let full = "한".repeat(7000);
    assert!(send(&mut store, ContentOperation::Replace, &full).is_err());
    assert_eq!(store.timeline(task.id, None, 200).unwrap().cursor, before);
    store
        .db
        .execute_batch("DROP TRIGGER fail_snapshot")
        .unwrap();
    send(&mut store, ContentOperation::Replace, &full).unwrap();
    let page = store.timeline(task.id, Some(&before), 200).unwrap();
    assert_eq!(
        page.entries
            .iter()
            .map(|e| e.text.as_str())
            .collect::<String>(),
        full
    );
    assert_eq!(
        page.entries[0].stream.as_ref().unwrap().operation,
        ContentOperation::Replace
    );
    assert_eq!(
        page.entries.last().unwrap().stream.as_ref().unwrap().status,
        ContentStatus::Complete
    );
    let long = "한🙂".repeat(12000);
    send(&mut store, ContentOperation::Replace, &long).unwrap();
    let clipped = store.timeline(task.id, Some(&page.cursor), 200).unwrap();
    let displayed: String = clipped.entries.iter().map(|e| e.text.as_str()).collect();
    assert!(displayed.len() <= 64 * 1024 && long.starts_with(&displayed));
    assert!(clipped.entries.iter().all(|e| e.truncated));
    send(&mut store, ContentOperation::Start, "").unwrap();
    send(
        &mut store,
        ContentOperation::Append,
        "unfinished next block",
    )
    .unwrap();
    store.end_timeline_turn(task.id).unwrap();
    let page = store.timeline(task.id, Some(&page.cursor), 200).unwrap();
    assert_eq!(
        page.entries.last().unwrap().stream.as_ref().unwrap().status,
        ContentStatus::Interrupted
    );
    assert!(!page.capture_unfinished);
}

#[cfg(target_os = "macos")]
#[test]
fn restarting_capture_persists_interruption_of_saved_streams() {
    use crate::content::{ContentEvent, ContentKind, ContentOperation, ContentStatus};
    use crate::orchestration::{Activity, ProviderEvent};
    let (root, mut store, task) = project();
    let attempt = observed_attempt(task.id);
    store.begin_timeline_turn(task.id).unwrap();
    let event = crate::codex::CodexEvent::Content(ContentEvent::new(
        "crashed-turn",
        "thought",
        ContentKind::Thinking,
        ContentOperation::Append,
        "saved prefix",
    ));
    store
        .capture_activity(&Activity::Provider {
            attempt: &attempt,
            event: ProviderEvent::Codex(&event),
        })
        .unwrap();
    store.flush_timeline().unwrap();
    let before = store.timeline(task.id, None, 200).unwrap().cursor;
    drop(store);
    let mut store = Store::open(&root.path().join("tasks.sqlite")).unwrap();
    // A failed recovery transaction must preserve the retryable old boundary.
    store.db.execute_batch("CREATE TRIGGER fail_gap BEFORE INSERT ON timeline_entries WHEN json_extract(NEW.data,'$.kind')='gap' BEGIN SELECT RAISE(FAIL,'injected gap failure'); END;").unwrap();
    assert!(store.begin_timeline_turn(task.id).is_err());
    assert_eq!(store.timeline(task.id, None, 200).unwrap().cursor, before);
    store.db.execute_batch("DROP TRIGGER fail_gap").unwrap();
    store.begin_timeline_turn(task.id).unwrap();
    let page = store.timeline(task.id, Some(&before), 200).unwrap();
    assert!(page.capture_unfinished);
    let end = page.entries[0].stream.as_ref().unwrap();
    assert_eq!(end.turn_id, "crashed-turn");
    assert_eq!(end.operation, ContentOperation::End);
    assert_eq!(end.status, ContentStatus::Interrupted);
    assert_eq!(page.entries[1].kind, TimelineKind::Gap);
    drop(store);
    let reader = TimelineReader::open(&root.path().join("tasks.sqlite")).unwrap();
    assert_eq!(
        reader.page(task.id, Some(&before), 200).unwrap().entries[0]
            .stream
            .as_ref()
            .unwrap()
            .status,
        ContentStatus::Interrupted
    );
}

#[test]
fn history_windows_page_back_without_loading_or_losing_newer_records() {
    let (root, mut store, task) = project();
    let tx = store.db.transaction().unwrap();
    for n in 0..350 {
        append(
            &tx,
            task.id,
            entry(TimelineKind::Explanation, format!("{n}")),
        )
        .unwrap();
    }
    tx.commit().unwrap();
    let reader = TimelineReader::open(&root.path().join("tasks.sqlite")).unwrap();
    let latest = reader.history(task.id, None, 100).unwrap();
    assert_eq!(latest.entries.first().unwrap().seq, 252);
    assert_eq!(latest.entries.last().unwrap().seq, 351);
    let older = reader.history(task.id, Some(252), 100).unwrap();
    assert_eq!(older.entries.first().unwrap().seq, 152);
    assert_eq!(older.entries.last().unwrap().seq, 251);
    assert_eq!(
        reader.history(task.id, Some(5), 100).unwrap().entries.len(),
        4
    );
    assert!(reader
        .history(task.id, Some(1), 100)
        .unwrap()
        .entries
        .is_empty());
    assert!(reader.history(task.id, Some(i64::MIN), 100).is_err());
    // Historical omissions remain honest and do not return entries after the boundary.
    store
        .db
        .execute(
            "DELETE FROM timeline_entries WHERE task_id=?1 AND seq<=200",
            [task.id],
        )
        .unwrap();
    store
        .db
        .execute(
            "UPDATE timeline_heads SET omitted=200 WHERE task_id=?1",
            [task.id],
        )
        .unwrap();
    let missing = reader.history(task.id, Some(100), 100).unwrap();
    assert!(missing.entries.is_empty());
    assert_eq!(missing.omitted_through, Some(200));
}
