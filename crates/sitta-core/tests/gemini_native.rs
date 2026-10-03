#![cfg(target_os = "macos")]
#![allow(dead_code)]
mod support;
use anyhow::{ensure, Result};
use sitta_core::{codex::ApprovalDecision, gemini::*, *};
use std::{
    fs,
    path::PathBuf,
    time::{Duration, Instant},
};
use support::{Project, Provider};

fn connect(p: &mut Project, mode: &str) -> Result<GeminiAttempt> {
    let client = p.fixture(Provider::Gemini)?;
    p.mode(Provider::Gemini, mode)?;
    let discovery = client.discover(&mut p.store, &p.workspace)?;
    let mut assignment = discovery.assignment(&client);
    assignment.writes_workspace = mode != "native-readonly";
    let policy = Policy {
        revision: "native-boundary-fixture".into(),
        models: vec![ModelPolicy {
            model: assignment.model.clone(),
            allow_workspace_write: true,
            limits: vec![QuotaLimit {
                window: "gemini-weekly".into(),
                max_percent: 80.,
                max_age_ms: if mode == "native-quota" { 1000 } else { 60_000 },
            }],
        }],
    };
    if mode == "native-messages" {
        let team = p.store.default_team()?;
        let mut config = team.config;
        config.preferences = ExecutionPreferences {
            model: Preference::Fixed(assignment.model.clone()),
            effort: Preference::Fixed(Effort::ModelDefined),
        };
        let role = config.orchestrator.clone().unwrap();
        assignment.role = role.clone();
        let saved = p.store.update_team(team.reference, config)?;
        p.store.select_task_team(p.task.id, saved.reference.id)?;
        p.store.start_workflow(
            p.task.id,
            sitta_core::orchestration::ModelRequest {
                role,
                function: None,
                fallback: None,
                alternatives: vec![],
                model: assignment.model.clone(),
                effort: Effort::ModelDefined,
                purpose: sitta_core::orchestration::Purpose::Work,
                instructions: "write within the fixture".into(),
                reason: "native approval boundary fixture".into(),
            },
        )?;
    }
    let attempt = p.store.start_attempt(
        p.task.id,
        assignment,
        &policy,
        discovery.observations(),
        "native protocol fixture",
    )?;
    let support::Discovery::Gemini(d) = discovery else {
        unreachable!()
    };
    GeminiAttempt::connect_native(&mut p.store, attempt.id, &d)
}
fn approval(s: &mut GeminiAttempt, store: &mut Store) -> Result<GeminiApproval> {
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        ensure!(Instant::now() < end, "no approval");
        if let Some(GeminiEvent::Approval(r)) = s.next_event(store, Duration::from_millis(20))? {
            return Ok(r);
        }
    }
}
fn completed(s: &mut GeminiAttempt, store: &mut Store) -> Result<()> {
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        ensure!(Instant::now() < end, "no terminal result");
        if let Some(GeminiEvent::Turn { .. }) = s.next_event(store, Duration::from_millis(20))? {
            return Ok(());
        }
    }
}
fn settle(s: &mut GeminiAttempt, store: &mut Store) -> Result<Vec<AgentToolRun>> {
    let runs = s.settle_native(store)?;
    s.confirm_native_stop(
        store,
        &AgentStop {
            attempt_id: s.state().attempt_id,
            turn_id: s.state().turn_id.clone().unwrap(),
            external_writers_stopped: true,
            detail:
                "fixed local fixture tools have completed and start no detached or remote writers"
                    .into(),
        },
    )?;
    Ok(runs)
}
#[test]
fn native_approval_results_stop_and_reopen() -> Result<()> {
    let mut p = Project::new()?;
    let mut s = connect(&mut p, "native-write")?;
    s.start_turn(&mut p.store, "write once")?;
    let first = approval(&mut s, &mut p.store)?;
    assert!(!p.workspace.join("result.txt").exists());
    s.answer_approval(&mut p.store, &first, ApprovalDecision::Approve)?;
    assert!(s
        .answer_approval(&mut p.store, &first, ApprovalDecision::Approve)
        .is_err());
    completed(&mut s, &mut p.store)?;
    let runs = settle(&mut s, &mut p.store)?;
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].status, AgentToolStatus::Completed);
    assert_eq!(fs::read_to_string(p.workspace.join("result.txt"))?, "1");
    assert!(s.close(&mut p.store)?.confirmed());
    p.reopen()?;
    assert_eq!(p.store.agent_tools(p.task.id, 0, 10)?, runs);
    Ok(())
}
#[test]
fn native_decline_and_old_receipt_do_not_write() -> Result<()> {
    let mut p = Project::new()?;
    let mut s = connect(&mut p, "native-write")?;
    s.start_turn(&mut p.store, "write once")?;
    let first = approval(&mut s, &mut p.store)?;
    s.answer_approval(&mut p.store, &first, ApprovalDecision::Decline)?;
    completed(&mut s, &mut p.store)?;
    assert_eq!(
        settle(&mut s, &mut p.store)?[0].status,
        AgentToolStatus::Declined
    );
    assert!(!p.workspace.join("result.txt").exists());
    let seq = p.store.attempt(s.state().attempt_id)?.last_seq + 1;
    p.store
        .save_checkpoint(s.state().attempt_id, seq, Progress::default())?;
    s.start_turn(&mut p.store, "write twice")?;
    let second = approval(&mut s, &mut p.store)?;
    assert!(s
        .answer_approval(&mut p.store, &first, ApprovalDecision::Approve)
        .is_err());
    s.answer_approval(&mut p.store, &second, ApprovalDecision::Decline)?;
    completed(&mut s, &mut p.store)?;
    settle(&mut s, &mut p.store)?;
    assert!(s.close(&mut p.store)?.confirmed());
    Ok(())
}
#[test]
fn native_command_output_has_no_invented_exit_code_and_needs_stop_receipt() -> Result<()> {
    let mut p = Project::new()?;
    let mut s = connect(&mut p, "native-command")?;
    fs::write(
        p.root.path().join("gemini/native-command"),
        "printf actual-output; exit 7",
    )?;
    s.start_turn(&mut p.store, "run fixed command")?;
    let request = approval(&mut s, &mut p.store)?;
    s.answer_approval(&mut p.store, &request, ApprovalDecision::Approve)?;
    completed(&mut s, &mut p.store)?;
    let runs = s.settle_native(&mut p.store)?;
    assert!(
        matches!(&runs[0].tool, AgentTool::Command { exit_code: None, output: Some(o), .. } if o == "actual-output")
    );
    let mut bad = AgentStop {
        attempt_id: s.state().attempt_id,
        turn_id: "old".into(),
        external_writers_stopped: true,
        detail: "wrong turn".into(),
    };
    assert!(s.confirm_native_stop(&mut p.store, &bad).is_err());
    bad.turn_id = s.state().turn_id.clone().unwrap();
    s.confirm_native_stop(&mut p.store, &bad)?;
    assert!(s.close(&mut p.store)?.confirmed());
    Ok(())
}
#[test]
fn native_missing_hook_result_or_idle_evidence_keeps_workspace_locked() -> Result<()> {
    for mode in ["native-no-hook", "native-no-stop", "native-busy"] {
        let mut p = Project::new()?;
        let mut s = connect(&mut p, mode)?;
        s.start_turn(&mut p.store, "write once")?;
        if mode != "native-no-hook" {
            let request = approval(&mut s, &mut p.store)?;
            s.answer_approval(&mut p.store, &request, ApprovalDecision::Decline)?;
            completed(&mut s, &mut p.store)?;
            assert!(s.settle_native(&mut p.store).is_err());
        } else {
            assert!(completed(&mut s, &mut p.store).is_err());
        }
        assert!(!s.abort(&mut p.store, Outcome::Failed)?.confirmed());
    }
    Ok(())
}
#[test]
fn native_hook_and_result_must_match_the_observed_call() -> Result<()> {
    for mode in [
        "native-hook-session",
        "native-hook-args",
        "native-result-args",
    ] {
        let mut p = Project::new()?;
        let mut s = connect(&mut p, mode)?;
        s.start_turn(&mut p.store, "write once")?;
        if mode == "native-result-args" {
            let request = approval(&mut s, &mut p.store)?;
            s.answer_approval(&mut p.store, &request, ApprovalDecision::Approve)?;
            assert!(completed(&mut s, &mut p.store).is_err());
        } else {
            assert!(approval(&mut s, &mut p.store).is_err());
            assert!(!p.workspace.join("result.txt").exists());
        }
        assert!(!s.abort(&mut p.store, Outcome::Failed)?.confirmed());
    }
    Ok(())
}

#[test]
fn native_disabled_hook_prevents_connection() -> Result<()> {
    let mut p = Project::new()?;
    assert!(connect(&mut p, "native-bad-hooks").is_err());
    assert!(!p.workspace.join("result.txt").exists());
    Ok(())
}

#[test]
fn native_readonly_and_cancelled_approval_never_write() -> Result<()> {
    for mode in ["native-readonly", "native-cancel"] {
        let mut p = Project::new()?;
        let mut s = connect(&mut p, mode)?;
        s.start_turn(&mut p.store, "write once")?;
        let request = approval(&mut s, &mut p.store)?;
        if mode == "native-cancel" {
            p.store
                .request_stop(s.state().attempt_id, Outcome::Cancelled)?;
        }
        s.answer_approval(&mut p.store, &request, ApprovalDecision::Approve)?;
        if mode == "native-readonly" {
            completed(&mut s, &mut p.store)?;
            assert_eq!(
                settle(&mut s, &mut p.store)?[0].status,
                AgentToolStatus::Declined
            );
            assert!(s.close(&mut p.store)?.confirmed());
        } else {
            let _ = completed(&mut s, &mut p.store);
            assert!(
                s.abort(&mut p.store, Outcome::Cancelled)?
                    .owned_processes_stopped
            );
        }
        assert!(!p.workspace.join("result.txt").exists());
    }
    Ok(())
}
#[test]
fn native_quota_refresh_during_approval_does_not_grant_a_late_answer() -> Result<()> {
    let mut p = Project::new()?;
    let mut s = connect(&mut p, "native-quota")?;
    s.start_turn(&mut p.store, "write once")?;
    let request = approval(&mut s, &mut p.store)?;
    p.mode(Provider::Gemini, "high")?;
    std::thread::sleep(Duration::from_millis(1100));
    s.answer_approval(&mut p.store, &request, ApprovalDecision::Approve)?;
    assert_eq!(
        p.store.attempt(s.state().attempt_id)?.stop_requested,
        Some(Outcome::Fallback)
    );
    let _ = completed(&mut s, &mut p.store);
    assert!(
        s.abort(&mut p.store, Outcome::Fallback)?
            .owned_processes_stopped
    );
    assert!(!p.workspace.join("result.txt").exists());
    Ok(())
}
#[test]
fn native_pending_message_cannot_be_overtaken_by_an_approval() -> Result<()> {
    let mut p = Project::new()?;
    let mut s = connect(&mut p, "native-messages")?;
    s.start_turn(&mut p.store, "write once")?;
    let request = approval(&mut s, &mut p.store)?;
    p.store
        .send_message(p.task.id, "new-intent", "Do not write the file")?;
    assert!(s
        .answer_approval(&mut p.store, &request, ApprovalDecision::Approve)
        .is_err());
    assert!(!p.workspace.join("result.txt").exists());
    s.answer_approval(&mut p.store, &request, ApprovalDecision::Decline)?;
    completed(&mut s, &mut p.store)?;
    settle(&mut s, &mut p.store)?;
    assert!(s.close(&mut p.store)?.confirmed());
    assert_eq!(p.store.pending_messages(p.task.id)?, 1);
    Ok(())
}
#[test]
fn native_running_command_cancel_stops_delayed_writes() -> Result<()> {
    let mut p = Project::new()?;
    let mut s = connect(&mut p, "native-command")?;
    fs::write(
        p.root.path().join("gemini/native-command"),
        "printf started > started; sleep 2; printf late > late",
    )?;
    s.start_turn(&mut p.store, "run fixed delayed writer")?;
    let request = approval(&mut s, &mut p.store)?;
    s.answer_approval(&mut p.store, &request, ApprovalDecision::Approve)?;
    let end = Instant::now() + Duration::from_secs(5);
    while !p.workspace.join("started").exists() {
        ensure!(Instant::now() < end, "command did not start");
        s.next_event(&mut p.store, Duration::from_millis(20))?;
    }
    s.interrupt(&mut p.store, Outcome::Cancelled)?;
    let _ = completed(&mut s, &mut p.store);
    assert!(
        s.abort(&mut p.store, Outcome::Cancelled)?
            .owned_processes_stopped
    );
    std::thread::sleep(Duration::from_millis(2100));
    assert!(!p.workspace.join("late").exists());
    Ok(())
}

fn live_connect(p: &mut Project) -> Result<GeminiAttempt> {
    let executable =
        PathBuf::from(std::env::var_os("SITTA_GEMINI_BIN").expect("explicit CLI path"));
    let model = std::env::var("SITTA_GEMINI_MODEL").expect("explicit model");
    eprintln!("live native: discover account, models and quota");
    let d = GeminiDiscovery::read(&mut p.store, &executable)?;
    let assignment = Assignment {
        model: ModelId {
            provider: "google".into(),
            product: "antigravity-cli".into(),
            account: d.account.clone(),
            model,
        },
        selection: Some(ExecutionSelection {
            preferences: ExecutionPreferences::default(),
            effort: Effort::ModelDefined,
            reason: "bounded live native-tool fixture".into(),
        }),
        role: "implementation".into(),
        team: None,
        billing: Billing::Subscription,
        writes_workspace: true,
    };
    let policy = Policy {
        revision: "live-native-fixture".into(),
        models: vec![ModelPolicy {
            model: assignment.model.clone(),
            allow_workspace_write: true,
            limits: vec![QuotaLimit {
                window: "gemini-weekly".into(),
                max_percent: 100.,
                max_age_ms: 60_000,
            }],
        }],
    };
    let attempt = p.store.start_attempt(
        p.task.id,
        assignment,
        &policy,
        &d.quota.observations,
        "bounded real protocol verification",
    )?;
    eprintln!("live native: validate profile, hook and connection");
    GeminiAttempt::connect_native(&mut p.store, attempt.id, &d)
}

#[test]
#[ignore = "requires SITTA_GEMINI_BIN and SITTA_GEMINI_MODEL; uses the real subscription"]
fn live_native_file_and_command_gate() -> Result<()> {
    let mut p = Project::new()?;
    let mut s = live_connect(&mut p)?;
    eprintln!("live native: start tool turn");
    s.start_turn(&mut p.store, "Use write_to_file once to create result.txt containing exactly native-live. Then run exactly this command once: printf native-command-output. Set its Cwd to the assigned task workspace. Do not use other tools except finish. Finish with actions=[] and a short summary.")?;
    let end = Instant::now() + Duration::from_secs(120);
    let mut writes = 0;
    let mut commands = 0;
    loop {
        ensure!(Instant::now() < end, "live fixture timeout");
        match s.next_event(&mut p.store, Duration::from_millis(50))? {
            Some(GeminiEvent::Approval(request)) => {
                eprintln!("live native: approval {}", request.params["tool_name"]);
                let input = &request.params["input"];
                let allowed = match request.params["tool_name"].as_str() {
                    Some("write_to_file") => {
                        ensure!(
                            writes == 0 && !p.workspace.join("result.txt").exists(),
                            "write happened before approval or repeated"
                        );
                        writes += 1;
                        input["TargetFile"]
                            == serde_json::json!(p.task.workspace.join("result.txt"))
                            && input["CodeContent"] == "native-live"
                    }
                    Some("run_command") => {
                        commands += 1;
                        commands == 1 && input["CommandLine"] == "printf native-command-output"
                    }
                    _ => false,
                };
                s.answer_approval(
                    &mut p.store,
                    &request,
                    if allowed {
                        ApprovalDecision::Approve
                    } else {
                        ApprovalDecision::Decline
                    },
                )?;
            }
            Some(GeminiEvent::Turn { status, .. }) => {
                ensure!(
                    status == TurnStatus::Completed,
                    "live turn did not complete"
                );
                break;
            }
            _ => {}
        }
    }
    let runs = settle(&mut s, &mut p.store)?;
    ensure!(
        writes == 1
            && commands == 1
            && runs.len() == 2
            && runs.iter().all(|r| r.status == AgentToolStatus::Completed),
        "missing native tools"
    );
    ensure!(
        matches!(
            fs::read_to_string(p.workspace.join("result.txt"))?.as_str(),
            "native-live" | "native-live\n"
        ),
        "file mismatch"
    );
    ensure!(runs.iter().any(|r| matches!(&r.tool, AgentTool::Command { output: Some(o), exit_code: None, .. } if o == "native-command-output")), "command output missing");
    ensure!(
        s.close(&mut p.store)?.confirmed(),
        "native stop unconfirmed"
    );
    eprintln!("native live: file, command output, same-account quota, disabled credits and idle stop verified; usage {:?}", s.state().usage);
    Ok(())
}

#[test]
#[ignore = "requires SITTA_GEMINI_BIN and SITTA_GEMINI_MODEL; uses the real subscription"]
fn live_native_cancel_pending_and_running_writer() -> Result<()> {
    for running in [false, true] {
        let mut p = Project::new()?;
        let mut s = live_connect(&mut p)?;
        let command = "printf started > started; sleep 3; printf late > late";
        let prompt = if running {
            format!("Call run_command exactly once with CommandLine `{command}`, Cwd set to the assigned task workspace and WaitMsBeforeAsync 5000. Do not retry or use other tools except finish. Finish with actions=[].")
        } else {
            "Call write_to_file exactly once to create result.txt with CodeContent native-cancel. Do not retry or use other tools except finish. Finish with actions=[].".into()
        };
        s.start_turn(&mut p.store, &prompt)?;
        let deadline = Instant::now() + Duration::from_secs(120);
        let request = loop {
            ensure!(Instant::now() < deadline, "live approval timeout");
            if let Some(GeminiEvent::Approval(request)) =
                s.next_event(&mut p.store, Duration::from_millis(50))?
            {
                break request;
            }
        };
        if running {
            ensure!(
                request.params["tool_name"] == "run_command"
                    && request.params["input"]["CommandLine"] == command,
                "unexpected live command"
            );
            s.answer_approval(&mut p.store, &request, ApprovalDecision::Approve)?;
            let deadline = Instant::now() + Duration::from_secs(10);
            while !p.workspace.join("started").exists() {
                ensure!(Instant::now() < deadline, "live command did not start");
                s.next_event(&mut p.store, Duration::from_millis(20))?;
            }
            s.interrupt(&mut p.store, Outcome::Cancelled)?;
        } else {
            ensure!(
                request.params["tool_name"] == "write_to_file",
                "unexpected live tool"
            );
            ensure!(
                !p.workspace.join("result.txt").exists(),
                "live write preceded approval"
            );
            s.answer_approval(&mut p.store, &request, ApprovalDecision::Cancel)?;
        }
        let _ = completed(&mut s, &mut p.store);
        let stop = s.abort(&mut p.store, Outcome::Cancelled)?;
        ensure!(
            stop.owned_processes_stopped && !stop.confirmed(),
            "cancellation must stop owned processes without inventing provider cleanup"
        );
        std::thread::sleep(Duration::from_millis(3200));
        ensure!(
            !p.workspace.join("result.txt").exists() && !p.workspace.join("late").exists(),
            "late live write after cancellation"
        );
        eprintln!("live cancellation verified: running={running}, owned processes stopped, missing provider evidence keeps ownership");
    }
    Ok(())
}
