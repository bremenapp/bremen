use super::*;
use crate::Assignment;
use crate::Billing;
use crate::CheckResult;
use crate::Effort;
use crate::EffortSupport;
use crate::ExecutionPreferences;
use crate::ExecutionSelection;
use crate::ModelId;
use crate::ModelPolicy;
use crate::Policy;
use crate::Progress;
use crate::QuotaLimit;
use crate::QuotaLimitReached;
use crate::Speed;
use crate::Task;
use crate::TaskState;
use crate::Verification;
use std::{fs, thread};
use tempfile::TempDir;

// A protocol peer, not a model substitute. It exercises the product adapter's
// framing, admission, storage and cleanup through actual child-process pipes.
static SERVER: std::sync::LazyLock<String> =
    std::sync::LazyLock::new(|| crate::test_support::Provider::Codex.fixture_script());
#[path = "tests/cleanup.rs"]
mod cleanup_tests;
#[path = "tests/conformance.rs"]
mod conformance;
#[path = "tests/overload.rs"]
mod overload_tests;
use crate::test_support::{codex_runtime as runtime_fixture, fixture_cache};

#[test]
fn source_metadata_is_optional_but_native_threads_must_remain_durable() -> Result<()> {
    for mode in [
        "normal",
        "missing-thread-source",
        "ephemeral-native",
        "changed-thread-model",
        "changed-thread-provider",
    ] {
        let mut p = Project::new(mode);
        let connected = CodexAttempt::connect_native(&mut p.store, p.attempt.id, &p.discovery);
        let params: Value =
            serde_json::from_slice(&fs::read(p.root.path().join("thread-params"))?)?;
        assert_eq!(params["ephemeral"], false);
        assert_eq!(params["threadSource"], HIDDEN_THREAD_SOURCE);
        assert_eq!(params["approvalPolicy"], "on-request");
        assert_eq!(params["approvalsReviewer"], "user");
        assert!(!p.root.path().join("turn-requests").exists());
        if matches!(mode, "normal" | "missing-thread-source") {
            let mut session = connected?;
            assert_eq!(session.state.hidden_thread, mode == "normal");
            session.abort(&mut p.store, Outcome::Cancelled)?;
        } else {
            assert!(connected.err().unwrap().to_string().contains(
                if mode.starts_with("changed-thread-") {
                    "different model or provider"
                } else {
                    "durable execution thread"
                }
            ));
        }
    }
    Ok(())
}

#[test]
fn selected_account_home_preserves_instructions_and_saved_grants() -> Result<()> {
    for changed_home in [false, true] {
        let mut p = Project::new("normal");
        let profile = p.root.path().join("selected-account");
        fs::create_dir_all(profile.join("rules"))?;
        fs::write(profile.join("AGENTS.md"), "selected account instructions")?;
        fs::write(
            profile.join("rules/allow.rules"),
            "prefix_rule(pattern=[\"cat\"], decision=\"allow\")",
        )?;
        // Probe the adapter's actual child sandbox before the protocol peer
        // answers initialization. Discovery remains an ordinary metadata call.
        let server = SERVER.replace(
            "thread_id = 'fixture-thread'",
            r#"if 'app-server' in sys.argv and profile is not None:
 assert profile is not None
 assert (profile/'AGENTS.md').read_text() == 'selected account instructions'
 if (profile/'rules/allow.rules').exists():
  assert 'prefix_rule' in (profile/'rules/allow.rules').read_text()
 (root/'selected-home-visible').touch()
thread_id = 'fixture-thread'"#,
        );
        fixture_cache::replace(&p.discovery.executable, &server)?;
        let mut discovery = CodexDiscovery::read_with_rehearsal(
            &mut p.store,
            &p.discovery.executable,
            &p.task.workspace,
            Some(&profile),
            None,
            &mut |_| {},
        )?;
        assert_eq!(discovery.codex_home.logical, profile);
        assert_eq!(discovery.account, p.discovery.account);
        if changed_home {
            let replacement = p.root.path().join("replacement-account");
            fs::create_dir(&replacement)?;
            fs::write(
                replacement.join("AGENTS.md"),
                "selected account instructions",
            )?;
            discovery.profile = Some(replacement);
        }
        let connected = CodexAttempt::connect_native(&mut p.store, p.attempt.id, &discovery);
        assert!(p.root.path().join("selected-home-visible").exists());
        if changed_home {
            assert!(connected
                .err()
                .context("changed account home was accepted")?
                .to_string()
                .contains("Codex home changed after discovery"));
            assert!(!p.root.path().join("thread-params").exists());
        } else {
            let mut session = connected?;
            assert!(session.state.hidden_thread);
            session.abort(&mut p.store, Outcome::Cancelled)?;
        }
        assert!(!p.root.path().join("turn-requests").exists());
    }
    Ok(())
}

#[test]
fn schema_without_source_metadata_connects_without_a_visibility_promise() -> Result<()> {
    let mut p = Project::new("missing-hidden-protocol");
    assert!(!p.discovery.source_tag_supported);
    assert_eq!(
        p.discovery.unverified,
        ["Codex desktop visibility", "Codex source metadata"]
    );
    let compatibility = crate::providers::Discovery::Codex(p.discovery.clone()).compatibility();
    assert_eq!(
        compatibility.unverified,
        ["Codex desktop visibility", "Codex source metadata"]
    );
    let mut session = CodexAttempt::connect_native(&mut p.store, p.attempt.id, &p.discovery)?;
    assert!(!session.state.hidden_thread);
    let params: Value = serde_json::from_slice(&fs::read(p.root.path().join("thread-params"))?)?;
    assert!(params.get("threadSource").is_none(), "{params}");
    assert_eq!(params["ephemeral"], false);
    session.abort(&mut p.store, Outcome::Cancelled)?;
    assert!(!p.root.path().join("turn-requests").exists());
    Ok(())
}

#[test]
fn native_resume_preserves_history_when_source_metadata_is_missing() -> Result<()> {
    for mode in [
        "normal",
        "legacy",
        "archived",
        "deleted",
        "missing-thread-source",
        "ephemeral-native",
        "changed-thread-model",
        "changed-thread-provider",
    ] {
        let mut p = Project::new("workflow");
        fs::write(p.root.path().join("workflow.json"), r#"{"text":"done"}"#)?;
        let configured = p.root.path().join("configured-developer-instructions");
        let effective = p.root.path().join("effective-developer-instructions");
        fs::write(&configured, "Preserve the project's delivery instructions.")?;
        let mut session = CodexAttempt::connect_native(&mut p.store, p.attempt.id, &p.discovery)?;
        // The thread's developer instructions keep the configured text in
        // front of the app's task rules.
        let rules = format!(
            "{}\n\n{}",
            crate::orchestration::session_instructions(
                &p.store,
                &p.store.attempt(p.attempt.id)?,
                &Default::default()
            )?,
            isolation::PERMISSION_INSTRUCTIONS
        );
        assert!(rules.contains(
            &p.store
                .task_crew_revision(p.attempt.task_id)?
                .config
                .role(&p.attempt.assignment.role)?
                .instructions
        ));
        assert_eq!(session.session_instruction_bytes(), rules.len() as u64);
        assert_eq!(
            serde_json::from_slice::<Value>(&fs::read(&effective)?)?,
            json!(format!("{}\n\n{rules}", fs::read_to_string(&configured)?))
        );
        session.start_turn(&mut p.store, "No tools are needed.")?;
        completed(&mut session, &mut p.store);
        assert!(session.settle_native(&mut p.store)?.is_empty());
        session.confirm_native_stop(
            &mut p.store,
            &AgentStop {
                scope: crate::StopScope::AllWriters,
                attempt_id: p.attempt.id,
                turn_id: session.state.turn_id.clone().unwrap(),
                external_writers_stopped: true,
                detail: "The fixture returned text without starting tools.".into(),
            },
        )?;
        assert!(session.close(&mut p.store)?.confirmed());
        let thread = session.state.thread_id.clone();
        if mode == "legacy" {
            let mut saved = serde_json::to_value(&session.state)?;
            saved.as_object_mut().unwrap().remove("hidden_thread");
            p.store.db.execute(
                "UPDATE provider_states SET data=?1 WHERE attempt_id=?2",
                rusqlite::params![serde_json::to_string(&saved)?, p.attempt.id],
            )?;
            fs::write(p.root.path().join("native-thread-sources.json"), "{}")?;
        }
        if mode == "deleted" {
            p.store.db.execute("UPDATE provider_states SET data=json_set(data,'$.conversation_deleted',json('true')) WHERE attempt_id=?1", [p.attempt.id])?;
        }
        p.store = Store::open(&p.root.path().join("tasks.sqlite"))?;
        p.mode(mode);
        fs::write(
            &configured,
            "Use the updated project instructions on resume.",
        )?;
        let attempt = p.store.start_attempt(
            p.task.id,
            p.attempt.assignment.clone(),
            &p.policy,
            &p.discovery.quota.observations,
            "resume the saved conversation",
        )?;
        let connected = CodexAttempt::connect_native(&mut p.store, attempt.id, &p.discovery);
        assert_eq!(
            serde_json::from_slice::<Value>(&fs::read(&effective)?)?,
            json!(format!("{}\n\n{rules}", fs::read_to_string(&configured)?))
        );
        let requests = fs::read_to_string(p.root.path().join("thread-requests"))?;
        let last: Value = serde_json::from_str(requests.lines().last().unwrap())?;
        if matches!(mode, "archived" | "deleted") {
            // An archived or retired conversation starts fresh.
            assert_eq!(last["method"], "thread/start");
            let params: Value =
                serde_json::from_slice(&fs::read(p.root.path().join("thread-params"))?)?;
            assert_eq!(params["allowProviderModelFallback"], false);
            assert!(params.get("threadId").is_none());
            let mut session = connected?;
            assert_ne!(session.state.thread_id, thread);
            assert!(!session.state.resumed && session.state.usage_baseline.is_none());
            assert!(session.state.hidden_thread);
            session.abort(&mut p.store, Outcome::Cancelled)?;
            continue;
        }
        assert_eq!(last["method"], "thread/resume");
        assert_eq!(last["thread"], serde_json::to_value(&thread)?);
        let params: Value =
            serde_json::from_slice(&fs::read(p.root.path().join("thread-params"))?)?;
        assert!(params.get("allowProviderModelFallback").is_none());
        assert!(params.get("environments").is_none());
        assert_eq!(params["model"], p.attempt.assignment.model.model);
        assert_eq!(params["modelProvider"], "openai");
        assert_eq!(
            fs::read_to_string(p.root.path().join("native-turns"))?
                .lines()
                .count(),
            1
        );
        if matches!(mode, "normal" | "legacy" | "missing-thread-source") {
            let mut session = connected?;
            assert_eq!(session.state.thread_id, thread);
            assert!(session.state.resumed);
            assert_eq!(session.state.hidden_thread, mode == "normal");
            session.abort(&mut p.store, Outcome::Cancelled)?;
        } else {
            assert!(connected.err().unwrap().to_string().contains(
                if mode.starts_with("changed-thread-") {
                    "different model or provider"
                } else {
                    "durable execution thread"
                }
            ));
            assert!(
                !CodexAttempt::saved(&p.store, attempt.id)?
                    .unwrap()
                    .isolation_verified
            );
        }
    }
    Ok(())
}

#[test]
fn verified_capabilities_accept_tested_and_untested_versions() {
    for version in ["0.159.0", "0.159.2", "0.159.1", "0.159.3", "0.153.4"] {
        let mut p = Project::new("normal");
        p.mode(&format!("version-{version}"));
        let discovery =
            CodexDiscovery::read(&mut p.store, &p.discovery.executable, &p.task.workspace).unwrap();
        assert_eq!(discovery.cli_version, version);
        let mut session =
            CodexAttempt::connect_native(&mut p.store, p.attempt.id, &discovery).unwrap();
        assert_eq!(session.state().cli_version, version);
        session
            .start_turn(&mut p.store, "exercise the verified protocol")
            .unwrap();
        finished(&mut session, &mut p.store);
        assert!(session.close(&mut p.store).unwrap().confirmed());
    }
}

#[test]
fn execution_requires_the_trusted_tool_hooks_before_any_thread() {
    let mut p = Project::new("normal");
    let session = p.connect();
    drop(session);
    for (mode, message) in [
        ("hooks-off", "Codex hooks are off"),
        ("external-mcp", "could not isolate external tools"),
        (
            "hook-missing",
            "did not load the hook that blocks resume_agent",
        ),
        (
            "hook-untrusted",
            "does not trust the hook that blocks resume_agent",
        ),
        (
            "question-hook-missing",
            "did not load the hook that blocks request_user_input_async",
        ),
        (
            "question-hook-untrusted",
            "does not trust the hook that blocks request_user_input_async",
        ),
        (
            "question-feature-off",
            "did not turn on default_mode_request_user_input",
        ),
    ] {
        let mut p = Project::new(mode);
        fs::write(p.root.path().join("trace-metadata"), "").unwrap();
        let error = CodexAttempt::connect_native(&mut p.store, p.attempt.id, &p.discovery)
            .err()
            .unwrap();
        assert!(format!("{error:#}").contains(message), "{mode}: {error:#}");
        let requests = fs::read_to_string(p.root.path().join("requests")).unwrap();
        assert!(!requests.contains("thread/"), "{mode}: {requests}");
    }
}

struct Project {
    root: TempDir,
    store: Store,
    task: Task,
    discovery: CodexDiscovery,
    policy: Policy,
    attempt: Attempt,
}
impl Project {
    fn new(mode: &str) -> Self {
        Self::with_effort(mode, "low")
    }
    fn with_effort(mode: &str, effort: &str) -> Self {
        Self::with_speed(mode, effort, Speed::Standard)
    }
    fn with_speed(mode: &str, effort: &str, speed: Speed) -> Self {
        let root = tempfile::tempdir().unwrap();
        let executable = root.path().join("codex-fixture");
        fixture_cache::script(&executable, &SERVER).unwrap();
        runtime_fixture::install(root.path()).unwrap();
        fs::write(root.path().join("mode"), mode).unwrap();
        let workspace = root.path().join("workspace");
        fs::create_dir(&workspace).unwrap();
        let mut store = Store::open(&root.path().join("tasks.sqlite")).unwrap();
        let discovery = CodexDiscovery::read(&mut store, &executable, &workspace).unwrap();
        let crew = store.default_crew().unwrap();
        let mut config = crew.config;
        for role in &mut config.roles {
            role.execution.speed = Some(speed);
        }
        store
            .db
            .execute(
                "UPDATE team_revisions SET data=?3 WHERE team_id=?1 AND revision=?2",
                rusqlite::params![
                    crew.reference.id,
                    crew.reference.revision,
                    serde_json::to_string(&config).unwrap()
                ],
            )
            .unwrap();
        let task = store
            .create_task("test the product Codex adapter", &workspace)
            .unwrap();
        let model = ModelId {
            provider: "openai".into(),
            account: discovery.account.clone(),
            product: "codex".into(),
            model: "fixture-model".into(),
        };
        let policy = Policy {
            revision: "fixture".into(),
            models: vec![ModelPolicy {
                model: model.clone(),
                allow_workspace_write: true,
                limits: vec![
                    QuotaLimit {
                        continue_until_reset: None,
                        window: "300m".into(),
                        max_percent: 80.,
                        max_age_ms: 60_000,
                    },
                    QuotaLimit {
                        continue_until_reset: None,
                        window: "10080m".into(),
                        max_percent: 80.,
                        max_age_ms: 60_000,
                    },
                ],
            }],
        };
        let attempt = store
            .start_attempt(
                task.id,
                Assignment {
                    purpose: None,
                    model,
                    selection: Some(ExecutionSelection {
                        preferences: ExecutionPreferences {
                            speed,
                            ..ExecutionPreferences::default()
                        },
                        effort: Effort::Level(effort.into()),
                        reason: "fixture execution selection".into(),
                    }),
                    role: "implementation".into(),
                    crew: None,
                    billing: Billing::Subscription,
                    writes_workspace: true,
                },
                &policy,
                &discovery.quota.observations,
                "protocol fixture",
            )
            .unwrap();
        Self {
            root,
            store,
            task,
            discovery,
            policy,
            attempt,
        }
    }
    fn connect(&mut self) -> CodexAttempt {
        CodexAttempt::connect_native(&mut self.store, self.attempt.id, &self.discovery).unwrap()
    }
    fn mode(&self, mode: &str) {
        fs::write(self.root.path().join("mode"), mode).unwrap();
    }
}
fn completed(session: &mut CodexAttempt, store: &mut Store) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while session.state.turn_status == Some(TurnStatus::Running) {
        assert!(Instant::now() < deadline, "fixture turn did not complete");
        session
            .next_event(store, Duration::from_millis(100))
            .unwrap();
        if let Some(request) = session.pending_approval().cloned() {
            if let Err(error) = session.answer_approval(store, &request, ApprovalDecision::Approve)
            {
                assert!(
                    error.is::<crate::providers::ApprovalPendingInput>(),
                    "{error:#}"
                );
            }
        }
    }
}
/// A finished turn with the handoff receipt and checkpoint a host records
/// between native turns. The fixture runs nothing outside the supervised
/// process group; cases that leave background work or foreign activity behind
/// fail to settle and stay blocked.
fn finished(session: &mut CodexAttempt, store: &mut Store) {
    completed(session, store);
    if session.settle_native(store).is_err() {
        return;
    }
    let receipt = AgentStop {
        scope: crate::StopScope::AllWriters,
        attempt_id: session.state.attempt_id,
        turn_id: session.state.turn_id.clone().unwrap(),
        external_writers_stopped: true,
        detail: "the fixture peer starts no external writers".into(),
    };
    if session.confirm_native_stop(store, &receipt).is_ok() {
        let seq = store.attempt(session.state.attempt_id).unwrap().last_seq + 1;
        store
            .save_checkpoint(session.state.attempt_id, seq, Progress::default())
            .unwrap();
    }
}

#[test]
fn persisted_effort_drives_every_turn_and_unsupported_effort_never_launches() {
    let mut p = Project::with_effort("normal", "high");
    let catalog = p.discovery.capabilities();
    assert_eq!(
        catalog[0].effort,
        EffortSupport::Levels(vec!["low".into(), "high".into(), "ultra".into()])
    );
    assert!(catalog[0].unavailable_efforts.is_empty());
    assert!(ExecutionSelection::resolve(
        ExecutionPreferences::default(),
        &catalog[0].model,
        "ultra".into(),
        "platform-supported effort".into(),
        &catalog
    )
    .is_ok());
    let mut reopened = Store::open(&p.store.path).unwrap();
    let mut session =
        CodexAttempt::connect_native(&mut reopened, p.attempt.id, &p.discovery).unwrap();
    for _ in 0..2 {
        session
            .start_turn(&mut reopened, "use the saved execution selection")
            .unwrap();
        finished(&mut session, &mut reopened);
        let sent: Value =
            serde_json::from_slice(&fs::read(p.root.path().join("turn-params")).unwrap()).unwrap();
        assert_eq!(sent["effort"], "high");
        assert_eq!(sent["summary"], "auto");
        assert_eq!(sent["model"], p.attempt.assignment.model.model);
    }
    assert!(session.close(&mut reopened).unwrap().confirmed());
    assert_eq!(
        reopened.report(p.task.id).unwrap().attempts[0]
            .attempt
            .assignment
            .selection,
        p.attempt.assignment.selection
    );
    p = Project::with_effort("normal", "ultra");
    let mut native =
        CodexAttempt::connect_native(&mut p.store, p.attempt.id, &p.discovery).unwrap();
    native.abort(&mut p.store, Outcome::Cancelled).unwrap();
    p = Project::with_effort("normal", "high");
    p.discovery.models[0].efforts = vec!["low".into()];
    assert!(CodexAttempt::connect_native(&mut p.store, p.attempt.id, &p.discovery).is_err());
    assert!(p.store.process(p.attempt.id).unwrap().is_none());
}

#[test]
fn one_connection_handles_multiple_turns_without_double_counting() {
    let mut p = Project::new("early-events");
    let mut session = p.connect();
    let pid = session.running.as_ref().unwrap().record().leader.clone();
    for _ in 0..2 {
        session
            .start_turn(&mut p.store, "change the fixture")
            .unwrap();
        finished(&mut session, &mut p.store);
        while session.events.pop_front().is_some() {}
    }
    assert_eq!(session.running.as_ref().unwrap().record().leader, pid);
    assert!(session.close(&mut p.store).unwrap().confirmed());
    let report = p.store.report(p.task.id).unwrap();
    assert_eq!(report.tokens[0].tokens.input_tokens, Some(200));
    assert_eq!(report.tokens[0].tokens.output_tokens, Some(20));
    assert!(!report.tokens[0].tokens.incomplete);
    assert_eq!(report.task.state, TaskState::Waiting);
    assert_eq!(
        fs::read_to_string(p.task.workspace.join("result.txt")).unwrap(),
        "2"
    );
    let reopened = Store::open(&p.store.path).unwrap();
    let saved = CodexAttempt::saved(&reopened, p.attempt.id)
        .unwrap()
        .unwrap();
    assert_eq!(saved.turns_started, 2);
    assert_eq!(saved.plan[0].0, "Change fixture file");
    assert!(reopened
        .events(p.task.id)
        .unwrap()
        .iter()
        .any(|e| e.kind == "provider_transition"));
    let params: Value =
        serde_json::from_slice(&fs::read(p.root.path().join("thread-params")).unwrap()).unwrap();
    assert_eq!(params["allowProviderModelFallback"], false);
    assert_eq!(params["environments"][0]["environmentId"], "local");
    assert_eq!(params["environments"].as_array().unwrap().len(), 1);
}

#[test]
fn a_final_answer_past_the_display_bound_completes_the_turn_whole() {
    let mut p = Project::new("long-answer");
    let mut session = p.connect();
    session
        .start_turn(&mut p.store, "write a long report")
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut answer = None;
    // The turn's status changes before its queued events are read.
    while answer.is_none() {
        assert!(Instant::now() < deadline);
        if let Some(CodexEvent::Message {
            text,
            complete: true,
            final_answer: true,
            ..
        }) = session
            .next_event(&mut p.store, Duration::from_millis(20))
            .unwrap()
        {
            answer = Some(text);
        }
    }
    // The Lead pages through the whole report; only its display copy is cut.
    assert_eq!(answer.map(|text| text.len()), Some(100 * 1024));
    finished(&mut session, &mut p.store);
    assert_eq!(session.state.turn_status, Some(TurnStatus::Completed));
    assert!(session.close(&mut p.store).unwrap().confirmed());
}

#[test]
fn missing_last_turn_usage_is_not_promoted_to_a_complete_total() {
    let mut p = Project::new("");
    let mut session = p.connect();
    session.start_turn(&mut p.store, "first").unwrap();
    finished(&mut session, &mut p.store);
    session.events.clear();
    p.mode("no-usage");
    session.start_turn(&mut p.store, "second").unwrap();
    finished(&mut session, &mut p.store);
    assert!(session.close(&mut p.store).unwrap().confirmed());
    let report = p.store.report(p.task.id).unwrap();
    assert_eq!(report.tokens[0].tokens.input_tokens, Some(100));
    assert!(report.tokens[0].tokens.incomplete);
}

#[test]
fn cancellation_is_saved_before_rpc_and_partial_usage_survives() {
    let mut p = Project::new("hold");
    let mut session = p.connect();
    session
        .start_turn(&mut p.store, "wait for cancellation")
        .unwrap();
    session.interrupt(&mut p.store, Outcome::Cancelled).unwrap();
    finished(&mut session, &mut p.store);
    assert_eq!(
        fs::read_to_string(p.root.path().join("cancel-observed")).unwrap(),
        "Cancelled"
    );
    assert!(session.close(&mut p.store).unwrap().confirmed());
    let report = p.store.report(p.task.id).unwrap();
    assert_eq!(report.task.state, TaskState::Interrupted);
    assert_eq!(report.tokens[0].tokens.input_tokens, Some(100));
    assert!(report.tokens[0].tokens.incomplete);
}

#[test]
fn cancellation_handles_queued_starts_and_already_terminal_turns() {
    for mode in ["start-reply-first", "terminal-interrupt-race"] {
        let mut p = Project::new(mode);
        let mut session = p.connect();
        session
            .start_turn(&mut p.store, "cancel this turn")
            .unwrap();
        session.interrupt(&mut p.store, Outcome::Cancelled).unwrap();
        assert_eq!(
            p.store.attempt(p.attempt.id).unwrap().stop_requested,
            Some(Outcome::Cancelled)
        );
        finished(&mut session, &mut p.store);
        assert!(session.close(&mut p.store).unwrap().confirmed());
        assert!(!session.state.protocol_failed);
        assert_eq!(
            p.store.task(p.task.id).unwrap().state,
            TaskState::Interrupted
        );
        assert_eq!(
            fs::read_to_string(p.root.path().join("cancel-observed")).unwrap(),
            "Cancelled"
        );
    }
}

#[test]
fn quota_is_refreshed_before_each_turn_and_events_interrupt_active_work() {
    let mut p = Project::new("");
    let mut session = p.connect();
    p.mode("quota-high");
    assert!(session.start_turn(&mut p.store, "must not run").is_err());
    assert!(!p.root.path().join("turn-requests").exists());
    assert!(session.close(&mut p.store).unwrap().confirmed());
    let mut p = Project::new("quota-event");
    let mut session = p.connect();
    session
        .start_turn(&mut p.store, "run until quota update")
        .unwrap();
    finished(&mut session, &mut p.store);
    assert_eq!(
        p.store.attempt(p.attempt.id).unwrap().stop_requested,
        Some(Outcome::Fallback)
    );
    assert_eq!(
        fs::read_to_string(p.root.path().join("cancel-observed")).unwrap(),
        "Fallback"
    );
    assert!(session.close(&mut p.store).unwrap().confirmed());
}

#[test]
fn cancellation_during_quota_refresh_prevents_turn_submission() {
    let mut p = Project::new("");
    let mut session = p.connect();
    p.mode("cancel-before-submit");
    let root = p.root.path().to_owned();
    let id = p.attempt.id;
    let worker = thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !root.join("quota-ready").exists() {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(10));
        }
        Store::open(&root.join("tasks.sqlite"))
            .unwrap()
            .request_stop(id, Outcome::Cancelled)
            .unwrap();
        fs::write(root.join("quota-release"), "").unwrap();
    });
    assert!(session.start_turn(&mut p.store, "must not run").is_err());
    worker.join().unwrap();
    assert!(!p.root.path().join("turn-requests").exists());
    p.mode("");
    assert!(session.close(&mut p.store).unwrap().confirmed());
    assert_eq!(
        p.store.task(p.task.id).unwrap().state,
        TaskState::Interrupted
    );
}

#[test]
fn unexpected_execution_or_remaining_background_work_keeps_the_lease() {
    for mode in ["unclean", "late-command"] {
        let mut p = Project::new(mode);
        let mut session = p.connect();
        session
            .start_turn(&mut p.store, "test cleanup evidence")
            .unwrap();
        finished(&mut session, &mut p.store);
        match session.close(&mut p.store) {
            Ok(proof) => assert!(!proof.confirmed()),
            Err(_) => {
                assert!(!session
                    .abort(&mut p.store, Outcome::Failed)
                    .unwrap()
                    .confirmed());
            }
        }
        assert_eq!(p.store.task(p.task.id).unwrap().state, TaskState::Blocked);
        assert!(p
            .store
            .start_attempt(
                p.task.id,
                p.attempt.assignment.clone(),
                &p.policy,
                &p.discovery.quota.observations,
                "must remain blocked"
            )
            .is_err());
    }
}

#[test]
fn malformed_and_oversized_output_fail_closed_without_hanging() {
    for mode in ["malformed", "oversized"] {
        let mut p = Project::new(mode);
        let mut session = p.connect();
        let started = session.start_turn(&mut p.store, "invalid protocol output");
        let error = if started.is_err() {
            true
        } else {
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                assert!(Instant::now() < deadline);
                if session
                    .next_event(&mut p.store, Duration::from_millis(100))
                    .is_err()
                {
                    break true;
                }
            }
        };
        assert!(error && session.state.protocol_failed);
        assert!(!session
            .abort(&mut p.store, Outcome::Failed)
            .unwrap()
            .confirmed());
        assert_eq!(p.store.task(p.task.id).unwrap().state, TaskState::Blocked);
    }
}

#[test]
fn stderr_is_drained_and_usage_before_eof_is_included() {
    for mode in ["stderr", "late-usage"] {
        let mut p = Project::new(mode);
        let mut session = p.connect();
        session
            .start_turn(&mut p.store, "test pipe behavior")
            .unwrap();
        finished(&mut session, &mut p.store);
        assert!(session.close(&mut p.store).unwrap().confirmed());
        assert_eq!(
            p.store.report(p.task.id).unwrap().tokens[0]
                .tokens
                .input_tokens,
            Some(if mode == "late-usage" { 350 } else { 100 })
        );
    }
}

#[test]
fn quota_identity_and_missing_values_are_rejected_but_missing_caps_use_defaults() {
    let mut p = Project::new("");
    for mode in ["apikey", "wrong-account", "missing-reset"] {
        p.mode(mode);
        assert!(
            CodexDiscovery::read(&mut p.store, &p.discovery.executable, &p.task.workspace).is_err()
        );
    }
    let mut policy = p.policy.clone();
    policy.models[0].limits.pop();
    assert!(p
        .discovery
        .quota
        .authorize(&p.attempt.assignment, &policy, super::now().unwrap())
        .is_ok());
    let raw = json!({"accountId":"account-fixture", "ordinaryUsageAllowed":true,
        "rateLimitsByLimitId":{"codex":{"limitId":"codex", "primary":{"usedPercent":0,
            "windowDurationMins":10080, "resetsAt":now().unwrap()/1000+1000}, "secondary":null}}});
    let quota = protocol::quota("account-fixture", &raw, super::now().unwrap()).unwrap();
    assert_eq!(quota.observations.len(), 1);
    assert_eq!(quota.observations[0].bucket.window, "10080m");
    assert!(quota
        .authorize(&p.attempt.assignment, &p.policy, super::now().unwrap())
        .is_ok());
    let mut quota = p.discovery.quota.clone();
    let mut additional = quota.observations[0].clone();
    additional.bucket.product = "unmapped-product".into();
    quota.observations.push(additional);
    assert!(quota
        .authorize(&p.attempt.assignment, &p.policy, super::now().unwrap())
        .is_err());
}

#[test]
#[ignore = "requires APP_CODEX_BIN and APP_CODEX_MODEL; uses a real ChatGPT subscription"]
fn live_native_subscription_edit_tools_resume_and_cancel() {
    live_edit_reuse_and_cancel();
}

fn live_edit_reuse_and_cancel() {
    let executable =
        PathBuf::from(std::env::var_os("APP_CODEX_BIN").expect("set APP_CODEX_BIN explicitly"));
    let model_name = std::env::var("APP_CODEX_MODEL").expect("set APP_CODEX_MODEL explicitly");
    let root = crate::TestDirectory::live().unwrap();
    let source = root.path().join("workspace");
    fs::create_dir(&source).unwrap();
    let remote = root.path().join("remote.git");
    let git = |args: &[&str]| {
        let out = Command::new("/usr/bin/git")
            .current_dir(&source)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    git(&["init", "-q", "-b", "main", "--template="]);
    git(&["config", "user.name", "Bremen fixture"]);
    git(&["config", "user.email", "fixture@example.test"]);
    git(&["commit", "-qm", "initial", "--allow-empty"]);
    git(&["init", "--bare", "--quiet", remote.to_str().unwrap()]);
    git(&["remote", "add", "origin", remote.to_str().unwrap()]);
    git(&["push", "--quiet", "origin", "main"]);
    let mut store = Store::open(&root.path().join("tasks.sqlite")).unwrap();
    let admit = |store: &mut Store, discovery: &CodexDiscovery, request: &str| {
        let task = store
            .create_git_task_from(request, &source, "main")
            .unwrap();
        let model = ModelId {
            provider: "openai".into(),
            account: discovery.account.clone(),
            product: "codex".into(),
            model: model_name.clone(),
        };
        let limits = discovery
            .quota
            .observations
            .iter()
            .filter(|o| o.bucket.product == "codex")
            .map(|o| QuotaLimit {
                continue_until_reset: None,
                window: o.bucket.window.clone(),
                max_percent: 80.,
                max_age_ms: 60_000,
            })
            .collect();
        let policy = Policy {
            revision: "explicit-live-test".into(),
            models: vec![ModelPolicy {
                model: model.clone(),
                allow_workspace_write: true,
                limits,
            }],
        };
        let assignment = Assignment {
            purpose: None,
            model,
            selection: Some(ExecutionSelection {
                preferences: ExecutionPreferences::default(),
                effort: Effort::Level("low".into()),
                reason: "fixture execution selection".into(),
            }),
            role: "implementation".into(),
            crew: None,
            billing: Billing::Subscription,
            writes_workspace: true,
        };
        let attempt = store
            .start_attempt(
                task.id,
                assignment,
                &policy,
                &discovery.quota.observations,
                "explicit live integration test",
            )
            .unwrap();
        (task, attempt)
    };
    let wait_turn = |session: &mut CodexAttempt, store: &mut Store| {
        let deadline = Instant::now() + Duration::from_secs(120);
        while session.state.turn_status == Some(TurnStatus::Running) {
            assert!(Instant::now() < deadline, "live test deadline reached");
            if let Some(CodexEvent::Message {
                text,
                complete: true,
                ..
            }) = session.next_event(store, Duration::from_secs(1)).unwrap()
            {
                eprintln!("live model response: {text}");
            }
        }
        session.events.clear();
    };
    eprintln!("live: discover subscription and connect");
    let discovery = CodexDiscovery::read(&mut store, &executable, &source).unwrap();
    let (task, attempt) = admit(
        &mut store,
        &discovery,
        "Create and extend two pure arithmetic functions",
    );
    let workspace = task.workspace.clone();
    let mut session = CodexAttempt::connect_native(&mut store, attempt.id, &discovery).unwrap();
    let pid = session.running.as_ref().unwrap().record().leader.clone();
    let prompts = [
        "Use native apply_patch to create arithmetic.py containing exactly a Python function add(a, b) that returns a + b. Do not run commands, delegate, add tests or create other files. Finish briefly.",
        "Use native apply_patch to add subtract(a, b), returning a - b, to arithmetic.py, keeping add(a, b) unchanged. Then run exactly /usr/bin/true with the native command tool. No other commands, delegation or files. Finish briefly.",
    ];
    let settle = |session: &mut CodexAttempt, store: &mut Store| {
        let tools = session.settle_native(store).unwrap();
        for run in &tools {
            if let AgentTool::Command {
                command, exit_code, ..
            } = &run.tool
            {
                // A literal true invocation cannot leave a detached writer.
                // Reject any extra shell syntax or different command.
                let parsed = Command::new("/usr/bin/python3").args(["-I", "-c",
                    "import shlex,sys; a=shlex.split(sys.argv[1]); a=shlex.split(a[2]) if len(a)==3 and a[0] in ['/bin/zsh','/bin/bash','/bin/sh'] and a[1] in ['-lc','-c'] else a; assert a==['/usr/bin/true']"])
                    .arg(command).status().unwrap();
                assert!(
                    parsed.success(),
                    "unexpected native fixture command: {command}"
                );
                assert_eq!(*exit_code, Some(0));
            }
        }
        session.confirm_native_stop(store, &AgentStop { scope: crate::StopScope::AllWriters, attempt_id:session.state.attempt_id,
            turn_id:session.state.turn_id.clone().unwrap(), external_writers_stopped:true,
            detail:"only synchronous native patches and a checked literal /usr/bin/true invocation ran".into() }).unwrap();
        let seq = store.attempt(session.state.attempt_id).unwrap().last_seq + 1;
        store
            .save_checkpoint(session.state.attempt_id, seq, Progress::default())
            .unwrap();
    };
    for prompt in prompts {
        eprintln!("live: start file-edit turn");
        session.start_turn(&mut store, prompt).unwrap();
        wait_turn(&mut session, &mut store);
        assert_eq!(session.state.turn_status, Some(TurnStatus::Completed));
        settle(&mut session, &mut store);
    }
    assert_eq!(session.running.as_ref().unwrap().record().leader, pid);
    eprintln!("live: verify provider and process cleanup");
    assert!(session.close(&mut store).unwrap().confirmed());
    let thread = session.state.thread_id.clone();
    let baseline = session.state.conversation_usage.clone().unwrap();
    let policy = store.admission_policy(attempt.id).unwrap();
    store = Store::open(&root.path().join("tasks.sqlite")).unwrap();
    let discovery = CodexDiscovery::read(&mut store, &executable, &workspace).unwrap();
    let resumed = store
        .start_attempt(
            task.id,
            attempt.assignment,
            &policy,
            &discovery.quota.observations,
            "resume the native role after database reopen",
        )
        .unwrap();
    let mut session = CodexAttempt::connect_native(&mut store, resumed.id, &discovery).unwrap();
    assert_eq!(session.state.thread_id, thread);
    assert!(session.state.resumed);
    session
        .start_turn(
            &mut store,
            "Name the two functions you just created. Do not invoke tools or edit anything.",
        )
        .unwrap();
    wait_turn(&mut session, &mut store);
    settle(&mut session, &mut store);
    assert!(session.close(&mut store).unwrap().confirmed());
    let total = session.state.conversation_usage.as_ref().unwrap();
    let report = store.report(task.id).unwrap();
    assert_eq!(report.attempts.len(), 2);
    assert_eq!(report.tokens[0].tokens.input_tokens, total.input_tokens);
    assert!(total.input_tokens.unwrap() > baseline.input_tokens.unwrap());
    assert!(store
        .agent_tools(task.id, 0, 100)
        .unwrap()
        .iter()
        .any(|r| matches!(r.tool, AgentTool::Command { .. })));
    eprintln!("live native: same process for two turns, resumed thread after reopen, no cumulative usage double count");
    let check = r#"import ast; from pathlib import Path; expected = 'def add(a, b):\n    return a + b\n\ndef subtract(a, b):\n    return a - b\n'; assert ast.dump(ast.parse(Path('arithmetic.py').read_text())) == ast.dump(ast.parse(expected))"#;
    // Parse, never execute, the generated file. The checker is independent of
    // the implementing model and rejects additional functions or side effects.
    let checked = Command::new("/usr/bin/python3")
        .args(["-I", "-c", check])
        .current_dir(&workspace)
        .status()
        .unwrap();
    assert!(checked.success());
    let checkpoint = store.handoff(task.id).unwrap().checkpoint.unwrap();
    let verification = store
        .record_verification(
            task.id,
            Verification {
                assessment: None,
                checkpoint_id: checkpoint.id,
                workspace_revision: checkpoint.workspace_revision,
                verifier: "independent AST comparison".into(),
                checks: vec![CheckResult {
                    command: vec![
                        "/usr/bin/python3".into(),
                        "-I".into(),
                        "-c".into(),
                        check.into(),
                    ],
                    exit_code: checked.code().unwrap(),
                }],
            },
        )
        .unwrap();
    store.complete_task(task.id, verification).unwrap();
    let report = store.report(task.id).unwrap();
    eprintln!(
        "live completed: {}",
        serde_json::to_string(&json!({"model":model_name,
        "turns":3,"same_process_first_two_turns":true,"state":report.task.state,"tokens":report.tokens,
        "meters":report.attempts[0].usage}))
        .unwrap()
    );

    // The real subscription edits a managed Git task. Use a disposable bare
    // remote and a PATH without gh so no GitHub PR can be created here.
    let tools = crate::PullRequestTools {
        git: "/usr/bin/git".into(),
        path: "/usr/bin:/bin".into(),
        env: vec![
            ("GIT_CONFIG_GLOBAL".into(), "/dev/null".into()),
            ("GIT_CONFIG_NOSYSTEM".into(), "1".into()),
        ],
    };
    let dirty = store.pull_request_plan(task.id, &tools).unwrap();
    assert_eq!(dirty.uncommitted, ["arithmetic.py"]);
    let title = "Add arithmetic functions";
    let review = store
        .commit_for_pull_request(task.id, &dirty, title, &tools)
        .unwrap();
    let branch = format!("refs/heads/{}", review.branch);
    assert!(git(&["ls-remote", "origin", &branch]).is_empty());
    let approved = store
        .commit_for_pull_request(task.id, &review, title, &tools)
        .unwrap();
    let result = crate::PullRequestOpening::run(&workspace, &approved, title, &tools);
    assert_eq!(
        result.stop,
        Some(crate::PullRequestStop::GhMissing),
        "{result:?}"
    );
    assert_eq!(
        git(&["ls-remote", "origin", &branch]),
        format!("{}\t{branch}", review.head)
    );
    eprintln!("live: only the reviewed commit reached the bare remote");

    eprintln!("live: new attempt and explicit cancellation");
    let discovery = CodexDiscovery::read(&mut store, &executable, &workspace).unwrap();
    let (task, attempt) = admit(
        &mut store,
        &discovery,
        "Verify cancellation of a provider turn",
    );
    let mut session = CodexAttempt::connect_native(&mut store, attempt.id, &discovery).unwrap();
    session
        .start_turn(
            &mut store,
            "Explain the two arithmetic functions briefly. Do not modify files or use tools.",
        )
        .unwrap();
    session.interrupt(&mut store, Outcome::Cancelled).unwrap();
    wait_turn(&mut session, &mut store);
    settle(&mut session, &mut store);
    assert!(session.close(&mut store).unwrap().confirmed());
    let report = store.report(task.id).unwrap();
    assert_eq!(report.task.state, TaskState::Interrupted);
    eprintln!(
        "live cancelled: {}",
        serde_json::to_string(&json!({"model":model_name,
        "state":report.task.state,"tokens":report.tokens,"meters":report.attempts[0].usage}))
        .unwrap()
    );
}

#[test]
fn unsafe_events_from_other_turns_keep_the_lease() {
    let mut p = Project::new("stale-start");
    let mut session = p.connect();
    for _ in 0..2 {
        session.start_turn(&mut p.store, "fixture").unwrap();
        finished(&mut session, &mut p.store);
        session.events.clear();
    }
    assert!(!session.close(&mut p.store).unwrap().confirmed());
    assert!(session.state.external_writers_possible);
    assert_eq!(p.store.task(p.task.id).unwrap().state, TaskState::Blocked);
    assert!(
        CodexAttempt::saved(&p.store, p.attempt.id)
            .unwrap()
            .unwrap()
            .external_writers_possible
    );
}

#[test]
fn empty_unmapped_quota_buckets_block_snapshots_and_events() {
    let mut p = Project::new("");
    let unknown = json!({"limitId":"unmapped-product","primary":null,"secondary":null,
        "rateLimitReachedType":null,"spendControlReached":null});
    let mut updated = p.discovery.quota.clone();
    updated
        .update_bucket(&p.discovery.account, &unknown, super::now().unwrap())
        .unwrap();
    assert!(updated
        .authorize(&p.attempt.assignment, &p.policy, super::now().unwrap())
        .is_err());
    let raw = json!({"accountId":p.discovery.account,"ordinaryUsageAllowed":true,
        "rateLimitsByLimitId":{"codex":{"limitId":"codex",
        "primary":{"usedPercent":10,"windowDurationMins":300,"resetsAt":now().unwrap()/1000+3600},
        "secondary":{"usedPercent":20,"windowDurationMins":10080,"resetsAt":now().unwrap()/1000+604800}},
        "unmapped-product":unknown}});
    let snapshot = protocol::quota(&p.discovery.account, &raw, super::now().unwrap()).unwrap();
    assert!(snapshot
        .authorize(&p.attempt.assignment, &p.policy, super::now().unwrap())
        .is_err());
    let mut session = p.connect();
    p.mode("empty-quota-event");
    session.start_turn(&mut p.store, "wait for quota").unwrap();
    finished(&mut session, &mut p.store);
    assert_eq!(
        p.store.attempt(p.attempt.id).unwrap().stop_requested,
        Some(Outcome::Fallback)
    );
    assert!(session
        .state
        .quota
        .blocked_products
        .contains(&"unmapped-product".into()));
    assert!(session.close(&mut p.store).unwrap().confirmed());
}

#[test]
fn rejected_quota_refresh_is_saved_before_returning() {
    let mut p = Project::new("");
    let mut session = p.connect();
    p.mode("quota-high");
    assert!(session.start_turn(&mut p.store, "must not run").is_err());
    assert!(!p.root.path().join("turn-requests").exists());
    let reopened = Store::open(&p.store.path).unwrap();
    let saved = CodexAttempt::saved(&reopened, p.attempt.id)
        .unwrap()
        .unwrap();
    assert_eq!(saved.quota.observations[0].used_percent, 90.);
    assert!(session.close(&mut p.store).unwrap().confirmed());
}

#[test]
fn provider_exhaustion_is_a_limit_question_only_with_complete_safe_evidence() {
    let p = Project::new("");
    let at = super::now().unwrap();
    let raw = json!({"accountId":p.discovery.account,"ordinaryUsageAllowed":true,
        "rateLimits":{"limitId":"codex","rateLimitReachedType":"rate_limit_reached",
        "spendControlReached":false,
        "primary":{"usedPercent":100,"windowDurationMins":300,"resetsAt":at/1000+3600},
        "secondary":{"usedPercent":20,"windowDurationMins":10080,"resetsAt":at/1000+604800}}});
    let quota = protocol::quota(&p.discovery.account, &raw, at).unwrap();
    let check = |quota: &CodexQuota| {
        quota
            .authorize(&p.attempt.assignment, &p.policy, at)
            .unwrap_err()
    };
    let error = check(&quota);
    let limit = error.downcast_ref::<QuotaLimitReached>().unwrap();
    assert_eq!(limit.window, "300m");
    assert!(!limit.can_continue);
    let restored: CodexQuota =
        serde_json::from_value(serde_json::to_value(&quota).unwrap()).unwrap();
    assert!(check(&restored).is::<QuotaLimitReached>());

    for (path, value) in [
        ("/ordinaryUsageAllowed", json!(false)),
        ("/ordinaryUsageAllowed", Value::Null),
        (
            "/rateLimits/rateLimitReachedType",
            json!("workspace_owner_credits_depleted"),
        ),
        ("/rateLimits/rateLimitReachedType", json!("unknown")),
        ("/rateLimits/spendControlReached", json!(true)),
        ("/rateLimits/primary/usedPercent", json!(95)),
        ("/rateLimits/primary/resetsAt", json!(at / 1000 - 1)),
        ("/rateLimits/secondary/resetsAt", json!(at / 1000 - 1)),
    ] {
        let mut rejected = raw.clone();
        *rejected.pointer_mut(path).unwrap() = value;
        let rejected = protocol::quota(&p.discovery.account, &rejected, at).unwrap();
        assert!(!check(&rejected).is::<QuotaLimitReached>(), "{path}");
    }
    let mut unknown_reset = raw.clone();
    unknown_reset["rateLimits"]["primary"]["resetsAt"] = Value::Null;
    assert!(protocol::quota(&p.discovery.account, &unknown_reset, at).is_err());
    let mut historical = serde_json::to_value(&quota).unwrap();
    historical
        .as_object_mut()
        .unwrap()
        .remove("exhausted_products");
    let historical: CodexQuota = serde_json::from_value(historical).unwrap();
    assert!(!check(&historical).is::<QuotaLimitReached>());
    // A later exhaustion with a moved reset is that window's limit, not an anomaly.
    let mut shifted = raw;
    shifted["rateLimits"]["primary"]["resetsAt"] = json!(at / 1000 + 3602);
    let shifted = protocol::quota(&p.discovery.account, &shifted, at)
        .unwrap()
        .merge(Some(quota), at);
    assert_eq!(
        check(&shifted)
            .downcast_ref::<QuotaLimitReached>()
            .unwrap()
            .resets_ms,
        (at / 1000 + 3602) * 1000
    );
}

#[test]
fn exhausted_window_reset_recovers_without_waiting_for_other_windows() {
    let mut p = Project::new("");
    let at = super::now().unwrap();
    let short_reset = (at / 1000 + 3600) * 1000;
    let weekly_reset = (at / 1000 + 604800) * 1000;
    let raw = json!({"accountId":p.discovery.account,"ordinaryUsageAllowed":true,
        "rateLimits":{"limitId":"codex","rateLimitReachedType":"rate_limit_reached",
        "spendControlReached":false,
        "primary":{"usedPercent":100,"windowDurationMins":300,"resetsAt":short_reset/1000},
        "secondary":{"usedPercent":20,"windowDurationMins":10080,"resetsAt":weekly_reset/1000}}});
    let blocked = protocol::quota(&p.discovery.account, &raw, at).unwrap();
    assert_eq!(blocked.rejection_expires_ms, Some(short_reset));
    for (path, value) in [
        ("/rateLimits/primary/usedPercent", json!(95)),
        ("/rateLimits/rateLimitReachedType", json!("unknown")),
        ("/rateLimits/spendControlReached", json!(true)),
    ] {
        let mut conservative = raw.clone();
        *conservative.pointer_mut(path).unwrap() = value;
        let conservative = protocol::quota(&p.discovery.account, &conservative, at).unwrap();
        assert_eq!(
            conservative.rejection_expires_ms,
            Some(weekly_reset),
            "{path}"
        );
        // The newer read decides; an older read's longer anchor is not kept.
        let merged = blocked.clone().merge(Some(conservative), at);
        assert_eq!(merged.rejection_expires_ms, Some(short_reset), "{path}");
    }
    let mut both = raw.clone();
    both["rateLimits"]["secondary"]["usedPercent"] = json!(100);
    let both = protocol::quota(&p.discovery.account, &both, at).unwrap();
    assert_eq!(both.rejection_expires_ms, Some(weekly_reset));
    p.store
        .merge_provider_snapshot("openai", &p.discovery.account, |_: Option<CodexQuota>| {
            Ok(blocked)
        })
        .unwrap();
    p.store = Store::open(&p.store.path).unwrap();
    let after = short_reset + 1;
    let mut refreshed = raw;
    refreshed["rateLimits"]["rateLimitReachedType"] = Value::Null;
    refreshed["rateLimits"]["primary"]["usedPercent"] = json!(0);
    refreshed["rateLimits"]["primary"]["resetsAt"] = json!(short_reset / 1000 + 3600);
    let remaining = protocol::quota(&p.discovery.account, &refreshed, after)
        .unwrap()
        .merge(Some(both), after);
    let error = remaining
        .authorize(&p.attempt.assignment, &p.policy, after)
        .unwrap_err();
    assert_eq!(
        error.downcast_ref::<QuotaLimitReached>().unwrap().window,
        "10080m"
    );
    for refresh_at in [after, after + 1] {
        let fresh = protocol::quota(&p.discovery.account, &refreshed, refresh_at).unwrap();
        let merged = p
            .store
            .merge_provider_snapshot("openai", &p.discovery.account, |old| {
                Ok(fresh.merge(old, refresh_at))
            })
            .unwrap();
        merged
            .authorize(&p.attempt.assignment, &p.policy, refresh_at)
            .unwrap();
        assert!(merged.blocked_products.is_empty());
        assert_eq!(merged.rejection_expires_ms, None);
        p.store = Store::open(&p.store.path).unwrap();
    }
}

#[test]
// A stop at the app's cap ends with it: the next connection's read is the usage.
fn a_lower_read_after_a_cap_stop_is_the_usage() {
    let mut p = Project::new("");
    let mut session = p.connect();
    p.mode("quota-high");
    assert!(session.start_turn(&mut p.store, "blocked").is_err());
    assert!(!p.root.path().join("turn-requests").exists());
    assert!(session.close(&mut p.store).unwrap().confirmed());
    p.mode("");
    let mut reopened = Store::open(&p.store.path).unwrap();
    let d =
        CodexDiscovery::read(&mut reopened, &p.discovery.executable, &p.task.workspace).unwrap();
    assert_eq!(d.quota.observations[0].used_percent, 10.);
    d.quota
        .authorize(&p.attempt.assignment, &p.policy, super::now().unwrap())
        .unwrap();
}

#[test]
// Denied included usage stops the turn; a later read that allows it is the usage.
fn denied_included_usage_ends_with_the_read_that_reported_it() {
    for mode in ["ordinary-block-high", "ordinary-unknown-high"] {
        let mut p = Project::new("");
        let mut s = p.connect();
        p.mode(mode);
        assert!(s.start_turn(&mut p.store, "denied included usage").is_err());
        assert_eq!(s.state.quota.observations[0].used_percent, 90.);
        assert_ne!(s.state.quota.ordinary_usage_allowed, Some(true));
        assert!(!p.root.path().join("turn-requests").exists());
        assert!(s.close(&mut p.store).unwrap().confirmed());
        p.mode("");
        let mut reopened = Store::open(&p.store.path).unwrap();
        let d = CodexDiscovery::read(&mut reopened, &p.discovery.executable, &p.task.workspace)
            .unwrap();
        assert_eq!(d.quota.observations[0].used_percent, 10.);
        d.quota
            .authorize(&p.attempt.assignment, &p.policy, super::now().unwrap())
            .unwrap();
    }
}

#[test]
// A failed discovery saves what it saw; the next read replaces it.
fn discovery_reads_replace_denied_included_usage() {
    let tested = crate::test_support::Provider::Codex.fixture_version();
    for (mode, message) in [
        (
            "ordinary-block-high",
            "Codex has no included usage left."
                .to_owned(),
        ),
        (
            "ordinary-unknown-high",
            format!("Codex {tested} failed a required check. Failed check: allowed subscription billing."),
        ),
    ] {
        let mut p = Project::new("");
        p.mode(mode);
        let error = CodexDiscovery::read(&mut p.store, &p.discovery.executable, &p.task.workspace)
            .unwrap_err();
        assert_eq!(error.to_string(), message);
        p.mode("");
        let mut reopened = Store::open(&p.store.path).unwrap();
        let d = CodexDiscovery::read(&mut reopened, &p.discovery.executable, &p.task.workspace)
            .unwrap();
        assert_eq!(d.quota.observations[0].used_percent, 10.);
        d.quota
            .authorize(&p.attempt.assignment, &p.policy, super::now().unwrap())
            .unwrap();
        assert!(!p.root.path().join("turn-requests").exists());
    }
}

#[test]
fn bucket_events_cannot_restore_included_usage_permission() {
    let p = Project::new("");
    let at = super::now().unwrap();
    let q = &p.discovery.quota;
    let event = json!({"limitId":"codex","primary":{
        "usedPercent":10,"windowDurationMins":300,"resetsAt":q.observations[0].resets_ms/1000},
        "secondary":{"usedPercent":20,"windowDurationMins":10080,
            "resetsAt":q.observations[1].resets_ms/1000}});
    for allowed in [None, Some(false)] {
        let mut denied = q.clone();
        denied.ordinary_usage_allowed = allowed;
        denied
            .update_bucket(&p.discovery.account, &event, at)
            .unwrap();
        assert_eq!(denied.ordinary_usage_allowed, allowed);
        assert!(denied
            .authorize(&p.attempt.assignment, &p.policy, at)
            .is_err());
        // A new account response may explicitly restore permission, but the
        // independent same-window usage caps still apply.
        q.clone()
            .merge(Some(denied), at)
            .authorize(&p.attempt.assignment, &p.policy, at)
            .unwrap();
    }
    let mut old_saved = serde_json::to_value(q).unwrap();
    old_saved
        .as_object_mut()
        .unwrap()
        .remove("ordinary_usage_allowed");
    let restored: CodexQuota = serde_json::from_value(old_saved).unwrap();
    assert!(restored
        .authorize(&p.attempt.assignment, &p.policy, at)
        .is_err());
}

#[test]
fn account_denial_survives_another_connections_bucket_event() {
    let mut p = Project::new("hold");
    let mut s = p.connect();
    s.start_turn(&mut p.store, "wait for account evidence")
        .unwrap();
    let event = json!({"limitId":"codex","primary":{
        "usedPercent":10,"windowDurationMins":300,"resetsAt":s.state.quota.observations[0].resets_ms/1000},
        "secondary":{"usedPercent":20,"windowDurationMins":10080,
            "resetsAt":s.state.quota.observations[1].resets_ms/1000}});
    p.mode("ordinary-block-high");
    let mut other = Store::open(&p.store.path).unwrap();
    assert!(CodexDiscovery::read(&mut other, &p.discovery.executable, &p.task.workspace).is_err());
    p.mode("hold");
    s.handle(
        &mut p.store,
        json!({"method":"account/rateLimits/updated","params":{"rateLimits":event}}),
    )
    .unwrap();
    // The account denial holds; the bucket event is the latest usage.
    assert_eq!(s.state.quota.ordinary_usage_allowed, Some(false));
    assert_eq!(s.state.quota.observations[0].used_percent, 10.);
    assert_eq!(
        p.store.attempt(p.attempt.id).unwrap().stop_requested,
        Some(Outcome::Fallback)
    );
    finished(&mut s, &mut p.store);
    assert!(s.close(&mut p.store).unwrap().confirmed());
}

#[test]
// A bucket event is the latest read of the windows it carries; windows it
// leaves out keep their last value. A moved reset is a new window, and an
// unreadable bucket blocks only while it is reported.
fn quota_events_replace_their_windows_and_keep_missing_ones() {
    let p = Project::new("");
    let at = super::now().unwrap();
    let mut initial = p.discovery.quota.clone();
    initial.observations[0].used_percent = 90.;
    initial.observations[0].resets_ms = at + 10_000;
    initial.observations[1].resets_ms = at + 20_000;
    let update = |used, reset| {
        json!({"limitId":"codex","primary":{
        "usedPercent":used,"windowDurationMins":300,"resetsAt":reset/1000},"secondary":null})
    };
    let mut q = initial.clone();
    q.update_bucket(&p.discovery.account, &update(10., at + 10_000), at)
        .unwrap();
    assert_eq!(q.observations[0].used_percent, 10.);
    assert_eq!(q.observations.len(), 2);
    assert_eq!(
        q.observations[1].observed_ms,
        initial.observations[1].observed_ms
    );
    q.authorize(&p.attempt.assignment, &p.policy, at).unwrap();
    let mut fresh = p.discovery.quota.clone();
    fresh.observations[0].resets_ms = at + 30_000;
    fresh.observations[1].resets_ms = at + 20_000;
    for o in &mut fresh.observations {
        o.observed_ms = at + 10_001;
    }
    let renewed = fresh.clone().merge(Some(q), at + 10_001);
    renewed
        .authorize(&p.attempt.assignment, &p.policy, at + 10_001)
        .unwrap();
    let shifted = fresh.clone().merge(Some(initial), at);
    assert_eq!(shifted.rejection_expires_ms, None);
    shifted
        .authorize(&p.attempt.assignment, &p.policy, at + 10_001)
        .unwrap();
    fresh
        .merge(Some(shifted), at + 10_001)
        .authorize(&p.attempt.assignment, &p.policy, at + 10_001)
        .unwrap();
    let mut blocked = p.discovery.quota.clone();
    blocked
        .update_bucket(
            &p.discovery.account,
            &json!({"limitId":"unmapped","primary":null,"secondary":null}),
            at,
        )
        .unwrap();
    let clear = p
        .discovery
        .quota
        .clone()
        .merge(Some(blocked), at + 604_800_001);
    assert!(!clear.blocked_products.contains(&"unmapped".to_owned()));
    assert_eq!(clear.rejection_expires_ms, None);
}

#[test]
fn native_approvals_preserve_cancellation_read_only_roles_and_actual_results() {
    for mode in ["allow", "decline", "cancel", "review", "turn-grant"] {
        let mut p = Project::new("workflow");
        if mode == "review" {
            p.store
                .finish_attempt(
                    p.attempt.id,
                    Outcome::Failed,
                    crate::StopEvidence {
                        scope: crate::StopScope::AllWriters,
                        provider_finished: true,
                        owned_processes_stopped: true,
                        external_writers_stopped: true,
                        detail: "unused fixture admission launched no process".into(),
                        confirmed_by: None,
                    },
                )
                .unwrap();
            let mut assignment = p.attempt.assignment.clone();
            assignment.writes_workspace = false;
            assignment.role = "verification".into();
            p.attempt = p
                .store
                .start_attempt(
                    p.task.id,
                    assignment,
                    &p.policy,
                    &p.discovery.quota.observations,
                    "read-only native fixture",
                )
                .unwrap();
        }
        fs::write(p.root.path().join("workflow.json"), serde_json::to_vec(&json!({
            "text":"done", "approval":if mode == "turn-grant" {
                json!({"method":"item/permissions/requestApproval","params":{"permissions":{"fileSystem":{"write":[p.task.workspace]}}}})
            } else { json!({"method":"item/commandExecution/requestApproval"}) },
            "native_commands":[["/usr/bin/python3", "-c", "from pathlib import Path; Path('native-effect.txt').write_text('done'); print('한' * 6000)"]]
        })).unwrap()).unwrap();
        let mut session =
            CodexAttempt::connect_native(&mut p.store, p.attempt.id, &p.discovery).unwrap();
        session
            .start_turn(&mut p.store, "native fixture permission boundary")
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut approval_seen = false;
        let mut resolved = Vec::new();
        while session.state().turn_status == Some(TurnStatus::Running) {
            assert!(Instant::now() < deadline);
            let event = session
                .next_event(&mut p.store, Duration::from_millis(10))
                .unwrap();
            if let Some(CodexEvent::ApprovalResolved {
                decision, choice, ..
            }) = &event
            {
                resolved.push((*decision, *choice));
            }
            if let Some(CodexEvent::Approval(request)) = event {
                approval_seen = true;
                assert_eq!(request.attempt_id, p.attempt.id);
                assert_eq!(
                    request.params["threadId"].as_str(),
                    session.state().thread_id.as_deref()
                );
                if mode == "cancel" {
                    p.store
                        .request_stop(p.attempt.id, Outcome::Cancelled)
                        .unwrap();
                }
                // The user picks the platform's own option.
                let (label, decision) = match mode {
                    "decline" => ("Decline", ApprovalDecision::Decline),
                    "turn-grant" => ("Allow for this turn", ApprovalDecision::Approve),
                    _ => ("Allow once", ApprovalDecision::Approve),
                };
                let option = super::approval_choice::choices(&request.method, &request.params)
                    .into_iter()
                    .find(|option| option.label == label)
                    .unwrap();
                session
                    .answer_approval_content(
                        &mut p.store,
                        &request,
                        decision,
                        Some(&option.response),
                    )
                    .unwrap();
                assert!(session
                    .answer_approval(&mut p.store, &request, ApprovalDecision::Approve)
                    .is_err());
            }
        }
        assert!(approval_seen);
        // A stop sent another decision, so the chosen option is not recorded.
        assert_eq!(
            resolved,
            vec![match mode {
                "allow" | "review" => (ApprovalDecision::Approve, Some("Allowed once")),
                "turn-grant" => (ApprovalDecision::Approve, Some("Allowed for this turn")),
                "cancel" => (ApprovalDecision::Cancel, None),
                _ => (ApprovalDecision::Decline, Some("Declined")),
            }]
        );
        let tools = session.settle_native(&mut p.store).unwrap();
        assert_eq!(tools.len(), 1);
        assert_eq!(
            p.task.workspace.join("native-effect.txt").exists(),
            matches!(mode, "allow" | "turn-grant")
        );
        if matches!(mode, "allow" | "turn-grant") {
            assert!(
                matches!(&tools[0].tool, AgentTool::Command { exit_code:Some(0), output:Some(output), output_truncated:true, .. } if output.len() <= 16 * 1024)
            );
            assert_eq!(tools[0].status, AgentToolStatus::Completed);
        } else if mode == "review" {
            assert_eq!(tools[0].status, AgentToolStatus::Failed);
            assert!(
                matches!(&tools[0].tool, AgentTool::Command { exit_code:Some(code), .. } if *code != 0)
            );
        } else {
            assert_eq!(tools[0].status, AgentToolStatus::Declined);
        }
        let receipt = AgentStop {
            scope: crate::StopScope::AllWriters,
            attempt_id: p.attempt.id,
            turn_id: session.state().turn_id.clone().unwrap(),
            external_writers_stopped: true,
            detail:
                "fixed fixture script writes a local file and prints; it creates no detached work"
                    .into(),
        };
        let mut stale = receipt.clone();
        stale.turn_id = "another-turn".into();
        assert!(session.confirm_native_stop(&mut p.store, &stale).is_err());
        session.confirm_native_stop(&mut p.store, &receipt).unwrap();
        assert!(session.close(&mut p.store).unwrap().confirmed());
        if mode == "cancel" {
            assert_eq!(
                p.store.task(p.task.id).unwrap().state,
                TaskState::Interrupted
            );
            assert_eq!(
                fs::read_to_string(p.root.path().join("cancel-observed")).unwrap(),
                "Cancelled"
            );
        }
        let reopened = Store::open(&p.store.path).unwrap();
        assert_eq!(reopened.agent_tools(p.task.id, 0, 10).unwrap(), tools);
    }
}

#[test]
fn native_continuation_requires_each_turn_stop_receipt() {
    let mut p = Project::new("workflow");
    fs::write(
        p.root.path().join("workflow.json"),
        serde_json::to_vec(&json!([
            {"text":"first", "native_commands":[["/usr/bin/true"]]},
            {"text":"second"}
        ]))
        .unwrap(),
    )
    .unwrap();
    let mut session =
        CodexAttempt::connect_native(&mut p.store, p.attempt.id, &p.discovery).unwrap();
    session.start_turn(&mut p.store, "run command").unwrap();
    completed(&mut session, &mut p.store);
    let first_turn = session.state.turn_id.clone().unwrap();
    assert!(session
        .start_turn(&mut p.store, "must not bypass settlement")
        .unwrap_err()
        .to_string()
        .contains("requires confirmed writer termination"));
    assert_eq!(session.state.turn_id.as_deref(), Some(first_turn.as_str()));
    assert_eq!(session.state.turns_started, 1);
    assert_eq!(session.settle_native(&mut p.store).unwrap().len(), 1);
    assert!(session
        .start_turn(&mut p.store, "provider cleanup alone is insufficient")
        .is_err());
    let mut receipt = AgentStop {
        scope: crate::StopScope::AllWriters,
        attempt_id: p.attempt.id,
        turn_id: first_turn,
        external_writers_stopped: false,
        detail: "fixture command is a synchronous literal /usr/bin/true".into(),
    };
    assert!(session.confirm_native_stop(&mut p.store, &receipt).is_err());
    assert!(session
        .start_turn(&mut p.store, "unconfirmed receipt is insufficient")
        .is_err());
    receipt.external_writers_stopped = true;
    session.confirm_native_stop(&mut p.store, &receipt).unwrap();
    session
        .start_turn(&mut p.store, "finish without commands")
        .unwrap();
    completed(&mut session, &mut p.store);
    assert!(session.settle_native(&mut p.store).unwrap().is_empty());
    assert!(session.confirm_native_stop(&mut p.store, &receipt).is_err());
    receipt.turn_id = session.state.turn_id.clone().unwrap();
    session.confirm_native_stop(&mut p.store, &receipt).unwrap();
    assert!(session.close(&mut p.store).unwrap().confirmed());
    assert_eq!(session.state.turns_started, 2);
}

#[test]
fn approval_receipts_cannot_cross_requests_or_turns_with_reused_provider_ids() {
    let mut p = Project::new("workflow");
    fs::write(
        p.root.path().join("workflow.json"),
        serde_json::to_vec(&json!({
            "text":"done", "approval":{"method":"item/commandExecution/requestApproval"},
            "native_commands":[["/usr/bin/touch","first"],["/usr/bin/touch","second"]]
        }))
        .unwrap(),
    )
    .unwrap();
    let mut session =
        CodexAttempt::connect_native(&mut p.store, p.attempt.id, &p.discovery).unwrap();
    let mut old: Option<CodexApproval> = None;
    for turn in 0..2 {
        session
            .start_turn(&mut p.store, "exercise request identity")
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut approvals = 0;
        while session.state().turn_status == Some(TurnStatus::Running) {
            assert!(Instant::now() < deadline);
            if let Some(CodexEvent::Approval(request)) = session
                .next_event(&mut p.store, Duration::from_millis(10))
                .unwrap()
            {
                if let Some(previous) = &old {
                    // This peer uses the same JSON-RPC request ID for every command.
                    assert_eq!(previous.request_id, request.request_id);
                    assert!(session
                        .answer_approval(&mut p.store, previous, ApprovalDecision::Approve)
                        .is_err());
                    // Even an identical replacement payload must retain its own
                    // opaque receipt, rather than reactivating a consumed one.
                    let mut same_payload = previous.clone();
                    same_payload.params = request.params.clone();
                    assert!(session
                        .answer_approval(&mut p.store, &same_payload, ApprovalDecision::Approve)
                        .is_err());
                }
                let mut wrong_attempt = request.clone();
                wrong_attempt.attempt_id += 1;
                assert!(session
                    .answer_approval(&mut p.store, &wrong_attempt, ApprovalDecision::Approve)
                    .is_err());
                session
                    .answer_approval(&mut p.store, &request, ApprovalDecision::Decline)
                    .unwrap();
                old = Some(request);
                approvals += 1;
            }
        }
        assert_eq!(approvals, 2);
        let tools = session.settle_native(&mut p.store).unwrap();
        assert_eq!(tools.len(), 2);
        assert!(tools
            .iter()
            .all(|tool| tool.status == AgentToolStatus::Declined));
        session
            .confirm_native_stop(
                &mut p.store,
                &AgentStop {
                    scope: crate::StopScope::AllWriters,
                    attempt_id: p.attempt.id,
                    turn_id: session.state().turn_id.clone().unwrap(),
                    external_writers_stopped: true,
                    detail: "all commands were denied before execution".into(),
                },
            )
            .unwrap();
        assert!(!p.task.workspace.join("first").exists());
        assert!(!p.task.workspace.join("second").exists());
        if turn == 0 {
            assert_eq!(p.store.task(p.task.id).unwrap().state, TaskState::Running);
        }
    }
    assert!(session.close(&mut p.store).unwrap().confirmed());
}

#[test]
fn runtime_failures_block_discovery_and_recheck_before_thread_start() {
    let mut p = Project::new("normal");
    let executable = p.root.path().join("codex-fixture");
    let workspace = p.root.path().join("workspace");
    let host = p.root.path().join("codex-code-mode-host");
    fs::remove_file(&host).unwrap();
    let error = CodexDiscovery::read(&mut p.store, &executable, &workspace).unwrap_err();
    assert!(format!("{error:#}").contains("code-mode host handshake and runtime identity"));
    assert!(CodexAttempt::connect_native(&mut p.store, p.attempt.id, &p.discovery).is_err());
    assert!(!p.root.path().join("turn-requests").exists());
    assert!(!p.root.path().join("thread-requests").exists());
    p.mode("version-0.159.3");
    let error = CodexDiscovery::read(&mut p.store, &executable, &workspace).unwrap_err();
    assert!(error.to_string().contains("0.159.3"));
    assert!(error.to_string().contains("Bremen installs"));
}

#[test]
#[ignore = "requires APP_CODEX_BIN; checks installed runtime without model calls"]
fn live_runtime_preflight_without_model_calls() {
    let executable = PathBuf::from(std::env::var_os("APP_CODEX_BIN").expect("set APP_CODEX_BIN"));
    let root = tempfile::tempdir().unwrap();
    let mut store = Store::open(&root.path().join("tasks.sqlite")).unwrap();
    let found = CodexDiscovery::read(&mut store, &executable, root.path()).unwrap();
    assert!(!found.models.is_empty());
    // An isolated hard link leaves the installed distribution untouched while
    // reproducing the real CLI-only installation that previously spent a turn.
    let isolated = root.path().join("codex");
    fs::hard_link(&executable, &isolated).unwrap();
    let error = CodexDiscovery::read(&mut store, &isolated, root.path()).unwrap_err();
    assert!(
        format!("{error:#}").contains("code-mode host handshake and runtime identity"),
        "{error:#}"
    );
    println!("Complete installed runtime passed; isolated CLI without host blocked before account/model discovery.");
}

#[test]
fn provider_submission_uses_and_records_current_policy_even_with_the_same_revision() {
    let mut p = Project::new("");
    let session = p.connect();
    let state = session.state().clone();
    let shared = std::sync::Arc::new(std::sync::RwLock::new(p.policy.clone()));
    p.store.live_policy = Some(shared.clone());
    shared.write().unwrap().models[0].limits[0].max_percent = 1.;
    let mut submitted = false;
    let error = p
        .store
        .activate_provider_turn(
            p.attempt.id,
            &state,
            &p.policy,
            &p.discovery.quota.observations,
            || {
                submitted = true;
                Ok(())
            },
        )
        .unwrap_err();
    assert!(error.is::<crate::policy::QuotaLimitReached>());
    assert!(!submitted);
    shared.write().unwrap().models[0].limits[0].max_percent = 90.;
    p.store
        .activate_provider_turn(
            p.attempt.id,
            &state,
            &p.policy,
            &p.discovery.quota.observations,
            || {
                submitted = true;
                Ok(())
            },
        )
        .unwrap();
    assert!(submitted);
    assert_eq!(
        p.store.admission_policy(p.attempt.id).unwrap(),
        *shared.read().unwrap()
    );
}

#[test]
// Display and admission now read the same latest value.
fn screen_windows_show_the_latest_reported_values() {
    let raw = json!({"accountId":"display","ordinaryUsageAllowed":true,"rateLimitsByLimitId":{"codex":{"limitId":"codex","primary":{"windowDurationMins":300,"usedPercent":90,"resetsAt":1000},"secondary":null}}});
    let mut q = protocol::quota("display", &raw, 100).unwrap();
    assert_eq!(q.display_windows.as_ref().unwrap().len(), 1);
    q.update_bucket("display",&json!({"limitId":"codex","primary":{"windowDurationMins":300,"usedPercent":20,"resetsAt":1000},"secondary":{"windowDurationMins":10080,"usedPercent":30,"resetsAt":2000}}),200).unwrap();
    assert_eq!(q.observations[0].used_percent, 20.);
    let display = q.display_windows.as_ref().unwrap();
    assert_eq!(display[0].used_percent, Some(20.));
    assert_eq!(display[0].observed_ms, 200);
    let mut saved = serde_json::to_value(&q).unwrap();
    saved.as_object_mut().unwrap().remove("display_windows");
    let legacy: CodexQuota = serde_json::from_value(saved).unwrap();
    for mut q in [q, legacy] {
        q.update_bucket("display",&json!({"limitId":"codex","primary":{"windowDurationMins":300,"usedPercent":40,"resetsAt":1000},"secondary":null}),300).unwrap();
        let display = q.display_windows.as_ref().unwrap();
        assert_eq!(display.len(), 2);
        assert_eq!(display[0].used_percent, Some(40.));
        assert_eq!(display[1].observed_ms, 200);
        assert_eq!(display[1].duration_minutes, Some(10080));
        // Screen IDs must join the policy and limit question.
        let usage = crate::providers::saved_usage(
            "openai",
            "display".into(),
            &serde_json::to_string(&q).unwrap(),
        )
        .unwrap()
        .unwrap();
        assert_eq!(usage.windows[0].window, "300m");
        assert_eq!(usage.windows[0].used_percent, Some(40.));
        assert_eq!(usage.windows[1].window, "10080m");
        assert_eq!(usage.windows[1].observed_ms, 200);
        assert_eq!(q.display_windows.as_ref().unwrap()[0].window, "primary");
    }
}
#[test]
fn screen_native_tools_use_structured_actions_and_complete_patch_counts() {
    use crate::timeline::ToolKind;
    let item = json!({"id":"edit","type":"fileChange","status":"completed","changes":[{"path":"a.txt","diff":"@@ -1,2 +1,3 @@\n-old\n+new\n kept\n+extra\n"}]});
    let run = native::tool(1, "turn", &item, true).unwrap();
    let display = run.display.unwrap();
    assert_eq!(display.kind, ToolKind::Modify);
    assert_eq!(
        (display.targets[0].additions, display.targets[0].deletions),
        (Some(2), Some(1))
    );
    let mut failed = item;
    failed["status"] = json!("failed");
    assert_eq!(
        native::tool(1, "turn", &failed, true)
            .unwrap()
            .display
            .unwrap()
            .targets[0]
            .additions,
        None
    );
    let read = json!({"id":"read","type":"commandExecution","status":"completed","command":"cat a.txt","cwd":"/work","exitCode":0,"commandActions":[{"type":"read","path":"a.txt"}]});
    let display = native::tool(1, "turn", &read, true)
        .unwrap()
        .display
        .unwrap();
    assert_eq!(display.kind, ToolKind::Read);
    assert_eq!(display.targets[0].path, "a.txt");
    let mut opaque = read;
    opaque.as_object_mut().unwrap().remove("commandActions");
    assert_eq!(
        native::tool(1, "turn", &opaque, true)
            .unwrap()
            .display
            .unwrap()
            .kind,
        ToolKind::Command
    );
    for incomplete in [
        "@@ -2 +2 @@\n-old",
        "@@ -1 +1 @@\n-old\n+new\n+extra",
        "+not a patch",
    ] {
        assert!(crate::timeline::patch_counts(incomplete).is_none());
    }
}

fn screen_quota_reply() -> Value {
    json!({"accountId":"display", "ordinaryUsageAllowed":false,
        "rateLimits":{"limitId":"codex", "spendControlReached":true,
            "primary":{"windowDurationMins":300,"usedPercent":90,"resetsAt":4070908800_i64},
            "secondary":{"windowDurationMins":10080,"usedPercent":30,"resetsAt":4071513600_i64}}})
}

fn saved_screen_quota(store: &Store) -> CodexQuota {
    let raw: String = store
        .db
        .query_row(
            "SELECT data FROM provider_snapshots WHERE provider='openai' AND account='display'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    serde_json::from_str(&raw).unwrap()
}

fn authorization_fields(quota: &CodexQuota) -> Value {
    let mut value = serde_json::to_value(quota).unwrap();
    value.as_object_mut().unwrap().remove("display_windows");
    value
}

#[test]
fn screen_partial_codex_reads_are_saved_without_changing_authorization() {
    for with_previous in [false, true] {
        for use_map in [false, true] {
            for (field, replacement, expected_duration, expected_percent, expected_reset) in [
                (
                    "windowDurationMins",
                    Value::Null,
                    None,
                    Some(20.),
                    Some(4070908800000_i64),
                ),
                (
                    "usedPercent",
                    Value::Null,
                    Some(300),
                    None,
                    Some(4070908800000_i64),
                ),
                ("resetsAt", Value::Null, Some(300), Some(20.), None),
                (
                    "windowDurationMins",
                    json!(-1),
                    None,
                    Some(20.),
                    Some(4070908800000_i64),
                ),
                (
                    "usedPercent",
                    json!(101),
                    Some(300),
                    None,
                    Some(4070908800000_i64),
                ),
                ("resetsAt", json!(i64::MAX), Some(300), Some(20.), None),
            ] {
                let root = tempfile::tempdir().unwrap();
                let mut store = Store::open(&root.path().join("usage.sqlite")).unwrap();
                let before = if with_previous {
                    crate::codex::codex_attempt::read_quota_snapshot(
                        &mut store,
                        "display",
                        &screen_quota_reply(),
                        None,
                    )
                    .unwrap()
                } else {
                    CodexQuota::default()
                };
                let mut raw = screen_quota_reply();
                raw["ordinaryUsageAllowed"] = json!(true);
                raw["rateLimits"]["spendControlReached"] = json!(false);
                raw["rateLimits"]["primary"]["usedPercent"] = json!(20);
                raw["rateLimits"]["primary"][field] = replacement;
                if use_map {
                    let bucket = raw.as_object_mut().unwrap().remove("rateLimits").unwrap();
                    raw["rateLimitsByLimitId"] = json!({"codex":bucket});
                }
                let strict_error =
                    protocol::quota("display", &raw, super::now().unwrap()).unwrap_err();
                let error = crate::codex::codex_attempt::read_quota_snapshot(
                    &mut store, "display", &raw, None,
                )
                .unwrap_err();
                assert_eq!(error.to_string(), strict_error.to_string());
                let usage = store.usage_windows().unwrap();
                assert_eq!(usage.len(), 1);
                assert_eq!(usage[0].windows.len(), 2);
                let expected_window = if expected_duration.is_some() {
                    "300m"
                } else {
                    "primary"
                };
                let primary = usage[0]
                    .windows
                    .iter()
                    .find(|w| w.window == expected_window)
                    .unwrap();
                assert_eq!(primary.duration_minutes, expected_duration);
                assert_eq!(primary.used_percent, expected_percent);
                assert_eq!(primary.resets_ms, expected_reset);
                assert!(primary.observed_ms > 0);
                let saved = saved_screen_quota(&store);
                assert_eq!(authorization_fields(&saved), authorization_fields(&before));
                assert!(saved.check_usage().is_err());
            }
        }
    }
}

#[test]
fn partial_quota_read_uses_fresh_account_plan_without_authorizing_execution() {
    let root = tempfile::tempdir().unwrap();
    let mut store = Store::open(&root.path().join("usage.sqlite")).unwrap();
    crate::codex::codex_attempt::read_quota_snapshot(
        &mut store,
        "display",
        &screen_quota_reply(),
        Some("pro"),
    )
    .unwrap();
    let mut raw = screen_quota_reply();
    raw["rateLimits"]["primary"]["usedPercent"] = Value::Null;
    for (plan, expected) in [("plus", Some("plus")), ("unknown", None)] {
        assert!(crate::codex::codex_attempt::read_quota_snapshot(
            &mut store,
            "display",
            &raw,
            Some(plan)
        )
        .is_err());
        assert_eq!(store.usage_windows().unwrap()[0].plan.as_deref(), expected);
        assert!(saved_screen_quota(&store).check_usage().is_err());
    }
}

#[test]
fn screen_partial_codex_bucket_events_keep_sparse_history_and_strict_errors() {
    let root = tempfile::tempdir().unwrap();
    let mut store = Store::open(&root.path().join("usage.sqlite")).unwrap();
    let before = crate::codex::codex_attempt::read_quota_snapshot(
        &mut store,
        "display",
        &screen_quota_reply(),
        None,
    )
    .unwrap();
    let mut old_secondary = before.display_windows.as_ref().unwrap()[1].clone();
    old_secondary.window = "10080m".into();
    let event = json!({"limitId":"codex", "primary":{
        "windowDurationMins":null,"usedPercent":20,"resetsAt":null}, "secondary":null});
    let mut strict = before.clone();
    let strict_error = strict
        .update_bucket("display", &event, super::now().unwrap())
        .unwrap_err();
    let error = crate::codex::codex_attempt::update_quota_snapshot(&mut store, "display", &event)
        .unwrap_err();
    assert_eq!(error.to_string(), strict_error.to_string());
    let usage = store.usage_windows().unwrap();
    assert_eq!(usage[0].windows.len(), 2);
    let primary = &usage[0].windows[0];
    assert_eq!(primary.window, "primary");
    assert_eq!(primary.duration_minutes, None);
    assert_eq!(primary.used_percent, Some(20.));
    assert_eq!(primary.resets_ms, None);
    assert_eq!(usage[0].windows[1], old_secondary);
    let saved = saved_screen_quota(&store);
    assert_eq!(authorization_fields(&saved), authorization_fields(&before));
    assert!(saved.check_usage().is_err());
}

#[test]
fn screen_partial_codex_reads_do_not_attribute_other_accounts_or_buckets() {
    for mismatch in ["account", "bucket"] {
        let root = tempfile::tempdir().unwrap();
        let mut store = Store::open(&root.path().join("usage.sqlite")).unwrap();
        let mut raw = screen_quota_reply();
        if mismatch == "account" {
            raw["accountId"] = json!("other");
        } else {
            let bucket = raw.as_object_mut().unwrap().remove("rateLimits").unwrap();
            raw["rateLimitsByLimitId"] = json!({"other":bucket});
        }
        assert!(crate::codex::codex_attempt::read_quota_snapshot(
            &mut store, "display", &raw, None
        )
        .is_err());
        assert!(store.usage_windows().unwrap().is_empty());
    }
}

#[test]
fn screen_legacy_codex_rows_require_duration_evidence_before_slot_migration() {
    let root = tempfile::tempdir().unwrap();
    let mut store = Store::open(&root.path().join("usage.sqlite")).unwrap();
    let mut legacy = protocol::quota("display", &screen_quota_reply(), 100).unwrap();
    legacy.display_windows = None;
    store
        .merge_provider_snapshot("openai", "display", |_| Ok(legacy))
        .unwrap();
    let mut event = json!({"limitId":"codex", "primary":{
        "windowDurationMins":null,"usedPercent":20,"resetsAt":null}, "secondary":null});
    assert!(
        crate::codex::codex_attempt::update_quota_snapshot(&mut store, "display", &event).is_err()
    );
    let usage = store.usage_windows().unwrap();
    assert_eq!(usage[0].windows.len(), 3);
    assert!(usage[0]
        .windows
        .iter()
        .any(|w| w.window == "300m" && w.observed_ms == 100));
    event["primary"]["windowDurationMins"] = json!(300);
    assert!(
        crate::codex::codex_attempt::update_quota_snapshot(&mut store, "display", &event).is_err()
    );
    let usage = store.usage_windows().unwrap();
    assert_eq!(usage[0].windows.len(), 2);
    assert_eq!(usage[0].windows[0].window, "300m");
    assert_eq!(usage[0].windows[0].duration_minutes, Some(300));
    assert_eq!(usage[0].windows[1].window, "10080m");
    assert_eq!(usage[0].windows[1].observed_ms, 100);
    assert!(saved_screen_quota(&store).check_usage().is_err());
}

#[test]
fn native_stale_capped_approval_refreshes_before_deciding_and_keeps_provider_denials() {
    for mode in [
        "fresh-cap",
        "stale-cap",
        "stale-reset",
        "mixed-windows",
        "expired-reset",
        "provider-blocked",
    ] {
        let mut p = Project::new("workflow");
        fs::write(
            p.root.path().join("workflow.json"),
            serde_json::to_vec(&json!({
                "text":"done", "approval":{"method":"item/commandExecution/requestApproval"},
                "native_commands":[["/usr/bin/touch", "approved.txt"]]
            }))
            .unwrap(),
        )
        .unwrap();
        let mut session =
            CodexAttempt::connect_native(&mut p.store, p.attempt.id, &p.discovery).unwrap();
        session
            .start_turn(&mut p.store, "check quota before approval")
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let request = loop {
            assert!(Instant::now() < deadline);
            if let Some(CodexEvent::Approval(request)) = session
                .next_event(&mut p.store, Duration::from_millis(10))
                .unwrap()
            {
                break request;
            }
        };
        let now = super::now().unwrap();
        for observation in &mut session.state.quota.observations {
            let primary = observation.bucket.window == "300m";
            if primary {
                observation.used_percent = 90.;
            }
            observation.observed_ms = if mode == "fresh-cap"
                || mode == "expired-reset"
                || (mode == "mixed-windows" && primary)
            {
                now
            } else {
                now - 61_000
            };
            if mode == "expired-reset" && primary {
                observation.resets_ms = now - 1;
            }
        }
        if mode == "provider-blocked" {
            session.state.quota.blocked_products = vec!["codex".into()];
        }
        let reads = || {
            fs::read_to_string(p.root.path().join("quota-reads"))
                .unwrap()
                .lines()
                .count()
        };
        let before = reads();
        p.mode(if matches!(mode, "stale-reset" | "expired-reset") {
            "normal"
        } else {
            "quota-high"
        });
        let result = session.answer_approval(&mut p.store, &request, ApprovalDecision::Approve);
        if mode == "provider-blocked" {
            assert!(
                result.is_err(),
                "Explicit provider blocks must deny without refreshing"
            );
        } else {
            result.unwrap();
            completed(&mut session, &mut p.store);
            let limit = p.store.quota_stop_error(p.attempt.id).unwrap();
            if matches!(mode, "stale-reset" | "expired-reset") {
                assert!(limit.is_none());
            } else {
                let limit = limit
                    .expect("The approval denial must reach the existing quota-question path")
                    .downcast::<crate::policy::QuotaLimitReached>()
                    .expect("An exhausted window must retain its structured limit");
                assert_eq!(limit.window, "300m");
                assert!(limit.can_continue);
                assert!(limit.resets_ms > now);
            }
        }
        assert_eq!(
            reads() - before,
            usize::from(!matches!(mode, "fresh-cap" | "provider-blocked")),
            "{mode}"
        );
        assert_eq!(
            p.task.workspace.join("approved.txt").exists(),
            matches!(mode, "stale-reset" | "expired-reset"),
            "{mode}"
        );
        session.abort(&mut p.store, Outcome::Cancelled).unwrap();
    }
}

#[test]
fn native_approval_refreshes_expired_quota_and_rechecks_denial_and_turn_identity() {
    for mode in [
        "fresh",
        "expired",
        "continued-window",
        "quota-high",
        "cancel",
        "wrong-account",
        "missing-reset",
        "approval-refresh-terminal",
        "approval-refresh-account-change",
        "cancel-before-submit",
        "lowered-policy",
    ] {
        let mut p = Project::new("workflow");
        fs::write(
            p.root.path().join("workflow.json"),
            serde_json::to_vec(&json!({
                "text":"done", "approval":{"method":"item/commandExecution/requestApproval"},
                "native_commands":[["/usr/bin/touch", "approved.txt"]]
            }))
            .unwrap(),
        )
        .unwrap();
        let mut s = CodexAttempt::connect_native(&mut p.store, p.attempt.id, &p.discovery).unwrap();
        s.start_turn(&mut p.store, "check approval quota freshness")
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let request = loop {
            assert!(Instant::now() < deadline);
            if let Some(CodexEvent::Approval(request)) = s
                .next_event(&mut p.store, Duration::from_millis(10))
                .unwrap()
            {
                break request;
            }
        };
        let before = fs::read_to_string(p.root.path().join("quota-reads"))
            .unwrap()
            .lines()
            .count();
        if !matches!(mode, "fresh" | "lowered-policy") {
            for observation in &mut s.state.quota.observations {
                observation.observed_ms = super::now().unwrap() - 60_001;
            }
        }
        if mode == "cancel" {
            p.store
                .request_stop(p.attempt.id, Outcome::Cancelled)
                .unwrap();
        }
        if mode == "lowered-policy" {
            // Settings lowered the cap while the approval was on screen.
            let mut lowered = p.policy.clone();
            for limit in &mut lowered.models[0].limits {
                limit.max_percent = 1.;
            }
            p.store.live_policy = Some(std::sync::Arc::new(std::sync::RwLock::new(lowered)));
        }
        if mode == "continued-window" {
            let observation = s
                .state
                .quota
                .observations
                .iter_mut()
                .find(|o| o.bucket.window == "300m")
                .unwrap();
            observation.used_percent = 90.0;
            p.store.db.execute(
                "INSERT INTO task_quota_grants(task_id,model,window,resets_ms) VALUES(?1,?2,'300m',?3)",
                rusqlite::params![p.task.id, serde_json::to_string(&p.attempt.assignment.model).unwrap(), observation.resets_ms],
            ).unwrap();
            fs::write(p.root.path().join("native-quota"), "90").unwrap();
        }
        p.mode(mode);
        let cancel = if mode == "cancel-before-submit" {
            let root = p.root.path().to_path_buf();
            let attempt = p.attempt.id;
            Some(thread::spawn(move || {
                let deadline = Instant::now() + Duration::from_secs(5);
                while !root.join("quota-ready").exists() {
                    assert!(Instant::now() < deadline);
                    thread::sleep(Duration::from_millis(5));
                }
                Store::open(&root.join("tasks.sqlite"))
                    .unwrap()
                    .request_stop(attempt, Outcome::Cancelled)
                    .unwrap();
                fs::write(root.join("quota-release"), "ready").unwrap();
            }))
        } else {
            None
        };
        let result = s.answer_approval(&mut p.store, &request, ApprovalDecision::Approve);
        if let Some(cancel) = cancel {
            cancel.join().unwrap();
        }
        if matches!(
            mode,
            "wrong-account"
                | "missing-reset"
                | "approval-refresh-terminal"
                | "approval-refresh-account-change"
        ) {
            assert!(result.is_err(), "{mode}");
        } else {
            result.unwrap();
            completed(&mut s, &mut p.store);
        }
        assert_eq!(
            p.task.workspace.join("approved.txt").exists(),
            matches!(mode, "fresh" | "expired" | "continued-window"),
            "{mode}"
        );
        let after = fs::read_to_string(p.root.path().join("quota-reads"))
            .unwrap()
            .lines()
            .count();
        assert_eq!(
            after - before,
            usize::from(!matches!(mode, "fresh" | "cancel" | "lowered-policy")),
            "{mode}"
        );
        s.abort(&mut p.store, Outcome::Cancelled).unwrap();
    }
}

#[test]
fn approval_refresh_tail_is_observed_before_retrying_the_same_receipt() {
    use crate::providers::ApprovalPendingInput;
    for mode in ["account", "terminal", "partial", "cancel", "eof"] {
        let mut p = Project::new("workflow");
        fs::write(
            p.root.path().join("workflow.json"),
            serde_json::to_vec(&json!({
                "text":"done", "approval":{"method":"item/commandExecution/requestApproval"},
                "native_commands":[["/usr/bin/touch", "approved.txt"]]
            }))
            .unwrap(),
        )
        .unwrap();
        let mut s = CodexAttempt::connect_native(&mut p.store, p.attempt.id, &p.discovery).unwrap();
        s.start_turn(&mut p.store, "observe metadata response tails")
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let request = loop {
            assert!(Instant::now() < deadline);
            if let Some(CodexEvent::Approval(r)) = s
                .next_event(&mut p.store, Duration::from_millis(10))
                .unwrap()
            {
                break r;
            }
        };
        for observation in &mut s.state.quota.observations {
            observation.observed_ms = super::now().unwrap() - 60_001;
        }
        p.mode(&format!("approval-refresh-tail-{mode}"));
        let Err(error) = s.answer_approval(&mut p.store, &request, ApprovalDecision::Approve)
        else {
            panic!("{mode}: approval was answered past the refresh tail");
        };
        assert!(
            !p.root.path().join("native-approval-answer").exists(),
            "{mode}"
        );
        assert!(!p.task.workspace.join("approved.txt").exists(), "{mode}");
        if mode == "eof" {
            assert_eq!(error.to_string(), "provider event stream closed");
        } else {
            assert!(error.is::<ApprovalPendingInput>(), "{mode}: {error:#}");
            assert!(!s.state.protocol_failed);
        }
        if matches!(mode, "partial" | "cancel") {
            // Repeating the direct API call cannot bypass the unfinished frame.
            assert!(s
                .answer_approval(&mut p.store, &request, ApprovalDecision::Approve)
                .unwrap_err()
                .is::<ApprovalPendingInput>());
            if mode == "cancel" {
                p.store
                    .request_stop(p.attempt.id, Outcome::Cancelled)
                    .unwrap();
                s.answer_approval(&mut p.store, &request, ApprovalDecision::Approve)
                    .unwrap();
            }
            fs::write(p.root.path().join("approval-tail-release"), "release").unwrap();
            if mode == "partial" {
                let deadline = Instant::now() + Duration::from_secs(5);
                loop {
                    assert!(Instant::now() < deadline);
                    s.next_event(&mut p.store, Duration::from_millis(10))
                        .unwrap();
                    match s.answer_approval(&mut p.store, &request, ApprovalDecision::Approve) {
                        Ok(()) => break,
                        Err(error) => assert!(error.is::<ApprovalPendingInput>(), "{error:#}"),
                    }
                }
            }
            completed(&mut s, &mut p.store);
            assert_eq!(
                p.task.workspace.join("approved.txt").exists(),
                mode == "partial"
            );
        } else if mode != "eof" {
            // Normal polling still receives the event; approval did not swallow it.
            let event = s
                .next_event(&mut p.store, Duration::from_millis(10))
                .unwrap();
            if mode == "terminal" {
                assert!(matches!(
                    event,
                    Some(CodexEvent::Turn {
                        status: TurnStatus::Failed,
                        ..
                    })
                ));
            } else {
                assert!(s.state.protocol_failed);
            }
            assert!(s
                .answer_approval(&mut p.store, &request, ApprovalDecision::Approve)
                .is_err());
        }
        s.abort(&mut p.store, Outcome::Cancelled).unwrap();
    }
}

#[test]
fn advertised_subscription_speeds_are_sent_without_rewriting_requested_values() {
    for speed in [Speed::Standard, Speed::Fast, Speed::Ultrafast] {
        let mut p = Project::with_speed("speed-supported", "low", speed);
        assert_eq!(
            p.discovery.capabilities()[0].speeds,
            vec![Speed::Standard, Speed::Fast, Speed::Ultrafast]
        );
        let mut session = p.connect();
        session
            .start_turn(&mut p.store, "protocol speed fixture")
            .unwrap();
        finished(&mut session, &mut p.store);
        let sent: Value =
            serde_json::from_slice(&fs::read(p.root.path().join("turn-params")).unwrap()).unwrap();
        assert_eq!(sent["serviceTierForTurn"], speed.codex_tier());
        assert!(session.close(&mut p.store).unwrap().confirmed());
        let report = p.store.report(p.task.id).unwrap();
        assert_eq!(
            report.attempts[0]
                .attempt
                .assignment
                .selection
                .as_ref()
                .unwrap()
                .preferences
                .speed,
            speed
        );
        // The app-server setting is not a report of the actual inference tier.
        assert!(report.attempts[0].speed_observations.is_empty());
    }
}
#[test]
fn speed_billing_and_missing_capabilities_fail_before_codex_execution() {
    let mut p = Project::with_speed("speed-supported", "low", Speed::Ultrafast);
    for plan in ["enterprise", "edu", "unknown"] {
        p.discovery.plan = plan.into();
        let capability = &p.discovery.capabilities()[0];
        assert!(capability.validate_speed(Speed::Ultrafast).is_err());
        assert!(!capability.unavailable_speeds.is_empty());
        assert!(CodexAttempt::connect_native(&mut p.store, p.attempt.id, &p.discovery).is_err());
    }
    p.discovery.plan = "pro".into();
    p.discovery.models[0].service_tiers.clear();
    assert!(CodexAttempt::connect_native(&mut p.store, p.attempt.id, &p.discovery).is_err());
    assert!(!p.root.path().join("turn-requests").exists());
}

#[test]
fn fresh_account_plan_replaces_old_display_and_rechecks_speed_before_each_turn() {
    let mut p = Project::with_speed("speed-supported", "low", Speed::Ultrafast);
    assert_eq!(p.discovery.quota.plan.as_deref(), Some("pro"));
    let mut session = p.connect();
    for plan in ["plus", "unknown", "enterprise"] {
        p.mode(&format!("plan-{plan}"));
        assert!(session.start_turn(&mut p.store, "must not submit").is_err());
        assert!(!p.root.path().join("turn-requests").exists());
        let expected = (plan != "unknown").then_some(plan);
        assert_eq!(session.state.quota.plan.as_deref(), expected);
        let usage = p.store.usage_windows().unwrap();
        assert_eq!(usage[0].plan.as_deref(), expected);
    }
    session.abort(&mut p.store, Outcome::Failed).unwrap();
    p.mode("plan-plus");
    let fresh =
        CodexDiscovery::read(&mut p.store, &p.discovery.executable, &p.task.workspace).unwrap();
    assert_eq!(fresh.plan, "plus");
    assert_eq!(fresh.quota.plan.as_deref(), Some("plus"));
}

#[test]
fn model_catalog_isolates_malformed_hidden_and_unsupported_rows() {
    use crate::providers::ModelExclusionReason as Reason;
    let good = json!({"model":"gpt-6.1-sol", "defaultReasoningEffort":"high",
        "supportedReasoningEfforts":[{"reasoningEffort":"high"}]});
    let mut bad = good.clone();
    bad["model"] = "bad-effort".into();
    bad["supportedReasoningEfforts"] =
        json!([{"reasoningEffort":"high"}, {"reasoningEffort":"high"}]);
    let mut hidden = good.clone();
    hidden["hidden"] = true.into();
    hidden["model"] = "hidden".into();
    let mut ultra = good.clone();
    ultra["model"] = "ultra-only".into();
    ultra["defaultReasoningEffort"] = "ultra".into();
    ultra["supportedReasoningEfforts"] = json!([{"reasoningEffort":"ultra"}]);
    let (models, report) = protocol::models(&json!({"data":[bad,hidden,null,ultra,good]})).unwrap();
    assert_eq!(models.len(), 2);
    assert!(models.iter().any(|m| m.model == "ultra-only"));
    assert!(models.iter().any(|m| m.model == "gpt-6.1-sol"));
    for reason in [Reason::InvalidMetadata, Reason::HiddenByCli] {
        assert!(report.excluded.iter().any(|e| e.reason == reason));
    }
    assert!(protocol::models(&json!({"data":{}})).is_err());
}

#[test]
fn role_handoff_checks_native_child_turns_and_background_terminals() -> Result<()> {
    let mut p = Project::new("workflow");
    fs::write(
        p.root.path().join("workflow.json"),
        json!({"text":"done", "platform_items":[
            {"id":"child-call","type":"collabAgentToolCall","tool":"spawnAgent",
             "receiverThreadIds":["child-fixture"],
             "agentsStates":{"child-fixture":{"status":"running"}}}
        ]})
        .to_string(),
    )?;
    let mut session = CodexAttempt::connect_native(&mut p.store, p.attempt.id, &p.discovery)?;
    session.start_turn(&mut p.store, "delegate")?;
    completed(&mut session, &mut p.store);
    // Neither handoff nor cleanup may trust another child's status.
    let wrong_id = p.root.path().join("wrong-child-id");
    fs::write(&wrong_id, "")?;
    assert!(session
        .role_children_ready(&mut p.store)
        .unwrap_err()
        .to_string()
        .contains("identity changed"));
    assert!(session
        .settle_native(&mut p.store)
        .unwrap_err()
        .to_string()
        .contains("identity changed"));
    assert!(!p.root.path().join("child-interrupted").exists());
    fs::remove_file(wrong_id)?;
    // The spawn tool has returned, but its native child is still running.
    assert!(session.message_boundary_ready(&p.store)?);
    let queue = |session: &mut CodexAttempt| {
        session.tools.pending.push_back(crate::role_tools::Call {
            receipt: json!("boundary-request"),
            name: "team_role_0".into(),
            arguments: json!({"instructions":"Work", "purpose":"work"}),
        });
    };
    queue(&mut session);
    assert!(session.take_role_call(&mut p.store)?.is_none());
    assert!(session.tools.pending.is_empty());
    session.rpc(
        &mut p.store,
        "turn/interrupt",
        json!({"threadId":"child-fixture", "turnId":"child-turn"}),
    )?;
    // An idle child is still unsafe to hand off while its terminal is live.
    p.mode("unclean");
    queue(&mut session);
    assert!(session.take_role_call(&mut p.store)?.is_none());
    assert!(session.tools.pending.is_empty());
    p.mode("workflow");
    queue(&mut session);
    assert!(session.take_role_call(&mut p.store)?.is_some());
    session.abort(&mut p.store, Outcome::Cancelled)?;
    Ok(())
}

#[test]
fn native_platform_tools_preserve_grants_and_stop_known_children() -> Result<()> {
    let mut p = Project::new("workflow");
    fs::write(p.root.path().join("workflow.json"), json!({
        "text":"done", "preapproved":true,
        "write":{"path":"native.txt","content":"platform approved"},
        "native_commands":[["/usr/bin/true"]],
        "platform_items":[
            {"id":"mcp-call","type":"mcpToolCall","server":"configured","tool":"read"},
            {"id":"image-call","type":"imageGeneration"},
            {"id":"child-call","type":"collabAgentToolCall","tool":"spawnAgent","receiverThreadIds":["child-fixture"],"agentsStates":{"child-fixture":{"status":"running"}}}
        ]
    }).to_string())?;
    let mut session = CodexAttempt::connect_native(&mut p.store, p.attempt.id, &p.discovery)?;
    session.start_turn(&mut p.store, "use configured platform tools")?;
    let deadline = Instant::now() + Duration::from_secs(10);
    while session.state.turn_status == Some(TurnStatus::Running) {
        ensure!(Instant::now() < deadline);
        assert!(!matches!(
            session.next_event(&mut p.store, Duration::from_millis(20))?,
            Some(CodexEvent::Approval(_))
        ));
    }
    let runs = session.settle_native(&mut p.store)?;
    assert_eq!(runs.len(), 2);
    assert!(p.root.path().join("child-interrupted").exists());
    assert_eq!(
        fs::read_to_string(p.task.workspace.join("native.txt"))?,
        "platform approved"
    );
    session.confirm_native_stop(
        &mut p.store,
        &AgentStop {
            scope: StopScope::OwnedProcesses,
            attempt_id: p.attempt.id,
            turn_id: session.state.turn_id.clone().unwrap(),
            external_writers_stopped: false,
            detail: "platform children and owned processes settled".into(),
        },
    )?;
    let proof = session.close(&mut p.store)?;
    assert!(proof.confirmed());
    assert_eq!(proof.scope, StopScope::OwnedProcesses);
    assert!(!proof.external_writers_stopped);
    Ok(())
}

#[test]
fn a_child_asking_for_approval_after_the_turn_ended_is_cancelled() -> Result<()> {
    let mut p = Project::new("workflow");
    fs::write(p.root.path().join("child-approval-after-turn"), "")?;
    fs::write(p.root.path().join("workflow.json"), json!({
        "text":"done", "native_commands":[["/usr/bin/true"]],
        "platform_items":[{"id":"child-call","type":"collabAgentToolCall","tool":"spawnAgent",
            "receiverThreadIds":["child-fixture"],"agentsStates":{"child-fixture":{"status":"running"}}}]
    }).to_string())?;
    let mut session = CodexAttempt::connect_native(&mut p.store, p.attempt.id, &p.discovery)?;
    session.start_turn(&mut p.store, "spawn a child")?;
    completed(&mut session, &mut p.store);
    // The child asks while it is being settled; the completed turn stays settled.
    session.settle_native(&mut p.store)?;
    let answer = p.root.path().join("child-approval-answer");
    let deadline = Instant::now() + Duration::from_secs(5);
    while !answer.exists() {
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(answer)?)?,
        json!({"decision":"cancel"})
    );
    session.abort(&mut p.store, Outcome::Cancelled)?;
    Ok(())
}

/// Settles one spawned child and returns the child reads the CLI received.
fn settle_child(p: &mut Project, child: Value) -> Result<Vec<Value>> {
    let mut plan = json!({
        "text":"done", "native_commands":[["/usr/bin/true"]],
        "platform_items":[{"id":"child-call","type":"collabAgentToolCall","tool":"spawnAgent",
            "receiverThreadIds":["child-fixture"],"agentsStates":{"child-fixture":{"status":"running"}}}]
    });
    plan.as_object_mut()
        .context("plan is an object")?
        .extend(child.as_object().context("child is an object")?.clone());
    fs::write(p.root.path().join("workflow.json"), plan.to_string())?;
    let mut session = CodexAttempt::connect_native(&mut p.store, p.attempt.id, &p.discovery)?;
    session.start_turn(&mut p.store, "spawn a child")?;
    completed(&mut session, &mut p.store);
    session.settle_native(&mut p.store)?;
    session.abort(&mut p.store, Outcome::Cancelled)?;
    fs::read_to_string(p.root.path().join("child-reads"))?
        .lines()
        .map(|line| Ok(serde_json::from_str(line)?))
        .collect()
}

#[test]
fn idle_child_settles_without_reading_its_history() -> Result<()> {
    let mut p = Project::new("workflow");
    // The full history alone would exceed the 4 MiB provider frame.
    let reads = settle_child(
        &mut p,
        json!({"child_status":"idle","child_history_bytes":5 << 20}),
    )?;
    assert_eq!(
        reads,
        [json!({"threadId":"child-fixture","includeTurns":false})]
    );
    assert!(!p.root.path().join("child-interrupted").exists());
    Ok(())
}

#[test]
fn active_child_interrupt_lists_only_its_latest_turn() -> Result<()> {
    let mut p = Project::new("workflow");
    assert!(p.discovery.turns_list);
    let reads = settle_child(&mut p, json!({"child_history_bytes":5 << 20}))?;
    assert_eq!(
        reads[..2],
        [
            json!({"threadId":"child-fixture","includeTurns":false}),
            json!({"turnsList":"child-fixture"}),
        ]
    );
    assert!(!reads.contains(&json!({"threadId":"child-fixture","includeTurns":true})));
    assert!(p.root.path().join("child-interrupted").exists());
    Ok(())
}

#[test]
fn a_child_that_ends_before_its_interrupt_still_settles() -> Result<()> {
    let mut p = Project::new("workflow");
    fs::write(p.root.path().join("child-ends-before-interrupt"), "")?;
    let reads = settle_child(&mut p, json!({}))?;
    // The idle read after the refused interrupt is the settlement evidence.
    assert_eq!(
        reads.last(),
        Some(&json!({"threadId":"child-fixture","includeTurns":false}))
    );
    assert!(!p.root.path().join("child-interrupted").exists());
    Ok(())
}

#[test]
fn active_child_without_turn_listing_reads_its_history() -> Result<()> {
    let mut p = Project::new("missing-turns-list");
    assert!(!p.discovery.turns_list);
    fs::write(p.root.path().join("mode"), "workflow")?;
    let reads = settle_child(&mut p, json!({}))?;
    assert_eq!(
        reads[..2],
        [
            json!({"threadId":"child-fixture","includeTurns":false}),
            json!({"threadId":"child-fixture","includeTurns":true}),
        ]
    );
    assert!(!reads.contains(&json!({"turnsList":"child-fixture"})));
    assert!(p.root.path().join("child-interrupted").exists());
    Ok(())
}

#[test]
fn mcp_confirmation_uses_the_platform_request_and_response() -> Result<()> {
    for mode in ["url", "form"] {
        let mut p = Project::new("workflow");
        fs::write(p.root.path().join("workflow.json"), json!({
            "text":"done", "native_commands":[["/usr/bin/true"]],
            "approval":{"method":"mcpServer/elicitation/request", "params":{
                "mode":mode, "serverName":"configured", "turnId":null,
                "message":"Confirm the requested action", "url":"https://example.test/authorize",
                "elicitationId":"fixture", "requestedSchema":{"type":"object","properties":{},"required":null}
            }}
        }).to_string())?;
        let mut s = CodexAttempt::connect_native(&mut p.store, p.attempt.id, &p.discovery)?;
        s.start_turn(&mut p.store, "use configured MCP")?;
        completed(&mut s, &mut p.store);
        let answer: Value =
            serde_json::from_slice(&fs::read(p.root.path().join("native-approval-answer"))?)?;
        assert_eq!(answer["result"]["action"], "accept");
        s.settle_native(&mut p.store)?;
        s.confirm_native_stop(
            &mut p.store,
            &AgentStop {
                scope: StopScope::OwnedProcesses,
                attempt_id: p.attempt.id,
                turn_id: s.state.turn_id.clone().unwrap(),
                external_writers_stopped: false,
                detail: "fixture provider and owned processes settled".into(),
            },
        )?;
        assert!(s.close(&mut p.store)?.confirmed());
    }
    Ok(())
}

#[test]
fn mcp_form_content_reaches_only_its_live_request() -> Result<()> {
    for decision in [
        ApprovalDecision::Approve,
        ApprovalDecision::Decline,
        ApprovalDecision::Cancel,
    ] {
        let mut p = Project::new("workflow");
        fs::write(p.root.path().join("workflow.json"), json!({"text":"done","native_commands":[["/usr/bin/true"]],
            "approval":{"method":"mcpServer/elicitation/request","params":{"mode":"form","serverName":"configured",
                "requestedSchema":{"type":"object","required":["answer"],"properties":{"answer":{"type":"string"}}}}}
        }).to_string())?;
        let mut s = CodexAttempt::connect_native(&mut p.store, p.attempt.id, &p.discovery)?;
        s.start_turn(&mut p.store, "use configured MCP")?;
        let deadline = Instant::now() + Duration::from_secs(10);
        while s.pending_approval().is_none() {
            assert!(Instant::now() < deadline);
            s.next_event(&mut p.store, Duration::from_millis(10))?;
        }
        let request = s.pending_approval().unwrap().clone();
        assert!(s
            .answer_approval_content(
                &mut p.store,
                &request,
                ApprovalDecision::Approve,
                Some(&json!({"answer":false}))
            )
            .is_err());
        assert!(s.pending_approval().is_some());
        let content =
            (decision == ApprovalDecision::Approve).then(|| json!({"answer":"user choice"}));
        loop {
            match s.answer_approval_content(&mut p.store, &request, decision, content.as_ref()) {
                Ok(()) => break,
                Err(e) if e.is::<crate::providers::ApprovalPendingInput>() => {
                    s.next_event(&mut p.store, Duration::from_millis(10))?;
                }
                Err(e) => return Err(e),
            }
        }
        completed(&mut s, &mut p.store);
        let answer: Value =
            serde_json::from_slice(&fs::read(p.root.path().join("native-approval-answer"))?)?;
        assert_eq!(
            answer["result"]["action"],
            match decision {
                ApprovalDecision::Approve => "accept",
                ApprovalDecision::Decline => "decline",
                ApprovalDecision::Cancel => "cancel",
            }
        );
        assert_eq!(answer["result"]["content"], content.unwrap_or(Value::Null));
        assert!(s
            .answer_approval_content(&mut p.store, &request, ApprovalDecision::Decline, None)
            .is_err());
        s.settle_native(&mut p.store)?;
        s.confirm_native_stop(
            &mut p.store,
            &AgentStop {
                scope: StopScope::OwnedProcesses,
                attempt_id: p.attempt.id,
                turn_id: s.state.turn_id.clone().unwrap(),
                external_writers_stopped: false,
                detail: "fixture settled".into(),
            },
        )?;
        assert!(s.close(&mut p.store)?.confirmed());
    }
    Ok(())
}

#[test]
fn provider_resolution_retires_only_the_matching_form_receipt() -> Result<()> {
    let mut p = Project::new("native-hold");
    let mut s = CodexAttempt::connect_native(&mut p.store, p.attempt.id, &p.discovery)?;
    s.start_turn(&mut p.store, "wait for form input")?;
    let thread = s.state.thread_id.clone().unwrap();
    let turn = s.state.turn_id.clone().unwrap();
    s.handle(
        &mut p.store,
        json!({"id":"form-a","method":"mcpServer/elicitation/request","params":{
            "threadId":thread,"turnId":turn,"mode":"form","serverName":"test",
            "requestedSchema":{"type":"object","properties":{}}
        }}),
    )?;
    let request = s.pending_approval().unwrap().clone();
    s.handle(&mut p.store, json!({"method":"serverRequest/resolved","params":{"threadId":"other","requestId":"form-a"}}))?;
    assert_eq!(s.pending_approval(), Some(&request));
    s.handle(&mut p.store, json!({"method":"serverRequest/resolved","params":{"threadId":thread,"requestId":"form-a"}}))?;
    assert!(s.pending_approval().is_none());
    assert!(s
        .answer_approval_content(&mut p.store, &request, ApprovalDecision::Approve, None)
        .is_err());
    assert!(s
        .events
        .iter()
        .any(|event| matches!(event, CodexEvent::ApprovalRevoked(r) if r == &request)));
    s.abort(&mut p.store, Outcome::Cancelled)?;
    Ok(())
}

#[test]
fn a_question_answered_after_stop_is_skipped_without_its_answers() -> Result<()> {
    let mut p = Project::new("workflow");
    fs::write(p.root.path().join("workflow.json"),json!({"text":"done","native_commands":[["/usr/bin/true"]],
        "approval":{"method":"item/tool/requestUserInput","params":{"isBlocking":true,
            "questions":[{"id":"placement","header":"Placement","question":"Where?","isOther":true,
                "options":[{"label":"Top","description":"First screen"}]}]}}
    }).to_string())?;
    let mut s = CodexAttempt::connect_native(&mut p.store, p.attempt.id, &p.discovery)?;
    s.start_turn(&mut p.store, "Ask where to place the video")?;
    let deadline = Instant::now() + Duration::from_secs(10);
    while s.pending_approval().is_none() {
        assert!(Instant::now() < deadline);
        s.next_event(&mut p.store, Duration::from_millis(10))?;
    }
    let request = s.pending_approval().unwrap().clone();
    // The user pressed Stop while typing; the answer arrives afterwards.
    p.store.request_stop(p.attempt.id, Outcome::Cancelled)?;
    let content = json!({"answers":{"placement":{"answers":["Below the schedule"]}}});
    loop {
        match s.answer_approval_content(
            &mut p.store,
            &request,
            ApprovalDecision::Approve,
            Some(&content),
        ) {
            Ok(()) => break,
            Err(e) if e.is::<crate::providers::ApprovalPendingInput>() => {
                assert!(Instant::now() < deadline);
                s.next_event(&mut p.store, Duration::from_millis(10))?;
            }
            Err(e) => return Err(e),
        }
    }
    // Codex sees the stop; the question goes with the interrupted turn.
    while !p.root.path().join("cancel-observed").exists() {
        assert!(Instant::now() < deadline);
        s.next_event(&mut p.store, Duration::from_millis(10))?;
    }
    Ok(())
}

#[test]
fn user_input_questions_use_native_receipts_and_question_ids() -> Result<()> {
    for accept in [true, false] {
        let mut p = Project::new("workflow");
        fs::write(p.root.path().join("workflow.json"),json!({"text":"done","native_commands":[["/usr/bin/true"]],
            "approval":{"method":"item/tool/requestUserInput","params":{"isBlocking":true,
                "questions":[{"id":"placement","header":"Placement","question":"Where?","isOther":true,
                    "options":[{"label":"Top","description":"First screen"}]}]}}
        }).to_string())?;
        let mut s = CodexAttempt::connect_native(&mut p.store, p.attempt.id, &p.discovery)?;
        s.start_turn(&mut p.store, "Ask where to place the video")?;
        let deadline = Instant::now() + Duration::from_secs(10);
        while s.pending_approval().is_none() {
            assert!(Instant::now() < deadline);
            s.next_event(&mut p.store, Duration::from_millis(10))?;
        }
        let request = s.pending_approval().unwrap().clone();
        assert_eq!(request.method, "item/tool/requestUserInput");
        assert!(s
            .answer_approval_content(
                &mut p.store,
                &request,
                ApprovalDecision::Approve,
                Some(&json!({"answers":{"stale-id":{"answers":["Top"]}}}))
            )
            .is_err());
        assert!(s.pending_approval().is_some());
        let content =
            accept.then(|| json!({"answers":{"placement":{"answers":["Below the schedule"]}}}));
        let decision = if accept {
            ApprovalDecision::Approve
        } else {
            ApprovalDecision::Decline
        };
        loop {
            match s.answer_approval_content(&mut p.store, &request, decision, content.as_ref()) {
                Ok(()) => break,
                Err(e) if e.is::<crate::providers::ApprovalPendingInput>() => {
                    s.next_event(&mut p.store, Duration::from_millis(10))?;
                }
                Err(e) => return Err(e),
            }
        }
        assert!(s
            .answer_approval_content(&mut p.store, &request, decision, content.as_ref())
            .is_err());
        // The record of the answer carries what the user sent, and nothing
        // for a skipped question.
        let sent = loop {
            assert!(Instant::now() < deadline);
            if let Some(CodexEvent::ApprovalResolved { answers, .. }) =
                s.next_event(&mut p.store, Duration::from_millis(10))?
            {
                break answers;
            }
        };
        assert_eq!(sent, content);
        completed(&mut s, &mut p.store);
        let answer: Value =
            serde_json::from_slice(&fs::read(p.root.path().join("native-approval-answer"))?)?;
        assert_eq!(
            answer["result"],
            content.unwrap_or_else(|| json!({"answers":{}}))
        );
        s.settle_native(&mut p.store)?;
        s.confirm_native_stop(
            &mut p.store,
            &AgentStop {
                scope: StopScope::OwnedProcesses,
                attempt_id: p.attempt.id,
                turn_id: s.state.turn_id.clone().unwrap(),
                external_writers_stopped: false,
                detail: "Fixture execution settled".into(),
            },
        )?;
        assert!(s.close(&mut p.store)?.confirmed());
    }
    Ok(())
}

#[test]
fn quota_saved_with_credit_evidence_still_reads() {
    let mut saved = serde_json::to_value(protocol::CodexQuota::default()).unwrap();
    saved["credits_available"] = true.into();
    saved["credits_observed_ms"] = 1.into();
    let quota: protocol::CodexQuota = serde_json::from_value(saved).unwrap();
    assert!(quota.observations.is_empty());
}

#[test]
fn codex_credit_balance_cannot_replace_included_usage() {
    let p = Project::new("");
    let at = super::now().unwrap();
    let raw = json!({"accountId":p.discovery.account,"ordinaryUsageAllowed":false,
        "rateLimits":{"limitId":"codex", "planType":"enterprise", "spendControlReached":false,
        "credits":{"hasCredits":true,"unlimited":false,"balance":"10"},
        "primary":{"usedPercent":10,"windowDurationMins":300,"resetsAt":at/1000+3600},
        "secondary":{"usedPercent":20,"windowDurationMins":10080,"resetsAt":at/1000+604800}}});
    let quota = protocol::quota(&p.discovery.account, &raw, at).unwrap();
    assert!(quota
        .authorize(&p.attempt.assignment, &p.policy, at)
        .is_err());
}

#[test]
fn credit_only_codex_denials_do_not_offer_continue_to_100() {
    let p = Project::new("");
    let at = super::now().unwrap();
    let raw = json!({"accountId":p.discovery.account,"ordinaryUsageAllowed":false,
        "rateLimits":{"limitId":"codex", "planType":"enterprise", "spendControlReached":false,
        "credits":{"hasCredits":true,"unlimited":false,"balance":"10"},
        "primary":{"usedPercent":90,"windowDurationMins":300,"resetsAt":at/1000+3600},
        "secondary":{"usedPercent":20,"windowDurationMins":10080,"resetsAt":at/1000+604800}}});
    let quota = protocol::quota(&p.discovery.account, &raw, at).unwrap();
    assert!(!quota
        .authorize(&p.attempt.assignment, &p.policy, at)
        .unwrap_err()
        .is::<QuotaLimitReached>());
}

#[test]
fn new_codex_periods_use_app_defaults_without_changing_policy() {
    let p = Project::new("normal");
    let at = super::now().unwrap();
    let raw = json!({"accountId":p.discovery.account,"ordinaryUsageAllowed":true,
        "rateLimits":{"limitId":"codex",
            "primary":{"usedPercent":7,"windowDurationMins":1440,"resetsAt":at/1000+3600},
            "secondary":{"usedPercent":9,"windowDurationMins":43200,"resetsAt":at/1000+604800}}});
    let quota = protocol::quota(&p.discovery.account, &raw, at).unwrap();
    quota
        .authorize(&p.attempt.assignment, &p.policy, at)
        .unwrap();
    assert!(!p.policy.has_unconfigured_quota(&quota.observations));
    assert!(quota
        .display_windows
        .as_ref()
        .unwrap()
        .iter()
        .any(|window| window.duration_minutes == Some(1440) && window.used_percent == Some(7.0)));
    let mut defaults = p.policy.clone();
    defaults.models[0].limits.clear();
    quota
        .authorize(&p.attempt.assignment, &defaults, at)
        .unwrap();
    assert!(quota.refresh_required(&p.attempt.assignment, &defaults, at + 60_001));
    assert!(quota
        .authorize(&p.attempt.assignment, &defaults, at + 60_001)
        .is_err());
    let mut capped = p.policy.clone();
    capped.models[0].limits.push(QuotaLimit {
        window: "1440m".into(),
        max_percent: 7.0,
        max_age_ms: 60_000,
        continue_until_reset: None,
    });
    assert!(
        quota
            .authorize(&p.attempt.assignment, &capped, at)
            .unwrap_err()
            .downcast_ref::<QuotaLimitReached>()
            .unwrap()
            .can_continue
    );
    let mut full = raw.clone();
    full["rateLimits"]["primary"]["usedPercent"] = json!(100);
    let full = protocol::quota(&p.discovery.account, &full, at).unwrap();
    let error = full
        .authorize(&p.attempt.assignment, &defaults, at)
        .unwrap_err();
    let limit = error.downcast_ref::<QuotaLimitReached>().unwrap();
    assert_eq!(limit.window, "1440m");
    assert!(!limit.can_continue);
    for change in [
        json!({"rateLimitReachedType":"rate_limit_reached"}),
        json!({"rateLimitReachedType":"workspace_owner_credits_depleted"}),
        json!({"spendControlReached":true}),
    ] {
        let mut blocked = raw.clone();
        blocked["rateLimits"]
            .as_object_mut()
            .unwrap()
            .extend(change.as_object().unwrap().clone());
        assert!(protocol::quota(&p.discovery.account, &blocked, at)
            .unwrap()
            .authorize(&p.attempt.assignment, &defaults, at)
            .is_err());
    }
    let mut empty = quota;
    empty.observations.clear();
    assert!(empty
        .authorize(&p.attempt.assignment, &defaults, at)
        .is_err());
    assert_eq!(p.policy.models[0].limits.len(), 2);
}

#[test]
fn new_codex_period_event_keeps_the_turn_running_without_metadata_reads() {
    let mut p = Project::new("hold");
    let mut session = p.connect();
    session
        .start_turn(&mut p.store, "Observe a new period")
        .unwrap();
    let reads = fs::read_to_string(p.root.path().join("quota-reads")).unwrap();
    let policy = session.policy.clone();
    let event = json!({"method":"account/rateLimits/updated","params":{"rateLimits":{
        "limitId":"codex","primary":{"usedPercent":7,"windowDurationMins":1440,
        "resetsAt":super::now().unwrap()/1000+3600},"secondary":null}}});
    session.handle(&mut p.store, event).unwrap();
    let stopped = p.store.attempt(p.attempt.id).unwrap().stop_requested;
    assert_eq!(session.policy, policy);
    assert_eq!(
        fs::read_to_string(p.root.path().join("quota-reads")).unwrap(),
        reads
    );
    session.interrupt(&mut p.store, Outcome::Cancelled).unwrap();
    finished(&mut session, &mut p.store);
    assert!(session.close(&mut p.store).unwrap().confirmed());
    assert_eq!(stopped, None);
}

#[test]
fn new_codex_period_denials_remain_blocked_and_record_their_reasons() {
    let log = crate::diagnostics::install_for_tests();
    for used in [7, 100] {
        let mut p = Project::new("hold");
        let mut session = p.connect();
        session
            .start_turn(&mut p.store, "Wait for a denial")
            .unwrap();
        let reset = super::now().unwrap() / 1000 + 3600;
        let mut bucket = json!({"limitId":"codex","rateLimitReachedType":"rate_limit_reached",
            "primary":{"usedPercent":used,"windowDurationMins":1440,"resetsAt":reset}});
        session
            .handle(
                &mut p.store,
                json!({"method":"account/rateLimits/updated",
            "params":{"rateLimits":bucket}}),
            )
            .unwrap();
        let error = p.store.quota_stop_error(p.attempt.id).unwrap().unwrap();
        assert_eq!(error.is::<QuotaLimitReached>(), used == 100);
        let message = if used == 100 {
            "1440m: quota limit reached"
        } else {
            "Codex provider quota is blocked"
        };
        assert!(error.to_string().contains(message));
        finished(&mut session, &mut p.store);
        assert!(session.close(&mut p.store).unwrap().confirmed());
        let mut reopened = Store::open(&p.store.path).unwrap();
        assert_eq!(
            reopened
                .quota_stop_error(p.attempt.id)
                .unwrap()
                .unwrap()
                .to_string(),
            error.to_string()
        );
        bucket["primary"]["usedPercent"] = json!(1);
        bucket["rateLimitReachedType"] = Value::Null;
        let fresh = crate::codex::codex_attempt::read_quota_snapshot(
            &mut reopened,
            &p.discovery.account,
            &json!({"accountId":p.discovery.account,
                "ordinaryUsageAllowed":true,"rateLimits":bucket}),
            Some("pro"),
        )
        .unwrap();
        assert!(fresh
            .authorize(&p.attempt.assignment, &p.policy, super::now().unwrap())
            .is_err());
        crate::diagnostics::flush(Duration::from_secs(2));
        assert!(fs::read_to_string(log).unwrap().contains(message));
    }
}

#[test]
fn captured_accounts_are_classified_by_their_fields() {
    use crate::providers::compatibility::FailureCause;
    use crate::providers::Refusal;
    let output: Value =
        serde_json::from_str(include_str!("../../tests/cli_contracts/output.json")).unwrap();
    for (name, expected) in [
        ("signed-out", FailureCause::SignedOut),
        ("api-key", FailureCause::Refused(Refusal::SignInMethod)),
    ] {
        let answer = &output["codex"]["accounts"][name]["account/read"]["result"];
        let error = protocol::account(answer).unwrap_err();
        assert_eq!(FailureCause::of(&error), expected, "{name}");
    }
}

#[test]
fn state_saved_with_deferred_turns_still_reads() -> Result<()> {
    let mut p = Project::new("");
    let mut session = p.connect();
    let mut saved = serde_json::to_value(session.state())?;
    saved["deferred_turns"] = json!(["earlier-turn"]);
    let state: crate::codex::CodexState = serde_json::from_value(saved)?;
    assert_eq!(state.attempt_id, p.attempt.id);
    session.abort(&mut p.store, Outcome::Cancelled)?;
    Ok(())
}

fn spent_codex_window(resets_ms: i64, observed_ms: i64) -> crate::policy::QuotaObservation {
    crate::policy::QuotaObservation {
        bucket: crate::policy::Bucket {
            provider: "openai".into(),
            account: "a".into(),
            product: "codex".into(),
            window: "300m".into(),
        },
        used_percent: 100.0,
        observed_ms,
        resets_ms,
        window_not_started: false,
    }
}

#[test]
fn a_read_that_reports_the_window_spent_is_the_newer_observation() {
    let at = 1_000_000;
    let rejected = protocol::CodexQuota {
        observations: vec![spent_codex_window(at + 3_600_000, at)],
        ordinary_usage_allowed: Some(true),
        blocked_products: vec!["codex".into()],
        exhausted_products: vec!["codex".into()],
        rejection_expires_ms: Some(at + 3_600_000),
        ..Default::default()
    };
    let read = protocol::CodexQuota {
        observations: vec![spent_codex_window(at + 3_600_500, at + 10)],
        ordinary_usage_allowed: Some(true),
        ..Default::default()
    };
    let merged = read.merge(Some(rejected), at + 10);
    assert_eq!(
        merged.observations,
        [spent_codex_window(at + 3_600_500, at + 10)]
    );
    assert_eq!(merged.blocked_products, ["codex"]);
    assert_eq!(merged.rejection_expires_ms, Some(at + 3_600_000));
}

#[test]
fn codex_rereads_usage_only_when_admission_asks_for_it() {
    let p = Project::new("normal");
    let at = super::now().unwrap();
    let raw = json!({"accountId":p.discovery.account,"ordinaryUsageAllowed":true,
        "rateLimits":{"limitId":"codex",
            "primary":{"usedPercent":7,"windowDurationMins":300,"resetsAt":at/1000+3600},
            "secondary":{"usedPercent":9,"windowDurationMins":10080,"resetsAt":at/1000+604800}}});
    let quota = protocol::quota(&p.discovery.account, &raw, at).unwrap();
    let (assignment, policy) = (&p.attempt.assignment, &p.policy);
    assert!(!quota.refresh_required(assignment, policy, at));
    assert!(quota.refresh_required(assignment, policy, at + 3_600_001));
    // Without any observation, admission asks for a read.
    let unread = protocol::CodexQuota {
        observations: Vec::new(),
        ..quota.clone()
    };
    assert!(unread.refresh_required(assignment, policy, at));
    // A refusal that a new read cannot change does not start one, even when
    // the observations are old.
    let stale = at + 3_600_001;
    let denied = protocol::CodexQuota {
        ordinary_usage_allowed: Some(false),
        ..quota.clone()
    };
    assert!(!denied.refresh_required(assignment, policy, stale));
    let mut fast = assignment.clone();
    fast.selection.as_mut().unwrap().preferences.speed = Speed::Fast;
    assert!(!quota.refresh_required(&fast, policy, stale));
    let mut unmapped = quota;
    let mut other = unmapped.observations[0].clone();
    other.bucket.product = "codex_other".into();
    unmapped.observations.push(other);
    assert!(!unmapped.refresh_required(assignment, policy, stale));
}
