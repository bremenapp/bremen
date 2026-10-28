//! Recovery through the runtime: what a blocked task keeps, and when it may
//! release the workspace.
use super::*;
use crate::supervisor::tests::{host, until, HostGuard, Project};
use crate::TaskState;
use std::time::{Duration, Instant};

/// Writes one line per run, then leaves a `sleep` in the workspace outside the
/// run's group, as a daemon would. Recovery asks before it releases.
const LEAVES_A_PROCESS: &str = "import subprocess
open('executions', 'a').write('started\\n')
p = subprocess.Popen(['/bin/sleep', '30'], start_new_session=True)
open('../survivor', 'w').write(str(p.pid))";

/// Kills the left-behind `sleep` on every exit path; the serial checks read
/// every process of the user.
struct Survivor(i32);
impl Drop for Survivor {
    fn drop(&mut self) {
        // SAFETY: kill takes no pointers; the pid is the sleep this test started.
        unsafe { libc::kill(self.0, libc::SIGKILL) };
    }
}

fn blocked() -> Result<(Project, Survivor)> {
    let p = stopped_without_report(LEAVES_A_PROCESS)?;
    let pid = std::fs::read_to_string(p.root.path().join("survivor"))?.parse()?;
    Ok((p, Survivor(pid)))
}

fn runtime(p: &Project) -> Result<TaskRuntime> {
    TaskRuntime::try_new(
        &p.store.path,
        RuntimeConfig {
            catalog: vec![],
            clients: vec![],
            policy: Policy {
                account_credits: Default::default(),
                revision: "fixture".into(),
                models: vec![],
            },
        },
    )
}

fn wait(view: &TaskController, ready: impl Fn(&Snapshot) -> bool) -> Result<Snapshot> {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let s = view.snapshot()?;
        if ready(&s) {
            return Ok(s);
        }
        ensure!(Instant::now() < deadline, "recovery did not settle: {s:?}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn recover(view: &mut TaskController) -> Result<()> {
    let s = view.snapshot()?;
    view.apply(Action::Recover {
        session: s.session,
        revision: s.revision,
        workflow_revision: s.workflow_revision,
        owner: s.recovery.context("missing recovery owner")?,
    })
}

fn asked(view: &TaskController) -> Result<Snapshot> {
    wait(view, |s| {
        s.pending
            .as_ref()
            .is_some_and(|p| p.kind == "recovery_cleanup")
    })
}

fn settled(view: &TaskController) -> Result<Snapshot> {
    wait(view, |s| !s.running)
}

fn respond(view: &mut TaskController, shown: &Snapshot, accept: bool) -> Result<()> {
    view.apply(Action::Respond {
        session: shown.session.clone(),
        revision: shown.revision,
        request_id: shown.pending.as_ref().context("no question shown")?.id,
        accept,
    })
}

fn message(view: &mut TaskController, id: &str, text: &str) -> Result<()> {
    let s = view.snapshot()?;
    view.apply(Action::Message {
        session: s.session,
        message_id: id.into(),
        text: text.into(),
        reply_to: None,
    })
}

fn run(view: &mut TaskController) -> Result<()> {
    let s = view.snapshot()?;
    view.apply(Action::Run {
        session: s.session,
        revision: s.revision,
        workflow_revision: s.workflow_revision,
    })
}

fn cancel(view: &mut TaskController) -> Result<()> {
    let s = view.snapshot()?;
    view.apply(Action::Cancel {
        session: s.session,
        revision: s.revision,
        workflow_revision: Some(s.workflow_revision),
        owner: s.recovery,
    })
}

#[test]
fn recovery_keeps_input_queued_until_an_explicit_run_and_never_replays_commands() -> Result<()> {
    let (p, _survivor) = blocked()?;
    let mut app = runtime(&p)?;
    let mut view = app.open_task(p.task.id)?;
    let blocked = view.snapshot()?;
    let owner = blocked.recovery;
    assert!(owner.is_some() && !blocked.can_run);
    message(&mut view, "while-blocked", "Inspect the existing result")?;
    assert!(!view.snapshot()?.running);
    assert!(run(&mut view).is_err());

    recover(&mut view)?;
    let first = asked(&view)?;
    assert!(first.recovering);
    let detail = &first.pending.as_ref().unwrap().detail;
    assert_eq!(detail["owner"], serde_json::to_value(owner)?);
    assert!(detail["targets"][0]["command"]
        .as_str()
        .is_some_and(|c| c.contains("sleep (PID ")));
    respond(&mut view, &first, false)?;
    settled(&view)?;
    assert_eq!(view.snapshot()?.recovery, owner);

    recover(&mut view)?;
    let next = asked(&view)?;
    assert_ne!(
        first.pending.as_ref().unwrap().id,
        next.pending.as_ref().unwrap().id
    );
    assert!(respond(&mut view, &first, true).is_err());
    message(&mut view, "while-recovering", "Keep the files")?;
    let next = view.snapshot()?;
    respond(&mut view, &next, true)?;
    let done = settled(&view)?;
    assert!(done.recovery.is_none() && done.can_run);
    // Releasing runs nothing: the input waits for an explicit run.
    assert_eq!(done.pending_messages, 2);
    assert_eq!(p.store.report(p.task.id)?.attempts.len(), 1);
    assert_eq!(
        std::fs::read_to_string(p.task.workspace.join("executions"))?,
        "started\n"
    );
    let stop = p
        .store
        .attempt(p.attempt.id)?
        .stop
        .context("no stop evidence")?;
    assert!(stop.confirmed());
    app.shutdown()?;
    Ok(())
}

#[test]
fn recovery_cancel_and_close_preserve_the_lease_and_new_messages() -> Result<()> {
    for close in [false, true] {
        let (p, _survivor) = blocked()?;
        let mut app = runtime(&p)?;
        let mut view = app.open_task(p.task.id)?;
        recover(&mut view)?;
        let old = asked(&view)?;
        message(&mut view, "new-intent", "Continue after cleanup")?;
        if close {
            app.close_task(p.task.id)?;
        } else {
            cancel(&mut view)?;
            settled(&view)?;
            assert!(respond(&mut view, &old, true).is_err());
        }
        drop(view);
        let mut fresh = app.open_task(p.task.id)?;
        let reopened = fresh.snapshot()?;
        assert!(
            reopened.recovery.is_some() && !reopened.can_run,
            "close={close}"
        );
        assert_eq!(reopened.pending_messages, 1);
        assert!(respond(&mut fresh, &old, true).is_err());
        recover(&mut fresh)?;
        let prompt = asked(&fresh)?;
        respond(&mut fresh, &prompt, true)?;
        let done = settled(&fresh)?;
        assert!(done.recovery.is_none());
        assert_eq!(done.pending_messages, 1);
        assert_eq!(p.store.report(p.task.id)?.attempts.len(), 1);
        app.shutdown()?;
    }
    Ok(())
}

#[test]
fn recovery_rejects_a_live_supervisor_and_stale_owner_or_workflow() -> Result<()> {
    // A supervisor that still holds its claim is a live owner, not a leftover.
    let mut p = admitted()?;
    let live = crate::supervisor::RunningProcess::spawn(
        &mut p.store,
        p.attempt.id,
        crate::supervisor::tests::command("import time; time.sleep(30)"),
    )?;
    let mut app = runtime(&p)?;
    let mut view = app.open_task(p.task.id)?;
    recover(&mut view)?;
    let refused = settled(&view)?;
    assert!(refused.pending.is_none());
    assert!(refused.recovery.is_some());
    assert!(p.store.attempt(p.attempt.id)?.ended_ms.is_none());
    drop(live);
    app.shutdown()?;

    let (p, _survivor) = blocked()?;
    let mut app = runtime(&p)?;
    let mut view = app.open_task(p.task.id)?;
    let s = view.snapshot()?;
    for (owner, workflow_revision) in [
        (
            ProcessOwner::Attempt {
                attempt_id: 999_999,
            },
            s.workflow_revision,
        ),
        (s.recovery.unwrap(), s.workflow_revision + 1),
    ] {
        assert!(view
            .apply(Action::Recover {
                session: s.session.clone(),
                revision: s.revision,
                workflow_revision,
                owner,
            })
            .is_err());
    }
    // Another recovery wins; a receipt still on screen cannot apply to later work.
    let mut other_app = runtime(&p)?;
    let mut other = other_app.open_task(p.task.id)?;
    recover(&mut view)?;
    let prompt = asked(&view)?;
    recover(&mut other)?;
    let winner = asked(&other)?;
    respond(&mut other, &winner, true)?;
    assert!(settled(&other)?.recovery.is_none());
    respond(&mut view, &prompt, true)?;
    let lost = settled(&view)?;
    assert!(lost.status.unwrap().contains("target changed"));
    assert_eq!(p.store.report(p.task.id)?.attempts.len(), 1);
    other_app.shutdown()?;
    app.shutdown()?;
    Ok(())
}

#[test]
fn missing_process_or_failed_release_cannot_unlock_the_workspace() -> Result<()> {
    for failure in ["missing-process", "failed-release"] {
        let (p, _survivor) = blocked()?;
        if failure == "missing-process" {
            p.store.db.execute("DELETE FROM processes", [])?;
        } else {
            p.store.db.execute_batch("CREATE TRIGGER prevent_release BEFORE DELETE ON leases BEGIN SELECT RAISE(ABORT,'release unavailable'); END;")?;
        }
        let mut app = runtime(&p)?;
        let mut view = app.open_task(p.task.id)?;
        recover(&mut view)?;
        if failure == "failed-release" {
            let prompt = asked(&view)?;
            respond(&mut view, &prompt, true)?;
        }
        let stopped = settled(&view)?;
        assert!(stopped.recovery.is_some(), "{failure}");
        assert!(stopped.pending.is_none());
        assert!(!stopped.can_run);
        assert_eq!(p.store.task(p.task.id)?.state, TaskState::Blocked);
        assert!(!p
            .store
            .attempt(p.attempt.id)?
            .stop
            .is_some_and(|s| s.confirmed()));
        app.shutdown()?;
    }
    Ok(())
}

#[test]
fn application_recovery_survives_view_detach_and_shutdown_keeps_unconfirmed_input() -> Result<()> {
    for shutdown in [false, true] {
        let (p, _survivor) = blocked()?;
        let mut app = runtime(&p)?;
        let mut view = app.open_task(p.task.id)?;
        let owner = view.snapshot()?.recovery;
        message(&mut view, "recovery-queued", "Continue after confirmation")?;
        recover(&mut view)?;
        let old = asked(&view)?;
        drop(view);
        // Every view shares the one recovery worker and its question.
        let mut view = app.open_task(p.task.id)?;
        let current = view.snapshot()?;
        assert!(current.recovering);
        assert_eq!(
            old.pending.as_ref().unwrap().id,
            current.pending.as_ref().unwrap().id
        );
        assert_eq!(old.revision, current.revision);
        assert!(respond(&mut view, &old, true).is_err());
        if shutdown {
            app.shutdown()?;
            let closed = view.snapshot()?;
            assert!(!closed.running && !closed.can_run);
            assert_eq!(closed.recovery, owner);
            assert!(respond(&mut view, &current, true).is_err());
            assert!(message(&mut view, "after-shutdown", "Start again").is_err());
            assert!(app.open_task(p.task.id).is_err());
        } else {
            // A second view open at the same time sees the same question, and
            // only one answer applies.
            let mut other = app.open_task(p.task.id)?;
            let duplicate = other.snapshot()?;
            assert_eq!(
                current.pending.as_ref().unwrap().id,
                duplicate.pending.as_ref().unwrap().id
            );
            assert!(run(&mut other).is_err());
            respond(&mut view, &current, true)?;
            assert!(respond(&mut other, &duplicate, true).is_err());
            let done = settled(&view)?;
            assert!(done.recovery.is_none() && done.can_run);
            app.shutdown()?;
        }
        assert_eq!(view.snapshot()?.pending_messages, 1);
        assert_eq!(p.store.report(p.task.id)?.attempts.len(), 1);
    }
    Ok(())
}

#[test]
fn killed_runtime_restores_the_task_without_replaying_its_command() -> Result<()> {
    // The host dies with its run still writing, bypassing shutdown and Drop.
    let mut p = admitted()?;
    let mut crashed = HostGuard(host(&p, "running"));
    let writes = p.task.workspace.join("writes");
    until(|| p.root.path().join("host-ready").exists() && writes.exists());
    crashed.0.kill()?;
    crashed.0.wait()?;
    p.store = Store::open(&p.store.path)?;

    let mut app = runtime(&p)?;
    let mut view = app.open_task(p.task.id)?;
    let s = view.snapshot()?;
    assert_eq!(
        s.recovery,
        Some(ProcessOwner::Attempt {
            attempt_id: p.attempt.id
        })
    );
    assert!(!s.running && !s.can_run && s.pending.is_none());
    assert!(run(&mut view).is_err());
    message(&mut view, "after-crash", "Inspect the preserved result")?;
    recover(&mut view)?;
    // Recovery stops the orphaned group; with nothing else left in the
    // workspace it releases without asking.
    let done = settled(&view)?;
    assert!(done.recovery.is_none() && done.can_run, "{done:?}");
    let before = std::fs::read(&writes)?;
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(before, std::fs::read(&writes)?);
    assert_eq!(done.pending_messages, 1);
    // An unexpected host death is a failed run, not a saved user cancel.
    let attempt = p.store.attempt(p.attempt.id)?;
    assert_eq!(attempt.outcome, Some(crate::Outcome::Failed));
    assert!(attempt.stop.is_some_and(|s| s.confirmed()));
    assert_eq!(p.store.report(p.task.id)?.attempts.len(), 1);
    app.shutdown()?;
    Ok(())
}

#[test]
fn stop_after_a_crash_cleans_up_the_owned_run_without_replaying_input() -> Result<()> {
    for queued in [false, true] {
        let mut p = admitted()?;
        let mut crashed = HostGuard(host(&p, "running"));
        let writes = p.task.workspace.join("writes");
        until(|| p.root.path().join("host-ready").exists() && writes.exists());
        crashed.0.kill()?;
        crashed.0.wait()?;
        p.store = Store::open(&p.store.path)?;
        let mut app = runtime(&p)?;
        let mut view = app.open_task(p.task.id)?;
        if queued {
            message(&mut view, "after-crash", "Do not run this after Stop")?;
        }
        let before = view.snapshot()?;
        assert!(!before.running && before.recovery.is_some() && before.can_cancel);
        for (revision, owner) in [
            (before.workflow_revision + 1, before.recovery),
            (
                before.workflow_revision,
                Some(ProcessOwner::Attempt {
                    attempt_id: p.attempt.id + 1,
                }),
            ),
            (before.workflow_revision, None),
        ] {
            assert!(view
                .apply(Action::Cancel {
                    session: before.session.clone(),
                    revision: before.revision,
                    workflow_revision: Some(revision),
                    owner,
                })
                .is_err());
            assert_eq!(view.snapshot()?.pending_messages, before.pending_messages);
            assert_eq!(view.snapshot()?.recovery, before.recovery);
        }
        cancel(&mut view)?;
        let done = settled(&view)?;
        assert!(done.recovery.is_none() && !done.can_cancel, "{done:?}");
        assert_eq!(done.pending_messages, 0);
        let saved = std::fs::read(&writes)?;
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(saved, std::fs::read(&writes)?);
        let attempt = p.store.attempt(p.attempt.id)?;
        assert_eq!(attempt.outcome, Some(crate::Outcome::Cancelled));
        assert!(attempt.stop.is_some_and(|stop| stop.confirmed()));
        assert_eq!(p.store.report(p.task.id)?.attempts.len(), 1);
        app.shutdown()?;
    }
    Ok(())
}
