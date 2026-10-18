use super::*;
use sitta_core::interactive::{Action, RuntimeConfig, Snapshot, TaskController};
use std::time::{Duration, Instant};

mod recovery;
mod runtime;

#[test]
fn model_decision_repair_survives_controller_restart_and_accepts_new_direction() -> Result<()> {
    for cancel in [false, true] {
        let (mut p, models, _) = fixture()?;
        let mut invalid: serde_json::Value = serde_json::from_str(&decision(
            &p,
            flow::Action::Complete {
                assessment: Assessment {
                    summary: "Done".into(),
                    evidence: "Inspected the fixture".into(),
                    limitations: vec![],
                },
            },
        ))?;
        invalid["plan"] = serde_json::Value::Null;
        response(&p, Provider::Codex, &invalid.to_string(), None)?;
        let mut c = controller(&p, &models)?;
        run(&mut c, &mut p)?;
        let stopped = wait(&c, &p, |s| !s.running)?;
        assert!(!stopped.can_run);
        assert!(stopped.can_cancel);
        assert!(stopped.status.as_deref().unwrap().contains("recurr"));
        assert_eq!(p.store.report(p.task.id)?.attempts.len(), 2);
        drop(c);
        p.reopen()?;
        let mut c = controller(&p, &models)?;
        let restored = c.snapshot()?;
        assert!(!restored.can_run);
        assert!(restored.can_cancel);
        let status = restored.status.as_deref().unwrap();
        assert!(status.contains("recurr") && status.contains("assign responsibilities"));
        assert_eq!(p.store.report(p.task.id)?.attempts.len(), 2);
        if cancel {
            c.apply(Action::Cancel {
                session: restored.session,
                revision: restored.revision,
            })?;
            assert_eq!(p.store.task(p.task.id)?.state, TaskState::Interrupted);
            assert!(p
                .store
                .workflow(p.task.id)?
                .unwrap()
                .decision_repair
                .is_none());
            assert!(!c.snapshot()?.can_cancel);
        } else {
            response(
                &p,
                Provider::Codex,
                &decision(
                    &p,
                    flow::Action::Complete {
                        assessment: Assessment {
                            summary: "Done".into(),
                            evidence: "Inspected the fixture".into(),
                            limitations: vec![],
                        },
                    },
                ),
                None,
            )?;
            send_message(&mut c, "repair-plan", "Record the missing plan and finish")?;
            wait(&c, &p, |s| !s.running)?;
            assert_eq!(p.store.task(p.task.id)?.state, TaskState::Completed);
            assert_eq!(p.store.report(p.task.id)?.attempts.len(), 3);
            assert!(p
                .store
                .workflow(p.task.id)?
                .unwrap()
                .decision_repair
                .is_none());
        }
    }
    Ok(())
}

fn fixture() -> Result<(Project, Models, flow::ModelRequest)> {
    let mut p = Project::new()?;
    fs::write(p.workspace.join("api.py"), GOOD)?;
    let models = setup(&mut p, &[Provider::Codex])?;
    let first = request(
        &models.catalog,
        Provider::Codex,
        "orchestrator",
        flow::Purpose::Work,
    );
    start(&mut p, first.clone(), &[])?;
    p.use_legacy_permissions()?;
    Ok((p, models, first))
}
fn controller(p: &Project, models: &Models) -> Result<TaskController> {
    p.use_legacy_permissions()?;
    controller_with_saved_contract(p, models)
}
fn controller_with_saved_contract(p: &Project, models: &Models) -> Result<TaskController> {
    TaskController::new(
        &p.db,
        p.task.id,
        RuntimeConfig {
            clients: models.clients.clone(),
            policy: models.policy.clone(),
        },
    )
}
fn wait(
    c: &TaskController,
    _p: &Project,
    predicate: impl Fn(&Snapshot) -> bool,
) -> Result<Snapshot> {
    let end = Instant::now() + Duration::from_secs(15);
    loop {
        let s = c.snapshot()?;
        if predicate(&s) {
            return Ok(s);
        }
        ensure!(
            Instant::now() < end,
            "controller did not reach expected state: {s:?}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}
fn run(c: &mut TaskController, _p: &mut Project) -> Result<()> {
    let s = c.snapshot()?;
    c.apply(Action::Run {
        session: s.session.clone(),
        revision: s.revision,
        workflow_revision: s.workflow_revision,
    })
}
fn respond(c: &mut TaskController, _p: &mut Project, s: &Snapshot, accept: bool) -> Result<()> {
    c.apply(Action::Respond {
        session: s.session.clone(),
        revision: s.revision,
        request_id: s.pending.as_ref().unwrap().id,
        accept,
    })
}

fn approve_codex_commands(c: &mut TaskController, p: &mut Project, count: usize) -> Result<()> {
    let mut previous = None;
    for _ in 0..count {
        let approval = wait(c, p, |s| {
            s.pending.as_ref().is_some_and(|request| {
                request.kind == "codex_approval" && Some(request.id) != previous
            })
        })?;
        let request = approval.pending.as_ref().unwrap();
        assert_eq!(
            request.detail["method"],
            "item/commandExecution/requestApproval"
        );
        previous = Some(request.id);
        respond(c, p, &approval, true)?;
    }
    Ok(())
}

fn delegated_fixture(
    provider: Provider,
    purpose: flow::Purpose,
) -> Result<(Project, Models, flow::ModelRequest)> {
    let mut p = Project::new()?;
    fs::write(p.workspace.join("api.py"), GOOD)?;
    let models = setup(&mut p, &[provider])?;
    let team = p.store.default_team()?;
    let mut config = team.config;
    config.permission_contract = PermissionContract::PerCall;
    p.store.update_team(team.reference, config)?;
    let first = request(&models.catalog, provider, "orchestrator", purpose);
    start(&mut p, first.clone(), &[])?;
    Ok((p, models, first))
}

fn delegated_native_command(p: &Project, provider: Provider) -> Result<()> {
    response(
        p,
        provider,
        &decision(
            p,
            flow::Action::Ask {
                options: Vec::new(),
                question: "Next?".into(),
            },
        ),
        None,
    )?;
    if provider == Provider::Gemini {
        fs::write(
            p.root.path().join("gemini/workflow-native-command"),
            "touch delegated-marker",
        )?;
    } else {
        let path = p.root.path().join(provider.name()).join("workflow.json");
        let mut payload: serde_json::Value = serde_json::from_slice(&fs::read(&path)?)?;
        if provider == Provider::Codex {
            payload["native_commands"] = json!([["/usr/bin/touch", "delegated-marker"]]);
            payload["approval"] = json!({"method":"item/commandExecution/requestApproval"});
        } else {
            payload["native_command"] = json!("touch delegated-marker");
        }
        fs::write(path, serde_json::to_vec(&payload)?)?;
    }
    Ok(())
}

#[test]
fn delegated_native_tools_preserve_approval_and_cleanup_boundaries() -> Result<()> {
    for provider in PROVIDERS {
        for (observed, confirm_cleanup) in [(true, true), (false, false), (false, true)] {
            let (mut p, models, _) = delegated_fixture(provider, flow::Purpose::Work)?;
            if !observed {
                p.use_legacy_cleanup()?;
            }
            delegated_native_command(&p, provider)?;
            let mut c = controller_with_saved_contract(&p, &models)?;
            run(&mut c, &mut p)?;
            // Stop at the first input boundary: a native approval prompt fails
            // this assertion instead of being answered by the fixture.
            let cleanup = wait(&c, &p, |s| s.pending.is_some() || !s.running)?;
            let automatic = observed && cleanup.pending.is_none();
            assert_eq!(
                cleanup.pending.as_ref().map(|r| r.kind),
                if automatic {
                    None
                } else {
                    Some("agent_cleanup")
                },
                "{provider:?}: {cleanup:?}"
            );
            assert!(p.workspace.join("delegated-marker").exists());
            let tools = p.store.agent_tools(p.task.id, 0, 10)?;
            assert!(tools
                .iter()
                .any(|tool| tool.status == AgentToolStatus::Completed
                    && matches!(tool.tool, AgentTool::Command { .. })));
            assert_ne!(p.store.task(p.task.id)?.state, TaskState::Completed);
            if automatic {
                assert!(!cleanup.running);
            } else {
                // Live user-process observations can be uncertain. New tasks
                // must retain the same cleanup boundary instead of inventing
                // proof; decline it so the persisted lease remains testable.
                if observed {
                    assert_eq!(p.store.task(p.task.id)?.state, TaskState::Blocked);
                }
                respond(&mut c, &mut p, &cleanup, !observed && confirm_cleanup)?;
            }
            let stopped = wait(&c, &p, |s| !s.running)?;
            assert!(stopped.pending.is_none());
            let report = p.store.report(p.task.id)?;
            assert_eq!(report.attempts.len(), 1);
            let confirmed = automatic || !observed && confirm_cleanup;
            let attempt = &report.attempts[0].attempt;
            if let Some(stop) = &attempt.stop {
                assert!(stop.owned_processes_stopped, "{stop:?}");
            } else {
                // Rejecting the observed-cleanup receipt can leave the attempt
                // open for recovery. Physical cleanup is recorded separately;
                // never require or fabricate a completed provider receipt.
                assert!(observed && !automatic, "{attempt:?}");
                assert!(attempt.ended_ms.is_none(), "{attempt:?}");
            }
            assert_eq!(
                attempt.stop.as_ref().is_some_and(StopEvidence::confirmed),
                confirmed
            );
            assert_eq!(
                p.store.process(attempt.id)?.unwrap().phase,
                ProcessPhase::GroupStopped
            );
            let db = rusqlite::Connection::open(&p.db)?;
            let retained: i64 = db.query_row(
                "SELECT COUNT(*) FROM leases WHERE task_id=?1 AND attempt_id=?2",
                rusqlite::params![p.task.id, attempt.id],
                |row| row.get(0),
            )?;
            assert_eq!(retained, i64::from(!confirmed));
            if confirmed {
                assert_eq!(stopped.question.as_deref(), Some("Next?"));
            } else {
                assert_eq!(p.store.task(p.task.id)?.state, TaskState::Blocked);
                assert!(stopped.recovery.is_some());
            }
        }
    }
    Ok(())
}

#[test]
fn delegated_native_approval_cannot_authorize_read_only_writes() -> Result<()> {
    for provider in PROVIDERS {
        let (mut p, models, _) = delegated_fixture(provider, flow::Purpose::ReadOnly)?;
        // This case tests the native write guard. Give cleanup its own explicit
        // receipt instead of requiring a stable machine-wide process snapshot.
        p.use_legacy_cleanup()?;
        delegated_native_command(&p, provider)?;
        let mut c = controller_with_saved_contract(&p, &models)?;
        run(&mut c, &mut p)?;
        let cleanup = wait(&c, &p, |s| s.pending.is_some() || !s.running)?;
        assert_eq!(
            cleanup.pending.as_ref().map(|request| request.kind),
            Some("agent_cleanup"),
            "{provider:?}: {cleanup:?}"
        );
        assert!(!p.workspace.join("delegated-marker").exists());
        let tools = p.store.agent_tools(p.task.id, 0, 10)?;
        let command = tools
            .iter()
            .find(|tool| matches!(tool.tool, AgentTool::Command { .. }))
            .expect("missing native command");
        assert_eq!(
            command.status,
            if provider == Provider::Gemini {
                // AGY reports tool return separately from process exit status.
                AgentToolStatus::Completed
            } else {
                AgentToolStatus::Failed
            },
            "{provider:?}: {command:?}"
        );
        assert!(
            matches!(
                &command.tool,
                AgentTool::Command { output: Some(output), .. }
                    if output.contains("Operation not permitted")
            ),
            "{provider:?}: {command:?}"
        );
        assert!(p
            .store
            .report(p.task.id)?
            .attempts
            .iter()
            .all(|run| !run.attempt.assignment.writes_workspace));
        respond(&mut c, &mut p, &cleanup, true)?;
        wait(&c, &p, |s| !s.running)?;
        assert!(!p.workspace.join("delegated-marker").exists());
    }
    Ok(())
}

#[test]
fn delegated_check_uses_observation_or_requests_cleanup() -> Result<()> {
    let (mut p, models, first) = delegated_fixture(Provider::Codex, flow::Purpose::Work)?;
    response(
        &p,
        Provider::Codex,
        &decision(
            &p,
            flow::Action::Check {
                commands: vec![check()],
                on_success: None,
                on_failure: first,
            },
        ),
        None,
    )?;
    let mut c = controller_with_saved_contract(&p, &models)?;
    run(&mut c, &mut p)?;
    let cleanup = wait(&c, &p, |s| s.pending.is_some() || !s.running)?;
    let automatic = cleanup.pending.is_none();
    if automatic {
        assert!(!cleanup.running, "{cleanup:?}");
    } else {
        assert_eq!(cleanup.pending.as_ref().unwrap().kind, "command_cleanup");
        assert_eq!(p.store.task(p.task.id)?.state, TaskState::Blocked);
        respond(&mut c, &mut p, &cleanup, false)?;
        wait(&c, &p, |s| !s.running)?;
    }
    assert_eq!(p.store.commands(p.task.id)?.len(), 1);
    let command = &p.store.commands(p.task.id)?[0];
    assert_eq!(command.outcome, Some(Outcome::Succeeded));
    let stop = command.stop.as_ref().unwrap();
    assert!(stop.owned_processes_stopped && stop.provider_finished);
    assert_eq!(stop.confirmed(), automatic);
    let db = rusqlite::Connection::open(&p.db)?;
    let retained: i64 = db.query_row(
        "SELECT COUNT(*) FROM command_leases WHERE task_id=?1 AND command_id=?2",
        rusqlite::params![p.task.id, command.id],
        |row| row.get(0),
    )?;
    assert_eq!(retained, i64::from(!automatic));
    assert_eq!(
        p.store.task(p.task.id)?.state,
        if automatic {
            TaskState::Completed
        } else {
            TaskState::Blocked
        }
    );
    Ok(())
}

#[test]
fn delegated_approval_cannot_overtake_queued_quota_terminal_or_disconnect() -> Result<()> {
    for event in ["quota", "terminal", "disconnect"] {
        let (mut p, models, _) = delegated_fixture(Provider::Codex, flow::Purpose::Work)?;
        delegated_native_command(&p, Provider::Codex)?;
        let root = p.root.path().join("codex");
        let path = root.join("workflow.json");
        let mut payload: serde_json::Value = serde_json::from_slice(&fs::read(&path)?)?;
        payload["during_approval"] = json!(event);
        fs::write(path, serde_json::to_vec(&payload)?)?;
        // Queue the provider event immediately after the approval request,
        // without a human prompt delaying the host's authorization.
        fs::write(root.join("release-approval-event"), "release")?;
        let mut c = controller_with_saved_contract(&p, &models)?;
        run(&mut c, &mut p)?;
        let stopped = wait(&c, &p, |s| !s.running || s.pending.is_some())?;
        assert!(
            !stopped.running && stopped.pending.is_none(),
            "{event}: {stopped:?}"
        );
        assert!(!p.workspace.join("delegated-marker").exists());
        let report = p.store.report(p.task.id)?;
        let attempt = &report.attempts[0].attempt;
        assert!(attempt.stop.as_ref().unwrap().owned_processes_stopped);
        assert_ne!(report.task.state, TaskState::Completed);
        if event == "quota" {
            assert!(stopped.limit_question.is_some());
            assert_eq!(attempt.stop_requested, Some(Outcome::Fallback));
        }
    }
    Ok(())
}

#[test]
fn control_commands_require_current_approval_and_cleanup() -> Result<()> {
    for outcome in [
        "accept",
        "decline",
        "cancel",
        "cancel_store",
        "unconfirmed",
        "cancel_cleanup",
    ] {
        let (mut p, models, first) = fixture()?;
        response(
            &p,
            Provider::Codex,
            &decision(
                &p,
                flow::Action::Check {
                    commands: vec![check()],
                    on_success: None,
                    on_failure: first,
                },
            ),
            None,
        )?;
        let mut c = controller(&p, &models)?;
        assert!(c.snapshot()?.can_run);
        assert!(p.store.report(p.task.id)?.attempts.is_empty());
        run(&mut c, &mut p)?;
        assert!(run(&mut c, &mut p).is_err());
        let s = wait(&c, &p, |s| {
            s.pending
                .as_ref()
                .is_some_and(|p| p.kind == "command_permission")
        })?;
        assert_eq!(
            s.pending.as_ref().unwrap().detail,
            serde_json::to_value(check())?
        );
        assert!(p.store.commands(p.task.id)?.is_empty());
        assert!(c
            .apply(Action::Respond {
                session: s.session.clone(),
                revision: s.revision,
                request_id: s.pending.as_ref().unwrap().id + 1,
                accept: true
            })
            .is_err());
        if outcome == "cancel_store" {
            p.store.cancel_task(p.task.id)?;
            wait(&c, &p, |s| !s.running)?;
        } else if outcome == "cancel" {
            c.apply(Action::Cancel {
                session: s.session.clone(),
                revision: s.revision,
            })?;
            assert_eq!(
                Store::open(&p.db)?.task(p.task.id)?.state,
                TaskState::Interrupted
            );
        } else {
            respond(&mut c, &mut p, &s, outcome != "decline")?;
        }
        assert!(respond(&mut c, &mut p, &s, true).is_err());
        if matches!(outcome, "accept" | "unconfirmed" | "cancel_cleanup") {
            let mut cleanup = wait(&c, &p, |s| {
                s.pending
                    .as_ref()
                    .is_some_and(|p| p.kind == "command_cleanup")
            })?;
            if outcome == "cancel_cleanup" {
                c.apply(Action::Cancel {
                    session: cleanup.session.clone(),
                    revision: cleanup.revision,
                })?;
                cleanup = c.snapshot()?;
                assert_eq!(cleanup.pending.as_ref().unwrap().kind, "command_cleanup");
            }
            respond(&mut c, &mut p, &cleanup, outcome != "unconfirmed")?;
        }
        wait(&c, &p, |s| !s.running)?;
        p.reopen()?;
        let task = p.store.task(p.task.id)?;
        match outcome {
            "accept" => {
                assert_eq!(task.state, TaskState::Completed);
                assert!(p.store.cancel_task(task.id).is_err());
                assert_eq!(p.store.commands(task.id)?.len(), 1);
            }
            "unconfirmed" => {
                assert_eq!(task.state, TaskState::Blocked);
                assert!(!p.store.commands(task.id)?[0]
                    .stop
                    .as_ref()
                    .unwrap()
                    .confirmed());
            }
            "cancel" | "cancel_store" | "cancel_cleanup" => {
                assert_eq!(task.state, TaskState::Interrupted)
            }
            _ => assert_ne!(task.state, TaskState::Completed),
        }
        if outcome == "cancel" {
            assert_eq!(
                c.snapshot()?.status.as_deref(),
                Some("Task execution cancelled")
            );
        }
        if matches!(outcome, "cancel" | "cancel_store" | "decline") {
            assert!(p.store.commands(task.id)?.is_empty());
        }
        drop(c);
        let c = controller(&p, &models)?;
        assert!(!c.snapshot()?.can_run);
        assert!(c.snapshot()?.pending.is_none());
    }
    Ok(())
}
#[test]
fn control_native_approval_cancel_and_close_preserve_writer_ownership() -> Result<()> {
    for outcome in ["accept", "decline", "cancel", "cancel_store", "close"] {
        let (mut p, models, _) = fixture()?;
        response(
            &p,
            Provider::Codex,
            &decision(
                &p,
                flow::Action::Ask {
                    options: Vec::new(),
                    question: "Next?".into(),
                },
            ),
            None,
        )?;
        let plan = p.root.path().join("codex/workflow.json");
        let mut payload: serde_json::Value = serde_json::from_slice(&fs::read(&plan)?)?;
        payload["native_commands"] = json!([["/usr/bin/touch", "approved-marker"]]);
        payload["approval"] = json!({"method":"item/commandExecution/requestApproval"});
        fs::write(plan, serde_json::to_vec(&payload)?)?;
        let mut c = controller(&p, &models)?;
        run(&mut c, &mut p)?;
        let s = wait(&c, &p, |s| {
            s.pending
                .as_ref()
                .is_some_and(|p| p.kind == "codex_approval")
        })?;
        assert!(!p.workspace.join("approved-marker").exists());
        if outcome == "close" {
            drop(c);
            let end = Instant::now() + Duration::from_secs(15);
            while p.store.report(p.task.id)?.attempts[0]
                .attempt
                .ended_ms
                .is_none()
            {
                ensure!(
                    Instant::now() < end,
                    "worker did not stop after controller close"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
            assert!(!controller(&p, &models)?.snapshot()?.can_run);
            assert!(!p.workspace.join("approved-marker").exists());
            continue;
        }
        if outcome == "cancel_store" {
            p.store.cancel_task(p.task.id)?;
            wait(&c, &p, |s| !s.running)?;
        } else if outcome == "cancel" {
            c.apply(Action::Cancel {
                session: s.session.clone(),
                revision: s.revision,
            })?;
            let a = &Store::open(&p.db)?.report(p.task.id)?.attempts[0].attempt;
            assert_eq!(a.stop_requested, Some(Outcome::Cancelled));
        } else {
            respond(&mut c, &mut p, &s, outcome == "accept")?;
        }
        assert!(respond(&mut c, &mut p, &s, true).is_err());
        let cleanup = wait(&c, &p, |s| {
            !s.running
                || s.pending
                    .as_ref()
                    .is_some_and(|p| p.kind == "agent_cleanup")
        })?;
        if cleanup.pending.is_some() {
            respond(&mut c, &mut p, &cleanup, true)?;
        } else {
            assert_ne!(
                outcome, "accept",
                "executed native command requires external-writer confirmation"
            );
        }
        wait(&c, &p, |s| !s.running)?;
        assert_eq!(
            p.workspace.join("approved-marker").exists(),
            outcome == "accept"
        );
        if matches!(outcome, "cancel" | "cancel_store") {
            assert_eq!(p.store.task(p.task.id)?.state, TaskState::Interrupted);
        }
    }
    Ok(())
}
#[test]
fn control_answers_bind_to_the_displayed_question_revision() -> Result<()> {
    let (mut p, models, first) = fixture()?;
    response(
        &p,
        Provider::Codex,
        &decision(
            &p,
            flow::Action::Ask {
                options: Vec::new(),
                question: "First question".into(),
            },
        ),
        None,
    )?;
    let mut c = controller(&p, &models)?;
    run(&mut c, &mut p)?;
    let old = wait(&c, &p, |s| !s.running && s.question.is_some())?;
    p.store
        .replan_workflow(p.task.id, first, "host replaced the question")?;
    response(
        &p,
        Provider::Codex,
        &decision(
            &p,
            flow::Action::Ask {
                options: Vec::new(),
                question: "New question".into(),
            },
        ),
        None,
    )?;
    assert!(c
        .apply(Action::Run {
            session: old.session.clone(),
            revision: old.revision,
            workflow_revision: old.workflow_revision
        })
        .is_err());
    models.advance(&mut p, &mut Host::new())?;
    assert!(c
        .apply(Action::Answer {
            session: old.session.clone(),
            revision: old.revision,
            workflow_revision: old.workflow_revision,
            answer: "stale answer".into()
        })
        .is_err());
    let current = c.snapshot()?;
    assert_eq!(current.question.as_deref(), Some("New question"));
    response(
        &p,
        Provider::Codex,
        &decision(
            &p,
            flow::Action::Complete {
                assessment: Assessment {
                    summary: "Answered".into(),
                    evidence: "Read the user's answer".into(),
                    limitations: vec![],
                },
            },
        ),
        None,
    )?;
    c.apply(Action::Answer {
        session: current.session.clone(),
        revision: current.revision,
        workflow_revision: current.workflow_revision,
        answer: "Current answer".into(),
    })?;
    wait(&c, &p, |s| !s.running)?;
    assert_eq!(p.store.task(p.task.id)?.state, TaskState::Completed);
    Ok(())
}

// Keep a prepared real database and protocol peers only when explicitly requested
// for browser checks. Running the server never creates a fixture itself.
#[test]
fn export_control_fixture_when_requested() -> Result<()> {
    let Ok(output) = std::env::var("SITTA_CONTROL_TEST_OUTPUT") else {
        return Ok(());
    };
    ensure!(
        !std::path::Path::new(&output).exists(),
        "output already exists"
    );
    let (p, models, first) = fixture()?;
    response(
        &p,
        Provider::Codex,
        &decision(
            &p,
            flow::Action::Check {
                commands: vec![check()],
                on_success: None,
                on_failure: first,
            },
        ),
        None,
    )?;
    let config = p.root.path().join("runtime.json");
    fs::write(
        &config,
        serde_json::to_vec_pretty(&RuntimeConfig {
            clients: models.clients,
            policy: models.policy,
        })?,
    )?;
    fs::write(
        output,
        serde_json::to_vec_pretty(&json!({"database":p.db,"config":config,"task":p.task.id}))?,
    )?;
    let _ = p.root.keep();
    Ok(())
}

#[test]
fn cancel_stops_owned_children_before_waiting_for_external_confirmation() -> Result<()> {
    let (mut p, models, first) = fixture()?;
    let command = CommandRequest {
        program:"/usr/bin/python3".into(),
        args:vec!["-B".into(),"-c".into(),"import subprocess; subprocess.Popen(['/usr/bin/python3', '-c', \"import time; time.sleep(1); open('after-cancel','w').write('still running'); time.sleep(30)\"])".into()],
        directory:".".into(),
    };
    response(
        &p,
        Provider::Codex,
        &decision(
            &p,
            flow::Action::Check {
                commands: vec![command],
                on_success: None,
                on_failure: first,
            },
        ),
        None,
    )?;
    let mut c = controller(&p, &models)?;
    run(&mut c, &mut p)?;
    let permission = wait(&c, &p, |s| {
        s.pending
            .as_ref()
            .is_some_and(|p| p.kind == "command_permission")
    })?;
    respond(&mut c, &mut p, &permission, true)?;
    let before_cancel = wait(&c, &p, |s| {
        s.pending
            .as_ref()
            .is_some_and(|p| p.kind == "command_cleanup")
    })?;
    c.apply(Action::Cancel {
        session: before_cancel.session.clone(),
        revision: before_cancel.revision,
    })?;
    let cleanup = c.snapshot()?;
    std::thread::sleep(Duration::from_millis(1500));
    let wrote_after_cancel = p.workspace.join("after-cancel").exists();
    let run = p.store.commands(p.task.id)?.remove(0);
    assert_eq!(run.stop_requested, Some(Outcome::Cancelled));
    assert_eq!(
        run.process.as_ref().unwrap().phase,
        ProcessPhase::GroupStopped
    );
    assert!(run.ended_ms.is_none());
    assert!(p
        .store
        .reconcile_workspace(p.task.id, Progress::default())
        .is_err());
    respond(&mut c, &mut p, &cleanup, false)?;
    wait(&c, &p, |s| !s.running)?;
    ensure!(
        !wrote_after_cancel,
        "cancelled command kept writing while cleanup dialog awaited user input"
    );
    Ok(())
}

#[test]
fn replaced_controller_rejects_old_approval_for_a_different_command() -> Result<()> {
    let (mut p, models, first) = fixture()?;
    response(
        &p,
        Provider::Codex,
        &decision(
            &p,
            flow::Action::Check {
                commands: vec![check()],
                on_success: None,
                on_failure: first.clone(),
            },
        ),
        None,
    )?;
    let mut c = controller(&p, &models)?;
    run(&mut c, &mut p)?;
    let old = wait(&c, &p, |s| {
        s.pending
            .as_ref()
            .is_some_and(|p| p.kind == "command_permission")
    })?;
    respond(&mut c, &mut p, &old, false)?;
    wait(&c, &p, |s| !s.running)?;
    drop(c);
    p.store.replan_workflow(
        p.task.id,
        first.clone(),
        "new host replanned a different command",
    )?;
    let command = CommandRequest {
        program: "/usr/bin/touch".into(),
        args: vec!["unrelated-command-ran".into()],
        directory: ".".into(),
    };
    response(
        &p,
        Provider::Codex,
        &decision(
            &p,
            flow::Action::Check {
                commands: vec![command],
                on_success: None,
                on_failure: first,
            },
        ),
        None,
    )?;
    let mut fresh = controller(&p, &models)?;
    run(&mut fresh, &mut p)?;
    let current = wait(&fresh, &p, |s| {
        s.pending
            .as_ref()
            .is_some_and(|p| p.kind == "command_permission")
    })?;
    let accepted_old = respond(&mut fresh, &mut p, &old, true).is_ok();
    assert_eq!(old.revision, current.revision);
    assert_eq!(
        old.pending.as_ref().unwrap().id,
        current.pending.as_ref().unwrap().id
    );
    assert_ne!(old.session, current.session);
    if accepted_old {
        let cleanup = wait(&fresh, &p, |s| {
            s.pending
                .as_ref()
                .is_some_and(|p| p.kind == "command_cleanup")
        })?;
        assert!(p.workspace.join("unrelated-command-ran").exists());
        respond(&mut fresh, &mut p, &cleanup, false)?;
    } else {
        respond(&mut fresh, &mut p, &current, false)?;
    }
    wait(&fresh, &p, |s| !s.running)?;
    ensure!(
        !accepted_old,
        "old approval authorized a different command in a replacement controller"
    );
    Ok(())
}

#[test]
fn cancel_during_native_cleanup_stops_owned_children_without_another_answer() -> Result<()> {
    for external_cancel in [false, true] {
        let (mut p, models, _) = fixture()?;
        response(
            &p,
            Provider::Codex,
            &decision(
                &p,
                flow::Action::Ask {
                    options: Vec::new(),
                    question: "Next?".into(),
                },
            ),
            None,
        )?;
        let path = p.root.path().join("codex/workflow.json");
        let mut payload: serde_json::Value = serde_json::from_slice(&fs::read(&path)?)?;
        payload["native_commands"] = json!([["/usr/bin/python3", "-c", "import subprocess; subprocess.Popen(['/usr/bin/python3', '-c', \"import time; time.sleep(2); open('native-after-cancel','w').write('still running'); time.sleep(30)\"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)"]]);
        fs::write(path, serde_json::to_vec(&payload)?)?;
        let mut c = controller(&p, &models)?;
        run(&mut c, &mut p)?;
        approve_codex_commands(&mut c, &mut p, 1)?;
        let cleanup = wait(&c, &p, |s| {
            s.pending
                .as_ref()
                .is_some_and(|p| p.kind == "agent_cleanup")
        })?;
        if external_cancel {
            p.store.cancel_task(p.task.id)?;
        } else {
            c.apply(Action::Cancel {
                session: cleanup.session.clone(),
                revision: cleanup.revision,
            })?;
        }
        let stopped = wait(&c, &p, |s| !s.running)?;
        assert!(stopped.pending.is_none());
        let report = p.store.report(p.task.id)?;
        let attempt = &report.attempts[0].attempt;
        assert_eq!(attempt.outcome, Some(Outcome::Cancelled));
        assert!(attempt.stop.as_ref().unwrap().owned_processes_stopped);
        assert!(!attempt.stop.as_ref().unwrap().external_writers_stopped);
        assert_eq!(report.task.state, TaskState::Blocked);
        std::thread::sleep(Duration::from_millis(2200));
        assert!(!p.workspace.join("native-after-cancel").exists());
        assert!(p.store.resume_task(p.task.id).is_err());
        assert!(respond(&mut c, &mut p, &cleanup, true).is_err());
    }
    Ok(())
}

#[test]
fn all_actions_require_the_controller_instance_that_displayed_them() -> Result<()> {
    let (p, models, _) = fixture()?;
    let old = controller(&p, &models)?.snapshot()?;
    let mut fresh = controller(&p, &models)?;
    let current = fresh.snapshot()?;
    assert_eq!(old.revision, current.revision);
    assert_eq!(old.workflow_revision, current.workflow_revision);
    assert_ne!(old.session, current.session);
    let actions = [
        Action::Run {
            session: old.session.clone(),
            revision: current.revision,
            workflow_revision: current.workflow_revision,
        },
        Action::Cancel {
            session: old.session.clone(),
            revision: current.revision,
        },
        Action::Answer {
            session: old.session.clone(),
            revision: current.revision,
            workflow_revision: current.workflow_revision,
            answer: "old answer".into(),
        },
        Action::Respond {
            session: old.session,
            revision: current.revision,
            request_id: 1,
            accept: true,
        },
    ];
    for action in actions {
        assert!(fresh
            .apply(action)
            .unwrap_err()
            .to_string()
            .contains("earlier runtime"));
    }
    assert_eq!(fresh.snapshot()?.revision, current.revision);
    assert!(p.store.report(p.task.id)?.attempts.is_empty());
    Ok(())
}

#[test]
fn native_approval_wait_keeps_processing_quota_terminal_and_disconnect() -> Result<()> {
    for event in ["quota", "terminal", "disconnect"] {
        let (mut p, models, _) = fixture()?;
        response(
            &p,
            Provider::Codex,
            &decision(
                &p,
                flow::Action::Ask {
                    options: Vec::new(),
                    question: "Next?".into(),
                },
            ),
            None,
        )?;
        let root = p.root.path().join("codex");
        let path = root.join("workflow.json");
        let mut plan: serde_json::Value = serde_json::from_slice(&fs::read(&path)?)?;
        plan["native_commands"] = json!([["/usr/bin/touch", "unapproved-native-effect"]]);
        plan["approval"] = json!({"method":"item/commandExecution/requestApproval"});
        plan["during_approval"] = json!(event);
        fs::write(path, serde_json::to_vec(&plan)?)?;
        let mut c = controller(&p, &models)?;
        run(&mut c, &mut p)?;
        let approval = wait(&c, &p, |s| {
            s.pending
                .as_ref()
                .is_some_and(|r| r.kind == "codex_approval")
        })?;
        fs::write(root.join("release-approval-event"), "release")?;
        let stopped = wait(&c, &p, |s| !s.running || s.waiting_until.is_some())?;
        assert!(stopped.pending.is_none());
        assert!(respond(&mut c, &mut p, &approval, true).is_err());
        assert!(!p.workspace.join("unapproved-native-effect").exists());
        let report = p.store.report(p.task.id)?;
        let attempt = &report.attempts[0].attempt;
        assert!(attempt.stop.as_ref().unwrap().owned_processes_stopped);
        assert_ne!(report.task.state, TaskState::Completed);
        if event == "quota" {
            assert!(
                !stopped.running
                    && stopped.waiting_until.is_none()
                    && stopped.limit_question.is_some()
            );
            assert_eq!(attempt.stop_requested, Some(Outcome::Fallback));
            assert_eq!(
                fs::read_to_string(root.join("cancel-observed"))?,
                "Fallback"
            );
        }
    }
    Ok(())
}

fn send_message(c: &mut TaskController, id: &str, text: &str) -> Result<()> {
    c.apply(Action::Message {
        session: c.snapshot()?.session,
        message_id: id.into(),
        text: text.into(),
        reply_to: None,
    })
}
fn complete_response(p: &Project) -> Result<()> {
    response(
        p,
        Provider::Codex,
        &decision(
            p,
            flow::Action::Complete {
                assessment: Assessment {
                    summary: "Follow-up handled".into(),
                    evidence: "Inspected the requested fixture".into(),
                    limitations: vec![],
                },
            },
        ),
        None,
    )
}

#[test]
fn followup_messages_continue_completed_question_and_cancelled_tasks() -> Result<()> {
    for initial in ["completed", "question", "cancelled"] {
        let (mut p, models, first) = fixture()?;
        if initial == "completed" {
            complete_response(&p)?;
        } else {
            response(
                &p,
                Provider::Codex,
                &decision(
                    &p,
                    flow::Action::Ask {
                        options: Vec::new(),
                        question: "Which output should change?".into(),
                    },
                ),
                None,
            )?;
        }
        let mut c = controller(&p, &models)?;
        run(&mut c, &mut p)?;
        wait(&c, &p, |s| !s.running)?;
        if initial == "cancelled" {
            p.store.cancel_task(p.task.id)?;
        }
        complete_response(&p)?;
        if initial == "completed" {
            let next: serde_json::Value =
                serde_json::from_slice(&fs::read(p.root.path().join("codex/workflow.json"))?)?;
            let handoff = serde_json::to_string(&flow::Decision {
                next_instruction: None,
                notes: vec![],
                pull_request: None,
                response: None,
                plan: None,
                contribution: None,
                progress: Progress::default(),
                action: flow::Action::Model {
                    request: first.clone(),
                },
            })?;
            fs::write(
                p.root.path().join("codex/workflow.json"),
                serde_json::to_vec(&json!([
                    {"text":handoff,"write":null}, next
                ]))?,
            )?;
        }
        send_message(&mut c, "followup", "Add validation to the same task")?;
        wait(&c, &p, |s| !s.running && s.pending_messages == 0)?;
        assert_eq!(
            p.store.task(p.task.id)?.state,
            TaskState::Completed,
            "{initial}: {:?}",
            c.snapshot()?
        );
        let attempts = p.store.report(p.task.id)?.attempts.len();
        assert_eq!(attempts, if initial == "completed" { 3 } else { 2 });
        assert_eq!(
            p.store.user_messages(p.task.id, 0, 10)?[0].status,
            "applied"
        );
        send_message(&mut c, "followup", "Add validation to the same task")?;
        assert!(!c.snapshot()?.running);
        assert_eq!(p.store.report(p.task.id)?.attempts.len(), attempts);
        let prompt = fs::read_to_string(p.root.path().join("codex/turn-params"))?;
        assert!(prompt.contains("Add validation to the same task"));
        assert!(prompt.contains("previous_response"));
        let threads = fs::read_to_string(p.root.path().join("codex/thread-requests"))?;
        if initial != "completed" {
            assert!(threads.contains("thread/resume"));
        } else {
            assert!(
                p.store.report(p.task.id)?.attempts[1]
                    .attempt
                    .assignment
                    .writes_workspace
            );
        }
    }
    Ok(())
}

#[test]
fn followup_during_command_permission_supersedes_the_unstarted_command() -> Result<()> {
    let (mut p, models, first) = fixture()?;
    response(
        &p,
        Provider::Codex,
        &decision(
            &p,
            flow::Action::Check {
                commands: vec![check()],
                on_failure: first,
                on_success: None,
            },
        ),
        None,
    )?;
    let mut c = controller(&p, &models)?;
    run(&mut c, &mut p)?;
    let old = wait(&c, &p, |s| {
        s.pending
            .as_ref()
            .is_some_and(|p| p.kind == "command_permission")
    })?;
    complete_response(&p)?;
    send_message(
        &mut c,
        "changed-plan",
        "Do not run that command; inspect the code only",
    )?;
    wait(&c, &p, |s| !s.running && s.pending_messages == 0)?;
    assert!(respond(&mut c, &mut p, &old, true).is_err());
    assert!(p.store.commands(p.task.id)?.is_empty());
    assert_eq!(
        p.store.task(p.task.id)?.state,
        TaskState::Completed,
        "{:?}",
        c.snapshot()?
    );
    Ok(())
}

#[test]
fn followup_waits_for_command_cleanup_and_keeps_unknown_writers_blocked() -> Result<()> {
    for confirmed in [true, false] {
        let (mut p, models, first) = fixture()?;
        response(
            &p,
            Provider::Codex,
            &decision(
                &p,
                flow::Action::Check {
                    commands: vec![check()],
                    on_failure: first,
                    on_success: None,
                },
            ),
            None,
        )?;
        let mut c = controller(&p, &models)?;
        run(&mut c, &mut p)?;
        let permission = wait(&c, &p, |s| {
            s.pending
                .as_ref()
                .is_some_and(|p| p.kind == "command_permission")
        })?;
        respond(&mut c, &mut p, &permission, true)?;
        wait(&c, &p, |s| {
            s.pending
                .as_ref()
                .is_some_and(|p| p.kind == "command_cleanup")
        })?;
        complete_response(&p)?;
        send_message(&mut c, "after-command", "Now inspect the next case")?;
        assert_eq!(p.store.report(p.task.id)?.attempts.len(), 1);
        let cleanup = c.snapshot()?;
        assert_eq!(cleanup.pending.as_ref().unwrap().kind, "command_cleanup");
        respond(&mut c, &mut p, &cleanup, confirmed)?;
        wait(&c, &p, |s| !s.running)?;
        assert_eq!(
            p.store.report(p.task.id)?.attempts.len(),
            if confirmed { 2 } else { 1 }
        );
        assert_eq!(
            p.store.pending_messages(p.task.id)?,
            if confirmed { 0 } else { 1 }
        );
        assert_eq!(
            p.store.task(p.task.id)?.state,
            if confirmed {
                TaskState::Completed
            } else {
                TaskState::Blocked
            },
            "{:?}",
            c.snapshot()?
        );
    }
    Ok(())
}

#[test]
fn followup_during_native_approval_rejects_the_old_command() -> Result<()> {
    let (mut p, models, _) = fixture()?;
    complete_response(&p)?;
    let plan = p.root.path().join("codex/workflow.json");
    let mut payload: serde_json::Value = serde_json::from_slice(&fs::read(&plan)?)?;
    payload["native_commands"] = json!([["/usr/bin/touch", "obsolete-command"]]);
    payload["approval"] = json!({"method":"item/commandExecution/requestApproval"});
    fs::write(plan, serde_json::to_vec(&payload)?)?;
    let mut c = controller(&p, &models)?;
    run(&mut c, &mut p)?;
    let old = wait(&c, &p, |s| {
        s.pending
            .as_ref()
            .is_some_and(|p| p.kind == "codex_approval")
    })?;
    complete_response(&p)?;
    send_message(
        &mut c,
        "avoid-command",
        "Do not execute that command; inspect only",
    )?;
    let settled = wait(&c, &p, |s| {
        !s.running
            || s.pending
                .as_ref()
                .is_some_and(|p| p.kind == "agent_cleanup")
    })?;
    if settled.pending.is_some() {
        respond(&mut c, &mut p, &settled, true)?;
    }
    wait(&c, &p, |s| !s.running)?;
    assert!(respond(&mut c, &mut p, &old, true).is_err());
    assert!(!p.workspace.join("obsolete-command").exists());
    assert_eq!(
        p.store.task(p.task.id)?.state,
        TaskState::Completed,
        "{:?}",
        c.snapshot()?
    );
    assert_eq!(p.store.pending_messages(p.task.id)?, 0);
    Ok(())
}

#[test]
fn followup_replies_bind_to_the_question_and_retry_without_duplication() -> Result<()> {
    let (mut p, models, first) = fixture()?;
    response(
        &p,
        Provider::Codex,
        &decision(
            &p,
            flow::Action::Ask {
                options: Vec::new(),
                question: "Original question".into(),
            },
        ),
        None,
    )?;
    let mut c = controller(&p, &models)?;
    run(&mut c, &mut p)?;
    let old = wait(&c, &p, |s| !s.running && s.question.is_some())?;
    p.store
        .replan_workflow(p.task.id, first, "replace the question")?;
    assert!(c
        .apply(Action::Message {
            session: old.session.clone(),
            message_id: "old-reply".into(),
            text: "yes".into(),
            reply_to: Some(old.workflow_revision)
        })
        .unwrap_err()
        .is::<sitta_core::StaleMessageQuestion>());
    assert!(p.store.user_messages(p.task.id, 0, 10)?.is_empty());
    response(
        &p,
        Provider::Codex,
        &decision(
            &p,
            flow::Action::Ask {
                options: Vec::new(),
                question: "Current question".into(),
            },
        ),
        None,
    )?;
    models.advance(&mut p, &mut Host::new())?;
    let current = c.snapshot()?;
    complete_response(&p)?;
    c.apply(Action::Message {
        session: current.session.clone(),
        message_id: "new-reply".into(),
        text: "yes".into(),
        reply_to: Some(current.workflow_revision),
    })?;
    wait(&c, &p, |s| !s.running)?;
    let messages = p.store.user_messages(p.task.id, 0, 10)?;
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].question.as_deref(), Some("Current question"));
    let count = p.store.report(p.task.id)?.attempts.len();
    c.apply(Action::Message {
        session: current.session,
        message_id: "new-reply".into(),
        text: "yes".into(),
        reply_to: Some(current.workflow_revision),
    })?;
    assert!(!c.snapshot()?.running);
    assert_eq!(p.store.report(p.task.id)?.attempts.len(), count);
    Ok(())
}

#[test]
fn idle_cancel_withdraws_unconsumed_messages_after_admission_failure() -> Result<()> {
    let (p, models, _) = fixture()?;
    let mut c = TaskController::new(
        &p.db,
        p.task.id,
        RuntimeConfig {
            clients: vec![],
            policy: models.policy,
        },
    )?;
    assert!(!c.snapshot()?.can_cancel);
    let original = c.snapshot()?;
    assert!(c
        .apply(Action::Cancel {
            session: original.session.clone(),
            revision: original.revision,
        })
        .is_err());
    for (index, size) in [16 * 1024, 16 * 1024, 16 * 1024, 12 * 1024]
        .into_iter()
        .enumerate()
    {
        send_message(&mut c, &format!("unconsumed-{index}"), &"x".repeat(size))?;
        let idle = wait(&c, &p, |s| !s.running)?;
        assert!(idle.can_cancel);
        assert_eq!(idle.pending_messages, 0);
    }
    assert!(p.store.report(p.task.id)?.attempts.is_empty());
    assert_eq!(p.store.outstanding_messages(p.task.id)?, 4);
    assert!(send_message(&mut c, "over-budget", &"x".repeat(8 * 1024)).is_err());
    assert!(c
        .apply(Action::Cancel {
            session: original.session,
            revision: original.revision,
        })
        .is_err());
    let idle = c.snapshot()?;
    c.apply(Action::Cancel {
        session: idle.session,
        revision: idle.revision,
    })?;
    assert!(!c.snapshot()?.can_cancel);
    assert_eq!(p.store.outstanding_messages(p.task.id)?, 0);
    assert!(p
        .store
        .user_messages(p.task.id, 0, 10)?
        .iter()
        .all(|message| message.status == "cancelled"));
    send_message(&mut c, "new-intent", &"y".repeat(16 * 1024))?;
    let idle = wait(&c, &p, |s| !s.running)?;
    assert!(idle.can_cancel);
    assert!(!idle.cancelling);
    assert_eq!(p.store.outstanding_messages(p.task.id)?, 1);
    Ok(())
}

#[test]
fn followup_after_native_command_requires_fresh_cleanup_not_the_old_approval() -> Result<()> {
    for outcome in ["confirm", "decline", "cancel", "cancel_store", "close"] {
        let (mut p, models, _) = fixture()?;
        complete_response(&p)?;
        let plan = p.root.path().join("codex/workflow.json");
        let mut payload: serde_json::Value = serde_json::from_slice(&fs::read(&plan)?)?;
        let delayed_writer = matches!(outcome, "cancel" | "cancel_store" | "close");
        let first_command = if delayed_writer {
            json!(["/usr/bin/python3", "-c", "import subprocess; open('first-done','w').close(); subprocess.Popen(['/usr/bin/python3', '-c', \"import time; time.sleep(2); open('after-superseded-cancel','w').write('still running'); time.sleep(30)\"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)"])
        } else {
            json!(["/usr/bin/touch", "first-done"])
        };
        payload["native_commands"] = json!([first_command, ["/usr/bin/touch", "second-unwanted"]]);
        payload["approval"] = json!({"method":"item/commandExecution/requestApproval"});
        fs::write(plan, serde_json::to_vec(&payload)?)?;
        let mut c = controller(&p, &models)?;
        run(&mut c, &mut p)?;
        let first = wait(&c, &p, |s| {
            s.pending
                .as_ref()
                .is_some_and(|p| p.kind == "codex_approval")
        })?;
        respond(&mut c, &mut p, &first, true)?;
        let second = wait(&c, &p, |s| {
            s.pending.as_ref().is_some_and(|p| {
                p.kind == "codex_approval" && p.id != first.pending.as_ref().unwrap().id
            })
        })?;
        assert!(p.workspace.join("first-done").exists());
        complete_response(&p)?;
        send_message(
            &mut c,
            "new-intent",
            "Skip the next command and inspect the next case",
        )?;
        let cleanup = wait(&c, &p, |s| {
            !s.running
                || s.pending
                    .as_ref()
                    .is_some_and(|p| p.kind == "agent_cleanup")
        })?;
        assert!(cleanup.running, "{outcome}: {cleanup:?}");
        assert_eq!(cleanup.pending.as_ref().unwrap().kind, "agent_cleanup");
        assert_ne!(
            cleanup.pending.as_ref().unwrap().id,
            second.pending.as_ref().unwrap().id
        );
        assert!(!p.workspace.join("second-unwanted").exists());
        assert_eq!(p.store.pending_messages(p.task.id)?, 1);
        // Even the current control revision cannot rebind the old approval ID
        // to the new external-writer confirmation.
        assert!(c
            .apply(Action::Respond {
                session: cleanup.session.clone(),
                revision: cleanup.revision,
                request_id: second.pending.as_ref().unwrap().id,
                accept: true,
            })
            .is_err());
        assert!(respond(&mut c, &mut p, &second, true).is_err());
        assert_eq!(
            c.snapshot()?.pending.as_ref().unwrap().id,
            cleanup.pending.as_ref().unwrap().id
        );
        if outcome == "close" {
            drop(c);
            let end = Instant::now() + Duration::from_secs(15);
            while p.store.report(p.task.id)?.attempts[0]
                .attempt
                .ended_ms
                .is_none()
            {
                ensure!(
                    Instant::now() < end,
                    "superseded provider did not stop after controller close"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
        } else {
            match outcome {
                "confirm" | "decline" => respond(&mut c, &mut p, &cleanup, outcome == "confirm")?,
                "cancel" => c.apply(Action::Cancel {
                    session: cleanup.session.clone(),
                    revision: cleanup.revision,
                })?,
                "cancel_store" => p.store.cancel_task(p.task.id)?,
                _ => unreachable!(),
            }
            let stopped = wait(&c, &p, |s| !s.running)?;
            assert!(stopped.pending.is_none());
            assert!(respond(&mut c, &mut p, &cleanup, true).is_err());
        }
        let report = p.store.report(p.task.id)?;
        let attempt = &report.attempts[0].attempt;
        let evidence = attempt.stop.as_ref().unwrap();
        assert!(evidence.owned_processes_stopped);
        if outcome == "confirm" {
            assert!(evidence.confirmed());
            assert_eq!(report.task.state, TaskState::Completed);
            assert_eq!(report.attempts.len(), 2);
            assert_eq!(p.store.pending_messages(p.task.id)?, 0);
        } else {
            assert!(!evidence.external_writers_stopped);
            assert_eq!(report.task.state, TaskState::Blocked);
            assert_eq!(report.attempts.len(), 1);
            assert_eq!(
                p.store.pending_messages(p.task.id)?,
                usize::from(outcome == "decline")
            );
            assert!(p.store.resume_task(p.task.id).is_err());
        }
        if delayed_writer {
            assert_eq!(attempt.outcome, Some(Outcome::Cancelled));
            assert_eq!(attempt.stop_requested, Some(Outcome::Cancelled));
            std::thread::sleep(Duration::from_millis(2200));
            assert!(!p.workspace.join("after-superseded-cancel").exists());
        }
    }
    Ok(())
}

#[test]
fn missing_codex_runtime_is_visible_before_attempt_admission() -> Result<()> {
    let (mut p, models, _) = fixture()?;
    fs::remove_file(p.root.path().join("codex/codex-code-mode-host"))?;
    let mut c = controller(&p, &models)?;
    run(&mut c, &mut p)?;
    let stopped = wait(&c, &p, |s| !s.running)?;
    let reason = stopped.status.as_deref().unwrap_or("");
    assert!(reason.contains("Codex 0.159.2 cannot connect"), "{reason}");
    assert!(
        reason.contains("code-mode host handshake and runtime identity"),
        "{reason}"
    );
    assert!(
        reason.contains("tested versions: 0.159.0, 0.159.2"),
        "{reason}"
    );
    assert!(!reason.contains("codex-code-mode-host is missing"));
    assert!(stopped.recovery.is_none());
    assert!(stopped.pending.is_none());
    assert!(p.store.report(p.task.id)?.attempts.is_empty());
    assert!(!p.root.path().join("codex/turn-requests").exists());
    assert!(!p.root.path().join("codex/thread-requests").exists());
    Ok(())
}

#[test]
fn claude_and_gemini_native_approval_and_cleanup_follow_controller_input() -> Result<()> {
    for provider in [Provider::Claude, Provider::Gemini] {
        for outcome in ["accept", "decline", "cancel", "followup", "unknown-cleanup"] {
            let mut p = Project::new()?;
            let models = setup(&mut p, &[provider])?;
            let first = request(
                &models.catalog,
                provider,
                "orchestrator",
                flow::Purpose::Work,
            );
            start(&mut p, first, &[])?;
            response(
                &p,
                provider,
                &decision(
                    &p,
                    flow::Action::Ask {
                        options: Vec::new(),
                        question: "Next?".into(),
                    },
                ),
                None,
            )?;
            if provider == Provider::Gemini {
                fs::write(
                    p.root.path().join("gemini/workflow-native-command"),
                    "touch approved-marker",
                )?;
            } else {
                let path = p.root.path().join("claude/workflow.json");
                let mut payload: serde_json::Value = serde_json::from_slice(&fs::read(&path)?)?;
                payload["native_command"] = json!("touch approved-marker");
                fs::write(&path, serde_json::to_vec(&payload)?)?;
            }
            let mut c = controller(&p, &models)?;
            run(&mut c, &mut p)?;
            let approval = wait(&c, &p, |s| {
                s.pending.as_ref().is_some_and(|r| {
                    r.kind
                        == if provider == Provider::Claude {
                            "claude_approval"
                        } else {
                            "gemini_approval"
                        }
                })
            })?;
            assert!(!p.workspace.join("approved-marker").exists());
            if outcome == "cancel" {
                c.apply(Action::Cancel {
                    session: approval.session.clone(),
                    revision: approval.revision,
                })?;
            } else if outcome == "followup" {
                response(
                    &p,
                    provider,
                    &decision(
                        &p,
                        flow::Action::Ask {
                            options: Vec::new(),
                            question: "Updated?".into(),
                        },
                    ),
                    None,
                )?;
                send_message(
                    &mut c,
                    "claude-followup",
                    "Stop that command and ask me for the next step",
                )?;
            } else {
                respond(&mut c, &mut p, &approval, outcome != "decline")?;
            }
            if matches!(outcome, "accept" | "unknown-cleanup") {
                let cleanup = wait(&c, &p, |s| {
                    s.pending
                        .as_ref()
                        .is_some_and(|r| r.kind == "agent_cleanup")
                })?;
                assert!(respond(&mut c, &mut p, &approval, true).is_err());
                respond(&mut c, &mut p, &cleanup, outcome == "accept")?;
            }
            let stopped = wait(&c, &p, |s| !s.running)?;
            assert!(stopped.pending.is_none());
            assert_eq!(
                p.workspace.join("approved-marker").exists(),
                matches!(outcome, "accept" | "unknown-cleanup")
            );
            if outcome == "unknown-cleanup" {
                assert_eq!(p.store.task(p.task.id)?.state, TaskState::Blocked);
            }
            if outcome == "accept" {
                assert_eq!(
                    p.store.agent_tools(p.task.id, 0, 10)?[0].status,
                    AgentToolStatus::Completed
                );
            }
        }
    }
    Ok(())
}

#[test]
fn gemini_controller_restart_resumes_context_with_new_approval_and_cancellation() -> Result<()> {
    let mut p = Project::new()?;
    let models = setup(&mut p, &[Provider::Gemini])?;
    let first = request(
        &models.catalog,
        Provider::Gemini,
        "orchestrator",
        flow::Purpose::Work,
    );
    start(&mut p, first, &[])?;
    response(
        &p,
        Provider::Gemini,
        &decision(
            &p,
            flow::Action::Ask {
                options: Vec::new(),
                question: "Next?".into(),
            },
        ),
        None,
    )?;
    let command = p.root.path().join("gemini/workflow-native-command");
    fs::write(&command, "touch first-marker")?;
    let mut c = controller(&p, &models)?;
    run(&mut c, &mut p)?;
    let old = wait(&c, &p, |s| {
        s.pending
            .as_ref()
            .is_some_and(|r| r.kind == "gemini_approval")
    })?;
    assert!(!p.workspace.join("first-marker").exists());
    respond(&mut c, &mut p, &old, true)?;
    let cleanup = wait(&c, &p, |s| {
        s.pending
            .as_ref()
            .is_some_and(|r| r.kind == "agent_cleanup")
    })?;
    respond(&mut c, &mut p, &cleanup, true)?;
    wait(&c, &p, |s| !s.running)?;
    assert!(p.workspace.join("first-marker").exists());
    let before = p.store.report(p.task.id)?.attempts[0].attempt.id;
    let saved = gemini::GeminiAttempt::saved(&p.store, before)?.unwrap();
    assert!(saved.session_digest.is_some());
    drop(c);
    p.reopen()?;
    fs::write(&command, "touch second-marker")?;
    let mut c = controller(&p, &models)?;
    assert_eq!(c.snapshot()?.question.as_deref(), Some("Next?"));
    send_message(&mut c, "after-restart", "Continue with the next command")?;
    let pending = wait(&c, &p, |s| {
        s.pending
            .as_ref()
            .is_some_and(|r| r.kind == "gemini_approval")
    })?;
    let report = p.store.report(p.task.id)?;
    assert_eq!(report.attempts.len(), 2);
    let after = report.attempts[1].attempt.id;
    assert_eq!(
        gemini::GeminiAttempt::saved(&p.store, after)?
            .unwrap()
            .session_id,
        saved.session_id
    );
    assert!(respond(&mut c, &mut p, &old, true).is_err());
    assert!(!p.workspace.join("second-marker").exists());
    c.apply(Action::Cancel {
        session: pending.session,
        revision: pending.revision,
    })?;
    wait(&c, &p, |s| !s.running)?;
    assert!(!p.workspace.join("second-marker").exists());
    assert_eq!(p.store.attempt(after)?.outcome, Some(Outcome::Cancelled));
    assert!(gemini::GeminiAttempt::saved(&p.store, after)?
        .unwrap()
        .session_digest
        .is_none());
    assert_eq!(
        p.store.user_messages(p.task.id, 0, 10)?[0].status,
        "cancelled"
    );
    Ok(())
}

#[test]
fn native_cleanup_prompt_stays_bounded_while_full_tool_history_is_preserved() -> Result<()> {
    let (mut p, models, _) = fixture()?;
    response(
        &p,
        Provider::Codex,
        &decision(
            &p,
            flow::Action::Ask {
                options: Vec::new(),
                question: "Next?".into(),
            },
        ),
        None,
    )?;
    let plan = p.root.path().join("codex/workflow.json");
    let mut payload: serde_json::Value = serde_json::from_slice(&fs::read(&plan)?)?;
    payload["native_commands"] =
        json!(vec![vec!["/usr/bin/python3", "-c", "print('x'*16384)"]; 17]);
    fs::write(plan, serde_json::to_vec(&payload)?)?;
    let mut c = controller(&p, &models)?;
    run(&mut c, &mut p)?;
    approve_codex_commands(&mut c, &mut p, 17)?;
    let cleanup = wait(&c, &p, |s| {
        !s.running
            || s.pending
                .as_ref()
                .is_some_and(|p| p.kind == "agent_cleanup")
    })?;
    let prompt = cleanup.pending.as_ref().expect("missing cleanup prompt");
    assert_eq!(prompt.kind, "agent_cleanup");
    assert_eq!(prompt.detail["tool_count"], 17);
    assert_eq!(prompt.detail["executed_commands"], 17);
    assert!(serde_json::to_vec(&prompt.detail)?.len() < 16 * 1024);
    assert_eq!(prompt.detail["targets"].as_array().unwrap().len(), 8);
    assert_eq!(prompt.detail["targets_omitted"], true);
    assert!(prompt.detail["targets"][0]["command"]
        .as_str()
        .unwrap()
        .contains("print"));
    assert_eq!(
        prompt.detail["targets"][0]["working_directory"],
        p.workspace.canonicalize()?.to_string_lossy().as_ref()
    );
    let tools = p.store.agent_tools(p.task.id, 0, 100)?;
    assert_eq!(tools.len(), 17);
    assert_eq!(
        prompt.detail["targets"][0]["tool_id"],
        tools.last().unwrap().id
    );
    assert!(serde_json::to_vec(&tools)?.len() > 256 * 1024);
    assert_eq!(prompt.detail["first_tool_id"], tools.first().unwrap().id);
    assert_eq!(prompt.detail["last_tool_id"], tools.last().unwrap().id);
    respond(&mut c, &mut p, &cleanup, true)?;
    wait(&c, &p, |s| !s.running)?;
    assert_eq!(c.snapshot()?.question.as_deref(), Some("Next?"));
    assert_eq!(p.store.agent_tools(p.task.id, 0, 100)?, tools);
    Ok(())
}

#[test]
fn ordinary_script_with_detached_writer_requires_external_cleanup_evidence() -> Result<()> {
    let (mut p, models, first) = delegated_fixture(Provider::Codex, flow::Purpose::Work)?;
    let script = p.root.path().join("check.py");
    fs::write(
        &script,
        r#"import subprocess, sys
from pathlib import Path
child = subprocess.Popen([sys.executable, '-c', "import time; from pathlib import Path; end=time.monotonic()+30; p=Path('release-writer');\nwhile not p.exists() and time.monotonic()<end: time.sleep(.01)\nif p.exists(): Path('detached-write').write_text('writer survived')"], start_new_session=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
Path('writer-pid').write_text(str(child.pid))
"#,
    )?;
    let command = CommandRequest {
        program: "/usr/bin/python3".into(),
        args: vec![script.display().to_string()],
        directory: ".".into(),
    };
    response(
        &p,
        Provider::Codex,
        &decision(
            &p,
            flow::Action::Check {
                commands: vec![command],
                on_success: None,
                on_failure: first,
            },
        ),
        None,
    )?;
    let mut c = controller_with_saved_contract(&p, &models)?;
    let result = (|| -> Result<()> {
        run(&mut c, &mut p)?;
        let cleanup = wait(&c, &p, |s| {
            s.pending
                .as_ref()
                .is_some_and(|p| p.kind == "command_cleanup")
        })?;
        fs::write(p.workspace.join("release-writer"), "release")?;
        wait(&c, &p, |_| p.workspace.join("detached-write").exists())?;
        respond(&mut c, &mut p, &cleanup, false)?;
        wait(&c, &p, |s| !s.running)?;
        assert_eq!(p.store.task(p.task.id)?.state, TaskState::Blocked);
        let runs = p.store.commands(p.task.id)?;
        let evidence = runs[0].stop.as_ref().unwrap();
        assert!(evidence.owned_processes_stopped);
        assert!(!evidence.external_writers_stopped);
        Ok(())
    })();
    // Stop the test-owned escaped child if a receipt or wait returned an error.
    if let Ok(pid) = fs::read_to_string(p.workspace.join("writer-pid")) {
        if let Ok(pid) = pid.parse::<i32>() {
            unsafe {
                libc::kill(pid, libc::SIGKILL);
            }
        }
    }
    result
}

#[test]
fn limit_question_accepts_desktop_messages_and_reopen_never_restarts_waiting() -> Result<()> {
    for answer in ["기다리기", "멈추기"] {
        let (mut p, models, _) = fixture()?;
        p.mode(Provider::Codex, "quota-high")?;
        let mut c = controller(&p, &models)?;
        run(&mut c, &mut p)?;
        let question = wait(&c, &p, |s| !s.running && s.limit_question.is_some())?;
        assert!(!question.can_run);
        assert!(question.can_cancel);
        assert!(question.waiting_until.is_none());
        assert!(question.question.is_none());
        assert!(c
            .apply(Action::Message {
                session: question.session.clone(),
                message_id: "invalid-limit".into(),
                text: "모델 999".into(),
                reply_to: Some(question.workflow_revision)
            })
            .is_err());
        c.apply(Action::Message {
            session: question.session,
            message_id: "limit-answer".into(),
            text: answer.into(),
            reply_to: Some(question.workflow_revision),
        })?;
        if answer == "기다리기" {
            let waiting = wait(&c, &p, |s| s.waiting_until.is_some())?;
            assert!(waiting.running);
        } else {
            assert!(!c.snapshot()?.running);
            assert_eq!(p.store.task(p.task.id)?.state, TaskState::Interrupted);
        }
        drop(c);
        p.reopen()?;
        let c = controller(&p, &models)?;
        let restored = c.snapshot()?;
        assert!(!restored.running);
        assert!(restored.waiting_until.is_none());
        assert!(p.store.report(p.task.id)?.attempts.is_empty());
        if answer == "기다리기" {
            assert!(restored.limit_question.is_some());
            assert!(!restored.can_run);
        }
        let receipts = p.store.user_messages(p.task.id, 0, 100)?;
        assert_eq!(receipts.len(), 1);
        assert_eq!(receipts[0].status, "applied");
        assert_eq!(p.store.outstanding_messages(p.task.id)?, 0);
    }
    Ok(())
}

#[test]
fn new_task_asks_only_when_a_hidden_detached_writer_survives() -> Result<()> {
    let (mut p, models, _) = delegated_fixture(Provider::Codex, flow::Purpose::Work)?;
    let script = p.root.path().join("worker.py");
    fs::write(
        &script,
        r#"
import os, time
from pathlib import Path
if os.fork() == 0:
    os.setsid()
    os.close(1)
    os.close(2)
    Path('escaped-ready').touch()
    deadline = time.monotonic() + 20
    while not Path('release-escaped').exists() and time.monotonic() < deadline: time.sleep(.01)
    os._exit(0)
while not Path('escaped-ready').exists(): time.sleep(.01)
"#,
    )?;
    struct Release(std::path::PathBuf);
    impl Drop for Release {
        fn drop(&mut self) {
            let _ = fs::write(&self.0, "release");
        }
    }
    let _release = Release(p.workspace.join("release-escaped"));
    delegated_native_command(&p, Provider::Codex)?;
    let path = p.root.path().join("codex/workflow.json");
    let mut payload: serde_json::Value = serde_json::from_slice(&fs::read(&path)?)?;
    payload["native_commands"] = json!([["/usr/bin/python3", script]]);
    fs::write(path, serde_json::to_vec(&payload)?)?;
    let mut c = controller_with_saved_contract(&p, &models)?;
    run(&mut c, &mut p)?;
    let prompt = wait(&c, &p, |s| s.pending.is_some() || !s.running)?;
    assert_eq!(
        prompt.pending.as_ref().map(|r| r.kind),
        Some("agent_cleanup"),
        "{prompt:?}"
    );
    assert_eq!(p.store.task(p.task.id)?.state, TaskState::Blocked);
    assert!(sitta_core::commands::RunningCommand::start(
        &mut p.store,
        p.task.id,
        CommandRequest {
            program: "/usr/bin/true".into(),
            args: vec![],
            directory: ".".into()
        },
        &CommandPermission {
            allowed: true,
            policy_revision: "fixture".into(),
            reason: "must remain locked".into()
        }
    )
    .is_err());
    respond(&mut c, &mut p, &prompt, false)?;
    let stopped = wait(&c, &p, |s| !s.running)?;
    assert!(stopped.recovery.is_some());
    assert_eq!(p.store.task(p.task.id)?.state, TaskState::Blocked);
    Ok(())
}
