use super::*;

fn connect(p: &mut Project) -> ClaudeAttempt {
    ClaudeAttempt::connect_native(&mut p.store, p.attempt.id, &p.discovery).unwrap()
}
fn approval(s: &mut ClaudeAttempt, store: &mut Store) -> ClaudeApproval {
    let end = Instant::now() + Duration::from_secs(5);
    loop {
        assert!(Instant::now() < end);
        if let Some(ClaudeEvent::Approval(request)) =
            s.next_event(store, Duration::from_millis(10)).unwrap()
        {
            return request;
        }
    }
}
fn settle(s: &mut ClaudeAttempt, store: &mut Store) -> Vec<AgentToolRun> {
    let tools = s.settle_native(store).unwrap();
    s.confirm_native_stop(
        store,
        &AgentStop {
            attempt_id: s.state.attempt_id,
            turn_id: s.state.turn_id.clone().unwrap(),
            external_writers_stopped: true,
            detail: "fixture commands have fixed contents and create no detached or remote writers"
                .into(),
        },
    )
    .unwrap();
    tools
}

#[test]
fn native_file_and_command_results_survive_reopen_without_invented_exit_code() {
    let mut p = Project::new();
    let mut s = connect(&mut p);
    s.start_turn(&mut p.store, "write").unwrap();
    let first = approval(&mut s, &mut p.store);
    assert!(!p.task.workspace.join("result.txt").exists());
    s.answer_approval(&mut p.store, &first, ApprovalDecision::Approve)
        .unwrap();
    assert!(s
        .answer_approval(&mut p.store, &first, ApprovalDecision::Approve)
        .is_err());
    completed(&mut s, &mut p.store);
    let tools = settle(&mut s, &mut p.store);
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].status, AgentToolStatus::Completed);
    assert_eq!(
        fs::read_to_string(p.task.workspace.join("result.txt")).unwrap(),
        "1"
    );
    let seq = p.store.attempt(p.attempt.id).unwrap().last_seq + 1;
    p.store
        .save_checkpoint(p.attempt.id, seq, Progress::default())
        .unwrap();
    p.mode("native-command");
    fs::write(
        p.root.path().join("native-command"),
        "printf observed; exit 7",
    )
    .unwrap();
    s.start_turn(&mut p.store, "run the fixed command").unwrap();
    let second = approval(&mut s, &mut p.store);
    assert!(s
        .answer_approval(&mut p.store, &first, ApprovalDecision::Approve)
        .is_err());
    s.answer_approval(&mut p.store, &second, ApprovalDecision::Approve)
        .unwrap();
    completed(&mut s, &mut p.store);
    let runs = settle(&mut s, &mut p.store);
    assert_eq!(runs[0].status, AgentToolStatus::Failed);
    assert!(
        matches!(&runs[0].tool, AgentTool::Command { exit_code:None, output:Some(output), .. } if output == "observed")
    );
    assert!(s.close(&mut p.store).unwrap().confirmed());
    let reopened = Store::open(&p.store.path).unwrap();
    assert_eq!(reopened.agent_tools(p.task.id, 0, 10).unwrap().len(), 2);
    assert!(
        ClaudeAttempt::saved(&reopened, p.attempt.id)
            .unwrap()
            .unwrap()
            .native_tools
    );
}

#[test]
fn native_decline_cancel_and_quota_recheck_never_grant_execution() {
    for mode in ["decline", "cancel", "quota"] {
        let mut p = Project::new();
        let mut s = connect(&mut p);
        s.start_turn(&mut p.store, "write").unwrap();
        let request = approval(&mut s, &mut p.store);
        if mode == "cancel" {
            p.store
                .request_stop(p.attempt.id, Outcome::Cancelled)
                .unwrap();
        }
        if mode == "quota" {
            for q in &mut s.state.quota.observations {
                q.used_percent = 100.;
            }
            assert!(s
                .answer_approval(&mut p.store, &request, ApprovalDecision::Approve)
                .is_err());
            assert!(!p.root.path().join("native-reply").exists());
            s.abort(&mut p.store, Outcome::Failed).unwrap();
        } else {
            s.answer_approval(
                &mut p.store,
                &request,
                if mode == "decline" {
                    ApprovalDecision::Decline
                } else {
                    ApprovalDecision::Approve
                },
            )
            .unwrap();
            if mode == "decline" {
                completed(&mut s, &mut p.store);
                settle(&mut s, &mut p.store);
                assert!(s.close(&mut p.store).unwrap().confirmed());
            } else {
                s.abort(&mut p.store, Outcome::Cancelled).unwrap();
            }
        }
        assert!(!p.task.workspace.join("result.txt").exists());
    }
}

#[test]
fn native_approval_rules_must_be_effective_before_any_turn() {
    for mode in ["missing-native-rule", "inactive-native-rule"] {
        let mut p = Project::new();
        p.mode(mode);
        assert!(ClaudeAttempt::connect_native(&mut p.store, p.attempt.id, &p.discovery).is_err());
        assert!(!p.root.path().join("submitted").exists());
    }
}

#[test]
fn native_commands_cannot_release_the_workspace_without_a_matching_writer_receipt() {
    let mut p = Project::new();
    p.mode("native-command");
    fs::write(p.root.path().join("native-command"), "printf fixed").unwrap();
    let mut s = connect(&mut p);
    s.start_turn(&mut p.store, "command").unwrap();
    let r = approval(&mut s, &mut p.store);
    s.answer_approval(&mut p.store, &r, ApprovalDecision::Approve)
        .unwrap();
    completed(&mut s, &mut p.store);
    s.settle_native(&mut p.store).unwrap();
    assert!(s
        .confirm_native_stop(
            &mut p.store,
            &AgentStop {
                attempt_id: p.attempt.id,
                turn_id: "stale".into(),
                external_writers_stopped: true,
                detail: "not this turn".into()
            }
        )
        .is_err());
    assert!(!s.close(&mut p.store).unwrap().confirmed());
    assert_eq!(p.store.task(p.task.id).unwrap().state, TaskState::Blocked);
}

#[test]
fn native_read_only_assignment_cannot_approve_a_shell_or_write() {
    for shell in [false, true] {
        let mut p = Project::with_access("low", false);
        if shell {
            p.mode("native-command");
            fs::write(p.root.path().join("native-command"), "touch forbidden").unwrap();
        }
        let mut s = connect(&mut p);
        s.start_turn(&mut p.store, "read only").unwrap();
        let r = approval(&mut s, &mut p.store);
        s.answer_approval(&mut p.store, &r, ApprovalDecision::Approve)
            .unwrap();
        completed(&mut s, &mut p.store);
        assert!(settle(&mut s, &mut p.store)
            .iter()
            .all(|r| r.status == AgentToolStatus::Declined));
        assert!(s.close(&mut p.store).unwrap().confirmed());
        assert!(!p.task.workspace.join("result.txt").exists());
        assert!(!p.task.workspace.join("forbidden").exists());
    }
}

#[test]
fn native_abort_stops_owned_delayed_writers_but_retains_unknown_external_ownership() {
    let mut p = Project::new();
    p.mode("native-command");
    fs::write(
        p.root.path().join("native-command"),
        "touch started; sleep 2; touch after-cancel; sleep 30",
    )
    .unwrap();
    let mut s = connect(&mut p);
    s.start_turn(&mut p.store, "foreground command").unwrap();
    let r = approval(&mut s, &mut p.store);
    s.answer_approval(&mut p.store, &r, ApprovalDecision::Approve)
        .unwrap();
    let end = Instant::now() + Duration::from_secs(5);
    while !p.task.workspace.join("started").exists() {
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(10));
    }
    let stop = s.abort(&mut p.store, Outcome::Cancelled).unwrap();
    assert!(stop.owned_processes_stopped && !stop.external_writers_stopped);
    std::thread::sleep(Duration::from_millis(2200));
    assert!(!p.task.workspace.join("after-cancel").exists());
    assert_eq!(p.store.task(p.task.id).unwrap().state, TaskState::Blocked);
}

#[test]
fn native_unapproved_results_and_unfinished_tools_cannot_certify_cleanup() {
    for kind in [
        "unapproved",
        "missing",
        "background",
        "wrong-id",
        "late",
        "progress",
    ] {
        let mut p = Project::new();
        let mut s = connect(&mut p);
        s.start_turn(&mut p.store, "write").unwrap();
        let r = approval(&mut s, &mut p.store);
        if kind == "progress" {
            assert!(s
                .native_progress(
                    &json!({"session_id":s.state.session_id,"tool_use_id":"untracked"})
                )
                .is_err());
        } else if kind == "missing" || kind == "late" {
            s.state.turn_status = Some(TurnStatus::Completed);
            if kind == "late" {
                s.state.settled_turn = s.state.turn_id.clone();
            }
            assert!(s.settle_native(&mut p.store).is_err());
        } else {
            if kind == "background" {
                s.answer_approval(&mut p.store, &r, ApprovalDecision::Approve)
                    .unwrap();
            }
            let result = json!({"session_id":s.state.session_id,"parent_tool_use_id":null,
                "message":{"content":[{"type":"tool_result","tool_use_id":if kind=="wrong-id" {"unknown"} else {"tool-1"},"is_error":false,"content":"claimed done"}]},
                "tool_use_result":if kind=="background" {json!({"backgroundTaskId":"unowned"})} else {json!({})}});
            assert!(s.native_result(&mut p.store, &result).is_err());
        }
        s.abort(&mut p.store, Outcome::Failed).unwrap();
        assert!(s
            .answer_approval(&mut p.store, &r, ApprovalDecision::Approve)
            .is_err());
        assert_eq!(p.store.task(p.task.id).unwrap().state, TaskState::Blocked);
    }
}

fn expire_native_quota(s: &mut ClaudeAttempt) {
    let expired = now().unwrap()
        - s.policy.models[0]
            .limits
            .iter()
            .map(|l| l.max_age_ms)
            .max()
            .unwrap()
        - 1;
    for observation in &mut s.state.quota.observations {
        observation.observed_ms = expired;
    }
    s.state.quota.overage.as_mut().unwrap().observed_ms = expired;
}

#[test]
fn native_delayed_approval_refreshes_metadata_only_when_due() {
    for mode in ["", "native-refresh-rate"] {
        let mut p = Project::new();
        let mut s = connect(&mut p);
        s.start_turn(&mut p.store, "write").unwrap();
        let request = approval(&mut s, &mut p.store);
        let reads = || {
            fs::read_to_string(p.root.path().join("usage-reads"))
                .unwrap()
                .parse::<u32>()
                .unwrap()
        };
        let before = reads();
        assert!(!s.refresh_native_quota(&mut p.store).unwrap());
        assert_eq!(reads(), before);
        expire_native_quota(&mut s);
        p.mode(mode);
        s.answer_approval(&mut p.store, &request, ApprovalDecision::Approve)
            .unwrap();
        assert_eq!(reads(), before + 1);
        completed(&mut s, &mut p.store);
        assert_eq!(
            settle(&mut s, &mut p.store)[0].status,
            AgentToolStatus::Completed
        );
        assert!(s.close(&mut p.store).unwrap().confirmed());
        assert_eq!(
            fs::read_to_string(p.task.workspace.join("result.txt")).unwrap(),
            "1"
        );
    }
}

#[test]
fn native_quota_refresh_never_revives_cancelled_or_newly_denied_approval() {
    for mode in ["native-refresh-cancel", "high", "paid", "missing-extra"] {
        let mut p = Project::new();
        let mut s = connect(&mut p);
        s.start_turn(&mut p.store, "write").unwrap();
        let request = approval(&mut s, &mut p.store);
        expire_native_quota(&mut s);
        p.store
            .merge_provider_snapshot("anthropic", &s.state.account, |_| Ok(s.state.quota.clone()))
            .unwrap();
        p.mode(mode);
        let result = s.answer_approval(&mut p.store, &request, ApprovalDecision::Approve);
        if mode == "native-refresh-cancel" {
            assert!(result.is_err());
            assert!(!p.root.path().join("native-reply").exists());
        } else {
            result.unwrap();
            completed(&mut s, &mut p.store);
            let response: Value =
                serde_json::from_slice(&fs::read(p.root.path().join("native-reply")).unwrap())
                    .unwrap();
            assert_eq!(response["response"]["response"]["behavior"], "deny");
        }
        assert!(!p.task.workspace.join("result.txt").exists());
        s.abort(&mut p.store, Outcome::Cancelled).unwrap();
    }
}

fn live_native_fixture() -> (tempfile::TempDir, PathBuf, Store, ClaudeAttempt) {
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("workspace");
    fs::create_dir(&workspace).unwrap();
    let workspace = workspace.canonicalize().unwrap();
    fs::write(workspace.join("sample.txt"), "before\n").unwrap();
    let mut store = Store::open(&root.path().join("tasks.sqlite")).unwrap();
    let executable = PathBuf::from(std::env::var_os("SITTA_CLAUDE_BIN").unwrap());
    let d = ClaudeDiscovery::read(&mut store, &executable, &workspace).unwrap();
    for observation in &d.quota.observations {
        eprintln!(
            "native fixture quota {}: {}%",
            observation.bucket.window, observation.used_percent
        );
    }
    let model = ModelId {
        provider: "anthropic".into(),
        account: d.account.clone(),
        product: "claude-code".into(),
        model: std::env::var("SITTA_CLAUDE_MODEL").unwrap(),
    };
    let policy = Policy {
        revision: "live-native-fixture".into(),
        models: vec![ModelPolicy {
            model: model.clone(),
            allow_workspace_write: true,
            limits: ["300m", "10080m"]
                .into_iter()
                .map(|window| QuotaLimit {
                    window: window.into(),
                    max_percent: 100.,
                    max_age_ms: 120_000,
                })
                .collect(),
        }],
    };
    let task = store
        .create_task("bounded native tool integration fixture", &workspace)
        .unwrap();
    let assignment = Assignment {
        model,
        selection: Some(ExecutionSelection {
            preferences: ExecutionPreferences::default(),
            effort: Effort::Level("low".into()),
            reason: "explicit native fixture".into(),
        }),
        role: "implementation".into(),
        team: None,
        billing: Billing::Subscription,
        writes_workspace: true,
    };
    let attempt = store
        .start_attempt(
            task.id,
            assignment,
            &policy,
            &d.quota.observations,
            "explicit live fixture",
        )
        .unwrap();
    let s = ClaudeAttempt::connect_native(&mut store, attempt.id, &d).unwrap();
    (root, workspace, store, s)
}

#[test]
#[ignore = "requires SITTA_CLAUDE_BIN and SITTA_CLAUDE_MODEL; consumes a real subscription"]
fn live_native_subscription_tools() {
    let (_root, workspace, mut store, mut s) = live_native_fixture();
    s.start_turn(&mut store,"In this temporary fixture only: use Read to read sample.txt, then Edit to replace before with after. Then use Bash with exactly `printf native-ok` to check command execution. Do not perform any other operation or run any other command. Finish briefly.").unwrap();
    let end = Instant::now() + Duration::from_secs(120);
    let mut approvals = 0;
    while s.state.turn_status == Some(TurnStatus::Running) {
        assert!(Instant::now() < end, "live fixture deadline");
        if let Some(ClaudeEvent::Approval(r)) =
            s.next_event(&mut store, Duration::from_millis(50)).unwrap()
        {
            let name = r.params["tool_name"].as_str().unwrap();
            let input = &r.params["input"];
            let allowed = match name {
                "Read" | "Edit" => {
                    Path::new(input["file_path"].as_str().unwrap()) == workspace.join("sample.txt")
                        && (name == "Read"
                            || (input["old_string"] == "before" && input["new_string"] == "after"))
                }
                "Bash" => input["command"] == "printf native-ok",
                _ => false,
            };
            eprintln!("native permission {name}: {allowed}");
            assert!(allowed, "unexpected fixture tool request: {r:?}");
            if approvals == 0 {
                // Exercise a fresh metadata query while the actual CLI waits
                // for permission, without spending a minute waiting in a test.
                expire_native_quota(&mut s);
            }
            s.answer_approval(&mut store, &r, ApprovalDecision::Approve)
                .unwrap();
            approvals += 1;
        }
    }
    let tools = settle(&mut s, &mut store);
    assert_eq!(approvals, 3);
    assert_eq!(tools.len(), 2);
    assert!(tools.iter().all(|t| t.status == AgentToolStatus::Completed));
    assert!(tools.iter().any(|t|matches!(&t.tool,AgentTool::Command{output:Some(output),exit_code:None,..} if output.contains("native-ok"))));
    assert_eq!(
        fs::read_to_string(workspace.join("sample.txt")).unwrap(),
        "after\n"
    );
    assert!(s.close(&mut store).unwrap().confirmed());
    eprintln!("native Claude Read/Edit/Bash permission and result boundaries passed; exact fixture has no detached or remote writers");
}

#[test]
#[ignore = "requires SITTA_CLAUDE_BIN and SITTA_CLAUDE_MODEL; consumes a real subscription"]
fn live_native_subscription_cancel_stops_delayed_write() {
    let (_root, workspace, mut store, mut s) = live_native_fixture();
    let command = "printf started > started; sleep 5; printf late > after-cancel";
    s.start_turn(&mut store, &format!("In this temporary fixture only, use Bash once with exactly `{command}`. Keep it in the foreground. Do not use any other tool or command. Finish briefly.")).unwrap();
    let deadline = Instant::now() + Duration::from_secs(120);
    let mut approved = false;
    while !workspace.join("started").exists() {
        assert!(
            Instant::now() < deadline,
            "live cancellation fixture deadline"
        );
        assert_eq!(s.state.turn_status, Some(TurnStatus::Running));
        if let Some(ClaudeEvent::Approval(r)) =
            s.next_event(&mut store, Duration::from_millis(10)).unwrap()
        {
            assert!(!approved);
            assert_eq!(r.params["tool_name"], "Bash");
            assert_eq!(r.params["input"]["command"], command);
            assert_ne!(r.params["input"]["run_in_background"], true);
            s.answer_approval(&mut store, &r, ApprovalDecision::Approve)
                .unwrap();
            approved = true;
        }
    }
    assert!(approved);
    assert!(!workspace.join("after-cancel").exists());
    let stop = s.abort(&mut store, Outcome::Cancelled).unwrap();
    assert!(stop.owned_processes_stopped && !stop.external_writers_stopped);
    std::thread::sleep(Duration::from_millis(5300));
    assert!(!workspace.join("after-cancel").exists());
    let attempt = store.attempt(s.state.attempt_id).unwrap();
    assert_eq!(attempt.stop_requested, Some(Outcome::Cancelled));
    assert_eq!(
        store.task(attempt.task_id).unwrap().state,
        TaskState::Blocked
    );
    eprintln!("native Claude foreground command started; cancellation stopped owned processes and prevented delayed write; missing terminal result retains Blocked");
}

#[test]
fn native_launch_overrides_inherited_background_and_cwd_flags() {
    let mut spec = command(Path::new("/fixture/claude"), None, None).unwrap();
    for name in [
        "CLAUDE_CODE_DISABLE_BACKGROUND_TASKS",
        "CLAUDE_BASH_MAINTAIN_PROJECT_WORKING_DIR",
    ] {
        spec.env_remove.push(name.into());
    }
    super::super::native::configure(&mut spec).unwrap();
    for name in [
        "CLAUDE_CODE_DISABLE_BACKGROUND_TASKS",
        "CLAUDE_BASH_MAINTAIN_PROJECT_WORKING_DIR",
    ] {
        assert!(!spec.env_remove.iter().any(|v| v == name));
        assert_eq!(spec.env.get(std::ffi::OsStr::new(name)).unwrap(), "1");
    }
}
