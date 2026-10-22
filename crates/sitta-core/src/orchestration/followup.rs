//! Follow-ups reuse completed evidence only while its artifacts stay unchanged.
use super::*;
use rusqlite::{params, Connection, OptionalExtension, Transaction};

pub(crate) fn preserves_completion(
    db: &Connection,
    task_id: i64,
    assignment: &Assignment,
    boundary: Option<WorkflowBoundary>,
) -> Result<bool> {
    let Some(flow) = storage::read(db, task_id)? else {
        return Ok(false);
    };
    let Some(_) = flow.completed_followup else {
        return Ok(false);
    };
    let Action::Model { request } = &flow.action else {
        return Ok(false);
    };
    let crew = crate::limits::effective_execution(db, task_id)?;
    request.validate(&crew)?;
    ensure!(
        boundary.is_some_and(|b| b.revision == flow.revision && b.checkpoint == flow.checkpoint)
            && crew.config.orchestrator.as_deref() == Some(request.role.as_str())
            && request.assignment(flow.crew).same_execution(assignment),
        "completed follow-up must use its saved lead request"
    );
    Ok(true)
}

pub(super) fn accept(
    tx: Transaction<'_>,
    flow: &mut Workflow,
    task: &Task,
    saved: &Checkpoint,
    attempt_id: i64,
    decision: Decision,
) -> Result<()> {
    let id = flow
        .completed_followup
        .context("missing completed result")?;
    let owner = attempt(&tx, attempt_id)?;
    ensure!(
        owner.outcome == Some(Outcome::Succeeded)
            && owner.stop_requested.is_none()
            && owner.stop.as_ref().is_some_and(StopEvidence::confirmed),
        "completed follow-up requires a successfully stopped lead attempt"
    );
    ensure!(
        crate::messages::pending(&tx, task.id)? == 0,
        "new messages supersede this decision"
    );
    let raw: Option<String> = tx
        .query_row(
            "SELECT data FROM verifications WHERE id=?1 AND task_id=?2 AND valid=1",
            params![id, task.id],
            |r| r.get(0),
        )
        .optional()?;
    let verification: Verification = decode(raw.ok_or_else(|| {
        Rejected::new(
            Issue::Assessment,
            "prior completion is no longer valid; use work/check/complete with fresh evidence",
        )
    })?)?;
    ensure!(
        verification.workspace_revision == saved.workspace_revision,
        Rejected::new(
            Issue::Assessment,
            "completed files changed; reverify before replying as completed"
        )
    );
    if matches!(decision.action, Action::Reply) {
        let plan = crate::task_plan::read(&tx, task.id)?.context("missing completed plan")?;
        ensure!(
            Some(plan.crew) == task.crew,
            "completed plan belongs to another crew"
        );
        // The saved verification already certifies the original final owner.
        // A later Lead reply need not impersonate a reviewer-report completion.
        crate::task_plan::ensure_responsibilities(&tx, task, &saved.workspace_revision, &plan)
            .map_err(|e| Rejected::new(Issue::Assessment, e))?;
    }
    let mut next = flow.clone();
    match &decision.action {
        Action::Reply | Action::Ask { .. } => {
            ensure!(decision.plan.is_none() && decision.contribution.is_none(), Rejected::new(Issue::Format, "reply cannot change completed responsibilities; use work/check/complete for new scope"));
            if !matches!(decision.action, Action::Ask { .. }) {
                state(&tx, task.id, TaskState::Completed)?;
            }
        }
        _ => {
            return Err(Rejected::new(
                Issue::Format,
                "completed follow-up must reply or ask while preserving completed scope",
            )
            .into())
        }
    }
    crate::publication::accept_observation(
        &tx,
        &mut next,
        attempt_id,
        decision.pull_request.as_deref(),
    )
    .map_err(|e| Rejected::new(Issue::Format, e))?;
    super::accept_title(&tx, &mut next, attempt_id, decision.title.as_deref())?;
    super::routing::observations(&tx, task.id, attempt_id, &decision.routing_observations)?;
    notes::save(&tx, task.id, attempt_id, &decision.notes)?;
    next.action = decision.action.clone();
    next.consumed_user_message = flow.user_message;
    if decision.response.is_some() {
        next.last_response = decision.response.clone();
    }
    next.active = None;
    next.feedback.clear();
    next.decision_repair = None;
    next.checkpoint = Some(saved.id);
    let crew = crate::limits::effective_execution(&tx, task.id)?;
    next.next_instruction = super::conversation::suggestion(&crew, &next, &decision);
    let response_pending = super::conversation::queue(
        &crew,
        &mut next,
        &decision,
        attempt_id,
        matches!(decision.action, Action::Reply),
    )?;
    if response_pending {
        state(&tx, task.id, TaskState::Waiting)?;
    }
    storage::update(&tx, &mut next)?;
    crate::timeline::audit(
        &tx,
        task.id,
        Some(attempt_id),
        "decision_accepted",
        &json!({"action":decision.action,"continuing":false,"response":decision.response,"contribution":decision.contribution,"response_pending":response_pending}),
    )?;
    tx.commit()?;
    *flow = next;
    Ok(())
}
