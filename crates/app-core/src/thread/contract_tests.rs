use super::projection;
use super::projection::BLOCK_BYTES;
use super::*;
use crate::timeline::TimelineStream;

fn assembled(entry: &TimelineEntry) -> Row {
    let mut row = Row::new(entry);
    row.apply(entry);
    row
}

fn completed(attempt: i64, role: &str, parent: Option<i64>) -> AttemptChapter {
    let mut chapter = chapter_fixture(attempt, role, parent);
    chapter.ended_ms = Some(attempt + 100);
    chapter.end_reason = Some(AttemptEndReason::Completed);
    chapter
}

fn check_fixture(id: i64, attempt: i64, running: bool) -> TimelineCheck {
    serde_json::from_value(serde_json::json!({
        "command_id":id,"after_attempt_id":attempt,
        "command":{"program":"pnpm","args":["vitest"],"directory":"."},
        "working_directory":".","state":if running { "running" } else { "failed" },
        "counts":null,"started_ms":5000,"ended_ms":if running { None } else { Some(5600) },
        "duration_ms":if running { None } else { Some(600) },"exit_code":1,
        "stdout":{"text":"","truncated":false},
        "stderr":{"text":"retry failed","truncated":false}
    }))
    .unwrap()
}

fn tool_entry(seq: i64, attempt: i64, item: &str, status: &str) -> TimelineEntry {
    let mut entry = row_fixture(seq, attempt, TimelineKind::Tool, "");
    entry.payload = Some(
        serde_json::from_value(serde_json::json!({
            "kind":"tool","activity":{"turn_id":"t","item_id":item,"status":status,
            "metadata":{"kind":"modify","targets":[{"path":"api.py","additions":1,"deletions":2}],
            "working_directory":null,"command":null}}
        }))
        .unwrap(),
    );
    entry
}

// The Lead's own approval after a role call belongs to the Lead turn that
// follows the call's line, under the Lead's name, after its words.
#[test]
fn a_lead_approval_after_a_role_call_opens_under_the_following_lead_turn() {
    let (_root, store, task) = project();
    let mut page = store.timeline(task, None, 40).unwrap();
    let mut call = row_fixture(3, 1, TimelineKind::Handoff, "Quick");
    call.payload = Some(
        serde_json::from_value(serde_json::json!({
            "kind":"role_call","role":"quick","instructions":"Fix the greeting","purpose":"work"
        }))
        .unwrap(),
    );
    let mut declined = row_fixture(6, 1, TimelineKind::Approval, "Denial sent");
    declined.payload = Some(TimelinePayload::Approval {
        answer: crate::timeline::ApprovalAnswer {
            outcome: crate::timeline::ApprovalOutcome::Declined,
            verb: "Declined".into(),
            asked: "write /home/check.txt".into(),
            question: false,
            reply: None,
        },
    });
    page.entries.extend([
        row_fixture(2, 1, TimelineKind::Answer, "I will ask Quick."),
        call,
        row_fixture(4, 2, TimelineKind::Answer, "Fixed."),
        row_fixture(5, 1, TimelineKind::Answer, "Now I record the check."),
        declined,
    ]);
    page.chapters = vec![completed(1, "lead", None), completed(2, "quick", Some(1))];
    storage::replay_fixture(&store.db, task, &page, "lead").unwrap();
    let shown = store.thread_open(task, 40).unwrap();
    let [_, before, worker, after] = shown.items.as_slice() else {
        panic!("expected the request, two Lead turns and the call")
    };
    let (Item::Lead { lead: before }, Item::Branch { .. }, Item::Lead { lead: after }) =
        (&before.value, &worker.value, &after.value)
    else {
        panic!("the call's line must sit between the two Lead turns")
    };
    assert!(!before
        .blocks
        .iter()
        .any(|b| matches!(b, Block::Approval { .. })));
    assert!(matches!(
        after.blocks.as_slice(),
        [Block::Prose { .. }, Block::Approval { verb, asked, .. }]
            if verb == "Declined" && asked == "write /home/check.txt"
    ));
}

#[test]
fn lead_segments_keep_the_worker_instruction_report_and_changed_files_between_them() {
    let (_root, store, task) = project();
    let mut page = store.timeline(task, None, 40).unwrap();
    let mut call = row_fixture(3, 1, TimelineKind::Handoff, "Implementation");
    call.payload = Some(serde_json::from_value(serde_json::json!({
        "kind":"role_call","role":"implementation","instructions":"Fix the greeting","purpose":"work"
    })).unwrap());
    page.entries.extend([
        row_fixture(
            2,
            1,
            TimelineKind::Answer,
            "I will ask the implementation role.",
        ),
        call,
        tool_entry(4, 2, "edit", "Completed"),
        row_fixture(5, 2, TimelineKind::Answer, "Fixed and checked."),
        row_fixture(
            6,
            1,
            TimelineKind::Answer,
            "The greeting now strips whitespace.",
        ),
    ]);
    page.chapters = vec![
        completed(1, "lead", None),
        completed(2, "implementation", Some(1)),
    ];
    page.chapters[1].instructions = Some("Implementation scope".into());
    storage::replay_fixture(&store.db, task, &page, "lead").unwrap();
    let shown = store.thread_open(task, 40).unwrap();
    assert_eq!(shown.items.len(), 4);
    let [request, before, worker, after] = shown.items.as_slice() else {
        panic!()
    };
    assert!(matches!(request.value, Item::User { .. }));
    let (
        Item::Lead { lead: before_lead },
        Item::Branch { branch },
        Item::Lead { lead: after_lead },
    ) = (&before.value, &worker.value, &after.value)
    else {
        panic!()
    };
    assert_ne!(before.id, after.id);
    assert_eq!(before_lead.kind, LeadKind::Plan);
    assert_eq!(after_lead.kind, LeadKind::Final);
    assert!(
        matches!(before_lead.blocks.last(), Some(Block::RoleCall { role, instructions, .. })
        if role == "implementation" && instructions == "Fix the greeting")
    );
    assert_eq!(branch.title, "Implementation scope");
    assert_eq!(worker.summary_text.as_deref(), Some("Fixed and checked."));
    assert_eq!(worker.render.files.len(), 1);
    assert_eq!(worker.render.files[0].path, "api.py");
    assert_eq!(worker.render.files[0].additions, Some(1));
    assert_eq!(worker.render.files[0].deletions, Some(2));
    assert_eq!(
        prose(std::slice::from_ref(&after.value)),
        ["The greeting now strips whitespace."]
    );

    let mut input = Input::default();
    input.rows.push(assembled(&timeline::entry(
        TimelineKind::Task,
        "Task requested".into(),
    )));
    assert!(
        projection::items(&input).is_empty(),
        "Unknown task events are not user requests"
    );
}

#[test]
fn a_clipped_question_does_not_hide_unrelated_or_unmarked_prose() {
    let question = format!("{} Which option?", "검토".repeat(BLOCK_BYTES));
    let other = "Other progress. ".repeat(BLOCK_BYTES);
    let mut input = Input {
        lead_role: Some("lead".into()),
        question: Some(question.clone()),
        chapters: BTreeMap::from([(1, completed(1, "lead", None))]),
        rows: ["검토", &other, &question]
            .into_iter()
            .enumerate()
            .map(|(i, text)| {
                assembled(&row_fixture(
                    i as i64 + 1,
                    1,
                    TimelineKind::Explanation,
                    text,
                ))
            })
            .collect(),
        ..Default::default()
    };
    assert!(input.rows[2].truncated);
    assert!(input.rows[2].text.len() < BLOCK_BYTES);
    let retained = vec!["검토".to_owned(), input.rows[1].text.clone()];
    assert_eq!(prose(&projection::items(&input)), retained);
    assert_eq!(
        projection::items(&input)
            .iter()
            .filter(|item| matches!(item, Item::Question { text, .. } if text == &question))
            .count(),
        1
    );
    for (truncated, partial) in [(false, false), (true, true)] {
        input.rows[2].truncated = truncated;
        input.rows[2].partial = partial;
        let mut expected = retained.clone();
        expected.push(input.rows[2].text.clone());
        assert_eq!(prose(&projection::items(&input)), expected);
    }
}

#[test]
fn earlier_chapters_still_determine_authors_retries_and_checks_on_a_small_page() {
    let (_root, mut store, task) = project();
    let mut page = store.timeline(task, None, 40).unwrap();
    let mut conversation = completed(2, "lead", Some(1));
    conversation.source.function = Some("__lead_conversation".into());
    page.chapters = vec![
        completed(1, "lead", None),
        conversation,
        completed(3, "worker", Some(1)),
        completed(45, "worker", Some(1)),
        completed(46, "lead", None),
    ];
    page.checks.push(check_fixture(8, 45, false));
    page.entries.extend([
        row_fixture(2, 1, TimelineKind::Answer, "Plan"),
        row_fixture(3, 2, TimelineKind::Answer, "Earlier conversation"),
        row_fixture(4, 3, TimelineKind::Answer, "Earlier worker"),
    ]);
    for seq in 5..45 {
        let mut notice = timeline::entry(TimelineKind::Waiting, format!("Saved notice {seq}"));
        notice.seq = seq;
        page.entries.push(notice);
    }
    page.entries
        .push(row_fixture(45, 45, TimelineKind::Answer, "Worker report"));
    let mut final_reply = row_fixture(46, 46, TimelineKind::Answer, "Final report");
    final_reply.stream = Some(TimelineStream {
        started_ms: Some(46),
        ended_ms: Some(47),
        turn_id: "final".into(),
        item_id: "reply".into(),
        part: 0,
        operation: ContentOperation::Replace,
        status: ContentStatus::Complete,
    });
    page.entries.push(final_reply.clone());
    storage::replay_fixture(&store.db, task, &page, "lead").unwrap();
    let shown = store.thread_open(task, 2).unwrap();
    assert!(shown.has_earlier);
    let Item::Branch { branch } = &shown.items[0].value else {
        panic!()
    };
    assert_eq!(branch.attempt_id, 45);
    assert_eq!(branch.redo, 1);
    assert!(matches!(branch.blocks.last(), Some(Block::Check { check }) if check.command_id == 8));
    let Item::Lead { lead } = &shown.items[1].value else {
        panic!()
    };
    assert_eq!(lead.kind, LeadKind::Final);
    assert!(
        matches!(lead.blocks.last(), Some(Block::Prose { author: Some(author), .. })
        if author.model == "fixture" && author.provider == "openai")
    );

    // A streamed replacement uses narrow indexed chapter facts, with the same
    // attribution even though the earlier conversation is outside this page.
    final_reply.seq = 47;
    final_reply.text = "Final report updated".into();
    let tx = store.db.transaction().unwrap();
    storage::append(&tx, task, &final_reply).unwrap();
    tx.commit().unwrap();
    let delta = store.thread_changes(task, shown.head_revision).unwrap();
    assert_eq!(delta.items.len(), 1);
    let Item::Lead { lead } = &delta.items[0].value else {
        panic!()
    };
    assert_eq!(lead.kind, LeadKind::Final);
    assert!(
        matches!(lead.blocks.last(), Some(Block::Prose { text, author: Some(_), .. })
        if text == "Final report updated")
    );
    let old = store
        .thread_earlier(task, shown.items[0].ordinal, 200)
        .unwrap();
    let first = old
        .items
        .iter()
        .find_map(|item| match &item.value {
            Item::Lead { lead } if lead.attempt_id == 1 => Some(lead),
            _ => None,
        })
        .unwrap();
    assert_eq!(first.kind, LeadKind::Plan);
}

#[test]
fn an_ended_rowless_branch_disappears_even_with_a_running_check() {
    let (_root, store, task) = project();
    let mut page = store.timeline(task, None, 40).unwrap();
    page.chapters.push(chapter_fixture(9, "worker", Some(1)));
    page.checks.push(check_fixture(1, 9, true));
    storage::replay_fixture(&store.db, task, &page, "lead").unwrap();
    store.thread_runtime(task, true, None).unwrap();
    let before = store.thread_open(task, 40).unwrap();
    let pending = before
        .items
        .iter()
        .find(|item| matches!(item.value, Item::Branch { .. }))
        .unwrap();
    let ended = completed(9, "worker", Some(1));
    store
        .db
        .execute(
            "UPDATE thread_facts SET data=?3 WHERE task_id=?1 AND kind='chapter' AND id=?2",
            rusqlite::params![task, 9, serde_json::to_string(&ended).unwrap()],
        )
        .unwrap();
    store.thread_runtime(task, false, None).unwrap();
    let delta = store.thread_changes(task, before.head_revision).unwrap();
    assert_eq!(delta.deleted.as_slice(), std::slice::from_ref(&pending.id));
    assert!(!store
        .thread_open(task, 40)
        .unwrap()
        .items
        .iter()
        .any(|item| matches!(item.value, Item::Branch { .. })));
}

#[test]
fn incremental_streams_and_interleaved_tools_match_the_full_projection() {
    let (_root, mut store, task) = project();
    let lead = store.default_crew().unwrap().config.orchestrator.unwrap();
    let mut page = store.timeline(task, None, 40).unwrap();
    page.chapters = vec![completed(1, &lead, None), completed(2, "worker", Some(1))];
    storage::replay_fixture(&store.db, task, &page, &lead).unwrap();
    store
        .db
        .execute(
            "UPDATE timeline_heads SET capture_open=1 WHERE task_id=?1",
            [task],
        )
        .unwrap();
    let mut input = Input {
        task: Some(page.task.clone()),
        lead_role: Some(lead),
        chapters: page
            .chapters
            .iter()
            .map(|c| (c.attempt_id, c.clone()))
            .collect(),
        rows: page.entries.iter().map(assembled).collect(),
        ..Default::default()
    };
    let mut stream = row_fixture(4, 2, TimelineKind::Thinking, "first part");
    stream.stream = Some(TimelineStream {
        started_ms: Some(4),
        ended_ms: None,
        turn_id: "t".into(),
        item_id: "thought".into(),
        part: 0,
        operation: ContentOperation::Append,
        status: ContentStatus::Streaming,
    });
    let mut second = stream.clone();
    second.seq = 6;
    second.text = "second part".into();
    second.stream.as_mut().unwrap().part = 1;
    let mut replacement = stream.clone();
    replacement.seq = 8;
    replacement.text = "Complete thought".into();
    let end = replacement.stream.as_mut().unwrap();
    end.operation = ContentOperation::Replace;
    end.status = ContentStatus::Complete;
    end.ended_ms = Some(14);
    let entries = [
        row_fixture(2, 1, TimelineKind::Answer, "Plan"),
        tool_entry(3, 2, "edit", "Running"),
        stream,
        row_fixture(5, 1, TimelineKind::Answer, "Lead progress"),
        second,
        tool_entry(7, 2, "edit", "Completed"),
        replacement,
        row_fixture(9, 2, TimelineKind::Answer, "**Worker report**"),
        row_fixture(10, 1, TimelineKind::Answer, "Final reply"),
    ];
    for entry in entries {
        let tx = store.db.transaction().unwrap();
        storage::append(&tx, task, &entry).unwrap();
        tx.commit().unwrap();
        if let Some(row) = input.rows.iter_mut().find(|row| row.id == Row::key(&entry)) {
            row.apply(&entry);
        } else {
            input.rows.push(assembled(&entry));
        }
        let expected = projection::items(&input);
        let actual: Vec<_> = store
            .thread_open(task, 40)
            .unwrap()
            .items
            .into_iter()
            .map(|i| i.value)
            .collect();
        assert_eq!(
            serde_json::to_value(actual).unwrap(),
            serde_json::to_value(expected).unwrap(),
            "incremental projection at event {}",
            entry.seq
        );
    }
}

fn command_entry(seq: i64, attempt: i64, item: &str, status: &str) -> TimelineEntry {
    let mut entry = tool_entry(seq, attempt, item, status);
    let Some(TimelinePayload::Tool { activity }) = &mut entry.payload else {
        unreachable!()
    };
    activity.started_ms = (status == "Running").then_some(1234);
    activity.metadata = serde_json::from_value(serde_json::json!({
        "kind":"command","targets":[],"working_directory":"/work",
        "command":"sed -n '1,20p' index.html && git diff -- index.html"
    }))
    .unwrap();
    entry
}

fn command_records(items: &[ThreadItem]) -> Vec<&CommandRecord> {
    items
        .iter()
        .flat_map(|item| match &item.value {
            Item::Branch { branch } => branch.blocks.as_slice(),
            Item::Lead { lead } => lead.blocks.as_slice(),
            _ => &[],
        })
        .flat_map(|block| match block {
            Block::Work { steps, .. } => steps.as_slice(),
            block => std::slice::from_ref(block),
        })
        .flat_map(|block| match block {
            Block::Tools { tally, .. } => tally.records.as_slice(),
            _ => &[],
        })
        .collect()
}

#[test]
fn command_completion_updates_one_record_across_output_and_role_segments() {
    for output in ["", "command output"] {
        let (_root, store, task) = project();
        let mut page = store.timeline(task, None, 40).unwrap();
        page.chapters = vec![
            chapter_fixture(1, "lead", None),
            chapter_fixture(2, "worker", Some(1)),
        ];
        page.entries.extend([
            command_entry(2, 2, "command", "Running"),
            row_fixture(3, 2, TimelineKind::Output, output),
            row_fixture(4, 1, TimelineKind::Answer, "Lead progress"),
            row_fixture(5, 2, TimelineKind::Explanation, "Checking results"),
        ]);
        storage::replay_fixture(&store.db, task, &page, "lead").unwrap();
        let started = store.thread_open(task, 40).unwrap();
        let records = command_records(&started.items);
        assert_eq!(records.len(), 1);
        assert!(records[0].running);
        let id = records[0].id.clone();
        // The same command text with another item ID is another execution.
        page.entries.extend([
            command_entry(6, 2, "second", "Running"),
            command_entry(7, 2, "second", "Failed"),
            command_entry(8, 2, "command", "Completed"),
        ]);
        storage::replay_fixture(&store.db, task, &page, "lead").unwrap();
        let completed = store.thread_open(task, 40).unwrap();
        let records = command_records(&completed.items);
        assert_eq!(records.len(), 2);
        assert!(records.iter().all(|r| !r.running));
        assert_eq!(records[0].id, id);
        assert_eq!(records[0].started_ms, Some(1234));
        assert!(!records[0].failed);
        assert!(records[1].failed);
        let actions: Vec<_> = completed
            .items
            .iter()
            .flat_map(|i| &i.render.activity)
            .filter(|a| a.mono && a.text.contains("sed -n"))
            .collect();
        assert_eq!(actions.len(), 2);
        assert!(actions.iter().all(|a| a.verb == "Ran"));
        if !output.is_empty() {
            assert!(serde_json::to_string(&completed.items)
                .unwrap()
                .contains(output));
        }
    }
}

#[test]
fn ended_command_without_completion_is_neither_running_nor_successful() {
    let (_root, store, task) = project();
    let mut page = store.timeline(task, None, 40).unwrap();
    page.chapters = vec![completed(2, "worker", Some(1))];
    page.entries.push(command_entry(2, 2, "unknown", "Running"));
    storage::replay_fixture(&store.db, task, &page, "lead").unwrap();
    let shown = store.thread_open(task, 40).unwrap();
    let records = command_records(&shown.items);
    assert_eq!(records.len(), 1);
    assert!(!records[0].running);
    assert!(!records[0].failed);
    assert!(records[0].unobserved);
    let work = &shown.items.last().unwrap().render.work["all"];
    assert!(
        work.phrases.is_empty(),
        "no successful command count without a result"
    );
}

#[test]
fn a_command_stopped_with_its_call_is_unobserved_while_a_real_failure_still_counts() {
    let (_root, store, task) = project();
    let mut page = store.timeline(task, None, 40).unwrap();
    page.chapters = vec![completed(2, "worker", Some(1))];
    page.entries.extend([
        command_entry(2, 2, "background", "Running"),
        command_entry(3, 2, "background", "Interrupted"),
    ]);
    storage::replay_fixture(&store.db, task, &page, "lead").unwrap();
    let shown = store.thread_open(task, 40).unwrap();
    let records = command_records(&shown.items);
    assert_eq!(records.len(), 1);
    assert!(records[0].unobserved && !records[0].failed && !records[0].running);
    let render = &shown.items.last().unwrap().render;
    assert!(render.work["all"].phrases.is_empty());
    assert!(
        render.activity.iter().all(|line| !line.failed),
        "no failed step for a command the call's cleanup stopped"
    );

    page.entries.extend([
        command_entry(4, 2, "broken", "Running"),
        command_entry(5, 2, "broken", "Failed"),
    ]);
    storage::replay_fixture(&store.db, task, &page, "lead").unwrap();
    let shown = store.thread_open(task, 40).unwrap();
    let records = command_records(&shown.items);
    assert_eq!(records.len(), 2);
    assert!(records[1].failed && !records[1].unobserved);
    let render = &shown.items.last().unwrap().render;
    assert!(render.work["all"]
        .phrases
        .iter()
        .any(|p| p.noun == "failed" && p.count == 1));
    assert!(render.activity.iter().any(|line| line.failed));
}

#[test]
fn reopening_old_tool_rows_repairs_the_cached_branch_once_without_changing_evidence() {
    let (root, store, task) = project();
    let mut page = store.timeline(task, None, 40).unwrap();
    page.chapters = vec![completed(2, "worker", Some(1))];
    let start = command_entry(2, 2, "command", "Running");
    let end = command_entry(4, 2, "command", "Completed");
    page.entries.extend([
        start.clone(),
        row_fixture(3, 2, TimelineKind::Output, ""),
        end.clone(),
    ]);
    storage::replay_fixture(&store.db, task, &page, "lead").unwrap();
    let before = store.thread_open(task, 40).unwrap();
    store.db.execute("DELETE FROM thread_rows WHERE task_id=?1 AND json_extract(data,'$.payload.kind')='tool'", [task]).unwrap();
    for entry in [start, end] {
        let mut row = assembled(&entry);
        row.id = format!("event-{}", entry.seq);
        store.db.execute("INSERT INTO thread_rows(task_id,id,ordinal,attempt_id,segment,data) VALUES(?1,?2,?3,2,2,?4)", rusqlite::params![task,row.id,entry.seq,serde_json::to_string(&row).unwrap()]).unwrap();
    }
    // Model a stale saved render; opening must publish a revision, not just
    // change an in-memory view or rewrite the provider's evidence.
    store.db.execute("UPDATE thread_items SET data=json_set(data,'$.render.activity[0].verb','Running') WHERE task_id=?1 AND id='branch-2'", [task]).unwrap();
    let journal: i64 = store
        .db
        .query_row(
            "SELECT count(*) FROM timeline_entries WHERE task_id=?1",
            [task],
            |r| r.get(0),
        )
        .unwrap();
    drop(store);
    let store = Store::open(&root.path().join("tasks.sqlite")).unwrap();
    let repaired = store.thread_open(task, 40).unwrap();
    assert_eq!(command_records(&repaired.items).len(), 1);
    assert!(!command_records(&repaired.items)[0].running);
    assert!(repaired.head_revision > before.head_revision);
    let delta = store.thread_changes(task, before.head_revision).unwrap();
    assert_eq!(delta.items.len(), 1);
    assert!(delta.items[0]
        .render
        .activity
        .iter()
        .all(|a| a.verb != "Running"));
    assert_eq!(
        store.thread_open(task, 40).unwrap().head_revision,
        repaired.head_revision
    );
    assert_eq!(
        store
            .db
            .query_row(
                "SELECT count(*) FROM timeline_entries WHERE task_id=?1",
                [task],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
        journal
    );
}
