//! What each provider event leaves in a task's timeline: the titles, details,
//! final answers and stream endings that capture writes for it.
#![cfg(target_os = "macos")]
use super::{ApprovalDecision, ProviderEvent};
use crate::antigravity::{AntigravityApproval, AntigravityEvent};
use crate::claude::{ClaudeApproval, ClaudeEvent};
use crate::codex::{CodexApproval, CodexEvent};
use crate::content::{ContentEvent, ContentKind, ContentOperation, ContentStatus};
use crate::orchestration::Activity;
use crate::timeline::{TimelineEntry, TimelineKind, TimelineReference};
use crate::{Attempt, Store, Task};
use serde_json::json;

struct Capture {
    _root: tempfile::TempDir,
    store: Store,
    task: Task,
    attempt: Attempt,
    cursor: i64,
}

impl Capture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        std::fs::create_dir(&workspace).unwrap();
        let mut store = Store::open(&root.path().join("tasks.sqlite")).unwrap();
        let task = store
            .create_task("Capture provider events", &workspace)
            .unwrap();
        let attempt = serde_json::from_value(json!({"id":42,"task_id":task.id,"assignment":{"model":{"provider":"openai","account":"local","product":"codex","model":"fixture"},"role":"review","billing":"Subscription","writes_workspace":false},"reason":"test capture","started_ms":0,"ended_ms":null,"last_seq":0,"stop_requested":null,"outcome":null,"stop":null,"previous_attempt":null,"previous_seq":null,"input_checkpoint":null})).unwrap();
        // Capture names the attempt in each entry, so it must be saved.
        store
            .db
            .execute(
                "INSERT INTO attempts(id,task_id,data) VALUES(?1,?2,?3)",
                rusqlite::params![42, task.id, crate::store::encode(&attempt).unwrap()],
            )
            .unwrap();
        store.begin_timeline_turn(task.id).unwrap();
        let cursor = store.timeline(task.id, None, 200).unwrap().cursor;
        Self {
            _root: root,
            store,
            task,
            attempt,
            cursor,
        }
    }

    // Sends one event and returns what it added to the timeline.
    fn send(&mut self, event: ProviderEvent<'_>) -> Vec<TimelineEntry> {
        self.store
            .capture_activity(&Activity::Provider {
                attempt: &self.attempt,
                event,
            })
            .unwrap();
        self.store.flush_timeline().unwrap();
        let page = self
            .store
            .timeline(self.task.id, Some(&self.cursor), 200)
            .unwrap();
        self.cursor = page.cursor;
        page.entries
    }

    // Opens a streaming block, so a later event shows whether it ended it.
    fn stream(&mut self) {
        let start = content(ContentOperation::Start, "");
        let append = content(ContentOperation::Append, "streamed");
        self.send(ProviderEvent::Codex(&CodexEvent::Content(start)));
        self.send(ProviderEvent::Codex(&CodexEvent::Content(append)));
    }
}

fn content(operation: ContentOperation, text: &str) -> ContentEvent {
    ContentEvent::new(
        "turn-1".into(),
        "out".into(),
        ContentKind::Output,
        operation,
        text.into(),
    )
}

fn titles(entries: &[TimelineEntry]) -> Vec<(TimelineKind, &str, &str)> {
    entries
        .iter()
        .map(|e| (e.kind, e.text.as_str(), e.detail.as_str()))
        .collect()
}

fn ended(entries: &[TimelineEntry]) -> Option<ContentStatus> {
    entries
        .iter()
        .filter_map(|e| e.stream.as_ref())
        .find(|s| s.operation == ContentOperation::End)
        .map(|s| s.status)
}

#[test]
fn approval_events_keep_their_titles_and_details() {
    let mut c = Capture::new();
    let command = CodexApproval::fixture("execCommand", json!({"command":"ls","reason":"look"}));
    let reason = CodexApproval::fixture("applyPatch", json!({"reason":"edit"}));
    let bare = CodexApproval::fixture("permissions", json!({}));
    for (approval, detail) in [(&command, "ls"), (&reason, "edit"), (&bare, "permissions")] {
        let entries = c.send(ProviderEvent::Codex(&CodexEvent::Approval(
            approval.clone(),
        )));
        assert_eq!(
            titles(&entries),
            [(TimelineKind::Approval, "Awaiting approval", detail)]
        );
    }
    let entries = c.send(ProviderEvent::Codex(&CodexEvent::ApprovalRevoked(bare)));
    assert_eq!(
        titles(&entries),
        [(
            TimelineKind::Approval,
            "Provider resolved approval request",
            ""
        )]
    );
    for (decision, title) in [
        (ApprovalDecision::Approve, "Approval sent"),
        (ApprovalDecision::Decline, "Denial sent"),
        (ApprovalDecision::Cancel, "Approval request cancelled"),
    ] {
        let event = CodexEvent::ApprovalResolved {
            request_id: json!(1),
            decision,
        };
        assert_eq!(
            titles(&c.send(ProviderEvent::Codex(&event))),
            [(TimelineKind::Approval, title, "")]
        );
    }

    let params = json!({"tool_name":"Write"});
    let claude = ClaudeApproval::fixture(params.clone());
    let entries = c.send(ProviderEvent::Claude(&ClaudeEvent::Approval(
        claude.clone(),
    )));
    assert_eq!(
        titles(&entries),
        [(
            TimelineKind::Approval,
            "Awaiting Claude tool approval",
            params.to_string().as_str()
        )]
    );
    let agy = AntigravityApproval {
        attempt_id: 42,
        turn_id: "t".into(),
        params: params.clone(),
    };
    let entries = c.send(ProviderEvent::Antigravity(&AntigravityEvent::Approval(
        agy.clone(),
    )));
    assert_eq!(
        titles(&entries),
        [(
            TimelineKind::Approval,
            "Awaiting Antigravity tool approval",
            params.to_string().as_str()
        )]
    );
    for (decision, claude_title, agy_title) in [
        (
            Some(ApprovalDecision::Approve),
            "Claude approval sent",
            "Antigravity approval sent",
        ),
        (
            Some(ApprovalDecision::Decline),
            "Claude denial sent",
            "Antigravity denial sent",
        ),
        (
            Some(ApprovalDecision::Cancel),
            "Claude approval request cancelled",
            "Antigravity approval request cancelled",
        ),
        (
            None,
            "Claude approval request cancelled",
            "Antigravity approval request cancelled",
        ),
    ] {
        let event = ClaudeEvent::ApprovalResolved {
            request: claude.clone(),
            decision,
        };
        assert_eq!(
            titles(&c.send(ProviderEvent::Claude(&event))),
            [(TimelineKind::Approval, claude_title, "")]
        );
        let event = AntigravityEvent::ApprovalResolved {
            request: agy.clone(),
            decision,
        };
        assert_eq!(
            titles(&c.send(ProviderEvent::Antigravity(&event))),
            [(TimelineKind::Approval, agy_title, "")]
        );
    }
}

#[test]
fn plans_and_subagent_progress_become_their_own_entries() {
    let mut c = Capture::new();
    let plan = CodexEvent::Plan(vec![("Read the code".into(), "completed".into())]);
    assert_eq!(
        titles(&c.send(ProviderEvent::Codex(&plan))),
        [(
            TimelineKind::Explanation,
            "Agent work plan",
            "Read the code · completed"
        )]
    );
    let progress = ClaudeEvent::SubagentProgress {
        run_id: 7,
        text: "half way".into(),
    };
    let entries = c.send(ProviderEvent::Claude(&progress));
    assert_eq!(
        titles(&entries),
        [(TimelineKind::Tool, "Subagent progress", "half way")]
    );
    assert!(matches!(
        entries[0].reference,
        Some(TimelineReference::Tool(7))
    ));
}

#[test]
fn turns_end_open_streams_except_antigravity_which_reports_its_answer() {
    use crate::{antigravity, claude, codex};
    let mut c = Capture::new();
    c.stream();
    let running = CodexEvent::Turn {
        id: "t".into(),
        status: codex::TurnStatus::Running,
    };
    assert!(c.send(ProviderEvent::Codex(&running)).is_empty());
    let done = CodexEvent::Turn {
        id: "t".into(),
        status: codex::TurnStatus::Completed,
    };
    assert_eq!(
        ended(&c.send(ProviderEvent::Codex(&done))),
        Some(ContentStatus::Complete)
    );

    c.stream();
    let running = ClaudeEvent::Turn {
        id: "t".into(),
        status: claude::TurnStatus::Running,
    };
    assert!(c.send(ProviderEvent::Claude(&running)).is_empty());
    let stopped = ClaudeEvent::Turn {
        id: "t".into(),
        status: claude::TurnStatus::Interrupted,
    };
    assert_eq!(
        ended(&c.send(ProviderEvent::Claude(&stopped))),
        Some(ContentStatus::Interrupted)
    );

    c.stream();
    let failed = AntigravityEvent::Turn {
        number: 2,
        status: antigravity::TurnStatus::Failed,
        summary: "unused".into(),
    };
    assert!(c.send(ProviderEvent::Antigravity(&failed)).is_empty());
    let done = AntigravityEvent::Turn {
        number: 2,
        status: antigravity::TurnStatus::Completed,
        summary: "Antigravity answer".into(),
    };
    let entries = c.send(ProviderEvent::Antigravity(&done));
    assert_eq!(ended(&entries), None);
    assert!(entries
        .iter()
        .any(|e| e.kind == TimelineKind::Explanation && e.text == "Antigravity answer"));
}

#[test]
fn final_answers_are_kept_and_partial_text_is_skipped() {
    let mut c = Capture::new();
    let final_message = CodexEvent::Message {
        item_id: "m".into(),
        text: "Codex answer".into(),
        complete: true,
        final_answer: true,
    };
    let claude_final = ClaudeEvent::FinalAnswer {
        text: "Claude answer".into(),
    };
    for event in [
        ProviderEvent::Codex(&final_message),
        ProviderEvent::Claude(&claude_final),
    ] {
        let entries = c.send(event);
        assert!(
            entries.iter().all(|e| e.kind == TimelineKind::Explanation),
            "{entries:?}"
        );
        assert!(!entries.is_empty());
    }
    let partial = CodexEvent::Message {
        item_id: "p".into(),
        text: "partial".into(),
        complete: false,
        final_answer: true,
    };
    let summary = CodexEvent::ReasoningSummaryDelta {
        item_id: "r".into(),
        summary_index: 0,
        text: "thinking".into(),
    };
    let output = CodexEvent::CommandOutputDelta {
        item_id: "o".into(),
        text: "out".into(),
    };
    let claude_text = ClaudeEvent::Message {
        text: "partial".into(),
    };
    let agy_text = AntigravityEvent::Text("partial".into());
    for event in [
        ProviderEvent::Codex(&partial),
        ProviderEvent::Codex(&summary),
        ProviderEvent::Codex(&output),
        ProviderEvent::Claude(&claude_text),
        ProviderEvent::Antigravity(&agy_text),
    ] {
        assert!(c.send(event).is_empty());
    }
    let claude_output = ClaudeEvent::Content(content(ContentOperation::Replace, "claude out"));
    let agy_output = AntigravityEvent::Content(content(ContentOperation::Replace, "agy out"));
    for (event, text) in [
        (ProviderEvent::Claude(&claude_output), "claude out"),
        (ProviderEvent::Antigravity(&agy_output), "agy out"),
    ] {
        assert!(c
            .send(event)
            .iter()
            .any(|e| e.kind == TimelineKind::Output && e.text == text));
    }
}

#[test]
fn final_responses_are_prose_and_command_output_stays_output() {
    use crate::antigravity::TurnStatus;
    let mut c = Capture::new();
    let codex = CodexEvent::Message {
        item_id: "final-message".into(),
        text: "Codex final response".into(),
        complete: true,
        final_answer: true,
    };
    let claude = ClaudeEvent::FinalAnswer {
        text: "Claude role report".into(),
    };
    let agy = AntigravityEvent::Turn {
        number: 1,
        status: TurnStatus::Completed,
        summary: "Antigravity final response".into(),
    };
    let output = CodexEvent::Content(ContentEvent::new(
        "turn".into(),
        "command".into(),
        ContentKind::Output,
        ContentOperation::Replace,
        "command stdout".into(),
    ));
    let mut entries = Vec::new();
    for event in [
        ProviderEvent::Codex(&codex),
        ProviderEvent::Claude(&claude),
        ProviderEvent::Antigravity(&agy),
        ProviderEvent::Codex(&output),
    ] {
        entries.extend(c.send(event));
    }
    let prose: Vec<_> = entries
        .iter()
        .filter(|e| e.kind == TimelineKind::Explanation)
        .map(|e| e.text.as_str())
        .collect();
    assert_eq!(
        prose,
        [
            "Codex final response",
            "Claude role report",
            "Antigravity final response"
        ]
    );
    assert!(entries
        .iter()
        .any(|e| e.kind == TimelineKind::Output && e.text == "command stdout"));
    assert!(!entries.iter().any(|e| e.kind == TimelineKind::Answer));
}
