use super::{ConversationApproval, ConversationMessage, ConversationRun, ConversationSession};
use crate::changes::{ChangeKind, Signal};
use crate::providers::{ApprovalResponse, Client, NativeApproval};
use crate::{Attempt, ModelId, Outcome, Policy, StopEvidence, Store};
use anyhow::{ensure, Context, Result};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex, PoisonError};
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
    Running,
    AwaitingApproval,
    Stopping,
    Finishing,
    Completed,
    Cancelled,
    Failed,
    CleanupRequired,
}

/// A receipt for an in-memory permission request, never restored from history.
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
    /// Latest durable run; starting can precede admission of a new run ID.
    pub run: Option<ConversationRun>,
    pub attempt: Option<Attempt>,
    pub approval: Option<ConversationPermission>,
    pub error: Option<String>,
}

#[derive(Default)]
struct WorkerState {
    started: bool,
    finished: bool,
    finishing: bool,
    cleanup_required: bool,
    approval: Option<ConversationPermission>,
    error: Option<String>,
}

struct Answer {
    receipt: String,
    run_id: i64,
    response: ApprovalResponse,
}

struct WorkerExit {
    // Failed physical cleanup keeps the session reachable for an explicit retry.
    session: Option<ConversationSession>,
    error: Option<String>,
}

struct Worker {
    model: ModelId,
    stop: Arc<AtomicBool>,
    state: Arc<Mutex<WorkerState>>,
    answers: mpsc::SyncSender<Answer>,
    handle: Option<JoinHandle<WorkerExit>>,
    retained: Option<ConversationSession>,
    signal: Arc<Signal>,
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
        ensure!(!self.closed, "The conversation runtime has stopped");
        self.reap(id);
        ensure!(
            !self.workers.get(&id).is_some_and(Worker::active),
            "This conversation is already running or still needs cleanup"
        );
        if let Some(worker) = self.workers.get_mut(&id) {
            worker.join();
        }
        let conversation = store.conversation(id)?;
        ensure!(
            client.matches(&conversation.settings.model),
            "Choose the connection for this model and account"
        );
        let model = conversation.settings.model.clone();
        let state = Arc::new(Mutex::new(WorkerState::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let (answers, receiver) = mpsc::sync_channel(1);
        let worker_state = state.clone();
        let worker_stop = stop.clone();
        let signal = store.change_signal();
        let worker_signal = signal.clone();
        let path = store.path.clone();
        let handle = thread::Builder::new()
            .name(format!("conversation-{id}"))
            .spawn(move || {
                let signal = worker_signal;
                let mut session = match ConversationSession::start_selected(
                    store,
                    conversation,
                    &client,
                    &policy,
                    Some(&worker_stop),
                ) {
                    Ok(session) => session,
                    Err(error) => {
                        let error = format!("{error:#}");
                        let cleanup = Store::open(&path).and_then(|s| s.conversation_attempt(id));
                        let clean = cleanup.as_ref().is_ok_and(|a| {
                            a.as_ref().is_none_or(|a| {
                                a.ended_ms.is_some()
                                    && a.stop.as_ref().is_some_and(StopEvidence::confirmed)
                            })
                        });
                        {
                            let mut state = worker_state.lock().expect(
                                "Conversation state must not be used after a panicking update",
                            );
                            state.finished = true;
                            state.cleanup_required = !clean;
                        }
                        publish_error(&worker_state, &signal, &error);
                        return WorkerExit {
                            session: None,
                            error: Some(error),
                        };
                    }
                };
                let result = drive(
                    &mut session,
                    &worker_state,
                    &worker_stop,
                    &receiver,
                    &signal,
                );
                let execution_error = result.err().map(|e| format!("{e:#}"));
                let cleanup = session.close();
                let error = match &cleanup {
                    Ok(_) => execution_error,
                    Err(error) => Some(match execution_error {
                        Some(prior) => format!("{prior}\nCleanup: {error:#}"),
                        None => format!("Cleanup: {error:#}"),
                    }),
                };
                {
                    let mut state = worker_state
                        .lock()
                        .expect("Conversation state must not be used after a panicking update");
                    state.started = true;
                    state.finished = true;
                    state.cleanup_required = cleanup.is_err();
                    state.approval = None;
                    state.error.clone_from(&error);
                }
                signal.notify(ChangeKind::Overview);
                WorkerExit {
                    session: cleanup.err().map(|_| session),
                    error,
                }
            })?;
        self.workers.insert(
            id,
            Worker {
                model,
                stop,
                state,
                answers,
                handle: Some(handle),
                retained: None,
                signal,
            },
        );
        Ok(())
    }

    pub fn execution(&mut self, store: &Store, id: i64) -> Result<ConversationExecution> {
        self.reap(id);
        store.conversation(id)?;
        let attempt = store.conversation_attempt(id)?;
        let run = attempt
            .as_ref()
            .map(|a| store.conversation_run(a.id))
            .transpose()?
            .flatten();
        let worker = self.workers.get(&id);
        let active = worker.is_some_and(Worker::active);
        let stopping = worker.is_some_and(|w| w.stop.load(Ordering::Acquire));
        let state = worker
            .map(|w| {
                w.state.lock().map_err(|_| {
                    anyhow::anyhow!("Conversation state is unavailable after a failed update")
                })
            })
            .transpose()?;
        let approval = state
            .as_ref()
            .and_then(|s| s.approval.clone())
            .filter(|_| active && !stopping);
        let phase = if active {
            if state.as_ref().is_some_and(|s| s.cleanup_required) {
                ConversationPhase::CleanupRequired
            } else if stopping {
                ConversationPhase::Stopping
            } else if state.as_ref().is_some_and(|s| s.finishing) {
                ConversationPhase::Finishing
            } else if approval.is_some() {
                ConversationPhase::AwaitingApproval
            } else if state.as_ref().is_some_and(|s| s.started) {
                ConversationPhase::Running
            } else {
                ConversationPhase::Starting
            }
        } else if let Some(attempt) = &attempt {
            if attempt.ended_ms.is_none()
                || !attempt.stop.as_ref().is_some_and(StopEvidence::confirmed)
            {
                ConversationPhase::CleanupRequired
            } else if state.as_ref().is_some_and(|s| s.error.is_some()) {
                ConversationPhase::Failed
            } else {
                match attempt.outcome {
                    Some(Outcome::Succeeded) => ConversationPhase::Completed,
                    Some(Outcome::Cancelled) => ConversationPhase::Cancelled,
                    _ => ConversationPhase::Failed,
                }
            }
        } else if state.as_ref().is_some_and(|s| s.error.is_some()) {
            ConversationPhase::Failed
        } else {
            ConversationPhase::Idle
        };
        Ok(ConversationExecution {
            phase,
            active,
            run,
            attempt,
            approval,
            error: state.as_ref().and_then(|s| s.error.clone()),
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
        let _state = self
            .workers
            .get(&id)
            .map(|w| {
                w.state.lock().map_err(|_| {
                    anyhow::anyhow!("Conversation state is unavailable after a failed update")
                })
            })
            .transpose()?;
        store.send_conversation_message(id, client_id, text, source)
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
        ensure!(!self.closed, "The conversation runtime has stopped");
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
            approval.receipt == receipt && approval.run_id == run_id && !approval.answering,
            "This approval request changed or already has a response"
        );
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
        Ok(())
    }

    pub fn interrupt(&mut self, id: i64) -> Result<()> {
        let worker = self
            .workers
            .get(&id)
            .context("This conversation is not running")?;
        ensure!(worker.active(), "This conversation is not running");
        worker.stop.store(true, Ordering::Release);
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
                && w.model.provider == provider
                && account.is_none_or(|a| w.model.account == a)),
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
    }

    pub fn shutdown(&mut self) -> Result<()> {
        self.request_stop();
        let mut errors = Vec::new();
        for (&id, worker) in &mut self.workers {
            worker.join();
            if let Some(session) = &mut worker.retained {
                match session.close() {
                    Ok(_) => {
                        worker.retained = None;
                        if let Ok(mut state) = worker.state.lock() {
                            state.cleanup_required = false;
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
            Ok(exit) => {
                self.retained = exit.session;
                state.error = exit.error;
            }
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

fn publish_error(state: &Mutex<WorkerState>, signal: &Signal, error: &str) {
    state
        .lock()
        .expect("Conversation state must not be used after a panicking update")
        .error = Some(error.into());
    signal.notify(ChangeKind::Overview);
}

fn permission(approval: &ConversationApproval) -> Result<ConversationPermission> {
    let (kind, detail) = match &approval.request {
        NativeApproval::Codex(r) => (
            if r.method == "mcpServer/elicitation/request" {
                "mcp_elicitation"
            } else {
                "codex_approval"
            },
            json!({"method":r.method,"params":r.params}),
        ),
        NativeApproval::Claude(r) => (
            "claude_approval",
            json!({"turn_id":r.turn_id,"params":r.params}),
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

fn drive(
    session: &mut ConversationSession,
    state: &Mutex<WorkerState>,
    stop: &AtomicBool,
    answers: &mpsc::Receiver<Answer>,
    signal: &Signal,
) -> Result<()> {
    state
        .lock()
        .expect("Conversation state must not be used after a panicking update")
        .started = true;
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
