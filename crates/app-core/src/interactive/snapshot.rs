//! Build one view of the task from a single store read and the locked worker state.
use super::cleanup;
use super::recovery;
use super::task_controller::{Prompt, RequestRetry, TaskController};
#[cfg(test)]
use super::tests;
use crate::{orchestration as flow, ProcessOwner, PullRequestObservation, TaskState};
use anyhow::{Context, Result};
use serde::Serialize;
use serde_json::Value;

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
    pub undelivered_request: Option<u64>,
    /// A persisted direct turn that can be started again without resending input.
    pub retry_direct: Option<i64>,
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
    /// Maximum UTF-8 bytes in a user message including review quotes.
    pub message_limit_bytes: usize,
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

impl TaskController {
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
            message_limit_bytes: crate::messages::MESSAGE_LIMIT,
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
            undelivered_request: state.undelivered_request,
            retry_direct: flow
                .direct
                .as_ref()
                .filter(|_| idle && limit.is_none() && flow.workspace_conflict.is_none())
                .map(|turn| turn.call),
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
}
