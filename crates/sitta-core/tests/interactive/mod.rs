use super::*;
use sitta_core::interactive::{Action, RuntimeConfig, Snapshot, TaskController};
use std::time::{Duration, Instant};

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
    Ok((p, models, first))
}
fn controller(p: &Project, models: &Models) -> Result<TaskController> {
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
    p: &Project,
    predicate: impl Fn(&Snapshot) -> bool,
) -> Result<Snapshot> {
    let end = Instant::now() + Duration::from_secs(15);
    loop {
        let s = c.snapshot(&p.store)?;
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
fn run(c: &mut TaskController, p: &mut Project) -> Result<()> {
    let s = c.snapshot(&p.store)?;
    c.apply(
        &mut p.store,
        Action::Run {
            revision: s.revision,
            workflow_revision: s.workflow_revision,
        },
    )
}
fn respond(c: &mut TaskController, p: &mut Project, s: &Snapshot, accept: bool) -> Result<()> {
    c.apply(
        &mut p.store,
        Action::Respond {
            revision: s.revision,
            request_id: s.pending.as_ref().unwrap().id,
            accept,
        },
    )
}
#[test]
fn control_commands_require_current_approval_and_cleanup() -> Result<()> {
    for outcome in [
        "accept",
        "decline",
        "cancel",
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
        assert!(c.snapshot(&p.store)?.can_run);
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
            .apply(
                &mut p.store,
                Action::Respond {
                    revision: s.revision,
                    request_id: s.pending.as_ref().unwrap().id + 1,
                    accept: true
                }
            )
            .is_err());
        if outcome == "cancel" {
            c.apply(
                &mut p.store,
                Action::Cancel {
                    revision: s.revision,
                },
            )?;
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
                c.apply(
                    &mut p.store,
                    Action::Cancel {
                        revision: cleanup.revision,
                    },
                )?;
                cleanup = c.snapshot(&p.store)?;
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
            "cancel" | "cancel_cleanup" => assert_eq!(task.state, TaskState::Interrupted),
            _ => assert_ne!(task.state, TaskState::Completed),
        }
        if outcome == "cancel" {
            assert_eq!(
                c.snapshot(&p.store)?.status.as_deref(),
                Some("작업 실행을 취소했습니다")
            );
        }
        if matches!(outcome, "cancel" | "decline") {
            assert!(p.store.commands(task.id)?.is_empty());
        }
        drop(c);
        let c = controller(&p, &models)?;
        assert!(!c.snapshot(&p.store)?.can_run);
        assert!(c.snapshot(&p.store)?.pending.is_none());
    }
    Ok(())
}
#[test]
fn control_native_approval_cancel_and_close_preserve_writer_ownership() -> Result<()> {
    for outcome in ["accept", "decline", "cancel", "close"] {
        let (mut p, models, _) = fixture()?;
        response(
            &p,
            Provider::Codex,
            &decision(
                &p,
                flow::Action::Ask {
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
            assert!(!controller(&p, &models)?.snapshot(&p.store)?.can_run);
            assert!(!p.workspace.join("approved-marker").exists());
            continue;
        }
        if outcome == "cancel" {
            c.apply(
                &mut p.store,
                Action::Cancel {
                    revision: s.revision,
                },
            )?;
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
        if outcome == "cancel" {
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
                question: "New question".into(),
            },
        ),
        None,
    )?;
    assert!(c
        .apply(
            &mut p.store,
            Action::Run {
                revision: old.revision,
                workflow_revision: old.workflow_revision
            }
        )
        .is_err());
    models.advance(&mut p, &mut Host::new())?;
    assert!(c
        .apply(
            &mut p.store,
            Action::Answer {
                revision: old.revision,
                workflow_revision: old.workflow_revision,
                answer: "stale answer".into()
            }
        )
        .is_err());
    let current = c.snapshot(&p.store)?;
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
    c.apply(
        &mut p.store,
        Action::Answer {
            revision: current.revision,
            workflow_revision: current.workflow_revision,
            answer: "Current answer".into(),
        },
    )?;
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
