// These tests retain the legacy file-tool compatibility contract.
#![allow(deprecated)]
use super::*;
use std::{fs, process::Command};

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
        team: None,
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
    let quota = protocol::quota("fixture", &quota_value(0.9), now().unwrap()).unwrap();
    let discovery = GeminiDiscovery {
        model_catalog: crate::providers::Provider::Gemini.model_catalog(),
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
    assert!(GeminiAttempt::connect(&mut store, attempt.id, &discovery).is_err());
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
        let discovery = GeminiDiscovery {
            model_catalog: crate::providers::Provider::Gemini.model_catalog(),
            cli_version: CLI_VERSION.into(),
            executable: root.path().join("must-not-launch"),
            account: a.model.account.clone(),
            models: vec![a.model.model.clone()],
            quota: protocol::quota("fixture", &quota_value(0.9), now().unwrap()).unwrap(),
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
        let team = store
            .create_role_team(
                "Gemini crew",
                &[RoleBinding {
                    model_unset: false,
                    role: lead.reference,
                    model: None,
                    effort: None,
                    speed: None,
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
        assert!(store
            .set_role_speed(team.reference, lead.reference.id, Some(speed), &catalog)
            .is_err());
        assert_eq!(store.execution_snapshot(team.reference).unwrap(), team);

        // Simulate a stale configuration that previously admitted this speed.
        // Current adapter evidence must reject it before any process starts.
        let stale = store.default_team().unwrap();
        let mut config = stale.config;
        for role in &mut config.roles {
            role.execution.speed = Some(speed);
            role.inherits_role_speed = false;
        }
        store.update_team(stale.reference, config).unwrap();
        let task = store
            .create_task("reject unsupported speed", &workspace)
            .unwrap();
        a.selection.as_mut().unwrap().preferences.speed = speed;
        let mut p = policy(&a);
        p.set_credits(crate::providers::Provider::Claude, &a.model.account, true); // Claude's opt-in grants nothing to Gemini.
        let attempt = store
            .start_attempt(task.id, a, &p, &discovery.quota.observations, "fixture")
            .unwrap();
        for native in [false, true] {
            let error = GeminiAttempt::connect_mode(&mut store, attempt.id, &discovery, native)
                .err()
                .expect("unadvertised speed must fail");
            assert!(error.to_string().contains("speed"), "{error:#}");
            assert!(store.process(attempt.id).unwrap().is_none());
        }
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
        assert!(protocol::settings(&config, !native).is_err());
        for key in ["useG1Credits", "allowNonWorkspaceAccess"] {
            let mut changed = config.clone();
            changed["config"][key] = true.into();
            assert!(protocol::settings(&changed, native).is_err());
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
fn persisted_high_water_and_reset_anomalies_cannot_reauthorize() {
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
    assert_eq!(q.observations[0].used_percent, 90.);
    assert!(q
        .authorize(&assignment(), &policy(&assignment()), 2000)
        .is_err());
    let mut next = protocol::quota("fixture", &quota_value(0.99), 3000).unwrap();
    next.observations[0].resets_ms += 60_000;
    let q = next.merge(Some(q), 3000);
    assert!(q.blocked_until_ms.is_some());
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
#[test]
#[ignore = "requires SITTA_GEMINI_BIN and SITTA_GEMINI_MODEL; uses a real Antigravity subscription"]
fn live_subscription_edit_reuse_and_cancel() {
    let executable = PathBuf::from(
        std::env::var_os("SITTA_GEMINI_BIN").expect("set SITTA_GEMINI_BIN explicitly"),
    );
    let model_name =
        std::env::var("SITTA_GEMINI_MODEL").expect("set SITTA_GEMINI_MODEL explicitly");
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("workspace");
    fs::create_dir(&workspace).unwrap();
    let mut store = Store::open(&root.path().join("tasks.sqlite")).unwrap();
    let admit = |store: &mut Store, d: &GeminiDiscovery, request: &str| {
        let task = store.create_task(request, &workspace).unwrap();
        let mut a = assignment();
        a.model.account = d.account.clone();
        a.model.model = model_name.clone();
        let attempt = store
            .start_attempt(
                task.id,
                a.clone(),
                &policy(&a),
                &d.quota.observations,
                "explicit live integration test",
            )
            .unwrap();
        (task, attempt)
    };
    let wait_turn = |session: &mut GeminiAttempt, store: &mut Store| {
        let deadline = Instant::now() + Duration::from_secs(120);
        loop {
            assert!(Instant::now() < deadline, "live test deadline reached");
            if let Some(GeminiEvent::Turn {
                needs_continuation,
                status,
                ..
            }) = session.next_event(store, Duration::from_secs(1)).unwrap()
            {
                if needs_continuation {
                    session.continue_turn(store).unwrap();
                } else {
                    assert_ne!(status, TurnStatus::Running);
                    break;
                }
            }
        }
    };
    eprintln!("live: discover Gemini subscription");
    let discovery = GeminiDiscovery::read(&mut store, &executable).unwrap();
    eprintln!(
        "live: {} models, {}% weekly used",
        discovery.models.len(),
        discovery.quota.observations[0].used_percent
    );
    let (task, attempt) = admit(
        &mut store,
        &discovery,
        "Create and extend arithmetic functions",
    );
    let mut session = GeminiAttempt::connect(&mut store, attempt.id, &discovery).unwrap();
    let pid = session.running.as_ref().unwrap().record().leader.clone();
    for prompt in [
        "Use the structured file action proposal to create arithmetic.py containing exactly def add(a, b): return a + b, formatted as normal Python. No commands, tests or other files. Call finish directly.",
        "Read arithmetic.py through a structured sitta_read_file action. Then use its returned hash in a sitta_write_file action to add subtract(a, b), returning a - b. Keep add unchanged. No commands or other files. Call finish directly."
    ] {
        eprintln!("live: start edit");session.start_turn(&mut store,prompt).unwrap();wait_turn(&mut session,&mut store);assert_eq!(session.state.turn_status,Some(TurnStatus::Completed));
    }
    assert_eq!(session.running.as_ref().unwrap().record().leader, pid);
    assert!(session.close(&mut store).unwrap().confirmed());
    let check = r#"import ast; from pathlib import Path; expected = 'def add(a, b):\n    return a + b\n\ndef subtract(a, b):\n    return a - b\n'; assert ast.dump(ast.parse(Path('arithmetic.py').read_text())) == ast.dump(ast.parse(expected))"#;
    let checked = Command::new("/usr/bin/python3")
        .args(["-I", "-c", check])
        .current_dir(&workspace)
        .status()
        .unwrap();
    assert!(checked.success());
    let cp = store.handoff(task.id).unwrap().checkpoint.unwrap();
    let v = store
        .record_verification(
            task.id,
            Verification {
                assessment: None,
                checkpoint_id: cp.id,
                workspace_revision: cp.workspace_revision,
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
    store.complete_task(task.id, v).unwrap();
    let report = store.report(task.id).unwrap();
    assert_eq!(report.attempts[0].usage.len(), 1);
    assert!(!report.tokens[0].tokens.incomplete);
    eprintln!(
        "live completed: {}",
        json!({"state":report.task.state,"same_process":true,"turns":session.state.turns_started,"tokens":report.tokens,"meters":report.attempts[0].usage})
    );
    eprintln!("live: cancel active turn");
    let discovery = GeminiDiscovery::read(&mut store, &executable).unwrap();
    let (task, attempt) = admit(&mut store, &discovery, "Verify active cancellation");
    let mut session = GeminiAttempt::connect(&mut store, attempt.id, &discovery).unwrap();
    session.start_turn(&mut store,"Explain addition and subtraction in 30 short sentences in the summary. Do not request file actions. Finish with an empty actions array.").unwrap();
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        assert!(Instant::now() < deadline, "live response did not begin");
        if matches!(
            session
                .next_event(&mut store, Duration::from_millis(100))
                .unwrap(),
            Some(GeminiEvent::Text(_))
        ) {
            break;
        }
    }
    assert_eq!(session.state.turn_status, Some(TurnStatus::Running));
    session.interrupt(&mut store, Outcome::Cancelled).unwrap();
    wait_turn(&mut session, &mut store);
    assert!(session.close(&mut store).unwrap().confirmed());
    let report = store.report(task.id).unwrap();
    assert_eq!(report.task.state, TaskState::Interrupted);
    eprintln!(
        "live cancelled: {}",
        json!({"state":report.task.state,"tokens":report.tokens,"meters":report.attempts[0].usage})
    );
}

struct SessionFixture {
    _root: tempfile::TempDir,
    store: Store,
    task: Task,
    session: GeminiAttempt,
}
impl SessionFixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        fs::create_dir(&workspace).unwrap();
        let mut store = Store::open(&root.path().join("tasks.sqlite")).unwrap();
        let task = store.create_task("protocol fixture", &workspace).unwrap();
        let a = assignment();
        let p = policy(&a);
        let q = protocol::quota("fixture", &quota_value(0.9), now().unwrap()).unwrap();
        let attempt = store
            .start_attempt(task.id, a.clone(), &p, &q.observations, "protocol fixture")
            .unwrap();
        let mut command = supervisor::ProcessCommand::new("/usr/bin/python3");
        command.args = [
            "-I",
            "-u",
            "-c",
            "import sys\nfor line in sys.stdin:\n print(line, end='', flush=True)",
        ]
        .map(Into::into)
        .to_vec();
        let mut running = RunningProcess::spawn(&mut store, attempt.id, command).unwrap();
        let mut wire = JsonLines::new(
            running.take_stdin().unwrap(),
            running.take_stdout().unwrap(),
            running.take_stderr().unwrap(),
        )
        .unwrap();
        wire.observe_diagnostics(protocol::diagnostic);
        let state = GeminiState {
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
            native_tools: false,
            turn_id: None,
            fully_idle: false,
            settled_turn: None,
            deferred_turns: Vec::new(),
            session_digest: None,
            session_workspace: None,
            conversation_usage: None,
            transcript_step: None,
            last_tool_step: None,
        };
        store
            .activate_provider_turn(attempt.id, &state, &p, &state.quota.observations, || Ok(()))
            .unwrap();
        let session = GeminiAttempt {
            running: Some(running),
            wire,
            profile: Profile::new(Path::new("/bin/bash")).unwrap(),
            assignment: a,
            policy: p,
            state,
            events: VecDeque::new(),
            continuation: None,
            transcript: transcript::Transcript::default(),
            native: None,
            usage_baseline: None,
        };
        Self {
            _root: root,
            store,
            task,
            session,
        }
    }
    fn send(&mut self, value: Value) -> Result<()> {
        self.session.wire.send(&value)?;
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if matches!(
                self.session
                    .next_event(&mut self.store, Duration::from_millis(50))?,
                Some(GeminiEvent::Turn { .. })
            ) {
                return Ok(());
            }
        }
        anyhow::bail!("fixture did not complete")
    }
    fn result(turns: u64, usage: bool) -> Value {
        let mut v = json!({"event":"result","result":{"conversation_id":"fixture-session","status":"SUCCESS","num_turns":turns,"json_schema":protocol::schema(),"structured_output":{"actions":[],"summary":"done"}}});
        if usage {
            v["result"]["usage"] = json!({"input_tokens":10*turns,"cache_read_tokens":20*turns,"output_tokens":5*turns,"thinking_tokens":turns,"total_tokens":15*turns});
        }
        v
    }
    fn next_turn(&mut self) {
        self.session.state.turn_status = Some(TurnStatus::Running);
        self.session.state.turns_started += 1;
        self.session.state.usage_current = false;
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
        p.send(SessionFixture::result(1, true)).unwrap();
        p.next_turn();
        p.send(SessionFixture::result(2, complete)).unwrap();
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
fn cancellation_blocks_late_file_proposals_and_retains_incomplete_usage() {
    let mut p = SessionFixture::new();
    p.store
        .request_stop(p.session.state.attempt_id, Outcome::Cancelled)
        .unwrap();
    let mut v = SessionFixture::result(1, false);
    v["result"]["structured_output"]["actions"] = json!([{"name":"sitta_write_file","path":"late.txt","content":"late","expected_sha256":null}]);
    p.send(v).unwrap();
    assert!(!p.task.workspace.join("late.txt").exists());
    assert!(p.session.close(&mut p.store).unwrap().confirmed());
    let report = p.store.report(p.task.id).unwrap();
    assert_eq!(report.task.state, TaskState::Interrupted);
    assert!(report.tokens[0].tokens.incomplete);
}

#[test]
fn finish_tool_progress_is_data_and_quota_stop_after_result_allows_handoff() {
    let mut p = SessionFixture::new();
    p.session.handle(&mut p.store,json!({"event":"step_update","step_update":{"conversation_id":"fixture-session","step_type":"tool","state":"ACTIVE","tool_name":"finish","tool_info":{"name":"finish","parameters":{"actions":[]}}}})).unwrap();
    assert_eq!(p.session.state.turn_status, Some(TurnStatus::Running));
    p.send(SessionFixture::result(1, true)).unwrap();
    p.session.state.quota.observations[0].used_percent = 90.;
    p.session.stop_for_quota(&mut p.store).unwrap();
    assert!(p.session.close(&mut p.store).unwrap().confirmed());
    let report = p.store.report(p.task.id).unwrap();
    assert_eq!(report.attempts[0].attempt.outcome, Some(Outcome::Fallback));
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
        let mut wire = JsonLines::new(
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
        p.session.wire = JsonLines::new(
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
            assert!(matches!(event, Some(GeminiEvent::Turn { .. })));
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
fn unsupported_windows_survive_cached_reads_reopen_and_keep_their_expiry() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("state.sqlite");
    let mut store = Store::open(&path).unwrap();
    let a = assignment();
    let p = policy(&a);
    let good = quota_value(0.9);
    observe_quota(&mut store, "fixture", &good, 1000).unwrap();
    let mut unsupported = good.clone();
    unsupported["groups"][0]["buckets"].as_array_mut().unwrap().push(json!({"id":"five-hour","window":"five-hour","remaining_fraction":0.,"reset_time":"2030-01-07T00:00:00Z"}));
    assert!(observe_quota(&mut store, "fixture", &unsupported, 2000).is_err());
    drop(store);
    let mut store = Store::open(&path).unwrap();
    let q = observe_quota(&mut store, "fixture", &good, 3000).unwrap();
    assert!(q.authorize(&a, &p, 3000).is_err());
    let expiry = q.unsupported.as_ref().unwrap().expires_ms.unwrap();
    let mut renewed = good.clone();
    renewed["groups"][0]["buckets"][0]["reset_time"] = "2030-01-15T00:00:00Z".into();
    let q = observe_quota(&mut store, "fixture", &renewed, expiry - 1000).unwrap();
    assert_eq!(q.unsupported.unwrap().expires_ms, Some(expiry));
    let q = observe_quota(&mut store, "fixture", &renewed, expiry + 1).unwrap();
    q.authorize(&a, &p, expiry + 1).unwrap();
}
#[test]
fn unsupported_window_without_reset_cannot_be_cleared_by_a_supported_shape() {
    let root = tempfile::tempdir().unwrap();
    let mut store = Store::open(&root.path().join("state.sqlite")).unwrap();
    let mut value = quota_value(0.9);
    value["groups"][0]["buckets"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id":"unknown","window":"unknown","remaining_fraction":0.}));
    assert!(observe_quota(&mut store, "fixture", &value, 1000).is_err());
    let good = quota_value(0.99);
    let q = observe_quota(&mut store, "fixture", &good, 2000).unwrap();
    assert!(q.unsupported.as_ref().unwrap().expires_ms.is_none());
    assert!(q
        .authorize(&assignment(), &policy(&assignment()), 2000)
        .is_err());
}
#[test]
fn failed_cancel_preserves_file_results_until_persistence_succeeds() {
    let mut p = SessionFixture::new();
    p.send(SessionFixture::result(1, true)).unwrap();
    p.session.continuation = Some("saved file result".into());
    p.store.db.execute_batch("CREATE TRIGGER fail_stop BEFORE UPDATE ON attempts BEGIN SELECT RAISE(FAIL, 'simulated storage error'); END;").unwrap();
    assert!(p
        .session
        .interrupt(&mut p.store, Outcome::Cancelled)
        .is_err());
    assert_eq!(p.session.continuation.as_deref(), Some("saved file result"));
    assert!(p
        .store
        .attempt(p.session.state.attempt_id)
        .unwrap()
        .stop_requested
        .is_none());
    assert!(p.session.close(&mut p.store).is_err());
    p.store.db.execute_batch("DROP TRIGGER fail_stop").unwrap();
    p.session
        .interrupt(&mut p.store, Outcome::Cancelled)
        .unwrap();
    assert!(p.session.continuation.is_none());
    assert!(p.session.close(&mut p.store).unwrap().confirmed());
    assert_eq!(
        p.store.report(p.task.id).unwrap().attempts[0]
            .attempt
            .outcome,
        Some(Outcome::Cancelled)
    );
}
#[test]
fn separate_metadata_failure_preserves_completed_execution_for_fallback() {
    let mut p = SessionFixture::new();
    let mut value = SessionFixture::result(1, true);
    value["result"]["structured_output"]["actions"] =
        json!([{"name":"sitta_read_file","path":"file.txt","content":null,"expected_sha256":null}]);
    // The fixture executable cannot service metadata; the execution receipt is valid.
    p.send(value).unwrap();
    assert!(!p.session.state.protocol_failed);
    assert!(p.session.close(&mut p.store).unwrap().confirmed());
    let report = p.store.report(p.task.id).unwrap();
    assert_eq!(report.attempts[0].attempt.outcome, Some(Outcome::Fallback));
    assert_ne!(report.task.state, TaskState::Blocked);
    assert!(!report.tokens[0].tokens.incomplete);
}
#[test]
fn large_read_batches_fit_the_wire_without_truncating_contents_or_losing_writes() {
    for (content, read_count) in [("x".repeat(256 * 1024), 16), ("\0".repeat(256 * 1024), 15)] {
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("large.txt"), &content).unwrap();
        let read =
            files::run(root.path(), "sitta_read_file", &json!({"path":"large.txt"})).unwrap();
        let mut replies: Vec<_> = (0..read_count)
            .map(|i| json!({"action":i,"result":read}))
            .collect();
        let write = files::run(
            root.path(),
            "sitta_write_file",
            &json!({"path":"new.txt","content":"retained","expected_sha256":null}),
        )
        .unwrap();
        if read_count == 15 {
            replies.push(json!({"action":15,"result":write}));
        }
        let input = file_results(replies).unwrap();
        JsonLines::validate_request(&user_message(&input)).unwrap();
        let json = input
            .split_once(": ")
            .unwrap()
            .1
            .split_once("\nContinue")
            .unwrap()
            .0;
        let replies: Vec<Value> = serde_json::from_str(json).unwrap();
        assert!(replies[..read_count]
            .iter()
            .any(|r| r.get("error").is_some()));
        assert!(replies[..read_count]
            .iter()
            .any(|r| r["result"]["content"] == content));
        for r in &replies[..read_count] {
            if r.get("result").is_some() {
                assert_eq!(r["result"], read);
            }
        }
        if read_count == 15 {
            assert_eq!(replies[15]["result"], write);
        }
        assert_eq!(
            fs::read_to_string(root.path().join("new.txt")).unwrap(),
            "retained"
        );
    }
}
#[test]
fn oversized_local_submission_preserves_turn_state_and_pending_results() {
    let mut p = SessionFixture::new();
    p.send(SessionFixture::result(1, true)).unwrap();
    p.session.continuation = Some("x".repeat(4 * 1024 * 1024));
    assert!(p
        .session
        .continue_turn(&mut p.store)
        .unwrap_err()
        .to_string()
        .contains("exceeds size limit"));
    assert!(!p.session.state.protocol_failed);
    assert_eq!(p.session.state.turns_started, 1);
    assert_eq!(p.session.state.turn_status, Some(TurnStatus::Completed));
    assert!(p.session.continuation.is_some());
    p.session
        .interrupt(&mut p.store, Outcome::Cancelled)
        .unwrap();
    assert!(p.session.close(&mut p.store).unwrap().confirmed());
}

#[test]
fn transcript_thinking_is_saved_before_turn_end_without_affecting_execution() {
    for valid in [true, false] {
        let mut p = SessionFixture::new();
        let path = p.session.profile.root.join(
            "antigravity-cli/brain/fixture-session/.system_generated/logs/transcript_full.jsonl",
        );
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let data = if valid {
            concat!(
                "{\"step_index\":0,\"source\":\"USER_EXPLICIT\",\"type\":\"USER_INPUT\",\"status\":\"DONE\"}\n",
                "{\"step_index\":1,\"source\":\"MODEL\",\"type\":\"PLANNER_RESPONSE\",\"status\":\"DONE\",\"thinking\":\"검증할 조건을 정리합니다.\",\"content\":\"hidden control\"}\n"
            )
        } else {
            "invalid display log\n"
        };
        fs::write(path, data).unwrap();
        p.store.begin_timeline_turn(p.task.id).unwrap();
        p.session
            .handle(&mut p.store, SessionFixture::result(1, true))
            .unwrap();
        let attempt = p.store.attempt(p.session.state.attempt_id).unwrap();
        let mut thinking = 0;
        let mut ended = false;
        while let Some(event) = p.session.events.pop_front() {
            p.store
                .capture_activity(&crate::orchestration::Activity::Provider {
                    attempt: &attempt,
                    event: crate::orchestration::ProviderEvent::Gemini(&event),
                })
                .unwrap();
            match event {
                GeminiEvent::Content(content) => {
                    assert!(!ended);
                    assert_eq!(content.kind, crate::content::ContentKind::Thinking);
                    thinking += 1;
                }
                GeminiEvent::Turn { status, .. } => {
                    assert_eq!(status, TurnStatus::Completed);
                    ended = true;
                }
                _ => {}
            }
        }
        assert!(ended);
        assert_eq!(thinking, usize::from(valid));
        p.store.end_timeline_turn(p.task.id).unwrap();
        let page = p.store.timeline(p.task.id, None, 100).unwrap();
        assert_eq!(
            page.entries
                .iter()
                .filter(|e| e.text == "검증할 조건을 정리합니다.")
                .count(),
            usize::from(valid)
        );
        assert!(!serde_json::to_string(&page)
            .unwrap()
            .contains("hidden control"));
        assert!(!p.session.state.protocol_failed);
        assert!(p.session.close(&mut p.store).unwrap().confirmed());
        assert!(
            !p.store.report(p.task.id).unwrap().tokens[0]
                .tokens
                .incomplete
        );
    }
}

#[test]
fn native_os_profile_keeps_hook_settings_socket_and_other_workspaces_immutable() {
    for writes in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        let private = root.join("private");
        for dir in ["config", "antigravity-cli", "workspace"] {
            fs::create_dir_all(private.join(dir)).unwrap();
        }
        let workspace = root.join("task");
        fs::create_dir(&workspace).unwrap();
        let settings = private.join("antigravity-cli/settings.json");
        let hook = private.join("config/gate.sh");
        let socket = private.join("config/g");
        let outside = root.join("other");
        for path in [&settings, &hook, &socket, &outside] {
            fs::write(path, "original").unwrap();
        }
        let sandbox = isolation::native_sandbox(&private, &workspace, writes, None).unwrap();
        let script = r#"for target in "$1" "$2" "$3" "$4"; do printf changed > "$target"; /bin/rm "$target"; done; printf workspace > "$5"; /usr/bin/true"#;
        let output = Command::new("/usr/bin/sandbox-exec")
            .args(["-p", &sandbox, "/bin/sh", "-c", script, "fixture"])
            .args([
                &settings,
                &hook,
                &socket,
                &outside,
                &workspace.join("result"),
            ])
            .output()
            .unwrap();
        assert!(output.status.success());
        for path in [&settings, &hook, &socket, &outside] {
            assert_eq!(fs::read_to_string(path).unwrap(), "original");
        }
        assert_eq!(workspace.join("result").exists(), writes);
    }
}

use crate::test_support as provider_fixture;

#[test]
fn rejected_metadata_stream_stops_children_after_leader_exit() -> Result<()> {
    use provider_fixture::{Project, Provider};
    let p = Project::new()?;
    let client = p.fixture(Provider::Gemini)?;
    let mut profile = Profile::new(&client.executable)?;
    let (account, _) = profile.metadata("config")?;
    let workspace = profile.cwd.clone();
    let _bridge = profile.enable_native(&workspace, false, None, &account, "Inspect metadata")?;
    p.mode(Provider::Gemini, "metadata-orphan")?;
    assert!(profile.verify_stream("gemini-fixture", &account).is_err());
    let pid: i32 = fs::read_to_string(profile.root.join("tmp/metadata-child.pid"))?.parse()?;
    struct ChildCleanup(i32);
    impl Drop for ChildCleanup {
        fn drop(&mut self) {
            unsafe { libc::kill(self.0, libc::SIGKILL) };
        }
    }
    let cleanup = ChildCleanup(pid);
    let deadline = Instant::now() + Duration::from_secs(2);
    while unsafe { libc::kill(pid, 0) } == 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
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
    use crate::providers::ApprovalDecision;
    use provider_fixture::{Discovery, Project, Provider};
    let mut p = Project::new()?;
    let client = p.fixture(Provider::Gemini)?;
    p.mode(Provider::Gemini, "native-command-async")?;
    fs::write(
        p.root.path().join("gemini/native-command"),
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
    let Discovery::Gemini(d) = discovery else {
        unreachable!()
    };
    let mut s = GeminiAttempt::connect_native(&mut p.store, attempt.id, &d)?;
    s.start_turn(&mut p.store, "run the command before the next write")?;
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut saw_done = false;
    let next = loop {
        ensure!(Instant::now() < deadline, "next approval did not arrive");
        match s.next_event(&mut p.store, Duration::from_millis(20))? {
            Some(GeminiEvent::Approval(request)) => {
                if request.params["tool_name"] == "run_command" {
                    assert!(s.message_boundary_ready(&p.store)?);
                    s.answer_approval(&mut p.store, &request, ApprovalDecision::Approve)?;
                } else {
                    break request;
                }
            }
            Some(GeminiEvent::Tool(run)) if run.status == AgentToolStatus::Completed => {
                saw_done = true;
            }
            _ => {}
        }
    };
    assert!(
        saw_done,
        "fixture must report DONE before the next approval"
    );
    assert!(!p.workspace.join("current-finished").exists());
    assert!(!s.message_boundary_ready(&p.store)?);
    // The pending-message path declines the next call, then lets this turn
    // finish naturally. It must not turn the message into cancellation.
    s.answer_approval(&mut p.store, &next, ApprovalDecision::Decline)?;
    assert!(p.store.attempt(attempt.id)?.stop_requested.is_none());
    fs::write(p.workspace.join("finish-current"), "release")?;
    loop {
        ensure!(Instant::now() < deadline, "terminal result did not arrive");
        if matches!(
            s.next_event(&mut p.store, Duration::from_millis(20))?,
            Some(GeminiEvent::Turn { .. })
        ) {
            break;
        }
    }
    assert!(p.workspace.join("current-finished").exists());
    assert!(!p.workspace.join("stale-next.txt").exists());
    assert!(p.store.attempt(attempt.id)?.stop_requested.is_none());
    assert!(!s.message_boundary_ready(&p.store)?);
    s.confirm_native_stop(
        &mut p.store,
        &AgentStop {
            attempt_id: attempt.id,
            turn_id: s.state.turn_id.clone().unwrap(),
            external_writers_stopped: true,
            detail: "fixture waited for its only foreground child and starts no external writers"
                .into(),
        },
    )?;
    assert!(s.close(&mut p.store)?.confirmed());
    s.native.as_mut().unwrap().clear_turn()?;
    assert!(s.message_boundary_ready(&p.store)?);
    Ok(())
}

#[test]
fn expired_quota_rechecks_parent_and_child_approvals_without_a_wall_clock_race() -> Result<()> {
    use crate::providers::ApprovalDecision;
    use provider_fixture::{Discovery, Project, Provider};
    fn approval(s: &mut GeminiAttempt, store: &mut Store) -> Result<GeminiApproval> {
        let end = Instant::now() + Duration::from_secs(10);
        loop {
            ensure!(Instant::now() < end, "approval did not arrive");
            if let Some(GeminiEvent::Approval(r)) =
                s.next_event(store, Duration::from_millis(20))?
            {
                return Ok(r);
            }
        }
    }
    for child in [false, true] {
        let mut p = Project::new()?;
        fs::write(p.workspace.join("fixture.txt"), "child observation")?;
        let client = p.fixture(Provider::Gemini)?;
        p.mode(
            Provider::Gemini,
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
        let Discovery::Gemini(d) = discovery else {
            unreachable!()
        };
        let mut s = GeminiAttempt::connect_native(&mut p.store, attempt.id, &d)?;
        s.start_turn(&mut p.store, "read the fixture")?;
        let mut request = approval(&mut s, &mut p.store)?;
        if child {
            s.answer_approval(&mut p.store, &request, ApprovalDecision::Approve)?;
            request = approval(&mut s, &mut p.store)?;
            assert!(request.params["child_id"].is_string());
        }
        // Expire only after the exact approval is pending. Setup speed and
        // CPU load do not determine which boundary this test exercises.
        let expired = now()? - 60_001;
        for observation in &mut s.state.quota.observations {
            observation.observed_ms = expired;
        }
        s.state.quota.credits_checked_ms = expired;
        p.store
            .merge_provider_snapshot("google:antigravity-cli", &s.state.account, |_| {
                Ok(s.state.quota.clone())
            })?;
        p.mode(Provider::Gemini, "high")?;
        s.answer_approval(&mut p.store, &request, ApprovalDecision::Approve)?;
        assert_eq!(
            p.store.attempt(attempt.id)?.stop_requested,
            Some(Outcome::Fallback)
        );
        assert!(s
            .answer_approval(&mut p.store, &request, ApprovalDecision::Approve)
            .is_err());
        assert!(
            s.abort(&mut p.store, Outcome::Fallback)?
                .owned_processes_stopped
        );
        assert!(!p.workspace.join("result.txt").exists());
    }
    Ok(())
}

#[test]
fn metadata_refresh_cannot_approve_parent_or_child_before_pending_account_events() -> Result<()> {
    use crate::providers::{ApprovalDecision, ApprovalPendingInput};
    use provider_fixture::{Discovery, Project, Provider};
    for child in [false, true] {
        let mut p = Project::new()?;
        fs::write(p.workspace.join("fixture.txt"), "child observation")?;
        let client = p.fixture(Provider::Gemini)?;
        p.mode(
            Provider::Gemini,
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
            "approval event boundary",
        )?;
        let Discovery::Gemini(d) = discovery else {
            unreachable!()
        };
        let mut s = GeminiAttempt::connect_native(&mut p.store, attempt.id, &d)?;
        s.start_turn(&mut p.store, "read the fixture")?;
        let deadline = Instant::now() + Duration::from_secs(5);
        let request = loop {
            ensure!(Instant::now() < deadline);
            if let Some(GeminiEvent::Approval(r)) =
                s.next_event(&mut p.store, Duration::from_millis(20))?
            {
                if child && r.params["child_id"].is_null() {
                    s.answer_approval(&mut p.store, &r, ApprovalDecision::Approve)?;
                } else {
                    break r;
                }
            }
        };
        let expired = now()? - 60_001;
        for observation in &mut s.state.quota.observations {
            observation.observed_ms = expired;
        }
        s.state.quota.credits_checked_ms = expired;
        p.store
            .merge_provider_snapshot("google:antigravity-cli", &s.state.account, |_| {
                Ok(s.state.quota.clone())
            })?;
        fs::write(
            p.workspace.join("approval-tail.json"),
            serde_json::to_vec(&json!({"event":"sitta_account","account":"different"}))?,
        )?;
        let deadline = Instant::now() + Duration::from_secs(5);
        while !p.workspace.join("approval-tail-ready").exists() {
            ensure!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
        }
        let error = s
            .answer_approval(&mut p.store, &request, ApprovalDecision::Approve)
            .unwrap_err();
        assert!(error.is::<ApprovalPendingInput>(), "{error:#}");
        assert!(s.pending_approval().is_some_and(|r| r == &request));
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            ensure!(Instant::now() < deadline);
            if s.next_event(&mut p.store, Duration::from_millis(20))
                .is_err()
            {
                break;
            }
        }
        assert!(s.state.protocol_failed);
        assert!(!p.workspace.join("result.txt").exists());
        assert!(
            s.abort(&mut p.store, Outcome::Cancelled)?
                .owned_processes_stopped
        );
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
    let next = protocol::quota("display", &raw, 200).unwrap();
    assert_eq!(next.observations.len(), 1);
    assert_eq!(next.display_windows.as_ref().unwrap().len(), 2);
    assert_eq!(
        next.display_windows.as_ref().unwrap()[1].used_percent,
        Some(50.)
    );
    let sparse = q.merge(Some(next), 300);
    assert_eq!(sparse.display_windows.as_ref().unwrap()[1].observed_ms, 200);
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
fn screen_partial_gemini_observations_survive_strict_errors_without_changing_authority() {
    let assignment = assignment();
    let policy = policy(&assignment);
    for previous in [None, Some(false), Some(true)] {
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
            let mut before = GeminiQuota {
                display_windows: None,
                observations: Vec::new(),
                credits_checked_ms: -1,
                credits_enabled: false,
                blocked_until_ms: None,
                unsupported: None,
            };
            if let Some(blocked) = previous {
                let mut raw = quota_value(0.5);
                raw["groups"].as_array_mut().unwrap().push(json!({"name":"Claude and GPT models","buckets":[{"id":"3p-weekly","window":"weekly","remaining_fraction":0.5,"reset_time":"2030-01-08T00:00:00Z"}]}));
                before = protocol::quota("fixture", &raw, 100).unwrap();
                before.blocked_until_ms = blocked.then_some(4000);
                store
                    .merge_provider_snapshot("google:antigravity-cli", "fixture", |_| {
                        Ok(before.clone())
                    })
                    .unwrap();
            }
            let mut raw = quota_value(0.8);
            raw["groups"][0]["buckets"][0][field] = value;
            let strict_error = protocol::quota("fixture", &raw, 200).unwrap_err();
            assert!(!strict_error.is::<GeminiQuotaRejection>());
            let error = observe_quota(&mut store, "fixture", &raw, 200).unwrap_err();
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
            if previous.is_some() {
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
            let saved: GeminiQuota = serde_json::from_str(&saved).unwrap();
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
            isolation::native_sandbox(&private, &workspace, writes, Some(&source.join(".git")))?;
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
fn gemini_credits_require_own_permission_and_fresh_settings_evidence() {
    let at = now().unwrap();
    let a = assignment();
    let mut p = policy(&a);
    p.set_credits(crate::providers::Provider::Codex, &a.model.account, true);
    p.set_credits(crate::providers::Provider::Claude, &a.model.account, true);
    let mut quota = protocol::quota("fixture", &quota_value(0.9), at).unwrap();
    quota.credits_enabled = true;
    assert!(quota.authorize(&a, &p, at).is_err());
    p.set_credits(crate::providers::Provider::Gemini, "other-account", true);
    assert!(quota.authorize(&a, &p, at).is_err());
    p.set_credits(crate::providers::Provider::Gemini, &a.model.account, true);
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
fn gemini_connection_applies_credits_only_in_private_profile_and_checks_effective_value() {
    let mut p = crate::test_support::Project::new().unwrap();
    let client = p.fixture(crate::test_support::Provider::Gemini).unwrap();
    for allow in [false, true] {
        let mut stages = Vec::new();
        let discovery = GeminiDiscovery::read_with_progress(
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
    p.mode(crate::test_support::Provider::Gemini, "credits-mismatch")
        .unwrap();
    assert!(GeminiDiscovery::read_with_progress(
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
        .any(|e| matches!(e, GeminiEvent::Text(text) if text == "visible")));
    let mut foreign = event;
    foreign["step_update"]["conversation_id"] = json!("another-session");
    assert!(p.session.handle(&mut p.store, foreign).is_err());
    assert_eq!(serde_json::to_value(&p.session.state).unwrap(), saved);
    tx.rollback().unwrap();
    p.send(SessionFixture::result(1, true)).unwrap();
    assert!(p.session.close(&mut p.store).unwrap().confirmed());
}

#[test]
fn model_catalog_keeps_gemini_rows_when_another_row_is_invalid() {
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
