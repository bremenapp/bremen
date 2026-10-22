//! Advance the lead's saved plan using attributed evidence, without a judgment call.
use super::*;
use rusqlite::Connection;

pub(super) fn exception(
    db: &Connection,
    crew: &CrewRevision,
    flow: &Workflow,
    attempt_id: i64,
    kind: &str,
    detail: &str,
) -> Result<(Action, String)> {
    let request = storage::lead_request(db, crew, flow,
        "Resolve the recorded exception against the user's requirements. Clarify ambiguity, reconcile review objections or revise the responsibility plan with a reason. Preserve valid work. Do not repeat completed actions on assumption.")?;
    audit(
        db,
        flow.task_id,
        Some(attempt_id),
        "orchestration_exception",
        &json!({"kind":kind,"role":flow.source.role,"detail":detail}),
    )?;
    Ok((
        Action::Model { request },
        format!("Plan exception ({kind}): {detail}"),
    ))
}

pub(super) fn after_result(
    db: &Connection,
    crew: &CrewRevision,
    flow: &Workflow,
    task: &Task,
    saved: &Checkpoint,
    attempt_id: i64,
) -> Result<(Action, String)> {
    let plan = crate::task_plan::read(db, task.id)?.context("missing responsibility plan")?;
    let role = &flow.source.role;
    if flow.check_repair_role.as_deref() == Some(role.as_str()) {
        return exception(db, crew, flow, attempt_id, "check_failure",
            "The autonomous repair did not produce passing supervised checks. Resolve the failed check before accepting this responsibility.");
    }
    let duty = plan
        .plan
        .responsibilities
        .iter()
        .find(|d| &d.role == role)
        .context("role has no assigned responsibility")?;
    let Some(next) = &duty.next else {
        return exception(db, crew, flow, attempt_id, "missing_next_step",
            "This older plan has no next step. Define the remaining chain; the result is unverified until its completion conditions are checked.");
    };
    // Dispatch to the assigned reviewer before accepting the producer's work.
    // Final completion still requires the independent review to have passed.
    let pending_review = duty.requires_review
        && matches!(next, NextStep::Role { role: target }
        if plan.plan.responsibilities.iter().any(|d| &d.role == target && d.purpose == Some(Purpose::Review)));
    if let Err(error) = crate::task_plan::ensure_responsibility(
        db,
        task,
        &saved.workspace_revision,
        &plan,
        role,
        pending_review,
    ) {
        // Only contract failures become plan exceptions; storage errors remain errors.
        if error.downcast_ref::<Rejected>().is_none() {
            return Err(error);
        }
        return exception(
            db,
            crew,
            flow,
            attempt_id,
            "completion_mismatch",
            &error.to_string(),
        );
    }
    let action = if matches!(next, NextStep::Complete) {
        if let Err(error) =
            crate::task_plan::ensure_responsibilities(db, task, &saved.workspace_revision, &plan)
        {
            if error.downcast_ref::<Rejected>().is_none() {
                return Err(error);
            }
            return exception(
                db,
                crew,
                flow,
                attempt_id,
                "completion_mismatch",
                &error.to_string(),
            );
        }
        match plan.plan.finish {
            PlanFinish::Lead => Action::Model { request: storage::lead_request(db, crew, flow,
                "All planned responsibilities have passing recorded evidence. Write the final self-contained response from the results and limitations. Report your completed lead responsibility and complete; additional work is needed only if you identify an exception.")? },
            PlanFinish::ReviewerReport => {
                if duty.purpose != Some(Purpose::Review) || Some(role.as_str()) == crew.config.orchestrator.as_deref() {
                    return exception(db, crew, flow, attempt_id, "completion_mismatch", "The plan requires the independent reviewer's final report.");
                }
                crate::task_plan::ensure_complete(db, task, &saved.workspace_revision)?;
                Action::Complete { assessment: plan.evidence.iter().find(|e| &e.role == role)
                    .context("missing reviewer evidence")?.assessment.clone() }
            }
        }
    } else {
        let NextStep::Role { role: next } = next else {
            unreachable!()
        };
        let target = plan
            .plan
            .responsibilities
            .iter()
            .find(|d| &d.role == next)
            .context("planned next role disappeared")?;
        let mut request = ModelRequest::configured(
            crew,
            next,
            target.function.as_deref(),
            format!(
                "{}\nCompletion criteria: {}",
                target.scope, target.acceptance
            ),
            if pending_review {
                "review the preceding result before accepting it"
            } else {
                "previous responsibility passed its recorded completion conditions"
            },
        )?;
        request.purpose = target.purpose.unwrap_or(Purpose::Work);
        request.validate(crew)?;
        Action::Model { request }
    };
    audit(
        db,
        task.id,
        Some(attempt_id),
        if pending_review {
            "planned_review"
        } else {
            "planned_handoff"
        },
        &json!({"plan_revision":plan.revision,"from":role,"next":next,"finish":plan.plan.finish,"action":action}),
    )?;
    Ok((action, String::new()))
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoutingObservation {
    pub kind: ObservationKind,
    pub attempt_id: i64,
    pub user_message_id: i64,
    pub evidence: String,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObservationKind {
    MissedEscalation,
    RejectedResult,
}

// Instrumentation must not add repair calls or block the user's actual work.
// Invalid optional labels are discarded; only linked observations are recorded.
pub(super) fn deserialize_observations<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> std::result::Result<Vec<RoutingObservation>, D::Error> {
    let raw = serde_json::Value::deserialize(d)?;
    Ok(raw
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| serde_json::from_value(v.clone()).ok())
        .take(16)
        .collect())
}

pub(super) fn observations(
    db: &Connection,
    task_id: i64,
    author: i64,
    items: &[RoutingObservation],
) -> Result<()> {
    if items.is_empty() {
        return Ok(());
    }
    let owner = attempt(db, author)?;
    let crew = crate::limits::effective_execution(db, task_id)?;
    if crew.config.orchestrator.as_deref() != Some(owner.assignment.role.as_str()) {
        return Ok(());
    }
    for item in items.iter().take(16) {
        if item.attempt_id >= author
            || item.evidence.trim().is_empty()
            || item.evidence.len() > 2048
        {
            continue;
        }
        let message: bool = db.query_row("SELECT EXISTS(SELECT 1 FROM user_messages WHERE task_id=?1 AND id=?2 AND status='applied')",
            rusqlite::params![task_id, item.user_message_id], |r| r.get(0))?;
        if !message {
            continue;
        }
        let eligible_kind = match item.kind {
            ObservationKind::MissedEscalation => "planned_handoff",
            ObservationKind::RejectedResult => "orchestration_completion",
        };
        let eligible: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM events WHERE task_id=?1 AND attempt_id=?2 AND (kind=?3 OR (?3='planned_handoff' AND kind='planned_review')) AND (?3!='orchestration_completion' OR json_extract(data,'$.checked_or_reviewed')=1))",
            rusqlite::params![task_id, item.attempt_id, eligible_kind], |r| r.get(0))?;
        if !eligible {
            continue;
        }
        let duplicate: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM events WHERE task_id=?1 AND kind='orchestration_observation' AND json_extract(data,'$.kind')=?2 AND json_extract(data,'$.attempt_id')=?3)",
            rusqlite::params![task_id, serde_json::to_value(item.kind)?.as_str(), item.attempt_id], |r| r.get(0))?;
        if !duplicate {
            audit(db, task_id, Some(author), "orchestration_observation", item)?;
        }
    }
    Ok(())
}
