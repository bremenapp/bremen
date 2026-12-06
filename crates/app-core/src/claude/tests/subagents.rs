use super::*;
use crate::claude;
use crate::Effort;
use crate::EffortSupport;
use crate::Speed;
use std::time::Duration;

fn request(s: &mut ClaudeAttempt, store: &mut Store) -> ClaudeApproval {
    let end = Instant::now() + Duration::from_secs(5);
    loop {
        assert!(Instant::now() < end);
        if let Some(ClaudeEvent::Approval(a)) =
            s.next_event(store, Duration::from_millis(10)).unwrap()
        {
            return a;
        }
    }
}

fn settle(s: &mut ClaudeAttempt, store: &mut Store) {
    s.settle_native(store).unwrap();
    s.confirm_native_stop(
        store,
        &AgentStop {
            scope: crate::StopScope::AllWriters,
            attempt_id: s.state.attempt_id,
            turn_id: s.state.turn_id.clone().unwrap(),
            external_writers_stopped: true,
            detail: "Fixture delegates only a read; no commands or external writers".into(),
        },
    )
    .unwrap();
}

#[test]
fn native_children_preserve_model_defined_effort() {
    let mut p = Project::with_speed(Effort::ModelDefined, true, Speed::Standard, "model-defined");
    assert_eq!(
        p.discovery.capabilities()[0].effort,
        EffortSupport::ModelDefined
    );
    p.mode("native-child");
    let mut s = ClaudeAttempt::connect_native(&mut p.store, p.attempt.id, &p.discovery).unwrap();
    assert_eq!(
        fs::read_to_string(p.root.path().join("launch-effort")).unwrap(),
        ""
    );
    let init: Value =
        serde_json::from_slice(&fs::read(p.root.path().join("initialize")).unwrap()).unwrap();
    assert!(init.get("agents").is_none());
    s.start_turn(&mut p.store, "delegate one read-only inspection")
        .unwrap();
    for name in ["Agent", "Read"] {
        let approval = request(&mut s, &mut p.store);
        assert_eq!(approval.params["tool_name"], name);
        s.answer_approval(&mut p.store, &approval, ApprovalDecision::Approve)
            .unwrap();
    }
    super::completed(&mut s, &mut p.store);
    settle(&mut s, &mut p.store);
    assert!(s.close(&mut p.store).unwrap().confirmed());
    let tool = &p.store.agent_tools(p.task.id, 0, 10).unwrap()[0];
    assert!(
        matches!(&tool.tool, AgentTool::Subagent { effort, model, .. }
        if effort == "platform-managed" && model == "fixture-model")
    );
    assert_eq!(
        p.store.report(p.task.id).unwrap().attempts[0]
            .attempt
            .assignment
            .selection
            .as_ref()
            .unwrap()
            .effort,
        Effort::ModelDefined
    );
}

#[test]
fn native_children_preserve_platform_configuration_and_do_not_double_count_usage() {
    let mut p = Project::with_effort("high");
    p.mode("native-child");
    let mut s = ClaudeAttempt::connect_native(&mut p.store, p.attempt.id, &p.discovery).unwrap();
    let init: Value =
        serde_json::from_slice(&fs::read(p.root.path().join("initialize")).unwrap()).unwrap();
    assert!(init.get("agents").is_none());
    for _ in 0..2 {
        s.start_turn(&mut p.store, "delegate one read-only inspection")
            .unwrap();
        let spawn = request(&mut s, &mut p.store);
        assert_eq!(spawn.params["tool_name"], "Agent");
        s.answer_approval(&mut p.store, &spawn, ApprovalDecision::Approve)
            .unwrap();
        let read = request(&mut s, &mut p.store);
        assert_eq!(read.params["tool_name"], "Read");
        assert!(read.params["agent_id"].as_str().is_some());
        s.answer_approval(&mut p.store, &read, ApprovalDecision::Approve)
            .unwrap();
        super::completed(&mut s, &mut p.store);
        settle(&mut s, &mut p.store);
    }
    assert!(s.close(&mut p.store).unwrap().confirmed());
    let reopened = Store::open(&p.store.path).unwrap();
    let tools = reopened.agent_tools(p.task.id, 0, 10).unwrap();
    assert_eq!(tools.len(), 2);
    for tool in &tools {
        assert_eq!(tool.status, AgentToolStatus::Completed);
        assert!(
            matches!(&tool.tool,AgentTool::Subagent { model, effort, result:Some(result), reported_tokens:Some(45), provider_id:Some(_), .. } if model == "fixture-model" && effort == "platform-managed" && result == "child report")
        );
    }
    let report = reopened.report(p.task.id).unwrap();
    assert_eq!(report.tokens[0].tokens.input_tokens, Some(120));
    assert_eq!(report.tokens[0].tokens.output_tokens, Some(10));
    assert!(!report.tokens[0].tokens.incomplete);
    assert_eq!(report.attempts.len(), 1);
    let timeline = reopened.timeline(p.task.id, None, 100).unwrap();
    assert!(timeline
        .entries
        .iter()
        .any(|e| e.text.to_lowercase().contains("subagent")));
}

#[test]
fn platform_delegation_options_are_preserved_after_approval() {
    for (key, value) in [
        ("model", json!("other")),
        ("resume", json!("old")),
        ("run_in_background", json!(true)),
        ("isolation", json!("worktree")),
        ("cwd", json!("/tmp")),
        ("subagent_type", json!("Explore")),
        ("effort", json!("low")),
    ] {
        let mut p = Project::new();
        p.mode("native-child");
        let mut input =
            json!({"subagent_type":"app-reader","prompt":"read fixture","description":"read"});
        input[key] = value;
        fs::write(p.root.path().join("child-input"), input.to_string()).unwrap();
        let mut s =
            ClaudeAttempt::connect_native(&mut p.store, p.attempt.id, &p.discovery).unwrap();
        s.start_turn(&mut p.store, "delegate").unwrap();
        let a = request(&mut s, &mut p.store);
        s.answer_approval(&mut p.store, &a, ApprovalDecision::Approve)
            .unwrap();
        let child = request(&mut s, &mut p.store);
        s.answer_approval(&mut p.store, &child, ApprovalDecision::Approve)
            .unwrap();
        super::completed(&mut s, &mut p.store);
        settle(&mut s, &mut p.store);
        assert!(p.root.path().join("child-started").exists(), "{key}");
        assert_eq!(
            p.store.agent_tools(p.task.id, 0, 10).unwrap()[0].status,
            AgentToolStatus::Completed
        );
        assert!(s.close(&mut p.store).unwrap().confirmed());
    }
}

#[test]
fn foreign_child_permission_identity_fails_closed() {
    for mode in ["native-child-identity"] {
        let mut p = Project::new();
        p.mode(mode);
        let mut s =
            ClaudeAttempt::connect_native(&mut p.store, p.attempt.id, &p.discovery).unwrap();
        s.start_turn(&mut p.store, "delegate").unwrap();
        let a = request(&mut s, &mut p.store);
        s.answer_approval(&mut p.store, &a, ApprovalDecision::Approve)
            .unwrap();
        let end = Instant::now() + Duration::from_secs(5);
        loop {
            assert!(Instant::now() < end);
            if s.next_event(&mut p.store, Duration::from_millis(10))
                .is_err()
            {
                break;
            }
        }
        assert!(s.state.protocol_failed);
        assert!(!s.abort(&mut p.store, Outcome::Failed).unwrap().confirmed());
        assert!(!p.task.workspace.join("fixture.txt").exists());
    }
}

#[test]
fn cancellation_stops_children_and_never_replays_a_saved_spawn() {
    let mut p = Project::new();
    p.mode("native-child-hold");
    let mut s = ClaudeAttempt::connect_native(&mut p.store, p.attempt.id, &p.discovery).unwrap();
    s.start_turn(&mut p.store, "delegate").unwrap();
    let a = request(&mut s, &mut p.store);
    s.answer_approval(&mut p.store, &a, ApprovalDecision::Approve)
        .unwrap();
    let end = Instant::now() + Duration::from_secs(5);
    while s.native.children.is_empty() {
        assert!(Instant::now() < end);
        s.next_event(&mut p.store, Duration::from_millis(10))
            .unwrap();
    }
    s.interrupt(&mut p.store, Outcome::Cancelled).unwrap();
    super::completed(&mut s, &mut p.store);
    settle(&mut s, &mut p.store);
    assert!(p.root.path().join("child-stop-request").exists());
    assert!(s.close(&mut p.store).unwrap().confirmed());
    let mut reopened = Store::open(&p.store.path).unwrap();
    assert_eq!(
        reopened.agent_tools(p.task.id, 0, 10).unwrap()[0].status,
        AgentToolStatus::Failed
    );
    assert!(ClaudeAttempt::connect_native(&mut reopened, p.attempt.id, &p.discovery).is_err());
    assert!(
        reopened.report(p.task.id).unwrap().tokens[0]
            .tokens
            .incomplete
    );
}

#[test]
fn cancelling_an_unapproved_spawn_does_not_start_a_child() {
    let mut p = Project::new();
    p.mode("native-child");
    let mut s = ClaudeAttempt::connect_native(&mut p.store, p.attempt.id, &p.discovery).unwrap();
    s.start_turn(&mut p.store, "delegate").unwrap();
    let a = request(&mut s, &mut p.store);
    p.store
        .request_stop(p.attempt.id, Outcome::Cancelled)
        .unwrap();
    s.answer_approval(&mut p.store, &a, ApprovalDecision::Approve)
        .unwrap();
    assert!(!p.root.path().join("child-started").exists());
    s.abort(&mut p.store, Outcome::Cancelled).unwrap();
}

#[test]
fn a_stop_acknowledgment_alone_does_not_release_a_child() {
    // One request here is never answered, so this test waits the short time.
    crate::shorten_rpc_wait();
    let mut p = Project::new();
    p.mode("native-child-stop-ack");
    let mut s = ClaudeAttempt::connect_native(&mut p.store, p.attempt.id, &p.discovery).unwrap();
    s.start_turn(&mut p.store, "delegate").unwrap();
    let a = request(&mut s, &mut p.store);
    s.answer_approval(&mut p.store, &a, ApprovalDecision::Approve)
        .unwrap();
    let end = Instant::now() + Duration::from_secs(5);
    while s.native.children.is_empty() {
        assert!(Instant::now() < end);
        s.next_event(&mut p.store, Duration::from_millis(10))
            .unwrap();
    }
    s.interrupt(&mut p.store, Outcome::Cancelled).unwrap();
    super::completed(&mut s, &mut p.store);
    assert!(s.settle_native(&mut p.store).is_err());
    assert!(!s
        .abort(&mut p.store, Outcome::Cancelled)
        .unwrap()
        .confirmed());
}

#[test]
fn activity_after_a_child_result_keeps_cleanup_unconfirmed() {
    let mut p = Project::new();
    p.mode("native-child-late");
    let mut s = ClaudeAttempt::connect_native(&mut p.store, p.attempt.id, &p.discovery).unwrap();
    s.start_turn(&mut p.store, "delegate").unwrap();
    for _ in 0..2 {
        let a = request(&mut s, &mut p.store);
        s.answer_approval(&mut p.store, &a, ApprovalDecision::Approve)
            .unwrap();
    }
    let end = Instant::now() + Duration::from_secs(5);
    loop {
        assert!(Instant::now() < end);
        if s.next_event(&mut p.store, Duration::from_millis(10))
            .is_err()
        {
            break;
        }
    }
    assert!(!s.abort(&mut p.store, Outcome::Failed).unwrap().confirmed());
}

#[test]
fn a_revoked_child_tool_finishes_without_its_result() {
    for (mode, tool) in [
        ("native-child-cancel-read", "Read"),
        ("native-child-cancel-write", "Write"),
    ] {
        revoked_child_tool_finishes(mode, tool);
    }
}

fn revoked_child_tool_finishes(mode: &str, tool: &str) {
    let mut p = Project::new();
    p.mode(mode);
    let mut s = ClaudeAttempt::connect_native(&mut p.store, p.attempt.id, &p.discovery).unwrap();
    s.start_turn(&mut p.store, "delegate").unwrap();
    let spawn = request(&mut s, &mut p.store);
    s.answer_approval(&mut p.store, &spawn, ApprovalDecision::Approve)
        .unwrap();
    let read = request(&mut s, &mut p.store);
    assert_eq!(read.params["tool_name"], tool);
    s.interrupt(&mut p.store, Outcome::Cancelled).unwrap();
    super::completed(&mut s, &mut p.store);
    settle(&mut s, &mut p.store);
    assert!(s.close(&mut p.store).unwrap().confirmed());
    assert_eq!(
        p.store.attempt(p.attempt.id).unwrap().outcome,
        Some(Outcome::Cancelled)
    );
    let tools = p.store.agent_tools(p.task.id, 0, 10).unwrap();
    assert!(
        tools.iter().all(|t| t.status != AgentToolStatus::Running),
        "{tools:?}"
    );
}

#[test]
fn an_approved_child_read_still_requires_its_result() {
    let mut p = Project::new();
    p.mode("native-child-missing-read");
    let mut s = ClaudeAttempt::connect_native(&mut p.store, p.attempt.id, &p.discovery).unwrap();
    s.start_turn(&mut p.store, "delegate").unwrap();
    for _ in 0..2 {
        let a = request(&mut s, &mut p.store);
        s.answer_approval(&mut p.store, &a, ApprovalDecision::Approve)
            .unwrap();
    }
    let end = Instant::now() + Duration::from_secs(5);
    loop {
        assert!(Instant::now() < end);
        if s.next_event(&mut p.store, Duration::from_millis(10))
            .is_err()
        {
            break;
        }
    }
    assert!(!s.abort(&mut p.store, Outcome::Failed).unwrap().confirmed());
}

#[test]
#[ignore = "requires APP_CLAUDE_BIN and APP_CLAUDE_MODEL; consumes a real subscription"]
fn live_native_child_result_survives_parent_resume() {
    let marker = format!("child-marker-{}", claude::now().unwrap());
    let (_root, workspace, mut store, mut s) =
        super::native_tools::live_native_fixture_with_sample(&marker);
    s.start_turn(&mut store, "Use Agent exactly once with subagent_type app-reader to read sample.txt with Read and return its complete text. Do not read it yourself. Use no other tools. Remember the helper's result and reply briefly.").unwrap();
    let end = Instant::now() + Duration::from_secs(120);
    let mut spawns = 0;
    let mut reads = 0;
    while s.state.turn_status == Some(TurnStatus::Running) {
        assert!(Instant::now() < end, "live child fixture deadline");
        if let Some(ClaudeEvent::Approval(a)) =
            s.next_event(&mut store, Duration::from_millis(50)).unwrap()
        {
            match a.params["tool_name"].as_str().unwrap() {
                "Agent" | "Task" => {
                    assert!(super::super::subagents::valid_request(&a.params["input"]));
                    spawns += 1;
                    assert_eq!(spawns, 1);
                }
                "Read" => {
                    assert!(a.params["agent_id"].is_string());
                    assert_eq!(
                        Path::new(a.params["input"]["file_path"].as_str().unwrap()),
                        workspace.join("sample.txt")
                    );
                    reads += 1;
                }
                _ => panic!("unexpected tool request"),
            }
            s.answer_approval(&mut store, &a, ApprovalDecision::Approve)
                .unwrap();
        }
    }
    assert_eq!(spawns, 1);
    assert!(reads > 0);
    assert_eq!(s.state.turn_status, Some(TurnStatus::Completed));
    settle(&mut s, &mut store);
    let task = store.attempt(s.state.attempt_id).unwrap().task_id;
    let child = store.agent_tools(task, 0, 10).unwrap();
    assert_eq!(child.len(), 1);
    assert!(
        matches!(&child[0].tool, AgentTool::Subagent { result: Some(result), .. } if result.contains(&marker))
    );
    let session = s.state.session_id.clone();
    let before = s.state.conversation_usage[0].input_tokens.unwrap();
    let policy = s.policy.clone();
    assert!(s.close(&mut store).unwrap().confirmed());
    let prior = store.attempt(s.state.attempt_id).unwrap();
    let path = store.path.clone();
    drop(s);
    drop(store);
    let mut store = Store::open(&path).unwrap();
    let executable = PathBuf::from(std::env::var_os("APP_CLAUDE_BIN").unwrap());
    let d = ClaudeDiscovery::read(&mut store, &executable, &workspace).unwrap();
    let attempt = store
        .start_attempt(
            task,
            prior.assignment,
            &policy,
            &d.quota.observations,
            "resume child result fixture",
        )
        .unwrap();
    let mut s = ClaudeAttempt::connect_native(&mut store, attempt.id, &d).unwrap();
    assert_eq!(s.state.session_id, session);
    s.start_turn(&mut store, "Return only the exact marker that the app-reader helper reported in the earlier turn. Use no tools.").unwrap();
    let end = Instant::now() + Duration::from_secs(120);
    let mut answer = String::new();
    while s.state.turn_status == Some(TurnStatus::Running) {
        assert!(Instant::now() < end);
        match s.next_event(&mut store, Duration::from_millis(50)).unwrap() {
            Some(ClaudeEvent::FinalAnswer { text }) => answer = text,
            Some(ClaudeEvent::Approval(_)) => {
                panic!("resume must not replay a spawn or read files")
            }
            _ => {}
        }
    }
    // The terminal response is the provider's final result, independent of partial events.
    while let Some(event) = s.events.pop_front() {
        if let ClaudeEvent::FinalAnswer { text } = event {
            answer = text;
        }
    }
    assert!(answer.contains(&marker));
    settle(&mut s, &mut store);
    let total = s.state.conversation_usage[0].input_tokens.unwrap();
    assert_eq!(s.state.usage[0].input_tokens, Some(total - before));
    assert!(s.close(&mut store).unwrap().confirmed());
    assert_eq!(store.agent_tools(task, 0, 10).unwrap().len(), 1);
    assert_eq!(
        store.report(task).unwrap().tokens[0].tokens.input_tokens,
        Some(total)
    );
}

#[test]
#[ignore = "requires APP_CLAUDE_BIN and APP_CLAUDE_MODEL; consumes a real subscription"]
fn live_native_child_cancel_stops_pending_read() {
    let (_root, workspace, mut store, mut s) = super::native_tools::live_native_fixture();
    s.start_turn(&mut store, "Use Agent exactly once with subagent_type app-reader to read sample.txt with Read and return its text. Do not read it yourself. Use no other tools.").unwrap();
    let end = Instant::now() + Duration::from_secs(120);
    let mut stopped = false;
    while s.state.turn_status == Some(TurnStatus::Running) {
        assert!(Instant::now() < end);
        if let Some(ClaudeEvent::Approval(a)) =
            s.next_event(&mut store, Duration::from_millis(50)).unwrap()
        {
            if matches!(a.params["tool_name"].as_str(), Some("Agent" | "Task")) && !stopped {
                assert!(super::super::subagents::valid_request(&a.params["input"]));
                s.answer_approval(&mut store, &a, ApprovalDecision::Approve)
                    .unwrap();
            } else {
                assert_eq!(a.params["tool_name"], "Read");
                assert!(a.params["agent_id"].is_string());
                assert_eq!(
                    Path::new(a.params["input"]["file_path"].as_str().unwrap()),
                    workspace.join("sample.txt")
                );
                s.interrupt(&mut store, Outcome::Cancelled).unwrap();
                stopped = true;
            }
        }
    }
    assert!(stopped);
    settle(&mut s, &mut store);
    assert!(s.close(&mut store).unwrap().confirmed());
    assert_eq!(
        store.attempt(s.state.attempt_id).unwrap().outcome,
        Some(Outcome::Cancelled)
    );
    assert_eq!(
        fs::read_to_string(workspace.join("sample.txt")).unwrap(),
        "before\n"
    );
}

#[test]
fn child_models_and_write_tools_follow_platform_delegation() {
    for mode in ["native-child-model", "native-child-write"] {
        let mut p = Project::new();
        p.mode(mode);
        let mut s =
            ClaudeAttempt::connect_native(&mut p.store, p.attempt.id, &p.discovery).unwrap();
        s.start_turn(&mut p.store, "delegate").unwrap();
        for _ in 0..2 {
            let approval = request(&mut s, &mut p.store);
            s.answer_approval(&mut p.store, &approval, ApprovalDecision::Approve)
                .unwrap();
        }
        super::completed(&mut s, &mut p.store);
        settle(&mut s, &mut p.store);
        assert!(s.close(&mut p.store).unwrap().confirmed());
    }
}

#[test]
fn platform_background_child_waits_for_terminal_notification() {
    let mut p = Project::with_effort("high");
    p.mode("native-child-background");
    let mut s = ClaudeAttempt::connect_native(&mut p.store, p.attempt.id, &p.discovery).unwrap();
    s.start_turn(&mut p.store, "delegate a background inspection")
        .unwrap();
    for name in ["Agent", "Read"] {
        let approval = request(&mut s, &mut p.store);
        assert_eq!(approval.params["tool_name"], name);
        s.answer_approval(&mut p.store, &approval, ApprovalDecision::Approve)
            .unwrap();
    }
    super::completed(&mut s, &mut p.store);
    settle(&mut s, &mut p.store);
    assert!(s.native.background.is_empty());
    assert!(s.close(&mut p.store).unwrap().confirmed());
    assert!(p
        .store
        .agent_tools(p.task.id, 0, 10)
        .unwrap()
        .iter()
        .all(|run| run.status == AgentToolStatus::Completed));
}

#[test]
fn native_background_inventory_can_precede_task_registration() {
    let mut p = Project::new();
    p.mode("native-child-inventory");
    let mut s = ClaudeAttempt::connect_native(&mut p.store, p.attempt.id, &p.discovery).unwrap();
    s.start_turn(&mut p.store, "delegate").unwrap();
    for _ in 0..2 {
        let approval = request(&mut s, &mut p.store);
        s.answer_approval(&mut p.store, &approval, ApprovalDecision::Approve)
            .unwrap();
    }
    super::completed(&mut s, &mut p.store);
    assert!(p
        .store
        .attempt(p.attempt.id)
        .unwrap()
        .stop_requested
        .is_none());
    settle(&mut s, &mut p.store);
    assert!(s.close(&mut p.store).unwrap().confirmed());
}

#[test]
fn foreground_shell_task_registration_retires_with_its_tool_result() {
    let mut p = Project::new();
    p.mode("native-foreground-shell");
    let mut s = ClaudeAttempt::connect_native(&mut p.store, p.attempt.id, &p.discovery).unwrap();
    s.start_turn(&mut p.store, "run the shell task").unwrap();
    let approval = request(&mut s, &mut p.store);
    s.answer_approval(&mut p.store, &approval, ApprovalDecision::Approve)
        .unwrap();
    super::completed(&mut s, &mut p.store);
    settle(&mut s, &mut p.store);
    assert!(s.close(&mut p.store).unwrap().confirmed());
}

#[test]
fn a_task_under_a_tool_that_is_not_a_delegation_does_not_fail_the_call() {
    let mut p = Project::new();
    p.mode("native-monitor-task");
    let mut s = ClaudeAttempt::connect_native(&mut p.store, p.attempt.id, &p.discovery).unwrap();
    s.start_turn(&mut p.store, "wait, then answer").unwrap();
    let approval = request(&mut s, &mut p.store);
    assert_eq!(approval.params["tool_name"], "Monitor");
    s.answer_approval(&mut p.store, &approval, ApprovalDecision::Approve)
        .unwrap();
    super::completed(&mut s, &mut p.store);
    assert!(s.native.children.is_empty());
    settle(&mut s, &mut p.store);
    assert!(s.close(&mut p.store).unwrap().confirmed());
}

#[test]
fn an_unlinked_inventory_task_requires_terminal_evidence() {
    // One request here is never answered, so this test waits the short time.
    crate::shorten_rpc_wait();
    let mut p = Project::new();
    p.mode("native-child-stop-ack");
    let mut s = ClaudeAttempt::connect_native(&mut p.store, p.attempt.id, &p.discovery).unwrap();
    s.start_turn(&mut p.store, "delegate").unwrap();
    let _approval = request(&mut s, &mut p.store);
    for tasks in [
        json!([{"task_id":"unlinked","task_type":"local_agent"}]),
        json!([]),
    ] {
        let event = json!({"type":"system","subtype":"background_tasks_changed","session_id":s.state.session_id,"tasks":tasks});
        s.handle(&mut p.store, event).unwrap();
    }
    assert!(s.native.unlinked_tasks.contains("unlinked"));
    s.interrupt(&mut p.store, Outcome::Cancelled).unwrap();
    super::completed(&mut s, &mut p.store);
    assert!(s.settle_native(&mut p.store).is_err());
    let stop: Value =
        serde_json::from_slice(&fs::read(p.root.path().join("child-stop-request")).unwrap())
            .unwrap();
    assert_eq!(stop["task_id"], "unlinked");
    assert!(!s
        .abort(&mut p.store, Outcome::Cancelled)
        .unwrap()
        .confirmed());
}

#[test]
fn terminal_parent_stops_and_drains_its_background_child() {
    // One request here is never answered, so this test waits the short time.
    crate::shorten_rpc_wait();
    for mode in [
        "native-child-background-late",
        "native-child-background-late-ack",
        "native-child-background-late-tool",
    ] {
        let mut p = Project::new();
        p.mode(mode);
        let mut s =
            ClaudeAttempt::connect_native(&mut p.store, p.attempt.id, &p.discovery).unwrap();
        s.start_turn(&mut p.store, "delegate in background")
            .unwrap();
        for _ in 0..2 {
            let approval = request(&mut s, &mut p.store);
            s.answer_approval(&mut p.store, &approval, ApprovalDecision::Approve)
                .unwrap();
        }
        super::completed(&mut s, &mut p.store);
        assert!(!s.native.children.is_empty());
        if mode.ends_with("-ack") || mode.ends_with("-tool") {
            let error = s.settle_native(&mut p.store).unwrap_err();
            if mode.ends_with("-tool") {
                assert!(error.to_string().contains("parent turn ended"));
                assert!(s.state.protocol_failed);
                assert!(!p.task.workspace.join("late.txt").exists());
            }
            assert!(!s.abort(&mut p.store, Outcome::Failed).unwrap().confirmed());
        } else {
            settle(&mut s, &mut p.store);
            assert!(s.close(&mut p.store).unwrap().confirmed());
            // The CLI reports the task Bremen stopped as "stopped"; the call
            // ended it, so its result is unobserved rather than failed.
            let runs = p.store.agent_tools(p.task.id, 0, 10).unwrap();
            let delegation = runs
                .iter()
                .find(|run| matches!(run.tool, AgentTool::Subagent { .. }))
                .unwrap();
            assert_eq!(delegation.status, AgentToolStatus::Interrupted);
        }
        assert!(p.root.path().join("child-stop-request").exists());
    }
}

#[test]
fn a_background_childs_approval_after_its_parent_ended_is_denied() {
    let mut p = Project::new();
    p.mode("native-child-background-late-ask");
    let mut s = ClaudeAttempt::connect_native(&mut p.store, p.attempt.id, &p.discovery).unwrap();
    s.start_turn(&mut p.store, "delegate in background")
        .unwrap();
    for _ in 0..2 {
        let approval = request(&mut s, &mut p.store);
        s.answer_approval(&mut p.store, &approval, ApprovalDecision::Approve)
            .unwrap();
    }
    super::completed(&mut s, &mut p.store);
    // Nobody can answer the child after its parent ended, so it is denied
    // and the completed turn stays completed.
    settle(&mut s, &mut p.store);
    let reply: Value =
        serde_json::from_slice(&fs::read(p.root.path().join("child-late-reply")).unwrap()).unwrap();
    assert_eq!(reply["response"]["response"]["behavior"], "deny");
    assert!(!p.task.workspace.join("late.txt").exists());
    assert!(s.close(&mut p.store).unwrap().confirmed());
}

#[test]
fn a_resumed_child_can_reuse_a_retired_task_id() {
    let mut p = Project::new();
    p.mode("native-child");
    let mut s = ClaudeAttempt::connect_native(&mut p.store, p.attempt.id, &p.discovery).unwrap();
    s.start_turn(&mut p.store, "resume the child").unwrap();
    let spawn = request(&mut s, &mut p.store);
    // A resumed platform task retains its ID; the new tool call must supersede
    // the remembered terminal state of the previous execution.
    s.native
        .retired_children
        .push_back(("child-1".into(), "old-call".into()));
    s.answer_approval(&mut p.store, &spawn, ApprovalDecision::Approve)
        .unwrap();
    let read = request(&mut s, &mut p.store);
    s.answer_approval(&mut p.store, &read, ApprovalDecision::Approve)
        .unwrap();
    super::completed(&mut s, &mut p.store);
    settle(&mut s, &mut p.store);
    assert!(s.close(&mut p.store).unwrap().confirmed());
}

#[test]
fn retired_child_tails_do_not_authorize_new_activity_or_other_sessions() {
    let mut p = Project::new();
    p.mode("native-child");
    let mut s = ClaudeAttempt::connect_native(&mut p.store, p.attempt.id, &p.discovery).unwrap();
    s.start_turn(&mut p.store, "delegate").unwrap();
    for _ in 0..2 {
        let approval = request(&mut s, &mut p.store);
        s.answer_approval(&mut p.store, &approval, ApprovalDecision::Approve)
            .unwrap();
    }
    super::completed(&mut s, &mut p.store);
    assert!(s.native.children.is_empty());
    let tail = json!({"type":"assistant", "session_id":s.state.session_id,
        "parent_tool_use_id":"tool-1", "agent_id":"child-1",
        "message":{"content":[{"type":"text","text":"done"}]}});
    for kind in ["assistant", "stream_event", "tool_use_summary"] {
        let mut value = tail.clone();
        value["type"] = json!(kind);
        s.handle(&mut p.store, value).unwrap();
    }
    for (field, value) in [
        ("parent_tool_use_id", "unknown"),
        ("agent_id", "another-child"),
        ("session_id", "another-session"),
    ] {
        let mut frame = tail.clone();
        frame[field] = json!(value);
        assert!(s.handle(&mut p.store, frame).is_err());
    }
    let mut call = tail.clone();
    call["message"]["content"] = json!([{"type":"tool_use","id":"late-read","name":"Read","input":{"file_path":"fixture.txt"}}]);
    assert!(s.handle(&mut p.store, call).is_err());
    let mut result = tail;
    result["type"] = json!("user");
    result["message"]["content"] =
        json!([{"type":"tool_result","tool_use_id":"read-1","content":"late"}]);
    assert!(s.handle(&mut p.store, result).is_err());
    let status = json!({"type":"system","subtype":"task_notification","session_id":s.state.session_id,
        "task_id":"child-1","tool_use_id":"other-call","status":"completed"});
    assert!(s.handle(&mut p.store, status).is_err());
    assert!(s.native.tools.is_empty());
    assert!(s.native.children.is_empty());
    assert!(s.settle_native(&mut p.store).is_err());
    assert!(!s.abort(&mut p.store, Outcome::Failed).unwrap().confirmed());
}

#[test]
fn only_a_task_bremen_stopped_ends_unobserved() {
    use super::super::subagents::background_end;
    assert_eq!(
        background_end(Some("completed"), true),
        AgentToolStatus::Completed
    );
    for status in ["killed", "stopped"] {
        assert_eq!(
            background_end(Some(status), true),
            AgentToolStatus::Interrupted
        );
        assert_eq!(background_end(Some(status), false), AgentToolStatus::Failed);
    }
    assert_eq!(
        background_end(Some("failed"), true),
        AgentToolStatus::Failed
    );
    assert_eq!(background_end(None, true), AgentToolStatus::Failed);
}

#[test]
/// A stopped role's settle does not fail when Claude refuses a repeated
/// `stop_task` for the child it already killed.
fn settling_after_a_stop_survives_a_refused_repeat_stop() {
    let mut p = Project::new();
    p.mode("native-child-background-stop-race");
    let mut s = ClaudeAttempt::connect_native(&mut p.store, p.attempt.id, &p.discovery).unwrap();
    s.start_turn(&mut p.store, "delegate in background")
        .unwrap();
    // Approve the Agent call; the background child then asks to Read.
    let agent = request(&mut s, &mut p.store);
    assert_eq!(agent.params["tool_name"], "Agent");
    s.answer_approval(&mut p.store, &agent, ApprovalDecision::Approve)
        .unwrap();
    let read = request(&mut s, &mut p.store);
    assert_eq!(read.params["tool_name"], "Read");
    assert!(!s.native.children.is_empty());
    // The user stops the role while its background child runs.
    s.interrupt(&mut p.store, Outcome::Cancelled).unwrap();
    super::completed(&mut s, &mut p.store);
    s.settle_native(&mut p.store).unwrap();
    assert!(!s.state.protocol_failed);
}

#[test]
/// A background child that finished as the turn ended answers the settle's
/// `stop_task` with an error; the role's run still settles.
fn settling_survives_a_refused_stop_for_a_child_that_just_finished() {
    let mut p = Project::new();
    p.mode("native-child-background-done-race");
    let mut s = ClaudeAttempt::connect_native(&mut p.store, p.attempt.id, &p.discovery).unwrap();
    s.start_turn(&mut p.store, "delegate in background")
        .unwrap();
    for _ in 0..2 {
        let approval = request(&mut s, &mut p.store);
        s.answer_approval(&mut p.store, &approval, ApprovalDecision::Approve)
            .unwrap();
    }
    // The turn's result is read; the child's own completion is still in the pipe.
    super::completed(&mut s, &mut p.store);
    assert!(!s.native.children.is_empty());
    s.settle_native(&mut p.store).unwrap();
    assert!(p.root.path().join("child-stop-request").exists());
    assert!(!s.state.protocol_failed);
    assert!(s.native.children.is_empty());
}
