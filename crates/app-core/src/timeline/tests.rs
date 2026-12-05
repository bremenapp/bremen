use super::*;
use crate::timeline::journal::DETAIL_LIMIT;
use crate::Effort;
use crate::ModelId;
use crate::Speed;
use crate::Task;
use crate::TaskModelChange;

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
    super::append(
        &tx,
        task.id,
        super::entry(TimelineKind::Waiting, "First question".into()),
    )
    .unwrap();
    tx.commit().unwrap();
    let second = reader.page(task.id, Some(&first.cursor), 1).unwrap();
    assert_eq!(second.entries[0].text, "First question");
    drop(store);
    let mut store = Store::open(&root.path().join("tasks.sqlite")).unwrap();
    let tx = store.db.transaction().unwrap();
    super::append(
        &tx,
        task.id,
        super::entry(TimelineKind::Result, "Saved result".into()),
    )
    .unwrap();
    tx.commit().unwrap();
    let third = reader.page(task.id, Some(&second.cursor), 10).unwrap();
    assert_eq!(third.entries.len(), 1);
    assert_eq!(third.entries[0].seq, second.cursor + 1);
    assert!(reader
        .page(task.id, Some(&third.cursor), 10)
        .unwrap()
        .entries
        .is_empty());
    let other = store.create_task("another task", &task.workspace).unwrap();
    assert!(reader.page(other.id, Some(&third.cursor), 10).is_err());
}
#[test]
fn history_survives_past_the_former_retention_limit() {
    let (_root, mut store, task) = project();
    let initial = store.timeline(task.id, None, 10).unwrap();
    let tx = store.db.transaction().unwrap();
    for n in 0..2058 {
        super::append(
            &tx,
            task.id,
            super::entry(TimelineKind::Explanation, format!("part {n}")),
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
    super::append(
        &tx,
        task.id,
        super::entry(TimelineKind::Task, "after retention".into()),
    )
    .unwrap();
    tx.commit().unwrap();
    let next = store.timeline(task.id, Some(&cursor), 10).unwrap();
    assert_eq!(next.entries[0].seq, cursor + 1);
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
fn readers_cannot_modify_tasks_and_reject_other_schemas() {
    let (root, store, _task) = project();
    let path = root.path().join("tasks.sqlite");
    let reader = TimelineReader::open(&path).unwrap();
    assert!(reader
        .db
        .execute("UPDATE tasks SET request='changed'", [])
        .is_err());
    assert!(TimelineReader::open(&root.path().join("absent.sqlite")).is_err());
    assert!(!root.path().join("absent.sqlite").exists());
    drop(reader);
    store
        .db
        .pragma_update(None, "user_version", crate::store::SCHEMA_VERSION + 1)
        .unwrap();
    drop(store);
    assert!(TimelineReader::open(&path).is_err());
    // A downgraded build sends the user to the newer one, never to deletion.
    let error = Store::open(&path).err().unwrap().to_string();
    assert!(error.starts_with("A newer version of Bremen saved this task store."));
    assert!(!error.contains("Delete"));
}
#[test]
fn bounded_utf8_records_and_invalid_page_requests() {
    let (_root, mut store, task) = project();
    let mut e = super::entry(TimelineKind::Explanation, "한".repeat(TEXT_LIMIT));
    e.detail = "é".repeat(DETAIL_LIMIT);
    let tx = store.db.transaction().unwrap();
    super::append(&tx, task.id, e).unwrap();
    tx.commit().unwrap();
    let page = store.timeline(task.id, None, 10).unwrap();
    let e = page.entries.last().unwrap();
    assert!(e.truncated);
    assert!(e.text.len() <= TEXT_LIMIT);
    assert!(e.detail.len() <= DETAIL_LIMIT);
    assert!(store.timeline(task.id, None, 0).is_err());
    assert!(store.timeline(task.id, None, 201).is_err());
    let mut cursor = page.cursor;
    cursor += 1;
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
    use crate::orchestration::Activity;
    let (_root, mut store, task) = project();
    // No provider process is needed to exercise presentation transport.
    let attempt = observed_attempt(task.id);
    let before = store.timeline(task.id, None, 10).unwrap().cursor;
    store.capture.since = std::time::Instant::now() + Duration::from_secs(60);
    for _ in 0..100 {
        let event = crate::providers::Event::content(crate::content::ContentEvent::new(
            "turn".into(),
            "summary".into(),
            crate::content::ContentKind::Thinking,
            crate::content::ContentOperation::Append,
            "한".into(),
        ));
        store
            .capture_activity(&Activity::Provider {
                attempt: &attempt,
                event: event.as_ref(),
            })
            .unwrap();
    }
    assert!(store
        .timeline(task.id, Some(&before), 10)
        .unwrap()
        .entries
        .is_empty());
    let text = "한".repeat(6000);
    let event = crate::providers::Event::content(crate::content::ContentEvent::new(
        "turn".into(),
        "summary".into(),
        crate::content::ContentKind::Thinking,
        crate::content::ContentOperation::Append,
        text.clone(),
    ));
    store
        .capture_activity(&Activity::Provider {
            attempt: &attempt,
            event: event.as_ref(),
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
    use crate::orchestration::Activity;

    fn measure(chunks: usize) -> (usize, usize) {
        let (root, mut store, task) = project();
        let attempt = observed_attempt(task.id);
        store.begin_timeline_turn(task.id).unwrap();
        let cursor = store.timeline(task.id, None, 200).unwrap().cursor;
        let chunk = "한🙂".repeat(16);
        for _ in 0..chunks {
            // Control the time boundary so this checks byte batching, not machine speed.
            store.capture.since = std::time::Instant::now() + Duration::from_secs(60);
            let event = crate::providers::Event::content(ContentEvent::new(
                "turn".into(),
                "output".into(),
                ContentKind::Output,
                ContentOperation::Append,
                chunk.clone(),
            ));
            store
                .capture_activity(&Activity::Provider {
                    attempt: &attempt,
                    event: event.as_ref(),
                })
                .unwrap();
        }
        store.end_timeline_turn(task.id).unwrap();
        let stored_bytes: i64 = store.db.query_row(
            "SELECT sum(length(CAST(data AS BLOB))) FROM timeline_entries WHERE task_id=?1 AND seq>?2",
            params![task.id, cursor], |r| r.get(0),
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
fn role_call_label_uses_the_tasks_saved_role_name() {
    let (_root, mut store, initial) = project();
    let saved = store.default_crew().unwrap();
    let mut config = saved.config;
    for role in &mut config.roles {
        role.definition = None;
    }
    config.roles[1].id = "specialist-id".into();
    config.roles[1].name = "Custom reviewer".into();
    let saved = store.update_crew(saved.reference, config).unwrap();
    let task = store
        .create_task_with_saved_crew("Review", &initial.workspace, Some(saved.reference.id))
        .unwrap();
    let mut config = saved.config;
    config.roles[1].name = "Renamed reviewer".into();
    for role in &mut config.roles {
        role.definition = None;
    }
    store.update_crew(saved.reference, config).unwrap();
    let attempt = observed_attempt(task.id);
    store
        .db
        .execute(
            "INSERT INTO attempts(id,task_id,data) VALUES(?1,?2,?3)",
            params![
                attempt.id,
                task.id,
                serde_json::to_string(&attempt).unwrap()
            ],
        )
        .unwrap();
    let request = crate::orchestration::ModelRequest {
        role: "specialist-id".into(),
        function: None,
        model: attempt.assignment.model.clone(),
        effort: Effort::ModelDefined,
        speed: Speed::Standard,
        purpose: Purpose::ReadOnly,
        instructions: "Inspect the changes".into(),
        reason: "Role tool".into(),
    };
    store
        .capture_activity(&crate::orchestration::Activity::RoleCall {
            parent: &attempt,
            request: &request,
        })
        .unwrap();
    let page = store.timeline(task.id, None, 100).unwrap();
    let call = page
        .entries
        .iter()
        .find(|e| matches!(e.payload, Some(TimelinePayload::RoleCall { .. })))
        .unwrap();
    assert_eq!(call.text, "Custom reviewer");
    // The instructions stay with the call in the workflow, not in the timeline.
    assert!(matches!(
        call.payload,
        Some(TimelinePayload::RoleCall {
            purpose: Purpose::ReadOnly
        })
    ));
    assert!(call.detail.is_empty() && !call.truncated);
}
#[cfg(target_os = "macos")]
#[test]
fn snapshots_commit_atomically_and_unfinished_blocks_end_as_interrupted() {
    use crate::content::{ContentEvent, ContentKind, ContentOperation, ContentStatus};
    use crate::orchestration::Activity;
    let (_root, mut store, task) = project();
    let attempt = observed_attempt(task.id);
    store.begin_timeline_turn(task.id).unwrap();
    let send = |store: &mut Store, operation, text: &str| {
        let event = crate::providers::Event::content(ContentEvent::new(
            "turn-1".into(),
            "thought".into(),
            ContentKind::Thinking,
            operation,
            text.into(),
        ));
        store.capture_activity(&Activity::Provider {
            attempt: &attempt,
            event: event.as_ref(),
        })
    };
    send(&mut store, ContentOperation::Start, "").unwrap();
    send(&mut store, ContentOperation::Append, "streamed text").unwrap();
    store.flush_timeline().unwrap();
    let before = store.timeline(task.id, None, 200).unwrap().cursor;
    store.db.execute_batch(&format!("CREATE TRIGGER fail_snapshot BEFORE INSERT ON timeline_entries WHEN NEW.seq={} BEGIN SELECT RAISE(FAIL,'injected snapshot failure'); END;", before + 2)).unwrap();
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
    use crate::orchestration::Activity;
    let (root, mut store, task) = project();
    let attempt = observed_attempt(task.id);
    store.begin_timeline_turn(task.id).unwrap();
    let event = crate::providers::Event::content(ContentEvent::new(
        "crashed-turn".into(),
        "thought".into(),
        ContentKind::Thinking,
        ContentOperation::Append,
        "saved prefix".into(),
    ));
    store
        .capture_activity(&Activity::Provider {
            attempt: &attempt,
            event: event.as_ref(),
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
        super::append(
            &tx,
            task.id,
            super::entry(TimelineKind::Explanation, format!("{n}")),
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

#[cfg(target_os = "macos")]
fn saved_attempt(store: &Store, task: i64, id: i64) -> Attempt {
    let mut a = observed_attempt(task);
    a.id = id;
    a.started_ms = 100;
    store
        .db
        .execute(
            "INSERT INTO attempts(id,task_id,data) VALUES(?1,?2,?3)",
            params![id, task, store::encode(&a).unwrap()],
        )
        .unwrap();
    a
}
#[cfg(target_os = "macos")]
#[test]
fn screen_limit_transition_requires_confirmed_stop_and_preserves_cancellation() {
    let (_root, store, task) = project();
    let mut a = saved_attempt(&store, task.id, 42);
    a.ended_ms = Some(300);
    a.outcome = Some(Outcome::Failed);
    a.stop = Some(StopEvidence {
        scope: crate::StopScope::AllWriters,
        provider_finished: true,
        owned_processes_stopped: true,
        external_writers_stopped: true,
        detail: "No process launched".into(),
        confirmed_by: None,
    });
    let mut transition = super::entry(TimelineKind::Task, "Question accepted".into());
    transition.source = Some(super::source(&store.db, a.id).unwrap());
    transition.payload = Some(TimelinePayload::Transition {
        end_reason: AttemptEndReason::AwaitingResponse,
        instructions: None,
    });
    super::append(&store.db, task.id, transition.clone()).unwrap();
    assert_eq!(
        presentation::chapter(&store.db, &a).unwrap().end_reason,
        Some(AttemptEndReason::Error)
    );
    transition.kind = TimelineKind::Error;
    super::append(&store.db, task.id, transition).unwrap();
    assert_eq!(
        presentation::chapter(&store.db, &a).unwrap().end_reason,
        Some(AttemptEndReason::AwaitingResponse)
    );
    a.stop.as_mut().unwrap().external_writers_stopped = false;
    assert_eq!(
        presentation::chapter(&store.db, &a).unwrap().end_reason,
        Some(AttemptEndReason::Error)
    );
    a.outcome = Some(Outcome::Cancelled);
    assert_eq!(
        presentation::chapter(&store.db, &a).unwrap().end_reason,
        Some(AttemptEndReason::Cancelled)
    );
}

#[cfg(target_os = "macos")]
#[test]
fn screen_message_receipts_distinguish_queue_transfer_failure_delivery_and_cancellation() {
    let (_root, mut store, task) = project();
    let a = saved_attempt(&store, task.id, 42);
    for (id, delivery) in [(1, Some("pending")), (2, None), (3, Some("pending"))] {
        store.db.execute("INSERT INTO user_messages(id,task_id,client_id,at_ms,text,context_bytes,status,delivery) VALUES(?1,?2,?3,100,'instruction',11,'applied',?4)",params![id,task.id,id.to_string(),delivery]).unwrap();
        projection::audit(
            &store.db,
            task.id,
            None,
            "user_message",
            &serde_json::json!({"id":id}),
        )
        .unwrap();
    }
    let queued = store.timeline(task.id, None, 200).unwrap();
    assert_eq!(
        queued.messages[0].state,
        Some(MessageDeliveryState::Pending)
    );
    assert_eq!(queued.messages[1].state, None);
    store
        .record_message_sending(task.id, a.id, &[1, 2])
        .unwrap();
    let ambiguous = store.timeline(task.id, Some(&queued.cursor), 200).unwrap();
    assert_eq!(ambiguous.messages.len(), 1);
    assert_eq!(ambiguous.messages[0].state, None);
    assert_eq!(ambiguous.messages[0].delivered_ms, None);
    let retry = store
        .record_message_sending(task.id, a.id, &[1, 3])
        .unwrap();
    store.record_messages_unsent(task.id, a.id, retry).unwrap();
    let ambiguous = store.timeline(task.id, None, 200).unwrap();
    assert_eq!(ambiguous.messages[0].state, None);
    assert_eq!(
        ambiguous.messages[2].state,
        Some(MessageDeliveryState::Pending)
    );
    assert_eq!(ambiguous.task.initial_delivery.unwrap().state, None);
    store
        .record_message_delivery(task.id, a.id, &[1, 2])
        .unwrap();
    let delivered = store
        .timeline(task.id, Some(&ambiguous.cursor), 200)
        .unwrap();
    assert_eq!(delivered.messages.len(), 1);
    assert_eq!(
        delivered.messages[0].state,
        Some(MessageDeliveryState::Delivered)
    );
    assert_eq!(delivered.messages[0].attempt_id, Some(42));
    assert!(delivered.messages[0].delivered_ms.is_some());
    store.record_message_delivery(task.id, a.id, &[1]).unwrap();
    assert_eq!(
        store.timeline(task.id, None, 200).unwrap().cursor,
        delivered.cursor
    );
    crate::messages::cancel_outstanding(&store.db, task.id, false).unwrap();
    let cancelled = store
        .timeline(task.id, Some(&delivered.cursor), 200)
        .unwrap();
    assert_eq!(cancelled.messages.len(), 3);
    assert_eq!(
        cancelled.messages[0].state,
        Some(MessageDeliveryState::Delivered)
    );
    assert_eq!(cancelled.messages[1].state, None);
    assert_eq!(
        cancelled.messages[2].state,
        Some(MessageDeliveryState::Cancelled)
    );
    drop(store);
    let store = Store::open(&_root.path().join("tasks.sqlite")).unwrap();
    let reopened = store.timeline(task.id, None, 200).unwrap();
    assert_eq!(
        reopened.messages[0].state,
        Some(MessageDeliveryState::Delivered)
    );
    assert!(cancelled.messages[0].delivered_ms.is_some());
    assert!(cancelled.messages[2].delivered_ms.is_none());
}
#[cfg(target_os = "macos")]
#[test]
fn opening_drops_the_local_command_rows_an_older_build_left() {
    let (root, store, task) = project();
    let path = root.path().join("tasks.sqlite");
    store.thread_open(task.id, 40).unwrap();
    // The tables, rows and display records a build with the local command
    // runner saved: a check that still held the workspace.
    store.db.execute_batch("
        CREATE TABLE commands(id INTEGER PRIMARY KEY,task_id INTEGER NOT NULL REFERENCES tasks(id),data TEXT NOT NULL);
        CREATE INDEX commands_task ON commands(task_id,id);
        CREATE TABLE command_leases(workspace TEXT PRIMARY KEY,task_id INTEGER NOT NULL UNIQUE REFERENCES tasks(id),command_id INTEGER NOT NULL UNIQUE REFERENCES commands(id));
        CREATE TABLE command_output(command_id INTEGER NOT NULL REFERENCES commands(id),stream TEXT NOT NULL,bytes BLOB NOT NULL,total_bytes INTEGER NOT NULL,closed INTEGER NOT NULL,PRIMARY KEY(command_id,stream));
        CREATE INDEX thread_check_attempts ON thread_facts(task_id,json_extract(data,'$.after_attempt_id')) WHERE kind='check';
    ").unwrap();
    store
        .db
        .execute("INSERT INTO commands VALUES(1,?1,'{}')", [task.id])
        .unwrap();
    store
        .db
        .execute(
            "INSERT INTO command_leases VALUES(?1,?2,1)",
            params![task.workspace.to_str(), task.id],
        )
        .unwrap();
    store
        .db
        .execute(
            "INSERT INTO command_output VALUES(1,'stdout',x'6f6b',2,1)",
            [],
        )
        .unwrap();
    let mut check = super::entry(TimelineKind::Waiting, "Check command completed".into());
    check.seq = store.timeline(task.id, None, 100).unwrap().cursor + 1;
    let mut raw = serde_json::to_value(&check).unwrap();
    raw["kind"] = "check".into();
    raw["reference"] = serde_json::json!({"kind":"command","id":1});
    store
        .db
        .execute(
            "INSERT INTO timeline_entries(task_id,seq,at_ms,data) VALUES(?1,?2,0,?3)",
            params![task.id, check.seq, raw.to_string()],
        )
        .unwrap();
    store
        .db
        .execute(
            "UPDATE timeline_heads SET seq=?2 WHERE task_id=?1",
            params![task.id, check.seq],
        )
        .unwrap();
    store
        .db
        .execute(
            "INSERT INTO thread_facts VALUES(?1,'check',1,'{\"after_attempt_id\":null}')",
            [task.id],
        )
        .unwrap();
    store
        .db
        .execute(
            "INSERT INTO thread_items VALUES(?1,'check-1',999,0,'check','{\"check\":{}}')",
            [task.id],
        )
        .unwrap();
    let state = store.task(task.id).unwrap().state;
    drop(store);
    // A second open finds nothing left to remove.
    for _ in 0..2 {
        let store = Store::open(&path).unwrap();
        let left: i64 = store
            .db
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE name IN ('commands','commands_task','command_leases','command_output','thread_check_attempts')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(left, 0);
        let page = store.timeline(task.id, None, 100).unwrap();
        assert!(page
            .entries
            .iter()
            .all(|e| e.text != "Check command completed"));
        let thread = store.thread_open(task.id, 40).unwrap();
        assert!(thread.items.iter().all(|item| item.id != "check-1"));
        // The task keeps its state, and its workspace is no longer held.
        assert_eq!(store.task(task.id).unwrap().state, state);
        crate::store::workspace_free(&store.db, &task.workspace).unwrap();
    }
    Store::open(&path).unwrap().trash_task(task.id).unwrap();
}

#[cfg(target_os = "macos")]
#[test]
fn screen_thinking_boundaries_and_native_reads_never_invent_missing_facts() {
    use crate::content::{ContentEvent, ContentKind, ContentOperation};
    use crate::orchestration::Activity;
    let (_root, mut store, task) = project();
    let a = saved_attempt(&store, task.id, 42);
    for operation in [
        ContentOperation::Start,
        ContentOperation::Append,
        ContentOperation::End,
    ] {
        let event = crate::providers::Event::content(ContentEvent::new(
            "turn".into(),
            "thought".into(),
            ContentKind::Thinking,
            operation,
            "".into(),
        ));
        store
            .capture_activity(&Activity::Provider {
                attempt: &a,
                event: event.as_ref(),
            })
            .unwrap();
    }
    let event = crate::providers::Event::content(ContentEvent::new(
        "fixture-turn".into(),
        "snapshot".into(),
        ContentKind::Thinking,
        ContentOperation::Replace,
        "Completed provider summary".into(),
    ));
    store
        .capture_activity(&Activity::Provider {
            attempt: &a,
            event: event.as_ref(),
        })
        .unwrap();
    for (name, input, kind) in [
        (
            "Read",
            serde_json::json!({"file_path":"source.swift"}),
            ToolKind::Read,
        ),
        (
            "grep_search",
            serde_json::json!({"SearchPath":"src"}),
            ToolKind::Search,
        ),
        (
            "Glob",
            serde_json::json!({"pattern":"*.rs"}),
            ToolKind::Search,
        ),
    ] {
        store
            .observe_native_tool(a.id, "turn", name, name, &input, AgentToolStatus::Completed)
            .unwrap();
        let page = store.timeline(task.id, None, 100).unwrap();
        let Some(TimelinePayload::Tool { activity }) = &page.entries.last().unwrap().payload else {
            panic!("missing native activity")
        };
        assert_eq!(activity.metadata.kind, kind);
        assert!(activity
            .metadata
            .targets
            .iter()
            .all(|p| p.additions.is_none() && p.deletions.is_none()));
        if name == "Glob" {
            assert!(activity.metadata.targets.is_empty());
        }
    }
    let page = store.timeline(task.id, None, 100).unwrap();
    let streams = page
        .entries
        .iter()
        .filter_map(|e| e.stream.as_ref())
        .collect::<Vec<_>>();
    assert!(streams[0].started_ms.is_some() && streams[0].ended_ms.is_none());
    assert_eq!(streams[1].started_ms, streams[0].started_ms);
    assert!(streams[1].ended_ms >= streams[0].started_ms);
    assert!(streams[2].started_ms.is_none() && streams[2].ended_ms.is_some());
}

#[cfg(target_os = "macos")]
#[test]
fn screen_initial_request_receipt_survives_retry_and_reopen_without_backfilling_history() {
    let (root, mut store, task) = project();
    let a = saved_attempt(&store, task.id, 42);
    assert_eq!(
        store
            .timeline(task.id, None, 100)
            .unwrap()
            .task
            .initial_delivery
            .unwrap()
            .state,
        Some(MessageDeliveryState::Pending)
    );
    crate::messages::cancel_outstanding(&store.db, task.id, false).unwrap();
    assert_eq!(
        store
            .timeline(task.id, None, 100)
            .unwrap()
            .task
            .initial_delivery
            .unwrap()
            .state,
        Some(MessageDeliveryState::Cancelled)
    );
    // The initial request is included again when an explicitly resumed task starts.
    store.record_message_sending(task.id, a.id, &[]).unwrap();
    let unknown = store.timeline(task.id, None, 100).unwrap();
    assert_eq!(unknown.task.initial_delivery.unwrap().state, None);
    assert!(unknown.messages.is_empty());
    store.record_message_delivery(task.id, a.id, &[]).unwrap();
    let delivered = store.timeline(task.id, Some(&unknown.cursor), 100).unwrap();
    let receipt = delivered.task.initial_delivery.unwrap();
    assert_eq!(receipt.state, Some(MessageDeliveryState::Delivered));
    assert_eq!(receipt.attempt_id, Some(a.id));
    assert!(receipt.delivered_ms.is_some());
    // A subsequent attempt cannot rewrite the first successful delivery.
    store.record_message_sending(task.id, a.id, &[]).unwrap();
    store.record_message_delivery(task.id, a.id, &[]).unwrap();
    assert_eq!(
        store.timeline(task.id, None, 100).unwrap().cursor,
        delivered.cursor
    );
    drop(store);
    let path = root.path().join("tasks.sqlite");
    let mut store = Store::open(&path).unwrap();
    assert_eq!(
        store
            .timeline(task.id, None, 100)
            .unwrap()
            .task
            .initial_delivery
            .unwrap()
            .delivered_ms,
        receipt.delivered_ms
    );
    let new_task = store.create_task("New request", &task.workspace).unwrap();
    assert_eq!(
        store
            .timeline(new_task.id, None, 100)
            .unwrap()
            .task
            .initial_delivery
            .unwrap()
            .state,
        Some(MessageDeliveryState::Pending)
    );
}

#[test]
fn model_change_projection_carries_a_stable_payload() {
    let (_root, store, task) = project();
    let model = ModelId {
        provider: "openai".into(),
        product: "codex".into(),
        account: "fixture".into(),
        model: "before".into(),
    };
    projection::audit(
        &store.db,
        task.id,
        None,
        "task_model_changed",
        &TaskModelChange {
            function: None,
            speed: Speed::Standard,
            role: "implementation".into(),
            previous: model.clone(),
            model: ModelId {
                model: "after".into(),
                ..model
            },
            effort: "high".into(),
            at_ms: 1,
            reason: "User choice".into(),
        },
    )
    .unwrap();
    let page = store.timeline(task.id, None, 100).unwrap();
    let entry = page.entries.last().unwrap();
    assert_eq!(entry.kind, TimelineKind::Handoff);
    assert_eq!(
        serde_json::to_value(&entry.payload).unwrap(),
        serde_json::json!({"kind":"task_model_changed"})
    );
}

#[test]
fn request_and_resume_events_have_stable_kinds() {
    let (_root, store, task) = project();
    for event in ["git_workspace_preparing", "user_resumed"] {
        store::audit(&store.db, task.id, None, event, &()).unwrap();
    }
    let page = store.timeline(task.id, None, 100).unwrap();
    assert!(matches!(
        page.entries[0].payload,
        Some(TimelinePayload::TaskRequested)
    ));
    assert!(matches!(
        page.entries[1].payload,
        Some(TimelinePayload::TaskRequested)
    ));
    assert!(matches!(
        page.entries[2].payload,
        Some(TimelinePayload::TaskResumed)
    ));
}
#[test]
fn a_pause_does_not_repeat_the_failure_it_follows() {
    let (_root, mut store, task) = project();
    let mut failed = super::entry(
        TimelineKind::Error,
        "Cannot continue with the current candidate".into(),
    );
    failed.detail = "claude-opus-5-5: Claude usage is blocked: a reset changed".into();
    store.observe_timeline(task.id, failed).unwrap();
    let reason = "Claude usage is blocked: a reset changed".to_string();
    let paused = crate::orchestration::Status::Paused(ProblemCause::UsageLimit, reason);
    store
        .capture_activity(&crate::orchestration::Activity::Status {
            task_id: task.id,
            status: &paused,
        })
        .unwrap();
    let other = crate::orchestration::Status::Paused(
        ProblemCause::Stopped,
        "Something else stopped it".into(),
    );
    store
        .capture_activity(&crate::orchestration::Activity::Status {
            task_id: task.id,
            status: &other,
        })
        .unwrap();
    let page = store.timeline(task.id, None, 10).unwrap();
    let pauses: Vec<_> = page
        .entries
        .iter()
        .filter(|e| e.text == "Task paused")
        .collect();
    assert_eq!(pauses.len(), 2);
    assert_eq!(pauses[0].detail, "");
    assert_eq!(pauses[1].detail, "Something else stopped it");
    // The cause travels with the pause even when its words are left out.
    assert!(matches!(
        pauses[0].payload,
        Some(TimelinePayload::Problem {
            cause: ProblemCause::UsageLimit
        })
    ));
}

#[cfg(target_os = "macos")]
#[test]
fn stopping_preserves_unknown_and_handled_message_receipts() {
    let (_root, store, task) = project();
    for (id, delivery) in [(1, None), (2, Some("handled"))] {
        store.db.execute("INSERT INTO user_messages(id,task_id,client_id,at_ms,text,context_bytes,status,delivery) VALUES(?1,?2,?3,100,'instruction',11,'applied',?4)",params![id,task.id,id.to_string(),delivery]).unwrap();
        projection::audit(
            &store.db,
            task.id,
            None,
            "user_message",
            &serde_json::json!({"id":id}),
        )
        .unwrap();
    }
    store.db.execute("UPDATE tasks SET initial_delivery=json_set(initial_delivery,'$.state',NULL) WHERE id=?1", [task.id]).unwrap();
    crate::messages::cancel_outstanding(&store.db, task.id, false).unwrap();
    let stopped = store.timeline(task.id, None, 200).unwrap();
    assert_eq!(stopped.task.initial_delivery.unwrap().state, None);
    assert_eq!(stopped.messages[0].state, None);
    assert_eq!(
        stopped.messages[1].state,
        Some(MessageDeliveryState::Handled)
    );
}

#[test]
fn chat_completion_keeps_the_audit_event_without_a_task_complete_entry() {
    let (_root, store, task) = project();
    store
        .db
        .execute(
            "INSERT INTO task_details(task_id,chat) VALUES(?1,1)",
            [task.id],
        )
        .unwrap();
    store::audit(&store.db, task.id, None, "task_finished", &()).unwrap();
    assert!(!store
        .timeline(task.id, None, 100)
        .unwrap()
        .entries
        .iter()
        .any(|entry| entry.text == "Task complete"));
    let count: i64 = store
        .db
        .query_row(
            "SELECT count(*) FROM events WHERE task_id=?1 AND kind='task_finished'",
            [task.id],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(count, 1);
    store
        .db
        .execute("UPDATE task_details SET chat=0 WHERE task_id=?1", [task.id])
        .unwrap();
    store::audit(&store.db, task.id, None, "task_finished", &()).unwrap();
    assert!(store
        .timeline(task.id, None, 100)
        .unwrap()
        .entries
        .iter()
        .any(|entry| entry.text == "Task complete"));
}

#[cfg(target_os = "macos")]
#[test]
fn concurrent_streams_are_batched_per_stream() {
    use crate::content::{ContentEvent, ContentKind, ContentOperation};
    use crate::orchestration::Activity;
    use std::fmt::Write as _;
    let (_root, mut store, task) = project();
    // The Lead and a role stream into one store, as the execution pool polls them.
    let lead = observed_attempt(task.id);
    let mut role = observed_attempt(task.id);
    role.id = 43;
    let before = store.timeline(task.id, None, 10).unwrap().cursor;
    // Control the time boundary so this checks interleaving, not machine speed.
    store.capture.since = std::time::Instant::now() + Duration::from_secs(60);
    for index in 0..100 {
        for attempt in [&lead, &role] {
            let event = crate::providers::Event::content(ContentEvent::new(
                "turn".into(),
                "output".into(),
                ContentKind::Output,
                ContentOperation::Append,
                format!("{}{index};", attempt.id),
            ));
            store
                .capture_activity(&Activity::Provider {
                    attempt,
                    event: event.as_ref(),
                })
                .unwrap();
        }
    }
    let rows = |store: &Store| -> i64 {
        store
            .db
            .query_row(
                "SELECT count(*) FROM timeline_entries WHERE task_id=?1 AND seq>?2",
                params![task.id, before],
                |r| r.get(0),
            )
            .unwrap()
    };
    assert_eq!(rows(&store), 0);
    store.flush_timeline().unwrap();
    assert_eq!(rows(&store), 2);
    let page = store.timeline(task.id, Some(&before), 10).unwrap();
    for attempt in [&lead, &role] {
        let text: String = page
            .entries
            .iter()
            .filter(|e| {
                e.source
                    .as_ref()
                    .is_some_and(|s| s.attempt_id == attempt.id)
            })
            .map(|e| e.text.as_str())
            .collect();
        let mut expected = String::new();
        for index in 0..100 {
            write!(expected, "{}{index};", attempt.id).unwrap();
        }
        assert_eq!(text, expected);
    }
}

/// A role call keeps streaming while its Lead's turn ends: the Lead's turn
/// boundary leaves the role's open block alone, and the block ends as the
/// role ends it.
#[cfg(target_os = "macos")]
#[test]
fn a_running_role_calls_output_outlives_the_leads_turn() {
    use crate::content::{ContentEvent, ContentKind, ContentOperation, ContentStatus};
    use crate::orchestration::Activity;
    let (_root, mut store, task) = project();
    let mut child = observed_attempt(task.id);
    child.parent_attempt = Some(7);
    store
        .db
        .execute(
            "INSERT INTO attempts(id,task_id,data) VALUES(?1,?2,?3)",
            rusqlite::params![child.id, task.id, crate::store::encode(&child).unwrap()],
        )
        .unwrap();
    store.begin_timeline_turn(task.id).unwrap();
    let send = |store: &mut Store, kind, operation, text: &str| {
        let event = crate::providers::Event::content(ContentEvent::new(
            "turn".into(),
            format!("{kind:?}"),
            kind,
            operation,
            text.into(),
        ));
        store
            .capture_activity(&Activity::Provider {
                attempt: &child,
                event: event.as_ref(),
            })
            .unwrap();
        store.flush_timeline().unwrap();
    };
    let status = |store: &Store, item: &str| -> String {
        store
            .db
            .query_row(
                "SELECT json_extract(data,'$.status') FROM thread_rows WHERE task_id=?1 AND attempt_id=42 AND data LIKE ?2",
                rusqlite::params![task.id, format!("%{item}%")],
                |r| r.get(0),
            )
            .unwrap()
    };
    send(
        &mut store,
        ContentKind::Output,
        ContentOperation::Append,
        "part one",
    );
    send(
        &mut store,
        ContentKind::Thinking,
        ContentOperation::Append,
        "thinking",
    );
    store.end_timeline_turn(task.id).unwrap();
    let journal = store.timeline(task.id, None, 200).unwrap().entries;
    assert!(journal
        .iter()
        .filter_map(|e| e.stream.as_ref())
        .all(|s| s.status != ContentStatus::Interrupted));

    send(
        &mut store,
        ContentKind::Output,
        ContentOperation::Append,
        " part two",
    );
    send(&mut store, ContentKind::Thinking, ContentOperation::End, "");
    store.thread_open(task.id, 40).unwrap();
    assert_eq!(status(&store, "part two"), "streaming");
    assert_eq!(status(&store, "thinking"), "complete");

    // Once the role call ends, its block left open is interrupted.
    child.ended_ms = Some(1);
    store
        .db
        .execute(
            "UPDATE attempts SET data=?2 WHERE id=?1",
            rusqlite::params![child.id, crate::store::encode(&child).unwrap()],
        )
        .unwrap();
    store.thread_open(task.id, 40).unwrap();
    assert_eq!(status(&store, "part two"), "interrupted");
}

/// A role call's block open across a Lead turn is still found after a crash:
/// the next Lead turn ends it as interrupted once the role call has ended.
#[cfg(target_os = "macos")]
#[test]
fn a_crash_interrupts_a_role_block_opened_before_the_last_lead_turn() {
    use crate::content::ContentStatus;
    use crate::content::{ContentEvent, ContentKind, ContentOperation, ContentOperation as Op};
    use crate::orchestration::Activity;
    let (root, mut store, task) = project();
    let mut child = observed_attempt(task.id);
    child.parent_attempt = Some(7);
    let save = |store: &Store, child: &Attempt| {
        store
            .db
            .execute(
                "INSERT OR REPLACE INTO attempts(id,task_id,data) VALUES(?1,?2,?3)",
                rusqlite::params![
                    child.id,
                    child.task_id,
                    crate::store::encode(child).unwrap()
                ],
            )
            .unwrap();
    };
    save(&store, &child);
    store.begin_timeline_turn(task.id).unwrap();
    let event = crate::providers::Event::content(ContentEvent::new(
        "turn".into(),
        "out".into(),
        ContentKind::Output,
        ContentOperation::Append,
        "role words".into(),
    ));
    store
        .capture_activity(&Activity::Provider {
            attempt: &child,
            event: event.as_ref(),
        })
        .unwrap();
    store.flush_timeline().unwrap();
    store.end_timeline_turn(task.id).unwrap();
    store.begin_timeline_turn(task.id).unwrap();

    // The app stops without ending either turn; the restart ends the role call.
    drop(store);
    let mut store = Store::open(&root.path().join("tasks.sqlite")).unwrap();
    child.ended_ms = Some(1);
    save(&store, &child);
    store.begin_timeline_turn(task.id).unwrap();
    let last = store
        .timeline(task.id, None, 200)
        .unwrap()
        .entries
        .into_iter()
        .rev()
        .find_map(|e| {
            e.stream
                .filter(|_| e.source.is_some_and(|s| s.attempt_id == child.id))
        })
        .unwrap();
    assert_eq!(
        (last.operation, last.status),
        (Op::End, ContentStatus::Interrupted)
    );
}
