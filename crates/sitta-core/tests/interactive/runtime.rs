use super::*;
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
                commands: vec![detached_check()],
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
    let mut view = app.open_task(p.task.id)?;
    let cleanup = wait(&view, &p, |s| {
        s.pending
            .as_ref()
            .is_some_and(|p| p.kind == "command_cleanup")
    })?;
    assert_eq!(p.store.commands(p.task.id)?.len(), 1);
    respond(&mut view, &mut p, &cleanup, true)?;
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
fn shutdown_stops_multiple_tasks_and_owned_writers_before_returning() -> Result<()> {
    let (mut p, models, first) = fixture()?;
    let other_workspace = p.root.path().join("other-workspace");
    fs::create_dir(&other_workspace)?;
    let other_task = p
        .store
        .create_task("Independent command", &other_workspace)?;
    let team = p.store.workflow(p.task.id)?.unwrap().team;
    p.store.select_task_team(other_task.id, team.id)?;
    p.store.start_workflow(other_task.id, first.clone())?;
    let command = CommandRequest {
        program: "/usr/bin/nohup".into(),
        args: vec!["/usr/bin/python3".into(), "-c".into(), "import time; open('started','w').close(); time.sleep(2); open('late-write','w').close(); time.sleep(30)".into()],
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
    app.shutdown()?;
    assert!(!first_view.snapshot()?.running);
    assert!(!second_view.snapshot()?.running);
    assert!(p.store.commands(p.task.id)?.is_empty());
    let commands = p.store.commands(other_task.id)?;
    assert_eq!(commands.len(), 1);
    let stop = commands[0].stop.as_ref().unwrap();
    assert!(stop.owned_processes_stopped);
    assert!(!stop.confirmed());
    assert!(second_view.snapshot()?.recovery.is_some());
    std::thread::sleep(Duration::from_millis(2200));
    assert!(!other_workspace.join("late-write").exists());
    Ok(())
}
