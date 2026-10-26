//! Recovery is a separate worker: it never drains input or replays workflow steps.
use super::{
    cleanup, commands, ensure, json, supervisor, thread, Arc, CommandStop, Context,
    InteractiveHost, Path, ProcessOwner, Result, Shared, StopEvidence, Store, TaskController,
};

pub(super) fn owner(store: &Store, task_id: i64) -> Result<Option<ProcessOwner>> {
    let mut query = store.db.prepare(
        "SELECT attempt_id,NULL FROM leases WHERE task_id=?1 UNION ALL SELECT NULL,command_id FROM command_leases WHERE task_id=?1",
    )?;
    let mut rows = query.query([task_id])?;
    let owner = rows
        .next()?
        .map(|row| -> rusqlite::Result<ProcessOwner> {
            Ok(match row.get::<_, Option<i64>>(0)? {
                Some(attempt_id) => ProcessOwner::Attempt { attempt_id },
                None => ProcessOwner::Command {
                    command_id: row.get(1)?,
                },
            })
        })
        .transpose()?;
    ensure!(
        rows.next()?.is_none(),
        "The workspace has multiple execution owners"
    );
    Ok(owner)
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

fn reconcile(store: &mut Store, target: ProcessOwner, confirmed: bool) -> Result<StopEvidence> {
    let detail = if confirmed {
        "The user confirmed that provider tasks and queues, and all external or detached file writes, have stopped"
    } else {
        "Owned local processes have been cleaned up. Provider tasks, queues, and external or detached work still require termination confirmation."
    }.to_owned();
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
        let worker = thread::Builder::new().name("sitta-recovery".into()).spawn(move || {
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

fn recover(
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
    let proof = reconcile(&mut store, target, false)?;
    if proof.confirmed() {
        return Ok(true);
    }
    ensure!(
        proof.owned_processes_stopped,
        "Could not confirm termination of the owned processes"
    );
    check(&store, task_id, revision, target)?;
    let execution = match target {
        ProcessOwner::Attempt { attempt_id } => {
            let attempt = store.attempt(attempt_id)?;
            json!({"provider": attempt.assignment.model.provider, "model": attempt.assignment.model.model, "role": attempt.assignment.role, "started_ms": attempt.started_ms, "outcome": attempt.outcome, "stop": attempt.stop})
        }
        ProcessOwner::Command { command_id } => {
            let command = store.command(command_id)?;
            json!({"request": command.request, "working_directory": command.working_directory, "started_ms": command.started_ms, "outcome": command.outcome, "stop": command.stop})
        }
    };
    let host = InteractiveHost {
        shared: shared.clone(),
        policy_revision: String::new(),
        input_request: None,
    };
    let mut detail = cleanup::recovered(&store, target)?;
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
    let proof = reconcile(&mut store, target, true)?;
    ensure!(
        proof.confirmed(),
        "Could not confirm that file writes have stopped"
    );
    Ok(true)
}
