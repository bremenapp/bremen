use super::*;
use anyhow::Context;
use sitta_core::ProcessOwner;

fn recover(c: &mut TaskController) -> Result<()> {
    let s = c.snapshot()?;
    c.apply(Action::Recover {
        session: s.session,
        revision: s.revision,
        workflow_revision: s.workflow_revision,
        owner: s.recovery.context("missing recovery owner")?,
    })
}

fn recovery_prompt(c: &TaskController, p: &Project) -> Result<Snapshot> {
    wait(c, p, |s| {
        s.pending
            .as_ref()
            .is_some_and(|p| p.kind == "recovery_cleanup")
    })
}

fn native_cleanup() -> Result<(Project, Models, TaskController, Snapshot)> {
    let (mut p, models, _) = fixture()?;
    complete_response(&p)?;
    let path = p.root.path().join("codex/workflow.json");
    let mut payload: serde_json::Value = serde_json::from_slice(&fs::read(&path)?)?;
    payload["native_commands"] = json!([["/usr/bin/touch", "native-once"]]);
    fs::write(path, serde_json::to_vec(&payload)?)?;
    let mut c = controller(&p, &models)?;
    run(&mut c, &mut p)?;
    approve_codex_commands(&mut c, &mut p, 1)?;
    let prompt = wait(&c, &p, |s| {
        s.pending
            .as_ref()
            .is_some_and(|p| p.kind == "agent_cleanup")
    })?;
    Ok((p, models, c, prompt))
}

fn blocked_native() -> Result<(Project, Models, TaskController)> {
    let (p, models, mut c, prompt) = native_cleanup()?;
    c.apply(Action::Cancel {
        session: prompt.session,
        revision: prompt.revision,
    })?;
    let stopped = wait(&c, &p, |s| !s.running)?;
    assert!(stopped.recovery.is_some());
    assert!(!stopped.can_run);
    assert_eq!(p.store.task(p.task.id)?.state, TaskState::Blocked);
    Ok((p, models, c))
}

#[test]
fn recovery_keeps_input_queued_until_an_explicit_run_and_never_replays_commands() -> Result<()> {
    let (mut p, models, old) = blocked_native()?;
    drop(old);
    let mut c = controller(&p, &models)?;
    let snapshot = c.snapshot()?;
    let targets = &snapshot.recovery_detail.as_ref().unwrap()["targets"];
    assert!(targets[0]["command"]
        .as_str()
        .unwrap()
        .contains("native-once"));
    assert_eq!(
        targets[0]["working_directory"],
        p.workspace.canonicalize()?.to_string_lossy().as_ref()
    );
    let owner = snapshot.recovery;
    send_message(&mut c, "while-blocked", "Inspect the existing result")?;
    assert!(!c.snapshot()?.running);
    assert!(!c.snapshot()?.can_run);
    assert!(run(&mut c, &mut p).is_err());
    recover(&mut c)?;
    let first = recovery_prompt(&c, &p)?;
    assert!(first.recovering);
    assert_eq!(&first.pending.as_ref().unwrap().detail["targets"], targets);
    assert_eq!(
        first.pending.as_ref().unwrap().detail["owner"],
        serde_json::to_value(owner)?
    );
    respond(&mut c, &mut p, &first, false)?;
    wait(&c, &p, |s| !s.running)?;
    assert_eq!(c.snapshot()?.recovery, owner);
    recover(&mut c)?;
    let next = recovery_prompt(&c, &p)?;
    assert_ne!(
        first.pending.as_ref().unwrap().id,
        next.pending.as_ref().unwrap().id
    );
    assert!(respond(&mut c, &mut p, &first, true).is_err());
    send_message(&mut c, "while-recovering", "Keep the files")?;
    let next = c.snapshot()?;
    respond(&mut c, &mut p, &next, true)?;
    let done = wait(&c, &p, |s| !s.running)?;
    assert!(done.recovery.is_none());
    assert!(done.can_run);
    assert_eq!(done.pending_messages, 2);
    assert_eq!(p.store.task(p.task.id)?.state, TaskState::Interrupted);
    assert_eq!(p.store.report(p.task.id)?.attempts.len(), 1);
    let attempt = p.store.report(p.task.id)?.attempts[0].attempt.clone();
    assert_eq!(attempt.outcome, Some(Outcome::Cancelled));
    assert!(attempt.stop.unwrap().confirmed());
    complete_response(&p)?;
    run(&mut c, &mut p)?;
    wait(&c, &p, |s| !s.running)?;
    assert_eq!(p.store.task(p.task.id)?.state, TaskState::Completed);
    assert_eq!(p.store.agent_tools(p.task.id, 0, 100)?.len(), 1);
    assert_eq!(p.store.report(p.task.id)?.attempts.len(), 2);
    assert!(p
        .store
        .user_messages(p.task.id, 0, 10)?
        .iter()
        .all(|m| m.status == "applied"));
    Ok(())
}

#[test]
fn recovery_cancel_and_close_preserve_the_lease_and_new_messages() -> Result<()> {
    for close in [false, true] {
        let (mut p, models, mut c) = blocked_native()?;
        recover(&mut c)?;
        let old = recovery_prompt(&c, &p)?;
        send_message(&mut c, "new-intent", "Continue after cleanup")?;
        if close {
            drop(c);
        } else {
            let s = c.snapshot()?;
            c.apply(Action::Cancel {
                session: s.session,
                revision: s.revision,
            })?;
            wait(&c, &p, |s| !s.running)?;
            assert!(respond(&mut c, &mut p, &old, true).is_err());
            drop(c);
        }
        let mut fresh = controller(&p, &models)?;
        assert!(fresh.snapshot()?.recovery.is_some());
        assert_eq!(fresh.snapshot()?.pending_messages, 1);
        assert!(respond(&mut fresh, &mut p, &old, true).is_err());
        recover(&mut fresh)?;
        let prompt = recovery_prompt(&fresh, &p)?;
        respond(&mut fresh, &mut p, &prompt, true)?;
        let done = wait(&fresh, &p, |s| !s.running)?;
        assert_eq!(done.pending_messages, 1);
        assert_eq!(p.store.report(p.task.id)?.attempts.len(), 1);
    }
    Ok(())
}

#[test]
fn recovery_rejects_a_live_supervisor_and_stale_owner_or_workflow() -> Result<()> {
    let (mut p, models, mut live, cleanup) = native_cleanup()?;
    let mut second = controller(&p, &models)?;
    recover(&mut second)?;
    let stopped = wait(&second, &p, |s| !s.running)?;
    assert!(stopped.pending.is_none());
    assert!(stopped.recovery.is_some());
    assert!(live.snapshot()?.running);
    assert!(p.store.report(p.task.id)?.attempts[0]
        .attempt
        .ended_ms
        .is_none());
    live.apply(Action::Cancel {
        session: cleanup.session,
        revision: cleanup.revision,
    })?;
    wait(&live, &p, |s| !s.running)?;
    let s = second.snapshot()?;
    for (owner, workflow_revision) in [
        (
            ProcessOwner::Attempt { attempt_id: 999999 },
            s.workflow_revision,
        ),
        (s.recovery.unwrap(), s.workflow_revision + 1),
    ] {
        assert!(second
            .apply(Action::Recover {
                session: s.session.clone(),
                revision: s.revision,
                workflow_revision,
                owner
            })
            .is_err());
    }
    recover(&mut second)?;
    let prompt = recovery_prompt(&second, &p)?;
    // Another recovery wins; a still-visible receipt cannot apply to later work.
    recover(&mut live)?;
    let winner = recovery_prompt(&live, &p)?;
    respond(&mut live, &mut p, &winner, true)?;
    wait(&live, &p, |s| !s.running)?;
    respond(&mut second, &mut p, &prompt, true)?;
    let lost = wait(&second, &p, |s| !s.running)?;
    assert!(lost.status.unwrap().contains("target changed"));
    assert_eq!(p.store.report(p.task.id)?.attempts.len(), 1);
    Ok(())
}

#[test]
fn command_recovery_releases_cancelled_command_without_accepting_a_check() -> Result<()> {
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
    run(&mut c, &mut p)?;
    let permission = wait(&c, &p, |s| {
        s.pending
            .as_ref()
            .is_some_and(|p| p.kind == "command_permission")
    })?;
    respond(&mut c, &mut p, &permission, true)?;
    let cleanup = wait(&c, &p, |s| {
        s.pending
            .as_ref()
            .is_some_and(|p| p.kind == "command_cleanup")
    })?;
    c.apply(Action::Cancel {
        session: cleanup.session,
        revision: cleanup.revision,
    })?;
    let cleanup = c.snapshot()?;
    respond(&mut c, &mut p, &cleanup, false)?;
    wait(&c, &p, |s| !s.running)?;
    assert!(matches!(
        c.snapshot()?.recovery,
        Some(ProcessOwner::Command { .. })
    ));
    recover(&mut c)?;
    let prompt = recovery_prompt(&c, &p)?;
    respond(&mut c, &mut p, &prompt, true)?;
    let done = wait(&c, &p, |s| !s.running)?;
    assert!(done.recovery.is_none());
    assert!(!done.can_run);
    assert_eq!(p.store.task(p.task.id)?.state, TaskState::Interrupted);
    let commands = p.store.commands(p.task.id)?;
    assert_eq!(commands.len(), 1);
    assert_eq!(commands[0].outcome, Some(Outcome::Cancelled));
    assert!(commands[0].stop.as_ref().unwrap().confirmed());
    complete_response(&p)?;
    send_message(&mut c, "resume-command", "Inspect and finish")?;
    wait(&c, &p, |s| !s.running)?;
    assert_eq!(p.store.task(p.task.id)?.state, TaskState::Completed);
    assert_eq!(p.store.commands(p.task.id)?.len(), 1);
    Ok(())
}

#[test]
fn missing_process_or_failed_release_cannot_unlock_the_workspace() -> Result<()> {
    for failure in ["missing-process", "failed-release"] {
        let (mut p, _, mut c) = blocked_native()?;
        let db = rusqlite::Connection::open(&p.db)?;
        if failure == "missing-process" {
            db.execute("DELETE FROM processes", [])?;
        } else {
            db.execute_batch("CREATE TRIGGER prevent_release BEFORE DELETE ON leases BEGIN SELECT RAISE(ABORT,'release unavailable'); END;")?;
        }
        recover(&mut c)?;
        if failure == "failed-release" {
            let prompt = recovery_prompt(&c, &p)?;
            respond(&mut c, &mut p, &prompt, true)?;
        }
        let stopped = wait(&c, &p, |s| !s.running)?;
        assert!(stopped.recovery.is_some());
        assert!(stopped.pending.is_none());
        assert!(!stopped.can_run);
        assert_eq!(p.store.task(p.task.id)?.state, TaskState::Blocked);
        assert!(!p.store.report(p.task.id)?.attempts[0]
            .attempt
            .stop
            .as_ref()
            .unwrap()
            .confirmed());
    }
    Ok(())
}

#[test]
fn application_recovery_survives_view_detach_and_shutdown_keeps_unconfirmed_input() -> Result<()> {
    for shutdown in [false, true] {
        let (mut p, models, old) = blocked_native()?;
        drop(old);
        let mut app = sitta_core::interactive::TaskRuntime::new(
            &p.db,
            RuntimeConfig {
                clients: models.clients.clone(),
                policy: models.policy.clone(),
            },
        )?;
        let mut view = app.open_task(p.task.id)?;
        let owner = view.snapshot()?.recovery;
        send_message(&mut view, "recovery-queued", "Continue after confirmation")?;
        recover(&mut view)?;
        let old = recovery_prompt(&view, &p)?;
        drop(view);
        let mut view = app.open_task(p.task.id)?;
        let current = view.snapshot()?;
        assert!(current.recovering);
        assert_eq!(
            old.pending.as_ref().unwrap().id,
            current.pending.as_ref().unwrap().id
        );
        assert_eq!(old.revision, current.revision);
        assert!(respond(&mut view, &mut p, &old, true).is_err());
        if shutdown {
            app.shutdown()?;
            let closed = view.snapshot()?;
            assert!(!closed.running && !closed.can_run);
            assert_eq!(closed.recovery, owner);
            assert!(respond(&mut view, &mut p, &current, true).is_err());
        } else {
            respond(&mut view, &mut p, &current, true)?;
            let done = wait(&view, &p, |s| !s.running)?;
            assert!(done.recovery.is_none());
            assert!(done.can_run);
        }
        assert_eq!(view.snapshot()?.pending_messages, 1);
        assert_eq!(p.store.report(p.task.id)?.attempts.len(), 1);
        assert_eq!(p.store.agent_tools(p.task.id, 0, 100)?.len(), 1);
    }
    Ok(())
}
