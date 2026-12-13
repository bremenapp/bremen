//! One task's controller and worker. Every action must come from the current
//! runtime session, and one that names a revision must match it. A reply to a
//! provider request passes that provider's validator, and the app never picks an
//! answer itself. Instructions can accompany only a decline and are saved as a
//! message that follows it. File restore is refused while the task runs or after
//! it changed.
use super::cleanup;
use super::connection_retry::Retry;
use super::overview::{TaskStatusLabel, TaskStatusReason};
use super::recovery;
use super::runtime::TaskRuntime;
#[cfg(test)]
use super::tests;
use crate::providers::{ApprovalDecision, ApprovalResponse, NativeApproval};
use crate::{
    orchestration as flow, AgentStop, AgentTool, AgentToolRun, AgentToolStatus, Attempt,
    ModelCapabilities, Policy, ProcessOwner, PullRequestObservation, Store, TaskState,
};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, RwLock};
use std::thread::{self, JoinHandle};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeConfig {
    #[serde(deserialize_with = "crate::providers::deserialize_clients")]
    pub clients: Vec<flow::Client>,
    #[serde(
        default,
        deserialize_with = "crate::providers::catalog::deserialize_catalog"
    )]
    pub catalog: Vec<ModelCapabilities>,
    pub policy: Policy,
}

pub(super) struct RuntimeSettings {
    pub(super) metadata_policy: Option<crate::MetadataPolicy>,
    pub(super) connections: Arc<RwLock<crate::providers::ConnectionCache>>,
    pub(super) policy: Arc<RwLock<Policy>>,
}
impl RuntimeSettings {
    pub(super) fn new(config: RuntimeConfig) -> Self {
        Self {
            metadata_policy: None,
            connections: Arc::new(RwLock::new(crate::providers::ConnectionCache {
                clients: config.clients,
                catalog: config.catalog,
            })),
            policy: Arc::new(RwLock::new(config.policy)),
        }
    }
    pub(super) fn snapshot(&self) -> RuntimeConfig {
        let connections = self
            .connections
            .read()
            .expect("Runtime settings must not be used after a panicking update");
        RuntimeConfig {
            clients: connections.clients.clone(),
            catalog: connections.catalog.clone(),
            policy: self
                .policy
                .read()
                .expect("Runtime settings must not be used after a panicking update")
                .clone(),
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Prompt {
    pub id: u64,
    pub kind: &'static str,
    pub detail: Value,
    /// The provider request behind a native prompt; it decides which answers
    /// fit. It stays in the controller: snapshots carry `for_display` copies.
    #[serde(skip)]
    pub(super) approval: Option<NativeApproval>,
}
impl Prompt {
    /// The prompt as the page sees it, without the provider request.
    pub(super) fn for_display(&self) -> Self {
        Self {
            id: self.id,
            kind: self.kind,
            detail: self.detail.clone(),
            approval: None,
        }
    }
}

/// A failed model request that the provider's attempt sends again at `at_ms`,
/// or now when the provider gives no time.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct RequestRetry {
    pub provider: crate::providers::Provider,
    pub at_ms: Option<i64>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Snapshot {
    pub session: String,
    pub revision: u64,
    pub workflow_revision: i64,
    pub running: bool,
    pub retrying_connection: bool,
    pub connection_retry_at_ms: Option<i64>,
    /// The earliest wait of a run before it sends a failed model request
    /// again. A retry without a time goes now, so it comes first.
    pub request_retry: Option<RequestRetry>,
    pub cancelling: bool,
    pub recovering: bool,
    pub recovery: Option<ProcessOwner>,
    pub recovery_detail: Option<Value>,
    pub workspace_conflict: Option<i64>,
    pub pending: Option<Prompt>,
    pub requesting_role: Option<crate::RoleIdentity>,
    pub queued_requests: usize,
    pub running_commands: Vec<crate::RunningCommand>,
    /// Role calls working beside the Lead, oldest first.
    pub running_roles: Vec<crate::RunningRole>,
    /// Role calls asked to stop, alone or with the task, that have not
    /// ended yet; their rows say "Stopping…".
    pub stopping_roles: Vec<i64>,
    pub queued_roles: Vec<crate::QueuedRole>,
    /// Role calls the Lead's plan names next, not started or queued yet,
    /// while the task works (E16).
    pub planned_roles: Vec<crate::QueuedRole>,
    /// Role calls whose connection dropped: those still waiting show
    /// "Offline · retrying", and those that continued point at their new
    /// attempt (E64).
    pub offline_roles: Vec<crate::orchestration::OfflineRole>,
    pub status: Option<String>,
    pub lead_stop_reason: Option<crate::LeadStopReason>,
    /// The saved text of the Lead failure behind `lead_stop_reason`; unlike
    /// `status`, it survives a restart.
    pub lead_stop_detail: Option<String>,
    /// With a `signed_out` stop, the account the Lead ran on, for Reconnect.
    /// A passing check of that account after the stop clears both.
    pub lead_account: Option<String>,
    pub can_run: bool,
    pub can_resume: bool,
    /// Set while the task is stopped because Bremen closed, not by the user.
    pub quit_stop: Option<crate::QuitStop>,
    pub can_cancel: bool,
    /// The role call whose direct conversation stopped the Lead; the task
    /// waits for the user until a Lead message carries it.
    pub paused_for: Option<i64>,
    /// Direct conversations with role calls that the Lead has not received.
    pub direct_exchanges: Vec<flow::DirectExchange>,
    pub question: Option<String>,
    pub question_options: Vec<flow::QuestionOption>,
    /// With the open question: how many rounds the roles went on one point
    /// before the Lead stopped them to ask (E24).
    pub question_loop_rounds: Option<u32>,
    /// Set while the question is an Auto team proposal awaiting approval.
    pub team_proposal: Option<flow::TeamProposal>,
    /// The task's pinned team copy; it changes when a team is approved or handed over.
    pub crew: crate::CrewRef,
    /// The team the task's next calls run under, and its latest task-only
    /// model change: either changes what the team runs with. A switch made
    /// while the task runs reaches `crew` with the Lead's next turn.
    pub team: Option<crate::CrewRef>,
    pub model_change: i64,
    /// Auto's Lead has no approved team yet, so its work is choosing one.
    pub awaiting_team: bool,
    pub next_instruction: Option<String>,
    /// Structured quota details from the same read transaction as the revisions.
    /// Nil while the task waits for the reset; `waiting_limit` carries it then.
    pub limit_question: Option<crate::LimitQuestion>,
    /// The limit a waiting task waits on, so the wait can name its model and window.
    pub waiting_limit: Option<crate::LimitQuestion>,
    /// Other tasks waiting on a limit with the same cause, which one answer
    /// can also go to.
    pub same_cause_limits: Vec<crate::SameCauseLimit>,
    pub native_plan: Option<crate::NativePlan>,
    pub pending_messages: usize,
    /// The last `git push` in the task's app-managed worktree.
    pub push: Option<crate::PushResult>,
    /// Merge into main brought the branch into the local starting branch;
    /// cleared once the next message continues on a new branch.
    pub local_merge: Option<crate::LocalMerge>,
    pub pull_requests: Vec<PullRequestObservation>,
    /// While set, the worker waits for this reported quota reset (ms) and then
    /// retries in this app session. Closing the app abandons the wait.
    pub waiting_until: Option<i64>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    StopRole {
        session: String,
        revision: u64,
        attempt_id: i64,
    },
    EditPendingMessage {
        session: String,
        message_id: i64,
        expected_text: String,
        text: String,
    },
    DeletePendingMessage {
        session: String,
        message_id: i64,
        expected_text: String,
    },
    Message {
        session: String,
        message_id: String,
        text: String,
        #[serde(default)]
        reply_to: Option<i64>,
        /// A role call to write to directly instead of the Lead.
        #[serde(default)]
        to_attempt: Option<i64>,
        /// Wait for the Lead to wake instead of stopping it at its next safe
        /// boundary. Only a message to the Lead while the task works waits.
        #[serde(default)]
        queue: bool,
    },
    /// Move the task to a saved team, at any time (`Store::switch_task_team`).
    SwitchTeam {
        session: String,
        team: crate::CrewRef,
    },
    /// Send a queued message now, as if it had been sent without queueing.
    SendQueuedNow {
        session: String,
        message_id: i64,
        expected_text: String,
    },
    Run {
        session: String,
        revision: u64,
        workflow_revision: i64,
    },
    Resume {
        session: String,
        revision: u64,
        workflow_revision: i64,
        /// For a task Bremen's quit stopped: resume the Lead alone instead of
        /// starting the stopped role calls again (Hand back to Lead).
        #[serde(default)]
        hand_back: bool,
    },
    Answer {
        session: String,
        revision: u64,
        workflow_revision: i64,
        answer: String,
    },
    ApproveTeam {
        session: String,
        revision: u64,
        workflow_revision: i64,
        team: flow::TeamApproval,
    },
    AnswerLimit {
        session: String,
        revision: u64,
        workflow_revision: i64,
        choice: crate::LimitChoice,
        /// Also give the answer to the other tasks stopped by the same cause
        /// (`SameCauseLimit::answer`).
        #[serde(default)]
        same_cause: bool,
    },
    /// Move roles whose account signed out to other models for this task,
    /// then resume or run it (E51).
    ContinueOnModels {
        session: String,
        revision: u64,
        workflow_revision: i64,
        models: Vec<crate::RoleModelChoice>,
    },
    Recover {
        session: String,
        revision: u64,
        workflow_revision: i64,
        owner: ProcessOwner,
    },
    RestoreAttempt {
        session: String,
        revision: u64,
        workflow_revision: i64,
        checkpoint: i64,
        attempt_id: i64,
    },
    UndoWorkspaceRestore {
        session: String,
        revision: u64,
        workflow_revision: i64,
        checkpoint: i64,
        restore_checkpoint: i64,
    },
    ReconcileWorkspace {
        session: String,
        revision: u64,
        workflow_revision: i64,
        checkpoint: i64,
    },
    Cancel {
        session: String,
        revision: u64,
        workflow_revision: Option<i64>,
        owner: Option<ProcessOwner>,
    },
    RespondNative {
        session: String,
        revision: u64,
        request_id: u64,
        response: Value,
        #[serde(default)]
        instructions: Option<String>,
        /// Allow this push or PR request and the task's later ones.
        #[serde(default)]
        for_task: bool,
    },
    RespondElicitation {
        session: String,
        revision: u64,
        request_id: u64,
        decision: ElicitationDecision,
        #[serde(default)]
        content: Option<Value>,
    },
    Respond {
        session: String,
        revision: u64,
        request_id: u64,
        accept: bool,
    },
}
#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ElicitationDecision {
    Accept,
    Decline,
    Cancel,
}
impl From<ElicitationDecision> for ApprovalDecision {
    fn from(value: ElicitationDecision) -> Self {
        match value {
            ElicitationDecision::Accept => Self::Approve,
            ElicitationDecision::Decline => Self::Decline,
            ElicitationDecision::Cancel => Self::Cancel,
        }
    }
}
impl Action {
    pub(super) fn session(&self) -> &str {
        match self {
            Self::EditPendingMessage { session, .. }
            | Self::StopRole { session, .. }
            | Self::DeletePendingMessage { session, .. }
            | Self::SendQueuedNow { session, .. }
            | Self::SwitchTeam { session, .. }
            | Self::Message { session, .. }
            | Self::Run { session, .. }
            | Self::Resume { session, .. }
            | Self::Answer { session, .. }
            | Self::ApproveTeam { session, .. }
            | Self::AnswerLimit { session, .. }
            | Self::ContinueOnModels { session, .. }
            | Self::Recover { session, .. }
            | Self::RestoreAttempt { session, .. }
            | Self::UndoWorkspaceRestore { session, .. }
            | Self::ReconcileWorkspace { session, .. }
            | Self::Cancel { session, .. }
            | Self::RespondNative { session, .. }
            | Self::RespondElicitation { session, .. }
            | Self::Respond { session, .. } => session,
        }
    }
    pub(super) fn revision(&self) -> Option<u64> {
        match self {
            Self::Message { .. }
            | Self::SendQueuedNow { .. }
            | Self::SwitchTeam { .. }
            | Self::EditPendingMessage { .. }
            | Self::DeletePendingMessage { .. } => None,
            Self::StopRole { revision, .. }
            | Self::Run { revision, .. }
            | Self::Resume { revision, .. }
            | Self::Answer { revision, .. }
            | Self::ApproveTeam { revision, .. }
            | Self::AnswerLimit { revision, .. }
            | Self::ContinueOnModels { revision, .. }
            | Self::Recover { revision, .. }
            | Self::RestoreAttempt { revision, .. }
            | Self::UndoWorkspaceRestore { revision, .. }
            | Self::ReconcileWorkspace { revision, .. }
            | Self::Cancel { revision, .. }
            | Self::RespondNative { revision, .. }
            | Self::RespondElicitation { revision, .. }
            | Self::Respond { revision, .. } => Some(*revision),
        }
    }
    /// The provider request an answer is for.
    pub(super) fn request_id(&self) -> Option<u64> {
        match self {
            Self::RespondNative { request_id, .. }
            | Self::RespondElicitation { request_id, .. }
            | Self::Respond { request_id, .. } => Some(*request_id),
            _ => None,
        }
    }
}

#[derive(Default)]
pub(super) struct State {
    pub(super) task_id: i64,
    pub(super) changes: Option<Arc<crate::changes::Signal>>,
    pub(super) changed_ms: Option<i64>,
    pub(super) result_reason: Option<TaskStatusReason>,
    pub(super) revision: u64,
    pub(super) running: bool,
    pub(super) cancelling: bool,
    pub(super) recovering: bool,
    pub(super) closed: bool,
    pub(super) next_request: u64,
    pub(super) pending: Option<Prompt>,
    pub(super) queued_requests: usize,
    pub(super) answer: Option<ApprovalResponse>,
    pub(super) status: Option<StatusLine>,
    pub(super) waiting_until: Option<i64>,
    pub(super) retrying_connection: bool,
    pub(super) connection_retry_at_ms: Option<i64>,
    /// Request retry waits by attempt.
    pub(super) request_retries: std::collections::BTreeMap<i64, RequestRetry>,
    pub(super) reset_ms: Option<i64>,
    /// A Lead turn completed since the worker last looked; the connection
    /// retry counts its resumes from zero again.
    pub(super) lead_turn_completed: bool,
    /// The last request whose session ended before it was answered, so a
    /// later answer to it can say why it went nowhere.
    pub(super) exited_request: Option<u64>,
}
/// The worker's status: its own words, or a label with the error under it.
/// One value, so a label never outlives its text.
#[derive(Clone, Debug, Default)]
pub(super) struct StatusLine {
    pub(super) label: Option<TaskStatusLabel>,
    pub(super) text: Option<String>,
}
impl From<String> for StatusLine {
    fn from(text: String) -> Self {
        Self {
            label: None,
            text: Some(text),
        }
    }
}
impl From<&str> for StatusLine {
    fn from(text: &str) -> Self {
        text.to_owned().into()
    }
}
impl State {
    pub(super) fn changed(&mut self) {
        self.revision += 1;
        self.changed_ms = crate::store::now().ok();
        if let Some(changes) = &self.changes {
            changes.notify(&crate::changes::Change {
                kind: crate::changes::ChangeKind::Overview,
                tasks: Some(vec![self.task_id]),
            });
        }
    }
}
#[derive(Default)]
pub(super) struct Shared {
    pub(super) state: Mutex<State>,
    pub(super) ready: Condvar,
}
impl Shared {
    /// A panic while this lock was held poisons it. SQLite remains the source
    /// of truth and every action revalidates on receipt, so later readers,
    /// the worker's final status write and shutdown keep using the state
    /// instead of turning one caught panic into a runtime that cannot stop.
    #[expect(
        clippy::disallowed_methods,
        reason = "Shared control state must remain reachable for cancellation and worker finalization."
    )]
    pub(super) fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[derive(Default)]
pub(super) struct Execution {
    pub(super) shared: Arc<Shared>,
    // Shutdown must retain access to owned worker handles after a panic.
    pub(super) worker: Mutex<Option<JoinHandle<()>>>,
}

/// A view of a task owned by its application runtime.
pub struct TaskController {
    pub(super) store: Store,
    pub(super) session: String,
    pub(super) task_id: i64,
    pub(super) config: Arc<RuntimeSettings>,
    pub(super) execution: Arc<Execution>,
    // Compatibility constructor: this view also owns its application lifetime.
    pub(super) _owned_runtime: Option<TaskRuntime>,
}
impl TaskController {
    /// Open a standalone task. Dropping it shuts down its private runtime.
    /// Applications with replaceable views should use `TaskRuntime::open_task`.
    pub fn try_new(path: &Path, task_id: i64, config: RuntimeConfig) -> Result<Self> {
        let mut runtime = TaskRuntime::try_new(path, config)?;
        let mut controller = runtime.open_task(task_id)?;
        controller._owned_runtime = Some(runtime);
        Ok(controller)
    }
    /// Immutable identity of this view, separate from mutable execution state.
    pub fn session(&self) -> &str {
        &self.session
    }
    pub fn snapshot(&self) -> Result<Snapshot> {
        let store = &self.store;
        let state = self.execution.shared.lock();
        // Every Store read below uses this connection. Keep one committed DB
        // version while other connections update task, workflow and message rows.
        // Runtime state is separately guarded; actions still revalidate on receipt.
        let _read = store.db.unchecked_transaction()?;
        let task = store.task(self.task_id)?;
        #[cfg(test)]
        tests::after_task_read();
        let pending_messages = store.pending_messages(self.task_id)?;
        let flow = store
            .workflow(self.task_id)?
            .context("The task execution record was not found")?;
        let outstanding_messages = crate::messages::outstanding_after(
            &store.db,
            self.task_id,
            flow.consumed_user_message.unwrap_or(0),
        )?;
        let owner = recovery::owner(store, self.task_id)?;
        let idle = !state.closed
            && owner.is_none()
            && !state.running
            && flow.active.is_none()
            && matches!(task.state, TaskState::Ready | TaskState::Waiting);
        let limit = store.limit_question(self.task_id)?;
        let same_cause_limits = match &limit {
            Some(question) => crate::limits::same_cause(&store.db, self.task_id, question)?,
            None => Vec::new(),
        };
        // The Lead's question can be answered while only its roles still work.
        let roles_only =
            !state.closed && !state.cancelling && crate::store::roles_only(&store.db, &task)?;
        let roles_working = state.running && !state.cancelling;
        let queued_roles = if roles_working {
            store.queued_roles(self.task_id, &flow.queued)?
        } else {
            Vec::new()
        };
        let question =
            if (idle || roles_only) && limit.is_none() && flow.workspace_conflict.is_none() {
                match &flow.action {
                    flow::Action::Ask { question } => Some(question.clone()),
                    _ => None,
                }
            } else {
                None
            };
        let stopped = !((state.running && !state.retrying_connection)
            || limit.is_some()
            || matches!(task.state, TaskState::Interrupted | TaskState::Completed));
        let lead_stop = if stopped {
            store.lead_stop(self.task_id)?
        } else {
            None
        };
        let (signed_out, lead_account) = if stopped {
            store.sign_out(self.task_id, lead_stop.as_ref().map(|stop| stop.reason))?
        } else {
            (false, None)
        };
        let lead_stop =
            lead_stop.filter(|stop| stop.reason != crate::LeadStopReason::SignedOut || signed_out);
        Ok(Snapshot {
            session: self.session.clone(),
            revision: state.revision,
            workflow_revision: flow.revision,
            running: state.running,
            retrying_connection: state.retrying_connection,
            connection_retry_at_ms: state.connection_retry_at_ms,
            request_retry: state
                .request_retries
                .values()
                .min_by_key(|retry| retry.at_ms)
                .copied(),
            running_roles: if roles_working {
                store.running_roles(self.task_id)?
            } else {
                Vec::new()
            },
            stopping_roles: if state.running {
                store.stopping_roles(self.task_id)?
            } else {
                Vec::new()
            },
            offline_roles: flow.offline_roles.clone(),
            planned_roles: if roles_working {
                store.planned_roles(self.task_id, &queued_roles)?
            } else {
                Vec::new()
            },
            queued_roles,
            lead_stop_reason: lead_stop.as_ref().map(|stop| stop.reason),
            lead_stop_detail: lead_stop.and_then(|stop| stop.detail),
            lead_account,
            cancelling: state.cancelling,
            recovering: state.recovering,
            waiting_until: state.waiting_until,
            recovery: if state.running { None } else { owner },
            recovery_detail: if state.running {
                None
            } else {
                owner
                    .map(|owner| cleanup::recovered(store, owner))
                    .transpose()?
            },
            workspace_conflict: flow.workspace_conflict,
            pending: state.pending.as_ref().map(Prompt::for_display),
            requesting_role: if state.pending.is_some() || question.is_some() {
                store.requesting_role(
                    self.task_id,
                    state
                        .pending
                        .as_ref()
                        .and_then(|p| p.detail["attempt_id"].as_i64()),
                )?
            } else {
                None
            },
            queued_requests: state.queued_requests,
            running_commands: store.running_commands(self.task_id)?,
            status: if state.closed {
                Some("The app runtime has shut down".into())
            } else if state.cancelling && !state.running {
                Some(
                    if task.state == TaskState::Interrupted {
                        "Task execution cancelled"
                    } else {
                        "Cancellation saved. Confirm that file writes have stopped."
                    }
                    .into(),
                )
            } else if flow.workspace_conflict.is_some() {
                Some(flow::storage::WORKSPACE_CHANGED.into())
            } else if let Some(line) = &state.status {
                line.text.clone()
            } else {
                // An interrupted task needs no text: its state says it.
                match task.state {
                    TaskState::Blocked => Some("Confirm that file writes have stopped".into()),
                    TaskState::Completed => Some("Task completed".into()),
                    _ => None,
                }
            },
            quit_stop: if state.closed || state.running {
                None
            } else {
                store.quit_stop(self.task_id)?
            },
            can_resume: !state.closed
                && !state.running
                && owner.is_none()
                && task.state == TaskState::Interrupted
                && flow.workspace_conflict.is_none(),
            can_run: !state.closed
                && flow.workspace_conflict.is_none()
                && !state.running
                && owner.is_none()
                && limit.is_none()
                // A direct turn that failed to start can run again while
                // the Lead it paused still waits for the user.
                && (pending_messages != 0
                    || (idle && (question.is_none() || flow.direct.is_some()))),
            can_cancel: !state.closed
                && (state.running
                    || owner.is_some()
                    || flow.workspace_conflict.is_some()
                    || outstanding_messages != 0
                    || limit.is_some()),
            question_loop_rounds: question.as_ref().and(flow.question_loop_rounds),
            question_options: if question.is_some() {
                flow.question_options.clone()
            } else {
                vec![]
            },
            team_proposal: question.as_ref().and(flow.team_proposal.clone()),
            crew: flow.crew,
            team: task.crew,
            model_change: store.db.query_row(
                "SELECT coalesce(max(id),0) FROM task_model_changes WHERE task_id=?1",
                [self.task_id],
                |r| r.get(0),
            )?,
            awaiting_team: flow.awaiting_team(),
            next_instruction: if !state.closed
                && !state.running
                && owner.is_none()
                && flow.active.is_none()
                && task.state == TaskState::Completed
                && flow.workspace_conflict.is_none()
                && limit.is_none()
                && outstanding_messages == 0
            {
                flow.next_instruction.clone()
            } else {
                None
            },
            question,
            waiting_limit: limit.clone().filter(|question| question.waiting),
            same_cause_limits,
            limit_question: limit.filter(|question| !question.waiting),
            native_plan: if state.running && !state.recovering {
                crate::native_plan::native_plan(&store.db, &flow)?
            } else {
                None
            },
            pending_messages,
            paused_for: flow.paused_for,
            direct_exchanges: flow::direct_exchanges(&flow),
            push: flow.push,
            local_merge: flow.local_merge.filter(|m| !m.continued),
            pull_requests: flow.pull_requests,
        })
    }
    pub fn apply(&mut self, action: Action) -> Result<()> {
        self.apply_with_restore_cleanup(action, None)
    }

    pub(super) fn apply_with_restore_cleanup(
        &mut self,
        action: Action,
        cleanup: Option<&mut dyn FnMut() -> Result<()>>,
    ) -> Result<()> {
        ensure!(
            action.session() == self.session,
            "This request belongs to an earlier runtime. Refresh the view."
        );
        if let Action::Recover {
            revision,
            workflow_revision,
            owner,
            ..
        } = action
        {
            return self.start_recovery(revision, workflow_revision, owner);
        }
        let store = &mut self.store;
        let mut state = self.execution.shared.lock();
        ensure!(!state.closed, "The app runtime has shut down");
        let is_message = matches!(
            &action,
            Action::Message { .. } | Action::SendQueuedNow { .. }
        );
        // Before the revision check: the session that asked is gone, whatever
        // the view shows now.
        ensure!(
            action.request_id().is_none() || action.request_id() != state.exited_request,
            "The CLI exited before your answer reached it."
        );
        ensure!(
            action
                .revision()
                .is_none_or(|revision| state.revision == revision),
            "The task state changed. Choose again in the refreshed view."
        );
        match &action {
            Action::EditPendingMessage {
                message_id,
                expected_text,
                text,
                ..
            } => {
                store.change_pending_message(
                    self.task_id,
                    *message_id,
                    expected_text,
                    Some(text),
                )?;
                state.changed();
                return Ok(());
            }
            Action::DeletePendingMessage {
                message_id,
                expected_text,
                ..
            } => {
                store.change_pending_message(self.task_id, *message_id, expected_text, None)?;
                state.changed();
                return Ok(());
            }
            _ => {}
        }
        if let Action::SwitchTeam { team, .. } = &action {
            // The worker owns the saved workflow while it runs; its next Lead
            // turn seats the team. A reset wait ends, as its question went.
            store.switch_task_team(self.task_id, *team, !state.running)?;
            state.changed();
            self.execution.shared.ready.notify_all();
            return Ok(());
        }
        if let Action::SendQueuedNow {
            message_id,
            expected_text,
            ..
        } = &action
        {
            store.send_queued_now(self.task_id, *message_id, expected_text)?;
            state.changed();
            self.execution.shared.ready.notify_all();
            if state.running || recovery::owner(store, self.task_id)?.is_some() {
                return Ok(());
            }
        }
        if let Action::Message {
            message_id,
            text,
            reply_to,
            to_attempt,
            queue,
            ..
        } = &action
        {
            // Checked under the shared state, like the worker's last inbox
            // check: a message queued as the worker ends goes with that check.
            let queue = *queue && to_attempt.is_none() && reply_to.is_none() && state.running;
            let saved = match to_attempt {
                Some(call) => store.send_message_to(self.task_id, message_id, text, *call)?,
                None if queue => store.queue_message(self.task_id, message_id, text)?,
                None => store.send_message_at(self.task_id, message_id, text, *reply_to)?,
            };
            if !saved {
                return Ok(());
            }
            state.changed();
            // A worker waiting for a quota reset applies new input right away.
            self.execution.shared.ready.notify_all();
            if state.running || recovery::owner(store, self.task_id)?.is_some() {
                return Ok(());
            }
        }
        match action {
            Action::StopRole { attempt_id, .. } => {
                ensure!(
                    state.running && !state.cancelling,
                    "This task is no longer running"
                );
                store.stop_role(self.task_id, attempt_id)?;
                state.changed();
                self.execution.shared.ready.notify_all();
                return Ok(());
            }
            Action::Cancel {
                workflow_revision,
                owner: shown_owner,
                ..
            } => {
                let owner = if state.running {
                    None
                } else {
                    recovery::owner(store, self.task_id)?
                };
                ensure!(
                    (state.running && !state.cancelling)
                        || (!state.running && store.outstanding_messages(self.task_id)? != 0)
                        || owner.is_some()
                        || store
                            .workflow(self.task_id)?
                            .is_some_and(|flow| flow.workspace_conflict.is_some())
                        || store.limit_question(self.task_id)?.is_some(),
                    "There is no execution or message to cancel"
                );
                // Commit before acknowledging the click or waking the worker.
                if let Some(owner) = owner {
                    ensure!(
                        shown_owner == Some(owner),
                        "The termination confirmation target changed. Reload it."
                    );
                    store.cancel_recovered_task(
                        self.task_id,
                        workflow_revision
                            .context("Reload the task before stopping its previous run")?,
                        owner,
                    )?;
                } else if !state.recovering {
                    store.cancel_task(self.task_id)?;
                }
                state.cancelling = true;
                if state.pending.is_some() {
                    state.pending = None;
                    state.answer = Some(ApprovalDecision::Cancel.into());
                }
                state.changed();
                self.execution.shared.ready.notify_all();
                if let Some(owner) = owner {
                    let revision = state.revision;
                    let workflow_revision = store
                        .workflow(self.task_id)?
                        .context("missing recovery workflow")?
                        .revision;
                    drop(state);
                    return self.start_recovery(revision, workflow_revision, owner);
                }
                return Ok(());
            }
            Action::RespondNative {
                request_id,
                response,
                instructions,
                for_task,
                ..
            } => {
                let prompt = state
                    .pending
                    .as_ref()
                    .context("This request has already been handled")?;
                ensure!(
                    prompt.id == request_id && state.answer.is_none(),
                    "This request belongs to another execution"
                );
                ensure!(
                    !state.cancelling,
                    "A cancelled execution cannot be approved"
                );
                let approval = prompt
                    .approval
                    .as_ref()
                    .context("Choose a native approval option for this request")?;
                let response = if for_task {
                    let allowed = approval
                        .allowed_for_task()
                        .context("Allow for this task covers only a push or a PR request")?;
                    crate::push_permission::allow(&store.db, self.task_id)?;
                    allowed
                } else {
                    approval.choice_response(&response)?
                };
                if let Some(text) = instructions.filter(|text| !text.trim().is_empty()) {
                    ensure!(
                        response.decision == ApprovalDecision::Decline,
                        "Instructions can accompany only a declined request"
                    );
                    store.send_message_at(
                        self.task_id,
                        &format!("approval-{}-{request_id}", self.session),
                        &text,
                        None,
                    )?;
                }
                state.pending = None;
                state.answer = Some(response);
                state.changed();
                self.execution.shared.ready.notify_all();
                return Ok(());
            }
            Action::RespondElicitation {
                request_id,
                decision,
                content,
                ..
            } => {
                let prompt = state
                    .pending
                    .as_ref()
                    .context("This request has already been handled")?;
                let approval = prompt
                    .approval
                    .as_ref()
                    .filter(|approval| approval.takes_form());
                ensure!(
                    approval.is_some() && prompt.id == request_id && state.answer.is_none(),
                    "This form response belongs to another request"
                );
                ensure!(
                    !state.cancelling,
                    "A cancelled execution cannot be answered"
                );
                ensure!(
                    serde_json::to_vec(&content)?.len() <= 256 * 1024,
                    "The form response exceeds the input limit"
                );
                let decision = decision.into();
                if let Some(approval) = approval {
                    approval.validate_answer(decision, content.as_ref())?;
                }
                state.pending = None;
                state.answer = Some(ApprovalResponse {
                    decision,
                    content,
                    answered: None,
                });
                state.changed();
                self.execution.shared.ready.notify_all();
                return Ok(());
            }
            Action::Respond {
                request_id, accept, ..
            } => {
                let prompt = state
                    .pending
                    .as_ref()
                    .context("This request has already been handled")?;
                ensure!(
                    prompt.id == request_id && state.answer.is_none(),
                    "This request was already handled or belongs to another execution"
                );
                ensure!(
                    !state.cancelling,
                    "A cancelled execution cannot be approved"
                );
                let decision = if accept {
                    ApprovalDecision::Approve
                } else {
                    ApprovalDecision::Decline
                };
                if let Some(approval) = &prompt.approval {
                    approval.validate_answer(decision, None)?;
                }
                state.pending = None;
                state.answer = Some(decision.into());
                state.changed();
                self.execution.shared.ready.notify_all();
                return Ok(());
            }
            _ => {}
        }
        if state.running {
            // The running worker takes these. Each is committed before the
            // worker wakes, and core admission still checks what it starts.
            let taken = match &action {
                // The worker waits for the usage reset.
                Action::AnswerLimit {
                    workflow_revision,
                    choice,
                    ..
                } if state.waiting_until.is_some() => {
                    store.answer_limit(self.task_id, *workflow_revision, choice.clone())?;
                    true
                }
                // Roles still work. The worker reads the approval's message,
                // as it reads an answer, and starts the Lead's turn.
                Action::ApproveTeam {
                    workflow_revision,
                    team,
                    ..
                } if !state.recovering => {
                    let catalog = self.config.snapshot().catalog;
                    store.approve_team(self.task_id, *workflow_revision, team, &catalog)?;
                    true
                }
                _ => false,
            };
            if taken {
                state.changed();
                self.execution.shared.ready.notify_all();
                return Ok(());
            }
        }
        ensure!(!state.running, "Already running");
        ensure!(
            recovery::owner(store, self.task_id)?.is_none(),
            "Confirm the interrupted execution has stopped before running"
        );
        let mut saved = store
            .workflow(self.task_id)?
            .context("The task execution record was not found")?;
        match &action {
            Action::RestoreAttempt {
                workflow_revision,
                checkpoint,
                attempt_id,
                ..
            } => {
                ensure!(
                    saved.revision == *workflow_revision,
                    "The task changed. Reload it before restoring files"
                );
                store.restore_attempt_cleaning(self.task_id, *attempt_id, *checkpoint, cleanup)?;
                state.status = None;
                state.result_reason = None;
                state.changed();
                return Ok(());
            }
            Action::UndoWorkspaceRestore {
                workflow_revision,
                checkpoint,
                restore_checkpoint,
                ..
            } => {
                ensure!(
                    saved.revision == *workflow_revision,
                    "The task changed. Reload it before restoring files"
                );
                store.undo_workspace_restore_cleaning(
                    self.task_id,
                    *restore_checkpoint,
                    *checkpoint,
                    cleanup,
                )?;
                state.status = None;
                state.result_reason = None;
                state.changed();
                return Ok(());
            }
            _ => {}
        }
        if let Action::ReconcileWorkspace {
            workflow_revision,
            checkpoint,
            ..
        } = action
        {
            store.reconcile_workflow_workspace(self.task_id, workflow_revision, checkpoint)?;
            state.status = None;
            state.result_reason = None;
            state.changed();
            return Ok(());
        }
        if saved.workspace_conflict.is_some() {
            ensure!(
                is_message,
                "Review the changed files and choose Use current files first."
            );
            return Ok(());
        }
        match action {
            Action::Resume {
                workflow_revision,
                hand_back,
                ..
            } => {
                if hand_back {
                    store.hand_back_workflow(self.task_id, workflow_revision)?;
                } else {
                    store.resume_workflow(self.task_id, workflow_revision)?;
                }
                saved = store
                    .workflow(self.task_id)?
                    .context("The task execution record was not found")?;
            }
            Action::Message { .. } | Action::SendQueuedNow { .. } => {}
            Action::EditPendingMessage { .. } | Action::DeletePendingMessage { .. } => {
                unreachable!()
            }
            Action::Run {
                workflow_revision, ..
            } => ensure!(
                saved.revision == workflow_revision
                    && store.limit_question(self.task_id)?.is_none(),
                "The pending execution changed. Reload it."
            ),
            Action::Answer {
                workflow_revision,
                answer,
                ..
            } => {
                store.answer_workflow_at(self.task_id, Some(workflow_revision), &answer)?;
                saved = store
                    .workflow(self.task_id)?
                    .context("The task execution record was not found")?;
            }
            Action::AnswerLimit {
                workflow_revision,
                choice,
                ..
            } => {
                store.answer_limit(self.task_id, workflow_revision, choice)?;
                saved = store
                    .workflow(self.task_id)?
                    .context("The task execution record was not found")?;
            }
            Action::ContinueOnModels {
                workflow_revision,
                models,
                ..
            } => {
                let catalog = self.config.snapshot().catalog;
                store.continue_on_models(self.task_id, workflow_revision, &models, &catalog)?;
                saved = store
                    .workflow(self.task_id)?
                    .context("The task execution record was not found")?;
                // As the stop card's Resume or Retry would.
                if store.task(self.task_id)?.state == TaskState::Interrupted {
                    store.resume_workflow(self.task_id, saved.revision)?;
                    saved = store
                        .workflow(self.task_id)?
                        .context("The task execution record was not found")?;
                }
            }
            Action::ApproveTeam {
                workflow_revision,
                team,
                ..
            } => {
                // The approval saves its answer as a message, which starts the turn.
                let catalog = self.config.snapshot().catalog;
                store.approve_team(self.task_id, workflow_revision, &team, &catalog)?;
                saved = store
                    .workflow(self.task_id)?
                    .context("The task execution record was not found")?;
            }
            _ => unreachable!(),
        }
        if store.task(self.task_id)?.state == TaskState::Interrupted
            && store.pending_messages(self.task_id)? == 0
        {
            state.status = Some("Task stopped".into());
            state.changed();
            return Ok(());
        }
        ensure!(
            is_message
                || store.pending_messages(self.task_id)? != 0
                || (saved.active.is_none()
                    && (saved.direct.is_some()
                        || !matches!(saved.action, flow::Action::Ask { .. }))
                    && matches!(
                        store.task(self.task_id)?.state,
                        TaskState::Ready | TaskState::Waiting
                    )),
            "Confirm termination and resume the interrupted task before running"
        );
        #[expect(
            clippy::disallowed_methods,
            reason = "The owned worker handle must remain reachable for joining after a panic."
        )]
        if let Some(worker) = self
            .execution
            .worker
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            let _ = worker.join();
        }
        state.running = true;
        state.cancelling = false;
        state.status = None;
        state.result_reason = None;
        state.answer = None;
        state.changed();
        let (path, task_id, config, shared, mut revision) = (
            self.store.path.clone(),
            self.task_id,
            self.config.clone(),
            self.execution.shared.clone(),
            saved.revision,
        );
        let worker = thread::Builder::new()
            .name("app-task".into())
            .spawn(move || {
                let mut retry_delay = super::connection_retry::FIRST_RETRY_DELAY;
                let mut resumes = 0;
                loop {
                    #[expect(
                        clippy::disallowed_methods,
                        reason = "The task worker must finalize its state after a panic."
                    )]
                    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        let waiting_policy = config
                            .policy
                            .read()
                            .expect("Runtime settings must not be used after a panicking update")
                            .clone();
                        let status = run(&path, task_id, &config, shared.clone(), revision)?;
                        if let flow::Status::QuotaWait { resets_ms, reason } = &status {
                            if wait_for_reset(&shared, *resets_ms, reason, || {
                                *config.policy.read().expect(
                                    "Runtime settings must not be used after a panicking update",
                                ) != waiting_policy
                                    || Store::open(&path)
                                        .and_then(|store| store.limit_question(task_id))
                                        .map_or(true, |question| {
                                            question.is_none_or(|q| {
                                                !q.waiting || q.resets_ms != *resets_ms
                                            })
                                        })
                            }) {
                                // Cancellation or new input may have changed the workflow.
                                let current = Store::open(&path)
                                    .and_then(|store| store.workflow(task_id))
                                    .ok()
                                    .flatten();
                                if let Some(saved) = current {
                                    revision = saved.revision;
                                    return Ok::<_, anyhow::Error>(flow::Status::Advanced);
                                }
                            }
                        }
                        Ok(status)
                    }));
                    if std::mem::take(&mut shared.lock().lead_turn_completed) {
                        resumes = 0;
                        retry_delay = super::connection_retry::FIRST_RETRY_DELAY;
                    }
                    if matches!(result, Ok(Ok(flow::Status::Advanced))) {
                        continue;
                    }
                    let mut result_reason = match &result {
                        Ok(Ok(flow::Status::Paused(..))) | Ok(Err(_)) | Err(_) => {
                            Some(TaskStatusReason::Error)
                        }
                        Ok(Ok(flow::Status::Interrupted)) => Some(TaskStatusReason::Interrupted),
                        _ => None,
                    };
                    // A label names what happened; its text is only the
                    // underlying error, if there is one.
                    let labelled = |label, error: anyhow::Error| StatusLine {
                        label: Some(label),
                        text: Some(format!("{error:#}")),
                    };
                    let mut status: StatusLine = match result {
                        Ok(Ok(status)) => StatusLine::from(match status {
                            flow::Status::Completed => "Task completed".into(),
                            flow::Status::Interrupted => "Task interrupted".into(),
                            flow::Status::AwaitingInput(_) => "Awaiting a response".into(),
                            flow::Status::Paused(_, detail) => detail,
                            flow::Status::QuotaWait { reason, .. } => {
                                format!("Usage limit wait stopped: {reason}")
                            }
                            flow::Status::Advanced => unreachable!(),
                        }),
                        Ok(Err(error)) => flow::stopped_detail(&error).into(),
                        Err(_) => StatusLine {
                            label: Some(TaskStatusLabel::WorkerExited),
                            text: None,
                        },
                    };
                    match recovery::after_run(&path, task_id, shared.clone()) {
                        Ok(true) => {
                            match super::connection_retry::wait(
                                &path,
                                task_id,
                                &config,
                                shared.clone(),
                                &mut retry_delay,
                                &mut resumes,
                            ) {
                                Ok(Retry::Resume(next)) => {
                                    revision = next;
                                    continue;
                                }
                                // The saved stop reason and text say why.
                                Ok(Retry::Stop | Retry::GaveUp) => {}
                                Err(error) => {
                                    status = labelled(TaskStatusLabel::RetryFailed, error);
                                }
                            }
                        }
                        Ok(false) => {}
                        Err(error) => {
                            status = labelled(TaskStatusLabel::StopCheckFailed, error);
                        }
                    }
                    // Preparing the workspace can wait for a Git read on the host
                    // thread, which also takes the shared state, so it runs first.
                    // A message that arrives after this check is prepared by `run`.
                    let closed = shared.lock().closed;
                    let prepared = (|| -> Result<()> {
                        let mut store = Store::open(&path)?;
                        if !closed && store.pending_messages(task_id)? != 0 {
                            store.continue_git_workspace(task_id)?;
                        }
                        Ok(())
                    })();
                    let mut state = shared.lock();
                    // Serialize the final inbox check with receipt, so a message
                    // racing worker shutdown either joins this worker or starts the next.
                    if !state.closed {
                        let next = prepared.and_then(|()| -> Result<Option<i64>> {
                            let mut store = Store::open(&path)?;
                            // Nothing runs, so the Lead will not wake on its
                            // own: queued messages start its next turn.
                            if store.task(task_id)?.state != TaskState::Interrupted {
                                store.release_held_messages(task_id)?;
                            }
                            let mut saved = store.workflow(task_id)?.context("missing workflow")?;
                            Ok(store
                                .apply_pending_messages(&mut saved)?
                                .then_some(saved.revision))
                        });
                        match next {
                            Ok(Some(next)) => {
                                revision = next;
                                state.pending = None;
                                state.answer = None;
                                state.cancelling = false;
                                drop(state);
                                continue;
                            }
                            Ok(None) => {}
                            Err(error) => {
                                result_reason = Some(TaskStatusReason::Error);
                                status = labelled(TaskStatusLabel::MessageNotStarted, error);
                            }
                        }
                    }
                    state.running = false;
                    state.request_retries.clear();
                    state.waiting_until = None;
                    state.reset_ms = None;
                    state.pending = None;
                    state.queued_requests = 0;
                    state.answer = None;
                    state.status = Some(status);
                    state.result_reason = result_reason;
                    state.changed();
                    shared.ready.notify_all();
                    break;
                }
            });
        match worker {
            #[expect(
                clippy::disallowed_methods,
                reason = "Keep the owned worker handle reachable for shutdown."
            )]
            Ok(worker) => {
                *self
                    .execution
                    .worker
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner) = Some(worker)
            }
            Err(error) => {
                state.running = false;
                state.status = Some(error.to_string().into());
                state.result_reason = Some(TaskStatusReason::Error);
                state.changed();
                return Err(error.into());
            }
        }
        Ok(())
    }
}

/// Margin after the reported reset: provider usage counters can lag behind it.
pub(super) const RESET_MARGIN_MS: i64 = 5_000;
/// A reset already in the past still waits this long, avoiding a tight retry.
pub(super) const MIN_RETRY_MS: i64 = 30_000;

/// Wait in the live worker until the reported reset, a new message, cancellation
/// or app shutdown. Returns true when the worker should run its loop again; that
/// run re-checks fresh usage, applies messages and honours a saved cancellation.
pub(super) fn wait_for_reset(
    shared: &Shared,
    resets_ms: i64,
    reason: &str,
    changed: impl FnOnce() -> bool,
) -> bool {
    wait_for_reset_with_clock(
        shared,
        resets_ms,
        reason,
        changed,
        || {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as i64)
        },
        std::time::Duration::from_secs(30),
    )
}

pub(super) fn wait_for_reset_with_clock(
    shared: &Shared,
    resets_ms: i64,
    reason: &str,
    changed: impl FnOnce() -> bool,
    now: impl Fn() -> i64,
    clock_check_interval: std::time::Duration,
) -> bool {
    let wake = resets_ms
        .saturating_add(RESET_MARGIN_MS)
        .max(now().saturating_add(MIN_RETRY_MS));
    let mut state = shared.lock();
    if state.closed {
        return false;
    }
    // Receipt and policy notifications can precede this wait. Check durable
    // input and policy under the same lock used by their notifications.
    if state.cancelling || changed() {
        return true;
    }
    let messages = state.revision;
    state.waiting_until = Some(wake);
    state.reset_ms = Some(resets_ms);
    state.status = Some(
        format!("Waiting for the usage reset. Closing the app ends the wait: {reason}").into(),
    );
    state.changed();
    loop {
        let remaining = wake - now();
        // Any state change (message, cancel, close) ends the wait early.
        if state.closed || state.cancelling || remaining <= 0 || state.revision != messages + 1 {
            break;
        }
        state = shared
            .ready
            // Relative condition-variable waits do not follow wall-clock
            // corrections or suspended time on every platform. Recheck only
            // the clock; leave provider usage checks to the resumed worker.
            .wait_timeout(
                state,
                std::time::Duration::from_millis(remaining as u64).min(clock_check_interval),
            )
            .expect("Runtime state must not be poisoned")
            .0;
    }
    state.waiting_until = None;
    state.reset_ms = None;
    state.status = None;
    let resume = !state.closed;
    state.changed();
    resume
}

pub(super) fn run(
    path: &Path,
    task_id: i64,
    shared_config: &RuntimeSettings,
    shared: Arc<Shared>,
    mut revision: i64,
) -> Result<flow::Status> {
    let mut store = Store::open(path)?;
    store.live_policy = Some(shared_config.policy.clone());
    store.connections = shared_config.connections.clone();
    if let Some(policy) = &shared_config.metadata_policy {
        store.set_metadata_policy(policy.clone());
    }
    let mut config = shared_config.snapshot();
    let mut host = InteractiveHost {
        shared,
        input_request: None,
    };
    let mut saved = store
        .workflow(task_id)?
        .context("The task execution record was not found")?;
    ensure!(
        saved.revision == revision,
        "The task execution record changed"
    );
    store.continue_git_workspace(task_id)?;
    saved = store
        .workflow(task_id)?
        .context("The task execution record was not found")?;
    revision = saved.revision;
    {
        let state = host.shared.lock();
        if state.closed {
            return Ok(flow::Status::Interrupted);
        }
        if store.apply_pending_messages(&mut saved)? {
            revision = saved.revision;
        }
    }
    if store.task(task_id)?.state == TaskState::Interrupted {
        return Ok(flow::Status::Interrupted);
    }
    loop {
        {
            let state = host.shared.lock();
            if state.closed {
                return Ok(flow::Status::Interrupted);
            }
            let mut pending = store.workflow(task_id)?.context("missing workflow")?;
            if store.apply_pending_messages(&mut pending)? {
                revision = pending.revision;
            }
        }
        // Usage limits can change while a task runs; each step admits work
        // under the policy saved at that boundary. Running tasks keep their
        // selected clients: removal rejects those accounts, and later workers
        // snapshot the updated registry. No per-step client copy is needed.
        config.policy = shared_config
            .policy
            .read()
            .expect("Runtime settings must not be used after a panicking update")
            .clone();
        // A copy, so a turn never holds the lock the host updates through.
        let catalog = shared_config
            .connections
            .read()
            .expect("Runtime settings must not be used after a panicking update")
            .catalog
            .clone();
        let status = flow::advance_at(
            &mut store,
            task_id,
            &config.clients,
            &catalog,
            &config.policy,
            &mut host,
            Some(revision),
        )
        .unwrap_or_else(|error| {
            let _ = store.record_lead_error(task_id, &error);
            flow::Status::paused(&error)
        });
        // Input can arrive after the last boundary check, including during a
        // completion transaction. Drain it only after the old owner has stopped.
        let mut saved = store
            .workflow(task_id)?
            .context("The task execution record was not found")?;
        let applied = if !host.shared.lock().closed {
            store.apply_pending_messages(&mut saved)?
        } else {
            false
        };
        {
            let mut state = host.shared.lock();
            state.pending = None;
            state.answer = None;
            host.input_request = None;
            if store.task(task_id)?.state == TaskState::Waiting {
                state.cancelling = false;
            }
            state.changed();
        }
        if applied {
            revision = saved.revision;
            continue;
        }
        if status != flow::Status::Advanced {
            if status == flow::Status::Completed && store.merged_workspace_can_retire(task_id)? {
                store.retire_git_workspace(task_id)?;
            }
            return Ok(status);
        }
        revision = store
            .workflow(task_id)?
            .context("The task execution record was not found")?
            .revision;
    }
}

pub(super) struct InteractiveHost {
    pub(super) shared: Arc<Shared>,
    pub(super) input_request: Option<InputRequest>,
}
pub(super) struct InputRequest {
    pub(super) id: u64,
    pub(super) kind: &'static str,
    pub(super) approval: Option<NativeApproval>,
}
impl InteractiveHost {
    pub(super) fn native_approval(
        &mut self,
        request: NativeApproval,
    ) -> Result<Option<ApprovalResponse>> {
        ensure!(
            self.input_request
                .as_ref()
                .and_then(|input| input.approval.as_ref())
                .is_none_or(|pending| pending == &request),
            "This approval request belongs to another execution"
        );
        let accepted = self.poll_native(request.kind(), Some(&request), || Ok(request.detail()))?;
        if let Some(input) = &mut self.input_request {
            input.approval = Some(request);
        }
        if self.shared.lock().cancelling {
            return Ok(Some(ApprovalDecision::Cancel.into()));
        }
        Ok(accepted)
    }
    /// `retired` means the session ended before the request was answered.
    pub(super) fn native_approval_resolved(
        &mut self,
        request: NativeApproval,
        retired: bool,
    ) -> Result<()> {
        if self
            .input_request
            .as_ref()
            .and_then(|input| input.approval.as_ref())
            != Some(&request)
        {
            return Ok(());
        }
        let input = self
            .input_request
            .take()
            .expect("The resolved approval matches the current input request");
        let mut state = self.shared.lock();
        ensure!(
            state
                .pending
                .as_ref()
                .is_none_or(|pending| pending.id == input.id && pending.kind == input.kind),
            "The resolved approval request differs from the current input"
        );
        // A response can race the provider's cancellation. Both the displayed
        // prompt and that response belong only to this resolved permission.
        state.pending = None;
        state.answer = None;
        // A stopped task already refuses the answer with its own reason.
        if retired && !state.closed && !state.cancelling {
            state.exited_request = Some(input.id);
        }
        state.changed();
        self.shared.ready.notify_all();
        Ok(())
    }

    pub(super) fn request(&self, kind: &'static str, detail: Value) -> Result<Option<u64>> {
        self.request_prompt(kind, detail, None)
    }

    fn request_prompt(
        &self,
        kind: &'static str,
        detail: Value,
        approval: Option<&NativeApproval>,
    ) -> Result<Option<u64>> {
        ensure!(
            serde_json::to_vec(&detail)?.len() <= 256 * 1024,
            "The request exceeds the display limit. Execution stopped without approval."
        );
        let mut state = self.shared.lock();
        if state.closed || state.cancelling {
            return Ok(None);
        }
        ensure!(
            state.pending.is_none() && state.answer.is_none(),
            "Another request is being handled"
        );
        state.next_request += 1;
        state.pending = Some(Prompt {
            id: state.next_request,
            kind,
            detail,
            approval: approval.cloned(),
        });
        state.changed();
        self.shared.ready.notify_all();
        Ok(Some(state.next_request))
    }

    pub(super) fn poll_request(
        &mut self,
        kind: &'static str,
        detail: impl FnOnce() -> Result<Value>,
    ) -> Result<Option<bool>> {
        Ok(self
            .poll_response(kind, detail)?
            .map(|response| response.decision == ApprovalDecision::Approve))
    }

    pub(super) fn poll_response(
        &mut self,
        kind: &'static str,
        detail: impl FnOnce() -> Result<Value>,
    ) -> Result<Option<ApprovalResponse>> {
        self.poll_native(kind, None, detail)
    }

    pub(super) fn poll_native(
        &mut self,
        kind: &'static str,
        approval: Option<&NativeApproval>,
        detail: impl FnOnce() -> Result<Value>,
    ) -> Result<Option<ApprovalResponse>> {
        if self.input_request.is_none() {
            self.input_request =
                self.request_prompt(kind, detail()?, approval)?
                    .map(|id| InputRequest {
                        id,
                        kind,
                        approval: None,
                    });
        }
        ensure!(
            self.input_request
                .as_ref()
                .is_none_or(|request| request.kind == kind),
            "The input request type changed"
        );
        let mut state = self.shared.lock();
        let answer = if state.closed || state.cancelling {
            ApprovalDecision::Cancel.into()
        } else if let Some(answer) = state.answer.take() {
            answer
        } else {
            ensure!(
                state.pending.as_ref().map(|p| p.id)
                    == self.input_request.as_ref().map(|request| request.id),
                "The input request changed"
            );
            return Ok(None);
        };
        self.input_request = None;
        Ok(Some(answer))
    }

    pub(super) fn ask(&self, kind: &'static str, detail: Value) -> Result<bool> {
        if self.request(kind, detail)?.is_none() {
            return Ok(false);
        }
        let mut state = self.shared.lock();
        loop {
            if state.closed {
                state.pending = None;
                return Ok(false);
            }
            if let Some(answer) = state.answer.take() {
                return Ok(answer.decision == ApprovalDecision::Approve);
            }
            state = self
                .shared
                .ready
                .wait(state)
                .expect("Runtime state must not be poisoned");
        }
    }
}
impl flow::Host for InteractiveHost {
    fn activity(&mut self, activity: flow::Activity<'_>) {
        use crate::providers::{EventView, Provider, ProviderEvent};
        let (attempt, retry) = match activity {
            flow::Activity::Provider { attempt, event } => match event.view() {
                // A role's or question's turn says nothing about whether the
                // Lead's CLI works.
                EventView::TurnEnded { completed: true } if attempt.is_lead() => {
                    self.shared.lock().lead_turn_completed = true;
                    return;
                }
                EventView::RequestRetry { at_ms } => {
                    let provider = match event {
                        ProviderEvent::Codex(_) => Provider::Codex,
                        ProviderEvent::Claude(_) => Provider::Claude,
                    };
                    (attempt.id, Some(RequestRetry { provider, at_ms }))
                }
                EventView::RequestRetryEnded => (attempt.id, None),
                _ => return,
            },
            flow::Activity::Stopped { attempt, .. } => (attempt.id, None),
            _ => return,
        };
        let mut state = self.shared.lock();
        let changed = match retry {
            Some(retry) => state.request_retries.insert(attempt, retry) != Some(retry),
            None => state.request_retries.remove(&attempt).is_some(),
        };
        if changed {
            state.changed();
        }
    }
    fn approval_queue(&mut self, queued: usize) {
        let mut state = self.shared.lock();
        if state.queued_requests != queued {
            state.queued_requests = queued;
            state.changed();
        }
    }
    fn accepted_approval(&mut self, request: &NativeApproval) -> Result<Option<ApprovalResponse>> {
        let answered = self.shared.lock().answer.is_some();
        if answered
            && self
                .input_request
                .as_ref()
                .and_then(|r| r.approval.as_ref())
                == Some(request)
        {
            self.native_approval(request.clone())
        } else {
            Ok(None)
        }
    }
    fn approval_response(&mut self, request: &NativeApproval) -> Result<Option<ApprovalResponse>> {
        self.native_approval(request.clone())
    }
    fn approval_resolved(&mut self, request: &NativeApproval) -> Result<()> {
        self.native_approval_resolved(request.clone(), false)
    }
    fn approval_retired(&mut self, request: &NativeApproval) -> Result<()> {
        self.native_approval_resolved(request.clone(), true)
    }
    fn agent_stop(
        &mut self,
        attempt: &Attempt,
        turn: &str,
        tools: &[AgentToolRun],
    ) -> Result<Option<AgentStop>> {
        let Some(confirmed) = self.poll_request("agent_cleanup", || {
            // Full command inputs and outputs remain in the tool history. A
            // long successful turn must not exceed the permission UI's limit.
            let mut detail = cleanup::agent(tools);
            detail.as_object_mut().expect("The display detail was constructed as a JSON object").extend(json!({"attempt_id":attempt.id,"turn_id":turn,
                "tool_count":tools.len(),
                "executed_commands":tools.iter().filter(|r| r.status != AgentToolStatus::Declined && matches!(r.tool, AgentTool::Command { .. })).count(),
                "first_tool_id":tools.first().map(|r| r.id),
                "last_tool_id":tools.last().map(|r| r.id)}).as_object().expect("The display detail was constructed as a JSON object").clone());
            Ok(detail)
        })?
        else {
            return Ok(None);
        };
        Ok(Some(AgentStop {
            scope: crate::StopScope::AllWriters,
            attempt_id: attempt.id,
            turn_id: turn.into(),
            external_writers_stopped: confirmed,
            detail: if confirmed {
                "The user confirmed that external or detached writes started by unconfirmed turns have stopped"
            } else {
                "Could not confirm that external or detached writes have stopped"
            }
            .into(),
        }))
    }
    fn cancelled(&mut self, _: flow::Active) -> Result<bool> {
        let state = self.shared.lock();
        Ok(state.cancelling || state.closed)
    }
}
