use super::*;
use crate::unclassified_process;
use sitta_core::interactive::TaskRuntime;

mod crash;

fn runtime(p: &Project, models: &Models) -> Result<TaskRuntime> {
    TaskRuntime::new(
        &p.db,
        RuntimeConfig {
            clients: models.clients.clone(),
            policy: models.policy.clone(),
        },
    )
}

fn command_response(p: &Project, first: flow::ModelRequest) -> Result<()> {
    response(
        p,
        Provider::Codex,
        &decision(
            p,
            flow::Action::Check {
                commands: vec![check()],
                on_success: None,
                on_failure: first,
            },
        ),
        None,
    )
}

#[test]
fn views_share_one_worker_and_live_approval_after_every_view_detaches() -> Result<()> {
    let (mut p, models, first) = fixture()?;
    command_response(&p, first)?;
    let mut app = runtime(&p, &models)?;
    let mut view = app.open_task(p.task.id)?;
    assert!(p.store.report(p.task.id)?.attempts.is_empty());
    run(&mut view, &mut p)?;
    let old = wait(&view, &p, |s| {
        s.pending
            .as_ref()
            .is_some_and(|p| p.kind == "command_permission")
    })?;
    drop(view);
    let mut view = app.open_task(p.task.id)?;
    let mut other = app.open_task(p.task.id)?;
    let current = view.snapshot()?;
    let duplicate = other.snapshot()?;
    assert!(current.running);
    assert_ne!(old.session, current.session);
    assert_eq!(
        old.pending.as_ref().unwrap().id,
        current.pending.as_ref().unwrap().id
    );
    assert_eq!(old.revision, current.revision);
    assert_eq!(p.store.report(p.task.id)?.attempts.len(), 1);
    assert!(respond(&mut view, &mut p, &old, true).is_err());
    assert!(run(&mut other, &mut p).is_err());
    respond(&mut view, &mut p, &current, true)?;
    assert!(respond(&mut other, &mut p, &duplicate, true).is_err());
    drop(view);
    drop(other);
    let view = app.open_task(p.task.id)?;
    wait(&view, &p, |s| !s.running)?;
    assert_eq!(p.store.task(p.task.id)?.state, TaskState::Completed);
    drop(view);
    let mut view = app.open_task(p.task.id)?;
    assert!(!view.snapshot()?.running);
    assert_eq!(p.store.report(p.task.id)?.attempts.len(), 1);
    app.shutdown()?;
    assert!(!view.snapshot()?.can_run);
    assert!(send_message(&mut view, "after-shutdown", "Start again").is_err());
    assert!(app.open_task(p.task.id).is_err());
    app.shutdown()?;
    Ok(())
}

#[test]
fn shutdown_reports_failed_cancellation_but_joins_and_allows_persistence_retry() -> Result<()> {
    let (mut p, models, first) = fixture()?;
    command_response(&p, first)?;
    let mut app = runtime(&p, &models)?;
    let mut view = app.open_task(p.task.id)?;
    run(&mut view, &mut p)?;
    wait(&view, &p, |s| s.pending.is_some())?;
    let db = rusqlite::Connection::open(&p.db)?;
    db.execute_batch("CREATE TRIGGER reject_cancel BEFORE INSERT ON events WHEN NEW.kind='user_cancelled' BEGIN SELECT RAISE(FAIL,'injected cancellation failure'); END;")?;
    assert!(app
        .shutdown()
        .unwrap_err()
        .to_string()
        .contains("injected cancellation failure"));
    let stopped = view.snapshot()?;
    assert!(!stopped.running && !stopped.can_run && !stopped.can_cancel);
    assert!(stopped.pending.is_none());
    assert!(p.store.commands(p.task.id)?.is_empty());
    assert!(send_message(&mut view, "after-failure", "Try again").is_err());
    db.execute_batch("DROP TRIGGER reject_cancel;")?;
    app.shutdown()?;
    assert_eq!(p.store.task(p.task.id)?.state, TaskState::Interrupted);
    Ok(())
}

#[test]
fn dropping_runtime_stops_workers_even_when_views_remain() -> Result<()> {
    let (mut p, models, first) = fixture()?;
    command_response(&p, first)?;
    let mut app = runtime(&p, &models)?;
    let mut view = app.open_task(p.task.id)?;
    run(&mut view, &mut p)?;
    let prompt = wait(&view, &p, |s| s.pending.is_some())?;
    drop(app);
    assert!(!view.snapshot()?.running);
    assert_eq!(p.store.task(p.task.id)?.state, TaskState::Interrupted);
    assert!(respond(&mut view, &mut p, &prompt, true).is_err());
    assert!(send_message(&mut view, "orphan", "Continue").is_err());
    assert!(p.store.commands(p.task.id)?.is_empty());
    Ok(())
}

#[test]
fn shutdown_stops_owned_tasks_without_claiming_unrelated_processes_stopped() -> Result<()> {
    let (mut p, models, first) = fixture()?;
    let other_workspace = p.root.path().join("other-workspace");
    fs::create_dir(&other_workspace)?;
    let team = p.store.workflow(p.task.id)?.unwrap().team;
    let other_task =
        p.store
            .create_task_with_team("Independent command", &other_workspace, Some(team.id))?;
    p.store.start_workflow(other_task.id, first.clone())?;
    let command = CommandRequest {
        program: "/usr/bin/python3".into(),
        args: vec!["-c".into(), "import time; open('started','w').close(); time.sleep(2); open('late-write','w').close(); time.sleep(30)".into()],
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
    let mut app = runtime(&p, &models)?;
    let mut first_view = app.open_task(p.task.id)?;
    let mut second_view = app.open_task(other_task.id)?;
    run(&mut first_view, &mut p)?;
    wait(&first_view, &p, |s| s.pending.is_some())?;
    run(&mut second_view, &mut p)?;
    let approval = wait(&second_view, &p, |s| s.pending.is_some())?;
    respond(&mut second_view, &mut p, &approval, true)?;
    let end = Instant::now() + Duration::from_secs(15);
    while !other_workspace.join("started").exists() {
        ensure!(Instant::now() < end, "command never started");
        std::thread::sleep(Duration::from_millis(10));
    }
    let unclassified = unclassified_process::UnclassifiedProcess::start()?;
    app.shutdown()?;
    assert!(!first_view.snapshot()?.running);
    assert!(!second_view.snapshot()?.running);
    assert!(p.store.commands(p.task.id)?.is_empty());
    let commands = p.store.commands(other_task.id)?;
    assert_eq!(commands.len(), 1);
    let stop = commands[0].stop.as_ref().unwrap();
    assert!(stop.owned_processes_stopped, "{stop:?}");
    assert!(stop.provider_finished, "{stop:?}");
    assert!(!stop.external_writers_stopped, "{stop:?}");
    assert!(commands[0].ended_ms.is_some());
    assert_eq!(commands[0].outcome, Some(Outcome::Cancelled));
    assert!(commands[0].final_revision.is_some());
    assert_eq!(p.store.task(other_task.id)?.state, TaskState::Interrupted);
    assert!(second_view.snapshot()?.recovery.is_none());
    assert!(stop.confirmed());
    assert_eq!(stop.scope, sitta_core::StopScope::OwnedProcesses);
    let db = rusqlite::Connection::open(&p.db)?;
    let retained: i64 = db.query_row(
        "SELECT COUNT(*) FROM command_leases WHERE task_id=?1",
        [other_task.id],
        |row| row.get(0),
    )?;
    assert_eq!(retained, 0);
    std::thread::sleep(Duration::from_millis(2200));
    assert!(!other_workspace.join("late-write").exists());
    unclassified.finish()?;
    Ok(())
}

#[test]
fn changed_policy_stops_continuation_and_waits_for_the_reset() -> Result<()> {
    let (mut p, models, first) = fixture()?;
    let path = p.root.path().join("codex/workflow.json");
    p.mode(Provider::Codex, "workflow")?;
    fs::write(
        &path,
        serde_json::to_vec(&json!({
            "text": decision(&p, flow::Action::Model { request: first }),
            "wait_before_complete": true
        }))?,
    )?;
    let mut app = runtime(&p, &models)?;
    let mut view = app.open_task(p.task.id)?;
    run(&mut view, &mut p)?;
    wait(&view, &p, |_| {
        p.root.path().join("codex/turn-ready").exists()
    })?;
    let mut lowered = models.policy.clone();
    // Settings callers need not invent a new revision to update a limit.
    for model in &mut lowered.models {
        for limit in &mut model.limits {
            limit.max_percent = 1.;
        }
    }
    app.set_policy(lowered)?;
    fs::write(p.root.path().join("codex/turn-release"), "continue")?;
    let limited = wait(&view, &p, |s| {
        s.waiting_until.is_some() && s.limit_question.is_some()
    })?;
    assert!(limited.running);
    let turns = p.root.path().join("codex/native-turns");
    assert_eq!(fs::read_to_string(&turns)?.lines().count(), 1);
    assert!(p.store.workflow(p.task.id)?.unwrap().active.is_none());
    response(
        &p,
        Provider::Codex,
        &decision(
            &p,
            flow::Action::Ask {
                options: Vec::new(),
                question: "Continue?".into(),
            },
        ),
        None,
    )?;
    // Restoring the policy keeps the wait; it does not start another turn.
    app.set_policy(models.policy.clone())?;
    wait(&view, &p, |s| s.waiting_until.is_some())?;
    assert_eq!(fs::read_to_string(&turns)?.lines().count(), 1);
    let current = view.snapshot()?;
    view.apply(Action::Message {
        session: current.session,
        message_id: "stop-after-limit".into(),
        text: "멈추기".into(),
        reply_to: Some(current.workflow_revision),
    })?;
    wait(&view, &p, |s| !s.running)?;
    assert_eq!(p.store.task(p.task.id)?.state, TaskState::Interrupted);
    app.shutdown()?;
    Ok(())
}

#[test]
fn changed_policy_rechecks_pending_native_approvals_for_every_provider() -> Result<()> {
    for provider in [Provider::Codex, Provider::Claude] {
        let mut p = Project::new()?;
        let models = setup(&mut p, &[provider])?;
        let first = request(
            &models.catalog,
            provider,
            "orchestrator",
            flow::Purpose::Work,
        );
        start(&mut p, first, &[])?;
        p.use_legacy_permissions()?;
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
        let name = match provider {
            Provider::Codex => "codex",
            Provider::Claude => "claude",
            Provider::Gemini => "gemini",
        };
        if provider == Provider::Gemini {
            fs::write(
                p.root.path().join("gemini/workflow-native-command"),
                "touch forbidden-by-new-policy",
            )?;
        } else {
            let path = p.root.path().join(name).join("workflow.json");
            let mut payload: serde_json::Value = serde_json::from_slice(&fs::read(&path)?)?;
            if provider == Provider::Codex {
                payload["native_commands"] = json!([["/usr/bin/touch", "forbidden-by-new-policy"]]);
                payload["approval"] = json!({"method":"item/commandExecution/requestApproval"});
            } else {
                payload["native_command"] = json!("touch forbidden-by-new-policy");
            }
            fs::write(path, serde_json::to_vec(&payload)?)?;
        }
        let mut app = runtime(&p, &models)?;
        let mut view = app.open_task(p.task.id)?;
        run(&mut view, &mut p)?;
        wait(&view, &p, |s| {
            s.pending
                .as_ref()
                .is_some_and(|p| p.kind == format!("{name}_approval"))
        })?;
        let mut lowered = models.policy.clone();
        lowered.revision = "lowered-at-approval".into();
        for model in &mut lowered.models {
            for limit in &mut model.limits {
                limit.max_percent = 1.;
            }
        }
        app.set_policy(lowered)?;
        let current = view.snapshot()?;
        respond(&mut view, &mut p, &current, true)?;
        let stopped = wait(&view, &p, |s| !s.running || s.waiting_until.is_some())?;
        assert!(
            !p.workspace.join("forbidden-by-new-policy").exists(),
            "{provider:?}: {stopped:?}"
        );
        if provider == Provider::Gemini {
            // Interrupting this CLI does not produce an idle Stop receipt.
            // Missing provider evidence must not become an automatic retry.
            assert!(!stopped.running);
            assert_eq!(p.store.task(p.task.id)?.state, TaskState::Blocked);
        } else {
            assert!(
                stopped.waiting_until.is_some() && stopped.limit_question.is_some(),
                "quota-only refusal should wait after safe cleanup: {provider:?}: {stopped:?}"
            );
        }
        app.shutdown()?;
    }
    Ok(())
}
