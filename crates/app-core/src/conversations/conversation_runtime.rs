use super::conversation_cleanup::ConversationCleanup;
use super::conversation_worker::ConversationWorker;
use super::{
    ConversationApproval, ConversationMessage, ConversationRecovery, ConversationRun,
    ConversationSession, ConversationSettings, FollowUpMode, RecoveryReason,
};
use crate::changes::{ChangeKind, Signal};
use crate::providers::{ApprovalResponse, Client, NativeApproval};
use crate::{Attempt, Outcome, Policy, StopEvidence, Store};
use anyhow::{ensure, Context, Result};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

// Product decision: each active conversation reads its provider independently;
// a quiet provider yields every 20 ms so stop and approval input can be handled.
const POLL_WAIT: Duration = Duration::from_millis(20);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ConversationPhase {
    Idle,
    Starting,
    WaitingForQuota,
    Retrying,
    Recovering,
    Paused,
    Running,
    AwaitingApproval,
    Stopping,
    Finishing,
    Completed,
    Cancelled,
    Failed,
    CleanupRequired,
}

/// A receipt for an in-memory permission or cleanup request, never restored from history.
/// Echo the receipt and run ID to answer; `detail` is untrusted provider content.
#[derive(Clone, Debug, Serialize)]
pub struct ConversationPermission {
    pub receipt: String,
    pub run_id: i64,
    pub kind: &'static str,
    pub detail: Value,
    pub answering: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct ConversationExecution {
    pub phase: ConversationPhase,
    /// Ownership in this app session. A reopened `cleanup_required` record can
    /// have `active=false` and still prohibit another start.
    pub active: bool,
    /// Settings captured at Start, including pre-admission waiting. Edits to
    /// conversation.settings apply to the next explicit Start.
    pub active_settings: Option<ConversationSettings>,
    /// Latest durable run; starting can precede admission of a new run ID.
    pub run: Option<ConversationRun>,
    pub attempt: Option<Attempt>,
    pub approval: Option<ConversationPermission>,
    pub error: Option<String>,
    pub recovery: Option<ConversationRecovery>,
    /// True only when cleanup and delivery receipts permit an explicit start.
    pub can_resume: bool,
    /// The latest run can be passed to Recover. A retained failed owner may
    /// still be active; no running or already-recovering worker is eligible.
    pub can_recover: bool,
    /// Verified follow-up route for this live connection; None before connection or after it ends.
    pub follow_up: Option<FollowUpMode>,
}

#[derive(Default)]
pub(super) struct WorkerState {
    pub started: bool,
    pub waiting: bool,
    pub finished: bool,
    pub finishing: bool,
    pub cleanup_required: bool,
    pub recovering: bool,
    pub input_pending: bool,
    pub follow_up: Option<FollowUpMode>,
    pub approval: Option<ConversationPermission>,
    pub error: Option<String>,
}

pub(super) struct Answer {
    pub(super) receipt: String,
    pub(super) run_id: i64,
    pub(super) response: ApprovalResponse,
}

struct Worker {
    settings: ConversationSettings,
    stop: Arc<AtomicBool>,
    state: Arc<Mutex<WorkerState>>,
    answers: mpsc::SyncSender<Answer>,
    // Failed cleanup returns its session so shutdown can retry it.
    handle: Option<JoinHandle<Option<ConversationSession>>>,
    retained: Option<ConversationSession>,
    signal: Arc<Signal>,
    wake: Arc<Condvar>,
}

/// Application-owned executions. Reading or detaching a view has no effect on
/// workers. Reopening a runtime never starts saved input or restores approvals.
pub struct ConversationRuntime {
    workers: HashMap<i64, Worker>,
    closed: bool,
}

impl Default for ConversationRuntime {
    fn default() -> Self {
        Self::new()
    }
}

impl ConversationRuntime {
    #[must_use]
    pub fn new() -> Self {
        Self {
            workers: HashMap::new(),
            closed: false,
        }
    }

    /// `store` carries the host's shared metadata and live policy gates. All
    /// discovery, process launch and protocol I/O run outside the host thread.
    pub fn start(&mut self, store: Store, id: i64, client: Client, policy: Policy) -> Result<()> {
        self.start_bound(store, id, client, policy, None)
    }

    /// Dispatch one newly accepted request. A retry must read its recorded job,
    /// never call this method again; explicit resume uses the conversation API.
    pub fn start_work_job(
        &mut self,
        store: Store,
        start: &crate::work::JobStart,
        client: Client,
        policy: Policy,
    ) -> Result<()> {
        self.start_bound(
            store,
            start.conversation_id,
            client,
            policy,
            Some(start.authority()),
        )
    }

    fn start_bound(
        &mut self,
        store: Store,
        id: i64,
        client: Client,
        policy: Policy,
        expected: Option<crate::work::ToolConnection>,
    ) -> Result<()> {
        ensure!(!self.closed, "The conversation runtime has stopped");
        self.reap(id);
        ensure!(
            !self.workers.get(&id).is_some_and(Worker::active),
            "This conversation is already running or still needs cleanup"
        );
        if let Some(worker) = self.workers.get_mut(&id) {
            worker.join();
        }
        ensure!(
            !store
                .conversation_recovery(id)?
                .is_some_and(|r| r.reason == RecoveryReason::CleanupRequired),
            "Recover execution cleanup before starting this conversation"
        );
        let conversation = store.conversation(id)?;
        ensure!(
            client.matches(&conversation.settings.model),
            "Choose the connection for this model and account"
        );
        let settings = conversation.settings.clone();
        if let Some(expected) = &expected {
            ensure!(store.work_job(expected.job_id)?.role.settings == settings,
                "The conversation settings changed after this job was accepted. Review them before resuming.");
        }
        let work = crate::work::ToolConnection::bind(&store.db, id, &settings)?;
        ensure!(
            expected
                .as_ref()
                .is_none_or(|expected| work.as_ref() == Some(expected)),
            "This job's team authority changed before dispatch. Review it before resuming."
        );
        let state = Arc::new(Mutex::new(WorkerState::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let (answers, receiver) = mpsc::sync_channel(1);
        let signal = store.change_signal();
        let wake = Arc::new(Condvar::new());
        let worker = ConversationWorker {
            work,
            store,
            conversation,
            client,
            policy,
            state: state.clone(),
            stop: stop.clone(),
            wake: wake.clone(),
            answers: receiver,
            signal: signal.clone(),
        };
        let handle = thread::Builder::new()
            .name(format!("conversation-{id}"))
            .spawn(move || worker.run())?;
        self.workers.insert(
            id,
            Worker {
                settings,
                stop,
                state,
                answers,
                handle: Some(handle),
                retained: None,
                signal,
                wake,
            },
        );
        Ok(())
    }

    /// Clean up the exact stopped execution in a background worker. Never
    /// launches a provider or replays a user message/continuation.
    pub fn recover(&mut self, store: Store, id: i64, run_id: i64) -> Result<()> {
        self.reap(id);
        let run = store.conversation_cleanup_target(id, run_id)?;
        if let Some(worker) = self.workers.get_mut(&id) {
            ensure!(
                worker
                    .state
                    .lock()
                    .map_err(|_| anyhow::anyhow!("Conversation state is unavailable"))?
                    .finished,
                "Stop this execution before recovering its cleanup"
            );
            // The final state is published before the thread returns its owner.
            // Collect that owner before replacing the worker, even if the
            // JoinHandle had not finished when reap checked it.
            worker.join();
        }
        let needs_cleanup = !store.conversation_cleanup_confirmed(id)?
            || store
                .conversation_recovery(id)?
                .is_some_and(|r| r.reason == RecoveryReason::CleanupRequired)
            || self.workers.get(&id).is_some_and(Worker::active);
        ensure!(
            needs_cleanup,
            "This execution's cleanup is already confirmed"
        );
        let retained = self.workers.get_mut(&id).and_then(|w| w.retained.take());
        // Keep the original owner here if thread creation fails. Moving the only
        // handle into a failed spawn would drop cleanup ownership on the caller.
        let handoff = Arc::new(Mutex::new(retained));
        let owned = handoff.clone();
        let state = Arc::new(Mutex::new(WorkerState {
            recovering: true,
            ..WorkerState::default()
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let (answers, receiver) = mpsc::sync_channel(1);
        let signal = store.change_signal();
        let wake = Arc::new(Condvar::new());
        let cleanup = ConversationCleanup {
            store,
            id,
            run_id,
            state: state.clone(),
            stop: stop.clone(),
            wake: wake.clone(),
            answers: receiver,
            signal: signal.clone(),
        };
        let handle = thread::Builder::new()
            .name(format!("conversation-cleanup-{id}"))
            .spawn(move || {
                let retained = owned
                    .lock()
                    .expect("Cleanup ownership transfer must not be poisoned")
                    .take();
                cleanup.run(retained)
            });
        let handle = match handle {
            Ok(handle) => handle,
            Err(error) => {
                if let Some(worker) = self.workers.get_mut(&id) {
                    worker.retained = handoff
                        .lock()
                        .expect("Cleanup ownership transfer must not be poisoned")
                        .take();
                }
                return Err(error.into());
            }
        };
        self.workers.insert(
            id,
            Worker {
                settings: run.settings,
                stop,
                state,
                answers,
                handle: Some(handle),
                retained: None,
                signal,
                wake,
            },
        );
        Ok(())
    }

    /// Live requests that still need user input. Reads only owned worker state;
    /// no provider calls, history replay, or execution startup occurs here.
    pub fn pending_approvals(&self) -> Result<Vec<(i64, ConversationPermission)>> {
        let mut pending = Vec::new();
        for (id, worker) in &self.workers {
            let state = worker.state.lock().map_err(|_| {
                anyhow::anyhow!("Conversation state is unavailable after a failed update")
            })?;
            if worker.stop.load(Ordering::Acquire)
                || state.finished
                || state.finishing
                || state.cleanup_required
            {
                continue;
            }
            if let Some(approval) = state
                .approval
                .as_ref()
                .filter(|approval| !approval.answering)
            {
                pending.push((*id, approval.clone()));
            }
        }
        pending.sort_by_key(|(id, _)| *id);
        Ok(pending)
    }

    pub fn execution(&mut self, store: &Store, id: i64) -> Result<ConversationExecution> {
        self.reap(id);
        // Cleanup commits before its worker publishes finished. Hold that
        // publication first, then read one database snapshot, so finished
        // memory cannot be paired with an older, unconfirmed cleanup receipt.
        let worker = self.workers.get(&id);
        let state = worker
            .map(|w| {
                w.state.lock().map_err(|_| {
                    anyhow::anyhow!("Conversation state is unavailable after a failed update")
                })
            })
            .transpose()?;
        let active = worker.is_some_and(|w| {
            w.retained.is_some()
                || state
                    .as_ref()
                    .is_some_and(|s| !s.finished || s.cleanup_required)
        });
        let stopping = worker.is_some_and(|w| w.stop.load(Ordering::Acquire));
        let _read = store.db.unchecked_transaction()?;
        store.conversation(id)?;
        let attempt = store.conversation_attempt(id)?;
        #[cfg(test)]
        tests::after_attempt_read();
        let run = attempt
            .as_ref()
            .map(|a| store.conversation_run(a.id))
            .transpose()?
            .flatten();
        let approval = state
            .as_ref()
            .and_then(|s| s.approval.clone())
            .filter(|_| active && !stopping);
        let mut recovery = store.conversation_recovery(id)?;
        if !active || !state.as_ref().is_some_and(|s| s.waiting) {
            if let Some(recovery) = &mut recovery {
                recovery.retry_at_ms = None;
            }
        }
        let clean = attempt.as_ref().is_none_or(|attempt| {
            attempt.ended_ms.is_some() && attempt.stop.as_ref().is_some_and(StopEvidence::confirmed)
        }) && !recovery
            .as_ref()
            .is_some_and(|r| r.reason == RecoveryReason::CleanupRequired);
        let can_resume = !active
            && clean
            && !store.conversation_delivery_uncertain(id)?
            && (store.conversation_has_pending_input(id)?
                || recovery
                    .as_ref()
                    .and_then(|r| r.resume_run)
                    .is_some_and(|id| attempt.as_ref().is_some_and(|a| a.id == id)));
        let phase = if active {
            if state.as_ref().is_some_and(|s| s.cleanup_required) {
                ConversationPhase::CleanupRequired
            } else if stopping {
                ConversationPhase::Stopping
            } else if state.as_ref().is_some_and(|s| s.waiting) {
                if recovery
                    .as_ref()
                    .is_some_and(|r| r.reason == RecoveryReason::Quota)
                {
                    ConversationPhase::WaitingForQuota
                } else {
                    ConversationPhase::Retrying
                }
            } else if state.as_ref().is_some_and(|s| s.finishing) {
                ConversationPhase::Finishing
            } else if approval.is_some() {
                ConversationPhase::AwaitingApproval
            } else if state.as_ref().is_some_and(|s| s.recovering) {
                ConversationPhase::Recovering
            } else if state.as_ref().is_some_and(|s| s.started) {
                ConversationPhase::Running
            } else {
                ConversationPhase::Starting
            }
        } else if !clean {
            ConversationPhase::CleanupRequired
        } else if recovery.as_ref().is_some_and(|r| {
            matches!(
                r.reason,
                RecoveryReason::Quota | RecoveryReason::TemporaryError
            )
        }) {
            ConversationPhase::Paused
        } else if recovery.is_some() || state.as_ref().is_some_and(|s| s.error.is_some()) {
            ConversationPhase::Failed
        } else {
            match attempt.as_ref().map(|attempt| attempt.outcome) {
                None => ConversationPhase::Idle,
                Some(Some(Outcome::Succeeded)) => ConversationPhase::Completed,
                Some(Some(Outcome::Cancelled)) => ConversationPhase::Cancelled,
                _ => ConversationPhase::Failed,
            }
        };
        let can_recover = attempt.is_some()
            && (!clean || state.as_ref().is_some_and(|s| s.cleanup_required))
            && state.as_ref().is_none_or(|s| s.finished);
        Ok(ConversationExecution {
            phase,
            active,
            active_settings: worker.filter(|_| active).map(|w| w.settings.clone()),
            run,
            attempt,
            approval,
            error: state.as_ref().and_then(|s| s.error.clone()),
            recovery,
            can_resume,
            can_recover,
            follow_up: state
                .as_ref()
                .filter(|_| {
                    matches!(
                        phase,
                        ConversationPhase::Running | ConversationPhase::AwaitingApproval
                    )
                })
                .and_then(|s| s.follow_up),
        })
    }

    /// Serialize acceptance with the worker's final input check. Input accepted
    /// during `finishing` stays pending for the next explicit start.
    pub fn send(
        &self,
        store: &mut Store,
        id: i64,
        client_id: &str,
        text: &str,
        source: Option<String>,
    ) -> Result<ConversationMessage> {
        ensure!(!self.closed, "The conversation runtime has stopped");
        let mut state = self
            .workers
            .get(&id)
            .map(|w| {
                w.state.lock().map_err(|_| {
                    anyhow::anyhow!("Conversation state is unavailable after a failed update")
                })
            })
            .transpose()?;
        let message = store.send_conversation_message(id, client_id, text, source)?;
        if let Some(state) = state.as_mut() {
            state.input_pending = true;
        }
        Ok(message)
    }

    /// Queues an answer to the exact receipt. Protocol errors appear in execution
    /// state; accepting this request is not a provider acknowledgement.
    pub fn answer(
        &mut self,
        id: i64,
        receipt: &str,
        run_id: i64,
        response: ApprovalResponse,
    ) -> Result<()> {
        let worker = self
            .workers
            .get(&id)
            .context("This conversation has no live approval")?;
        ensure!(
            worker.active() && !worker.stop.load(Ordering::Acquire),
            "This execution is stopping or has stopped"
        );
        let mut state = worker.state.lock().map_err(|_| {
            anyhow::anyhow!("Conversation state is unavailable after a failed update")
        })?;
        let approval = state
            .approval
            .as_mut()
            .context("This approval request is no longer pending")?;
        ensure!(
            !self.closed || approval.kind == "execution_cleanup",
            "The conversation runtime has stopped"
        );
        ensure!(
            approval.receipt == receipt && approval.run_id == run_id && !approval.answering,
            "This approval request changed or already has a response"
        );
        ensure!(
            approval.kind != "execution_cleanup" || response.content.is_none(),
            "Cleanup confirmation does not accept form content"
        );
        crate::providers::validate_approval_response(approval.kind, &approval.detail, &response)?;
        worker
            .answers
            .try_send(Answer {
                receipt: receipt.into(),
                run_id,
                response,
            })
            .context("This execution cannot accept an approval response")?;
        approval.answering = true;
        state.error = None;
        worker.wake.notify_all();
        Ok(())
    }

    pub fn interrupt(&mut self, id: i64) -> Result<()> {
        let worker = self
            .workers
            .get(&id)
            .context("This conversation is not running")?;
        ensure!(worker.active(), "This conversation is not running");
        worker.stop.store(true, Ordering::Release);
        worker.wake();
        worker.signal.notify(ChangeKind::Overview);
        Ok(())
    }

    #[must_use]
    pub fn active_count(&self) -> usize {
        self.workers.values().filter(|w| w.active()).count()
    }

    pub fn ensure_account_idle(&self, provider: &str, account: Option<&str>) -> Result<()> {
        ensure!(
            !self.workers.values().any(|w| w.active()
                && w.settings.model.provider == provider
                && account.is_none_or(|a| w.settings.model.account == a)),
            "Stop conversations using this account and confirm cleanup first"
        );
        Ok(())
    }

    /// Signal every conversation before any join or cleanup persistence can block.
    pub fn request_stop(&mut self) {
        self.closed = true;
        for worker in self.workers.values() {
            worker.stop.store(true, Ordering::Release);
        }
        for worker in self.workers.values() {
            worker.wake();
        }
    }

    pub fn shutdown(&mut self) -> Result<()> {
        self.request_stop();
        let mut errors = Vec::new();
        for (&id, worker) in &mut self.workers {
            worker.join();
            if let Some(session) = &mut worker.retained {
                match session.close().and_then(|_| session.reconcile_recovery()) {
                    Ok(()) => {
                        worker.retained = None;
                        if let Ok(mut state) = worker.state.lock() {
                            state.cleanup_required = false;
                            state.error = None;
                        }
                    }
                    Err(error) => {
                        errors.push(format!("Conversation {id} cleanup: {error:#}"));
                        continue;
                    }
                }
            }
            match worker.state.lock() {
                Ok(state) if state.cleanup_required => errors.push(format!(
                    "Conversation {id} cleanup is not confirmed: {}",
                    state
                        .error
                        .as_deref()
                        .unwrap_or("Check the previous execution")
                )),
                Err(_) => errors.push(format!(
                    "Conversation {id} state is unavailable after a failed update"
                )),
                _ => {}
            }
        }
        ensure!(errors.is_empty(), "{}", errors.join("\n"));
        Ok(())
    }

    /// Collect only finished workers; this never waits on provider I/O.
    pub fn refresh(&mut self) {
        for worker in self.workers.values_mut() {
            if worker.handle.as_ref().is_some_and(|h| h.is_finished()) {
                worker.join();
            }
        }
        // Successful history is durable. Keep only owned workers and errors
        // that have no durable attempt record, rather than every viewed run.
        self.workers.retain(|_, worker| {
            worker.handle.is_some()
                || worker.active()
                || worker.state.lock().map_or(true, |s| s.error.is_some())
        });
    }

    fn reap(&mut self, id: i64) {
        if let Some(worker) = self.workers.get_mut(&id) {
            if worker.handle.as_ref().is_some_and(|h| h.is_finished()) {
                worker.join();
            }
        }
    }
}

impl Worker {
    fn wake(&self) {
        // Hold the same lock as wait_timeout to avoid losing a stop notification.
        let _state = self.state.lock();
        self.wake.notify_all();
    }
    fn active(&self) -> bool {
        self.retained.is_some()
            || self
                .state
                .lock()
                .map_or(true, |s| !s.finished || s.cleanup_required)
    }
    #[expect(
        clippy::disallowed_methods,
        reason = "Joining an ended worker must retain cleanup ownership even if its control state was poisoned."
    )]
    fn join(&mut self) {
        let Some(handle) = self.handle.take() else {
            return;
        };
        let result = handle.join();
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        match result {
            Ok(session) => self.retained = session,
            Err(_) => {
                state.finished = true;
                state.cleanup_required = true;
                state.error = Some("The conversation worker exited unexpectedly. Check execution cleanup before resuming.".into());
            }
        }
        state.approval = None;
        self.state.clear_poison();
        drop(state);
        self.signal.notify(ChangeKind::Overview);
    }
}

impl Drop for ConversationRuntime {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}

fn permission(approval: &ConversationApproval) -> Result<ConversationPermission> {
    let (kind, detail) = match &approval.request {
        NativeApproval::Codex(r) => (
            if r.method == "item/tool/requestUserInput" {
                "codex_user_input"
            } else if r.method == "mcpServer/elicitation/request" {
                "mcp_elicitation"
            } else {
                "codex_approval"
            },
            json!({"method":r.method,"params":r.params,"choices":crate::providers::approval_choices(&r.method,&r.params)}),
        ),
        NativeApproval::Claude(r) => (
            if r.params["tool_name"] == "AskUserQuestion" {
                "claude_user_input"
            } else {
                "claude_approval"
            },
            json!({"turn_id":r.turn_id,"params":r.params,"choices":crate::providers::claude_approval_choices(&r.params)}),
        ),
        NativeApproval::Antigravity(r) => (
            "gemini_approval",
            json!({"turn_id":r.turn_id,"params":r.params}),
        ),
    };
    Ok(ConversationPermission {
        receipt: crate::identity::fresh()?,
        run_id: approval.run_id,
        kind,
        detail,
        answering: false,
    })
}

pub(super) fn drive(
    session: &mut ConversationSession,
    state: &Mutex<WorkerState>,
    stop: &AtomicBool,
    answers: &mpsc::Receiver<Answer>,
    signal: &Signal,
) -> Result<()> {
    {
        let mut state = state
            .lock()
            .expect("Conversation state must not be used after a panicking update");
        state.started = true;
        state.follow_up = Some(session.follow_up_mode());
    }
    signal.notify(ChangeKind::Overview);
    let mut pending: Option<(ConversationApproval, ConversationPermission)> = None;
    loop {
        if stop.load(Ordering::Acquire) {
            session.interrupt()?;
            return Ok(());
        }
        let current = session.pending_approval();
        if current.as_ref() != pending.as_ref().map(|p| &p.0) {
            pending = current
                .map(|a| permission(&a).map(|p| (a, p)))
                .transpose()?;
            let mut state = state
                .lock()
                .expect("Conversation state must not be used after a panicking update");
            state.approval = pending.as_ref().map(|p| p.1.clone());
            drop(state);
            signal.notify(ChangeKind::Overview);
        }
        if let Ok(answer) = answers.try_recv() {
            let result = match &pending {
                Some((approval, receipt))
                    if receipt.receipt == answer.receipt && receipt.run_id == answer.run_id =>
                {
                    session.answer(approval, &answer.response)
                }
                _ => Err(anyhow::anyhow!(
                    "This approval request changed before the response was sent"
                )),
            };
            let mut state = state
                .lock()
                .expect("Conversation state must not be used after a panicking update");
            if let Some(approval) = &mut state.approval {
                approval.answering = false;
            }
            if result.is_ok() {
                state.approval = None;
                pending = None;
            }
            state.error = result.err().map(|e| format!("{e:#}"));
            drop(state);
            signal.notify(ChangeKind::Overview);
        }
        {
            let mut state = state
                .lock()
                .expect("Conversation state must not be used after a panicking update");
            if std::mem::take(&mut state.input_pending) {
                session.input_pending();
            }
            let follow_up = Some(session.follow_up_mode());
            if state.follow_up != follow_up {
                state.follow_up = follow_up;
                signal.notify(ChangeKind::Overview);
            }
        }
        if session.poll(POLL_WAIT, |_| {})? {
            let mut state = state
                .lock()
                .expect("Conversation state must not be used after a panicking update");
            if !stop.load(Ordering::Acquire) && session.can_continue()? {
                continue;
            }
            state.finishing = true;
            drop(state);
            signal.notify(ChangeKind::Overview);
            return Ok(());
        }
    }
}

#[cfg(test)]
mod tests;
