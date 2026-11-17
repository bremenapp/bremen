//! Recovery is a separate worker: it never drains input or replays workflow steps.
use super::{
    cleanup, commands, ensure, json, supervisor, thread, Arc, CommandStop, Context,
    InteractiveHost, Path, ProcessOwner, Result, Shared, StopEvidence, Store, TaskController,
};
use crate::supervisor::survivors;
use rusqlite::OptionalExtension;

/// The next execution to confirm stopped. Executions that ran together are
/// confirmed one at a time, newest first, so role calls go before the Lead.
pub(super) fn owner(store: &Store, task_id: i64) -> Result<Option<ProcessOwner>> {
    let attempt = store
        .db
        .query_row(
            "SELECT MAX(attempt_id) FROM lease_holders WHERE task_id=?1",
            [task_id],
            |row| row.get::<_, Option<i64>>(0),
        )?
        .map(|attempt_id| ProcessOwner::Attempt { attempt_id });
    let command = store
        .db
        .query_row(
            "SELECT command_id FROM command_leases WHERE task_id=?1",
            [task_id],
            |row| row.get(0),
        )
        .optional()?
        .map(|command_id| ProcessOwner::Command { command_id });
    ensure!(
        attempt.is_none() || command.is_none(),
        "The workspace has multiple execution owners"
    );
    Ok(attempt.or(command))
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
    match target {
        ProcessOwner::Attempt { attempt_id } => supervisor::recover(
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
        ),
        ProcessOwner::Command { command_id } => commands::recover(
            store,
            command_id,
            CommandStop {
                scope: crate::StopScope::AllWriters,
                command_id: Some(command_id),
                external_writers_stopped: confirmed,
                detail,
                confirmed_by,
            },
        )?
        .stop
        .context("Command termination evidence was not found"),
    }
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
            state.status = Some(status);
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
                state.status = Some(error.to_string());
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
    let store = Store::open(path)?;
    let together: Vec<ProcessOwner> = match target {
        ProcessOwner::Attempt { .. } => crate::store::holders(&store.db, task_id)?
            .iter()
            .map(|a| ProcessOwner::Attempt { attempt_id: a.id })
            .collect(),
        ProcessOwner::Command { .. } => vec![target],
    };
    // The confirmed stops save newer checkpoints; the idle workflow follows them.
    let before = crate::store::latest_checkpoint(&store.db, task_id)?.map(|c| c.id);
    drop(store);
    loop {
        let store = Store::open(path)?;
        check(&store, task_id, revision, target)?;
        drop(store);
        if !recover_owner(path, task_id, revision, target, shared.clone())? {
            return Ok(false);
        }
        let state = shared.lock();
        let mut store = Store::open(path)?;
        let Some(next) = owner(&store, task_id)? else {
            store.follow_recovered_checkpoint(task_id, revision, before)?;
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
    // The persistent supervisor claim rejects another live owner before cleanup.
    // Positive evidence that exec never happened can release without a receipt.
    let proof = reconcile(&mut store, target, Evidence::GroupOnly)?;
    if proof.confirmed() {
        return Ok(true);
    }
    ensure!(
        proof.owned_processes_stopped,
        "Could not confirm termination of the owned processes"
    );
    check(&store, task_id, revision, target)?;
    let (started_ms, execution) = match target {
        ProcessOwner::Attempt { attempt_id } => {
            let attempt = store.attempt(attempt_id)?;
            (
                attempt.started_ms,
                json!({"provider": attempt.assignment.model.provider, "model": attempt.assignment.model.model, "role": attempt.assignment.role, "started_ms": attempt.started_ms, "outcome": attempt.outcome, "stop": attempt.stop}),
            )
        }
        ProcessOwner::Command { command_id } => {
            let command = store.command(command_id)?;
            (
                command.started_ms,
                json!({"request": command.request, "working_directory": command.working_directory, "started_ms": command.started_ms, "outcome": command.outcome, "stop": command.stop}),
            )
        }
    };
    // Anything the run left behind started after it did. A process that kept
    // its working directory or a file in the workspace could still write there.
    let workspace = store.task(task_id)?.workspace;
    let found = match survivors::scan(&workspace, started_ms)? {
        survivors::Scan::Clear(detail) => {
            let proof = reconcile(&mut store, target, Evidence::Scanned(detail))?;
            ensure!(
                proof.confirmed(),
                "Could not confirm that file writes have stopped"
            );
            return Ok(true);
        }
        survivors::Scan::Found(found) => found,
    };
    let host = InteractiveHost {
        shared: shared.clone(),
        policy_revision: String::new(),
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
