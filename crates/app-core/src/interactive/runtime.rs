//! The task runtime, one per database. It holds each task's worker and user
//! terminal, and stops CLI groups a crashed run left. Deletion or shutdown
//! closes terminals along with workers and reports any failure.
use super::{
    ensure, flow, Arc, Context, Execution, ModelId, Mutex, Path, Policy, ProcessOwner, Result,
    RuntimeConfig, RuntimeSettings, Shared, State, Store, TaskController,
};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::PoisonError;
use std::thread::JoinHandle;

/// Product decision: after this long the quit starts no new save and stops
/// waiting for the workers a busy database holds up, so the database cannot
/// hold up the quit; a save already under way still waits its usual time, and
/// a worker whose stop was saved still finishes it. The next launch recovers
/// what the quit could not save.
pub(crate) const QUIT_LIMIT: std::time::Duration = std::time::Duration::from_secs(3);
const QUIT_OUT_OF_TIME: &str = "the quit ran out of time";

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
    terminals: HashMap<i64, crate::terminal::Terminal>,
    left_running: Option<(Arc<AtomicBool>, JoinHandle<()>)>,
    closed: bool,
    /// The tasks the quit stopped while they worked, not the user.
    quitting: Vec<i64>,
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

    /// Share accepted connection evidence with another metadata reader of this runtime.
    pub fn attach_metadata_store(&self, store: &mut Store) {
        store.connections = self.config.connections.clone();
        if let Some(policy) = &self.config.metadata_policy {
            store.set_metadata_policy(policy.clone());
        }
    }

    /// Snapshot accepted metadata without opening a provider process.
    pub fn configuration(&self) -> Result<RuntimeConfig> {
        let connections = self.config.connections.read().map_err(|_| {
            anyhow::anyhow!("Connection evidence is unavailable after a failed update")
        })?;
        Ok(RuntimeConfig {
            clients: connections.clients.clone(),
            catalog: connections.catalog.clone(),
            policy: self.policy()?,
        })
    }

    /// Merge worker-published evidence without replacing the host's account list or pending edits.
    pub fn refresh_configuration(&self, config: &mut RuntimeConfig) -> Result<()> {
        let connections = self.config.connections.read().map_err(|_| {
            anyhow::anyhow!("Connection evidence is unavailable after a failed update")
        })?;
        connections.retain_newer(&mut config.clients, &mut config.catalog);
        config.policy = self.policy()?;
        Ok(())
    }

    /// Serialize settings edits with successful metadata fallback publication.
    pub fn save_configuration(
        &self,
        next: &RuntimeConfig,
        save: impl FnOnce(&RuntimeConfig) -> Result<()>,
    ) -> Result<()> {
        let mut connections = self.config.connections.write().map_err(|_| {
            anyhow::anyhow!("Connection evidence is unavailable after a failed update")
        })?;
        let mut next = next.clone();
        connections.retain_newer(&mut next.clients, &mut next.catalog);
        self.save_policy(&next.policy, |policy| {
            let mut saved = next.clone();
            saved.policy = policy.clone();
            save(&saved)
        })?;
        connections.clients = next.clients;
        connections.catalog = next.catalog;
        Ok(())
    }

    pub fn configure_connection_writer(
        &mut self,
        update: Box<crate::MetadataConnectionUpdate>,
    ) -> Result<()> {
        self.config
            .metadata_policy
            .as_ref()
            .context("Configure metadata policy first")?
            .set_connection_writer(update)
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
            .connections
            .read()
            .expect("Runtime settings must not be used after a panicking update");
        let matching_clients = clients
            .clients
            .iter()
            .filter(|client| client.provider == provider);
        for client in matching_clients {
            if let Some(account) = &client.account {
                self.ensure_account_idle(provider.identity().0, account)?;
            }
        }
        Ok(())
    }

    /// Includes detached workers and cancellation writes still awaiting retry.
    /// Hosts must not replace the runtime while either responsibility remains.
    pub fn has_active_work(&self) -> bool {
        self.active_task_count() != 0
    }
    pub fn ensure_task_idle(&self, task_id: i64) -> Result<()> {
        ensure!(
            self.tasks
                .get(&task_id)
                .is_none_or(|task| !task.cancel_pending && !task.execution.shared.lock().running),
            "Wait for this task to stop before retrying its worktree"
        );
        Ok(())
    }

    /// Execution ownership, independent of presentation pages and statuses.
    /// Approval waits and cancellation writes awaiting retry remain active.
    pub fn active_task_count(&self) -> usize {
        self.tasks
            .values()
            .filter(|task| task.cancel_pending || task.execution.shared.lock().running)
            .count()
    }

    fn account_tasks(&self) -> Result<Vec<i64>> {
        let mut ids: Vec<i64> = self
            .store
            .db
            .prepare("SELECT task_id FROM leases")?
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
        Ok(ids)
    }

    /// Switch only if saved choices and running teams have no new missing models.
    pub fn change_default_account(
        &self,
        provider: &str,
        account: &str,
        catalog: &[crate::ModelCapabilities],
        confirmed_missing: Option<&[String]>,
    ) -> Result<Option<Vec<String>>> {
        self.store.change_default_account(
            provider,
            account,
            catalog,
            &self.account_tasks()?,
            confirmed_missing,
        )
    }

    /// Running workers and durable, unconfirmed owners both keep their accounts.
    pub fn ensure_account_idle(&self, provider: &str, account: &str) -> Result<()> {
        let belongs = |model: &ModelId| model.provider == provider && model.account == account;
        for id in self.account_tasks()? {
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
                Some(ProcessOwner { attempt_id }) => {
                    belongs(&self.store.attempt(attempt_id)?.assignment.model)
                }
                None => false,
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
        save: impl FnOnce(&RuntimeConfig) -> Result<()>,
    ) -> Result<()> {
        ensure!(!self.closed, "The app runtime has stopped.");
        for client in &next.clients {
            client.validate()?;
        }
        let mut clients = self.config.connections.try_write().map_err(|_| {
            anyhow::anyhow!(
                "CLI account metadata is being read. Try again when the check finishes."
            )
        })?;
        if let Some((provider, account)) = removing {
            self.ensure_account_idle(provider, account)?;
        }
        let mut next = next.clone();
        clients.retain_newer(&mut next.clients, &mut next.catalog);
        self.save_policy(&next.policy, |policy| {
            let mut saved = next.clone();
            saved.policy = policy.clone();
            save(&saved)
        })?;
        clients.clients = next.clients;
        clients.catalog = next.catalog;
        Ok(())
    }

    pub fn try_new(path: &Path, config: RuntimeConfig) -> Result<Self> {
        for client in &config.clients {
            client.validate()?;
        }
        let mut store = Store::open(path)?;
        crate::terminal::reconcile(&store)?;
        store.release_limit_waits()?;
        Ok(Self {
            store,
            config: Arc::new(RuntimeSettings::new(config)),
            tasks: HashMap::new(),
            terminals: HashMap::new(),
            left_running: None,
            closed: false,
            quitting: Vec::new(),
        })
    }

    /// Stop, in the background, the CLI process groups a crash or forced quit
    /// left running, so they do not keep spending the user's subscription.
    /// Call once at app launch, before any task runs. Only processes whose
    /// recorded PID and start time still match are signalled. Each stop then
    /// scans the workspace as the user's recovery does: a clean scan releases
    /// it, and anything left still needs the user's confirmation. The task
    /// notes that the app restarted. Shutdown skips tasks not yet started;
    /// they keep their lease and are stopped at the next launch.
    pub fn stop_left_running(&mut self) -> Result<()> {
        ensure!(!self.closed, "The app runtime has shut down");
        let tasks = super::recovery::owned_tasks(&self.store)?;
        if tasks.is_empty() {
            return Ok(());
        }
        let path = self.store.path.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = cancel.clone();
        let worker = std::thread::Builder::new()
            .name("app-restart-cleanup".into())
            .spawn(move || {
                if let Err(error) = super::recovery::stop_left_running(&path, &tasks, &stop) {
                    crate::diagnostic!(
                        "process",
                        "stopping groups left by the previous app run failed: {error:#}"
                    );
                }
            })?;
        self.left_running = Some((cancel, worker));
        Ok(())
    }

    /// Wait for `stop_left_running` to finish every task.
    #[cfg(test)]
    pub(super) fn finish_left_running(&mut self) {
        if let Some((_, worker)) = self.left_running.take() {
            worker.join().expect("the launch cleanup does not panic");
        }
    }

    #[cfg(any(test, feature = "test-support"))]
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
            self.close_task_execution(task_id)?;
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
                        task_id,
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
            self.close_task_execution(id)?;
        }
        Ok(())
    }

    /// Invalidate every attached controller and join the task before deletion.
    pub fn close_task(&mut self, task_id: i64) -> Result<()> {
        // A failed owner must not prevent stopping the other. In particular,
        // request model cancellation before terminal cleanup can wait or fail.
        let execution = self.close_task_execution(task_id);
        let terminal = self.close_terminal(task_id);
        match (execution, terminal) {
            (Err(execution), Err(terminal)) => anyhow::bail!(
                "Stopping task execution: {execution:#}\nStopping terminal: {terminal:#}"
            ),
            (Err(error), _) | (_, Err(error)) => Err(error),
            _ => Ok(()),
        }
    }

    /// End the model execution while retaining the same task's user terminal.
    /// Used for in-place handoff and settings that end only model limit waits.
    pub fn close_task_execution(&mut self, task_id: i64) -> Result<()> {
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

    /// Signal all owned workers without waiting for persistence or cleanup.
    pub fn request_stop(&mut self) {
        self.closed = true;
        // A woken worker stops its calls at once, which would read as the
        // user's Stop. The user's Stop commits before it sets `cancelling`.
        let quitting: Vec<i64> = self
            .tasks
            .iter()
            .filter(|(_, task)| {
                let state = task.execution.shared.lock();
                !state.closed && state.running && !state.recovering && !state.cancelling
            })
            .map(|(&id, _)| id)
            .collect();
        if let Err(error) = self.store.record_quit(&quitting) {
            // Read without waiting for the writer that holds the database.
            let at_ms = crate::store::now().unwrap_or_default();
            for &task_id in &quitting {
                match self.store.quit_calls(task_id) {
                    Ok(Some(attempts)) => {
                        crate::diagnostic!(
                            "quit",
                            "could not save that the quit stopped task {task_id}; its first saved stop will: {error:#}"
                        );
                        crate::quit_stop::hold(&self.store.db, task_id, at_ms, attempts);
                    }
                    Ok(None) => {}
                    Err(read) => crate::diagnostic!(
                        "quit",
                        "could not save that the quit stopped task {task_id}, nor read its calls: {error:#}; {read:#}"
                    ),
                }
            }
        }
        self.quitting.extend(quitting);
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
    }

    /// Stop admission and wake every worker before persisting cancellation and
    /// joining them. A blocked database write must not delay other stop signals.
    /// Recovery closure retains unconfirmed owners and queued input. Failed
    /// cancellation writes are reported and can be retried by calling again;
    /// execution still stops even when persistence fails.
    pub fn shutdown(&mut self) -> Result<()> {
        let deadline = std::time::Instant::now() + QUIT_LIMIT;
        self.request_stop();
        let mut errors = Vec::new();
        self.terminals.retain(|task_id, terminal| {
            if let Err(error) = terminal.close() {
                errors.push(format!("Stopping terminal for task {task_id}: {error:#}"));
                true
            } else {
                false
            }
        });
        // No state locks remain held, and every worker has received the signal.
        let mut deferred = Vec::new();
        for (&task_id, task) in &mut self.tasks {
            if !task.cancel_pending {
                continue;
            }
            // No save starts after the quit's deadline.
            let saved = if std::time::Instant::now() < deadline {
                self.store.cancel_task_on_quit(task_id)
            } else {
                Err(anyhow::anyhow!(QUIT_OUT_OF_TIME))
            };
            match saved {
                Ok(()) => task.cancel_pending = false,
                // A busy database leaves the stop to the next launch, which
                // stops the calls still holding the task as after a crash and
                // keeps what was queued. A later quit, as when the host drops,
                // does not wait on the save again. Any other failure is
                // reported so the quit can be tried again.
                Err(error)
                    if busy(&error)
                        && self.quitting.contains(&task_id)
                        && !crate::store::holders(&self.store.db, task_id)
                            .unwrap_or_default()
                            .is_empty() =>
                {
                    task.cancel_pending = false;
                    deferred.push(task_id);
                    crate::diagnostic!(
                        "quit",
                        "task {task_id}: the quit's stop is left for the next launch: {error:#}"
                    )
                }
                Err(error) => {
                    errors.push(format!("Saving cancellation for task {task_id}: {error:#}"))
                }
            }
        }
        for (&task_id, task) in &self.tasks {
            #[expect(
                clippy::disallowed_methods,
                reason = "The owned worker handle must remain reachable for joining after a panic."
            )]
            let worker = task
                .execution
                .worker
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take();
            let Some(worker) = worker else { continue };
            // A worker whose stop was saved finishes its usual stop; one the
            // busy database holds up is not waited for past the deadline.
            while deferred.contains(&task_id)
                && !worker.is_finished()
                && std::time::Instant::now() < deadline
            {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            if deferred.contains(&task_id) && !worker.is_finished() {
                // It ends with the app; the next launch stops what it left.
                crate::diagnostic!(
                    "quit",
                    "task {task_id}: the worker was still stopping when the quit ended"
                );
            } else if worker.join().is_err() {
                errors.push(format!("The worker for task {task_id} exited unexpectedly"));
            }
        }
        // A CLI whose stop could not be saved still ends with the quit.
        if let Err(error) = self.end_quit_clis() {
            errors.push(format!("Stopping the CLIs the quit left: {error:#}"));
        }
        crate::quit_stop::release(&self.store.db);
        if let Some((cancel, cleanup)) = self.left_running.take() {
            cancel.store(true, Ordering::Relaxed);
            if cleanup.join().is_err() {
                errors.push("Stopping groups left by the previous app run panicked".into());
            }
        }
        ensure!(errors.is_empty(), "{}", errors.join("\n"));
        Ok(())
    }

    /// End the CLIs of tasks the quit stopped whose stop is still unsaved: their
    /// calls still hold the task and their process records are still live.
    fn end_quit_clis(&self) -> Result<()> {
        let mut records = Vec::new();
        for &task_id in &self.quitting {
            for attempt in crate::store::holders(&self.store.db, task_id)? {
                if let Some(record) = self.store.process(attempt.id)? {
                    if record.phase.is_live() && attempt.ended_ms.is_none() {
                        records.push(record);
                    }
                }
            }
        }
        if !records.is_empty() {
            crate::diagnostic!(
                "quit",
                "ending {} CLI process groups whose stop was not saved",
                records.len()
            );
        }
        crate::supervisor::end_groups(&records)
    }

    /// Validate the controller action before ending a terminal for file restore.
    /// The restore's durable lease then excludes any later terminal admission.
    /// A limit answer marked `same_cause` then goes to each other task
    /// stopped by the same cause, through that task's own controller, so a
    /// task whose worker waits for the reset takes it as its own answer would.
    /// The asking task's answer stands even when another task's fails, for
    /// example because its question changed meanwhile.
    pub fn apply(&mut self, controller: &mut TaskController, action: super::Action) -> Result<()> {
        let task_id = controller.task_id;
        let others = match &action {
            super::Action::AnswerLimit {
                choice,
                same_cause: true,
                ..
            } => match controller.store.limit_question(task_id)? {
                Some(question) => {
                    crate::limits::same_cause(&controller.store.db, task_id, &question)?
                        .into_iter()
                        .filter_map(|other| {
                            Some((other.task_id, other.answer(&question.model, choice)?))
                        })
                        .collect()
                }
                None => Vec::new(),
            },
            _ => Vec::new(),
        };
        controller
            .apply_with_restore_cleanup(action, Some(&mut || self.close_terminal(task_id)))?;
        for (other, choice) in others {
            if let Err(error) = self.answer_limit(other, choice) {
                crate::diagnostic!("limits", "task {other} kept its limit question: {error:#}");
            }
        }
        Ok(())
    }

    fn answer_limit(&mut self, task_id: i64, choice: crate::LimitChoice) -> Result<()> {
        let mut controller = self.open_task(task_id)?;
        let current = controller.snapshot()?;
        controller.apply(super::Action::AnswerLimit {
            session: current.session,
            revision: current.revision,
            workflow_revision: current.workflow_revision,
            choice,
            same_cause: false,
        })
    }

    /// Opening a view never starts a shell. The terminal is admitted only on
    /// this explicit request and remains owned when controllers detach.
    pub fn open_terminal(
        &mut self,
        task_id: i64,
        columns: u16,
        rows: u16,
    ) -> Result<crate::TerminalState> {
        ensure!(!self.closed, "The app runtime has shut down");
        if !self.terminals.contains_key(&task_id) {
            let terminal =
                crate::terminal::Terminal::spawn(&mut self.store, task_id, columns, rows)?;
            self.terminals.insert(task_id, terminal);
        }
        self.terminals
            .get(&task_id)
            .context("The terminal was not found")?
            .resize(columns, rows)
    }

    fn terminal(&self, task_id: i64, id: &str) -> Result<&crate::terminal::Terminal> {
        let terminal = self
            .terminals
            .get(&task_id)
            .context("Open the terminal first")?;
        ensure!(terminal.id == id, crate::terminal::StaleTerminal::Restarted);
        Ok(terminal)
    }

    pub fn read_terminal(
        &self,
        task_id: i64,
        id: &str,
        offset: u64,
    ) -> Result<crate::TerminalRead> {
        self.terminal(task_id, id)?.read(offset)
    }

    pub fn write_terminal(&self, task_id: i64, id: &str, bytes: Vec<u8>) -> Result<usize> {
        self.terminal(task_id, id)?.write(bytes)
    }

    pub fn resize_terminal(
        &self,
        task_id: i64,
        id: &str,
        columns: u16,
        rows: u16,
    ) -> Result<crate::TerminalState> {
        self.terminal(task_id, id)?.resize(columns, rows)
    }

    pub fn restart_terminal(
        &mut self,
        task_id: i64,
        id: &str,
        columns: u16,
        rows: u16,
    ) -> Result<crate::TerminalState> {
        ensure!(
            !self.terminal(task_id, id)?.state()?.running,
            "The terminal shell is still running"
        );
        self.close_terminal(task_id)?;
        self.open_terminal(task_id, columns, rows)
    }

    pub fn close_terminal(&mut self, task_id: i64) -> Result<()> {
        if let Some(terminal) = self.terminals.get_mut(&task_id) {
            terminal.close()?;
        }
        self.terminals.remove(&task_id);
        Ok(())
    }

    /// Empty login shells do not ask for quit confirmation. Foreground children,
    /// background jobs and stopped jobs do. Inspection failure blocks the quit.
    pub fn shutdown_task_count(&self) -> Result<usize> {
        let mut ids: std::collections::HashSet<_> = self
            .tasks
            .iter()
            .filter(|(_, task)| task.cancel_pending || task.execution.shared.lock().running)
            .map(|(&id, _)| id)
            .collect();
        for (&id, terminal) in &self.terminals {
            if terminal.has_work()? {
                ids.insert(id);
            }
        }
        Ok(ids.len())
    }

    pub fn stop_terminal(&mut self, task_id: i64, id: &str) -> Result<()> {
        self.terminal(task_id, id)?;
        self.close_terminal(task_id)
    }

    pub fn task_servers(&mut self, task_id: i64) -> Result<Vec<crate::RoleServer>> {
        let mut servers = self.store.role_servers(task_id)?;
        if let Some(terminal) = self.terminals.get(&task_id) {
            servers.extend(terminal.servers()?);
        }
        Ok(servers)
    }

    pub fn stop_server(&mut self, task_id: i64, reference: &crate::ServerRef) -> Result<()> {
        match (&reference.terminal_id, reference.attempt_id) {
            (Some(id), None) => self
                .terminal(task_id, id)?
                .stop_server(reference.process.clone()),
            (None, Some(_)) => self.store.stop_role_server(task_id, reference),
            _ => anyhow::bail!("The server owner changed. Reload the server list."),
        }
    }
}

impl Drop for TaskRuntime {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}

/// The database stayed busy, or the quit ran out of time waiting for it.
fn busy(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| {
        cause.to_string() == QUIT_OUT_OF_TIME
            || cause.downcast_ref::<rusqlite::Error>().is_some_and(|e| {
                matches!(
                    e.sqlite_error_code(),
                    Some(rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked)
                )
            })
    })
}
