use super::projection::{Input, Row, PROGRESS_ROWS};
use super::*;
use crate::content::{ContentOperation, ContentStatus};
use crate::timeline::TimelinePage;
use crate::timeline::TimelineStream;
use crate::{timeline, Effort, Store};

#[test]
fn recorded_586_events_match_materialized_items_in_full() {
    let mut recorded: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/RecordedTask4.json")).unwrap();
    // The original DB export retained the JSON quotes around the saved state.
    recorded["task"]["state"] =
        serde_json::from_str(recorded["task"]["state"].as_str().unwrap()).unwrap();
    recorded["cursor"] = recorded["cursor"]["seq"].clone();
    let page: TimelinePage = serde_json::from_value(recorded).unwrap();
    assert_eq!(page.entries.len(), 586);
    let mut input = Input {
        task: Some(page.task.clone()),
        lead_role: Some("role-1".into()),
        chapters: page
            .chapters
            .iter()
            .map(|c| (c.attempt_id, c.clone()))
            .collect(),
        messages: page
            .messages
            .iter()
            .map(|m| (m.message_id, m.clone()))
            .collect(),
        ..Default::default()
    };
    let mut indices = BTreeMap::new();
    for event in &page.entries {
        let next = input.rows.len();
        let index = *indices.entry(Row::key(event)).or_insert_with(|| {
            input.rows.push(Row::new(event));
            next
        });
        input.rows[index].apply(event);
    }
    for row in &mut input.rows {
        if row.status == Some(ContentStatus::Streaming) {
            row.status = Some(ContentStatus::Interrupted);
        }
    }
    assert_eq!(input.rows.len(), 270);
    let actual = projection::items(&input);
    let expected: Vec<Item> =
        serde_json::from_str(include_str!("fixtures/RecordedTask4Items.json")).unwrap();
    assert_eq!(actual.len(), 20);
    for (index, (actual, expected)) in actual.iter().zip(&expected).enumerate() {
        assert_eq!(
            serde_json::to_value(actual).unwrap(),
            serde_json::to_value(expected).unwrap(),
            "item {index}"
        );
    }
    let (_root, store, task) = project();
    storage::replay_fixture(&store.db, task, &page, "role-1").unwrap();
    let page = store.thread_open(task, 40).unwrap();
    assert_eq!(page.total, 20);
    assert_eq!(page.items.len(), expected.len());
    assert!(page
        .items
        .windows(2)
        .all(|pair| pair[0].ordinal < pair[1].ordinal));
    for (index, (actual, expected)) in page.items.iter().zip(&expected).enumerate() {
        assert_eq!(
            serde_json::to_value(&actual.value).unwrap(),
            serde_json::to_value(expected).unwrap(),
            "stored item {index}"
        );
    }
}

fn project() -> (tempfile::TempDir, Store, i64) {
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    let mut store = Store::open(&root.path().join("tasks.sqlite")).unwrap();
    let task = store
        .create_task("Inspect the actual task history", &workspace)
        .unwrap();
    (root, store, task.id)
}

#[test]
fn queue_keeps_pending_receipts_in_order_even_before_deleted_was_recorded() {
    let (_root, store, task) = project();
    let head = store.thread_open(task, 40).unwrap().head_revision;
    for (id, state, deleted) in [
        (5, "pending", Some(false)),
        (4, "pending", Some(true)),
        (3, "cancelled", None),
        (2, "delivered", None),
        (1, "pending", None),
    ] {
        let mut data = serde_json::json!({"message_id": id, "state": state, "text": "message"});
        if let Some(deleted) = deleted {
            data["deleted"] = deleted.into();
        }
        store
            .db
            .execute(
                "INSERT INTO thread_facts(task_id,kind,id,data) VALUES(?1,'message',?2,?3)",
                rusqlite::params![task, id, data.to_string()],
            )
            .unwrap();
    }
    for queue in [
        store.thread_open(task, 40).unwrap().queued,
        store.thread_changes(task, head).unwrap().queued,
    ] {
        assert_eq!(
            queue
                .iter()
                .map(|row| row.receipt.message_id)
                .collect::<Vec<_>>(),
            [1, 5]
        );
    }
}

#[test]
fn a_long_first_request_shows_past_the_journal_detail_limit() {
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    let mut store = Store::open(&root.path().join("tasks.sqlite")).unwrap();
    // 3000 bytes: past the 2048-byte detail limit, within the text limit.
    let request = "검토".repeat(500);
    let task = store.create_task(&request, &workspace).unwrap();
    let page = store.thread_open(task.id, 40).unwrap();
    let shown = page.items.iter().find_map(|item| match &item.value {
        Item::User(message) => Some(message.text.clone()),
        _ => None,
    });
    assert_eq!(shown, Some(request));
}

#[test]
fn question_cursor_round_trips_through_find_pages_and_changes() {
    let (_root, store, task) = project();
    let head = store.thread_open(task, 40).unwrap().head_revision;
    store
        .thread_runtime(task, false, Some("Unique question"))
        .unwrap();
    let hits = store
        .thread_find(task, "Unique question", None)
        .unwrap()
        .matches;
    let [hit] = hits.as_slice() else {
        panic!("expected one question")
    };
    assert_eq!(hit.ordinal, 9_007_199_254_740_991);
    let changes = store.thread_changes(task, head).unwrap();
    assert_eq!(changes.items.last().unwrap().ordinal, hit.ordinal);
    let latest = store.thread_open(task, 1).unwrap();
    assert_eq!(latest.items[0].ordinal, hit.ordinal);
    let around = store.thread_around(task, hit.ordinal, 1).unwrap();
    assert_eq!(around.items[0].id, hit.id);
    assert_eq!(around.has_later, Some(false));
    let before = store.thread_earlier(task, hit.ordinal, 1).unwrap();
    let previous = before.items[0].ordinal;
    assert!(previous < hit.ordinal);
    let later = store.thread_later(task, previous, 1).unwrap();
    assert_eq!(later.items[0].id, hit.id);
    assert_eq!(later.has_later, Some(false));
    assert!(store
        .thread_later(task, hit.ordinal, 1)
        .unwrap()
        .items
        .is_empty());
}

#[test]
fn lead_questions_discard_legacy_branch_origin() {
    let (_root, store, task) = project();
    store
        .thread_runtime(task, false, Some("Lead question"))
        .unwrap();
    // Older caches guessed the question's author from the preceding branch.
    store.db.execute("UPDATE thread_items SET data=json_set(data,'$.render.question_from',json('{\"role\":\"Coding\",\"symbol\":\"code\",\"failed\":false}')) WHERE task_id=?1 AND json_type(data,'$.value.text')='text'", [task]).unwrap();
    let page = store.thread_open(task, 40).unwrap();
    assert!(page
        .items
        .iter()
        .any(|item| matches!(item.value, Item::Question { .. })));
    for item in page.items {
        assert!(serde_json::to_value(item).unwrap()["render"]
            .get("question_from")
            .is_none());
    }
}

#[test]
fn pages_count_display_items_and_deltas_keep_updates_deletions_and_revisions() {
    let (_root, mut store, task) = project();
    let opening = store.thread_open(task, 40).unwrap();
    assert_eq!(opening.total, 1);
    let tx = store.db.transaction().unwrap();
    for n in 0..85 {
        timeline::append(
            &tx,
            task,
            timeline::entry(TimelineKind::Waiting, format!("Notice {n}")),
        )
        .unwrap();
    }
    tx.commit().unwrap();
    let page = store.thread_open(task, 40).unwrap();
    assert_eq!(page.items.len(), 40);
    assert_eq!(page.total, 86);
    assert!(page.has_earlier);
    let older = store
        .thread_earlier(task, page.items[0].ordinal, 40)
        .unwrap();
    assert_eq!(older.items.len(), 40);
    assert!(older.items.last().unwrap().ordinal < page.items[0].ordinal);
    let first = store
        .thread_earlier(task, older.items[0].ordinal, 40)
        .unwrap();
    assert_eq!(first.items.len(), 6);
    assert!(!first.has_earlier);
    let changes = store.thread_changes(task, opening.head_revision).unwrap();
    assert_eq!(changes.items.len(), 85);
    assert_eq!(changes.head_revision, page.head_revision);
    assert!(changes
        .items
        .iter()
        .all(|i| i.revision > opening.head_revision));
    assert!(store
        .thread_changes(task, changes.head_revision)
        .unwrap()
        .items
        .is_empty());

    store
        .thread_runtime(task, false, Some("Choose an approach"))
        .unwrap();
    let question = store.thread_changes(task, changes.head_revision).unwrap();
    let question_id = question.items.last().unwrap().id.clone();
    assert!(question_id.starts_with("question-"));
    store
        .thread_runtime(task, false, Some("Choose the revised approach"))
        .unwrap();
    let edited = store.thread_changes(task, question.head_revision).unwrap();
    assert_eq!(edited.items.last().unwrap().id, question_id);
    assert!(edited.head_revision > question.head_revision);
    store.thread_runtime(task, false, None).unwrap();
    let removed = store.thread_changes(task, edited.head_revision).unwrap();
    assert_eq!(
        removed.deleted.as_slice(),
        std::slice::from_ref(&question_id)
    );
    assert!(removed.head_revision > edited.head_revision);
    assert_eq!(store.thread_open(task, 40).unwrap().total, 86);
    store
        .thread_runtime(task, false, Some("A new question"))
        .unwrap();
    let coalesced = store.thread_changes(task, edited.head_revision).unwrap();
    assert_eq!(
        coalesced.deleted.as_slice(),
        std::slice::from_ref(&question_id)
    );
    assert_ne!(coalesced.items.last().unwrap().id, question_id);
    assert!(store
        .thread_changes(task, coalesced.head_revision + 1)
        .is_err());
    assert!(store.thread_open(task, 201).is_err());
    assert!(store.thread_open(task, 0).is_err());
}

#[test]
fn find_counts_shown_words_and_pages_reach_around_and_after_a_match() {
    let (_root, mut store, task) = project();
    let tx = store.db.transaction().unwrap();
    for n in 0..85 {
        let text = match n {
            3 => "Café CAFÉ café".to_owned(),
            7 => "Say \"quoted\" and \\slash\\".to_owned(),
            9 => "커밋 메시지 커밋".to_owned(),
            30 => "İstanbul".to_owned(),
            n => format!("Notice {n}"),
        };
        timeline::append(&tx, task, timeline::entry(TimelineKind::Waiting, text)).unwrap();
    }
    tx.commit().unwrap();
    store.thread_open(task, 40).unwrap();

    let counts = |query: &str| -> Vec<usize> {
        store
            .thread_find(task, query, None)
            .unwrap()
            .matches
            .iter()
            .map(|m| m.count)
            .collect()
    };
    // Case folds beyond ASCII, and JSON escapes never hide a match.
    assert_eq!(counts(" CAFÉ "), [3]);
    assert_eq!(counts("\"quoted\""), [1]);
    assert_eq!(counts("\\slash"), [1]);
    assert_eq!(counts("커밋"), [2]);
    assert_eq!(counts("İstanbul"), [1]);
    // Search punctuation literally.
    assert!(counts("notice_1").is_empty());
    assert!(counts("100%").is_empty());
    // Field names in the saved JSON are not words the thread shows.
    assert!(counts("waiting").is_empty());
    assert!(counts("  ").is_empty());
    let notices = store.thread_find(task, "notice 1", None).unwrap().matches;
    assert_eq!(notices.len(), 11);
    assert!(notices
        .windows(2)
        .all(|pair| pair[0].ordinal < pair[1].ordinal));

    let target = store.thread_find(task, "notice 52", None).unwrap().matches[0].ordinal;
    let around = store.thread_around(task, target, 40).unwrap();
    assert!(around.items.iter().any(|item| item.ordinal == target));
    assert_eq!(around.items.len(), 40);
    assert!(around.has_earlier);
    assert_eq!(around.has_later, Some(true));
    let last = around.items.last().unwrap().ordinal;
    let later = store.thread_later(task, last, 200).unwrap();
    assert!(later.items[0].ordinal > last);
    assert_eq!(later.has_later, Some(false));
    assert_eq!(
        around.items.len()
            + later.items.len()
            + store
                .thread_earlier(task, around.items[0].ordinal, 200)
                .unwrap()
                .items
                .len(),
        86
    );
    assert!(store.thread_open(task, 40).unwrap().has_later.is_none());
}

#[test]
fn find_keeps_complete_markdown_across_pages_and_never_rewrites_the_users_words() {
    let (_root, store, task) = project();
    store.thread_open(task, 40).unwrap();
    let literal = store.thread_find(task, "actual task", None).unwrap();
    let user = &literal.matches[0];
    assert_eq!(user.count, 1);
    assert!(user.markdown.is_empty());
    let source = "**검사** 통과 [문서](https://example.test) **İ**abc &#90;OO";
    let long = format!("{}{source}", "문".repeat(100_000));
    for (id, ordinal, text) in [("a", 500, long.as_str()), ("b", 400, source)] {
        let content = Content::new(Item::Question {
            id: id.into(),
            text: text.into(),
            author: None,
        });
        store.db.execute(
            "INSERT INTO thread_items(task_id,id,ordinal,revision,unit,data) VALUES(?1,?2,?3,1,?2,?4)",
            rusqlite::params![task,id,ordinal,crate::store::encode(&content).unwrap()],
        ).unwrap();
    }
    for query in ["검사 통과", "ZOO", "i\u{307}ab"] {
        let first = store.thread_find(task, query, None).unwrap();
        assert_eq!(first.matches.len(), 1);
        assert_eq!(first.matches[0].count, 0);
        assert_eq!(first.matches[0].markdown, std::slice::from_ref(&long));
        assert_eq!(first.next.as_deref(), Some("a"));
        let rest = store
            .thread_find(task, query, first.next.as_deref())
            .unwrap();
        assert_eq!(rest.matches.len(), 1);
        assert_eq!(rest.matches[0].markdown, [source]);
        assert!(rest.next.is_none());
    }
}

#[test]
fn find_keeps_markdown_with_uppercase_punycode_for_display_text_matching() {
    let (_root, store, task) = project();
    store.thread_open(task, 40).unwrap();
    let source = "https://XN--BCHER-KVA.example";
    let content = Content::new(Item::Question {
        id: "url".into(),
        text: source.into(),
        author: None,
    });
    store.db.execute(
        "INSERT INTO thread_items(task_id,id,ordinal,revision,unit,data) VALUES(?1,'url',500,1,'url',?2)",
        rusqlite::params![task,crate::store::encode(&content).unwrap()],
    ).unwrap();
    let page = store.thread_find(task, "bücher", None).unwrap();
    assert_eq!(page.matches[0].markdown, [source]);
}

#[test]
fn the_whole_conversation_copies_as_markdown_with_one_name_per_run_of_lead_words() {
    let words = |json: serde_json::Value| -> Words { serde_json::from_value(json).unwrap() };
    let lead = |id: &str, text: &str| {
        words(serde_json::json!({"value": {"lead": {"_0": {
        "attemptID": 1, "model": "m", "provider": "p", "kind": "conversation", "startedMs": null,
        "endedMs": null, "segmentID": id, "live": false, "liveLabel": null,
        "blocks": [{"prose": {"id": id, "text": text, "streaming": false, "interrupted": false, "author": null}}]}}},
        "summary_text": null}))
    };
    let items = [
        words(
            serde_json::json!({"value": {"user": {"id": "u", "delivery": null,
            "text": "Fix it\n\nAttached files (saved local copies):\n[{\"name\":\"a.png\",\"path\":\"/a.png\"}]"}},
            "summary_text": null}),
        ),
        lead("1", "Looking."),
        lead("2", " Done. "),
        words(
            serde_json::json!({"value": {"notice": {"id": "n", "text": "Stopped"}}, "summary_text": null}),
        ),
        lead("3", "Again."),
    ];
    let mut parts = vec![];
    let mut named = false;
    for item in &items {
        item.markdown("Lead", &mut named, &mut parts);
    }
    assert_eq!(
        parts.join("\n\n"),
        "**You**\n\nFix it\n\n- a.png\n\n**Lead**\n\nLooking.\n\nDone.\n\nStopped\n\n**Lead**\n\nAgain."
    );
    assert_eq!(items[0].shown().plain, ["Fix it"]);
    assert!(items[0].shown().markdown.is_empty());
    assert_eq!(items[1].shown().markdown, ["Looking."]);
}

#[test]
fn item_writes_roll_back_with_the_journal_and_old_tasks_backfill_once() {
    let (_root, mut store, task) = project();
    let before = store.thread_open(task, 40).unwrap();
    {
        let tx = store.db.transaction().unwrap();
        timeline::append(
            &tx,
            task,
            timeline::entry(TimelineKind::Waiting, "Rolled back".into()),
        )
        .unwrap();
    }
    let after = store.thread_open(task, 40).unwrap();
    assert_eq!(after.head_revision, before.head_revision);
    assert_eq!(after.total, before.total);
    for table in [
        "thread_items",
        "thread_rows",
        "thread_facts",
        "thread_heads",
    ] {
        store
            .db
            .execute(&format!("DELETE FROM {table} WHERE task_id=?1"), [task])
            .unwrap();
    }
    let tx = store.db.transaction().unwrap();
    timeline::append(
        &tx,
        task,
        timeline::entry(TimelineKind::Waiting, "Before opening".into()),
    )
    .unwrap();
    tx.commit().unwrap();
    assert_eq!(
        store
            .db
            .query_row("SELECT count(*) FROM thread_heads", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        0
    );
    let first = store.thread_open(task, 40).unwrap();
    assert_eq!(first.total, 2);
    let second = store.thread_open(task, 40).unwrap();
    assert_eq!(first.head_revision, second.head_revision);
    assert_eq!(
        serde_json::to_value(first.items).unwrap(),
        serde_json::to_value(second.items).unwrap()
    );
}

fn chapter_fixture(attempt: i64, role: &str, parent: Option<i64>) -> AttemptChapter {
    serde_json::from_value(serde_json::json!({
        "attempt_id":attempt,"source":{"attempt_id":attempt,"role":role,"provider":"openai","model":"fixture"},
        "role_name":role,"role_symbol":"code","instructions":"Fix the greeting","parent_attempt":parent,
        "started_ms":attempt,"ended_ms":null,"end_reason":null
    })).unwrap()
}
fn row_fixture(seq: i64, attempt: i64, kind: TimelineKind, text: &str) -> TimelineEntry {
    let mut value = timeline::entry(kind, text.into());
    value.seq = seq;
    value.source = Some(chapter_fixture(attempt, "lead", None).source);
    value
}
fn prose(items: &[Item]) -> Vec<String> {
    items
        .iter()
        .flat_map(|item| match item {
            Item::Lead { lead } => lead.blocks.as_slice(),
            _ => &[],
        })
        .filter_map(|b| match b {
            Block::Prose { text, .. } => Some(text.clone()),
            _ => None,
        })
        .collect()
}
#[test]
fn an_answered_team_proposal_shows_its_heading_once() {
    let detail = "Team for this task:\n- Coding: Builds the screens";
    let mut event = row_fixture(1, 1, TimelineKind::Response, "Team for this task");
    event.detail = detail.into();
    let mut row = Row::new(&event);
    row.apply(&event);
    let mut chapter = chapter_fixture(1, "lead", None);
    chapter.ended_ms = Some(2);
    let input = Input {
        rows: vec![row],
        chapters: BTreeMap::from([(1, chapter)]),
        lead_role: Some("lead".into()),
        ..Default::default()
    };
    assert_eq!(prose(&projection::items(&input)), [detail]);
}

#[test]
fn questions_preserve_structured_choices_and_do_not_swallow_short_prefixes() {
    let choices = "- Keep: Keep the current behavior\n- Trim: Trim surrounding whitespace";
    let long = format!("{} Which option?", "검토".repeat(2000));
    for (question, saved, truncated) in [
        (
            "Which approach?".to_owned(),
            "Which approach?".to_owned(),
            false,
        ),
        (long.clone(), "검토".repeat(1365), true),
    ] {
        let mut event = row_fixture(1, 1, TimelineKind::Response, &saved);
        event.detail = choices.into();
        event.truncated = truncated;
        let mut row = Row::new(&event);
        row.apply(&event);
        let mut chapter = chapter_fixture(1, "lead", None);
        chapter.ended_ms = Some(2);
        let mut input = Input {
            rows: vec![row],
            chapters: BTreeMap::from([(1, chapter)]),
            lead_role: Some("lead".into()),
            question: Some(question.clone()),
            ..Default::default()
        };
        let pending = projection::items(&input);
        assert!(prose(&pending).is_empty());
        assert_eq!(
            pending
                .iter()
                .filter(|i| matches!(i,Item::Question{text,..} if text == &question))
                .count(),
            1
        );
        input.question = None;
        assert_eq!(
            prose(&projection::items(&input)),
            [format!("{saved}\n\n{choices}")]
        );
        input.question = Some(long.clone());
        input.rows[0].text = "검토".into();
        input.rows[0].truncated = true;
        assert_eq!(
            prose(&projection::items(&input)),
            [format!("검토\n\n{choices}")]
        );
    }
    let mut input = Input {
        lead_role: Some("lead".into()),
        ..Default::default()
    };
    let mut child = chapter_fixture(2, "lead", Some(1));
    assert!(!input.is_lead(&child));
    // The branch shows the effort its execution ran at, not the crew's current setting.
    child.effort = Some(Effort::Level("high".into()));
    input.chapters.insert(2, child);
    let Some(Item::Branch { branch }) = projection::items(&input).into_iter().next() else {
        panic!("a role call under the Lead projects as a branch");
    };
    assert_eq!(branch.effort, Some(Effort::Level("high".into())));
}

#[test]
fn streaming_branch_keeps_identity_and_only_publishes_changed_content() {
    let (_root, mut store, task) = project();
    let mut page = store.timeline(task, None, 40).unwrap();
    page.chapters.push(chapter_fixture(2, "worker", Some(1)));
    storage::replay_fixture(&store.db, task, &page, "lead").unwrap();
    // This fixture represents a provider capture that is still open.
    store
        .db
        .execute(
            "UPDATE timeline_heads SET capture_open=1 WHERE task_id=?1",
            [task],
        )
        .unwrap();
    store.thread_runtime(task, true, None).unwrap();
    let before = store.thread_open(task, 40).unwrap();
    let opening = before.items[0].clone();
    let id = before.items.last().unwrap().id.clone();
    let mut event = row_fixture(0, 2, TimelineKind::Answer, "Hello");
    event.stream = Some(TimelineStream {
        started_ms: Some(1),
        ended_ms: None,
        turn_id: "turn".into(),
        item_id: "reply".into(),
        part: 0,
        operation: ContentOperation::Replace,
        status: ContentStatus::Streaming,
    });
    for text in ["Hello", "Hello world", "Hello world"] {
        event.text = text.into();
        let tx = store.db.transaction().unwrap();
        timeline::append(&tx, task, event.clone()).unwrap();
        tx.commit().unwrap();
    }
    let changed = store.thread_changes(task, before.head_revision).unwrap();
    assert_eq!(changed.items.len(), 1);
    assert_eq!(changed.items[0].id, id);
    assert_eq!(changed.items[0].revision, before.head_revision + 2);
    assert_eq!(
        store.thread_open(task, 40).unwrap().items[0].revision,
        opening.revision
    );
    // A live branch retains at most the existing 200 progress rows and five compact activity lines.
    for n in 0..205 {
        event.kind = TimelineKind::Thinking;
        event.stream.as_mut().unwrap().item_id = format!("thought-{n}");
        let tx = store.db.transaction().unwrap();
        timeline::append(&tx, task, event.clone()).unwrap();
        tx.commit().unwrap();
    }
    let page = store.thread_open(task, 1).unwrap();
    assert_eq!(page.items[0].id, id);
    assert!(page.items[0].render.activity.len() <= 5);
    let Item::Branch { branch } = &page.items[0].value else {
        panic!()
    };
    let count: usize = branch
        .blocks
        .iter()
        .map(|b| match b {
            Block::Work { steps, .. } => steps.len(),
            _ => 1,
        })
        .sum();
    assert!(count <= PROGRESS_ROWS);
}

#[test]
fn interleaved_roles_merge_without_absorbing_lead_progress() {
    let mut input = Input {
        lead_role: Some("lead".into()),
        running: true,
        chapters: BTreeMap::from([
            (7, chapter_fixture(7, "lead", None)),
            (8, chapter_fixture(8, "worker", Some(7))),
        ]),
        ..Default::default()
    };
    for (seq, attempt, text) in [
        (6, 8, "Worker started"),
        (8, 7, "Lead progress"),
        (9, 8, "Worker finished"),
    ] {
        let event = row_fixture(seq, attempt, TimelineKind::Answer, text);
        let mut row = Row::new(&event);
        row.apply(&event);
        input.rows.push(row);
    }
    let result = projection::items(&input);
    assert_eq!(result.len(), 2);
    let Item::Branch { branch } = &result[0] else {
        panic!()
    };
    let prose: Vec<_> = branch
        .blocks
        .iter()
        .filter_map(|b| match b {
            Block::Prose { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(prose, ["Worker started", "Worker finished"]);
    assert_eq!(self::prose(&result), ["Lead progress"]);
}

// Each recorded answer, a question's reply included, lands in the turn that
// asked; requests still waiting and legacy title-only rows show nothing.
#[test]
fn approval_answers_land_in_the_turn_that_asked() {
    use crate::timeline::{ApprovalAnswer, ApprovalOutcome};
    let mut input = Input {
        lead_role: Some("lead".into()),
        running: true,
        chapters: BTreeMap::from([
            (7, chapter_fixture(7, "lead", None)),
            (8, chapter_fixture(8, "worker", Some(7))),
        ]),
        ..Default::default()
    };
    let replied = |outcome, verb: &str, asked: &str, reply: Option<&str>| {
        Some(TimelinePayload::Approval {
            answer: ApprovalAnswer {
                outcome,
                verb: verb.into(),
                asked: asked.into(),
                question: reply.is_some(),
                reply: reply.map(Into::into),
            },
        })
    };
    let answered = |outcome, verb: &str, asked: &str| replied(outcome, verb, asked, None);
    for (seq, attempt, title, payload) in [
        (1, 8, "Awaiting approval", None),
        (
            2,
            8,
            "Approval sent",
            answered(
                ApprovalOutcome::Allowed,
                "Allowed for this session",
                "cargo test",
            ),
        ),
        (3, 8, "Denial sent", None),
        (
            4,
            8,
            "Claude approval request cancelled",
            answered(ApprovalOutcome::Withdrawn, "Request withdrawn", "git push"),
        ),
        (
            5,
            7,
            "Denial sent",
            answered(ApprovalOutcome::Declined, "Declined", "curl example.com"),
        ),
        (
            6,
            8,
            "Approval sent",
            replied(
                ApprovalOutcome::Answered,
                "Answered",
                "Which branch?",
                Some("main"),
            ),
        ),
    ] {
        let mut event = row_fixture(seq, attempt, TimelineKind::Approval, title);
        event.payload = payload;
        let mut row = Row::new(&event);
        row.apply(&event);
        input.rows.push(row);
    }
    type Shown = (ApprovalOutcome, String, String, Option<String>);
    let answers = |blocks: &[Block]| -> Vec<Shown> {
        blocks
            .iter()
            .filter_map(|b| match b {
                Block::Approval {
                    outcome,
                    verb,
                    asked,
                    question,
                    reply,
                    ..
                } => {
                    assert_eq!(*question, reply.is_some());
                    Some((*outcome, verb.clone(), asked.clone(), reply.clone()))
                }
                _ => None,
            })
            .collect()
    };
    let result = projection::items(&input);
    let Some(Item::Branch { branch }) = result.iter().find(|i| matches!(i, Item::Branch { .. }))
    else {
        panic!("the worker's call is missing")
    };
    assert_eq!(
        answers(&branch.blocks),
        [
            (
                ApprovalOutcome::Allowed,
                "Allowed for this session".into(),
                "cargo test".into(),
                None
            ),
            (
                ApprovalOutcome::Withdrawn,
                "Request withdrawn".into(),
                "git push".into(),
                None
            ),
            (
                ApprovalOutcome::Answered,
                "Answered".into(),
                "Which branch?".into(),
                Some("main".into())
            ),
        ]
    );
    let Some(Item::Lead { lead }) = result.iter().find(|i| matches!(i, Item::Lead { .. })) else {
        panic!("the Lead's turn is missing")
    };
    assert_eq!(
        answers(&lead.blocks),
        [(
            ApprovalOutcome::Declined,
            "Declined".into(),
            "curl example.com".into(),
            None
        )]
    );
}

#[test]
fn interleaved_role_files_keep_paths_and_counts_across_segments() {
    let mut worker = chapter_fixture(8, "worker", Some(7));
    worker.ended_ms = Some(20);
    worker.end_reason = Some(AttemptEndReason::Completed);
    let mut input = Input {
        lead_role: Some("lead".into()),
        chapters: BTreeMap::from([(7, chapter_fixture(7, "lead", None)), (8, worker)]),
        ..Default::default()
    };
    for (seq, attempt, path, additions, deletions) in [
        (1, 8, "history.txt", Some(3), Some(1)),
        (2, 7, "lead.txt", Some(9), Some(0)),
        (3, 8, "history.txt", Some(2), Some(4)),
        (4, 8, "notes.txt", None, None),
        (5, 7, "lead.txt", Some(1), Some(0)),
        (6, 8, "history.txt", Some(1), Some(0)),
    ] {
        let mut event = row_fixture(seq, attempt, TimelineKind::Tool, "");
        event.payload = Some(
            serde_json::from_value(serde_json::json!({
                "kind":"tool","activity":{
                    "turn_id":"turn","item_id":seq.to_string(),"status":"Completed",
                    "metadata":{"kind":"modify","targets":[{"path":path,
                        "additions":additions,"deletions":deletions}],
                        "working_directory":null,"command":null}
                }
            }))
            .unwrap(),
        );
        let mut row = Row::new(&event);
        row.apply(&event);
        input.rows.push(row);
    }
    let result = projection::items(&input);
    let Item::Branch { branch } = &result[0] else {
        panic!("the worker's first segment must remain a branch");
    };
    let files = branch
        .blocks
        .iter()
        .filter_map(|block| match block {
            Block::Files { files, .. } => Some(files),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(files.len(), 1);
    assert_eq!(
        serde_json::to_value(files[0]).unwrap(),
        serde_json::json!([
            {"path":"history.txt","additions":6,"deletions":5},
            {"path":"notes.txt","additions":null,"deletions":null}
        ])
    );
}

#[test]
fn historical_rewinds_follow_the_start_snapshot_on_pages_and_updates() {
    let (_root, store, task) = project();
    let mut page = store.timeline(task, None, 40).unwrap();
    let mut old = chapter_fixture(1, "lead", None);
    old.ended_ms = Some(2);
    old.role_name = Some("Quick".into());
    let mut next = chapter_fixture(2, "lead", None);
    next.ended_ms = Some(3);
    page.chapters = vec![old, next];
    page.entries.extend([
        row_fixture(2, 1, TimelineKind::Answer, "Solo"),
        row_fixture(3, 2, TimelineKind::Answer, "Team"),
    ]);
    storage::replay_fixture(&store.db, task, &page, "lead").unwrap();
    for (id, commit) in [(1, Some("saved")), (2, None)] {
        let data = serde_json::json!({"attempt_id":id,"workspace_snapshot":{"phase":"start","commit":commit}});
        store
            .db
            .execute(
                "INSERT INTO checkpoints(task_id,data) VALUES(?1,?2)",
                rusqlite::params![task, data.to_string()],
            )
            .unwrap();
    }
    for items in [
        store.thread_open(task, 40).unwrap().items,
        store.thread_changes(task, 0).unwrap().items,
    ] {
        let roles: Vec<_> = items
            .iter()
            .filter_map(|item| match &item.value {
                Item::Lead { lead } => Some((lead.attempt_id, lead.rewind_role.as_deref())),
                _ => None,
            })
            .collect();
        assert_eq!(roles, [(1, Some("Quick")), (2, None)]);
    }
}

#[test]
fn a_cited_attempt_finds_its_role_call_in_this_task_only() {
    let (root, store, task) = project();
    let mut page = store.timeline(task, None, 40).unwrap();
    let mut reply = chapter_fixture(3, "worker", None);
    reply.question_for = Some(2);
    reply.question_id = Some(1);
    page.chapters = vec![
        chapter_fixture(1, "lead", None),
        chapter_fixture(2, "worker", Some(1)),
        reply,
    ];
    page.entries.extend([
        row_fixture(2, 1, TimelineKind::Answer, "Lead started"),
        row_fixture(3, 2, TimelineKind::Answer, "Worker report"),
        row_fixture(4, 1, TimelineKind::Answer, "Lead finished"),
        row_fixture(5, 3, TimelineKind::Answer, "Worker answer"),
    ]);
    storage::replay_fixture(&store.db, task, &page, "lead").unwrap();
    let opened = store.thread_open(task, 40).unwrap();
    let call = opened
        .items
        .iter()
        .find(|item| item.id == "branch-2")
        .unwrap()
        .ordinal;
    assert_eq!(store.thread_call(task, 2).unwrap(), Some(call));
    assert_eq!(store.thread_call(task, 3).unwrap(), Some(call));
    assert_eq!(store.thread_call(task, 1).unwrap(), None);
    assert_eq!(store.thread_call(task, 9).unwrap(), None);
    let workspace = root.path().join("other");
    std::fs::create_dir(&workspace).unwrap();
    let mut store = store;
    let other = store.create_task("Another task", &workspace).unwrap().id;
    let mut page = store.timeline(other, None, 40).unwrap();
    page.chapters = vec![
        chapter_fixture(1, "lead", None),
        chapter_fixture(5, "worker", Some(1)),
    ];
    page.entries
        .push(row_fixture(2, 5, TimelineKind::Answer, "Other report"));
    storage::replay_fixture(&store.db, other, &page, "lead").unwrap();
    store.thread_open(other, 40).unwrap();
    assert!(store.thread_call(other, 5).unwrap().is_some());
    assert_eq!(store.thread_call(task, 5).unwrap(), None);
}

#[test]
fn work_summary_counts_paths_once_and_keeps_failure_tone() {
    let mut rows = vec![];
    for (n, (kind, path, status)) in [
        ("read", "api.py", "Completed"),
        ("read", "api.py", "Completed"),
        ("read", "web.py", "Completed"),
        ("search", "src", "Completed"),
        ("modify", "api.py", "Completed"),
        ("command", ".", "Failed"),
    ]
    .iter()
    .enumerate()
    {
        let mut event = row_fixture(n as i64 + 1, 2, TimelineKind::Tool, "");
        event.payload=Some(serde_json::from_value(serde_json::json!({"kind":"tool","activity":{
            "turn_id":"t","item_id":n.to_string(),"status":status,"metadata":{"kind":kind,
            "targets":[{"path":path,"additions":null,"deletions":null}],"working_directory":null,"command":null}
        }})).unwrap());
        let mut row = Row::new(&event);
        row.apply(&event);
        rows.push(row);
    }
    let chapter = chapter_fixture(2, "worker", Some(1));
    let input = Input {
        chapters: BTreeMap::from([(2, chapter.clone())]),
        ..Default::default()
    };
    let item = input.section(&chapter, &rows.iter().collect::<Vec<_>>(), true, true);
    let render = RenderFacts::new(&item);
    let phrases = &render.work["all"].phrases;
    assert_eq!(
        phrases
            .iter()
            .map(|p| (p.verb.as_str(), p.count, p.noun.as_str()))
            .collect::<Vec<_>>(),
        [
            ("Explored", 2, "files"),
            ("", 1, "search"),
            ("Edited", 1, "file"),
            ("", 1, "failed")
        ]
    );
    assert!(matches!(phrases.last().unwrap().tone, Tone::Failed));
}
#[test]
fn browser_steps_read_as_browser_use_not_commands() {
    let rows: Vec<Row> = ["http://localhost:20000/", ""]
        .iter()
        .enumerate()
        .map(|(n, url)| {
            let mut event = row_fixture(n as i64 + 1, 2, TimelineKind::Tool, "");
            let targets = if url.is_empty() {
                serde_json::json!([])
            } else {
                serde_json::json!([{"path":url,"additions":null,"deletions":null}])
            };
            event.payload = Some(serde_json::from_value(serde_json::json!({"kind":"tool","activity":{
                "turn_id":"t","item_id":n.to_string(),"status":"Completed","metadata":{"kind":"browse",
                "targets":targets,"working_directory":null,"command":null}
            }})).unwrap());
            let mut row = Row::new(&event);
            row.apply(&event);
            row
        })
        .collect();
    let chapter = chapter_fixture(2, "worker", Some(1));
    let input = Input {
        chapters: BTreeMap::from([(2, chapter.clone())]),
        ..Default::default()
    };
    let item = input.section(&chapter, &rows.iter().collect::<Vec<_>>(), true, true);
    let render = RenderFacts::new(&item);
    let phrases: Vec<_> = render.work["all"]
        .phrases
        .iter()
        .map(|p| (p.verb.as_str(), p.count, p.noun.as_str()))
        .collect();
    assert_eq!(phrases, [("Browsed", 2, "steps")]);
    let line = render.activity.last().unwrap();
    assert_eq!(
        (line.verb.as_str(), line.text.as_str()),
        ("Browsed", "2 steps")
    );
}
#[test]
fn a_running_multi_line_command_shows_its_first_line() {
    let mut event = row_fixture(1, 2, TimelineKind::Tool, "");
    event.payload = Some(
        serde_json::from_value(serde_json::json!({"kind":"tool","activity":{
            "turn_id":"t","item_id":"c","status":"Running","metadata":{"kind":"command",
            "targets":[],"working_directory":".","command":"cat <<'EOF' > notes.md\nfirst\nEOF"}
        }}))
        .unwrap(),
    );
    let mut row = Row::new(&event);
    row.apply(&event);
    let chapter = chapter_fixture(2, "worker", Some(1));
    let input = Input {
        chapters: BTreeMap::from([(2, chapter.clone())]),
        ..Default::default()
    };
    let item = input.section(&chapter, &[&row], true, true);
    let line = RenderFacts::new(&item).activity.pop().unwrap();
    assert_eq!(
        (line.verb.as_str(), line.text.as_str()),
        ("Running", "cat <<'EOF' > notes.md")
    );
}
#[test]
fn a_problem_names_its_cause_and_keeps_its_text() {
    // A saved stop: the producer recorded its cause.
    let (_root, store, task) = project();
    crate::store::audit(
        &store.db,
        task,
        None,
        "restart_stopped",
        &serde_json::json!({ "released": true }),
    )
    .unwrap();
    let page = store.thread_open(task, 40).unwrap();
    let Some(Item::Problem {
        title,
        detail,
        text,
        ..
    }) = page
        .items
        .iter()
        .map(|i| &i.value)
        .find(|v| matches!(v, Item::Problem { .. }))
    else {
        panic!("a restart stop shows as a problem");
    };
    assert_eq!(title.as_deref(), Some("Interrupted by restart"));
    assert!(detail.as_deref().unwrap().starts_with("The app closed"));
    assert_eq!(Some(text), detail.as_ref());

    let problem = |entry: &TimelineEntry| {
        let mut row = Row::new(entry);
        row.apply(entry);
        match Input::default().trunk_level(&row) {
            Some(Item::Problem {
                title,
                detail,
                text,
                ..
            }) => (title, detail, text),
            other => panic!("expected a problem, got {other:?}"),
        }
    };
    // A sign-out that paused the task: the name comes from the cause, the
    // explanation stays whole.
    let signed_out = crate::providers::Provider::Claude.signed_out();
    let mut paused = timeline::entry(TimelineKind::Error, "Task paused".into());
    paused.detail = signed_out.clone();
    paused.payload = Some(TimelinePayload::Problem {
        cause: ProblemCause::SignedOut,
    });
    assert_eq!(
        problem(&paused),
        (
            Some("Signed out".into()),
            Some(signed_out.clone()),
            signed_out
        )
    );
    // A pause right after the failure it follows keeps no explanation.
    paused.detail.clear();
    paused.payload = Some(TimelinePayload::Problem {
        cause: ProblemCause::Stopped,
    });
    assert_eq!(
        problem(&paused),
        (Some("Task stopped".into()), None, "Task paused".into())
    );
    // An entry saved before causes keeps its own label as the name.
    paused.payload = None;
    assert_eq!(problem(&paused).0.as_deref(), Some("Task paused"));
    // An item saved before names still decodes, with neither field.
    let saved: Item =
        serde_json::from_value(serde_json::json!({"problem":{"id":"event-1","text":"Stopped"}}))
            .unwrap();
    let Item::Problem { title, detail, .. } = saved else {
        panic!("a saved problem decodes as a problem");
    };
    assert_eq!((title, detail), (None, None));
}
#[test]
fn last_output_counts_only_what_the_call_said_or_did() {
    let at = |mut entry: TimelineEntry, ms: i64| {
        entry.at_ms = ms;
        entry
    };
    let stream = |operation, text: &str, ms| {
        let mut entry = at(row_fixture(0, 2, TimelineKind::Output, text), ms);
        entry.stream = Some(TimelineStream {
            started_ms: Some(1),
            ended_ms: None,
            turn_id: "t".into(),
            item_id: "out".into(),
            part: 0,
            operation,
            status: ContentStatus::Streaming,
        });
        entry
    };
    let assembled = |entries: &[TimelineEntry]| {
        let mut row = Row::new(&entries[0]);
        for entry in entries {
            row.apply(entry);
        }
        row
    };
    // Bremen's own notes about the call carry its source but are not output.
    let started = assembled(&[at(
        row_fixture(1, 2, TimelineKind::Task, "Role session started"),
        10,
    )]);
    // A repeated snapshot and the end mark add no output.
    let output = assembled(&[
        stream(ContentOperation::Append, "Hello", 20),
        stream(ContentOperation::Replace, "Hello", 30),
        stream(ContentOperation::End, "", 40),
    ]);
    let cleanup = assembled(&[at(
        row_fixture(
            3,
            2,
            TimelineKind::Cleanup,
            "Confirming tool and write termination",
        ),
        50,
    )]);
    let chapter = chapter_fixture(2, "worker", Some(1));
    let input = Input {
        chapters: BTreeMap::from([(2, chapter.clone())]),
        running: true,
        ..Default::default()
    };
    let Item::Branch { mut branch } = input.section(&chapter, &[&started], true, true) else {
        panic!("a role call projects as a branch");
    };
    assert_eq!(branch.last_output_ms, None);
    input.merge(&mut branch, &[&output, &cleanup]);
    assert_eq!(branch.last_output_ms, Some(20));
    // A tool step is output; a later merge of notes alone keeps the latest.
    let mut tool = at(row_fixture(4, 2, TimelineKind::Tool, ""), 60);
    tool.payload = Some(
        serde_json::from_value(serde_json::json!({"kind":"tool","activity":{
            "turn_id":"t","item_id":"c","status":"Running","metadata":{"kind":"command",
            "targets":[],"working_directory":".","command":"cargo test"}
        }}))
        .unwrap(),
    );
    input.merge(&mut branch, &[&assembled(&[tool])]);
    assert_eq!(branch.last_output_ms, Some(60));
    input.merge(&mut branch, &[&cleanup]);
    assert_eq!(branch.last_output_ms, Some(60));
}
#[path = "contract_tests.rs"]
mod contracts;

fn captured_prose() -> (tempfile::TempDir, Store, i64) {
    let (root, mut store, task) = project();
    let attempt: crate::Attempt = serde_json::from_value(serde_json::json!({
        "id":2,"task_id":task,"assignment":{"model":{"provider":"openai","account":"local","product":"codex","model":"fixture"},"role":"worker","billing":"Subscription","writes_workspace":false},
        "reason":"Capture regression","started_ms":1,"ended_ms":null,"last_seq":0,
        "stop_requested":null,"outcome":null,"stop":null,"previous_attempt":null,"previous_seq":null,"input_checkpoint":null
    })).unwrap();
    let tx = store.db.transaction().unwrap();
    tx.execute(
        "INSERT INTO attempts(id,task_id,data) VALUES(?1,?2,?3)",
        rusqlite::params![attempt.id, task, serde_json::to_string(&attempt).unwrap()],
    )
    .unwrap();
    crate::store::state(&tx, task, crate::TaskState::Running).unwrap();
    tx.execute(
        "UPDATE timeline_heads SET capture_open=1 WHERE task_id=?1",
        [task],
    )
    .unwrap();
    let mut assigned = row_fixture(0, 2, TimelineKind::Assignment, "Agent assigned");
    assigned.payload = Some(TimelinePayload::Assignment { instructions: None });
    timeline::append(&tx, task, assigned).unwrap();
    let mut event = row_fixture(0, 2, TimelineKind::Answer, "Partial answer");
    event.stream = Some(TimelineStream {
        started_ms: Some(1),
        ended_ms: None,
        turn_id: "turn".into(),
        item_id: "reply".into(),
        part: 0,
        operation: ContentOperation::Replace,
        status: ContentStatus::Streaming,
    });
    timeline::append(&tx, task, event).unwrap();
    tx.commit().unwrap();
    (root, store, task)
}
fn captured_prose_state(items: &[ThreadItem]) -> (bool, bool) {
    items
        .iter()
        .find_map(|item| {
            let blocks = match &item.value {
                Item::Branch { branch } => &branch.blocks,
                Item::Lead { lead } => &lead.blocks,
                _ => return None,
            };
            blocks.iter().find_map(|block| match block {
                Block::Prose {
                    text,
                    streaming,
                    interrupted,
                    ..
                } if text == "Partial answer" => Some((*streaming, *interrupted)),
                _ => None,
            })
        })
        .expect("captured prose")
}

#[test]
fn reopened_materialized_streams_publish_interruption_like_backfill() {
    for (state, capture_open) in [
        (crate::TaskState::Blocked, true),
        (crate::TaskState::Interrupted, true),
        (crate::TaskState::Completed, true),
        (crate::TaskState::Waiting, false),
    ] {
        let (root, mut store, task) = captured_prose();
        // A runtime snapshot can already be idle before the persisted boundary
        // changes; repeated runtime values must not skip this normalization.
        store.thread_runtime(task, false, None).unwrap();
        let before = store.thread_open(task, 40).unwrap();
        assert_eq!(captured_prose_state(&before.items), (true, false));
        let journal: Vec<String> = store
            .db
            .prepare("SELECT data FROM timeline_entries WHERE task_id=?1 ORDER BY seq")
            .unwrap()
            .query_map([task], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        let tx = store.db.transaction().unwrap();
        crate::store::state(&tx, task, state).unwrap();
        tx.execute(
            "UPDATE timeline_heads SET capture_open=?2 WHERE task_id=?1",
            rusqlite::params![task, capture_open],
        )
        .unwrap();
        tx.commit().unwrap();
        drop(store);
        let store = Store::open(&root.path().join("tasks.sqlite")).unwrap();
        store.thread_runtime(task, false, None).unwrap();
        let delta = store.thread_changes(task, before.head_revision).unwrap();
        assert_eq!(delta.items.len(), 1);
        assert!(delta.head_revision > before.head_revision);
        assert_eq!(captured_prose_state(&delta.items), (false, true));
        assert_eq!(delta.items[0].id, before.items.last().unwrap().id);
        let reopened = store.thread_open(task, 40).unwrap();
        assert_eq!(captured_prose_state(&reopened.items), (false, true));
        assert_eq!(reopened.head_revision, delta.head_revision);
        assert!(store
            .thread_changes(task, delta.head_revision)
            .unwrap()
            .items
            .is_empty());
        let after: Vec<String> = store
            .db
            .prepare("SELECT data FROM timeline_entries WHERE task_id=?1 ORDER BY seq")
            .unwrap()
            .query_map([task], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(after, journal, "normalization preserves raw evidence");
        for table in [
            "thread_items",
            "thread_rows",
            "thread_facts",
            "thread_heads",
        ] {
            store
                .db
                .execute(&format!("DELETE FROM {table} WHERE task_id=?1"), [task])
                .unwrap();
        }
        let backfilled = store.thread_open(task, 40).unwrap();
        assert_eq!(captured_prose_state(&backfilled.items), (false, true));
    }
}

#[test]
fn open_capture_remains_streaming_during_waiting_and_runtime_transitions() {
    let (_root, mut store, task) = captured_prose();
    let tx = store.db.transaction().unwrap();
    crate::store::state(&tx, task, crate::TaskState::Waiting).unwrap();
    tx.commit().unwrap();
    for (running, question) in [
        (false, None),
        (false, Some("Choose an approach")),
        (true, None),
    ] {
        store.thread_runtime(task, running, question).unwrap();
        let page = store.thread_open(task, 40).unwrap();
        assert_eq!(captured_prose_state(&page.items), (true, false));
    }
    // A closed capture must also settle through the direct page/delta APIs.
    let before = store.thread_open(task, 40).unwrap();
    store
        .db
        .execute(
            "UPDATE timeline_heads SET capture_open=0 WHERE task_id=?1",
            [task],
        )
        .unwrap();
    let delta = store.thread_changes(task, before.head_revision).unwrap();
    assert_eq!(captured_prose_state(&delta.items), (false, true));
}
#[path = "scale_tests.rs"]
mod scale;

#[test]
fn role_sign_out_uses_the_recorded_cause_even_when_the_text_changes() {
    let (_root, store, task) = project();
    let mut page = store.timeline(task, None, 40).unwrap();
    page.chapters.push(chapter_fixture(2, "worker", Some(1)));
    let mut failure = row_fixture(100, 2, TimelineKind::Error, "Translated error");
    failure.source = Some(page.chapters.last().unwrap().source.clone());
    failure.payload = Some(TimelinePayload::Problem {
        cause: ProblemCause::SignedOut,
    });
    page.entries.push(failure);
    storage::replay_fixture(&store.db, task, &page, "lead").unwrap();
    let shown = store.thread_open(task, 40).unwrap();
    assert!(
        shown
            .items
            .iter()
            .any(|row| matches!(&row.value, Item::Branch { branch } if branch.signed_out)),
        "{:?}",
        shown.items
    );
}

#[test]
fn old_delivery_labels_decode_as_states() {
    for (label, state) in [("Not sent", "cancelled"), ("Not started", "pending")] {
        let item: Item = serde_json::from_value(serde_json::json!({
            "user": {"id":"1", "text":"hello", "delivery":label}
        }))
        .unwrap();
        assert_eq!(
            serde_json::to_value(item).unwrap()["user"]["delivery"],
            state
        );
    }
}

#[test]
fn user_messages_split_legacy_attachments_once_and_keep_invalid_lists_as_text() {
    use crate::attachment::ATTACHED_FILES;
    let body = format!("example{ATTACHED_FILES}[{{\"name\":\"a\",\"path\":\"b\"}}]");
    let raw = format!("{body}{ATTACHED_FILES}[{{\"name\":\"a b.png\",\"path\":\"/data/x.png\",\"sha256\":\"a\"}}]");
    let item: Item =
        serde_json::from_value(serde_json::json!({"user":{"id":"1","text":raw}})).unwrap();
    let Item::User(saved) = serde_json::from_value(serde_json::to_value(item).unwrap()).unwrap()
    else {
        unreachable!()
    };
    assert_eq!(saved.text, body);
    assert_eq!(saved.files[0].name, "a b.png");
    assert_eq!(saved.files[0].path, "/data/x.png");
    let malformed = format!("hello{ATTACHED_FILES}[{{\"name\":\"no path\"}}]");
    let saved = UserMessage::new("2".into(), malformed.clone(), None);
    assert_eq!(saved.text, malformed);
    assert!(saved.files.is_empty());
}
