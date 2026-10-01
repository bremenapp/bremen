use super::*;
use std::{fs, process::Command};

fn quota_value(remaining: f64) -> Value {
    json!({"groups":[{"name":"Gemini Models","buckets":[{"id":"gemini-weekly","window":"weekly","remaining_fraction":remaining,"reset_time":"2030-01-08T00:00:00Z"}]}]})
}
fn assignment() -> Assignment {
    Assignment {
        model: ModelId {
            provider: "google".into(),
            account: "fixture".into(),
            product: "antigravity-cli".into(),
            model: "gemini-fixture".into(),
        },
        role: "implementation".into(),
        billing: Billing::Subscription,
        writes_workspace: true,
    }
}
fn policy(a: &Assignment) -> Policy {
    Policy {
        revision: "fixture".into(),
        models: vec![ModelPolicy {
            model: a.model.clone(),
            allow_workspace_write: true,
            limits: vec![QuotaLimit {
                window: "gemini-weekly".into(),
                max_percent: 80.,
                max_age_ms: 60_000,
            }],
        }],
    }
}
#[test]
fn subscription_identity_is_hashed_and_auth_changes_fail_closed() {
    let line = b"I1001 14:19:15.123456       1 server_oauth.go:198] applyAuthResult: email=Test@example.invalid, authMethod=consumer, quotaProject=";
    let v = protocol::diagnostic(line).unwrap().unwrap();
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
    protocol::settings(&config).unwrap();
    for key in ["useG1Credits", "allowNonWorkspaceAccess"] {
        let mut changed = config.clone();
        changed["config"][key] = true.into();
        assert!(protocol::settings(&changed).is_err());
    }
    let mut missing = config;
    missing["config"]
        .as_object_mut()
        .unwrap()
        .remove("useG1Credits");
    assert!(protocol::settings(&missing).is_err());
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
    assert!(!report.tokens.incomplete);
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
            report.tokens.input_tokens,
            Some(if complete { 60 } else { 30 })
        );
        assert_eq!(report.tokens.incomplete, !complete);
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
    assert!(report.tokens.incomplete);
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
    assert!(!report.tokens.incomplete);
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
