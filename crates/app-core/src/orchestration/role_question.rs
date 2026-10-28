//! Direct questions reuse role execution and restore the lead's idle boundary.
use super::workflow::Runner;
use super::{observe, storage, Action, Activity, Host, ModelRequest, Status, Workflow};
use crate::providers::{Client, Terminal};
use crate::{store, ModelCapabilities, Policy, Purpose, Store, TaskState};
use anyhow::{ensure, Context, Result};
use rusqlite::TransactionBehavior;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RoleQuestion {
    #[serde(default)]
    pub id: Option<i64>,
    pub call: i64,
    pub previous_action: Action,
    pub previous_source: ModelRequest,
    pub previous_state: TaskState,
}

impl Store {
    pub fn ask_role(&mut self, task_id: i64, revision: i64, call: i64, text: &str) -> Result<()> {
        ensure!(
            !text.trim().is_empty() && text.len() <= 64 * 1024,
            "Enter a question within 64 KiB"
        );
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let task = store::task(&tx, task_id)?;
        let mut flow = storage::read(&tx, task_id)?.context("The task has no conversation")?;
        ensure!(
            flow.revision == revision && flow.active.is_none() && flow.role_question.is_none(),
            "The task changed. Wait for the role to finish."
        );
        ensure!(
            flow.workspace_conflict.is_none(),
            "Review the changed files and choose Use current files first."
        );
        ensure!(
            task.state == TaskState::Completed
                || (matches!(task.state, TaskState::Ready | TaskState::Waiting)
                    && matches!(flow.action, Action::Ask { .. })),
            "Wait for the task to ask for input"
        );
        store::workspace_free(&tx, &task.workspace)?;
        ensure!(
            crate::limits::read(&tx, task_id)?.is_none()
                && crate::messages::outstanding(&tx, task_id)? == 0,
            "The task is handling another request"
        );
        let original = store::attempt(&tx, call)?;
        ensure!(
            original.task_id == task_id
                && original.question_for.is_none()
                && original.ended_ms.is_some()
                && original
                    .stop
                    .as_ref()
                    .is_some_and(crate::StopEvidence::confirmed),
            "This role call is not ready for questions"
        );
        ensure!(
            flow.calls.iter().any(|c| c.attempt_id == call),
            "The role call was not found"
        );
        let crew = crate::limits::effective_execution(&tx, task_id)?;
        let mut request = ModelRequest::configured(
            &crew,
            &original.assignment.role,
            original
                .assignment
                .crew
                .as_ref()
                .and_then(|c| c.function.as_deref()),
            text.trim().into(),
            "Answer a direct user question".into(),
        )?;
        request.purpose = Purpose::ReadOnly;
        let question_id = flow.revision;
        flow.role_question = Some(RoleQuestion {
            id: Some(question_id),
            call,
            previous_action: flow.action.clone(),
            previous_source: flow.source.clone(),
            previous_state: task.state,
        });
        flow.action = Action::Model {
            request: request.clone(),
        };
        flow.source = request;
        flow.checkpoint = store::latest_checkpoint(&tx, task_id)?.map(|c| c.id);
        storage::update(&tx, &mut flow)?;
        store::state(&tx, task_id, TaskState::Waiting)?;
        let mut entry =
            crate::timeline::entry(crate::timeline::TimelineKind::Task, "User question".into());
        entry.source = Some(crate::timeline::source(&tx, call)?);
        entry.detail = text.trim().into();
        entry.payload = Some(crate::timeline::TimelinePayload::RoleQuestion {
            id: question_id,
            question: text.trim().into(),
        });
        crate::timeline::append(&tx, task_id, entry)?;
        tx.commit()?;
        Ok(())
    }
}

pub(super) fn advance(
    store: &mut Store,
    flow: &mut Workflow,
    clients: &[Client],
    catalog: &[ModelCapabilities],
    policy: &Policy,
    host: &mut impl Host,
) -> Result<Status> {
    let Action::Model { request } = flow.action.clone() else {
        anyhow::bail!("The role question has no pending request");
    };
    ensure!(
        request.purpose == Purpose::ReadOnly,
        "Role questions must be read-only"
    );
    store.claim_workflow(flow)?;
    let mut runner = Runner {
        clients,
        policy,
        host,
    };
    let result = runner.execute(store, flow, request.clone(), None);
    let result = if result
        .as_ref()
        .is_err_and(|error| error.is::<crate::providers::ResumeUnavailable>())
    {
        flow.active = None;
        store.save_workflow(flow)?;
        store.claim_workflow(flow)?;
        runner.execute(store, flow, request, None)
    } else {
        result
    };
    let status = match result {
        Ok(result) => {
            flow.active = None;
            let question = flow
                .role_question
                .take()
                .context("The role question was lost")?;
            flow.action = question.previous_action;
            flow.source = question.previous_source;
            let interrupted = store.task(flow.task_id)?.state == TaskState::Interrupted;
            let tx = store
                .db
                .transaction_with_behavior(TransactionBehavior::Immediate)?;
            flow.checkpoint = store::latest_checkpoint(&tx, flow.task_id)?.map(|c| c.id);
            storage::update(&tx, flow)?;
            if !interrupted {
                store::state(&tx, flow.task_id, question.previous_state)?;
            }
            tx.commit()?;
            if interrupted {
                Status::Interrupted
            } else {
                if result.terminal != Terminal::Completed {
                    Status::Paused("The role response was interrupted".into())
                } else if question.previous_state == TaskState::Completed {
                    Status::Completed
                } else if let Action::Ask { question } = &flow.action {
                    Status::AwaitingInput(question.clone())
                } else {
                    Status::Paused("The role answered".into())
                }
            }
        }
        Err(error) => {
            if store::workspace_free(&store.db, &store.task(flow.task_id)?.workspace).is_ok() {
                flow.active = None;
                if let Some(changed) = error.downcast_ref::<store::WorkspaceChanged>() {
                    flow.workspace_conflict = Some(changed.checkpoint);
                }
                store.save_workflow(flow)?;
            }
            if let Some(limit) = error.downcast_ref::<crate::policy::QuotaLimitReached>() {
                store.ask_limit(flow, catalog, limit)?
            } else {
                Status::Paused(format!("{error:#}"))
            }
        }
    };
    observe(
        store,
        host,
        Activity::Status {
            task_id: flow.task_id,
            status: &status,
        },
    )?;
    Ok(status)
}
