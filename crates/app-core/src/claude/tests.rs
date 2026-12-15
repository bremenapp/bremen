use super::*;
use crate::Assignment;
use crate::Billing;
use crate::CostBasis;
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
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tempfile::TempDir;

static SERVER: std::sync::LazyLock<String> =
    std::sync::LazyLock::new(|| crate::test_support::Provider::Claude.fixture_script());
fn install(root: &std::path::Path, exe: &std::path::Path, script: &str) -> Result<()> {
    crate::test_support::fixture_cache::script(exe, script)?;
    fs::write(
        root.join("quota-epoch"),
        std::time::UNIX_EPOCH.elapsed()?.as_secs().to_string(),
    )?;
    Ok(())
}
fn fixture_discovery(
    store: &mut Store,
    executable: &Path,
    workspace: &Path,
) -> Result<ClaudeDiscovery> {
    ClaudeDiscovery::read_with_profile(
        store,
        executable,
        workspace,
        executable.parent(),
        &mut |_| {},
    )
}
struct Project {
    root: TempDir,
    store: Store,
    task: Task,
    attempt: Attempt,
    discovery: ClaudeDiscovery,
    policy: Policy,
}
impl Project {
    fn new() -> Self {
        Self::with_effort("low")
    }
    fn with_effort(effort: &str) -> Self {
        Self::with_access(effort, true)
    }
    fn with_access(effort: &str, writes_workspace: bool) -> Self {
        Self::with_speed(effort, writes_workspace, Speed::Standard, "")
    }
    fn with_speed(
        effort: impl Into<Effort>,
        writes_workspace: bool,
        speed: Speed,
        mode: &str,
    ) -> Self {
        Self::with_options(effort, writes_workspace, speed, mode, None)
    }
    fn with_options(
        effort: impl Into<Effort>,
        writes_workspace: bool,
        speed: Speed,
        mode: &str,
        task_lead: Option<bool>,
    ) -> Self {
        let effort = effort.into();
        let root = tempfile::tempdir().unwrap();
        let exe = root.path().join("claude");
        install(root.path(), &exe, &SERVER).unwrap();
        fs::write(root.path().join("mode"), mode).unwrap();
        if mode == "model-defined" {
            fs::write(root.path().join("model-defined"), "").unwrap();
        }
        let workspace = root.path().join("workspace");
        fs::create_dir(&workspace).unwrap();
        let mut store = Store::open(&root.path().join("tasks.sqlite")).unwrap();
        let discovery = ClaudeDiscovery::read_with_profile(
            &mut store,
            &exe,
            &workspace,
            Some(root.path()),
            &mut |_| {},
        )
        .unwrap();
        let model = ModelId {
            provider: "anthropic".into(),
            account: discovery.account.clone(),
            product: "claude-code".into(),
            model: "fixture-model".into(),
        };
        let crew = store.default_crew().unwrap();
        let mut config = crew.config;
        for role in &mut config.roles {
            role.execution.speed = Some(speed);
            if task_lead.is_some() {
                role.definition = None;
                role.execution.model = Some(crate::Preference::Fixed(model.clone()));
                role.execution.effort = Some(crate::Preference::Fixed(effort.clone()));
            }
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
        let task = store.create_task("fixture", &workspace).unwrap();
        let policy = Policy {
            revision: "fixture".into(),
            models: vec![ModelPolicy {
                model: model.clone(),
                allow_workspace_write: true,
                limits: ["300m", "10080m"]
                    .into_iter()
                    .map(|window| QuotaLimit {
                        continue_until_reset: None,
                        window: window.into(),
                        max_percent: 80.,
                        max_age_ms: 60_000,
                    })
                    .collect(),
            }],
        };
        let role = if let Some(chat) = task_lead {
            let role = store
                .task_crew_revision(task.id)
                .unwrap()
                .config
                .orchestrator
                .unwrap();
            store
                .start_workflow(
                    task.id,
                    crate::orchestration::ModelRequest {
                        role: role.clone(),
                        function: None,
                        model: model.clone(),
                        effort: effort.clone(),
                        speed,
                        purpose: crate::Purpose::Work,
                        instructions: "Inspect the task".into(),
                        reason: "fixture".into(),
                    },
                )
                .unwrap();
            if chat {
                store.db.execute(
                    "INSERT INTO task_details(task_id,chat) VALUES(?1,1) ON CONFLICT(task_id) DO UPDATE SET chat=1",
                    [task.id],
                ).unwrap();
            }
            role
        } else {
            "implementation".into()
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
                        effort,
                        reason: "fixture execution selection".into(),
                    }),
                    role,
                    crew: None,
                    billing: Billing::Subscription,
                    writes_workspace,
                },
                &policy,
                &discovery.quota.observations,
                "fixture",
            )
            .unwrap();
        Self {
            root,
            store,
            task,
            attempt,
            discovery,
            policy,
        }
    }
    fn mode(&self, s: &str) {
        fs::write(self.root.path().join("mode"), s).unwrap();
    }
    fn connect(&mut self) -> ClaudeAttempt {
        ClaudeAttempt::connect_native(&mut self.store, self.attempt.id, &self.discovery).unwrap()
    }
}
fn completed(s: &mut ClaudeAttempt, store: &mut Store) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while s.state.turn_status == Some(TurnStatus::Running) {
        assert!(Instant::now() < deadline);
        if let Some(ClaudeEvent::Approval(request)) =
            s.next_event(store, Duration::from_millis(20)).unwrap()
        {
            if let Err(error) = s.answer_approval(store, &request, ApprovalDecision::Approve) {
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
/// process group; cases that leave tools, children or foreign activity behind
/// fail to settle and stay blocked.
fn finished(s: &mut ClaudeAttempt, store: &mut Store) {
    completed(s, store);
    if s.settle_native(store).is_err() {
        return;
    }
    let receipt = AgentStop {
        scope: crate::StopScope::AllWriters,
        attempt_id: s.state.attempt_id,
        turn_id: s.state.turn_id.clone().unwrap(),
        external_writers_stopped: true,
        detail: "the fixture peer starts no external writers".into(),
    };
    if s.confirm_native_stop(store, &receipt).is_ok() {
        let seq = store.attempt(s.state.attempt_id).unwrap().last_seq + 1;
        store
            .save_checkpoint(s.state.attempt_id, seq, Progress::default())
            .unwrap();
    }
}

#[test]
fn metadata_probe_skips_system_events_before_the_initialize_reply() -> Result<()> {
    // A logged-in CLI asks its UI to redraw before answering initialize.
    let root = tempfile::tempdir()?;
    let exe = root.path().join("claude");
    let script = SERVER.replace(
        "for line in sys.stdin:",
        "send({'type':'system','subtype':'status','status':None,'session_id':'fixture-ui'})\nfor line in sys.stdin:",
    );
    assert!(SERVER.contains("'subtype':'ui_invalidate'"));
    install(root.path(), &exe, &script)?;
    fs::write(root.path().join("mode"), "")?;
    let mut store = Store::open(&root.path().join("tasks.sqlite"))?;
    let discovery = fixture_discovery(&mut store, &exe, root.path())?;
    assert_eq!(
        discovery.account_email.as_deref(),
        Some("test@example.invalid")
    );
    Ok(())
}

#[test]
fn captured_accounts_are_classified_by_their_fields() {
    use crate::providers::compatibility::FailureCause;
    use crate::providers::Refusal;
    let output: Value =
        serde_json::from_str(include_str!("../../tests/cli_contracts/output.json")).unwrap();
    let cause = |result: Result<()>| FailureCause::of(&result.unwrap_err());
    for (name, account) in [
        ("signed-out", FailureCause::SignedOut),
        ("api-key", FailureCause::Refused(Refusal::SignInMethod)),
        ("bedrock", FailureCause::Refused(Refusal::SignInMethod)),
    ] {
        let captured = &output["claude"]["accounts"][name];
        assert_eq!(
            cause(protocol::account(captured).map(drop)),
            account,
            "{name}"
        );
        // None of these sign-ins carries subscription limits.
        assert_eq!(
            cause(protocol::rate_limits_available(&captured["usage"])),
            FailureCause::Refused(Refusal::SignInMethod),
            "{name}"
        );
    }
    // Not captured: these need real accounts. The names are the ones the
    // tested binary maps from its plan types.
    for plan in ["Claude Team", "Claude Enterprise", "Claude API"] {
        let account = json!({"account":{
            "email":"test@example.invalid", "organization":"fixture-org",
            "subscriptionType":plan, "apiProvider":"firstParty", "tokenSource":"claude.ai"
        }});
        assert_eq!(
            cause(protocol::account(&account).map(drop)),
            FailureCause::Refused(Refusal::Plan),
            "{plan}"
        );
    }
    // An answer without the field is not a refusal; the version may explain it.
    assert_eq!(
        cause(protocol::rate_limits_available(&json!({}))),
        FailureCause::Unverified
    );
}

#[test]
fn discovery_metadata_process_confirms_child_cleanup_on_success_and_failure() -> Result<()> {
    let root = tempfile::tempdir()?;
    let exe = root.path().join("claude");
    let script = SERVER.replace(
        "for line in sys.stdin:",
        "import subprocess\nchild = subprocess.Popen(['/bin/sleep', '60'], stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)\n(root/'metadata-child.pid').write_text(str(child.pid))\nif mode() == 'probe-fails': sys.exit(1)\nfor line in sys.stdin:",
    );
    install(root.path(), &exe, &script)?;
    let mut store = Store::open(&root.path().join("tasks.sqlite"))?;
    for mode in ["", "probe-fails"] {
        fs::write(root.path().join("mode"), mode)?;
        let result = fixture_discovery(&mut store, &exe, root.path());
        let pid: i32 = fs::read_to_string(root.path().join("metadata-child.pid"))?.parse()?;
        let deadline = Instant::now() + Duration::from_secs(2);
        // SAFETY: Signal 0 only probes the PID reported by this test fixture; no pointers are passed.
        while unsafe { libc::kill(pid, 0) } == 0 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        // SAFETY: Signal 0 probes the fixture child without delivering a signal.
        let gone = unsafe { libc::kill(pid, 0) } == -1
            && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH);
        if !gone {
            // SAFETY: This PID belongs to the fixture child being cleaned up; kill takes only scalar arguments.
            unsafe { libc::kill(pid, libc::SIGKILL) };
        }
        assert!(gone, "metadata probe left child {pid} running");
        assert_eq!(result.is_ok(), mode.is_empty(), "{result:?}");
    }
    Ok(())
}

#[test]
fn persisted_effort_is_applied_and_provider_setting_drift_is_rejected() {
    let launch = crate::claude::claude_attempt::command(
        Path::new("/fixture/claude"),
        Some(("fixture-model", Some("high"))),
        None,
    )
    .unwrap();
    assert!(launch
        .args
        .windows(2)
        .any(|args| args == ["--thinking-display", "summarized"]));
    let mut p = Project::with_effort("high");
    assert_eq!(
        p.discovery.capabilities()[0].effort,
        EffortSupport::Levels(vec!["low".into(), "high".into()])
    );
    let mut reopened = Store::open(&p.store.path).unwrap();
    let mut session =
        ClaudeAttempt::connect_native(&mut reopened, p.attempt.id, &p.discovery).unwrap();
    assert_eq!(
        fs::read_to_string(p.root.path().join("launch-effort")).unwrap(),
        "high"
    );
    session
        .start_turn(&mut reopened, "use the saved execution selection")
        .unwrap();
    finished(&mut session, &mut reopened);
    assert!(session.close(&mut reopened).unwrap().confirmed());
    assert_eq!(
        reopened.report(p.task.id).unwrap().attempts[0]
            .attempt
            .assignment
            .selection,
        p.attempt.assignment.selection
    );
    p = Project::with_effort("high");
    p.mode("effort-drift");
    assert!(ClaudeAttempt::connect_native(&mut p.store, p.attempt.id, &p.discovery).is_err());
    assert!(!p.root.path().join("submitted").exists());
    p = Project::with_effort("unsupported");
    assert!(ClaudeAttempt::connect_native(&mut p.store, p.attempt.id, &p.discovery).is_err());
    assert!(p.store.process(p.attempt.id).unwrap().is_none());
}

#[test]
fn model_defined_effort_requires_consistent_native_metadata() {
    for metadata in [
        json!({}),
        json!({"supportsEffort":false}),
        json!({"supportsEffort":false,"supportedEffortLevels":[]}),
    ] {
        let mut model = metadata;
        model["value"] = "haiku".into();
        model["resolvedModel"] = "claude-haiku-4-5-20251001".into();
        assert!(protocol::models(&json!({"models":[model]})).unwrap()[0]
            .efforts
            .is_empty());
    }
    for metadata in [
        json!({"supportsEffort":true}),
        json!({"supportsEffort":true,"supportedEffortLevels":[]}),
        json!({"supportedEffortLevels":[]}),
        json!({"supportedEffortLevels":null}),
        json!({"supportedEffortLevels":"high"}),
        json!({"supportedEffortLevels":["high","high"]}),
        json!({"supportedEffortLevels":[""]}),
        json!({"supportsEffort":false,"supportedEffortLevels":["high"]}),
    ] {
        let mut model = metadata;
        model["value"] = "test".into();
        model["resolvedModel"] = "test-model".into();
        assert!(protocol::models(&json!({"models":[model]})).is_err());
    }
    for (effort, mode) in [
        (Effort::Level("low".into()), "model-defined"),
        (Effort::ModelDefined, ""),
    ] {
        let mut p = Project::with_speed(effort, true, Speed::Standard, mode);
        assert!(ClaudeAttempt::connect_native(&mut p.store, p.attempt.id, &p.discovery).is_err());
        assert!(p.store.process(p.attempt.id).unwrap().is_none());
    }
    for drift in ["applied", "catalog"] {
        let mut p =
            Project::with_speed(Effort::ModelDefined, true, Speed::Standard, "model-defined");
        if drift == "applied" {
            p.mode("effort-drift");
        } else {
            fs::remove_file(p.root.path().join("model-defined")).unwrap();
        }
        assert!(ClaudeAttempt::connect_native(&mut p.store, p.attempt.id, &p.discovery).is_err());
        assert!(!p.root.path().join("submitted").exists());
    }
}

#[test]
fn sequential_turns_share_process_and_persist_owned_files_and_cumulative_usage() {
    let mut p = Project::new();
    let mut s = p.connect();
    let pid = s.running.as_ref().unwrap().record().leader.clone();
    for _ in 0..2 {
        s.start_turn(&mut p.store, "/text stays a prompt").unwrap();
        finished(&mut s, &mut p.store);
        assert!(s.first_turn_start.is_none());
        s.events.clear();
    }
    assert_eq!(s.running.as_ref().unwrap().record().leader, pid);
    assert!(s.close(&mut p.store).unwrap().confirmed());
    assert_eq!(
        fs::read_to_string(p.task.workspace.join("result.txt")).unwrap(),
        "2"
    );
    let r = p.store.report(p.task.id).unwrap();
    assert_eq!(r.tokens[0].tokens.input_tokens, Some(120));
    assert_eq!(r.tokens[0].tokens.output_tokens, Some(10));
    assert!(!r.tokens[0].tokens.incomplete);
    assert_eq!(r.task.state, TaskState::Waiting);
    assert_eq!(
        r.attempts[0].usage[0].cost.as_ref().unwrap().basis,
        CostBasis::Estimated
    );
    let msg: Value =
        serde_json::from_slice(&fs::read(p.root.path().join("submitted")).unwrap()).unwrap();
    assert_eq!(msg["client_composed"], true);
    let reopened = Store::open(&p.store.path).unwrap();
    assert_eq!(
        ClaudeAttempt::saved(&reopened, p.attempt.id)
            .unwrap()
            .unwrap()
            .turns_started,
        2
    );
    assert!(p
        .store
        .agent_tools(p.task.id, 0, 10)
        .unwrap()
        .iter()
        .any(|run| matches!(run.tool, AgentTool::FileChange { .. })));
}
#[test]
fn a_first_turn_without_init_ends_as_an_unresponsive_cli() {
    let mut p = Project::new();
    let mut s = p.connect();
    p.mode("turn-start-stall");
    // Give version discovery and the handshake their normal deadlines.
    // Only the first turn is meant to stall.
    crate::shorten_deadlines();
    let start_wait = super::claude_attempt::first_turn_wait();
    s.start_turn(&mut p.store, "start").unwrap();
    let sent = Instant::now();
    let error = loop {
        match s.next_event(&mut p.store, Duration::from_millis(200)) {
            Ok(_) => assert!(sent.elapsed() < start_wait * 2),
            Err(error) => break error,
        }
    };
    assert!(sent.elapsed() >= start_wait);
    assert!(crate::LeadStopReason::retryable_error(&error), "{error:#}");
    assert_eq!(
        crate::LeadStopReason::from_error(&error),
        crate::LeadStopReason::Unresponsive
    );
    assert_eq!(
        fs::read_to_string(p.root.path().join("stalled-starts"))
            .unwrap()
            .lines()
            .count(),
        1
    );
    assert!(s.abort(&mut p.store, Outcome::Failed).is_ok());
}
#[test]
fn a_first_turn_cancelled_before_it_starts_is_not_unresponsive() {
    let mut p = Project::new();
    let mut s = p.connect();
    p.mode("turn-start-cancelled");
    s.start_turn(&mut p.store, "start").unwrap();
    s.interrupt(&mut p.store, Outcome::Cancelled).unwrap();
    let end = Instant::now() + Duration::from_secs(5);
    while s.state.turn_status == Some(TurnStatus::Running) {
        assert!(Instant::now() < end);
        s.next_event(&mut p.store, Duration::from_millis(50))
            .unwrap();
    }
    assert_eq!(s.state.turn_status, Some(TurnStatus::Interrupted));
    // The CLI never reports init for this turn, so its start limit must not
    // later read as an unresponsive CLI.
    assert!(s.first_turn_start.is_none());
    assert!(!s.state.protocol_failed);
}

#[test]
fn cancellation_is_saved_before_interrupt_and_denies_late_writes() {
    for mode in ["hold", "cancel-file", "queued-cancel"] {
        let mut p = Project::new();
        let mut s = p.connect();
        p.mode(mode);
        s.start_turn(&mut p.store, "write").unwrap();
        s.interrupt(&mut p.store, Outcome::Cancelled).unwrap();
        finished(&mut s, &mut p.store);
        assert!(s.close(&mut p.store).unwrap().confirmed());
        assert!(!p.task.workspace.join("result.txt").exists());
        assert_eq!(
            fs::read_to_string(p.root.path().join("stop-before-interrupt")).unwrap(),
            "True"
        );
        let r = p.store.report(p.task.id).unwrap();
        assert_eq!(r.task.state, TaskState::Interrupted);
        assert!(r.tokens[0].tokens.incomplete);
    }
}
#[test]
// The event stops the turn at the cap; the next connection's read is the
// usage then, not a high-water mark of the event.
fn quota_events_stop_the_turn_and_the_next_read_is_the_usage() {
    let mut p = Project::new();
    let mut s = p.connect();
    p.mode("limited");
    s.start_turn(&mut p.store, "start").unwrap();
    finished(&mut s, &mut p.store);
    assert_eq!(
        p.store.attempt(p.attempt.id).unwrap().stop_requested,
        Some(Outcome::Fallback)
    );
    assert!(s.close(&mut p.store).unwrap().confirmed());
    p.mode("");
    let mut reopened = Store::open(&p.store.path).unwrap();
    let d = fixture_discovery(&mut reopened, &p.discovery.executable, &p.task.workspace).unwrap();
    assert_eq!(d.quota.observations[0].used_percent, 10.);
    d.quota
        .authorize(&p.attempt.assignment, &p.policy, super::now().unwrap())
        .unwrap();
}
#[test]
fn rejected_observations_are_durable_and_never_submit_a_turn() {
    for mode in ["paid", "high", "scoped"] {
        let mut p = Project::new();
        let mut s = p.connect();
        p.mode(mode);
        assert!(s.start_turn(&mut p.store, "blocked").is_err());
        assert!(!p.root.path().join("submitted").exists());
        let r = Store::open(&p.store.path).unwrap();
        let saved = ClaudeAttempt::saved(&r, p.attempt.id).unwrap().unwrap();
        assert!(saved
            .quota
            .authorize(&p.attempt.assignment, &p.policy, super::now().unwrap())
            .is_err());
        s.abort(&mut p.store, Outcome::Failed).unwrap();
    }
}
#[test]
fn unsupported_auth_versions_and_account_changes_block_calls() {
    for mode in ["apikey", "old", "wrong-account"] {
        let mut p = Project::new();
        p.mode(mode);
        assert!(
            ClaudeAttempt::connect_native(&mut p.store, p.attempt.id, &p.discovery).is_err(),
            "{mode}"
        );
        assert!(!p.root.path().join("submitted").exists());
    }
}
#[test]
fn unsafe_foreign_tools_keep_the_lease_after_local_shutdown() {
    let mut p = Project::new();
    let mut s = p.connect();
    p.mode("unsafe");
    s.start_turn(&mut p.store, "start").unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        assert!(Instant::now() < deadline);
        if s.next_event(&mut p.store, Duration::from_millis(20))
            .is_err()
        {
            break;
        }
    }
    assert!(!s.abort(&mut p.store, Outcome::Failed).unwrap().confirmed());
    assert_eq!(p.store.task(p.task.id).unwrap().state, TaskState::Blocked);
}
#[test]
fn invalid_and_excessive_streams_do_not_release_ownership() {
    for mode in ["broken", "oversized"] {
        let mut p = Project::new();
        let mut s = p.connect();
        p.mode(mode);
        s.start_turn(&mut p.store, "start").unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            assert!(Instant::now() < deadline);
            if s.next_event(&mut p.store, Duration::from_millis(50))
                .is_err()
            {
                break;
            }
        }
        assert!(!s.abort(&mut p.store, Outcome::Failed).unwrap().confirmed());
        assert_eq!(p.store.task(p.task.id).unwrap().state, TaskState::Blocked);
    }
}
#[test]
fn missing_last_usage_stays_incomplete_and_stderr_is_drained() {
    let mut p = Project::new();
    p.mode("stderr");
    let mut s = p.connect();
    s.start_turn(&mut p.store, "first").unwrap();
    finished(&mut s, &mut p.store);
    s.events.clear();
    p.mode("no-usage");
    s.start_turn(&mut p.store, "second").unwrap();
    finished(&mut s, &mut p.store);
    assert!(s.close(&mut p.store).unwrap().confirmed());
    let r = p.store.report(p.task.id).unwrap();
    assert_eq!(r.tokens[0].tokens.input_tokens, Some(60));
    assert!(r.tokens[0].tokens.incomplete);
}
#[test]
fn cancellation_during_refresh_prevents_submission() {
    let mut p = Project::new();
    let mut s = p.connect();
    p.mode("cancel-race");
    let db = p.store.path.clone();
    let root = p.root.path().to_path_buf();
    let id = p.attempt.id;
    let thread = std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !root.join("quota-ready").exists() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(2));
        }
        Store::open(&db)
            .unwrap()
            .request_stop(id, Outcome::Cancelled)
            .unwrap();
        fs::write(root.join("quota-release"), "").unwrap();
    });
    assert!(s.start_turn(&mut p.store, "must not submit").is_err());
    thread.join().unwrap();
    assert!(!p.root.path().join("submitted").exists());
    let stop = s.abort(&mut p.store, Outcome::Cancelled).unwrap();
    assert!(stop.confirmed());
    assert_eq!(stop.scope, StopScope::OwnedProcesses);
    assert!(!stop.external_writers_stopped);
    assert!(stop.detail.contains("No user input was submitted"));
    assert_eq!(
        p.store.task(p.task.id).unwrap().state,
        TaskState::Interrupted
    );
    assert_eq!(
        p.store.attempt(id).unwrap().stop_requested,
        Some(Outcome::Cancelled)
    );
}
#[test]
fn missing_extra_usage_preserves_billing_evidence() {
    let mut p = Project::new();
    let mut s = p.connect();
    p.mode("missing-extra");
    let old = super::now().unwrap() - 60_134;
    s.state.quota.overage.as_mut().unwrap().observed_ms = old;
    p.store
        .merge_provider_snapshot("anthropic", &s.state.account, |_| Ok(s.state.quota.clone()))
        .unwrap();
    s.refresh(&mut p.store).unwrap();
    assert_eq!(s.state.quota.overage.as_ref().unwrap().observed_ms, old);
    assert_eq!(s.state.quota.credits_enabled, Some(false));
    s.state
        .quota
        .authorize(&p.attempt.assignment, &p.policy, super::now().unwrap())
        .unwrap();
    s.abort(&mut p.store, Outcome::Failed).unwrap();
}

#[test]
fn subscription_rate_update_preserves_but_does_not_refresh_overage_evidence() {
    let p = Project::new();
    let old = p.discovery.quota.clone();
    let at = old.overage.as_ref().unwrap().observed_ms;
    let mut windows = serde_json::Map::new();
    for o in &old.observations {
        let name = if o.bucket.window == "300m" {
            "five_hour"
        } else {
            "seven_day"
        };
        windows.insert(
            name.into(),
            json!({"utilization":o.used_percent / 100.0,"resetsAt":o.resets_ms / 1000}),
        );
    }
    let update = json!({"status":"allowed_warning","rateLimitType":"seven_day","isUsingOverage":false,"unifiedWindows":windows});
    let parsed = protocol::rate_event(&p.discovery.account, &update, at + 1).unwrap();
    assert!(parsed.overage.is_none());
    assert!(parsed
        .authorize(&p.attempt.assignment, &p.policy, at + 1)
        .is_err());
    let merged = parsed.merge(Some(old.clone()), at + 1);
    assert_eq!(merged.overage.as_ref().unwrap().observed_ms, at);
    merged
        .authorize(&p.attempt.assignment, &p.policy, at + 1)
        .unwrap();
    let expired = protocol::rate_event(&p.discovery.account, &update, at + 60_001)
        .unwrap()
        .merge(Some(old.clone()), at + 60_001);
    expired
        .authorize(&p.attempt.assignment, &p.policy, at + 60_001)
        .unwrap();
    assert!(!expired.refresh_required(&p.attempt.assignment, &p.policy, at + 60_001));
    let mut sparse = update.clone();
    sparse["isUsingOverage"] = Value::Null;
    let sparse = protocol::rate_event(&p.discovery.account, &sparse, at + 60_001)
        .unwrap()
        .merge(Some(old.clone()), at + 60_001);
    sparse
        .authorize(&p.attempt.assignment, &p.policy, at + 60_001)
        .unwrap();
    for change in [
        json!({"isUsingOverage":true}),
        json!({"overageInUse":true}),
        json!({"overageStatus":"allowed"}),
        json!({"overageStatus":"rejected","overageDisabledReason":"out_of_credits"}),
    ] {
        let mut rejected = update.clone();
        rejected
            .as_object_mut()
            .unwrap()
            .extend(change.as_object().unwrap().clone());
        let q = protocol::rate_event(&p.discovery.account, &rejected, at + 1)
            .unwrap()
            .merge(Some(old.clone()), at + 1);
        assert!(q
            .authorize(&p.attempt.assignment, &p.policy, at + 1)
            .is_err());
    }
}

#[test]
fn provider_exhaustion_is_a_limit_question_only_with_complete_safe_evidence() {
    let p = Project::new();
    let at = super::now().unwrap();
    let raw = json!({"status":"rejected","rateLimitType":"five_hour",
        "isUsingOverage":false,"overageStatus":"rejected","overageDisabledReason":"org_level_disabled",
        "unifiedWindows":{"five_hour":{"utilization":1.0,"resetsAt":at/1000+3600},
        "seven_day":{"utilization":0.2,"resetsAt":at/1000+604800}}});
    let quota = protocol::rate_event(&p.discovery.account, &raw, at).unwrap();
    let check = |quota: &ClaudeQuota| {
        quota
            .authorize(&p.attempt.assignment, &p.policy, at)
            .unwrap_err()
    };
    let error = check(&quota);
    let limit = error.downcast_ref::<QuotaLimitReached>().unwrap();
    assert_eq!(limit.window, "300m");
    assert!(!limit.can_continue);
    let restored: ClaudeQuota =
        serde_json::from_value(serde_json::to_value(&quota).unwrap()).unwrap();
    assert!(check(&restored).is::<QuotaLimitReached>());
    for (path, value) in [
        ("/status", json!("unknown")),
        ("/rateLimitType", json!("seven_day_opus")),
        ("/isUsingOverage", json!(true)),
        ("/overageDisabledReason", json!("out_of_credits")),
        ("/unifiedWindows/five_hour/resetsAt", json!(at / 1000 - 1)),
        ("/unifiedWindows/seven_day/resetsAt", json!(at / 1000 - 1)),
    ] {
        let mut rejected = raw.clone();
        *rejected.pointer_mut(path).unwrap() = value;
        let rejected = protocol::rate_event(&p.discovery.account, &rejected, at).unwrap();
        assert!(!check(&rejected).is::<QuotaLimitReached>(), "{path}");
    }
    // A rejection names the window it spent, whatever its last utilization.
    let mut short = raw.clone();
    short["unifiedWindows"]["five_hour"]["utilization"] = json!(0.95);
    let short = protocol::rate_event(&p.discovery.account, &short, at).unwrap();
    assert_eq!(
        check(&short)
            .downcast_ref::<QuotaLimitReached>()
            .unwrap()
            .window,
        "300m"
    );
    let mut unknown_reset = raw.clone();
    unknown_reset["unifiedWindows"]["five_hour"]["resetsAt"] = Value::Null;
    assert!(protocol::rate_event(&p.discovery.account, &unknown_reset, at).is_err());
    let mut historical = serde_json::to_value(&quota).unwrap();
    historical
        .as_object_mut()
        .unwrap()
        .remove("exhaustion_only");
    let historical: ClaudeQuota = serde_json::from_value(historical).unwrap();
    assert!(!check(&historical).is::<QuotaLimitReached>());
    // A later rejection with a moved reset is that window's limit, not an anomaly.
    let mut shifted = raw;
    shifted["unifiedWindows"]["five_hour"]["resetsAt"] = json!(at / 1000 + 3602);
    let shifted = protocol::rate_event(&p.discovery.account, &shifted, at)
        .unwrap()
        .merge(Some(quota), at);
    let limit = check(&shifted);
    assert_eq!(
        limit.downcast_ref::<QuotaLimitReached>().unwrap().resets_ms,
        (at / 1000 + 3602) * 1000
    );
}

#[test]
fn exhausted_window_reset_recovers_without_waiting_for_other_windows() {
    let mut p = Project::new();
    let at = super::now().unwrap();
    let short_reset = (at / 1000 + 3600) * 1000;
    let weekly_reset = (at / 1000 + 604800) * 1000;
    let raw = json!({"status":"rejected","rateLimitType":"five_hour",
        "isUsingOverage":false,"overageStatus":"rejected","overageDisabledReason":"org_level_disabled",
        "unifiedWindows":{"five_hour":{"utilization":1.0,"resetsAt":short_reset/1000},
        "seven_day":{"utilization":0.2,"resetsAt":weekly_reset/1000}}});
    let blocked = protocol::rate_event(&p.discovery.account, &raw, at)
        .unwrap()
        .merge(None, at);
    assert_eq!(blocked.rejection_expires_ms, Some(short_reset));
    // A rejection holds until the window it names resets. An unclear status or
    // limit blocks only the read that carried it; nothing anchors it to a week.
    for (path, value, expiry) in [
        (
            "/unifiedWindows/five_hour/utilization",
            json!(0.95),
            Some(short_reset),
        ),
        ("/status", json!("unknown"), None),
        ("/rateLimitType", json!("seven_day_opus"), Some(short_reset)),
        (
            "/overageDisabledReason",
            json!("out_of_credits"),
            Some(short_reset),
        ),
    ] {
        let mut event = raw.clone();
        *event.pointer_mut(path).unwrap() = value;
        let event = protocol::rate_event(&p.discovery.account, &event, at)
            .unwrap()
            .merge(None, at);
        assert!(event.blocked, "{path}");
        assert_eq!(event.rejection_expires_ms, expiry, "{path}");
    }
    let mut sparse = raw.clone();
    sparse.as_object_mut().unwrap().remove("overageStatus");
    sparse
        .as_object_mut()
        .unwrap()
        .remove("overageDisabledReason");
    let sparse = protocol::rate_event(&p.discovery.account, &sparse, at)
        .unwrap()
        .merge(Some(blocked.clone()), at);
    assert_eq!(sparse.rejection_expires_ms, Some(short_reset));
    let mut both = raw.clone();
    both["unifiedWindows"]["seven_day"]["utilization"] = json!(1.0);
    let both = protocol::rate_event(&p.discovery.account, &both, at)
        .unwrap()
        .merge(None, at);
    assert_eq!(both.rejection_expires_ms, Some(weekly_reset));
    p.store
        .merge_provider_snapshot(
            "anthropic",
            &p.discovery.account,
            |_: Option<ClaudeQuota>| Ok(blocked),
        )
        .unwrap();
    p.store = Store::open(&p.store.path).unwrap();
    let after = short_reset + 1;
    let mut refreshed = raw;
    refreshed["status"] = json!("allowed");
    refreshed["unifiedWindows"]["five_hour"]["utilization"] = json!(0.0);
    refreshed["unifiedWindows"]["five_hour"]["resetsAt"] = json!(short_reset / 1000 + 3600);
    let remaining = protocol::rate_event(&p.discovery.account, &refreshed, after)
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
        let fresh = protocol::rate_event(&p.discovery.account, &refreshed, refresh_at).unwrap();
        let merged = p
            .store
            .merge_provider_snapshot("anthropic", &p.discovery.account, |old| {
                Ok(fresh.merge(old, refresh_at))
            })
            .unwrap();
        merged
            .authorize(&p.attempt.assignment, &p.policy, refresh_at)
            .unwrap();
        assert!(!merged.blocked);
        assert_eq!(merged.rejection_expires_ms, None);
        p.store = Store::open(&p.store.path).unwrap();
    }
}
#[test]
fn failed_zero_counters_preserve_prior_reported_usage() {
    let mut p = Project::new();
    let mut s = p.connect();
    s.start_turn(&mut p.store, "first").unwrap();
    finished(&mut s, &mut p.store);
    s.events.clear();
    p.mode("zero-error");
    s.start_turn(&mut p.store, "second").unwrap();
    finished(&mut s, &mut p.store);
    assert!(s.close(&mut p.store).unwrap().confirmed());
    let r = p.store.report(p.task.id).unwrap();
    assert_eq!(r.tokens[0].tokens.input_tokens, Some(60));
    assert_eq!(r.attempts[0].usage[0].cache_creation_input_tokens, Some(30));
    assert!(r.tokens[0].tokens.incomplete);
}
#[test]
// A saved reset or overage state is not evidence against a fresh read.
fn a_fresh_connection_read_replaces_saved_reset_and_overage_state() {
    for changed_reset in [true, false] {
        let mut p = Project::new();
        let mut q = p.discovery.quota.clone();
        if changed_reset {
            q.observations[0].resets_ms += 60_000;
        } else {
            q.overage.as_mut().unwrap().disabled = false;
        }
        crate::claude::claude_attempt::merge_quota(&mut p.store, &p.discovery.account, q, false)
            .unwrap();
        let d =
            fixture_discovery(&mut p.store, &p.discovery.executable, &p.task.workspace).unwrap();
        d.quota
            .authorize(&p.attempt.assignment, &p.policy, super::now().unwrap())
            .unwrap();
        assert!(!p.root.path().join("submitted").exists());
    }
}

// Only a reported exhaustion outlives its read. A past block, unreadable limit
// or overage state, including one saved before expiries existed, ends with
// the next clean read.
#[test]
fn past_rejections_do_not_outlive_the_read_that_reported_them() {
    for problem in ["blocked", "unsupported", "overage"] {
        let p = Project::new();
        let origin = 1_000i64;
        let hour = 3_600_000i64;
        let clean = |h: i64| {
            let mut q = p.discovery.quota.clone();
            for (o, hours) in q.observations.iter_mut().zip([5, 168]) {
                o.observed_ms = origin + h * hour;
                o.resets_ms = origin + (h / hours + 1) * hours * hour;
            }
            q.overage.as_mut().unwrap().observed_ms = origin + h * hour;
            q
        };
        let mut rejected = clean(0);
        match problem {
            "blocked" => rejected.blocked = true,
            "unsupported" => rejected.unsupported.push("unmapped".into()),
            _ => rejected.overage.as_mut().unwrap().disabled = false,
        }
        assert!(rejected
            .authorize(&p.attempt.assignment, &p.policy, origin)
            .is_err());
        let mut legacy = serde_json::to_value(&rejected).unwrap();
        legacy
            .as_object_mut()
            .unwrap()
            .remove("rejection_expires_ms");
        p.store
            .db
            .execute(
                "UPDATE provider_snapshots SET data=?1 WHERE provider='anthropic' AND account=?2",
                rusqlite::params![legacy.to_string(), p.discovery.account],
            )
            .unwrap();
        let at = origin + hour;
        let fresh = clean(1);
        let mut reopened = Store::open(&p.store.path).unwrap();
        let q: ClaudeQuota = reopened
            .merge_provider_snapshot("anthropic", &p.discovery.account, |old| {
                Ok(fresh.merge(old, at))
            })
            .unwrap();
        q.authorize(&p.attempt.assignment, &p.policy, at)
            .unwrap_or_else(|e| panic!("{problem}: {e:#}"));
        assert_eq!(q.rejection_expires_ms, None, "{problem}");
    }
}
#[test]
fn expired_overage_requires_explicit_new_evidence() {
    let p = Project::new();
    let at = super::now().unwrap();
    let mut old = p.discovery.quota.clone();
    old.overage.as_mut().unwrap().disabled = false;
    old.rejection_expires_ms = Some(at - 1);
    let mut missing = p.discovery.quota.clone();
    missing.overage = None;
    let still_unknown = missing.merge(Some(old), at);
    assert!(still_unknown
        .authorize(&p.attempt.assignment, &p.policy, at)
        .is_err());
    let clear = p.discovery.quota.clone().merge(Some(still_unknown), at);
    clear
        .authorize(&p.attempt.assignment, &p.policy, at)
        .unwrap();
    // A genuinely new rejection must still establish a new deadline.
    let mut fresh_rejection = p.discovery.quota.clone();
    fresh_rejection.overage.as_mut().unwrap().disabled = false;
    let rejected = fresh_rejection.merge(Some(clear), at);
    assert!(rejected
        .authorize(&p.attempt.assignment, &p.policy, at)
        .is_err());
}
fn quota_reply(five_hour: f64, weekly: f64) -> Value {
    let window = |percent| json!({"utilization":percent,"resets_at":"2099-01-01T00:00:00Z"});
    json!({"subscription_type":"pro","rate_limits_available":true,"rate_limits":{
        "five_hour":window(five_hour),"seven_day":window(weekly),
        "extra_usage":{"is_enabled":false},
        "limits":[
            {"kind":"session","group":"session","percent":five_hour,"resets_at":"2099-01-01T00:00:00Z","scope":null,"is_active":true},
            {"kind":"weekly_all","group":"weekly","percent":weekly,"resets_at":"2099-01-01T00:00:00Z","scope":null,"is_active":false}
        ]
    }})
}

#[test]
fn display_thresholds_are_not_quota_windows() {
    let at = super::now().unwrap();
    let mut reply = quota_reply(10., 14.);
    let expected = protocol::quota("test", &reply, at).unwrap();
    let meter = json!({"critical":90,"show_from":70,"warning":75});
    reply["rate_limits"]["meter"] = meter.clone();
    let parsed = protocol::quota("test", &reply, at).unwrap();
    assert!(parsed.unsupported.is_empty());
    assert_eq!(parsed.observations, expected.observations);
    assert_eq!(parsed.credits_enabled, Some(false));
    for (field, value) in [
        ("scope", json!("other")),
        ("utilization", json!(100)),
        ("warning", json!(92)),
        ("critical", json!(101)),
        ("show_from", Value::Null),
    ] {
        reply["rate_limits"]["meter"] = meter.clone();
        reply["rate_limits"]["meter"][field] = value;
        assert_eq!(
            protocol::quota("test", &reply, at).unwrap().unsupported,
            ["meter"]
        );
    }
}

#[test]
fn server_quota_rows_preserve_all_limits_and_reject_unmapped_scopes() {
    let p = Project::new();
    let at = super::now().unwrap();
    let parse = |v: &Value| protocol::quota(&p.discovery.account, v, at).unwrap();
    let allowed = quota_reply(10., 14.);
    parse(&allowed)
        .authorize(&p.attempt.assignment, &p.policy, at)
        .unwrap();
    for (five, week) in [(100., 14.), (10., 100.)] {
        assert!(parse(&quota_reply(five, week))
            .authorize(&p.attempt.assignment, &p.policy, at)
            .is_err());
    }
    let mut high_row = allowed.clone();
    high_row["rate_limits"]["limits"][1]["percent"] = json!(100);
    assert!(parse(&high_row)
        .authorize(&p.attempt.assignment, &p.policy, at)
        .is_err());
    for (key, value) in [
        ("kind", json!("weekly_scoped")),
        ("scope", json!({"model":{"display_name":"Other"}})),
        ("group", json!("unknown")),
    ] {
        let mut v = allowed.clone();
        v["rate_limits"]["limits"][1][key] = value;
        assert!(parse(&v)
            .authorize(&p.attempt.assignment, &p.policy, at)
            .is_err());
    }
    for (key, value) in [
        ("percent", json!(null)),
        ("percent", json!(101)),
        ("resets_at", json!("2099-01-02T00:00:00Z")),
    ] {
        let mut v = allowed.clone();
        v["rate_limits"]["limits"][1][key] = value;
        assert!(protocol::quota(&p.discovery.account, &v, at).is_err());
    }
    let mut duplicate = allowed;
    let row = duplicate["rate_limits"]["limits"][0].clone();
    duplicate["rate_limits"]["limits"]
        .as_array_mut()
        .unwrap()
        .push(row);
    assert!(protocol::quota(&p.discovery.account, &duplicate, at).is_err());
}

#[test]
fn unavailable_quota_never_becomes_zero_or_allows_a_model_turn() {
    let mut p = Project::new();
    let mut session = p.connect();
    p.mode("null-quota");
    assert!(session.start_turn(&mut p.store, "must not submit").is_err());
    assert!(!p.root.path().join("submitted").exists());
    assert_eq!(session.state.turns_started, 0);
    session.abort(&mut p.store, Outcome::Failed).unwrap();
}

#[test]
fn exhausted_session_recovers_only_after_reset_with_fresh_weekly_and_overage_evidence() {
    let mut p = Project::new();
    let at = super::now().unwrap();
    let mut exhausted = p.discovery.quota.clone();
    exhausted.observations[0].used_percent = 100.;
    let after_reset = exhausted.observations[0].resets_ms + 1;
    let weekly_reset = exhausted.observations[1].resets_ms;
    let stored = crate::claude::claude_attempt::merge_quota(
        &mut p.store,
        &p.discovery.account,
        exhausted.clone(),
        false,
    )
    .unwrap();
    assert!(stored
        .authorize(&p.attempt.assignment, &p.policy, at)
        .is_err());
    drop(p.store);
    let mut store = Store::open(&p.root.path().join("tasks.sqlite")).unwrap();
    let stale = crate::claude::claude_attempt::merge_quota(
        &mut store,
        &p.discovery.account,
        exhausted.clone(),
        false,
    )
    .unwrap();
    assert!(stale
        .authorize(&p.attempt.assignment, &p.policy, after_reset)
        .is_err());
    let mut renewed = exhausted;
    renewed.observations[0].used_percent = 0.;
    renewed.observations[0].resets_ms = after_reset + 18_000_000;
    for o in &mut renewed.observations {
        o.observed_ms = after_reset;
    }
    renewed.overage.as_mut().unwrap().observed_ms = after_reset;
    let fresh = renewed.clone().merge(Some(stale), after_reset);
    assert_eq!(fresh.observations[1].resets_ms, weekly_reset);
    fresh
        .authorize(&p.attempt.assignment, &p.policy, after_reset)
        .unwrap();
    renewed.observations[1].used_percent = 100.;
    assert!(renewed
        .merge(Some(fresh), after_reset)
        .authorize(&p.attempt.assignment, &p.policy, after_reset)
        .is_err());
}

/// Metadata only: proves that quota discovery works without a model turn.
#[test]
#[ignore = "requires APP_CLAUDE_BIN and APP_CLAUDE_MODEL; metadata only"]
fn live_subscription_quota_admission() {
    let root = tempfile::tempdir().unwrap();
    let mut store = Store::open(&root.path().join("tasks.sqlite")).unwrap();
    let workspace = root.path().join("workspace");
    fs::create_dir(&workspace).unwrap();
    let executable = PathBuf::from(std::env::var_os("APP_CLAUDE_BIN").unwrap());
    let d = ClaudeDiscovery::read(&mut store, &executable, &workspace).unwrap();
    let a = Assignment {
        purpose: None,
        model: ModelId {
            provider: "anthropic".into(),
            product: "claude-code".into(),
            account: d.account.clone(),
            model: std::env::var("APP_CLAUDE_MODEL").unwrap(),
        },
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
    let p = Policy {
        revision: "metadata-fixture".into(),
        models: vec![ModelPolicy {
            model: a.model.clone(),
            allow_workspace_write: true,
            limits: ["300m", "10080m"]
                .into_iter()
                .map(|window| QuotaLimit {
                    continue_until_reset: None,
                    window: window.into(),
                    max_percent: 80.,
                    max_age_ms: 60_000,
                })
                .collect(),
        }],
    };
    assert_eq!(d.quota.observations.len(), 2);
    assert!(d.quota.unsupported.is_empty());
    assert!(d.quota.overage.as_ref().is_some_and(|e| e.disabled));
    let allowed = d.quota.authorize(&a, &p, super::now().unwrap()).is_ok();
    assert_eq!(
        allowed,
        d.quota
            .observations
            .iter()
            .all(|o| o.used_percent < 80. && o.resets_ms > super::now().unwrap())
    );
    let task = store
        .create_task("quota admission only", &workspace)
        .unwrap();
    if !allowed {
        assert!(store
            .start_attempt(task.id, a, &p, &d.quota.observations, "metadata fixture")
            .is_err());
    }
    assert!(store.report(task.id).unwrap().attempts.is_empty());
    eprintln!(
        "Claude metadata: {}",
        json!({"quota":d.quota,"admission_allowed":allowed,"model_turns":0})
    );
}

#[test]
fn model_fallback_settings_must_not_change_the_assignment() {
    let mut value = json!({"effective":{"disableAllHooks":true,"fastMode":false,
        "switchModelsOnFlag":false,"fallbackModel":[]},"applied":{"advisor":null,"ultracode":false}});
    crate::claude::claude_attempt::validate_native_settings(&value, None).unwrap();
    value["effective"]["switchModelsOnFlag"] = true.into();
    assert!(crate::claude::claude_attempt::validate_native_settings(&value, None).is_err());
    value["effective"]["switchModelsOnFlag"] = false.into();
    value["effective"]["fallbackModel"] = json!(["another-model"]);
    assert!(crate::claude::claude_attempt::validate_native_settings(&value, None).is_err());
}

#[test]
fn thinking_blocks_keep_identity_and_exclude_signatures_redaction_and_stale_turns() {
    use crate::content::{ContentOperation, ContentStatus};
    let mut p = Project::new();
    p.mode("hold");
    let mut session = p.connect();
    session
        .start_turn(&mut p.store, "display protocol fixture")
        .unwrap();
    let turn = session.state.turn_id.clone().unwrap();
    let sid = session.state.session_id.clone();
    let stream = |event: Value| json!({"type":"stream_event","session_id":sid,"user_message_uuid":turn,"event":event});
    session
        .handle(
            &mut p.store,
            stream(json!({"type":"message_start","message":{"id":"message-1"}})),
        )
        .unwrap();
    session.handle(&mut p.store, stream(json!({"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":""}}))).unwrap();
    session.handle(&mut p.store, json!({"type":"system","subtype":"thinking_tokens","session_id":sid,"user_message_uuid":turn,"estimated_tokens":50,"estimated_tokens_delta":50})).unwrap();
    assert_eq!(session.state.turn_status, Some(TurnStatus::Running));
    assert!(!session.state.external_writers_possible);
    assert!(p
        .store
        .attempt(p.attempt.id)
        .unwrap()
        .stop_requested
        .is_none());
    assert!(session.state.usage.is_empty());
    session.handle(&mut p.store, stream(json!({"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"visible thought"}}))).unwrap();
    session.handle(&mut p.store, stream(json!({"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"hidden signature"}}))).unwrap();
    let mut stale = stream(
        json!({"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"wrong turn"}}),
    );
    stale["user_message_uuid"] = json!("another-turn");
    session.handle(&mut p.store, stale).unwrap();
    session.handle(&mut p.store, json!({"type":"assistant","session_id":sid,"message":{"id":"message-1","model":"fixture-model","content":[{"type":"thinking","thinking":"complete public thought","signature":"hidden signature"}]}})).unwrap();
    session
        .handle(
            &mut p.store,
            stream(json!({"type":"content_block_stop","index":0})),
        )
        .unwrap();
    session.handle(&mut p.store, stream(json!({"type":"content_block_start","index":1,"content_block":{"type":"redacted_thinking","data":"hidden redaction"}}))).unwrap();
    session
        .handle(
            &mut p.store,
            stream(json!({"type":"content_block_stop","index":1})),
        )
        .unwrap();
    let contents: Vec<_> = session
        .events
        .iter()
        .filter_map(|event| match event {
            ClaudeEvent::Content(content) => Some(content),
            _ => None,
        })
        .collect();
    assert_eq!(contents.len(), 3);
    assert!(contents
        .iter()
        .all(|c| c.turn_id == turn && c.item_id == "message-1:0"));
    assert_eq!(contents[0].operation, ContentOperation::Start);
    assert_eq!(contents[1].text, "visible thought");
    assert_eq!(contents[2].text, "complete public thought");
    assert_eq!(contents[2].operation, ContentOperation::Replace);
    assert_eq!(contents[2].status, ContentStatus::Complete);
    session.interrupt(&mut p.store, Outcome::Cancelled).unwrap();
    finished(&mut session, &mut p.store);
    assert!(session.close(&mut p.store).unwrap().confirmed());
}

#[test]
fn long_completed_thinking_is_truncated_without_rejecting_the_turn() {
    let mut p = Project::new();
    p.mode("hold");
    let mut session = p.connect();
    session
        .start_turn(&mut p.store, "long thinking fixture")
        .unwrap();
    let text = "한🙂".repeat(12000);
    session
        .handle(
            &mut p.store,
            json!({"type":"assistant","session_id":session.state.session_id,
        "message":{"id":"long-thought","model":"fixture-model","content":[
            {"type":"thinking","thinking":text,"signature":"not display content"}]}}),
        )
        .unwrap();
    let content = session
        .events
        .iter()
        .find_map(|event| match event {
            ClaudeEvent::Content(content) => Some(content),
            _ => None,
        })
        .unwrap();
    assert!(content.truncated);
    assert!(content.text.len() <= 64 * 1024);
    assert!(text.starts_with(&content.text));
    assert_eq!(content.status, crate::content::ContentStatus::Complete);
    assert!(!session.state.protocol_failed);
    assert_eq!(session.state.turn_status, Some(TurnStatus::Running));
    session.interrupt(&mut p.store, Outcome::Cancelled).unwrap();
    finished(&mut session, &mut p.store);
    assert!(session.close(&mut p.store).unwrap().confirmed());
}

mod conformance;
mod native_tools;
mod subagents;

fn dormant_quota_reply(weekly: f64) -> Value {
    let mut value = quota_reply(0.0, weekly);
    value["rate_limits"]["five_hour"]["resets_at"] = Value::Null;
    value["rate_limits"]["limits"][0]["resets_at"] = Value::Null;
    value["rate_limits"]["limits"][0]["is_active"] = json!(false);
    value
}

#[test]
fn dormant_session_quota_keeps_weekly_caps_and_requires_matching_explicit_evidence() {
    let p = Project::new();
    let at = super::now().unwrap();
    let value = dormant_quota_reply(20.);
    let quota = protocol::quota(&p.discovery.account, &value, at).unwrap();
    assert!(quota.observations[0].window_not_started);
    assert_eq!(quota.observations[0].resets_ms, 0);
    quota
        .authorize(&p.attempt.assignment, &p.policy, at)
        .unwrap();
    assert!(quota
        .authorize(&p.attempt.assignment, &p.policy, at + 60_001)
        .is_err());
    assert!(
        protocol::quota(&p.discovery.account, &dormant_quota_reply(83.), at)
            .unwrap()
            .authorize(&p.attempt.assignment, &p.policy, at)
            .is_err()
    );
    for path in [
        "/rate_limits/five_hour/resets_at",
        "/rate_limits/limits/0/resets_at",
    ] {
        let mut missing = value.clone();
        let (parent, _) = path.rsplit_once('/').unwrap();
        missing
            .pointer_mut(parent)
            .unwrap()
            .as_object_mut()
            .unwrap()
            .remove("resets_at");
        assert!(protocol::quota(&p.discovery.account, &missing, at).is_err());
    }
    for (path, replacement) in [
        ("/rate_limits/five_hour/utilization", json!(1)),
        ("/rate_limits/five_hour/locked_reason", json!("blocked")),
        ("/rate_limits/limits/0/is_active", json!(true)),
        ("/rate_limits/limits/0/percent", json!(1)),
        ("/rate_limits/limits/0/scope", json!({"model":"other"})),
        ("/rate_limits/limits", json!([])),
        ("/rate_limits/seven_day/resets_at", Value::Null),
    ] {
        let mut invalid = value.clone();
        if path.ends_with("locked_reason") {
            invalid["rate_limits"]["five_hour"]["locked_reason"] = replacement;
        } else {
            *invalid.pointer_mut(path).unwrap() = replacement;
        }
        assert!(
            protocol::quota(&p.discovery.account, &invalid, at).is_err(),
            "{path}"
        );
    }
    for (usage, reset) in [(1., 0), (0., at + 1)] {
        let mut invalid = quota.clone();
        invalid.observations[0].used_percent = usage;
        invalid.observations[0].resets_ms = reset;
        assert!(invalid
            .authorize(&p.attempt.assignment, &p.policy, at)
            .is_err());
    }
}

#[test]
// The latest read decides: a window Claude now reports as not started is not
// in use, whatever an earlier read said.
fn a_dormant_read_replaces_an_earlier_active_window() {
    let p = Project::new();
    let at = super::now().unwrap();
    for used in [0., 95.] {
        let active = protocol::quota(&p.discovery.account, &quota_reply(used, 20.), at).unwrap();
        let dormant = protocol::quota(&p.discovery.account, &dormant_quota_reply(20.), at).unwrap();
        let merged = dormant.clone().merge(Some(active.clone()), at);
        assert!(!merged.blocked);
        assert!(merged.observations[0].window_not_started);
        merged
            .authorize(&p.attempt.assignment, &p.policy, at)
            .unwrap();
        let mut expired = active;
        expired.observations[0].resets_ms = at - 1;
        let merged = dormant.clone().merge(Some(expired), at);
        merged
            .authorize(&p.attempt.assignment, &p.policy, at)
            .unwrap();
        let new_active = protocol::quota(&p.discovery.account, &quota_reply(90., 20.), at)
            .unwrap()
            .merge(Some(dormant), at);
        assert!(!new_active.observations[0].window_not_started);
        assert!(new_active
            .authorize(&p.attempt.assignment, &p.policy, at)
            .is_err());
    }
    let old = json!({"bucket":{"provider":"anthropic","account":"fixture","product":"claude-code","window":"300m"},"used_percent":0.,"observed_ms":at,"resets_ms":at+1000});
    assert!(
        !serde_json::from_value::<QuotaObservation>(old)
            .unwrap()
            .window_not_started
    );
}

#[test]
fn screen_windows_include_extra_scopes_and_keep_unknown_values_missing() {
    let raw = json!({"rate_limits_available":true,"subscription_type":"max","rate_limits":{
        "five_hour":{"utilization":10,"resets_at":"2030-01-01T00:00:00Z"},
        "seven_day":{"utilization":20,"resets_at":"2030-01-08T00:00:00Z"},
        "seven_day_opus":{"utilization":30,"resets_at":"2030-01-08T00:00:00Z"},
        "limits":[{"kind":"project_custom","group":"other","percent":null,"resets_at":null,"scope":"project"}],
        "extra_usage":{"is_enabled":false}}});
    let q = protocol::quota("display", &raw, 100).unwrap();
    assert_eq!(q.observations.len(), 2);
    assert!(q.unsupported.iter().any(|s| s == "seven_day_opus"));
    let windows = q.display_windows.as_ref().unwrap();
    assert_eq!(windows.len(), 4);
    assert_eq!(windows[2].duration_minutes, Some(10080));
    assert_eq!(windows[3].duration_minutes, None);
    assert_eq!(windows[3].used_percent, None);
    assert_eq!(windows[3].resets_ms, None);
    let event = json!({"status":"allowed","rateLimitType":"five_hour","isUsingOverage":false,"unifiedWindows":{
        "five_hour":{"utilization":0.05,"resetsAt":1893456000},"seven_day":{"utilization":0.1,"resetsAt":1894060800}}});
    let next = protocol::rate_event("display", &event, 200)
        .unwrap()
        .merge(Some(q), 200);
    let windows = next.display_windows.as_ref().unwrap();
    assert_eq!(windows[0].used_percent, Some(5.));
    assert_eq!(windows[2].observed_ms, 100);
    // The event is the newer read of the five-hour window.
    assert_eq!(next.observations[0].used_percent, 5.);
}

#[test]
fn screen_scoped_windows_keep_identity_across_sparse_reordered_updates() {
    let root = tempfile::tempdir().unwrap();
    let mut store = Store::open(&root.path().join("usage.sqlite")).unwrap();
    let row = |scope, percent| {
        json!({
            "kind":"weekly_scoped", "group":"weekly", "scope":{"model":scope},
            "percent":percent, "resets_at":"2099-01-01T00:00:00Z"
        })
    };
    let mut first = quota_reply(10., 20.);
    first["rate_limits"]["limits"] = json!([row("A", 10), row("B", 20)]);
    let first = protocol::quota("display", &first, 100).unwrap();
    assert!(!first.unsupported.is_empty());
    store
        .merge_provider_snapshot("anthropic", "display", |_| Ok(first))
        .unwrap();
    let mut next = quota_reply(10., 20.);
    next["rate_limits"]["limits"] = json!([row("B", 30)]);
    let next = protocol::quota("display", &next, 200).unwrap();
    assert!(!next.unsupported.is_empty());
    store
        .merge_provider_snapshot("anthropic", "display", |old| Ok(next.merge(old, 200)))
        .unwrap();
    let usage = store.usage_windows().unwrap();
    let scoped: Vec<_> = usage[0]
        .windows
        .iter()
        .filter(|w| w.window.starts_with("limits."))
        .collect();
    assert_eq!(scoped.len(), 2);
    let a = scoped.iter().find(|w| w.window.contains("\"A\"")).unwrap();
    let b = scoped.iter().find(|w| w.window.contains("\"B\"")).unwrap();
    assert_eq!((a.used_percent, a.observed_ms), (Some(10.), 100));
    assert_eq!((b.used_percent, b.observed_ms), (Some(30.), 200));
}

#[test]
fn screen_partial_claude_observations_survive_strict_errors_without_changing_authority() {
    for with_previous in [false, true] {
        for event in [false, true] {
            for missing_percent in [false, true] {
                let root = tempfile::tempdir().unwrap();
                let path = root.path().join("usage.sqlite");
                let mut store = Store::open(&path).unwrap();
                let mut before = ClaudeQuota::default();
                if with_previous {
                    let mut raw = quota_reply(90., 20.);
                    raw["rate_limits"]["seven_day_opus"] =
                        json!({"utilization":40,"resets_at":"2099-01-01T00:00:00Z"});
                    before = protocol::quota("display", &raw, 100).unwrap();
                    before.blocked = true;
                    store
                        .merge_provider_snapshot("anthropic", "display", |_| Ok(before.clone()))
                        .unwrap();
                }
                let mut raw = if event {
                    json!({"status":"allowed", "rateLimitType":"five_hour", "isUsingOverage":false,
                        "unifiedWindows":{"five_hour":{"utilization":0.35,"resetsAt":4070908800_i64}}})
                } else {
                    quota_reply(35., 20.)
                };
                let window = if event {
                    &mut raw["unifiedWindows"]["five_hour"]
                } else {
                    &mut raw["rate_limits"]["five_hour"]
                };
                let missing = if missing_percent {
                    "utilization"
                } else if event {
                    "resetsAt"
                } else {
                    "resets_at"
                };
                window[missing] = Value::Null;
                let strict_error = if event {
                    protocol::rate_event("display", &raw, 200)
                } else {
                    protocol::quota("display", &raw, 200)
                }
                .unwrap_err();
                let error = if event {
                    crate::claude::claude_attempt::observe_rate_event(
                        &mut store, "display", &raw, 200,
                    )
                } else {
                    crate::claude::claude_attempt::observe_quota(&mut store, "display", &raw, 200)
                }
                .unwrap_err();
                assert_eq!(error.to_string(), strict_error.to_string());
                drop(store);
                let store = Store::open(&path).unwrap();
                let usage = store.usage_windows().unwrap();
                let primary = usage[0]
                    .windows
                    .iter()
                    .find(|w| w.window == "300m")
                    .unwrap();
                assert_eq!(primary.duration_minutes, Some(300));
                assert_eq!(
                    primary.used_percent,
                    if missing_percent { None } else { Some(35.) }
                );
                assert_eq!(
                    primary.resets_ms,
                    missing_percent.then_some(4070908800000_i64)
                );
                assert_eq!(primary.observed_ms, 200);
                if with_previous {
                    let retained = usage[0]
                        .windows
                        .iter()
                        .find(|w| w.window == "seven_day_opus")
                        .unwrap();
                    assert_eq!(
                        (retained.used_percent, retained.observed_ms),
                        (Some(40.), 100)
                    );
                    if event {
                        assert_eq!(
                            usage[0]
                                .windows
                                .iter()
                                .find(|w| w.window == "10080m")
                                .unwrap()
                                .observed_ms,
                            100
                        );
                    }
                }
                let saved: String = store.db.query_row(
                    "SELECT data FROM provider_snapshots WHERE provider='anthropic' AND account='display'",
                    [], |r| r.get(0),
                ).unwrap();
                let mut saved: Value = serde_json::from_str(&saved).unwrap();
                let mut before = serde_json::to_value(&before).unwrap();
                saved.as_object_mut().unwrap().remove("display_windows");
                before.as_object_mut().unwrap().remove("display_windows");
                saved.as_object_mut().unwrap().remove("plan");
                before.as_object_mut().unwrap().remove("plan");
                assert_eq!(
                    usage[0].plan.as_deref(),
                    if event && !with_previous {
                        None
                    } else {
                        Some("pro")
                    }
                );
                assert_eq!(saved, before);
            }
        }
    }
}

#[test]
fn lightweight_usage_preserves_snapshot_when_metadata_writes_fail_or_close() {
    for closed in [false, true] {
        let mut p = Project::new();
        let before: ClaudeQuota = p
            .store
            .provider_snapshot("anthropic", &p.discovery.account)
            .unwrap()
            .unwrap();
        let mut raw = quota_reply(45.0, 65.0);
        raw["subscription_type"] = json!("max");
        raw["rate_limits"]["daily"] = raw["rate_limits"]["five_hour"].clone();
        fs::write(
            p.root.path().join("quota.json"),
            serde_json::to_vec(&raw).unwrap(),
        )
        .unwrap();
        let policy = crate::MetadataPolicy::new(
            std::sync::Arc::new(std::sync::RwLock::new(p.policy.clone())),
            Box::new(|_, _| anyhow::bail!("Simulated settings write failure")),
        );
        if closed {
            policy.close();
        }
        p.store.set_metadata_policy(policy);
        let error = super::claude_attempt::read_usage(
            &mut p.store,
            &p.discovery.executable,
            &p.task.workspace,
            Some(p.root.path()),
            &p.discovery.account,
            true,
            |_| {},
        )
        .unwrap_err();
        assert!(error.to_string().contains(if closed {
            "The app is closing"
        } else {
            "Could not save usage limits"
        }));
        let after: ClaudeQuota = p
            .store
            .provider_snapshot("anthropic", &p.discovery.account)
            .unwrap()
            .unwrap();
        assert_eq!(
            serde_json::to_value(after).unwrap(),
            serde_json::to_value(before).unwrap(),
            "A failed read must retain observations, display values, plan and timestamps"
        );
    }
}

#[test]
fn partial_claude_quota_replaces_or_clears_the_displayed_plan() {
    let root = tempfile::tempdir().unwrap();
    let mut store = Store::open(&root.path().join("usage.sqlite")).unwrap();
    crate::claude::claude_attempt::observe_quota(
        &mut store,
        "display",
        &quota_reply(10., 20.),
        100,
    )
    .unwrap();
    let mut raw = quota_reply(10., 20.);
    raw["rate_limits"]["five_hour"]["utilization"] = Value::Null;
    for (plan, expected) in [
        (json!("max"), Some("max")),
        (Value::Null, None),
        (json!("unknown"), None),
    ] {
        raw["subscription_type"] = plan;
        assert!(
            crate::claude::claude_attempt::observe_quota(&mut store, "display", &raw, 200).is_err()
        );
        assert_eq!(store.usage_windows().unwrap()[0].plan.as_deref(), expected);
    }
}

#[test]
fn screen_partial_claude_limit_rows_fill_missing_canonical_windows_without_duplicates() {
    for missing in [Value::Null, json!("invalid"), json!({})] {
        let root = tempfile::tempdir().unwrap();
        let mut store = Store::open(&root.path().join("usage.sqlite")).unwrap();
        let mut raw = quota_reply(35., 20.);
        raw["rate_limits"]["five_hour"] = missing.clone();
        raw["rate_limits"]["seven_day"] = missing;
        raw["rate_limits"]["limits"][0]["resets_at"] = Value::Null;
        raw["rate_limits"]["limits"][1]["percent"] = Value::Null;
        assert!(
            crate::claude::claude_attempt::observe_quota(&mut store, "display", &raw, 200).is_err()
        );
        let usage = store.usage_windows().unwrap();
        assert_eq!(usage[0].windows.len(), 2);
        let primary = usage[0]
            .windows
            .iter()
            .find(|w| w.window == "300m")
            .unwrap();
        assert_eq!((primary.used_percent, primary.resets_ms), (Some(35.), None));
        let weekly = usage[0]
            .windows
            .iter()
            .find(|w| w.window == "10080m")
            .unwrap();
        assert_eq!(
            (weekly.used_percent, weekly.resets_ms),
            (None, Some(4070908800000_i64))
        );
        raw["rate_limits"]["five_hour"] = json!({"utilization":15,"resets_at":null});
        assert!(
            crate::claude::claude_attempt::observe_quota(&mut store, "display", &raw, 300).is_err()
        );
        let usage = store.usage_windows().unwrap();
        assert_eq!(usage[0].windows.len(), 2);
        let primary = usage[0]
            .windows
            .iter()
            .find(|w| w.window == "300m")
            .unwrap();
        assert_eq!(
            (primary.used_percent, primary.resets_ms, primary.observed_ms),
            (Some(15.), None, 300)
        );
    }
}

#[test]
fn additional_models_are_disabled_per_call_without_changing_user_settings() {
    let mut p = Project::new();
    let settings = p.root.path().join("user-settings.json");
    let original = br#"{"advisorModel":"opus","ultracode":true}"#;
    fs::write(&settings, original).unwrap();
    let discovery =
        fixture_discovery(&mut p.store, &p.discovery.executable, &p.task.workspace).unwrap();
    p.mode("workflow");
    fs::write(p.root.path().join("workflow.json"), r#"{"text":"done"}"#).unwrap();
    let mut session =
        ClaudeAttempt::connect_native(&mut p.store, p.attempt.id, &discovery).unwrap();
    session
        .start_turn(&mut p.store, "local protocol fixture")
        .unwrap();
    completed(&mut session, &mut p.store);
    assert!(session.settle_native(&mut p.store).unwrap().is_empty());
    session
        .confirm_native_stop(
            &mut p.store,
            &AgentStop {
                scope: crate::StopScope::AllWriters,
                attempt_id: p.attempt.id,
                turn_id: session.state.turn_id.clone().unwrap(),
                external_writers_stopped: true,
                detail: "the local fixture returned text without running tools".into(),
            },
        )
        .unwrap();
    assert!(session.close(&mut p.store).unwrap().confirmed());
    assert_eq!(fs::read(&settings).unwrap(), original);
}

#[test]
fn metadata_isolation_does_not_turn_auxiliary_models_into_a_native_ban() {
    for mode in ["advisor-still-enabled", "ultracode-still-enabled"] {
        let mut p = Project::new();
        p.mode(mode);
        let error = fixture_discovery(&mut p.store, &p.discovery.executable, &p.task.workspace)
            .unwrap_err();
        assert!(
            error.to_string().contains("settings isolation"),
            "{error:#}"
        );
        let mut native =
            ClaudeAttempt::connect_native(&mut p.store, p.attempt.id, &p.discovery).unwrap();
        native.abort(&mut p.store, Outcome::Cancelled).unwrap();
        assert!(!p.root.path().join("submitted").exists());
        assert!(!p.task.workspace.join("result.txt").exists());
    }
}

#[test]
fn claude_fast_is_listed_unavailable_for_every_fast_model() {
    let mut p = Project::new();
    p.discovery.quota.credits_enabled = Some(true);
    p.discovery.models[0].supports_fast = true;
    let catalog = p.discovery.capabilities();
    assert_eq!(catalog[0].speeds, [Speed::Standard]);
    assert_eq!(
        catalog[0].unavailable_speeds,
        [crate::UnavailableSpeed { value: Speed::Fast }]
    );
    assert!(catalog[0].validate_speed(Speed::Fast).is_err());
}

#[test]
fn display_events_validate_identity_without_acquiring_the_database_writer() {
    let mut p = Project::new();
    let mut session = p.connect();
    let saved = serde_json::to_value(&session.state).unwrap();
    let mut writer = rusqlite::Connection::open(&p.store.path).unwrap();
    let tx = writer
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .unwrap();
    p.store.db.busy_timeout(Duration::ZERO).unwrap();
    session
        .handle(&mut p.store, json!({"type":"keep_alive"}))
        .unwrap();
    let event = json!({"type":"stream_event","session_id":session.state.session_id,"event":{"delta":{"text":"visible"}}});
    session.handle(&mut p.store, event.clone()).unwrap();
    assert!(session
        .events
        .iter()
        .any(|e| matches!(e, ClaudeEvent::Message { text } if text == "visible")));
    let mut foreign = event;
    foreign["session_id"] = json!("another-session");
    assert!(session.handle(&mut p.store, foreign).is_err());
    assert_eq!(serde_json::to_value(&session.state).unwrap(), saved);
    tx.rollback().unwrap();
    assert!(session.close(&mut p.store).unwrap().confirmed());
}

#[test]
fn verified_untested_version_stops_when_cancellation_evidence_changes() {
    let mut p = Project::with_speed("low", true, Speed::Standard, "version-2.1.300");
    let mut session = p.connect();
    assert_eq!(session.state.cli_version, "2.1.300");
    session
        .start_turn(&mut p.store, "exercise the verified protocol")
        .unwrap();
    finished(&mut session, &mut p.store);
    p.mode("missing-cancel-receipt");
    let error = session.close(&mut p.store).unwrap_err();
    assert!(error.to_string().contains("queue cancellation"));
    assert!(session.state.protocol_failed);
    assert!(!session
        .abort(&mut p.store, Outcome::Failed)
        .unwrap()
        .confirmed());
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

#[test]
fn model_catalog_preserves_explicit_ids_and_isolates_bad_rows() {
    use crate::providers::ModelExclusionReason as Reason;
    let (models, report) = protocol::model_catalog(&json!({"models":[
        {"value":"opus", "resolvedModel":"claude-opus-5-5", "supportedEffortLevels":["high"]},
        {"value":"claude-fable-5-1", "supportsEffort":true, "supportedEffortLevels":["high","max"]},
        {"value":"haiku", "resolvedModel":"claude-haiku-5-5"},
        {"value":"unresolved-alias"},
        {"value":"bad-effort", "resolvedModel":"claude-bad", "supportsEffort":true},
        {"value":"disabled", "resolvedModel":"claude-disabled", "disabled":true},
        {"value":"bad-flag", "resolvedModel":"claude-bad-flag", "supportsFastMode":"true"},
        {"value":"private@example.test", "resolvedModel":42},
        null
    ]}))
    .unwrap();
    assert_eq!(
        models.iter().map(|m| m.model.as_str()).collect::<Vec<_>>(),
        ["claude-opus-5-5", "claude-fable-5-1", "claude-haiku-5-5"]
    );
    assert_eq!(models[1].alias, "claude-fable-5-1");
    assert!(report.observed);
    assert!(report
        .excluded
        .iter()
        .any(|e| e.reason == Reason::UnresolvedAlias));
    assert!(report
        .excluded
        .iter()
        .any(|e| e.reason == Reason::DisabledByCli));
    assert!(!serde_json::to_string(&report).unwrap().contains("private@"));
    assert!(protocol::model_catalog(&json!({"models":null})).is_err());
    // An explicitly malformed canonical ID must not fall back to value.
    let (models, report) = protocol::model_catalog(&json!({"models":[
        {"value":"claude-fable-5-1", "resolvedModel":null}
    ]}))
    .unwrap();
    assert!(models.is_empty());
    assert_eq!(report.excluded[0].reason, Reason::InvalidMetadata);
}

fn fable_quota_reply(used: f64) -> Value {
    let mut value = quota_reply(10., 20.);
    value["subscription_type"] = json!("max");
    value["rate_limits"]["limits"].as_array_mut().unwrap().push(json!({
        "kind":"weekly_scoped","group":"weekly","percent":used,
        "resets_at":"2099-01-01T00:00:00Z","scope":{"model":{"id":null,"display_name":"Fable"},"surface":null},"is_active":false
    }));
    value["rate_limits"]["model_scoped"] =
        json!([{"display_name":"Fable","utilization":used,"resets_at":"2099-01-01T00:00:00Z"}]);
    value["rate_limits"]["weekly_scoped_shares"] = json!([{"limit_index":2,"used_percent_of_weekly":used/2.,"allowance_percent_of_weekly":50.}]);
    value
}

// Claude Code 2.1.303, 2026-10-22: get_usage falls back to its saved
// observation when the endpoint cannot be reached. It omits limits but keeps
// model_scoped and weekly_scoped_shares. No model call produced this fixture.
#[test]
fn cached_scoped_quota_keeps_fable_separate_from_shared_usage() {
    let p = Project::new();
    let at = 1_792_663_200_000;
    let value: Value =
        serde_json::from_str(include_str!("tests/scoped_quota_cached.json")).unwrap();
    assert!(value["rate_limits"].get("limits").is_none());
    let q = protocol::quota(&p.discovery.account, &value, at).unwrap();
    assert!(q.unsupported.is_empty(), "{:?}", q.unsupported);
    assert_eq!(q.fable_weekly.as_ref().unwrap().used_percent, 17.);
    q.authorize(&p.attempt.assignment, &p.policy, at).unwrap();

    let mut spent = value;
    spent["rate_limits"]["model_scoped"][0]["utilization"] = json!(100.);
    let q = protocol::quota(&p.discovery.account, &spent, at).unwrap();
    q.authorize(&p.attempt.assignment, &p.policy, at).unwrap();
    let mut fable = p.attempt.assignment.clone();
    fable.model.model = "claude-fable-5-1".into();
    let mut policy = p.policy;
    policy.models[0].model = fable.model.clone();
    assert!(q
        .authorize(&fable, &policy, at)
        .unwrap_err()
        .is::<QuotaLimitReached>());
    let windows = q.display_windows.as_ref().unwrap();
    assert!(windows
        .iter()
        .any(|w| w.scope.as_deref() == Some("Fable") && w.used_percent == Some(100.)));
    assert!(windows
        .iter()
        .filter(|w| w.scope.is_none())
        .all(|w| w.used_percent != Some(100.)));
}

#[test]
fn cached_scoped_quota_rejects_unknown_or_invalid_meters() {
    let at = 1_792_663_200_000;
    let value: Value =
        serde_json::from_str(include_str!("tests/scoped_quota_cached.json")).unwrap();
    for (pointer, replacement) in [
        ("/rate_limits/model_scoped/0/utilization", json!(101)),
        ("/rate_limits/model_scoped/0/resets_at", json!("unknown")),
        ("/rate_limits/weekly_scoped_shares/0/limit_index", json!(-1)),
        (
            "/rate_limits/weekly_scoped_shares/0/allowance_percent_of_weekly",
            json!(0),
        ),
    ] {
        let mut invalid = value.clone();
        *invalid.pointer_mut(pointer).unwrap() = replacement;
        assert!(
            protocol::quota("fixture", &invalid, at).is_err(),
            "{pointer}"
        );
    }
    let mut unknown = value.clone();
    unknown["rate_limits"]["model_scoped"][0]["display_name"] = json!("Unknown");
    let q = protocol::quota("fixture", &unknown, at).unwrap();
    assert!(q.fable_weekly.is_none());
    assert!(!q.unsupported.is_empty());
    // A supplied list that contradicts the named projection is not a cached
    // response with its list omitted.
    let mut contradictory = value.clone();
    contradictory["rate_limits"]["limits"] = json!([]);
    assert!(!protocol::quota("fixture", &contradictory, at)
        .unwrap()
        .unsupported
        .is_empty());

    let mut header_seeded = value;
    header_seeded["rate_limits"]
        .as_object_mut()
        .unwrap()
        .remove("weekly_scoped_shares");
    let q = protocol::quota("fixture", &header_seeded, at).unwrap();
    assert!(q.unsupported.is_empty());
    assert_eq!(q.fable_weekly.unwrap().used_percent, 17.);
}

#[test]
fn fable_weekly_allowance_applies_only_to_fable_and_keeps_the_user_weekly_cap() {
    let p = Project::new();
    let at = super::now().unwrap();
    let mut assignment = p.attempt.assignment.clone();
    assignment.model.model = "claude-fable-5-1".into();
    let mut policy = p.policy.clone();
    policy.models[0].model = assignment.model.clone();
    let parse = |v: &Value| protocol::quota(&p.discovery.account, v, at).unwrap();
    let q = parse(&fable_quota_reply(40.));
    assert!(q.unsupported.is_empty());
    q.authorize(&assignment, &policy, at).unwrap();
    let q = parse(&fable_quota_reply(100.));
    // The screen names the Fable window so it never reads as the shared week.
    let windows = q.display_windows.as_ref().unwrap();
    let fable: Vec<_> = windows.iter().filter(|w| w.scope.is_some()).collect();
    assert_eq!(fable.len(), 1);
    assert_eq!(fable[0].scope.as_deref(), Some("Fable"));
    assert_eq!(fable[0].used_percent, Some(100.));
    assert!(windows
        .iter()
        .filter(|w| w.scope.is_none())
        .all(|w| w.used_percent != Some(100.)));
    assert!(q
        .authorize(&assignment, &policy, at)
        .unwrap_err()
        .is::<QuotaLimitReached>());
    q.authorize(&p.attempt.assignment, &p.policy, at).unwrap();
    let mut pro = fable_quota_reply(1.);
    pro["subscription_type"] = json!("pro");
    assert!(parse(&pro).authorize(&assignment, &policy, at).is_err());
    let mut missing = q.clone();
    missing.fable_weekly = None;
    assert!(missing.authorize(&assignment, &policy, at).is_err());
    let mut stale = q.clone();
    stale.fable_weekly.as_mut().unwrap().observed_ms = 0;
    assert!(stale.refresh_required(&assignment, &policy, at));
    assert!(stale.authorize(&assignment, &policy, at).is_err());
    let mut mismatch = q.clone();
    mismatch.fable_weekly.as_mut().unwrap().resets_ms += 2000;
    assert!(mismatch.authorize(&assignment, &policy, at).is_err());
    mismatch
        .authorize(&p.attempt.assignment, &p.policy, at)
        .unwrap();
}

#[test]
// A read with the Fable allowance replaces the last one; a read without it
// keeps the last value until its window resets.
fn fable_projections_must_agree_and_sparse_updates_cannot_erase_usage() {
    let at = super::now().unwrap();
    let parse = |v: &Value| protocol::quota("fixture", v, at).unwrap();
    let high = parse(&fable_quota_reply(95.));
    let low = parse(&fable_quota_reply(4.));
    assert_eq!(
        low.clone()
            .merge(Some(high.clone()), at)
            .fable_weekly
            .unwrap()
            .used_percent,
        4.
    );
    assert_eq!(
        parse(&quota_reply(10., 20.))
            .merge(Some(high), at)
            .fable_weekly
            .unwrap()
            .used_percent,
        95.
    );
    for pointer in [
        "/rate_limits/model_scoped/0/utilization",
        "/rate_limits/weekly_scoped_shares/0/limit_index",
    ] {
        let mut malformed = fable_quota_reply(4.);
        *malformed.pointer_mut(pointer).unwrap() = json!(99);
        assert!(protocol::quota("fixture", &malformed, at).is_err());
    }
    let mut unknown = fable_quota_reply(4.);
    unknown["rate_limits"]["model_scoped"][0]["display_name"] = json!("Unknown");
    assert!(!parse(&unknown).unsupported.is_empty());
    let mut old = parse(&quota_reply(10., 20.));
    old.unsupported = vec![
        "limits.weekly_scoped".into(),
        "model_scoped".into(),
        "weekly_scoped_shares".into(),
    ];
    assert!(low
        .clone()
        .merge(Some(old.clone()), at)
        .unsupported
        .is_empty());
    // An unreadable meter blocks the read that reported it, not the next one.
    old.unsupported.push("unknown_meter".into());
    assert!(low.merge(Some(old), at).unsupported.is_empty());
}

#[test]
fn native_hook_lifecycle_does_not_interrupt_startup_or_claim_termination() {
    let mut p = Project::new();
    let mut s = ClaudeAttempt::connect_native(&mut p.store, p.attempt.id, &p.discovery).unwrap();
    for subtype in [
        "hook_started",
        "hook_progress",
        "hook_response",
        "informational",
    ] {
        s.handle(&mut p.store,json!({"type":"system","subtype":subtype,"session_id":s.state.session_id,"hook_id":"startup","hook_event":"SessionStart","stdout":"fixture","exit_code":0})).unwrap();
    }
    assert!(!s.state.external_writers_possible);
    assert!(p
        .store
        .attempt(p.attempt.id)
        .unwrap()
        .stop_requested
        .is_none());
    assert!(s.state.settled_turn.is_none());
    s.abort(&mut p.store, Outcome::Cancelled).unwrap();
}

// Claude Code 2.1.303 sends post_turn_summary and task_summary banners the
// adapter had never seen (2026-10-21); stopping the turn over each one blocked
// every task on that release. A banner is recorded, never writer evidence.
#[test]
fn unknown_system_banner_is_recorded_without_stopping_the_turn() {
    let mut p = Project::new();
    let mut s = p.connect();
    s.start_turn(&mut p.store, "Respond without tools.")
        .unwrap();
    s.handle(&mut p.store, json!({"type":"system","subtype":"task_summary","session_id":s.state.session_id,"summarizes_uuid":"fixture","status_category":"done","status_detail":"","needs_action":false})).unwrap();
    assert!(!s.state.external_writers_possible);
    assert!(p
        .store
        .attempt(p.attempt.id)
        .unwrap()
        .stop_requested
        .is_none());
    let recorded: i64 = p.store.db.query_row(
        "SELECT count(*) FROM events WHERE attempt_id=?1 AND kind='claude_unexpected_message' AND json_extract(data,'$.kind')='system' AND json_extract(data,'$.name')='task_summary'",
        [p.attempt.id],
        |r| r.get(0),
    ).unwrap();
    assert_eq!(recorded, 1);
    finished(&mut s, &mut p.store);
    assert_eq!(s.state.turn_status, Some(TurnStatus::Completed));
    assert!(s.state.settled_turn.is_some());
}

#[test]
fn a_request_retry_shows_its_time_until_the_turn_answers() {
    let mut p = Project::new();
    let mut s = p.connect();
    p.mode("api-retry");
    let before = now().unwrap();
    s.start_turn(&mut p.store, "Respond without tools.")
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    // Retry notices and streamed text in arrival order, until the turn ends.
    let mut seen = Vec::new();
    loop {
        assert!(Instant::now() < deadline, "the turn did not end: {seen:?}");
        match s
            .next_event(&mut p.store, Duration::from_millis(20))
            .unwrap()
        {
            Some(ClaudeEvent::RequestRetry { at_ms }) => seen.push(Some(Some(at_ms))),
            Some(ClaudeEvent::RequestRetryEnded) => seen.push(Some(None)),
            Some(ClaudeEvent::Message { .. }) => seen.push(None),
            Some(ClaudeEvent::Turn { status, .. }) if status != TurnStatus::Running => break,
            _ => {}
        }
    }
    // The malformed second report shows nothing; the answer clears the first.
    let [Some(Some(at)), Some(None), None] = seen[..] else {
        panic!("{seen:?}");
    };
    assert!((before + 60_000..now().unwrap() + 60_000 + 1).contains(&at));
    assert_eq!(s.state.turn_status, Some(TurnStatus::Completed));
    assert!(!s.state.protocol_failed);
    finished(&mut s, &mut p.store);
    assert!(s.close(&mut p.store).unwrap().confirmed());
}

// A real account (2026-10-19): after a Pro to Max upgrade reset the weekly
// window, a saved block and a 64% high-water kept every Claude run out until
// the old weekly reset, while get_usage read 9% and 25% with nothing locked.
// The latest read is the usage; only a reported exhaustion carries over.
#[test]
fn the_latest_usage_read_replaces_older_ones() {
    let p = Project::new();
    let account = p.discovery.account.clone();
    let old: ClaudeQuota = serde_json::from_str(
        &include_str!("tests/blocked_usage/snapshot.json").replace("ACCOUNT", &account),
    )
    .unwrap();
    assert!(old.blocked && !old.exhaustion_only);
    let usage: Value =
        serde_json::from_str(include_str!("tests/blocked_usage/get_usage.json")).unwrap();
    let at = 1_792_372_667_000;
    let fresh = protocol::quota(&account, &usage, at).unwrap();

    let merged = fresh.clone().merge(Some(old.clone()), at);
    assert!(!merged.blocked);
    assert_eq!(merged.rejection_expires_ms, None);
    merged
        .authorize(&p.attempt.assignment, &p.policy, at)
        .unwrap();
    let weekly = |q: &ClaudeQuota| {
        q.observations
            .iter()
            .find(|o| o.bucket.window == "10080m")
            .unwrap()
            .clone()
    };
    assert_eq!(weekly(&merged).used_percent, 25.0);

    // Claude refusing the weekly window holds until that window resets, even
    // when a cached read right after says there is room.
    let mut spent = old.clone();
    spent.exhaustion_only = true;
    spent.block_reason = Some("a Claude rate limit event reported status rejected".into());
    let spent_week = spent
        .observations
        .iter_mut()
        .find(|o| o.bucket.window == "10080m")
        .unwrap();
    spent_week.used_percent = 100.0;
    spent_week.resets_ms = weekly(&fresh).resets_ms;
    spent.rejection_expires_ms = None;
    let held = fresh.clone().merge(Some(spent.clone()), at);
    assert!(held.blocked && held.exhaustion_only);
    assert_eq!(held.rejection_expires_ms, Some(weekly(&fresh).resets_ms));
    let error = held
        .authorize(&p.attempt.assignment, &p.policy, at)
        .unwrap_err();
    assert!(
        error.is::<QuotaLimitReached>() || error.to_string().contains("rejected"),
        "{error}"
    );
    // A new weekly window (a plan change) below its limit ends it.
    let mut upgraded = usage;
    upgraded["rate_limits"]["seven_day"]["resets_at"] = json!("2026-10-26T01:59:59+00:00");
    for row in upgraded["rate_limits"]["limits"].as_array_mut().unwrap() {
        if row["group"] == "weekly" {
            row["resets_at"] = json!("2026-10-26T01:59:59+00:00");
        }
    }
    upgraded["rate_limits"]["model_scoped"][0]["resets_at"] = json!("2026-10-26T01:59:59+00:00");
    let renewed = protocol::quota(&account, &upgraded, at)
        .unwrap()
        .merge(Some(spent), at);
    assert!(!renewed.blocked);
    renewed
        .authorize(&p.attempt.assignment, &p.policy, at)
        .unwrap();

    // A block the app only inferred is not carried into the next read.
    let mut unknown = old;
    unknown.block_reason = Some("a Claude rate limit event reported status unknown".into());
    assert!(!fresh.merge(Some(unknown), at).blocked);
}

#[test]
fn metadata_peers_admit_reported_windows_and_reject_empty_usage() {
    for mode in ["weekly-only", "missing-window", "empty-quota"] {
        let mut p = Project::new();
        p.mode(mode);
        if mode == "empty-quota" {
            let error = ClaudeAttempt::connect_native(&mut p.store, p.attempt.id, &p.discovery)
                .err()
                .expect("Empty usage must reject the connection before a turn");
            assert!(error
                .to_string()
                .contains("quota observations are unavailable"));
            assert!(!p.root.path().join("submitted").exists());
        } else {
            let mut session = p.connect();
            session
                .start_turn(&mut p.store, "Use the reported windows")
                .unwrap();
            assert_eq!(
                session.state.quota.observations.len(),
                if mode == "weekly-only" { 1 } else { 2 }
            );
            session.interrupt(&mut p.store, Outcome::Cancelled).unwrap();
            finished(&mut session, &mut p.store);
            assert!(session.close(&mut p.store).unwrap().confirmed());
        }
    }
}

#[test]
fn new_account_windows_keep_their_id_and_enforce_their_cap_and_age() {
    let p = Project::new();
    let at = super::now().unwrap();
    let mut raw = quota_reply(10.0, 20.0);
    raw["rate_limits"]["daily"] = json!({"utilization":15,"resets_at":"2099-01-01T00:00:00Z"});
    let quota = protocol::quota(&p.discovery.account, &raw, at).unwrap();
    assert!(quota.unsupported.is_empty());
    assert_eq!(
        quota
            .display_windows
            .as_ref()
            .unwrap()
            .iter()
            .find(|w| w.window == "daily")
            .unwrap()
            .duration_minutes,
        None
    );
    let mut policy = p.policy.clone();
    policy.models[0].limits.push(QuotaLimit {
        window: "daily".into(),
        max_percent: 90.0,
        max_age_ms: 60_000,
        continue_until_reset: None,
    });
    quota.authorize(&p.attempt.assignment, &policy, at).unwrap();
    policy.models[0].limits.last_mut().unwrap().max_percent = 15.0;
    assert!(quota
        .authorize(&p.attempt.assignment, &policy, at)
        .unwrap_err()
        .is::<QuotaLimitReached>());
    policy.models[0].limits.last_mut().unwrap().max_percent = 90.0;
    assert!(quota
        .authorize(&p.attempt.assignment, &policy, at + 60_001)
        .is_err());
}

#[test]
fn account_window_aliases_merge_independently_of_field_order() {
    let p = Project::new();
    let at = super::now().unwrap();
    for name in ["daily", "monthly"] {
        for (named_used, row_used) in [(15.0, 25.0), (25.0, 15.0)] {
            let raw = json!({
                "rate_limits_available": true,
                "subscription_type": "max",
                "rate_limits": {
                    "extra_usage": {"is_enabled": false},
                    name: {"utilization": named_used, "resets_at": "2099-01-01T00:00:00Z"},
                    "limits": [{"kind": name, "group": "monthly", "scope": null,
                        "percent": row_used, "resets_at": "2099-01-01T00:00:00.500Z"}]
                }
            });
            let quota = protocol::quota(&p.discovery.account, &raw, at).unwrap();
            let mut policy = p.policy.clone();
            policy.models[0].limits = vec![QuotaLimit {
                window: name.into(),
                max_percent: 90.0,
                max_age_ms: 60_000,
                continue_until_reset: None,
            }];
            quota.authorize(&p.attempt.assignment, &policy, at).unwrap();
            assert_eq!(quota.observations.len(), 1, "{name}");
            let observed = &quota.observations[0];
            assert_eq!(observed.bucket.window, name);
            assert_eq!(observed.used_percent, 25.0);
            assert_eq!(observed.resets_ms, 4_070_908_800_000);
            let display = quota.display_windows.as_ref().unwrap();
            assert_eq!(display.len(), 1, "{name}: {display:?}");
            assert_eq!(display[0].window, name);
            assert_eq!(display[0].used_percent, Some(25.0));
            policy.models[0].limits[0].max_percent = 25.0;
            assert!(quota
                .authorize(&p.attempt.assignment, &policy, at)
                .unwrap_err()
                .is::<QuotaLimitReached>());
        }
    }
}

#[test]
fn account_window_aliases_reject_conflicting_resets_in_either_field_order() {
    for name in ["daily", "monthly"] {
        let raw = json!({
            "rate_limits_available": true,
            "subscription_type": "max",
            "rate_limits": {
                "extra_usage": {"is_enabled": false},
                name: {"utilization": 10.0, "resets_at": "2099-01-01T00:00:00Z"},
                "limits": [{"kind": name, "group": "monthly", "scope": null,
                    "percent": 20.0, "resets_at": "2099-01-01T00:00:01.001Z"}]
            }
        });
        let error = protocol::quota("fixture", &raw, 1000).unwrap_err();
        assert!(
            error.to_string().contains("different reset times"),
            "{name}: {error:#}"
        );
    }
}

#[test]
fn metadata_peer_merges_fable_usage_into_the_saved_weekly_cap() {
    let mut p = Project::new();
    let mut assignment = p.attempt.assignment.clone();
    assignment.model.model = "claude-fable-5-1".into();
    let mut policy = p.policy.clone();
    policy.models[0].model = assignment.model.clone();
    for used in [40.0, 85.0, 100.0] {
        fs::write(
            p.root.path().join("quota.json"),
            serde_json::to_vec(&fable_quota_reply(used)).unwrap(),
        )
        .unwrap();
        let discovery = fixture_discovery(
            &mut p.store,
            &p.root.path().join("claude"),
            &p.task.workspace,
        )
        .unwrap();
        let at = super::now().unwrap();
        discovery
            .quota
            .authorize(&p.attempt.assignment, &p.policy, at)
            .unwrap();
        let result = discovery.quota.authorize(&assignment, &policy, at);
        if used == 40.0 {
            result.unwrap();
        } else {
            let error = result.unwrap_err();
            let limit = error.downcast_ref::<QuotaLimitReached>().unwrap();
            assert_eq!(limit.window, "10080m");
            assert_eq!(limit.can_continue, used < 100.0);
        }
    }
    assert!(!p.root.path().join("submitted").exists());
}

#[test]
fn metadata_windows_remain_usable_when_the_peer_streams_quota_updates() {
    for key in ["seven_day", "daily"] {
        for status in ["allowed", "rejected"] {
            let mut p = Project::new();
            let mut raw = quota_reply(10.0, 20.0);
            let window = raw["rate_limits"]["seven_day"].clone();
            raw["rate_limits"]
                .as_object_mut()
                .unwrap()
                .retain(|name, _| name == "extra_usage");
            raw["rate_limits"][key] = window;
            fs::write(
                p.root.path().join("quota.json"),
                serde_json::to_vec(&raw).unwrap(),
            )
            .unwrap();
            let id = if key == "seven_day" {
                "10080m"
            } else {
                "daily"
            };
            let shared = std::sync::Arc::new(std::sync::RwLock::new(p.policy.clone()));
            shared.write().unwrap().models[0].limits.push(QuotaLimit {
                window: "daily".into(),
                max_percent: 80.0,
                max_age_ms: 60_000,
                continue_until_reset: None,
            });
            p.store.live_policy = Some(shared.clone());
            let mut session = p.connect();
            let event = json!({"status":status,"rateLimitType":key,"isUsingOverage":false,
                "unifiedWindows":{key:{"utilization":0.2,"resetsAt":4070908800_i64}}});
            fs::write(
                p.root.path().join("rate-event.json"),
                serde_json::to_vec(&event).unwrap(),
            )
            .unwrap();
            session
                .start_turn(&mut p.store, "Use reported quota windows")
                .unwrap();
            // Only metadata can create policy, even when an event contains new IDs.
            p.store.set_metadata_policy(crate::MetadataPolicy::new(
                shared.clone(),
                Box::new(|_, _| anyhow::bail!("A streamed event must not write settings")),
            ));
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                assert!(
                    Instant::now() < deadline,
                    "The peer did not report its quota"
                );
                if matches!(
                    session
                        .next_event(&mut p.store, Duration::from_millis(20))
                        .unwrap(),
                    Some(ClaudeEvent::Quota(_))
                ) {
                    break;
                }
            }
            assert!(!session.state.protocol_failed);
            assert_eq!(session.state.quota.observations.len(), 1);
            if status == "allowed" {
                assert_eq!(session.state.turn_status, Some(TurnStatus::Running));
                session.interrupt(&mut p.store, Outcome::Cancelled).unwrap();
            } else {
                let error = p.store.quota_stop_error(p.attempt.id).unwrap().unwrap();
                let limit = error.downcast_ref::<QuotaLimitReached>().unwrap();
                assert_eq!(limit.window, id);
                assert!(!limit.can_continue);
            }
            finished(&mut session, &mut p.store);
            assert!(session.close(&mut p.store).unwrap().confirmed());
            // A later cached metadata read must not erase explicit exhaustion.
            let mut reopened = Store::open(&p.store.path).unwrap();
            let fresh =
                fixture_discovery(&mut reopened, &p.discovery.executable, &p.task.workspace)
                    .unwrap();
            let result = fresh.quota.authorize(
                &p.attempt.assignment,
                &shared.read().unwrap(),
                super::now().unwrap(),
            );
            if status == "rejected" {
                assert!(result.unwrap_err().is::<QuotaLimitReached>());
            } else {
                result.unwrap();
            }
        }
    }
}

#[test]
fn claude_fast_is_rejected_for_a_legacy_attempt() {
    let mut p = Project::new();
    p.attempt
        .assignment
        .selection
        .as_mut()
        .unwrap()
        .preferences
        .speed = Speed::Fast;
    p.discovery.quota.credits_enabled = Some(true);
    p.store.db.execute("UPDATE attempts SET data=json_set(data,'$.assignment.selection.preferences.speed','fast') WHERE id=?1", [p.attempt.id]).unwrap();
    assert!(p
        .discovery
        .quota
        .authorize(&p.attempt.assignment, &p.policy, super::now().unwrap())
        .is_err());
    assert!(ClaudeAttempt::connect_native(&mut p.store, p.attempt.id, &p.discovery).is_err());
    assert!(!p.root.path().join("submitted").exists());
}

#[test]
fn claude_extra_billing_is_blocked_even_with_confirmed_credit_metadata() {
    let p = Project::new();
    let at = super::now().unwrap();
    for enabled in [None, Some(false), Some(true)] {
        let mut quota = p.discovery.quota.clone();
        quota.credits_enabled = enabled;
        quota.overage.as_mut().unwrap().disabled = false;
        assert!(quota
            .authorize(&p.attempt.assignment, &p.policy, at)
            .is_err());
    }
}

#[test]
fn unconfigured_account_meters_are_display_only_for_opus_and_fable() {
    let p = Project::new();
    let at = super::now().unwrap();
    let key = "seven_day_overage_included";
    let mut usage = fable_quota_reply(7.0);
    usage["rate_limits"][key] = json!({"utilization":7.0,"resets_at":"2099-01-01T00:00:00Z"});
    let parsed = protocol::quota(&p.discovery.account, &usage, at).unwrap();
    for model in ["claude-opus-5-5", "claude-fable-5-1"] {
        let mut assignment = p.attempt.assignment.clone();
        assignment.model.model = model.into();
        let mut policy = p.policy.clone();
        policy.models[0].model = assignment.model.clone();
        assert!(!policy.has_unconfigured_quota(&parsed.observations));
        for source in ["usage", "event"] {
            let event = json!({"status":"allowed","rateLimitType":"five_hour","isUsingOverage":false,
            "unifiedWindows":{
                "five_hour":{"utilization":0.05,"resetsAt":4070908800_i64},
                "seven_day":{"utilization":0.07,"resetsAt":4070908800_i64},
                key:{"utilization":0.07,"resetsAt":4070908800_i64}
            }});
            let quota = if source == "usage" {
                parsed.clone()
            } else {
                protocol::rate_event(&p.discovery.account, &event, at)
                    .unwrap()
                    .merge(Some(parsed.clone()), at)
            };
            quota.authorize(&assignment, &policy, at).unwrap();
            // Admission also runs directly on observations when creating a lease.
            crate::policy::authorize(&policy, &assignment, &quota.observations, at).unwrap();
            let display = quota.display_windows.as_ref().unwrap();
            assert!(display.iter().any(|w| w.window == key
                && w.used_percent
                    .is_some_and(|used| (used - 7.0).abs() < 0.001)));
            assert_eq!(policy.models[0].limits.len(), 2);
            let mut stale = quota.clone();
            for observation in &mut stale.observations {
                observation.observed_ms = at - 61_000;
            }
            assert!(stale.refresh_required(&assignment, &policy, at));
            // Even 100% on an unconfigured meter is not an explicit rejection.
            let mut full = quota.clone();
            let meter = full
                .observations
                .iter_mut()
                .find(|o| o.bucket.window == key)
                .unwrap();
            meter.used_percent = 100.0;
            meter.observed_ms = at - 61_000;
            full.authorize(&assignment, &policy, at).unwrap();
            let mut rejected = event.clone();
            rejected["status"] = json!("rejected");
            rejected["rateLimitType"] = json!(key);
            let rejected = protocol::rate_event(&p.discovery.account, &rejected, at)
                .unwrap()
                .merge(Some(quota), at);
            assert!(rejected.authorize(&assignment, &policy, at).is_err());
            // A cached usage response cannot erase a rejection of the same window.
            let cached = parsed.clone().merge(Some(rejected), at + 1);
            assert!(cached.authorize(&assignment, &policy, at + 1).is_err());
        }
    }
    // Display-only windows cannot provide admission evidence on their own.
    let mut only_extra = parsed;
    only_extra.observations.retain(|o| o.bucket.window == key);
    assert!(only_extra
        .authorize(&p.attempt.assignment, &p.policy, at)
        .is_err());
}

#[test]
fn recorded_approval_wait_snapshot_keeps_disabled_billing_after_cached_usage() {
    let p = Project::new();
    let account = &p.discovery.account;
    // Task 13, attempt 27: billing/Fable evidence preceded the rate event by 60,134 ms.
    let billing_at = 1_793_888_159_337;
    let event_at = 1_793_888_219_471;
    let initial = protocol::quota(account, &fable_quota_reply(0.0), billing_at).unwrap();
    let event = json!({"status":"allowed","rateLimitType":"five_hour","isUsingOverage":false,
    "unifiedWindows":{
        "five_hour":{"utilization":0.01,"resetsAt":4070908800_i64},
        "seven_day":{"utilization":0.08,"resetsAt":4070908800_i64}
    }});
    let merged = protocol::rate_event(account, &event, event_at)
        .unwrap()
        .merge(Some(initial), event_at);
    // Exercise the same serialized shape as provider_snapshots/provider_states.
    let snapshot: ClaudeQuota =
        serde_json::from_value(serde_json::to_value(merged).unwrap()).unwrap();
    assert_eq!(snapshot.overage.as_ref().unwrap().observed_ms, billing_at);
    assert_eq!(
        snapshot.fable_weekly.as_ref().unwrap().observed_ms,
        billing_at
    );
    assert!(snapshot
        .observations
        .iter()
        .all(|o| o.observed_ms == event_at));
    assert_eq!(
        snapshot
            .observations
            .iter()
            .map(|o| o.used_percent)
            .collect::<Vec<_>>(),
        vec![1.0, 8.0]
    );
    snapshot
        .authorize(&p.attempt.assignment, &p.policy, event_at)
        .unwrap();
    assert!(!snapshot.refresh_required(&p.attempt.assignment, &p.policy, event_at));
    let mut cached = quota_reply(1.0, 8.0);
    cached["subscription_type"] = json!("max");
    let windows = cached["rate_limits"].as_object_mut().unwrap();
    windows.remove("extra_usage");
    windows.remove("limits");
    let cached = protocol::quota(account, &cached, event_at + 22)
        .unwrap()
        .merge(Some(snapshot), event_at + 22);
    assert_eq!(cached.credits_enabled, Some(false));
    assert_eq!(cached.overage.as_ref().unwrap().observed_ms, billing_at);
    assert_eq!(
        cached.fable_weekly.as_ref().unwrap().observed_ms,
        billing_at
    );
    cached
        .authorize(&p.attempt.assignment, &p.policy, event_at + 22)
        .unwrap();
}

#[test]
fn state_saved_with_deferred_turns_still_reads() -> Result<()> {
    let mut p = Project::new();
    let mut session = p.connect();
    let mut saved = serde_json::to_value(session.state())?;
    saved["deferred_turns"] = json!(["earlier-turn"]);
    let state: crate::claude::ClaudeState = serde_json::from_value(saved)?;
    assert_eq!(state.attempt_id, p.attempt.id);
    session.abort(&mut p.store, Outcome::Cancelled)?;
    Ok(())
}

#[test]
fn billing_checks_come_before_a_generic_usage_block() {
    let p = Project::new();
    let at = super::now().unwrap();
    let blocked = ClaudeQuota {
        blocked: true,
        block_reason: Some("a Claude rate limit event reported status unknown".into()),
        overage: Some(protocol::OverageEvidence {
            disabled: false,
            observed_ms: at,
        }),
        ..p.discovery.quota.clone()
    };
    let error = blocked
        .authorize(&p.attempt.assignment, &p.policy, at)
        .unwrap_err();
    assert_eq!(error.to_string(), "Claude additional billing is enabled");
    let billing_off = ClaudeQuota {
        overage: p.discovery.quota.overage.clone(),
        ..blocked
    };
    let error = billing_off
        .authorize(&p.attempt.assignment, &p.policy, at)
        .unwrap_err();
    assert!(
        error.to_string().starts_with("Claude usage is blocked"),
        "{error}"
    );
}

#[test]
fn unavailable_limits_block_the_turn_without_recommending_another_cli() {
    let mut p = Project::new();
    let check =
        crate::providers::compatibility::Check::new(crate::providers::Provider::Claude, "2.1.325");
    let mut usage = quota_reply(1.0, 2.0);
    for limits in [Value::Null, json!("invalid")] {
        usage["rate_limits"] = limits;
        let mut reads = 0;
        let error = super::claude_attempt::checked_quota(
            &check,
            &mut p.store,
            &p.discovery.account,
            || {
                reads += 1;
                Ok(usage.clone())
            },
        )
        .expect_err("Absent or malformed limits must block the turn");
        assert_eq!(reads, if usage["rate_limits"].is_null() { 2 } else { 1 });
        assert_eq!(
            error.is::<crate::policy::QuotaRefreshRequired>(),
            usage["rate_limits"].is_null()
        );
        assert_eq!(
            error.is::<crate::providers::CompatibilityError>(),
            !usage["rate_limits"].is_null()
        );
    }
    let mut denied = [json!({"rate_limits_available":false})].into_iter();
    assert!(super::claude_attempt::checked_quota(
        &check,
        &mut p.store,
        &p.discovery.account,
        || { Ok(denied.next().expect("Never retry a rejected billing path")) }
    )
    .is_err());
    let mut replies = [
        json!({"subscription_type":"pro","rate_limits_available":true}),
        quota_reply(1.0, 2.0),
    ]
    .into_iter();
    super::claude_attempt::checked_quota(&check, &mut p.store, &p.discovery.account, || {
        Ok(replies.next().expect("Only one retry is allowed"))
    })
    .expect("The second read supplies both limits and billing evidence");
    assert!(replies.next().is_none());
}
