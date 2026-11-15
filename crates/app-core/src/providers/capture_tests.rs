//! What each provider event leaves in a task's timeline: the titles, details,
//! final answers and stream endings that capture writes for it.
#![cfg(target_os = "macos")]
use super::{ApprovalDecision, ProviderEvent};
use crate::claude::{ClaudeApproval, ClaudeEvent};
use crate::codex::{CodexApproval, CodexEvent};
use crate::content::{ContentEvent, ContentKind, ContentOperation, ContentStatus};
use crate::orchestration::Activity;
use crate::timeline::{
    ApprovalAnswer, ApprovalOutcome, TimelineEntry, TimelineKind, TimelinePayload,
    TimelineReference,
};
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

// The recorded answer of each approval entry, or None.
fn answers(entries: &[TimelineEntry]) -> Vec<Option<ApprovalAnswer>> {
    entries
        .iter()
        .map(|e| match &e.payload {
            Some(TimelinePayload::Approval { answer }) => Some(answer.clone()),
            _ => None,
        })
        .collect()
}

fn answered(outcome: ApprovalOutcome, verb: &str, asked: &str) -> Option<ApprovalAnswer> {
    Some(ApprovalAnswer {
        outcome,
        verb: verb.into(),
        asked: asked.into(),
        question: false,
        reply: None,
    })
}

fn replied(
    outcome: ApprovalOutcome,
    verb: &str,
    asked: &str,
    reply: Option<&str>,
) -> Option<ApprovalAnswer> {
    Some(ApprovalAnswer {
        outcome,
        verb: verb.into(),
        asked: asked.into(),
        question: true,
        reply: reply.map(Into::into),
    })
}

#[test]
fn approval_events_keep_their_titles_and_details() {
    let mut c = Capture::new();
    let codex = |method: &str, params| {
        CodexApproval::fixture(&format!("item/{method}/requestApproval"), params)
    };
    let command = codex("commandExecution", json!({"command":"ls","reason":"look"}));
    let files = codex("fileChange", json!({"reason":"edit"}));
    let bare = codex("permissions", json!({}));
    let question = CodexApproval::fixture("item/tool/requestUserInput", json!({}));
    for (approval, detail) in [
        (&command, "ls"),
        (&files, "file changes"),
        (&bare, "access"),
        (&question, "item/tool/requestUserInput"),
    ] {
        let entries = c.send(ProviderEvent::Codex(&CodexEvent::Approval(
            approval.clone(),
        )));
        assert_eq!(
            titles(&entries),
            [(TimelineKind::Approval, "Awaiting approval", detail)]
        );
        assert_eq!(answers(&entries), [None]);
    }
    let entries = c.send(ProviderEvent::Codex(&CodexEvent::ApprovalRevoked(
        bare.clone(),
    )));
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
            request: bare.clone(),
            decision,
            choice: None,
            answers: None,
        };
        assert_eq!(
            titles(&c.send(ProviderEvent::Codex(&event))),
            [(TimelineKind::Approval, title, "")]
        );
    }

    let claude =
        ClaudeApproval::fixture(json!({"tool_name":"Write","input":{"file_path":"/a.rs"}}));
    let question = ClaudeApproval::fixture(json!({"tool_name":"AskUserQuestion","input":{}}));
    for (approval, detail) in [(&claude, "Write /a.rs"), (&question, "AskUserQuestion")] {
        let entries = c.send(ProviderEvent::Claude(&ClaudeEvent::Approval(
            approval.clone(),
        )));
        assert_eq!(
            titles(&entries),
            [(
                TimelineKind::Approval,
                "Awaiting Claude tool approval",
                detail
            )]
        );
    }
    for (decision, claude_title) in [
        (Some(ApprovalDecision::Approve), "Claude approval sent"),
        (Some(ApprovalDecision::Decline), "Claude denial sent"),
        (
            Some(ApprovalDecision::Cancel),
            "Claude approval request cancelled",
        ),
        (None, "Claude approval request cancelled"),
    ] {
        let event = ClaudeEvent::ApprovalResolved {
            request: claude.clone(),
            decision,
            choice: None,
            answers: None,
        };
        assert_eq!(
            titles(&c.send(ProviderEvent::Claude(&event))),
            [(TimelineKind::Approval, claude_title, "")]
        );
    }
}

// Each answer keeps what was asked and the chosen option, so the thread can
// say which request got which answer.
#[test]
fn approval_answers_record_the_request_and_the_choice() {
    use ApprovalOutcome::{Allowed, Cancelled, Declined, Withdrawn};
    let mut c = Capture::new();
    let codex = |method: &str, params| {
        CodexApproval::fixture(&format!("item/{method}/requestApproval"), params)
    };
    let resolved = |request: CodexApproval, decision, choice| CodexEvent::ApprovalResolved {
        request,
        decision,
        choice,
        answers: None,
    };
    let command = codex("commandExecution", json!({"command":"cargo test"}));
    let long = codex(
        "commandExecution",
        json!({"command":format!("\n{}\nsecond line", "x".repeat(300))}),
    );
    let files = codex("fileChange", json!({"reason":"edit"}));
    let access = codex(
        "permissions",
        json!({"permissions":{"fileSystem":{"write":["/out"],"read":["/in"]},"network":{"enabled":true}}}),
    );
    let cases = [
        (
            resolved(
                command.clone(),
                ApprovalDecision::Approve,
                Some("Allowed for this session"),
            ),
            answered(Allowed, "Allowed for this session", "cargo test"),
        ),
        (
            resolved(command.clone(), ApprovalDecision::Decline, None),
            answered(Declined, "Declined", "cargo test"),
        ),
        (
            resolved(files, ApprovalDecision::Cancel, Some("Cancelled")),
            answered(Cancelled, "Cancelled", "file changes"),
        ),
        (
            resolved(
                access,
                ApprovalDecision::Approve,
                Some("Allowed for this turn"),
            ),
            answered(
                Allowed,
                "Allowed for this turn",
                "write /out, read /in, network",
            ),
        ),
        (
            resolved(long, ApprovalDecision::Approve, Some("Allowed once")),
            answered(Allowed, "Allowed once", &format!("{} …", "x".repeat(256))),
        ),
        (
            CodexEvent::ApprovalRevoked(command),
            answered(Withdrawn, "Request withdrawn", "cargo test"),
        ),
    ];
    for (event, answer) in cases {
        assert_eq!(answers(&c.send(ProviderEvent::Codex(&event))), [answer]);
    }

    let claude = |params| ClaudeApproval::fixture(params);
    let resolved = |request, decision, choice| ClaudeEvent::ApprovalResolved {
        request,
        decision,
        choice,
        answers: None,
    };
    let cases = [
        (
            resolved(
                claude(json!({"tool_name":"Bash","input":{"command":"git push"}})),
                Some(ApprovalDecision::Approve),
                Some("Allowed once"),
            ),
            answered(Allowed, "Allowed once", "git push"),
        ),
        (
            resolved(
                claude(json!({"tool_name":"Write","input":{"file_path":"/a.rs"}})),
                Some(ApprovalDecision::Decline),
                None,
            ),
            answered(Declined, "Declined", "Write /a.rs"),
        ),
        (
            resolved(
                claude(json!({"tool_name":"WebSearch","input":{}})),
                None,
                None,
            ),
            answered(Withdrawn, "Request withdrawn", "WebSearch"),
        ),
    ];
    for (event, answer) in cases {
        assert_eq!(answers(&c.send(ProviderEvent::Claude(&event))), [answer]);
    }
}

// A question request records one line per question with the answer sent to
// it. Secret answers and form values are never kept.
#[test]
fn question_answers_record_each_question_and_its_answer() {
    use ApprovalOutcome::{Answered, Cancelled, Declined, Skipped, Withdrawn};
    let mut c = Capture::new();
    let codex = CodexApproval::fixture(
        "item/tool/requestUserInput",
        json!({"questions":[
            {"id":"branch","header":"Branch","question":"Which branch?"},
            {"id":"token","header":"Token","question":"API token?","isSecret":true},
            {"id":"notes","header":"Notes\nmore","question":""},
        ]}),
    );
    let resolved = |decision, answers| CodexEvent::ApprovalResolved {
        request: codex.clone(),
        decision,
        choice: None,
        answers,
    };
    let sent =
        json!({"answers":{"branch":{"answers":["main","dev"]},"token":{"answers":["sk-1"]}}});
    let cases = [
        (
            resolved(ApprovalDecision::Approve, Some(sent)),
            vec![
                replied(Answered, "Answered", "Which branch?", Some("main, dev")),
                replied(Answered, "Answered", "API token?", Some("hidden")),
                replied(Skipped, "Skipped", "Notes …", None),
            ],
        ),
        (
            resolved(ApprovalDecision::Decline, None),
            vec![
                replied(Skipped, "Skipped", "Which branch?", None),
                replied(Skipped, "Skipped", "API token?", None),
                replied(Skipped, "Skipped", "Notes …", None),
            ],
        ),
        (
            resolved(ApprovalDecision::Cancel, None),
            vec![
                replied(Cancelled, "Cancelled", "Which branch?", None),
                replied(Cancelled, "Cancelled", "API token?", None),
                replied(Cancelled, "Cancelled", "Notes …", None),
            ],
        ),
    ];
    for (event, expected) in cases {
        assert_eq!(answers(&c.send(ProviderEvent::Codex(&event))), expected);
    }
    let entries = c.send(ProviderEvent::Codex(&CodexEvent::ApprovalRevoked(
        codex.clone(),
    )));
    assert_eq!(
        answers(&entries)[0],
        replied(Withdrawn, "Request withdrawn", "Which branch?", None)
    );

    let form = |mode| {
        CodexApproval::fixture(
            "mcpServer/elicitation/request",
            json!({"mode":mode,"message":"Connect to Linear","requestedSchema":{"type":"object","properties":{}}}),
        )
    };
    for (mode, decision, expected) in [
        (
            "form",
            ApprovalDecision::Approve,
            replied(Answered, "Submitted", "Connect to Linear", None),
        ),
        (
            "url",
            ApprovalDecision::Approve,
            replied(Answered, "Completed", "Connect to Linear", None),
        ),
        (
            "form",
            ApprovalDecision::Decline,
            replied(Declined, "Declined", "Connect to Linear", None),
        ),
    ] {
        let event = CodexEvent::ApprovalResolved {
            request: form(mode),
            decision,
            choice: None,
            answers: None,
        };
        assert_eq!(answers(&c.send(ProviderEvent::Codex(&event))), [expected]);
    }

    let claude =
        ClaudeApproval::fixture(json!({"tool_name":"AskUserQuestion","input":{"questions":[
            {"question":"Which branch?","header":"Branch","options":[{"label":"main"}]},
            {"question":"Run migrations?","header":"Migrate","options":[{"label":"Yes"}]},
        ]}}));
    let resolved = |decision, answers| ClaudeEvent::ApprovalResolved {
        request: claude.clone(),
        decision,
        choice: None,
        answers,
    };
    let cases = [
        (
            resolved(
                Some(ApprovalDecision::Approve),
                Some(json!({"answers":{"Which branch?":"main"}})),
            ),
            vec![
                replied(Answered, "Answered", "Which branch?", Some("main")),
                replied(Skipped, "Skipped", "Run migrations?", None),
            ],
        ),
        (
            resolved(None, None),
            vec![
                replied(Withdrawn, "Request withdrawn", "Which branch?", None),
                replied(Withdrawn, "Request withdrawn", "Run migrations?", None),
            ],
        ),
    ];
    for (event, expected) in cases {
        assert_eq!(answers(&c.send(ProviderEvent::Claude(&event))), expected);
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
fn turns_end_open_streams() {
    use crate::{claude, codex};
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
    for event in [
        ProviderEvent::Codex(&partial),
        ProviderEvent::Codex(&summary),
        ProviderEvent::Codex(&output),
        ProviderEvent::Claude(&claude_text),
    ] {
        assert!(c.send(event).is_empty());
    }
    let claude_output = ClaudeEvent::Content(content(ContentOperation::Replace, "claude out"));
    let (event, text) = (ProviderEvent::Claude(&claude_output), "claude out");
    assert!(c
        .send(event)
        .iter()
        .any(|e| e.kind == TimelineKind::Output && e.text == text));
}

#[test]
fn final_responses_are_prose_and_command_output_stays_output() {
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
        ProviderEvent::Codex(&output),
    ] {
        entries.extend(c.send(event));
    }
    let prose: Vec<_> = entries
        .iter()
        .filter(|e| e.kind == TimelineKind::Explanation)
        .map(|e| e.text.as_str())
        .collect();
    assert_eq!(prose, ["Codex final response", "Claude role report"]);
    assert!(entries
        .iter()
        .any(|e| e.kind == TimelineKind::Output && e.text == "command stdout"));
    assert!(!entries.iter().any(|e| e.kind == TimelineKind::Answer));
}
