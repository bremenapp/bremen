use super::{
    ensure, flow, Arc, Context, Execution, ModelId, Mutex, Path, Policy, ProcessOwner, Result,
    RuntimeConfig, RuntimeSettings, Shared, State, Store, TaskController,
};
use std::collections::HashMap;
use std::sync::PoisonError;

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
    /// Install the desktop settings writer before creating task controllers.
    pub fn configure_metadata_policy(
        &mut self,
        update: Box<crate::MetadataPolicyUpdate>,
    ) -> Result<()> {
        let config = Arc::get_mut(&mut self.config)
            .context("Configure usage policy before opening tasks")?;
        config.metadata_policy = Some(crate::MetadataPolicy::new(config.policy.clone(), update));
        Ok(())
    }

    #[must_use]
    pub fn metadata_policy(&self) -> Option<crate::MetadataPolicy> {
        self.config.metadata_policy.clone()
    }

    pub fn policy(&self) -> Result<Policy> {
        Ok(self
            .config
            .policy
            .read()
            .map_err(|_| {
                anyhow::anyhow!("Execution policy is unavailable after a failed settings update")
            })?
            .clone())
    }

    /// Save trusted settings and publish their policy under one admission lock.
    /// A failed save leaves the live policy unchanged.
    pub fn save_policy(
        &self,
        next: &Policy,
        save: impl FnOnce(&Policy) -> Result<()>,
    ) -> Result<()> {
        let mut current = self.config.policy.write().map_err(|_| {
            anyhow::anyhow!("Execution policy is unavailable after a failed settings update")
        })?;
        let mut next = next.clone();
        next.retain_quota_limits(&current);
        save(&next)?;
        let changed = *current != next;
        *current = next;
        drop(current);
        if changed {
            for task in self.tasks.values() {
                let mut state = task.execution.shared.lock();
                state.changed();
                task.execution.shared.ready.notify_all();
            }
        }
        Ok(())
    }

    pub fn ensure_provider_idle(&self, provider: flow::Provider) -> Result<()> {
        let clients = self
            .config
            .clients
            .read()
            .expect("Runtime settings must not be used after a panicking update");
        let matching_clients = clients.iter().filter(|client| client.provider == provider);
        for client in matching_clients {
            if let Some(account) = &client.account {
                self.ensure_account_idle(provider.identity().0, account)?;
            }
        }
        Ok(())
    }

    /// The desktop serializes admission with starting maintenance. Existing
    /// controllers share this gate, including detached views and pending input.
    pub fn set_cli_updating(&mut self, provider: Option<flow::Provider>) -> Result<()> {
        if let Some(provider) = provider {
            self.ensure_provider_idle(provider)?;
        }
        *self
            .config
            .updating
            .write()
            .expect("Runtime settings must not be used after a panicking update") = provider;
        Ok(())
    }

    /// Includes detached workers and cancellation writes still awaiting retry.
    /// Hosts must not replace the runtime while either responsibility remains.
    pub fn has_active_work(&self) -> bool {
        self.active_task_count() != 0
    }

    /// Execution ownership, independent of presentation pages and statuses.
    /// Approval waits and cancellation writes awaiting retry remain active.
    pub fn active_task_count(&self) -> usize {
        self.tasks
            .values()
            .filter(|task| task.cancel_pending || task.execution.shared.lock().running)
            .count()
    }

    /// Running workers and durable, unconfirmed owners both keep their accounts.
    pub fn ensure_account_idle(&self, provider: &str, account: &str) -> Result<()> {
        let mut ids: Vec<i64> = self
            .store
            .db
            .prepare("SELECT task_id FROM leases UNION SELECT task_id FROM command_leases")?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        ids.extend(
            self.tasks
                .iter()
                .filter(|(_, task)| task.cancel_pending || task.execution.shared.lock().running)
                .map(|(id, _)| *id),
        );
        ids.sort_unstable();
        ids.dedup();
        let belongs = |model: &ModelId| model.provider == provider && model.account == account;
        for id in ids {
            let uses_team = self.store.task(id)?.crew.is_some()
                && self
                    .store
                    .task_crew_revision(id)?
                    .config
                    .selected_models()?
                    .iter()
                    .any(belongs);
            let uses_workflow = self.store.workflow(id)?.is_some_and(|flow| {
                belongs(&flow.source.model)
                    || matches!(&flow.action, flow::Action::Model { request } if belongs(&request.model))
            });
            let uses_owner = match super::recovery::owner(&self.store, id)? {
                Some(ProcessOwner::Attempt { attempt_id }) => {
                    belongs(&self.store.attempt(attempt_id)?.assignment.model)
                }
                Some(ProcessOwner::Command { command_id }) => {
                    match self.store.command(command_id)?.after_attempt_id {
                        Some(id) => belongs(&self.store.attempt(id)?.assignment.model),
                        None => false,
                    }
                }
                _ => false,
            };
            ensure!(!uses_team && !uses_workflow && !uses_owner,
                "This account is used by task {id}. Stop the task and confirm that all writes have stopped before removing it.");
        }
        Ok(())
    }

    /// Serialize profile removal with metadata discovery, without replacing
    /// workers or detaching task views belonging to other accounts.
    pub fn edit_accounts(
        &mut self,
        next: &RuntimeConfig,
        removing: Option<(&str, &str)>,
        save: impl FnOnce(&Policy) -> Result<()>,
    ) -> Result<()> {
        ensure!(!self.closed, "The app runtime has stopped.");
        for client in &next.clients {
            client.validate()?;
        }
        let mut clients = self.config.clients.try_write().map_err(|_| {
            anyhow::anyhow!(
                "CLI account metadata is being read. Try again when the check finishes."
            )
        })?;
        if let Some((provider, account)) = removing {
            self.ensure_account_idle(provider, account)?;
        }
        self.save_policy(&next.policy, save)?;
        *clients = next.clients.clone();
        Ok(())
    }

    /// Publish saved rehearsal evidence to future task preparation. Returns false
    /// while another metadata reader holds the account list, so the host can retry.
    pub fn cache_rehearsals(
        &self,
        updates: &[crate::providers::Client],
        save: impl FnOnce() -> Result<()>,
    ) -> Result<bool> {
        use std::sync::TryLockError;

        ensure!(!self.closed, "The app runtime has stopped.");
        let mut clients = match self.config.clients.try_write() {
            Ok(clients) => clients,
            Err(TryLockError::WouldBlock) => return Ok(false),
            Err(TryLockError::Poisoned(_)) => {
                anyhow::bail!("CLI account metadata is unavailable after a failed update")
            }
        };
        save()?;
        for client in &mut *clients {
            if let Some(update) = updates.iter().find(|update| {
                update.provider == client.provider
                    && update.account == client.account
                    && update.profile == client.profile
                    && update.executable == client.executable
            }) {
                client.rehearsal = update.rehearsal.clone();
            }
        }
        Ok(true)
    }

    pub fn try_new(path: &Path, config: RuntimeConfig) -> Result<Self> {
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

    /// Publish the host's connected-model catalog to workers. A worker reads it
    /// only to offer other models when a usage limit is reached, so it never
    /// reads every account's metadata before a run.
    pub fn set_catalog(&self, catalog: &[crate::ModelCapabilities]) {
        let mut current = self
            .config
            .catalog
            .write()
            .expect("Runtime settings must not be used after a panicking update");
        if current.as_slice() != catalog {
            *current = catalog.to_vec();
        }
    }

    /// Replace the usage policy without restarting workers. Running tasks admit
    /// their next model call or command under the new limits; a call already in
    /// progress keeps the policy it was admitted with.
    pub fn set_policy(&mut self, policy: Policy) -> Result<()> {
        ensure!(!self.closed, "The app runtime has shut down");
        *self
            .config
            .policy
            .write()
            .expect("Runtime settings must not be used after a panicking update") = policy;
        for task in self.tasks.values() {
            let mut state = task.execution.shared.lock();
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
            .is_some_and(|task| task.execution.shared.lock().closed)
        {
            self.close_task(task_id)?;
        }
        let session = crate::identity::fresh()?;
        // Keep running tasks even without views; release completed, detached
        // entries so browsing task history does not retain every execution.
        self.tasks.retain(|_, task| {
            if task.cancel_pending
                || Arc::strong_count(&task.execution) > 1
                || task.execution.shared.lock().running
            {
                return true;
            }
            #[expect(
                clippy::disallowed_methods,
                reason = "The owned worker handle must remain reachable for joining after a panic."
            )]
            if let Some(worker) = task
                .execution
                .worker
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take()
            {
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

    /// End every wait for a usage reset as closing the app would: no process
    /// runs during the wait, and its limit question is kept for the user.
    /// Settings that replace the runtime call this first. Nothing ends while
    /// other work still runs, since those settings wait for it anyway.
    pub fn end_limit_waits(&mut self) -> Result<()> {
        let mut waiting = Vec::new();
        for (&id, task) in &self.tasks {
            let state = task.execution.shared.lock();
            if state.running && state.waiting_until.is_some() {
                waiting.push(id);
            } else if task.cancel_pending || state.running {
                return Ok(());
            }
        }
        for id in waiting {
            self.close_task(id)?;
        }
        Ok(())
    }

    /// Invalidate every attached controller and join the task before deletion.
    pub fn close_task(&mut self, task_id: i64) -> Result<()> {
        if let Some(task) = self.tasks.get_mut(&task_id) {
            {
                let mut state = task.execution.shared.lock();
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
            #[expect(
                clippy::disallowed_methods,
                reason = "The owned worker handle must remain reachable for joining after a panic."
            )]
            if let Some(worker) = task
                .execution
                .worker
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take()
            {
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
            let mut state = task.execution.shared.lock();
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
            #[expect(
                clippy::disallowed_methods,
                reason = "The owned worker handle must remain reachable for joining after a panic."
            )]
            if let Some(worker) = task
                .execution
                .worker
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take()
            {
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
