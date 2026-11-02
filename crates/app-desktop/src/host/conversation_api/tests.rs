use super::*;
use crate::host::Request;
use crate::test_support::{Project, Provider};
use app_core::{Billing, EffortSupport, ExecutionPreferences, ExecutionSelection};
use std::time::{Duration, Instant};

fn fixture() -> Result<(Project, AppHost, ConversationSettings)> {
    fixture_with_steering(None)
}

fn fixture_with_steering(
    behavior: Option<&str>,
) -> Result<(Project, AppHost, ConversationSettings)> {
    let project = Project::try_new()?;
    let fixture = project.fixture(Provider::Codex)?;
    if let Some(behavior) = behavior {
        std::fs::write(project.root.path().join("codex/steering"), behavior)?;
    }
    project.mode(Provider::Codex, "workflow")?;
    std::fs::write(
        project.root.path().join("codex/workflow.json"),
        serde_json::to_vec(
            &json!({"text":"Conversation result", "approval":true, "write":{"path":"result.txt","content":"done"}}),
        )?,
    )?;
    let mut host = AppHost::open(project.root.path())?;
    host.dispatch(Request::Connect {
        client: fixture.configured(),
        workspace: Some(project.workspace.clone()),
        max_percent: 90.,
        limits: Default::default(),
    })?;
    let capability = host
        .settings
        .runtime
        .catalog
        .first()
        .context("No fixture model")?;
    let effort = match &capability.effort {
        EffortSupport::Levels(levels) => levels[0].as_str().into(),
        EffortSupport::ModelDefined => app_core::Effort::ModelDefined,
    };
    let settings = ConversationSettings {
        model: capability.model.clone(),
        billing: Billing::Subscription,
        selection: ExecutionSelection::resolve(
            ExecutionPreferences::default(),
            &capability.model,
            effort,
            "Fixture choice".into(),
            std::slice::from_ref(capability),
        )?,
        instructions: "Complete the request".into(),
        writes_workspace: true,
    };
    Ok((project, host, settings))
}

fn call(host: &mut AppHost, request: ConversationRequest) -> Result<Value> {
    // Exercise the JSON contract consumed by the C bridge, not private methods.
    let request = serde_json::from_value(json!({"op":"conversation","request":request}))?;
    host.dispatch(request)
}

fn create(
    host: &mut AppHost,
    settings: &ConversationSettings,
    workspace: Option<PathBuf>,
) -> Result<i64> {
    Ok(call(
        host,
        ConversationRequest::Create {
            workspace,
            settings: settings.clone(),
        },
    )?["conversation"]["id"]
        .as_i64()
        .unwrap())
}
fn send(host: &mut AppHost, id: i64, key: &str, text: &str) -> Result<Value> {
    call(
        host,
        ConversationRequest::Send {
            conversation_id: id,
            client_id: key.into(),
            text: text.into(),
            source: None,
        },
    )
}
fn read(host: &mut AppHost, id: i64) -> Result<Value> {
    call(
        host,
        ConversationRequest::Read {
            conversation_id: id,
        },
    )
}
fn wait_for(host: &mut AppHost, id: i64, predicate: impl Fn(&Value) -> bool) -> Result<Value> {
    let deadline = Instant::now() + Duration::from_secs(25);
    loop {
        let value = read(host, id)?;
        if predicate(&value) {
            return Ok(value);
        }
        ensure!(
            Instant::now() < deadline,
            "Conversation did not reach expected state: {value}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}
fn approve(host: &mut AppHost, id: i64, value: &Value) -> Result<Value> {
    let approval = &value["execution"]["approval"];
    call(
        host,
        ConversationRequest::Answer {
            conversation_id: id,
            run_id: approval["run_id"].as_i64().unwrap(),
            receipt: approval["receipt"].as_str().unwrap().into(),
            decision: ConversationDecision::Approve,
            content: None,
        },
    )
}

#[test]
fn conversations_run_without_views_and_isolate_failures_approvals_and_settings() -> Result<()> {
    let (project, mut host, settings) = fixture()?;
    let a = create(&mut host, &settings, Some(project.workspace.clone()))?;
    let b = create(&mut host, &settings, Some(project.workspace.clone()))?;
    let empty = create(&mut host, &settings, None)?;
    send(&mut host, a, "a", "First conversation")?;
    send(&mut host, b, "b", "Second conversation")?;
    for id in [a, b, empty] {
        call(
            &mut host,
            ConversationRequest::Start {
                conversation_id: id,
            },
        )?;
    }
    assert!(host.view.is_none());
    let approval_a = wait_for(&mut host, a, |v| {
        v["execution"]["phase"] == "awaiting_approval"
    })?;
    let approval_b = wait_for(&mut host, b, |v| {
        v["execution"]["phase"] == "awaiting_approval"
    })?;
    let failure = wait_for(&mut host, empty, |v| v["execution"]["phase"] == "failed")?;
    assert!(failure["execution"]["error"]
        .as_str()
        .unwrap()
        .contains("Add a message"));
    assert_eq!(host.conversations.active_count(), 2);
    let waiting = host.dispatch(serde_json::from_value(
        json!({"op":"work","request":{"action":"list_waiting"}}),
    )?)?;
    assert_eq!(waiting["waiting"].as_array().unwrap().len(), 2);
    for item in waiting["waiting"].as_array().unwrap() {
        assert_eq!(item["kind"], "approval");
        assert!(item["scope"]["task_id"].is_null());
        assert!([a, b].contains(&item["scope"]["conversation_id"].as_i64().unwrap()));
    }
    assert_ne!(
        approval_a["execution"]["run"]["session_id"],
        approval_b["execution"]["run"]["session_id"]
    );
    assert!(call(&mut host, ConversationRequest::Start { conversation_id: a }).is_err());
    assert!(host
        .conversations
        .ensure_account_idle("openai", Some(&settings.model.account))
        .is_err());
    let mut next = settings.clone();
    next.instructions = "Use the changed instructions next time".into();
    call(
        &mut host,
        ConversationRequest::Update {
            conversation_id: a,
            revision: 0,
            settings: next.clone(),
            group: Some("Optional group".into()),
        },
    )?;
    assert_eq!(
        read(&mut host, a)?["execution"]["run"]["settings"]["instructions"],
        settings.instructions
    );
    assert!(approve(&mut host, b, &approval_a).is_err());
    approve(&mut host, a, &approval_a)?;
    // Wait on durable state only. No view polling is driving the provider.
    let deadline = Instant::now() + Duration::from_secs(20);
    while host
        .store
        .conversation_attempt(a)?
        .unwrap()
        .ended_ms
        .is_none()
    {
        ensure!(
            Instant::now() < deadline,
            "The worker did not finish without a view"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let completed = wait_for(&mut host, a, |v| v["execution"]["phase"] == "completed")?;
    export_contract_example(
        "lifecycle",
        &json!({
            "requests": [
                {"op":"conversation","request":{"action":"create","workspace":null,"settings":settings}},
                {"op":"conversation","request":{"action":"send","conversation_id":a,"client_id":"stable-client-id","text":"First conversation","source":null}},
                {"op":"conversation","request":{"action":"start","conversation_id":a}},
                {"op":"conversation","request":{"action":"answer","conversation_id":a,"run_id":approval_a["execution"]["approval"]["run_id"],"receipt":approval_a["execution"]["approval"]["receipt"],"decision":"approve","content":null}}
            ],
            "responses": {
                "approval": {"ok":true,"data":approval_a},
                "completed": {"ok":true,"data":completed},
                "failed_start": {"ok":true,"data":failure}
            }
        }),
        &project,
    )?;
    assert_eq!(
        completed["conversation"]["settings"]["instructions"],
        next.instructions
    );
    assert!(completed["messages"]
        .as_array()
        .unwrap()
        .iter()
        .any(|m| m["kind"] == "assistant"));
    assert_eq!(
        read(&mut host, b)?["execution"]["phase"],
        "awaiting_approval"
    );
    assert!(approve(&mut host, a, &approval_a).is_err());
    approve(&mut host, b, &approval_b)?;
    wait_for(&mut host, b, |v| v["execution"]["phase"] == "completed")?;
    let history = call(
        &mut host,
        ConversationRequest::History {
            conversation_id: a,
            cursor: None,
            limit: 20,
        },
    )?;
    assert!(history.is_object());
    // Internal adapter ownership rows do not become broken legacy task pages.
    let legacy = host.runtime.overview(None, 100)?;
    assert!(!legacy.tasks.iter().any(|t| t.request == "Conversation"));
    host.dispatch(Request::Shutdown {})?;
    Ok(())
}

#[test]
fn shutdown_preserves_pending_input_and_reopen_requires_explicit_start() -> Result<()> {
    let (project, mut host, settings) = fixture()?;
    let a = create(&mut host, &settings, None)?;
    let b = create(&mut host, &settings, None)?;
    let first = send(&mut host, a, "one", "Keep this conversation")?;
    let repeated = send(&mut host, a, "one", "Keep this conversation")?;
    assert_eq!(first["messages"], repeated["messages"]);
    assert!(send(&mut host, a, "one", "Different content").is_err());
    send(&mut host, b, "one", "Other conversation")?;
    for id in [a, b] {
        call(
            &mut host,
            ConversationRequest::Start {
                conversation_id: id,
            },
        )?;
    }
    let old = wait_for(&mut host, a, |v| {
        v["execution"]["phase"] == "awaiting_approval"
    })?;
    wait_for(&mut host, b, |v| {
        v["execution"]["phase"] == "awaiting_approval"
    })?;
    send(&mut host, a, "queued", "Continue after reopening")?;
    host.dispatch(Request::Shutdown {})?;
    for id in [a, b] {
        let attempt = host.store.conversation_attempt(id)?.unwrap();
        assert!(attempt.ended_ms.is_some());
        assert!(attempt.stop.unwrap().confirmed());
    }
    drop(host);
    let mut host = AppHost::open(project.root.path())?;
    assert_eq!(host.conversations.active_count(), 0);
    let restored = read(&mut host, a)?;
    assert_eq!(restored["execution"]["phase"], "cancelled");
    assert!(restored["execution"]["approval"].is_null());
    assert_eq!(restored["messages"].as_array().unwrap().len(), 2);
    assert!(restored["messages"][1]["submitted_run"].is_null());
    assert!(approve(&mut host, a, &old).is_err());
    call(&mut host, ConversationRequest::Start { conversation_id: a })?;
    let fresh = wait_for(&mut host, a, |v| {
        v["execution"]["phase"] == "awaiting_approval"
    })?;
    assert_ne!(
        old["execution"]["approval"]["receipt"],
        fresh["execution"]["approval"]["receipt"]
    );
    approve(&mut host, a, &fresh)?;
    wait_for(&mut host, a, |v| v["execution"]["phase"] == "completed")?;
    assert_eq!(host.store.conversation_runs(b)?.len(), 1);
    host.dispatch(Request::Shutdown {})?;
    Ok(())
}

#[test]
fn slow_discovery_does_not_block_requests_and_cancel_prevents_submission() -> Result<()> {
    let (project, mut host, settings) = fixture()?;
    let id = create(&mut host, &settings, None)?;
    send(&mut host, id, "one", "Do not submit after cancellation")?;
    let mut next = host.settings.clone();
    next.runtime.clients[0].connection_evidence = None;
    host.save_settings(&next)?;
    host.replace_settings(next)?;
    project.mode(Provider::Codex, "pause-model-list")?;
    let root = project.root.path().join("codex");
    // Always release the fixture so a failed assertion can still join workers.
    struct Release(PathBuf);
    impl Drop for Release {
        fn drop(&mut self) {
            let _ = std::fs::write(&self.0, "");
        }
    }
    let release = Release(root.join("models-release"));
    call(
        &mut host,
        ConversationRequest::Start {
            conversation_id: id,
        },
    )?;
    let deadline = Instant::now() + Duration::from_secs(15);
    while !root.join("models-ready").exists() {
        ensure!(Instant::now() < deadline, "Fixture discovery did not start");
        std::thread::sleep(Duration::from_millis(10));
    }
    // These calls complete while the model-list RPC remains deliberately blocked.
    assert_eq!(read(&mut host, id)?["execution"]["phase"], "starting");
    let other = create(&mut host, &settings, None)?;
    assert_ne!(other, id);
    assert!(host
        .cli_update_blocked(app_core::providers::Provider::Codex)
        .is_some());
    call(
        &mut host,
        ConversationRequest::Interrupt {
            conversation_id: id,
        },
    )?;
    assert!(!root.join("models-release").exists());
    drop(release);
    let ended = wait_for(&mut host, id, |v| v["execution"]["active"] == false)?;
    assert!(ended["execution"]["attempt"].is_null());
    assert!(ended["messages"][0]["submission_started_run"].is_null());
    assert!(!root.join("turn-requests").exists());
    host.dispatch(Request::Shutdown {})?;
    Ok(())
}

#[test]
fn uncertain_input_needs_its_exact_run_receipt_before_explicit_retry() -> Result<()> {
    let (project, mut host, settings) = fixture()?;
    let id = create(&mut host, &settings, None)?;
    send(&mut host, id, "one", "Keep one durable message")?;
    call(
        &mut host,
        ConversationRequest::Start {
            conversation_id: id,
        },
    )?;
    let pending = wait_for(&mut host, id, |v| {
        v["execution"]["phase"] == "awaiting_approval"
    })?;
    approve(&mut host, id, &pending)?;
    let ended = wait_for(&mut host, id, |v| v["execution"]["phase"] == "completed")?;
    let run = ended["execution"]["run"]["attempt_id"].as_i64().unwrap();
    let db = rusqlite::Connection::open(&project.db)?;
    db.execute("UPDATE conversation_messages SET data=json_set(data,'$.submitted_run',NULL) WHERE conversation_id=?1 AND seq=1", [id])?;
    call(
        &mut host,
        ConversationRequest::Start {
            conversation_id: id,
        },
    )?;
    wait_for(&mut host, id, |v| v["execution"]["phase"] == "failed")?;
    assert_eq!(host.store.conversation_runs(id)?.len(), 1);
    assert!(call(
        &mut host,
        ConversationRequest::RetryMessage {
            conversation_id: id,
            message_seq: 1,
            previous_run: run + 1
        }
    )
    .is_err());
    call(
        &mut host,
        ConversationRequest::RetryMessage {
            conversation_id: id,
            message_seq: 1,
            previous_run: run,
        },
    )?;
    call(
        &mut host,
        ConversationRequest::Start {
            conversation_id: id,
        },
    )?;
    let pending = wait_for(&mut host, id, |v| {
        v["execution"]["phase"] == "awaiting_approval"
    })?;
    approve(&mut host, id, &pending)?;
    let ended = wait_for(&mut host, id, |v| v["execution"]["phase"] == "completed")?;
    assert_eq!(
        ended["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| m["kind"] == "user")
            .count(),
        1
    );
    host.dispatch(Request::Shutdown {})?;
    Ok(())
}

#[test]
fn protocol_failure_retains_cleanup_ownership_without_stopping_other_conversations() -> Result<()> {
    let (project, mut host, settings) = fixture()?;
    let a = create(&mut host, &settings, None)?;
    let b = create(&mut host, &settings, None)?;
    project.mode(Provider::Codex, "hold")?;
    send(&mut host, a, "a", "Continue independently")?;
    call(&mut host, ConversationRequest::Start { conversation_id: a })?;
    wait_for(&mut host, a, |v| v["execution"]["phase"] == "running")?;
    project.mode(Provider::Codex, "early-eof")?;
    send(&mut host, b, "b", "Fail in the protocol")?;
    call(&mut host, ConversationRequest::Start { conversation_id: b })?;
    let failed = wait_for(&mut host, b, |v| {
        v["execution"]["phase"] == "cleanup_required"
    })?;
    assert!(failed["execution"]["active"].as_bool().unwrap());
    assert!(failed["execution"]["error"]
        .as_str()
        .unwrap()
        .contains("cleanup"));
    assert_eq!(read(&mut host, a)?["execution"]["phase"], "running");
    assert!(call(&mut host, ConversationRequest::Start { conversation_id: b }).is_err());
    let error = host.dispatch(Request::Shutdown {}).unwrap_err();
    assert!(error.to_string().contains("cleanup"));
    let a = host.store.conversation_attempt(a)?.unwrap();
    assert!(a.stop.unwrap().confirmed());
    let b = host.store.conversation_attempt(b)?.unwrap();
    assert!(!b.stop.unwrap().confirmed());
    assert!(host
        .runtime
        .ensure_account_idle("openai", &settings.model.account)
        .is_err());
    Ok(())
}

// Regenerate with BREMEN_EXPORT_CONVERSATION_CONTRACT=1 cargo test -p app-desktop
// --lib host::conversation_api::tests::conversations_run_without_views_and_isolate_failures_approvals_and_settings
// The export is a wire example, not a replayable permission or a golden timing test.
fn export_contract_example(name: &str, value: &Value, project: &Project) -> Result<()> {
    if std::env::var_os("BREMEN_EXPORT_CONVERSATION_CONTRACT").is_none() {
        return Ok(());
    }
    let text = serde_json::to_string_pretty(value)?
        .replace(
            project.root.path().canonicalize()?.to_str().unwrap(),
            "/example/app-data",
        )
        .replace(project.root.path().to_str().unwrap(), "/example/app-data");
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/host/conversation_api/fixtures");
    std::fs::create_dir_all(&path)?;
    std::fs::write(path.join(format!("{name}.json")), text + "\n")?;
    Ok(())
}

#[test]
fn shutdown_retries_persistence_after_confirmed_process_cleanup() -> Result<()> {
    let (project, mut host, settings) = fixture()?;
    let id = create(&mut host, &settings, None)?;
    send(&mut host, id, "one", "Finish and save the session cursor")?;
    call(
        &mut host,
        ConversationRequest::Start {
            conversation_id: id,
        },
    )?;
    let pending = wait_for(&mut host, id, |v| {
        v["execution"]["phase"] == "awaiting_approval"
    })?;
    let db = rusqlite::Connection::open(&project.db)?;
    db.execute_batch("CREATE TRIGGER fail_conversation_cursor BEFORE UPDATE ON conversation_runs BEGIN SELECT RAISE(FAIL,'fixture cursor write failed'); END;")?;
    approve(&mut host, id, &pending)?;
    wait_for(&mut host, id, |v| {
        v["execution"]["phase"] == "cleanup_required"
    })?;
    assert!(host
        .store
        .conversation_attempt(id)?
        .unwrap()
        .stop
        .unwrap()
        .confirmed());
    assert!(host.dispatch(Request::Shutdown {}).is_err());
    assert_eq!(
        read(&mut host, id)?["execution"]["phase"],
        "cleanup_required"
    );
    db.execute_batch("DROP TRIGGER fail_conversation_cursor")?;
    host.dispatch(Request::Shutdown {})?;
    assert_eq!(host.conversations.active_count(), 0);
    Ok(())
}

#[test]
fn queued_input_stays_in_the_active_run_and_settings_apply_only_to_the_next_run() -> Result<()> {
    let (_project, mut host, settings) = fixture()?;
    let id = create(&mut host, &settings, None)?;
    send(&mut host, id, "one", "First turn")?;
    call(
        &mut host,
        ConversationRequest::Start {
            conversation_id: id,
        },
    )?;
    let first = wait_for(&mut host, id, |v| {
        v["execution"]["phase"] == "awaiting_approval"
    })?;
    assert_eq!(first["execution"]["follow_up"], "after_turn");
    send(&mut host, id, "two", "Queued follow-up")?;
    let mut next = settings.clone();
    next.instructions = "Instructions for the next run".into();
    call(
        &mut host,
        ConversationRequest::Update {
            conversation_id: id,
            revision: 0,
            settings: next.clone(),
            group: None,
        },
    )?;
    approve(&mut host, id, &first)?;
    let second = wait_for(&mut host, id, |v| {
        v["execution"]["phase"] == "awaiting_approval"
            && v["execution"]["approval"]["receipt"] != first["execution"]["approval"]["receipt"]
    })?;
    assert_eq!(
        first["execution"]["run"]["attempt_id"],
        second["execution"]["run"]["attempt_id"]
    );
    assert_eq!(
        second["execution"]["run"]["settings"]["instructions"],
        settings.instructions
    );
    assert_eq!(
        second["messages"][1]["submitted_run"],
        first["execution"]["run"]["attempt_id"]
    );
    approve(&mut host, id, &second)?;
    wait_for(&mut host, id, |v| v["execution"]["phase"] == "completed")?;
    send(&mut host, id, "three", "Start with the new settings")?;
    call(
        &mut host,
        ConversationRequest::Start {
            conversation_id: id,
        },
    )?;
    let third = wait_for(&mut host, id, |v| {
        v["execution"]["phase"] == "awaiting_approval"
    })?;
    assert_ne!(
        third["execution"]["run"]["attempt_id"],
        first["execution"]["run"]["attempt_id"]
    );
    assert_eq!(
        third["execution"]["run"]["settings"]["instructions"],
        next.instructions
    );
    approve(&mut host, id, &third)?;
    wait_for(&mut host, id, |v| v["execution"]["phase"] == "completed")?;
    host.dispatch(Request::Shutdown {})?;
    Ok(())
}

#[test]
fn startup_failure_keeps_session_cleanup_available_for_shutdown_retry() -> Result<()> {
    let (project, mut host, settings) = fixture()?;
    let id = create(&mut host, &settings, None)?;
    send(
        &mut host,
        id,
        "one",
        "Keep this input until startup succeeds",
    )?;
    let db = rusqlite::Connection::open(&project.db)?;
    db.execute_batch("CREATE TRIGGER fail_conversation_initialization BEFORE UPDATE ON conversation_runs BEGIN SELECT RAISE(FAIL,'fixture initialization write failed'); END;")?;
    call(
        &mut host,
        ConversationRequest::Start {
            conversation_id: id,
        },
    )?;
    let failed = wait_for(&mut host, id, |v| {
        v["execution"]["phase"] == "cleanup_required"
    })?;
    assert_eq!(failed["execution"]["active"], true);
    assert!(failed["execution"]["error"]
        .as_str()
        .unwrap()
        .contains("fixture initialization write failed"));
    assert!(failed["messages"][0]["submission_started_run"].is_null());
    assert!(!project.root.path().join("codex/turn-requests").exists());
    assert!(host.dispatch(Request::Shutdown {}).is_err());
    db.execute_batch("DROP TRIGGER fail_conversation_initialization")?;
    host.dispatch(Request::Shutdown {})?;
    assert_eq!(host.conversations.active_count(), 0);
    let attempt = host.store.conversation_attempt(id)?.unwrap();
    assert!(attempt.ended_ms.is_some());
    assert!(attempt.stop.unwrap().confirmed());
    assert!(read(&mut host, id)?["messages"][0]["submission_started_run"].is_null());
    Ok(())
}

#[test]
fn interruption_during_settlement_leaves_follow_up_input_pending() -> Result<()> {
    let (project, mut host, settings) = fixture()?;
    let id = create(&mut host, &settings, None)?;
    let root = project.root.path().join("codex");
    std::fs::write(root.join("pause-settlement"), "")?;
    // Release the blocked RPC before host teardown even if an assertion fails.
    struct Release(PathBuf);
    impl Drop for Release {
        fn drop(&mut self) {
            let _ = std::fs::write(&self.0, "");
        }
    }
    let release = Release(root.join("settlement-release"));
    send(&mut host, id, "one", "Finish the first turn")?;
    call(
        &mut host,
        ConversationRequest::Start {
            conversation_id: id,
        },
    )?;
    let pending = wait_for(&mut host, id, |v| {
        v["execution"]["phase"] == "awaiting_approval"
    })?;
    send(&mut host, id, "two", "Keep this queued follow-up")?;
    approve(&mut host, id, &pending)?;
    let deadline = Instant::now() + Duration::from_secs(15);
    while !root.join("settlement-ready").exists() {
        ensure!(
            Instant::now() < deadline,
            "Fixture settlement did not start"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    call(
        &mut host,
        ConversationRequest::Interrupt {
            conversation_id: id,
        },
    )?;
    send(&mut host, id, "three", "Keep input accepted while stopping")?;
    drop(release);
    let stopped = wait_for(&mut host, id, |v| v["execution"]["active"] == false)?;
    assert_eq!(
        std::fs::read_to_string(root.join("turn-requests"))?
            .lines()
            .count(),
        1
    );
    for text in [
        "Keep this queued follow-up",
        "Keep input accepted while stopping",
    ] {
        let message = stopped["messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["text"] == text)
            .unwrap();
        assert!(message["submission_started_run"].is_null());
        assert!(message["submitted_run"].is_null());
    }
    host.dispatch(Request::Shutdown {})?;
    Ok(())
}

#[test]
fn quota_pause_exposes_reason_and_resume_time_and_stop_cancels_the_timer() -> Result<()> {
    let (project, mut host, settings) = fixture()?;
    let id = create(&mut host, &settings, None)?;
    send(&mut host, id, "one", "Wait for available quota")?;
    std::fs::write(project.root.path().join("codex/native-quota"), "100")?;
    call(
        &mut host,
        ConversationRequest::Start {
            conversation_id: id,
        },
    )?;
    let waiting = wait_for(&mut host, id, |v| {
        v["execution"]["phase"] == "waiting_for_quota"
    })?;
    assert_eq!(waiting["execution"]["recovery"]["reason"], "quota");
    assert!(waiting["execution"]["recovery"]["resets_ms"].is_i64());
    assert!(waiting["execution"]["recovery"]["retry_at_ms"].is_i64());
    assert_eq!(waiting["execution"]["active"], true);
    assert_eq!(waiting["execution"]["can_resume"], false);
    call(
        &mut host,
        ConversationRequest::Interrupt {
            conversation_id: id,
        },
    )?;
    let paused = wait_for(&mut host, id, |v| v["execution"]["active"] == false)?;
    assert_eq!(paused["execution"]["phase"], "paused");
    assert!(paused["execution"]["recovery"]["retry_at_ms"].is_null());
    assert_eq!(paused["execution"]["can_resume"], true);
    assert!(paused["messages"][0]["submission_started_run"].is_null());
    export_contract_example(
        "recovery",
        &json!({"waiting": waiting, "paused": paused,
        "retry_continuation_request": {"op":"conversation","request":{"action":"retry_continuation","conversation_id":id,"previous_run":42}}}),
        &project,
    )?;
    Ok(())
}

#[test]
fn invalid_approval_content_keeps_the_request_available_for_cancellation() -> Result<()> {
    let (project, mut host, settings) = fixture()?;
    let id = create(&mut host, &settings, Some(project.workspace))?;
    send(&mut host, id, "one", "Perform the approved operation")?;
    call(
        &mut host,
        ConversationRequest::Start {
            conversation_id: id,
        },
    )?;
    let waiting = wait_for(&mut host, id, |v| {
        v["execution"]["phase"] == "awaiting_approval"
    })?;
    let approval = &waiting["execution"]["approval"];
    assert!(call(
        &mut host,
        ConversationRequest::Answer {
            conversation_id: id,
            run_id: approval["run_id"].as_i64().unwrap(),
            receipt: approval["receipt"].as_str().unwrap().into(),
            decision: ConversationDecision::Approve,
            content: Some(json!({})),
        },
    )
    .is_err());
    assert_eq!(
        read(&mut host, id)?["execution"]["approval"]["receipt"],
        approval["receipt"]
    );
    call(
        &mut host,
        ConversationRequest::Interrupt {
            conversation_id: id,
        },
    )?;
    let stopped = wait_for(&mut host, id, |v| v["execution"]["active"] == false)?;
    assert_eq!(stopped["execution"]["attempt"]["outcome"], "Cancelled");
    assert_eq!(stopped["execution"]["phase"], "cancelled");
    assert!(stopped["execution"]["error"].is_null());
    Ok(())
}

#[test]
fn cleanup_recovery_keeps_other_conversations_running_and_requires_a_fresh_confirmation(
) -> Result<()> {
    let (project, mut host, settings) = fixture()?;
    let a = create(&mut host, &settings, Some(project.workspace.clone()))?;
    let b = create(&mut host, &settings, Some(project.workspace.clone()))?;
    project.mode(Provider::Codex, "hold")?;
    send(&mut host, a, "a", "Continue independently")?;
    call(&mut host, ConversationRequest::Start { conversation_id: a })?;
    let running = wait_for(&mut host, a, |v| v["execution"]["phase"] == "running")?;
    let active_run = running["execution"]["run"]["attempt_id"].as_i64().unwrap();
    assert!(call(
        &mut host,
        ConversationRequest::Recover {
            conversation_id: a,
            previous_run: active_run
        }
    )
    .is_err());
    project.mode(Provider::Codex, "early-eof")?;
    send(&mut host, b, "b", "Fail in the protocol")?;
    let db = rusqlite::Connection::open(project.root.path().join("tasks.sqlite"))?;
    db.execute_batch(&format!("CREATE TRIGGER fail_delivery BEFORE UPDATE ON conversation_messages WHEN NEW.conversation_id={b} AND json_extract(NEW.data,'$.submitted_run') IS NOT NULL BEGIN SELECT RAISE(FAIL,'fixture delivery receipt failed'); END;"))?;
    call(&mut host, ConversationRequest::Start { conversation_id: b })?;
    let failed = wait_for(&mut host, b, |v| v["execution"]["can_recover"] == true)?;
    db.execute_batch("DROP TRIGGER fail_delivery")?;
    assert!(failed["messages"][0]["submission_started_run"].is_number());
    assert!(failed["messages"][0]["submitted_run"].is_null());
    let run = failed["execution"]["run"]["attempt_id"].as_i64().unwrap();
    let messages = failed["messages"].clone();
    let request = json!({"op":"conversation", "request":{"action":"recover", "conversation_id":b, "previous_run":run}});
    let accepted = host.dispatch(serde_json::from_value(request.clone())?)?;
    let first = wait_for(&mut host, b, |v| {
        v["execution"]["approval"]["kind"] == "execution_cleanup"
    })?;
    assert_eq!(read(&mut host, a)?["execution"]["phase"], "running");
    assert!(call(&mut host, ConversationRequest::Start { conversation_id: b }).is_err());
    let old = first["execution"]["approval"].clone();
    call(
        &mut host,
        ConversationRequest::Answer {
            conversation_id: b,
            run_id: run,
            receipt: old["receipt"].as_str().unwrap().into(),
            decision: ConversationDecision::Decline,
            content: None,
        },
    )?;
    wait_for(&mut host, b, |v| v["execution"]["can_recover"] == true)?;
    call(
        &mut host,
        ConversationRequest::Recover {
            conversation_id: b,
            previous_run: run,
        },
    )?;
    let second = wait_for(&mut host, b, |v| v["execution"]["approval"].is_object())?;
    assert_ne!(second["execution"]["approval"]["receipt"], old["receipt"]);
    assert!(approve(&mut host, b, &first).is_err());
    approve(&mut host, b, &second)?;
    let recovered = wait_for(&mut host, b, |v| v["execution"]["active"] == false)?;
    assert_eq!(recovered["messages"], messages);
    assert_eq!(
        recovered["execution"]["attempt"]["stop"]["confirmed_by"],
        "user"
    );
    assert_eq!(recovered["execution"]["can_recover"], false);
    assert_eq!(
        recovered["execution"]["can_resume"], false,
        "uncertain input cannot be replayed"
    );
    assert_eq!(read(&mut host, a)?["execution"]["phase"], "running");
    assert_eq!(host.store.conversation_runs(b)?.len(), 1);
    export_contract_example(
        "cleanup",
        &json!({"request":request,"accepted":accepted,"confirmation":second,"recovered":recovered}),
        &project,
    )?;
    host.dispatch(Request::Shutdown {})?;
    Ok(())
}

#[test]
fn cleanup_can_be_retried_after_shutdown_and_cancellation_invalidates_its_receipt() -> Result<()> {
    let (project, mut host, settings) = fixture()?;
    let id = create(&mut host, &settings, None)?;
    project.mode(Provider::Codex, "early-eof")?;
    send(&mut host, id, "one", "Preserve this execution")?;
    call(
        &mut host,
        ConversationRequest::Start {
            conversation_id: id,
        },
    )?;
    let failed = wait_for(&mut host, id, |v| v["execution"]["can_recover"] == true)?;
    let run = failed["execution"]["run"]["attempt_id"].as_i64().unwrap();
    assert!(host.dispatch(Request::Shutdown {}).is_err());
    call(
        &mut host,
        ConversationRequest::Recover {
            conversation_id: id,
            previous_run: run,
        },
    )?;
    let first = wait_for(&mut host, id, |v| v["execution"]["approval"].is_object())?;
    assert!(host.dispatch(Request::Shutdown {}).is_err());
    assert!(read(&mut host, id)?["execution"]["approval"].is_null());
    assert!(approve(&mut host, id, &first).is_err());
    call(
        &mut host,
        ConversationRequest::Recover {
            conversation_id: id,
            previous_run: run,
        },
    )?;
    let second = wait_for(&mut host, id, |v| v["execution"]["approval"].is_object())?;
    assert_ne!(
        first["execution"]["approval"]["receipt"],
        second["execution"]["approval"]["receipt"]
    );
    approve(&mut host, id, &second)?;
    wait_for(&mut host, id, |v| v["execution"]["active"] == false)?;
    assert!(call(
        &mut host,
        ConversationRequest::Start {
            conversation_id: id
        }
    )
    .is_err());
    host.dispatch(Request::Shutdown {})?;
    Ok(())
}

#[test]
fn cleanup_retries_retained_cursor_writes_without_replaying_completed_work() -> Result<()> {
    let (project, mut host, settings) = fixture()?;
    let id = create(&mut host, &settings, None)?;
    send(&mut host, id, "one", "Complete once")?;
    call(
        &mut host,
        ConversationRequest::Start {
            conversation_id: id,
        },
    )?;
    let pending = wait_for(&mut host, id, |v| v["execution"]["approval"].is_object())?;
    let db = rusqlite::Connection::open(&project.db)?;
    db.execute_batch("CREATE TRIGGER fail_cursor BEFORE UPDATE ON conversation_runs BEGIN SELECT RAISE(FAIL,'fixture cursor persistence failed'); END;")?;
    approve(&mut host, id, &pending)?;
    let failed = wait_for(&mut host, id, |v| v["execution"]["can_recover"] == true)?;
    let run = failed["execution"]["run"]["attempt_id"].as_i64().unwrap();
    call(
        &mut host,
        ConversationRequest::Recover {
            conversation_id: id,
            previous_run: run,
        },
    )?;
    wait_for(&mut host, id, |v| {
        v["execution"]["can_recover"] == true
            && v["execution"]["error"]
                .as_str()
                .is_some_and(|s| s.contains("cursor persistence failed"))
    })?;
    db.execute_batch("DROP TRIGGER fail_cursor")?;
    call(
        &mut host,
        ConversationRequest::Recover {
            conversation_id: id,
            previous_run: run,
        },
    )?;
    let recovered = wait_for(&mut host, id, |v| v["execution"]["active"] == false)?;
    assert_eq!(recovered["messages"], failed["messages"]);
    assert!(recovered["execution"]["recovery"]["resume_run"].is_null());
    assert!(recovered["execution"]["recovery"]["retry_at_ms"].is_null());
    assert_eq!(recovered["execution"]["can_resume"], false);
    assert_eq!(host.store.conversation_runs(id)?.len(), 1);
    assert!(recovered["execution"]["approval"].is_null());
    host.dispatch(Request::Shutdown {})?;
    Ok(())
}

#[test]
fn follow_up_steers_one_turn_without_interrupting_its_command() -> Result<()> {
    let (project, mut host, settings) = fixture_with_steering(Some("accepted"))?;
    std::fs::write(
        project.root.path().join("codex/workflow.json"),
        serde_json::to_vec(&json!({
            "text":"Finished with follow-up", "preapproved":true, "detach":true,
            "native_commands":[["/bin/sh","-c","touch command-ready; while [ ! -f command-release ]; do sleep .01; done; touch command-finished"]]
        }))?,
    )?;
    let id = create(&mut host, &settings, Some(project.workspace.clone()))?;
    send(&mut host, id, "one", "Start the command")?;
    call(
        &mut host,
        ConversationRequest::Start {
            conversation_id: id,
        },
    )?;
    let running = wait_for(&mut host, id, |v| {
        v["execution"]["follow_up"] == "current_turn"
            && project.workspace.join("command-ready").exists()
    })?;
    send(&mut host, id, "two", "Also check the result")?;
    let delivered = wait_for(&mut host, id, |v| {
        v["messages"][1]["submitted_run"].is_i64()
    })?;
    assert_eq!(
        delivered["execution"]["run"]["attempt_id"],
        running["execution"]["run"]["attempt_id"]
    );
    assert_eq!(delivered["execution"]["phase"], "running");
    assert!(!project.workspace.join("command-finished").exists());
    assert!(!project.root.path().join("codex/cancel-observed").exists());
    // A retried host request must not submit the same input again.
    send(&mut host, id, "two", "Also check the result")?;
    std::fs::write(project.workspace.join("command-release"), "")?;
    let done = wait_for(&mut host, id, |v| v["execution"]["phase"] == "completed")?;
    assert!(project.workspace.join("command-finished").exists());
    assert!(done["execution"]["follow_up"].is_null());
    let requests = std::fs::read_to_string(project.root.path().join("codex/steer-requests"))?;
    assert_eq!(requests.lines().count(), 1);
    let request: Value = serde_json::from_str(requests.lines().next().unwrap())?;
    assert_eq!(request["expectedTurnId"], "turn-1");
    assert!(request["input"][0]["text"]
        .as_str()
        .unwrap()
        .contains("Also check the result"));
    assert_eq!(
        std::fs::read_to_string(project.root.path().join("codex/turn-requests"))?
            .lines()
            .count(),
        1
    );
    export_contract_example(
        "follow-up",
        &json!({"running":running,"delivered":delivered,"completed":done}),
        &project,
    )?;
    Ok(())
}

#[test]
fn follow_up_preserves_the_pending_approval_and_applied_settings() -> Result<()> {
    let (project, mut host, settings) = fixture_with_steering(Some("accepted"))?;
    let id = create(&mut host, &settings, None)?;
    send(&mut host, id, "one", "First request")?;
    call(
        &mut host,
        ConversationRequest::Start {
            conversation_id: id,
        },
    )?;
    let first = wait_for(&mut host, id, |v| {
        v["execution"]["phase"] == "awaiting_approval"
            && v["execution"]["follow_up"] == "current_turn"
    })?;
    let mut next = settings.clone();
    next.instructions = "Next run only".into();
    call(
        &mut host,
        ConversationRequest::Update {
            conversation_id: id,
            revision: 0,
            settings: next,
            group: None,
        },
    )?;
    send(&mut host, id, "two", "Keep the current command")?;
    let delivered = wait_for(&mut host, id, |v| {
        v["messages"][1]["submitted_run"].is_i64()
    })?;
    assert_eq!(
        delivered["execution"]["approval"],
        first["execution"]["approval"]
    );
    assert_eq!(
        delivered["execution"]["run"]["settings"]["instructions"],
        settings.instructions
    );
    approve(&mut host, id, &delivered)?;
    wait_for(&mut host, id, |v| v["execution"]["phase"] == "completed")?;
    assert_eq!(
        std::fs::read_to_string(project.root.path().join("codex/turn-requests"))?
            .lines()
            .count(),
        1
    );
    Ok(())
}

#[test]
fn follow_up_precondition_rejection_defers_to_the_next_turn() -> Result<()> {
    let (project, mut host, settings) = fixture_with_steering(Some("deferred"))?;
    let id = create(&mut host, &settings, None)?;
    send(&mut host, id, "one", "First request")?;
    call(
        &mut host,
        ConversationRequest::Start {
            conversation_id: id,
        },
    )?;
    let first = wait_for(&mut host, id, |v| {
        v["execution"]["phase"] == "awaiting_approval"
    })?;
    send(&mut host, id, "two", "Next input")?;
    let deferred = wait_for(&mut host, id, |v| {
        v["execution"]["follow_up"] == "after_turn"
    })?;
    assert!(deferred["messages"][1]["submission_started_run"].is_null());
    assert!(deferred["messages"][1]["submitted_run"].is_null());
    approve(&mut host, id, &first)?;
    let second = wait_for(&mut host, id, |v| {
        v["execution"]["phase"] == "awaiting_approval"
            && v["execution"]["approval"]["receipt"] != first["execution"]["approval"]["receipt"]
    })?;
    assert!(second["messages"][1]["submitted_run"].is_i64());
    assert_eq!(
        second["execution"]["run"]["attempt_id"],
        first["execution"]["run"]["attempt_id"]
    );
    approve(&mut host, id, &second)?;
    wait_for(&mut host, id, |v| v["execution"]["phase"] == "completed")?;
    assert_eq!(
        std::fs::read_to_string(project.root.path().join("codex/steer-requests"))?
            .lines()
            .count(),
        1
    );
    Ok(())
}

#[test]
fn follow_up_without_a_valid_receipt_is_not_resent() -> Result<()> {
    for behavior in ["lost", "wrong", "rejected"] {
        let (project, mut host, settings) = fixture_with_steering(Some(behavior))?;
        let id = create(&mut host, &settings, None)?;
        send(&mut host, id, "one", "First request")?;
        call(
            &mut host,
            ConversationRequest::Start {
                conversation_id: id,
            },
        )?;
        wait_for(&mut host, id, |v| {
            v["execution"]["phase"] == "awaiting_approval"
        })?;
        send(&mut host, id, "two", "Uncertain delivery")?;
        let stopped = wait_for(&mut host, id, |v| {
            v["execution"]["active"] == false || v["execution"]["can_recover"] == true
        })?;
        assert!(
            stopped["messages"][1]["submission_started_run"].is_i64(),
            "{behavior}: {stopped}"
        );
        assert!(stopped["messages"][1]["submitted_run"].is_null());
        assert_eq!(stopped["execution"]["can_resume"], false);
        assert!(call(
            &mut host,
            ConversationRequest::Start {
                conversation_id: id
            }
        )
        .is_err());
        assert_eq!(
            std::fs::read_to_string(project.root.path().join("codex/steer-requests"))?
                .lines()
                .count(),
            1
        );
        assert_eq!(
            std::fs::read_to_string(project.root.path().join("codex/turn-requests"))?
                .lines()
                .count(),
            1
        );
    }
    Ok(())
}

#[test]
fn follow_up_rechecks_completion_and_stop_after_metadata_refresh() -> Result<()> {
    for cancel in [false, true] {
        let (project, mut host, settings) = fixture_with_steering(Some("accepted"))?;
        let cli = project.root.path().join("codex");
        std::fs::write(
            cli.join("workflow.json"),
            serde_json::to_vec(&json!([
                {"text":"First result", "preapproved":true, "detach":true,
                 "native_commands":[["/bin/sh","-c","touch command-ready; while [ ! -f command-release ]; do sleep .01; done; touch command-finished"]]},
                {"text":"Follow-up result"}
            ]))?,
        )?;
        let id = create(&mut host, &settings, Some(project.workspace.clone()))?;
        send(&mut host, id, "one", "First request")?;
        call(
            &mut host,
            ConversationRequest::Start {
                conversation_id: id,
            },
        )?;
        wait_for(&mut host, id, |v| {
            v["execution"]["follow_up"] == "current_turn"
                && project.workspace.join("command-ready").exists()
        })?;
        std::fs::write(cli.join("pause-steer-refresh"), "")?;
        send(&mut host, id, "two", "Next input")?;
        wait_for(&mut host, id, |_| cli.join("steer-refresh-ready").exists())?;
        if cancel {
            call(
                &mut host,
                ConversationRequest::Interrupt {
                    conversation_id: id,
                },
            )?;
        }
        std::fs::write(project.workspace.join("command-release"), "")?;
        wait_for(&mut host, id, |_| {
            project.workspace.join("command-finished").exists()
        })?;
        // Release the RPC only after the provider has published the terminal event.
        // A marker in the fixture avoids depending on process scheduling here.
        wait_for(&mut host, id, |_| cli.join("steer-turn-completed").exists())?;
        std::fs::write(cli.join("steer-refresh-release"), "")?;
        let done = wait_for(&mut host, id, |v| v["execution"]["active"] == false)?;
        assert!(!cli.join("steer-requests").exists());
        if cancel {
            assert!(done["messages"][1]["submission_started_run"].is_null());
            assert!(done["messages"][1]["submitted_run"].is_null());
        } else {
            assert_eq!(done["execution"]["phase"], "completed");
            assert!(done["messages"][1]["submitted_run"].is_i64());
        }
        assert_eq!(
            std::fs::read_to_string(cli.join("turn-requests"))?
                .lines()
                .count(),
            if cancel { 1 } else { 2 }
        );
    }
    Ok(())
}

#[test]
fn follow_up_checks_quota_and_preserves_a_failed_delivery_commit() -> Result<()> {
    for deny_quota in [false, true] {
        let (project, mut host, settings) = fixture_with_steering(Some("accepted"))?;
        let id = create(&mut host, &settings, None)?;
        send(&mut host, id, "one", "First request")?;
        call(
            &mut host,
            ConversationRequest::Start {
                conversation_id: id,
            },
        )?;
        wait_for(&mut host, id, |v| {
            v["execution"]["phase"] == "awaiting_approval"
        })?;
        let db = rusqlite::Connection::open(project.root.path().join("tasks.sqlite"))?;
        if deny_quota {
            std::fs::write(project.root.path().join("codex/native-quota"), "90")?;
        } else {
            db.execute_batch("CREATE TRIGGER fail_follow_up_receipt BEFORE UPDATE ON conversation_messages WHEN NEW.seq=2 AND json_extract(NEW.data,'$.submitted_run') IS NOT NULL BEGIN SELECT RAISE(FAIL,'fixture receipt commit failed'); END;")?;
        }
        send(&mut host, id, "two", "Follow-up input")?;
        let done = wait_for(&mut host, id, |v| {
            if deny_quota {
                v["execution"]["phase"] == "waiting_for_quota"
            } else {
                !v["execution"]["error"].is_null()
            }
        })?;
        assert!(done["messages"][1]["submitted_run"].is_null());
        assert_eq!(
            done["messages"][1]["submission_started_run"].is_null(),
            deny_quota
        );
        assert_eq!(
            project.root.path().join("codex/steer-requests").exists(),
            !deny_quota
        );
        host.dispatch(Request::Shutdown {})?;
    }
    Ok(())
}

#[test]
fn follow_up_observes_metadata_response_tails_before_sending() -> Result<()> {
    for kind in ["account", "quota", "partial_cancel", "plan"] {
        let (project, mut host, settings) = fixture_with_steering(Some("accepted"))?;
        let cli = project.root.path().join("codex");
        let id = create(&mut host, &settings, None)?;
        send(&mut host, id, "one", "First request")?;
        call(
            &mut host,
            ConversationRequest::Start {
                conversation_id: id,
            },
        )?;
        let approval = wait_for(&mut host, id, |v| {
            v["execution"]["phase"] == "awaiting_approval"
        })?;
        std::fs::write(cli.join("steer-refresh-tail"), kind)?;
        send(&mut host, id, "two", "Follow-up input")?;
        if kind == "partial_cancel" {
            wait_for(&mut host, id, |_| cli.join("steer-tail-ready").exists())?;
            call(
                &mut host,
                ConversationRequest::Interrupt {
                    conversation_id: id,
                },
            )?;
            std::fs::write(cli.join("steer-tail-release"), "")?;
        }
        if kind == "plan" {
            let delivered = wait_for(&mut host, id, |v| {
                v["messages"][1]["submitted_run"].is_i64()
            })?;
            assert_eq!(
                delivered["execution"]["approval"],
                approval["execution"]["approval"]
            );
            assert_eq!(
                std::fs::read_to_string(cli.join("steer-requests"))?
                    .lines()
                    .count(),
                1
            );
            approve(&mut host, id, &delivered)?;
            wait_for(&mut host, id, |v| v["execution"]["phase"] == "completed")?;
        } else {
            let done = wait_for(&mut host, id, |v| {
                v["execution"]["active"] == false
                    || v["execution"]["can_recover"] == true
                    || v["execution"]["phase"] == "waiting_for_quota"
            })?;
            assert!(
                !cli.join("steer-requests").exists(),
                "{kind}: follow-up crossed an unread metadata event"
            );
            assert!(
                done["messages"][1]["submitted_run"].is_null(),
                "{kind}: {done}"
            );
            assert!(
                done["messages"][1]["submission_started_run"].is_null(),
                "{kind}: {done}"
            );
            if kind == "account" {
                assert_eq!(done["execution"]["can_recover"], true);
            } else {
                assert_eq!(
                    done["execution"]["phase"],
                    if kind == "quota" {
                        "waiting_for_quota"
                    } else {
                        "cancelled"
                    }
                );
                host.dispatch(Request::Shutdown {})?;
            }
        }
    }
    Ok(())
}

fn work_call(host: &mut AppHost, request: Value) -> Result<Value> {
    host.dispatch(serde_json::from_value(
        json!({"op":"work","request":request}),
    )?)
}

fn execution_task(
    host: &mut AppHost,
    project: &Project,
    settings: ConversationSettings,
) -> Result<i64> {
    use app_core::work::{TaskDetails, TeamDefinition, TeamRole, TeamVersion};
    let team = host.store.create_work_team(TeamDefinition {
        name: "Execution team".into(),
        coordinator_role_id: "coordinate".into(),
        roles: vec![
            TeamRole {
                id: "coordinate".into(),
                name: "Coordinator".into(),
                settings: settings.clone(),
            },
            TeamRole {
                id: "build".into(),
                name: "Builder".into(),
                settings,
            },
        ],
    })?;
    Ok(host
        .store
        .create_work_task(
            TaskDetails {
                title: "Coupons".into(),
                goal: "Add coupons".into(),
            },
            &project.workspace,
            TeamVersion {
                id: team.id,
                revision: team.revision,
            },
        )?
        .id)
}

#[test]
fn work_start_returns_a_job_before_completion_and_retries_never_dispatch_it_again() -> Result<()> {
    let (project, mut host, settings) = fixture()?;
    let task = execution_task(&mut host, &project, settings.clone())?;
    let request = json!({"action":"start_job","task_id":task,"request_id":"coupon-server","role_id":"build","purpose":"Implement coupons"});
    let accepted = work_call(&mut host, request.clone())?;
    let job = accepted["job"]["id"].as_i64().unwrap();
    let conversation = accepted["job"]["conversation_id"].as_i64().unwrap();
    assert!(accepted["start"]["dispatch_error"].is_null());
    assert!(accepted["execution"]["active"].as_bool().unwrap());
    assert_ne!(accepted["execution"]["phase"], "completed");
    assert!(host.view.is_none());
    let waiting = wait_for(&mut host, conversation, |v| {
        v["execution"]["phase"] == "awaiting_approval"
    })?;
    assert_eq!(
        waiting["execution"]["run"]["settings"],
        serde_json::to_value(&settings)?
    );
    assert_eq!(
        waiting["conversation"]["workspace"],
        project.workspace.canonicalize()?.to_string_lossy().as_ref()
    );
    let retry = work_call(&mut host, request.clone())?;
    assert_eq!(retry["start"], accepted["start"]);
    assert_eq!(host.store.work_jobs(task)?.len(), 1);
    assert_eq!(host.store.conversation_runs(conversation)?.len(), 1);
    assert!(work_call(&mut host, json!({"action":"resume_job","job_id":job})).is_err());
    approve(&mut host, conversation, &waiting)?;
    wait_for(&mut host, conversation, |v| {
        v["execution"]["phase"] == "completed"
    })?;
    let retry = work_call(&mut host, request.clone())?;
    assert_eq!(retry["execution"]["phase"], "completed");
    assert_eq!(host.store.conversation_runs(conversation)?.len(), 1);
    host.dispatch(Request::Shutdown {})?;
    drop(host);
    let mut host = AppHost::open(project.root.path())?;
    let retry = work_call(&mut host, request)?;
    assert_eq!(retry["job"]["id"], job);
    assert_eq!(host.conversations.active_count(), 0);
    assert_eq!(host.store.conversation_runs(conversation)?.len(), 1);
    Ok(())
}

#[test]
fn saved_job_needs_explicit_resume_and_stops_through_its_conversation() -> Result<()> {
    let (project, mut host, settings) = fixture()?;
    let task = execution_task(&mut host, &project, settings)?;
    let (start, _) = host.store.prepare_work_job_start(
        task,
        "saved-before-dispatch",
        "build",
        "Implement coupons",
    )?;
    // A saved request is not an instruction to launch on a read or retry.
    let request = json!({"action":"start_job","task_id":task,"request_id":"saved-before-dispatch","role_id":"build","purpose":"Implement coupons"});
    let retry = work_call(&mut host, request.clone())?;
    assert_eq!(retry["execution"]["phase"], "idle");
    assert!(host
        .store
        .conversation_attempt(start.conversation_id)?
        .is_none());
    work_call(
        &mut host,
        json!({"action":"resume_job","job_id":start.job_id}),
    )?;
    wait_for(&mut host, start.conversation_id, |v| {
        v["execution"]["phase"] == "awaiting_approval"
    })?;
    work_call(
        &mut host,
        json!({"action":"interrupt_job","job_id":start.job_id}),
    )?;
    let stopped = wait_for(&mut host, start.conversation_id, |v| {
        v["execution"]["active"] == false
    })?;
    assert_eq!(stopped["execution"]["phase"], "cancelled");
    assert!(work_call(&mut host, request)?["execution"]["approval"].is_null());
    assert_eq!(
        host.store.conversation_runs(start.conversation_id)?.len(),
        1
    );
    host.dispatch(Request::Shutdown {})?;
    Ok(())
}
