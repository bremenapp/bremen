use super::*;
use crate::antigravity::isolation::Profile;
#[path = "tests/conformance.rs"]
mod conformance;
use crate::provider_io::JsonLines;
use crate::supervisor::ProcessCommand;
use crate::supervisor::RunningProcess;
use crate::Billing;
use crate::Effort;
use crate::EffortSupport;
use crate::ExecutionPreferences;
use crate::ExecutionSelection;
use crate::ModelId;
use crate::ModelPolicy;
use crate::Policy;
use crate::QuotaLimit;
use crate::RoleBinding;
use crate::Speed;
use crate::Task;
use crate::TaskState;
use std::collections::VecDeque;
use std::fs;
use std::process::Command;

fn quota_value(remaining: f64) -> Value {
    json!({"groups":[{"name":"Gemini Models","buckets":[{"id":"gemini-weekly","window":"weekly","remaining_fraction":remaining,"reset_time":"2030-01-08T00:00:00Z"}]}]})
}
fn assignment() -> Assignment {
    Assignment {
        purpose: None,
        model: ModelId {
            provider: "google".into(),
            account: "fixture".into(),
            product: "antigravity-cli".into(),
            model: "gemini-fixture".into(),
        },
        selection: Some(ExecutionSelection {
            preferences: ExecutionPreferences::default(),
            effort: Effort::ModelDefined,
            reason: "fixture execution selection".into(),
        }),
        role: "implementation".into(),
        crew: None,
        billing: Billing::Subscription,
        writes_workspace: true,
    }
}
fn policy(a: &Assignment) -> Policy {
    Policy {
        account_credits: Default::default(),
        revision: "fixture".into(),
        models: vec![ModelPolicy {
            model: a.model.clone(),
            allow_workspace_write: true,
            limits: vec![QuotaLimit {
                continue_until_reset: None,
                window: "gemini-weekly".into(),
                max_percent: 80.,
                max_age_ms: 60_000,
            }],
        }],
    }
}
#[test]
fn model_defined_effort_rejects_a_separate_level_before_launch() {
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("workspace");
    fs::create_dir(&workspace).unwrap();
    let mut store = Store::open(&root.path().join("state.sqlite")).unwrap();
    let task = store
        .create_task("respect adapter effort support", &workspace)
        .unwrap();
    let mut a = assignment();
    a.selection.as_mut().unwrap().effort = Effort::Level("high".into());
    let quota = protocol::quota("fixture", &quota_value(0.9), super::now().unwrap()).unwrap();
    let discovery = AntigravityDiscovery {
        rehearsal: None,
        role_tools: false,
        unverified: Vec::new(),
        model_catalog: crate::providers::Provider::Antigravity.model_catalog(),
        cli_version: CLI_VERSION.into(),
        executable: root.path().join("must-not-launch"),
        account: a.model.account.clone(),
        models: vec![a.model.model.clone()],
        quota,
    };
    assert_eq!(
        discovery.capabilities()[0].effort,
        EffortSupport::ModelDefined
    );
    let attempt = store
        .start_attempt(
            task.id,
            a.clone(),
            &policy(&a),
            &discovery.quota.observations,
            "fixture",
        )
        .unwrap();
    assert!(AntigravityAttempt::connect_native(&mut store, attempt.id, &discovery).is_err());
    assert!(store.process(attempt.id).unwrap().is_none());
}

#[test]
fn unadvertised_speeds_are_hidden_and_rejected_at_save_and_launch() {
    for speed in [Speed::Fast, Speed::Ultrafast] {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        fs::create_dir(&workspace).unwrap();
        let mut store = Store::open(&root.path().join("state.sqlite")).unwrap();
        let mut a = assignment();
        a.model.model = "gemini-3.8-flash-low".into();
        let discovery = AntigravityDiscovery {
            rehearsal: None,
            role_tools: false,
            unverified: Vec::new(),
            model_catalog: crate::providers::Provider::Antigravity.model_catalog(),
            cli_version: CLI_VERSION.into(),
            executable: root.path().join("must-not-launch"),
            account: a.model.account.clone(),
            models: vec![a.model.model.clone()],
            quota: protocol::quota("fixture", &quota_value(0.9), super::now().unwrap()).unwrap(),
        };
        let catalog = discovery.capabilities();
        let screen = serde_json::to_value(&catalog[0]).unwrap();
        assert_eq!(screen["speeds"], json!([]));
        assert_eq!(screen["unavailable_speeds"], json!([]));
        catalog[0].validate_speed(Speed::Standard).unwrap();
        assert!(catalog[0].validate_speed(speed).is_err());

        let lead = store
            .roles()
            .unwrap()
            .into_iter()
            .find(|r| r.definition.name == "Lead")
            .unwrap();
        let mut definition = lead.definition.clone();
        definition.model = Some(a.model.clone());
        definition.effort = Some(Effort::ModelDefined);
        let lead = store
            .update_role(lead.reference, definition.clone(), &catalog)
            .unwrap();
        let crew = store
            .create_crew_from_roles(
                "Antigravity crew".into(),
                &[RoleBinding {
                    role: lead.reference,
                    required: false,
                }],
                None,
                &catalog,
            )
            .unwrap();
        definition.speed = speed;
        assert!(store
            .update_role(lead.reference, definition.clone(), &catalog)
            .is_err());
        definition.name = "Unsupported speed".into();
        assert!(store.create_role(definition, &catalog).is_err());
        assert_eq!(store.crew_revision(crew.reference).unwrap(), crew);

        // Simulate a stale configuration that previously admitted this speed.
        // Current adapter evidence must reject it before any process starts.
        let stale = store.default_crew().unwrap();
        let mut config = stale.config;
        for role in &mut config.roles {
            role.execution.speed = Some(speed);
        }
        store
            .db
            .execute(
                "UPDATE team_revisions SET data=?3 WHERE team_id=?1 AND revision=?2",
                rusqlite::params![
                    stale.reference.id,
                    stale.reference.revision,
                    serde_json::to_string(&config).unwrap()
                ],
            )
            .unwrap();
        let task = store
            .create_task("reject unsupported speed", &workspace)
            .unwrap();
        a.selection.as_mut().unwrap().preferences.speed = speed;
        let mut p = policy(&a);
        p.set_credits(crate::providers::Provider::Claude, &a.model.account, true); // Claude's opt-in grants nothing to Antigravity.
        let attempt = store
            .start_attempt(task.id, a, &p, &discovery.quota.observations, "fixture")
            .unwrap();
        let error = AntigravityAttempt::connect_native(&mut store, attempt.id, &discovery)
            .err()
            .expect("unadvertised speed must fail");
        assert!(error.to_string().contains("speed"), "{error:#}");
        assert!(store.process(attempt.id).unwrap().is_none());
    }
}

#[test]
fn subscription_identity_is_hashed_and_auth_changes_fail_closed() {
    let line = b"I1001 14:19:15.123456       1 server_oauth.go:198] applyAuthResult: email=Test@example.invalid, authMethod=consumer, quotaProject=";
    let v = protocol::diagnostic(line).unwrap().unwrap();
    let moved = String::from_utf8(line.to_vec())
        .unwrap()
        .replace(":198]", ":224]");
    assert_eq!(
        protocol::diagnostic(moved.as_bytes()).unwrap(),
        Some(v.clone())
    );
    for location in ["", "unknown", "224 other.go:12"] {
        assert!(
            protocol::diagnostic(moved.replace(":224]", &format!(":{location}]")).as_bytes())
                .is_err()
        );
    }
    assert!(protocol::diagnostic(moved.replace("consumer", "enterprise").as_bytes()).is_err());
    assert!(protocol::diagnostic(format!("{moved}paid-project").as_bytes()).is_err());
    assert!(!v.to_string().contains("example"));
    assert_eq!(v["account"].as_str().unwrap().len(), 64);
    assert!(protocol::diagnostic(b"unrelated model diagnostics")
        .unwrap()
        .is_none());
    assert!(protocol::diagnostic(
        &String::from_utf8(line.to_vec())
            .unwrap()
            .replace("consumer", "enterprise")
            .into_bytes()
    )
    .is_err());
    let mut account = None;
    protocol::same_account(&mut account, &v).unwrap();
    protocol::same_account(&mut account, &v).unwrap();
    assert!(protocol::same_account(&mut account, &json!({"account":"different"})).is_err());
}
#[test]
fn all_applicable_quota_windows_and_credits_must_be_known() {
    let a = assignment();
    let p = policy(&a);
    let q = protocol::quota("fixture", &quota_value(0.9), 1000).unwrap();
    q.authorize(&a, &p, 1000).unwrap();
    assert!(q.authorize(&a, &p, 61_001).is_err());
    assert!(protocol::quota("fixture", &quota_value(0.1), 1000)
        .unwrap()
        .authorize(&a, &p, 1000)
        .is_err());
    for v in [
        json!({}),
        quota_value(1.1),
        {
            let mut v = quota_value(0.9);
            v["groups"][0]["buckets"]
                .as_array_mut()
                .unwrap()
                .push(json!({"id":"five-hour"}));
            v
        },
        {
            let mut v = quota_value(0.9);
            v["groups"][0]["buckets"][0]
                .as_object_mut()
                .unwrap()
                .remove("reset_time");
            v
        },
    ] {
        assert!(protocol::quota("fixture", &v, 1000).is_err());
    }
    let config = json!({"config":{"useG1Credits":false,"toolPermission":"strict","modelProvider":"","gcp":null,"statusLine":null,"title":null,"allowNonWorkspaceAccess":false,"customModelsConfig":null,
        "permissions":{"deny":["command(*)","unsandboxed(*)","write_file(*)","read_url(*)","mcp(*)","execute_url(*)"]}}});
    for native in [false, true] {
        let mut config = config.clone();
        if native {
            config["config"]["permissions"]["deny"] = json!(["mcp(*)", "execute_url(*)"]);
        }
        protocol::settings(&config, native).unwrap();
        if native {
            assert!(protocol::settings(&config, false).is_err());
        }
        for key in ["useG1Credits", "allowNonWorkspaceAccess"] {
            let mut changed = config.clone();
            changed["config"][key] = true.into();
            assert_eq!(
                protocol::settings(&changed, native).is_err(),
                key == "useG1Credits" || !native
            );
        }
        if native {
            // A policy that keeps the CLI's own sandbox on would fail every command.
            let mut sandboxed = config.clone();
            sandboxed["config"]["enableTerminalSandbox"] = true.into();
            assert!(protocol::settings(&sandboxed, true).is_err());
            sandboxed["config"]["enableTerminalSandbox"] = false.into();
            protocol::settings(&sandboxed, true).unwrap();
        }
        let mut missing = config;
        missing["config"]
            .as_object_mut()
            .unwrap()
            .remove("useG1Credits");
        assert!(protocol::settings(&missing, native).is_err());
    }
}
#[test]
// The latest read is the usage, after a reopen too, and a moved reset is a
// new window rather than an anomaly.
fn the_latest_read_replaces_saved_usage_across_reopen() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("state.sqlite");
    let mut store = Store::open(&path).unwrap();
    let q = protocol::quota("fixture", &quota_value(0.1), 1000).unwrap();
    store
        .merge_provider_snapshot("google:antigravity-cli", "fixture", |old| {
            Ok(q.merge(old, 1000))
        })
        .unwrap();
    drop(store);
    let mut store = Store::open(&path).unwrap();
    let q = protocol::quota("fixture", &quota_value(0.99), 2000).unwrap();
    let q = store
        .merge_provider_snapshot("google:antigravity-cli", "fixture", |old| {
            Ok(q.merge(old, 2000))
        })
        .unwrap();
    assert!(q.observations[0].used_percent < 2.);
    q.authorize(&assignment(), &policy(&assignment()), 2000)
        .unwrap();
    let mut next = protocol::quota("fixture", &quota_value(0.99), 3000).unwrap();
    next.observations[0].resets_ms += 60_000;
    next.merge(Some(q), 3000)
        .authorize(&assignment(), &policy(&assignment()), 3000)
        .unwrap();
}
#[test]
fn cumulative_tokens_include_cache_without_double_counting_reasoning() {
    let v = json!({"usage":{"input_tokens":278,"cache_read_tokens":30214,"output_tokens":20,"thinking_tokens":16,"total_tokens":298}});
    let u = protocol::usage("session", "gemini-fixture", &v)
        .unwrap()
        .unwrap();
    assert_eq!(u.input_tokens, Some(30492));
    assert_eq!(u.output_tokens, Some(20));
    assert_eq!(u.reasoning_output_tokens, Some(16));
    assert!(!u.is_final);
    assert!(protocol::usage("s", "m", &json!({})).unwrap().is_none());
    let mut v = v;
    v["usage"]["thinking_tokens"] = 21.into();
    assert!(protocol::usage("s", "m", &v).is_err());
}
#[test]
fn saved_permission_denials_are_read_from_the_observed_headless_frames() {
    // CLI 1.4.7, reproduced against a local fake model endpoint (#294).
    let step = json!({"conversation_id":"c","step_index":2,"state":"ERROR","step_type":"tool","tool_name":"run_command","duration_seconds":0.406874,"tool_info":{"name":"run_command","parameters":{"CommandLine":"touch marker.txt"},"error":{"type":"TOOL_ERROR","message":"permission check failed for command \"touch marker.txt\": user denied permission to run command:\ntouch marker.txt\nDo not attempt to circumvent this denial by rephrasing the command, using alternative tools/scripts (e.g. python, sh, curl), or accessing the same target resource. Proceed without performing this action."}}});
    let result = json!({"conversation_id":"c","status":"SUCCESS","response":"","duration_seconds":0.489608,"num_turns":1,"usage":{"input_tokens":1,"output_tokens":1,"thinking_tokens":0,"cache_read_tokens":0,"total_tokens":2},"denied_actions":[{"action":"command","display_name":"RunCommand"}]});
    assert!(protocol::permission_denied(&step));
    let mut failed = step;
    failed["tool_info"]["error"]["message"] = "tool call denied by pre-tool hook".into();
    assert!(!protocol::permission_denied(&failed));
    let actions = protocol::denied_actions(&result).unwrap();
    assert_eq!(actions, ["command"]);
    assert_eq!(
        protocol::denial_report(&actions, &["touch marker.txt".into()]).unwrap(),
        "Antigravity denied a command outside the saved permissions: `touch marker.txt`. \
         Allow it in Antigravity's permissions or change the approach."
    );
    assert_eq!(
        protocol::denial_report(&actions, &[]).unwrap(),
        "Antigravity denied a command outside the saved permissions. \
         Allow it in Antigravity's permissions or change the approach."
    );
    assert_eq!(
        protocol::denial_report(
            &["command".into(), "write_file".into(), "command".into()],
            &["a".into(), "b".into()]
        )
        .unwrap(),
        "Antigravity denied commands and a `write_file` action outside the saved permissions: \
         `a`, `b`. Allow it in Antigravity's permissions or change the approach."
    );
    assert!(protocol::denied_actions(&json!({"response":"x"}))
        .unwrap()
        .is_empty());
    assert!(protocol::denial_report(&[], &["a".into()]).is_none());
    assert!(protocol::denied_actions(&json!({"denied_actions":[{}]})).is_err());
}
#[test]
fn sandbox_blocks_workspace_and_settings_writes_and_child_commands() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path().canonicalize().unwrap();
    let private = root.join("private");
    fs::create_dir_all(private.join("config")).unwrap();
    fs::create_dir_all(private.join("antigravity-cli")).unwrap();
    let settings = private.join("antigravity-cli/settings.json");
    fs::write(&settings, "original").unwrap();
    let outside = root.join("outside");
    fs::write(&outside, "original").unwrap();
    let profile = isolation::sandbox(Path::new("/bin/bash"), &private).unwrap();
    let script = r#"printf changed > "$1"; printf changed > "$2"; /usr/bin/touch "$3"; printf allowed > "$4""#;
    let out = Command::new("/usr/bin/sandbox-exec")
        .args(["-p", &profile, "/bin/bash", "-c", script, "fixture"])
        .arg(&settings)
        .arg(&outside)
        .arg(private.join("child-output"))
        .arg(private.join("allowed"))
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(fs::read_to_string(settings).unwrap(), "original");
    assert_eq!(fs::read_to_string(outside).unwrap(), "original");
    assert!(!private.join("child-output").exists());
    assert_eq!(
        fs::read_to_string(private.join("allowed")).unwrap(),
        "allowed"
    );
}
struct SessionFixture {
    _root: tempfile::TempDir,
    store: Store,
    task: Task,
    session: AntigravityAttempt,
    socket: PathBuf,
}
impl SessionFixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        fs::create_dir(&workspace).unwrap();
        let mut store = Store::open(&root.path().join("tasks.sqlite")).unwrap();
        let task = store.create_task("protocol fixture", &workspace).unwrap();
        // The echo peer keeps no conversation database, so nothing is saved on close.
        let mut a = assignment();
        a.writes_workspace = false;
        let p = policy(&a);
        let q = protocol::quota("fixture", &quota_value(0.9), super::now().unwrap()).unwrap();
        let attempt = store
            .start_attempt(task.id, a.clone(), &p, &q.observations, "protocol fixture")
            .unwrap();
        let mut command = ProcessCommand::new("/usr/bin/python3".into());
        command.args = [
            "-I",
            "-u",
            "-c",
            "import sys\nfor line in sys.stdin:\n print(line, end='', flush=True)",
        ]
        .map(Into::into)
        .to_vec();
        let mut running = RunningProcess::spawn(&mut store, attempt.id, command).unwrap();
        let mut wire = JsonLines::try_new(
            running.take_stdin().unwrap(),
            running.take_stdout().unwrap(),
            running.take_stderr().unwrap(),
        )
        .unwrap();
        wire.observe_diagnostics(protocol::diagnostic);
        let state = AntigravityState {
            attempt_id: attempt.id,
            cli_version: CLI_VERSION.into(),
            account: "fixture".into(),
            session_id: "fixture-session".into(),
            turn_status: Some(TurnStatus::Running),
            turns_started: 1,
            reported_turns: 0,
            quota: q,
            usage: None,
            usage_current: false,
            isolation_verified: true,
            protocol_failed: false,
            turn_id: Some(format!("fixture-session:{}:1", attempt.id)),
            fully_idle: false,
            settled_turn: None,
            deferred_turns: Vec::new(),
            profile_id: None,
            session_ready: false,
            session_workspace: None,
            conversation_usage: None,
            last_tool_step: None,
            resumed: false,
        };
        store
            .activate_provider_turn(attempt.id, &state, &p, &state.quota.observations, || Ok(()))
            .unwrap();
        let socket = root.path().join("g");
        let session = AntigravityAttempt {
            tools: None,
            running: Some(running),
            wire,
            profile: Profile::try_new(Path::new("/bin/bash")).unwrap(),
            assignment: a,
            policy: p,
            state,
            session_instruction_bytes: 0,
            events: VecDeque::new(),
            native: native::NativeState::new(bridge::Bridge::bind(&socket).unwrap()),
            usage_baseline: None,
        };
        Self {
            _root: root,
            store,
            task,
            session,
            socket,
        }
    }
    /// The gate script's Stop hook for the running turn: the peer runs no tools.
    fn stop_hook(&mut self) {
        use std::io::{Read, Write};
        let brain = self
            .session
            .profile
            .root
            .join("antigravity-cli/brain/fixture-session");
        let hook = json!({"conversationId":"fixture-session","modelName":self.session.assignment.model.model,
            "workspacePaths":[self.session.profile.cwd],"artifactDirectoryPath":brain,
            "transcriptPath":brain.join(".system_generated/logs/transcript_full.jsonl"),
            "executionNum":0,"fullyIdle":true,"terminationReason":"TERMINAL_STEP_TYPE"});
        let mut peer = std::os::unix::net::UnixStream::connect(&self.socket).unwrap();
        peer.write_all(hook.to_string().as_bytes()).unwrap();
        peer.shutdown(std::net::Shutdown::Write).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !self.session.native.stop_seen {
            assert!(Instant::now() < deadline, "the stop hook was not observed");
            self.session
                .next_event(&mut self.store, Duration::from_millis(20))
                .unwrap();
        }
        let mut reply = Vec::new();
        peer.read_to_end(&mut reply).unwrap();
        assert_eq!(reply, bridge::STOP);
    }
    fn confirm(&mut self) {
        let receipt = AgentStop {
            scope: crate::StopScope::OwnedProcesses,
            attempt_id: self.session.state.attempt_id,
            turn_id: self.session.state.turn_id.clone().unwrap(),
            external_writers_stopped: false,
            detail: "the fixture peer starts no tools or processes".into(),
        };
        self.session
            .confirm_native_stop(&mut self.store, &receipt)
            .unwrap();
    }
    fn send(&mut self, value: Value) -> Result<()> {
        self.session.wire.send(&value)?;
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if matches!(
                self.session
                    .next_event(&mut self.store, Duration::from_millis(50))?,
                Some(AntigravityEvent::Turn { .. })
            ) {
                return Ok(());
            }
        }
        anyhow::bail!("fixture did not complete")
    }
    fn result(turns: u64, usage: bool) -> Value {
        let mut v = json!({"event":"result","result":{"conversation_id":"fixture-session","status":"SUCCESS","num_turns":turns,"response":"done"}});
        if usage {
            v["result"]["usage"] = json!({"input_tokens":10*turns,"cache_read_tokens":20*turns,"output_tokens":5*turns,"thinking_tokens":turns,"total_tokens":15*turns});
        }
        v
    }
    fn next_turn(&mut self) {
        self.session.native.clear_turn().unwrap();
        self.session.state.turn_status = Some(TurnStatus::Running);
        self.session.state.turns_started += 1;
        self.session.state.usage_current = false;
        self.session.state.fully_idle = false;
        self.session.state.settled_turn = None;
        self.session.state.turn_id = Some(format!(
            "fixture-session:{}:{}",
            self.session.state.attempt_id, self.session.state.turns_started
        ));
        self.store
            .activate_provider_turn(
                self.session.state.attempt_id,
                &self.session.state,
                &self.session.policy,
                &self.session.state.quota.observations,
                || Ok(()),
            )
            .unwrap();
    }
}
#[test]
fn results_replace_one_cumulative_meter_and_missing_last_usage_stays_incomplete() {
    for complete in [true, false] {
        let mut p = SessionFixture::new();
        p.stop_hook();
        p.send(SessionFixture::result(1, true)).unwrap();
        p.next_turn();
        p.stop_hook();
        p.send(SessionFixture::result(2, complete)).unwrap();
        p.confirm();
        assert!(p.session.close(&mut p.store).unwrap().confirmed());
        let report = p.store.report(p.task.id).unwrap();
        assert_eq!(report.attempts[0].usage.len(), 1);
        assert_eq!(
            report.tokens[0].tokens.input_tokens,
            Some(if complete { 60 } else { 30 })
        );
        assert_eq!(report.tokens[0].tokens.incomplete, !complete);
    }
}
#[test]
fn foreign_session_native_tools_and_regressing_counters_keep_ownership() {
    for mode in ["foreign", "native", "regression", "nonterminal"] {
        let mut p = SessionFixture::new();
        p.send(SessionFixture::result(1, true)).unwrap();
        p.next_turn();
        let mut v = SessionFixture::result(2, true);
        match mode {
            "foreign" => v["result"]["conversation_id"] = "foreign".into(),
            "native" => {
                v = json!({"event":"step_update","step_update":{"conversation_id":"fixture-session","step_type":"run_command","tool_name":"run_command"}})
            }
            "regression" => v["result"]["usage"]["input_tokens"] = 0.into(),
            "nonterminal" => v["result"]["status"] = "RUNNING".into(),
            _ => unreachable!(),
        }
        assert!(p.send(v).is_err());
        assert!(p.session.state.protocol_failed);
        assert!(!p
            .session
            .abort(&mut p.store, Outcome::Failed)
            .unwrap()
            .confirmed());
        assert_eq!(p.store.task(p.task.id).unwrap().state, TaskState::Blocked);
    }
}
#[test]
fn finish_tool_progress_is_data_and_completes_the_turn() {
    let mut p = SessionFixture::new();
    for state in ["ACTIVE", "DONE"] {
        p.session.handle(&mut p.store,json!({"event":"step_update","step_update":{"conversation_id":"fixture-session","step_index":0,"step_type":"tool","state":state,"tool_name":"finish","tool_info":{"name":"finish","parameters":{"actions":[]}}}})).unwrap();
        assert_eq!(p.session.state.turn_status, Some(TurnStatus::Running));
    }
    p.stop_hook();
    p.send(SessionFixture::result(1, true)).unwrap();
    p.confirm();
    assert!(p.session.close(&mut p.store).unwrap().confirmed());
    let report = p.store.report(p.task.id).unwrap();
    assert_eq!(report.attempts[0].attempt.outcome, Some(Outcome::Succeeded));
    assert!(!report.tokens[0].tokens.incomplete);
}

#[test]
fn truncated_or_oversized_auth_diagnostics_are_not_clean_eof() {
    use std::process::Stdio;
    for size in [8, 65537] {
        let mut child = Command::new("/usr/bin/python3")
            .args([
                "-I",
                "-u",
                "-c",
                &format!("import sys; sys.stderr.write('x'*{size}); sys.stderr.flush()"),
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut wire = JsonLines::try_new(
            child.stdin.take().unwrap(),
            child.stdout.take().unwrap(),
            child.stderr.take().unwrap(),
        )
        .unwrap();
        wire.observe_diagnostics(protocol::diagnostic);
        wire.close_input();
        assert!(wire.next(Duration::from_secs(5)).is_err());
        assert!(!wire.output_closed());
        child.wait().unwrap();
    }
}

#[test]
fn approval_drain_waits_for_partial_frames_and_rejects_eof() {
    use std::process::Stdio;
    for complete in [false, true] {
        let mut p = SessionFixture::new();
        let result = serde_json::to_string(&SessionFixture::result(1, false)).unwrap();
        let mut child = Command::new("/usr/bin/python3")
            .args([
                "-I", "-u", "-c",
                "import sys\nmessage=sys.argv[1]\nsys.stdout.write(message[:9]); sys.stdout.flush()\nif sys.stdin.readline():\n sys.stdout.write(message[9:]+'\\n'); sys.stdout.flush()\n sys.stdin.read()",
                &result,
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        p.session.wire = JsonLines::try_new(
            child.stdin.take().unwrap(),
            child.stdout.take().unwrap(),
            child.stderr.take().unwrap(),
        )
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !p.session.wire.has_partial_frame() {
            assert!(Instant::now() < deadline);
            assert!(p
                .session
                .wire
                .next(Duration::from_millis(20))
                .unwrap()
                .is_none());
        }
        // The peer keeps the frame unfinished until explicitly released. Each
        // poll stays bounded so the host can still process cancellation.
        for _ in 0..2 {
            let (event, idle) = p
                .session
                .poll_event(&mut p.store, Duration::from_millis(20), true)
                .unwrap();
            assert!(event.is_none());
            assert!(!idle);
        }
        if complete {
            p.session.wire.send(&json!("release")).unwrap();
            let (event, idle) = p
                .session
                .poll_event(&mut p.store, Duration::from_secs(5), true)
                .unwrap();
            assert!(matches!(event, Some(AntigravityEvent::Turn { .. })));
            assert!(!idle);
            assert!(
                p.session
                    .poll_event(&mut p.store, Duration::from_millis(20), true)
                    .unwrap()
                    .1
            );
        }
        p.session.wire.close_input();
        child.wait().unwrap();
        if let Ok((event, idle)) =
            p.session
                .poll_event(&mut p.store, Duration::from_millis(20), true)
        {
            assert!(event.is_none());
            assert!(!idle);
        }
        assert!(p
            .session
            .poll_event(&mut p.store, Duration::from_millis(20), true)
            .is_err());
        assert!(p.session.state.protocol_failed);
    }
}

#[test]
// An unmapped group refuses the read that reported it; the next mapped
// read, after a reopen too, is the usage.
fn unmapped_groups_block_only_the_read_that_reported_them() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("state.sqlite");
    let mut store = Store::open(&path).unwrap();
    let a = assignment();
    let p = policy(&a);
    let good = quota_value(0.9);
    super::observe_quota(&mut store, "fixture", &good, 1000).unwrap();
    let mut unsupported = good.clone();
    unsupported["groups"].as_array_mut().unwrap().push(json!({"name":"Unmapped models","buckets":[{"id":"new-window","window":"daily","remaining_fraction":0.9,"reset_time":"2030-01-07T00:00:00Z"}]}));
    assert!(super::observe_quota(&mut store, "fixture", &unsupported, 2000).is_err());
    drop(store);
    let mut store = Store::open(&path).unwrap();
    let q = super::observe_quota(&mut store, "fixture", &good, 3000).unwrap();
    assert!(q.unsupported.is_none());
    q.authorize(&a, &p, 3000).unwrap();
}
#[test]
fn an_unsupported_window_without_reset_blocks_only_its_read() {
    let root = tempfile::tempdir().unwrap();
    let mut store = Store::open(&root.path().join("state.sqlite")).unwrap();
    let mut value = quota_value(0.9);
    value["groups"][0]["buckets"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id":"unknown","window":"unknown","remaining_fraction":0.}));
    assert!(super::observe_quota(&mut store, "fixture", &value, 1000).is_err());
    let good = quota_value(0.99);
    let q = super::observe_quota(&mut store, "fixture", &good, 2000).unwrap();
    assert!(q.unsupported.is_none());
    q.authorize(&assignment(), &policy(&assignment()), 2000)
        .unwrap();
}
use crate::test_support as provider_fixture;

#[test]
fn role_result_rechecks_live_quota_policy_before_resuming_the_lead() -> Result<()> {
    use provider_fixture::{Discovery, Project, Provider};
    let mut p = Project::try_new()?;
    let client = p.fixture(Provider::Antigravity)?;
    p.mode(Provider::Antigravity, "native")?;
    let discovery = client.discover(&mut p.store, &p.workspace)?;
    let assignment = discovery.assignment(&client);
    let initial = policy(&assignment);
    let attempt = p.store.start_attempt(
        p.task.id,
        assignment,
        &initial,
        discovery.observations(),
        "lead quota boundary",
    )?;
    let Discovery::Antigravity(discovery) = discovery else {
        unreachable!()
    };
    let mut session = AntigravityAttempt::connect_native(&mut p.store, attempt.id, &discovery)?;
    let shared = std::sync::Arc::new(std::sync::RwLock::new(initial));
    p.store.live_policy = Some(shared.clone());
    // A user can lower the cap while a crew worker holds the workspace.
    shared.write().unwrap().models[0].limits[0].max_percent = 1.;
    let error = session.before_role_result(&mut p.store).unwrap_err();
    assert!(error.is::<crate::policy::QuotaLimitReached>(), "{error:#}");
    shared.write().unwrap().models[0].limits[0].max_percent = 80.;
    session.before_role_result(&mut p.store)?;
    assert!(
        session
            .abort(&mut p.store, Outcome::Cancelled)?
            .owned_processes_stopped
    );
    Ok(())
}

#[test]
fn rejected_metadata_stream_stops_children_after_leader_exit() -> Result<()> {
    use provider_fixture::{Project, Provider};
    let p = Project::try_new()?;
    let client = p.fixture(Provider::Antigravity)?;
    let mut profile = Profile::try_new(&client.executable)?;
    let (account, _) = profile.metadata("config")?;
    let workspace = profile.cwd.clone();
    let _bridge = profile.enable_native(&workspace, false, None, &account, None)?;
    p.mode(Provider::Antigravity, "metadata-orphan")?;
    assert!(profile.verify_stream("gemini-fixture", &account).is_err());
    let pid: i32 = fs::read_to_string(profile.root.join("tmp/metadata-child.pid"))?.parse()?;
    struct ChildCleanup(i32);
    impl Drop for ChildCleanup {
        fn drop(&mut self) {
            // SAFETY: The guard owns cleanup of the fixture child PID; kill takes no pointers.
            unsafe { libc::kill(self.0, libc::SIGKILL) };
        }
    }
    let cleanup = ChildCleanup(pid);
    let deadline = Instant::now() + Duration::from_secs(2);
    // SAFETY: Signal 0 only probes the fixture child PID and does not deliver a signal.
    while unsafe { libc::kill(pid, 0) } == 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    // SAFETY: Signal 0 probes the fixture child without delivering a signal.
    let gone = unsafe { libc::kill(pid, 0) } == -1
        && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH);
    if gone {
        std::mem::forget(cleanup);
    }
    assert!(gone, "rejected metadata left child {pid} running");
    Ok(())
}

#[test]
fn async_command_done_does_not_authorize_message_interruption() -> Result<()> {
    use provider_fixture::{Discovery, Project, Provider};
    let mut p = Project::try_new()?;
    let client = p.fixture(Provider::Antigravity)?;
    p.mode(Provider::Antigravity, "native-command-async")?;
    fs::write(
        p.root.path().join("antigravity/native-command"),
        "touch current-started; while [ ! -f finish-current ]; do sleep 0.01; done; touch current-finished",
    )?;
    let discovery = client.discover(&mut p.store, &p.workspace)?;
    let assignment = discovery.assignment(&client);
    let attempt = p.store.start_attempt(
        p.task.id,
        assignment.clone(),
        &policy(&assignment),
        discovery.observations(),
        "async command boundary",
    )?;
    let Discovery::Antigravity(d) = discovery else {
        unreachable!()
    };
    let mut s = AntigravityAttempt::connect_native(&mut p.store, attempt.id, &d)?;
    s.start_turn(&mut p.store, "run the command before the next write")?;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        ensure!(
            Instant::now() < deadline,
            "command completion did not arrive"
        );
        match s.next_event(&mut p.store, Duration::from_millis(20))? {
            Some(AntigravityEvent::Tool(run)) if run.status == AgentToolStatus::Completed => break,
            Some(AntigravityEvent::Approval(_)) => {
                panic!("platform permissions must not be asked twice")
            }
            _ => {}
        }
    }
    assert!(!p.workspace.join("current-finished").exists());
    assert!(!s.message_boundary_ready(&p.store)?);
    assert!(p.store.attempt(attempt.id)?.stop_requested.is_none());
    fs::write(p.workspace.join("finish-current"), "release")?;
    loop {
        ensure!(Instant::now() < deadline, "terminal result did not arrive");
        if matches!(
            s.next_event(&mut p.store, Duration::from_millis(20))?,
            Some(AntigravityEvent::Turn { .. })
        ) {
            break;
        }
    }
    assert!(p.workspace.join("current-finished").exists());
    assert!(p.workspace.join("stale-next.txt").exists());
    assert!(p.store.attempt(attempt.id)?.stop_requested.is_none());
    assert!(!s.message_boundary_ready(&p.store)?);
    s.confirm_native_stop(
        &mut p.store,
        &AgentStop {
            scope: crate::StopScope::AllWriters,
            attempt_id: attempt.id,
            turn_id: s.state.turn_id.clone().unwrap(),
            external_writers_stopped: true,
            detail: "fixture waited for its only foreground child and starts no external writers"
                .into(),
        },
    )?;
    assert!(s.close(&mut p.store)?.confirmed());
    s.native.clear_turn()?;
    assert!(s.message_boundary_ready(&p.store)?);
    Ok(())
}

#[test]
fn expired_quota_stops_native_tools_without_duplicate_permission_requests() -> Result<()> {
    use provider_fixture::{Discovery, Project, Provider};
    for child in [false, true] {
        let mut p = Project::try_new()?;
        fs::write(p.workspace.join("fixture.txt"), "child observation")?;
        let client = p.fixture(Provider::Antigravity)?;
        p.mode(
            Provider::Antigravity,
            if child {
                "native-child"
            } else {
                "native-write"
            },
        )?;
        let discovery = client.discover(&mut p.store, &p.workspace)?;
        let assignment = discovery.assignment(&client);
        let attempt = p.store.start_attempt(
            p.task.id,
            assignment.clone(),
            &policy(&assignment),
            discovery.observations(),
            "native quota boundary",
        )?;
        let Discovery::Antigravity(d) = discovery else {
            unreachable!()
        };
        let mut s = AntigravityAttempt::connect_native(&mut p.store, attempt.id, &d)?;
        s.start_turn(&mut p.store, "read the fixture")?;
        let expired = super::now()? - 60_001;
        for observation in &mut s.state.quota.observations {
            observation.observed_ms = expired;
        }
        s.state.quota.credits_checked_ms = expired;
        p.store
            .merge_provider_snapshot("google:antigravity-cli", &s.state.account, |_| {
                Ok(s.state.quota.clone())
            })?;
        p.mode(Provider::Antigravity, "high")?;
        s.refresh_native_quota(&mut p.store)?;
        assert_eq!(
            p.store.attempt(attempt.id)?.stop_requested,
            Some(Outcome::Fallback)
        );
        assert!(
            s.abort(&mut p.store, Outcome::Fallback)?
                .owned_processes_stopped
        );
        assert!(!p.workspace.join("result.txt").exists());
    }
    Ok(())
}

#[test]
fn screen_windows_keep_one_window_and_observed_third_party_without_authorizing_it() {
    let mut raw = quota_value(0.75);
    let q = protocol::quota("display", &raw, 100).unwrap();
    assert_eq!(q.display_windows.as_ref().unwrap().len(), 1);
    assert_eq!(
        q.display_windows.as_ref().unwrap()[0].used_percent,
        Some(25.)
    );
    raw["groups"].as_array_mut().unwrap().push(json!({"name":"Claude and GPT models","buckets":[{"id":"3p-weekly","window":"weekly","remaining_fraction":0.5,"reset_time":"2030-01-08T00:00:00Z"}]}));
    let root = tempfile::tempdir().unwrap();
    let mut store = Store::open(&root.path().join("usage.sqlite")).unwrap();
    super::observe_quota(&mut store, "display", &raw, 200).unwrap();
    let next: AntigravityQuota = serde_json::from_str(&store.db.query_row("SELECT data FROM provider_snapshots WHERE provider='google:antigravity-cli' AND account='display'", [], |row| row.get::<_, String>(0)).unwrap()).unwrap();
    assert_eq!(next.observations.len(), 1);
    assert_eq!(next.observations[0].bucket.window, "gemini-weekly");
    assert_eq!(next.display_windows.as_ref().unwrap().len(), 2);
    assert_eq!(
        next.display_windows.as_ref().unwrap()[1].used_percent,
        Some(50.)
    );
    let scopes = |q: &AntigravityQuota| {
        q.display_windows
            .as_ref()
            .unwrap()
            .iter()
            .map(|w| w.scope.clone())
            .collect::<Vec<_>>()
    };
    let families = vec![Some("Gemini".into()), Some("Claude & GPT".into())];
    assert_eq!(scopes(&next), families);
    let sparse = q.merge(Some(next), 300);
    assert_eq!(sparse.display_windows.as_ref().unwrap()[1].observed_ms, 200);
    assert_eq!(scopes(&sparse), families);
    let saved = crate::providers::saved_usage(
        "google:antigravity-cli",
        "display".into(),
        &serde_json::to_string(&sparse).unwrap(),
    )
    .unwrap()
    .unwrap();
    let saved: Vec<_> = saved.windows.into_iter().map(|w| w.scope).collect();
    assert_eq!(saved, families);
    // Unsupported topology is still rejected; its observed display fields need
    // not disappear just because the execution path cannot authorize them.
    raw["groups"][1]["name"] = json!("unknown");
    raw["groups"][1]["buckets"][0]["window"] = json!("custom");
    raw["groups"][1]["buckets"][0]["remaining_fraction"] = json!(2.0);
    assert!(protocol::quota("display", &raw, 300).is_err());
    let display = protocol::display_windows(&raw, 300);
    assert_eq!(display[1].duration_minutes, None);
    assert_eq!(display[1].used_percent, None);
}

#[test]
fn screen_partial_antigravity_observations_survive_strict_errors_without_changing_authority() {
    let assignment = assignment();
    let policy = policy(&assignment);
    for previous in [false, true] {
        for (field, value, expected_percent, expected_reset) in [
            ("reset_time", Value::Null, Some(20.), None),
            ("reset_time", json!("invalid"), Some(20.), None),
            (
                "remaining_fraction",
                Value::Null,
                None,
                Some(1894060800000_i64),
            ),
            (
                "remaining_fraction",
                json!(2.0),
                None,
                Some(1894060800000_i64),
            ),
        ] {
            let root = tempfile::tempdir().unwrap();
            let path = root.path().join("usage.sqlite");
            let mut store = Store::open(&path).unwrap();
            let mut before = AntigravityQuota {
                display_windows: None,
                observations: Vec::new(),
                credits_checked_ms: -1,
                credits_enabled: false,
                unsupported: None,
            };
            if previous {
                let mut raw = quota_value(0.5);
                raw["groups"].as_array_mut().unwrap().push(json!({"name":"Claude and GPT models","buckets":[{"id":"3p-weekly","window":"weekly","remaining_fraction":0.5,"reset_time":"2030-01-08T00:00:00Z"}]}));
                super::observe_quota(&mut store, "fixture", &raw, 100).unwrap();
                before = serde_json::from_str(&store.db.query_row("SELECT data FROM provider_snapshots WHERE provider='google:antigravity-cli' AND account='fixture'", [], |row| row.get::<_, String>(0)).unwrap()).unwrap();
            }
            let mut raw = quota_value(0.8);
            raw["groups"][0]["buckets"][0][field] = value;
            let strict_error = protocol::quota("fixture", &raw, 200).unwrap_err();
            assert!(!strict_error.is::<AntigravityQuotaRejection>());
            let error = super::observe_quota(&mut store, "fixture", &raw, 200).unwrap_err();
            assert_eq!(error.to_string(), strict_error.to_string());
            drop(store);
            let store = Store::open(&path).unwrap();
            let usage = store.usage_windows().unwrap();
            let primary = usage[0]
                .windows
                .iter()
                .find(|w| w.window == "gemini-weekly")
                .unwrap();
            assert_eq!(primary.duration_minutes, Some(10080));
            match expected_percent {
                Some(expected) => assert!((primary.used_percent.unwrap() - expected).abs() < 1e-10),
                None => assert_eq!(primary.used_percent, None),
            }
            assert_eq!(primary.resets_ms, expected_reset);
            assert_eq!(primary.observed_ms, 200);
            if previous {
                let retained = usage[0]
                    .windows
                    .iter()
                    .find(|w| w.window == "3p-weekly")
                    .unwrap();
                assert_eq!(
                    (retained.used_percent, retained.observed_ms),
                    (Some(50.), 100)
                );
            }
            let saved: String = store.db.query_row(
                "SELECT data FROM provider_snapshots WHERE provider='google:antigravity-cli' AND account='fixture'",
                [], |r| r.get(0),
            ).unwrap();
            let saved: AntigravityQuota = serde_json::from_str(&saved).unwrap();
            assert_eq!(
                saved.authorize(&assignment, &policy, 200).is_ok(),
                before.authorize(&assignment, &policy, 200).is_ok()
            );
            let mut saved = serde_json::to_value(&saved).unwrap();
            let mut before = serde_json::to_value(&before).unwrap();
            saved.as_object_mut().unwrap().remove("display_windows");
            before.as_object_mut().unwrap().remove("display_windows");
            assert_eq!(saved, before);
        }
    }
}

#[test]
fn native_worktree_git_writes_keep_source_files_and_read_only_calls_protected() -> Result<()> {
    let root = tempfile::tempdir()?;
    let root = root.path().canonicalize()?;
    let source = root.join("source");
    let workspace = root.join("task");
    let private = root.join("private");
    fs::create_dir(&source)?;
    fs::create_dir(&private)?;
    let git = |directory: &Path, args: &[&str]| -> Result<()> {
        let output = Command::new("/usr/bin/git")
            .arg("-C")
            .arg(directory)
            .args([
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "commit.gpgSign=false",
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.test",
            ])
            .args(args)
            .output()?;
        ensure!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(())
    };
    git(&source, &["init", "-q", "--initial-branch=main"])?;
    fs::write(source.join("file"), "source")?;
    git(&source, &["add", "file"])?;
    git(&source, &["commit", "-qm", "initial"])?;
    git(
        &source,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "task",
            workspace.to_str().unwrap(),
        ],
    )?;
    fs::write(workspace.join("file"), "task result")?;
    for writes in [false, true] {
        let sandbox =
            isolation::native_sandbox(&private, &workspace, writes, &[source.join(".git")])?;
        let run = |args: &[&str]| -> Result<std::process::Output> {
            Ok(Command::new("/usr/bin/sandbox-exec")
                .args(["-p", &sandbox, "/usr/bin/git", "-C"])
                .arg(&workspace)
                .args([
                    "-c",
                    "core.hooksPath=/dev/null",
                    "-c",
                    "commit.gpgSign=false",
                    "-c",
                    "user.name=Fixture",
                    "-c",
                    "user.email=fixture@example.test",
                ])
                .args(args)
                .output()?)
        };
        let staged = run(&["add", "file"])?;
        assert_eq!(
            staged.status.success(),
            writes,
            "{}",
            String::from_utf8_lossy(&staged.stderr)
        );
        if writes {
            let committed = run(&["commit", "-qm", "task result"])?;
            assert!(
                committed.status.success(),
                "{}",
                String::from_utf8_lossy(&committed.stderr)
            );
        }
        let outside = Command::new("/usr/bin/sandbox-exec")
            .args([
                "-p",
                &sandbox,
                "/bin/sh",
                "-c",
                "printf changed > \"$1\"",
                "fixture",
            ])
            .arg(source.join("file"))
            .output()?;
        assert!(!outside.status.success());
        assert_eq!(fs::read_to_string(source.join("file"))?, "source");
    }
    Ok(())
}

#[test]
fn antigravity_credits_require_own_permission_and_fresh_settings_evidence() {
    let at = super::now().unwrap();
    let a = assignment();
    let mut p = policy(&a);
    p.set_credits(crate::providers::Provider::Codex, &a.model.account, true);
    p.set_credits(crate::providers::Provider::Claude, &a.model.account, true);
    let mut quota = protocol::quota("fixture", &quota_value(0.9), at).unwrap();
    quota.credits_enabled = true;
    assert!(quota.authorize(&a, &p, at).is_err());
    p.set_credits(
        crate::providers::Provider::Antigravity,
        "other-account",
        true,
    );
    assert!(quota.authorize(&a, &p, at).is_err());
    p.set_credits(
        crate::providers::Provider::Antigravity,
        &a.model.account,
        true,
    );
    quota.authorize(&a, &p, at).unwrap();
    let mut api = a.clone();
    api.billing = Billing::Api;
    assert!(quota.authorize(&api, &p, at).is_err());
    quota.credits_checked_ms = at - 60_001;
    assert!(quota.authorize(&a, &p, at).is_err());
    quota.credits_checked_ms = at;
    quota.observations[0].used_percent = 100.;
    assert!(quota.authorize(&a, &p, at).is_err());
}

#[test]
fn antigravity_connection_applies_credits_only_in_private_profile_and_checks_effective_value() {
    let mut p = crate::test_support::Project::try_new().unwrap();
    let client = p
        .fixture(crate::test_support::Provider::Antigravity)
        .unwrap();
    for allow in [false, true] {
        let mut stages = Vec::new();
        let discovery = AntigravityDiscovery::read_with_progress(
            &mut p.store,
            &client.executable,
            allow,
            &mut |stage| stages.push(stage),
        )
        .unwrap();
        assert_eq!(discovery.quota.credits_enabled, allow);
        assert_eq!(
            stages,
            vec![crate::providers::ConnectionStage::LoadingModels]
        );
    }
    p.mode(
        crate::test_support::Provider::Antigravity,
        "credits-mismatch",
    )
    .unwrap();
    assert!(AntigravityDiscovery::read_with_progress(
        &mut p.store,
        &client.executable,
        true,
        &mut |_| {}
    )
    .is_err());
}

#[test]
fn display_events_validate_identity_without_acquiring_the_database_writer() {
    let mut p = SessionFixture::new();
    let saved = serde_json::to_value(&p.session.state).unwrap();
    let mut writer = rusqlite::Connection::open(&p.store.path).unwrap();
    let tx = writer
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .unwrap();
    p.store.db.busy_timeout(Duration::ZERO).unwrap();
    let event = json!({"event":"step_update","step_update":{"conversation_id":"fixture-session","step_type":"agent_response","text_delta":"visible"}});
    p.session.handle(&mut p.store, event.clone()).unwrap();
    assert!(p
        .session
        .events
        .iter()
        .any(|e| matches!(e, AntigravityEvent::Text(text) if text == "visible")));
    let mut foreign = event;
    foreign["step_update"]["conversation_id"] = json!("another-session");
    assert!(p.session.handle(&mut p.store, foreign).is_err());
    assert_eq!(serde_json::to_value(&p.session.state).unwrap(), saved);
    tx.rollback().unwrap();
    p.stop_hook();
    p.send(SessionFixture::result(1, true)).unwrap();
    p.confirm();
    assert!(p.session.close(&mut p.store).unwrap().confirmed());
}

#[test]
fn model_catalog_keeps_antigravity_rows_when_another_row_is_invalid() {
    use crate::providers::ModelExclusionReason as Reason;
    let frames = [
        json!("Fetching available models..."),
        json!("gemini-flash\tFlash"),
        json!("gemini-flash\tDuplicate"),
        json!("gemini-invalid/id\tInvalid"),
        json!("claude-sonnet\tClaude"),
        json!("private@example.test"),
        json!(null),
    ];
    let (models, report) = protocol::model_catalog(&frames).unwrap();
    assert_eq!(models, ["gemini-flash"]);
    assert!(report
        .excluded
        .iter()
        .any(|e| e.reason == Reason::UnsupportedProvider));
    assert!(report
        .excluded
        .iter()
        .any(|e| e.reason == Reason::InvalidMetadata));
    assert!(!serde_json::to_string(&report).unwrap().contains("private@"));
}

#[test]
fn validated_versions_are_recorded_and_version_drift_blocks_launch() -> Result<()> {
    use provider_fixture::{Project, Provider};
    for version in ["1.2.14", "1.4.2", "1.4.1", "1.4.3"] {
        let mut p = Project::try_new()?;
        let client = p.fixture(Provider::Antigravity)?;
        p.mode(Provider::Antigravity, &format!("version-{version}"))?;
        let discovery = AntigravityDiscovery::read(&mut p.store, &client.executable);
        let discovery = discovery?;
        assert_eq!(discovery.cli_version, version);
        assert_eq!(
            crate::providers::Discovery::Antigravity(discovery.clone()).cli_version(),
            version
        );
        let mut assignment = assignment();
        assignment.model.account = discovery.account.clone();
        let policy = policy(&assignment);
        let attempt = p.store.start_attempt(
            p.task.id,
            assignment,
            &policy,
            &discovery.quota.observations,
            "version compatibility",
        )?;
        let replacement = if version == "1.4.2" {
            "1.2.14"
        } else {
            "1.4.2"
        };
        p.mode(Provider::Antigravity, &format!("version-{replacement}"))?;
        let error = AntigravityAttempt::connect_native(&mut p.store, attempt.id, &discovery)
            .err()
            .unwrap();
        assert!(
            error
                .to_string()
                .contains("changed after capability verification"),
            "{error:#}"
        );
        assert!(p.store.process(attempt.id)?.is_none());
    }
    Ok(())
}

#[test]
fn all_reported_gemini_windows_are_checked_without_a_weekly_shape_requirement() {
    let a = assignment();
    let mut policy = policy(&a);
    let mut raw = quota_value(0.9);
    raw["groups"][0]["buckets"].as_array_mut().unwrap().push(json!({"id":"daily","window":"daily","remaining_fraction":0.8,"reset_time":"2030-01-08T00:00:00Z"}));
    policy.models[0].limits.push(QuotaLimit {
        window: "daily".into(),
        max_percent: 90.0,
        max_age_ms: 60_000,
        continue_until_reset: None,
    });
    let quota = protocol::quota("fixture", &raw, 1000).unwrap();
    quota.authorize(&a, &policy, 1000).unwrap();
    policy.models[0].limits[1].max_percent = 10.0;
    assert!(quota
        .authorize(&a, &policy, 1000)
        .unwrap_err()
        .is::<crate::QuotaLimitReached>());
    raw["groups"][0]["buckets"]
        .as_array_mut()
        .unwrap()
        .remove(0);
    policy.models[0].limits[1].max_percent = 90.0;
    let quota = protocol::quota("fixture", &raw, 1000).unwrap();
    quota.authorize(&a, &policy, 1000).unwrap();
    assert!(quota.authorize(&a, &policy, 61_001).is_err());
    // A known display-only group cannot stand in for missing Gemini quota.
    raw["groups"][0]["name"] = json!("Claude and GPT models");
    let quota = protocol::quota("fixture", &raw, 1000).unwrap();
    assert!(quota.observations.is_empty());
    assert_eq!(quota.display_windows.as_ref().unwrap().len(), 1);
    assert!(quota.authorize(&a, &policy, 1000).is_err());
}

#[test]
fn metadata_peer_maps_known_groups_and_rejects_unknown_groups_or_empty_usage() -> Result<()> {
    let mut p = provider_fixture::Project::try_new()?;
    let client = p.fixture(provider_fixture::Provider::Antigravity)?;
    let discovery = AntigravityDiscovery::read(&mut p.store, &client.executable)?;
    let mut a = assignment();
    a.model.account = discovery.account.clone();
    discovery.quota.authorize(&a, &policy(&a), super::now()?)?;
    p.mode(provider_fixture::Provider::Antigravity, "two-groups")?;
    let both = AntigravityDiscovery::read(&mut p.store, &client.executable)?;
    both.quota.authorize(&a, &policy(&a), super::now()?)?;
    assert_eq!(both.quota.observations.len(), 1);
    assert_eq!(both.quota.observations[0].bucket.window, "gemini-weekly");
    let display = both.quota.display_windows.as_ref().unwrap();
    assert_eq!(display.len(), 2);
    assert_eq!(display[0].window, "gemini-weekly");
    assert_eq!(display[1].window, "3p-weekly");
    assert_eq!(display[1].scope.as_deref(), Some("Claude & GPT"));
    p.mode(provider_fixture::Provider::Antigravity, "unknown-group")?;
    let error = AntigravityDiscovery::read(&mut p.store, &client.executable).unwrap_err();
    assert!(error.is::<AntigravityQuotaRejection>(), "{error:#}");
    assert!(error.to_string().contains("unknown model group"));
    p.mode(provider_fixture::Provider::Antigravity, "empty-quota")?;
    let empty = AntigravityDiscovery::read(&mut p.store, &client.executable)?;
    assert!(empty.quota.observations.is_empty());
    assert!(empty
        .quota
        .authorize(&a, &policy(&a), super::now()?)
        .is_err());
    Ok(())
}

#[test]
fn connection_preflight_uses_caps_added_by_its_own_metadata_read() -> Result<()> {
    use provider_fixture::{Discovery, Project, Provider};
    let mut p = Project::try_new()?;
    let client = p.fixture(Provider::Antigravity)?;
    let discovery = client.discover(&mut p.store, &p.workspace)?;
    let assignment = discovery.assignment(&client);
    let initial = policy(&assignment);
    let attempt = p.store.start_attempt(
        p.task.id,
        assignment,
        &initial,
        discovery.observations(),
        "metadata policy boundary",
    )?;
    let shared = std::sync::Arc::new(std::sync::RwLock::new(initial));
    p.store.set_metadata_policy(crate::MetadataPolicy::new(
        shared.clone(),
        Box::new(|policy, observations| {
            for observation in observations {
                let rule = &mut policy.models[0];
                if !rule
                    .limits
                    .iter()
                    .any(|limit| limit.window == observation.bucket.window)
                {
                    rule.limits.push(QuotaLimit {
                        window: observation.bucket.window.clone(),
                        max_percent: 90.0,
                        max_age_ms: 60_000,
                        continue_until_reset: None,
                    });
                }
            }
            Ok(())
        }),
    ));
    p.mode(Provider::Antigravity, "new-window")?;
    let Discovery::Antigravity(discovery) = discovery else {
        unreachable!()
    };
    let result = AntigravityAttempt::connect_native(&mut p.store, attempt.id, &discovery);
    assert!(shared.read().unwrap().models[0]
        .limits
        .iter()
        .any(|limit| limit.window == "daily"));
    let mut session = result?;
    assert!(
        session
            .abort(&mut p.store, Outcome::Cancelled)?
            .owned_processes_stopped
    );
    Ok(())
}

#[test]
fn lightweight_usage_reads_only_the_prepared_profile_and_preserves_billing_evidence() -> Result<()>
{
    let p = provider_fixture::Project::try_new()?;
    let fixture = p.fixture(provider_fixture::Provider::Antigravity)?;
    let mut client = fixture.configured();
    let mut store = Store::open(&p.db)?;
    let discovery = client.discover(&mut store, &p.workspace)?;
    client.account = Some(discovery.account().into());
    let before: AntigravityQuota = store
        .provider_snapshot("google:antigravity-cli", discovery.account())?
        .unwrap();
    p.mode(provider_fixture::Provider::Antigravity, "version-99.0.0")?;
    let probe = crate::providers::metadata_probe::MetadataProbe::start(client.provider, "test");
    client.read_usage(&mut store, &p.workspace, |_| {})?;
    assert_eq!(crate::providers::metadata_probe::process_count(), 1);
    drop(probe);
    let root = super::session::account_directory(&store, discovery.account())?.join("usage");
    assert_eq!(
        fs::read_to_string(root.join("metadata-requests"))?,
        "/usage\n"
    );
    let after: AntigravityQuota = store
        .provider_snapshot("google:antigravity-cli", discovery.account())?
        .unwrap();
    assert_eq!(after.credits_checked_ms, before.credits_checked_ms);
    assert_eq!(after.credits_enabled, before.credits_enabled);
    Ok(())
}
