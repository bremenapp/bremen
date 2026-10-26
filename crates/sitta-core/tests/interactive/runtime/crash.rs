use super::*;
 use std::path::PathBuf;
 use std::process::{Child, Stdio};

fn until(mut ready: impl FnMut() -> bool) -> Result<()> {
    // Only stops a hung test; parallel checks on a loaded Mac take far longer.
    let deadline = Instant::now() + Duration::from_secs(60);
    while !ready() {
        ensure!(
            Instant::now() < deadline,
            "runtime crash fixture did not settle"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    Ok(())
}

// Run the actual application runtime in a disposable process. Killing this
// process bypasses both TaskRuntime::shutdown and Drop.
#[test]
#[ignore = "subprocess fixture launched by the runtime crash test"]
fn crash_host() -> Result<()> {
    let Some(root) = std::env::var_os("SITTA_RUNTIME_CRASH_ROOT") else {
        return Ok(());
    };
    let root = PathBuf::from(root);
    let input: serde_json::Value = serde_json::from_slice(&fs::read(root.join("runtime.json"))?)?;
    let tasks: [i64; 2] = serde_json::from_value(input["tasks"].clone())?;
    let config = serde_json::from_value(input["config"].clone())?;
    let mut app = TaskRuntime::try_new(&root.join("tasks.sqlite"), config)?;
    let mut views = [app.open_task(tasks[0])?, app.open_task(tasks[1])?];
    let mut prompts = Vec::new();
    for view in &mut views {
        let s = view.snapshot()?;
        view.apply(Action::Run {
            session: s.session,
            revision: s.revision,
            workflow_revision: s.workflow_revision,
        })?;
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let s = view.snapshot()?;
            if codex_approval(&s) {
                prompts.push(s);
                break;
            }
            ensure!(Instant::now() < deadline, "missing command approval: {s:?}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    let s = &prompts[1];
    views[1].apply(Action::Respond {
        session: s.session.clone(),
        revision: s.revision,
        request_id: s.pending.as_ref().unwrap().id,
        accept: true,
    })?;
    until(|| root.join("other-workspace/writes").exists())?;
    fs::write(root.join("ready.pending"), serde_json::to_vec(&prompts[0])?)?;
    fs::rename(root.join("ready.pending"), root.join("ready"))?;
    loop {
        std::thread::park();
    }
}

struct Host {
    process: Child,
    db: PathBuf,
    writer_task: i64,
}
impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
        // Also clean up on an assertion failure after SIGKILL. This reviewed
        // fixture has no detached or remote writers.
        if let Ok(mut store) = Store::open(&self.db) {
            if let Ok(report) = store.report(self.writer_task) {
                for row in report.attempts {
                    let attempt = row.attempt;
                    if !attempt.stop.as_ref().is_some_and(StopEvidence::confirmed) {
                        let _ = sitta_core::supervisor::recover(
                            &mut store,
                            attempt.id,
                            sitta_core::supervisor::ProviderStop {
                                scope: sitta_core::StopScope::AllWriters,
                                attempt_id: Some(attempt.id),
                                provider_finished: true,
                                external_writers_stopped: true,
                                detail:
                                    "runtime crash fixture contains only its owned Python writer"
                                        .into(),
                            },
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn killed_runtime_restores_tasks_without_replaying_approval_or_command() -> Result<()> {
    let (mut p, models, first) = fixture()?;
    let workspace = p.root.path().join("other-workspace");
    fs::create_dir(&workspace)?;
    let crew = p.store.workflow(p.task.id)?.unwrap().crew;
    let second = p.store.create_task_with_saved_crew(
        "Survive application crash",
        &workspace,
        Some(crew.id),
    )?;
    p.store.start_workflow(second.id, first.clone())?;
    native_command_response(
        &p,
        &["/usr/bin/python3", "-c", "import time\nwith open('executions','a') as f: f.write('started\\n')\nwhile True:\n with open('writes','a') as f: f.write('x')\n time.sleep(0.02)"],
        completion(),
    )?;
    fs::write(
        p.root.path().join("runtime.json"),
        serde_json::to_vec(&json!({
            "tasks": [p.task.id, second.id],
            "config": RuntimeConfig { clients: models.clients.clone(), policy: models.policy.clone() },
        }))?,
    )?;
    let mut host = Host {
        process: Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "interactive::runtime::crash::crash_host",
                "--ignored",
                "--nocapture",
            ])
            .env("SITTA_RUNTIME_CRASH_ROOT", p.root.path())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()?,
        db: p.db.clone(),
        writer_task: second.id,
    };
    until(|| p.root.path().join("ready").exists())?;
    let old: serde_json::Value = serde_json::from_slice(&fs::read(p.root.path().join("ready"))?)?;
    host.process.kill()?;
    host.process.wait()?;
    p.reopen()?;
    let mut app = super::runtime(&p, &models)?;
    let mut first_view = app.open_task(p.task.id)?;
    let mut second_view = app.open_task(second.id)?;
    assert!(!first_view.snapshot()?.running && !second_view.snapshot()?.running);
    assert!(first_view.snapshot()?.pending.is_none());
    assert!(first_view
        .apply(Action::Respond {
            session: old["session"].as_str().unwrap().into(),
            revision: old["revision"].as_u64().unwrap(),
            request_id: old["pending"]["id"].as_u64().unwrap(),
            accept: true,
        })
        .is_err());
    assert!(p.store.commands(p.task.id)?.is_empty());
    assert!(!p.workspace.join("executions").exists());
    assert_eq!(p.store.report(p.task.id)?.attempts.len(), 1);
    assert_eq!(p.store.report(second.id)?.attempts.len(), 1);
    let s = second_view.snapshot()?;
    let owner = s.recovery.unwrap();
    assert!(!s.can_run && s.pending.is_none());
    assert!(run(&mut second_view, &mut p).is_err());
    send_message(
        &mut second_view,
        "after-crash",
        "Inspect the preserved result",
    )?;
    let s = second_view.snapshot()?;
    second_view.apply(Action::Recover {
        session: s.session,
        revision: s.revision,
        workflow_revision: s.workflow_revision,
        owner,
    })?;
    let receipt = wait(&second_view, &p, |s| {
        s.pending
            .as_ref()
            .is_some_and(|p| p.kind == "recovery_cleanup")
    })?;
    let attempt = p.store.report(second.id)?.attempts.remove(0).attempt;
    assert_eq!(
        owner,
        ProcessOwner::Attempt {
            attempt_id: attempt.id
        }
    );
    let bytes = fs::read(workspace.join("writes"))?;
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(bytes, fs::read(workspace.join("writes"))?);
    respond(&mut second_view, &mut p, &receipt, true)?;
    let stopped = wait(&second_view, &p, |s| !s.running)?;
    assert!(stopped.recovery.is_none());
    assert_eq!(stopped.pending_messages, 1);
    // An unexpected host death is a failed command, not a saved user cancel.
    // Cleanup makes it eligible for explicit work, but does not restart it.
    assert_eq!(p.store.task(second.id)?.state, TaskState::Waiting);
    let stopped = p.store.attempt(attempt.id)?;
    assert_eq!(stopped.outcome, Some(Outcome::Failed));
    assert!(stopped.stop.as_ref().unwrap().confirmed());
    assert_eq!(p.store.report(second.id)?.attempts.len(), 1);
    assert_eq!(
        fs::read_to_string(workspace.join("executions"))?,
        "started\n"
    );
    assert_eq!(p.store.agent_tools(second.id, 0, 10)?.len(), 1);
    complete_response(&p)?;
    run(&mut second_view, &mut p)?;
    wait(&second_view, &p, |s| !s.running)?;
    assert_eq!(p.store.task(second.id)?.state, TaskState::Completed);
    assert_eq!(p.store.report(second.id)?.attempts.len(), 2);
    assert_eq!(p.store.agent_tools(second.id, 0, 10)?.len(), 1);
    assert_eq!(
        fs::read_to_string(workspace.join("executions"))?,
        "started\n"
    );
    app.shutdown()?;
    Ok(())
}
