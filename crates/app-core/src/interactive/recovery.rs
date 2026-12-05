//! Recovery is a separate worker: it never drains input or replays workflow steps.
//! It also runs once at launch for the groups a previous app run left.
use super::{
    cleanup, ensure, json, supervisor, thread, Arc, Context, InteractiveHost, Path, ProcessOwner,
    Result, Shared, StopEvidence, Store, TaskController,
};
use crate::supervisor::survivors;
use std::sync::atomic::{AtomicBool, Ordering};

/// The next execution to confirm stopped. Executions that ran together are
/// confirmed one at a time, newest first, so role calls go before the Lead.
pub(super) fn owner(store: &Store, task_id: i64) -> Result<Option<ProcessOwner>> {
    Ok(store
        .db
        .query_row(
            "SELECT MAX(attempt_id) FROM lease_holders WHERE task_id=?1",
            [task_id],
            |row| row.get::<_, Option<i64>>(0),
        )?
        .map(|attempt_id| ProcessOwner { attempt_id }))
}

/// Tasks that still have an execution owner.
pub(super) fn owned_tasks(store: &Store) -> Result<Vec<i64>> {
    let mut query = store
        .db
        .prepare("SELECT DISTINCT task_id FROM lease_holders ORDER BY 1")?;
    let tasks = query
        .query_map([], |row| row.get(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(tasks)
}

/// Run `stop_left_by_restart` for each task until `cancel` is set.
pub(super) fn stop_left_running(path: &Path, tasks: &[i64], cancel: &AtomicBool) -> Result<()> {
    let mut store = Store::open(path)?;
    for &task_id in tasks {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        if let Err(error) = stop_left_by_restart(&mut store, task_id) {
            crate::diagnostic!(
                "process",
                "task {task_id}: could not stop a group left by the previous app run: {error:#}"
            );
        }
    }
    Ok(())
}

fn stop_left_by_restart(store: &mut Store, task_id: i64) -> Result<()> {
    // When the crash happened, as near as Bremen knows: the last thing saved
    // before this launch touched the task.
    let crashed_ms: i64 = store.db.query_row(
        "SELECT coalesce(max(at_ms),0) FROM events WHERE task_id=?1",
        [task_id],
        |r| r.get(0),
    )?;
    // owner() names one execution at a time, so stop every group that ran
    // together first; a survivor of one must not leave the others running.
    let mut targets = Vec::new();
    for attempt in crate::store::holders(&store.db, task_id)? {
        if store
            .process(attempt.id)?
            .is_some_and(|p| p.phase.is_live())
        {
            targets.push(ProcessOwner {
                attempt_id: attempt.id,
            });
        }
    }
    let Some(&ProcessOwner { attempt_id: first }) = targets.first() else {
        return Ok(());
    };
    for &target in &targets {
        let proof = reconcile(store, target, Evidence::GroupOnly)?;
        ensure!(
            proof.owned_processes_stopped,
            "Could not confirm termination of the owned processes"
        );
    }
    // Release newest first, as the user's recovery does, never following an
    // owner this pass did not stop.
    let released = loop {
        let Some(target) = owner(store, task_id)? else {
            break true;
        };
        if !targets.contains(&target) {
            break false;
        }
        let same = |store: &Store| {
            ensure!(
                owner(store, task_id)? == Some(target),
                "The termination confirmation target changed"
            );
            Ok(())
        };
        if let Stopped::Survivors(_) = stop_and_scan(store, task_id, target, same)? {
            break false;
        }
    };
    if released {
        let ids: Vec<i64> = targets.iter().map(|t| t.attempt_id).collect();
        store.stop_after_crash(task_id, crashed_ms, &ids)?;
    }
    // The note joins the first attempt's chapter, beside the stop it explains.
    crate::store::audit(
        &store.db,
        task_id,
        Some(first),
        "restart_stopped",
        &json!({ "released": released }),
    )?;
    // A run the crash cut off may have committed without a later import.
    store.try_import_task_objects(task_id);
    Ok(())
}

/// What a stopped group left behind in the workspace.
enum Stopped {
    Released,
    Survivors(Vec<survivors::Survivor>),
}

/// Stop the owner's group, then release the workspace when a scan finds
/// nothing the run started still using it. `recheck` runs before the scan.
fn stop_and_scan(
    store: &mut Store,
    task_id: i64,
    target: ProcessOwner,
    recheck: impl Fn(&Store) -> Result<()>,
) -> Result<Stopped> {
    // The persistent supervisor claim rejects another live owner before cleanup.
    // Positive evidence that exec never happened can release without a receipt.
    let proof = reconcile(store, target, Evidence::GroupOnly)?;
    if proof.confirmed() {
        return Ok(Stopped::Released);
    }
    ensure!(
        proof.owned_processes_stopped,
        "Could not confirm termination of the owned processes"
    );
    recheck(store)?;
    let ProcessOwner { attempt_id } = target;
    let started_ms = store.attempt(attempt_id)?.started_ms;
    // Anything the run left behind started after it did. A process that kept
    // its working directory or a file in the workspace could still write there.
    let workspace = store.task(task_id)?.workspace;
    match survivors::scan(&workspace, started_ms)? {
        survivors::Scan::Clear(detail) => {
            let proof = reconcile(store, target, Evidence::Scanned(detail))?;
            ensure!(
                proof.confirmed(),
                "Could not confirm that file writes have stopped"
            );
            Ok(Stopped::Released)
        }
        survivors::Scan::Found(found) => Ok(Stopped::Survivors(found)),
    }
}

fn check(store: &Store, task_id: i64, revision: i64, expected: ProcessOwner) -> Result<()> {
    ensure!(
        owner(store, task_id)? == Some(expected),
        "The termination confirmation target changed"
    );
    ensure!(
        store
            .workflow(task_id)?
            .context("The task execution record was not found")?
            .revision
            == revision,
        "The task execution record changed. Reload it."
    );
    Ok(())
}

/// What stands behind a release beyond the stopped process group.
enum Evidence {
    /// Only the group stop; the workspace stays owned.
    GroupOnly,
    /// A scan right after the group stop found nothing left using the workspace.
    Scanned(String),
    /// The user said the work stopped.
    UserConfirmed,
}

fn reconcile(store: &mut Store, target: ProcessOwner, evidence: Evidence) -> Result<StopEvidence> {
    let (confirmed_by, detail) = match evidence {
        Evidence::GroupOnly => (None, "Owned local processes have been cleaned up. Provider tasks, queues, and external or detached work still require termination confirmation.".to_owned()),
        Evidence::Scanned(detail) => (Some(crate::StopConfirmer::Scan), detail),
        Evidence::UserConfirmed => (Some(crate::StopConfirmer::User), "The user confirmed that provider tasks and queues, and all external or detached file writes, have stopped".to_owned()),
    };
    let confirmed = confirmed_by.is_some();
    let ProcessOwner { attempt_id } = target;
    supervisor::recover(
        store,
        attempt_id,
        supervisor::ProviderStop {
            scope: crate::StopScope::AllWriters,
            attempt_id: Some(attempt_id),
            provider_finished: confirmed,
            external_writers_stopped: confirmed,
            detail,
            confirmed_by,
        },
    )
}

impl TaskController {
    pub(super) fn start_recovery(
        &mut self,
        revision: u64,
        workflow_revision: i64,
        target: ProcessOwner,
    ) -> Result<()> {
        let mut state = self.execution.shared.lock();
        ensure!(!state.closed, "The app runtime has shut down");
        ensure!(
            state.revision == revision,
            "The task state changed. Reload it."
        );
        ensure!(!state.running, "Already running");
        check(&self.store, self.task_id, workflow_revision, target)?;
        if let Some(worker) = self
            .execution
            .worker
            .lock()
            .expect("Runtime settings must not be used after a panicking update")
            .take()
        {
            let _ = worker.join();
        }
        state.running = true;
        state.recovering = true;
        state.cancelling = false;
        state.pending = None;
        state.answer = None;
        state.status = None;
        state.changed();
        let (path, task_id, shared) = (
            self.store.path.clone(),
            self.task_id,
            self.execution.shared.clone(),
        );
        let worker = thread::Builder::new().name("app-recovery".into()).spawn(move || {
            #[expect(clippy::disallowed_methods, reason = "Recovery workers must report their final state after a panic.")]
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                recover(&path, task_id, workflow_revision, target, shared.clone())
            }));
            let status = match result {
                Ok(Ok(true)) => "Termination confirmed. Send a follow-up or run the saved messages to resume.".into(),
                Ok(Ok(false)) => "Termination confirmation is incomplete. The workspace remains locked.".into(),
                Ok(Err(error)) => format!("Termination confirmation stopped: {error:#}"),
                Err(_) => "The termination confirmation worker stopped unexpectedly. Check termination again.".into(),
            };
            let mut state = shared.lock();
            state.running = false;
            state.recovering = false;
            state.cancelling = false;
            state.pending = None;
            state.answer = None;
            state.status = Some(status.into());
            state.changed();
            shared.ready.notify_all();
        });
        match worker {
            Ok(worker) => {
                *self
                    .execution
                    .worker
                    .lock()
                    .expect("Runtime settings must not be used after a panicking update") =
                    Some(worker)
            }
            Err(error) => {
                state.running = false;
                state.recovering = false;
                state.status = Some(error.to_string().into());
                state.changed();
                return Err(error.into());
            }
        }
        Ok(())
    }
}

/// Run as a task worker ends. A run that stopped without the provider's stop
/// report still owns the workspace; checking it here means a clean stop needs
/// no answer from the user, and a process left behind is asked about once.
pub(super) fn after_run(path: &Path, task_id: i64, shared: Arc<Shared>) -> Result<bool> {
    let store = Store::open(path)?;
    let Some(target) = owner(&store, task_id)? else {
        return Ok(true);
    };
    let revision = store
        .workflow(task_id)?
        .context("The task execution record was not found")?
        .revision;
    drop(store);
    recover(path, task_id, revision, target, shared)
}

fn recover(
    path: &Path,
    task_id: i64,
    revision: i64,
    target: ProcessOwner,
    shared: Arc<Shared>,
) -> Result<bool> {
    let mut target = target;
    // Capture the executions that ran together before cleanup, so a newly
    // admitted, unrelated owner is never followed.
    let together: Vec<ProcessOwner> = crate::store::holders(&Store::open(path)?.db, task_id)?
        .iter()
        .map(|a| ProcessOwner { attempt_id: a.id })
        .collect();
    loop {
        let store = Store::open(path)?;
        check(&store, task_id, revision, target)?;
        drop(store);
        if !recover_owner(path, task_id, revision, target, shared.clone())? {
            return Ok(false);
        }
        let state = shared.lock();
        let store = Store::open(path)?;
        let Some(next) = owner(&store, task_id)? else {
            return Ok(true);
        };
        if state.closed || state.cancelling {
            return Ok(false);
        }
        ensure!(
            together.contains(&next),
            "The termination confirmation target changed"
        );
        check(&store, task_id, revision, next)?;
        target = next;
    }
}

fn recover_owner(
    path: &Path,
    task_id: i64,
    revision: i64,
    target: ProcessOwner,
    shared: Arc<Shared>,
) -> Result<bool> {
    let mut store = Store::open(path)?;
    check(&store, task_id, revision, target)?;
    let recheck = |store: &Store| check(store, task_id, revision, target);
    let found = match stop_and_scan(&mut store, task_id, target, recheck)? {
        Stopped::Released => return Ok(true),
        Stopped::Survivors(found) => found,
    };
    let ProcessOwner { attempt_id } = target;
    let attempt = store.attempt(attempt_id)?;
    let execution = json!({"provider": attempt.assignment.model.provider, "model": attempt.assignment.model.model, "role": attempt.assignment.role, "started_ms": attempt.started_ms, "outcome": attempt.outcome, "stop": attempt.stop});
    let host = InteractiveHost {
        shared: shared.clone(),
        input_request: None,
    };
    let mut detail = cleanup::survivors(&found);
    detail.as_object_mut().expect("The display detail was constructed as a JSON object").extend(json!({"owner": target, "workspace": store.task(task_id)?.workspace, "execution": execution}).as_object().expect("The display detail was constructed as a JSON object").clone());
    if !host.ask("recovery_cleanup", detail)? {
        return Ok(false);
    }
    // Serialize accepting the receipt with Cancel/close, then verify the same
    // durable owner and acquire fresh physical evidence before releasing it.
    let state = shared.lock();
    if state.closed || state.cancelling {
        return Ok(false);
    }
    check(&store, task_id, revision, target)?;
    let proof = reconcile(&mut store, target, Evidence::UserConfirmed)?;
    ensure!(
        proof.confirmed(),
        "Could not confirm that file writes have stopped"
    );
    Ok(true)
}
