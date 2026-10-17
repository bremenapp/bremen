use super::*;
use std::collections::HashMap;

#[cfg(test)]
mod tests;

pub(super) struct Task {
    pub(super) execution: Arc<Execution>,
    cancel_pending: bool,
}

/// The application owns one runtime per database and shares it across views.
/// Workers and live approvals survive closing every view. This is not a daemon:
/// call `shutdown` before application exit to observe persistence/join failures.
pub struct TaskRuntime {
    pub(super) store: Store,
    config: Arc<RuntimeSettings>,
    pub(super) tasks: HashMap<i64, Task>,
    closed: bool,
}

impl TaskRuntime {
    /// Includes detached workers and cancellation writes still awaiting retry.
    /// Hosts must not replace the runtime while either responsibility remains.
    pub fn has_active_work(&self) -> bool {
        self.tasks
            .values()
            .any(|task| task.cancel_pending || task.execution.shared.state.lock().unwrap().running)
    }

    pub fn new(path: &Path, config: RuntimeConfig) -> Result<Self> {
        for client in &config.clients {
            client.validate()?;
        }
        Ok(Self {
            store: Store::open(path)?,
            config: Arc::new(RuntimeSettings::new(config)),
            tasks: HashMap::new(),
            closed: false,
        })
    }

    /// Replace the usage policy without restarting workers. Running tasks admit
    /// their next model call or command under the new limits; a call already in
    /// progress keeps the policy it was admitted with.
    pub fn set_policy(&mut self, policy: Policy) -> Result<()> {
        ensure!(!self.closed, "The app runtime has shut down");
        *self.config.policy.write().unwrap() = policy;
        for task in self.tasks.values() {
            let mut state = task.execution.shared.state.lock().unwrap();
            state.changed();
            task.execution.shared.ready.notify_all();
        }
        Ok(())
    }

    /// Attach a fresh view to the same worker and live request, without starting
    /// a provider or restoring a previously submitted approval.
    pub fn open_task(&mut self, task_id: i64) -> Result<TaskController> {
        ensure!(!self.closed, "The app runtime has shut down");
        let store = Store::open(&self.store.path)?;
        store.task(task_id)?;
        store
            .workflow(task_id)?
            .context("No task is prepared to run")?;
        // A failed close may have joined its worker without saving cancellation.
        // Finish that close before returning a usable, fresh execution to a view.
        if self
            .tasks
            .get(&task_id)
            .is_some_and(|task| task.execution.shared.state.lock().unwrap().closed)
        {
            self.close_task(task_id)?;
        }
        let session = crate::identity::fresh()?;
        // Keep running tasks even without views; release completed, detached
        // entries so browsing task history does not retain every execution.
        self.tasks.retain(|_, task| {
            if task.cancel_pending
                || Arc::strong_count(&task.execution) > 1
                || task.execution.shared.state.lock().unwrap().running
            {
                return true;
            }
            if let Some(worker) = task.execution.worker.lock().unwrap().take() {
                let _ = worker.join();
            }
            false
        });
        let task = self.tasks.entry(task_id).or_insert_with(|| Task {
            execution: Arc::new(Execution {
                shared: Arc::new(Shared {
                    state: Mutex::new(State {
                        changes: Some(self.store.change_signal()),
                        ..State::default()
                    }),
                    ..Shared::default()
                }),
                ..Execution::default()
            }),
            cancel_pending: false,
        });
        Ok(TaskController {
            store,
            session,
            task_id,
            config: self.config.clone(),
            execution: task.execution.clone(),
            _owned_runtime: None,
        })
    }

    /// Invalidate every attached controller and join the task before deletion.
    pub fn close_task(&mut self, task_id: i64) -> Result<()> {
        if let Some(task) = self.tasks.get_mut(&task_id) {
            {
                let mut state = task.execution.shared.state.lock().unwrap();
                task.cancel_pending |= state.running && !state.recovering;
                state.closed = true;
                state.cancelling = true;
                state.pending = None;
                state.answer = None;
                state.changed();
                task.execution.shared.ready.notify_all();
            }
            let saved = if task.cancel_pending {
                self.store.cancel_task_on_shutdown(task_id)
            } else {
                Ok(())
            };
            if let Some(worker) = task.execution.worker.lock().unwrap().take() {
                worker
                    .join()
                    .map_err(|_| anyhow::anyhow!("The task worker exited unexpectedly"))?;
            }
            saved?;
            self.tasks.remove(&task_id);
        }
        Ok(())
    }

    /// Stop admission and wake every worker before persisting cancellation and
    /// joining them. A blocked database write must not delay other stop signals.
    /// Recovery closure retains unconfirmed owners and queued input. Failed
    /// cancellation writes are reported and can be retried by calling again;
    /// execution still stops even when persistence fails.
    pub fn shutdown(&mut self) -> Result<()> {
        self.closed = true;
        let mut errors = Vec::new();
        for task in self.tasks.values_mut() {
            let mut state = task.execution.shared.state.lock().unwrap();
            if !state.closed && state.running && !state.recovering {
                task.cancel_pending = true;
            }
            if !state.closed {
                state.closed = true;
                state.cancelling = true;
                state.pending = None;
                state.answer = None;
                state.changed();
            }
            task.execution.shared.ready.notify_all();
        }
        // No state locks remain held, and every worker has received the signal.
        for (&task_id, task) in &mut self.tasks {
            if task.cancel_pending {
                match self.store.cancel_task_on_shutdown(task_id) {
                    Ok(()) => task.cancel_pending = false,
                    Err(error) => {
                        errors.push(format!("Saving cancellation for task {task_id}: {error:#}"))
                    }
                }
            }
        }
        for (&task_id, task) in &self.tasks {
            if let Some(worker) = task.execution.worker.lock().unwrap().take() {
                if worker.join().is_err() {
                    errors.push(format!("The worker for task {task_id} exited unexpectedly"));
                }
            }
        }
        ensure!(errors.is_empty(), "{}", errors.join("\n"));
        Ok(())
    }
}

impl Drop for TaskRuntime {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}
