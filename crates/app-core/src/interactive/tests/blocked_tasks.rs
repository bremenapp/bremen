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
    runtime_at(&p.store)
}

fn runtime_at(store: &Store) -> Result<TaskRuntime> {
    TaskRuntime::try_new(
        &store.path,
        RuntimeConfig {
            catalog: vec![],
            clients: vec![],
            policy: Policy {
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
        to_attempt: None,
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

/// Whether a process with this PID exists.
fn alive(pid: i32) -> bool {
    // SAFETY: kill takes no pointers; signal 0 only checks that the PID exists.
    unsafe { libc::kill(pid, 0) == 0 }
}

/// The stop notes and problems the conversation view shows for the task.
fn shown_notes(store: &Store, task_id: i64) -> Result<Vec<String>> {
    use crate::thread::{Block, Item};
    let page = Store::open(&store.path)?.thread_open(task_id, 100)?;
    let mut notes = Vec::new();
    for item in page.items {
        let blocks = match item.value {
            Item::Lead { lead } => lead.blocks,
            Item::Branch { branch } => branch.blocks,
            Item::Problem { text, .. } => {
                notes.push(text);
                continue;
            }
            _ => continue,
        };
        notes.extend(blocks.into_iter().filter_map(|b| match b {
            Block::Error { text, .. } | Block::Status { text, .. } => Some(text),
            _ => None,
        }));
    }
    Ok(notes)
}

/// Kills a process group the dead host left, on every exit path; the group's
/// forked children share its ID.
struct Group(i32);
impl Drop for Group {
    fn drop(&mut self) {
        // SAFETY: killpg takes no pointers; the ID is the group this test started.
        unsafe { libc::killpg(self.0, libc::SIGKILL) };
    }
}

/// A run whose app host died, once `ready` holds, leaving its CLI group
/// running, and the group's leader.
fn crashed(stage: &str, ready: impl Fn(&Project) -> bool) -> Result<(Project, Group)> {
    let p = admitted()?;
    let mut previous = HostGuard(host(&p, stage));
    until(|| p.root.path().join("host-ready").exists() && ready(&p));
    let leader = p
        .store
        .process(p.attempt.id)?
        .and_then(|record| record.leader)
        .context("the run registered its group")?
        .pid;
    let leader = Group(leader);
    previous.0.kill()?;
    previous.0.wait()?;
    assert!(alive(leader.0), "the group outlives the app");
    Ok((p, leader))
}

fn launch(store: &Store) -> Result<()> {
    let mut app = runtime_at(store)?;
    app.stop_left_running()?;
    app.finish_left_running();
    app.shutdown()
}

#[test]
fn app_launch_stops_a_group_the_previous_run_left_and_releases_a_clean_workspace() -> Result<()> {
    let (p, leader) = crashed("idle", |_| true)?;
    launch(&p.store)?;
    until(|| !alive(leader.0));
    let stop = p.store.attempt(p.attempt.id)?.stop.context("stop saved")?;
    assert!(stop.confirmed(), "the scan found nothing left: {stop:?}");
    assert_eq!(recovery::owner(&p.store, p.task.id)?, None);
    let notes = shown_notes(&p.store, p.task.id)?;
    assert_eq!(notes.len(), 1, "one note for one stop: {notes:?}");
    assert!(notes[0].contains("found nothing else using the workspace"));

    // A later launch finds nothing left and adds no note.
    launch(&p.store)?;
    assert_eq!(shown_notes(&p.store, p.task.id)?, notes);
    Ok(())
}

#[test]
fn app_launch_keeps_the_workspace_while_the_run_left_a_process_in_it() -> Result<()> {
    let survivor = |p: &Project| {
        std::fs::read_to_string(p.root.path().join("survivor"))
            .ok()
            .and_then(|pid| pid.parse().ok())
    };
    let (p, leader) = crashed("leaves", |p| survivor(p).is_some())?;
    let _survivor = Survivor(survivor(&p).context("the run left a process")?);
    launch(&p.store)?;
    until(|| !alive(leader.0));
    assert!(
        alive(_survivor.0),
        "a process outside the group is not signalled"
    );
    let stop = p.store.attempt(p.attempt.id)?.stop.context("stop saved")?;
    assert!(stop.owned_processes_stopped && !stop.confirmed());
    assert!(recovery::owner(&p.store, p.task.id)?.is_some());
    let notes = shown_notes(&p.store, p.task.id)?;
    assert_eq!(notes.len(), 1, "one note for one stop: {notes:?}");
    assert!(notes[0].contains("Confirm that file writes stopped"));
    Ok(())
}

#[test]
fn app_launch_never_signals_a_process_whose_identity_changed() -> Result<()> {
    use std::os::unix::process::CommandExt;
    let mut p = Project::new();
    let mut unrelated = HostGuard(
        std::process::Command::new("/bin/sleep")
            .arg("30")
            .process_group(0)
            .spawn()?,
    );
    // The saved record names this PID with another start time, as after reuse.
    let mut stale = crate::supervisor::tests::identity(unrelated.0.id() as i32);
    stale.started_seconds -= 1;
    let mut record = p.store.prepare_process(p.attempt.id)?;
    record.leader = Some(stale.clone());
    record.members = vec![stale];
    record.phase = crate::ProcessPhase::Running;
    p.store.save_process(&record)?;

    launch(&p.store)?;
    assert!(
        unrelated.0.try_wait()?.is_none(),
        "the unrelated process lives"
    );
    assert_eq!(p.store.task(p.task.id)?.state, TaskState::Blocked);
    assert!(recovery::owner(&p.store, p.task.id)?.is_some());
    assert!(shown_notes(&p.store, p.task.id)?.is_empty());
    Ok(())
}

#[test]
fn app_launch_stops_a_command_group_the_previous_run_left_and_releases_a_clean_workspace(
) -> Result<()> {
    // A previous app run started the user's check command, then died with the
    // command's group still running and writing in the workspace.
    let root = tempfile::tempdir()?;
    let workspace = root.path().join("workspace");
    std::fs::create_dir(&workspace)?;
    let mut store = Store::open(&root.path().join("tasks.sqlite"))?;
    let task = store.create_task("run the user's check", &workspace)?;
    let ready = root.path().join("host-ready");
    let mut previous = HostGuard(crate::commands::tests::command_host(
        &store.path,
        task.id,
        &ready,
    ));
    until(|| ready.exists());
    let command_id: i64 = std::fs::read_to_string(&ready)?.parse()?;
    let leader = store
        .command(command_id)?
        .process
        .and_then(|record| record.leader)
        .context("the command registered its group")?
        .pid;
    let leader = Group(leader);
    previous.0.kill()?;
    previous.0.wait()?;
    assert!(alive(leader.0), "the group outlives the app");
    assert_eq!(
        recovery::owner(&store, task.id)?,
        Some(ProcessOwner::Command { command_id })
    );

    launch(&store)?;
    until(|| !alive(leader.0));
    let stop = store.command(command_id)?.stop.context("stop saved")?;
    assert!(stop.confirmed(), "the scan found nothing left: {stop:?}");
    assert_eq!(recovery::owner(&store, task.id)?, None);
    let notes = shown_notes(&store, task.id)?;
    assert_eq!(notes.len(), 1, "one note for one stop: {notes:?}");
    assert!(notes[0].contains("found nothing else using the workspace"));

    // A later launch finds nothing left and adds no note.
    launch(&store)?;
    assert_eq!(shown_notes(&store, task.id)?, notes);
    Ok(())
}
