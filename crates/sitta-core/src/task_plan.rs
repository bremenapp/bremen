//! Role responsibilities and their attributed results. The model chooses scope;
//! the store enforces crew requirements, ownership and current review evidence.
use crate::proposal::{Issue, Rejected};
use crate::{store::*, *};
use anyhow::{ensure, Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoleResponsibility {
    /// Planned successor or completion. Missing only in older plans.
    #[serde(default)]
    pub next: Option<NextStep>,
    /// Exact supervised checks required at the current artifact revision.
    #[serde(default)]
    pub checks: Vec<CommandRequest>,
    /// The lead chooses permissions for automatic dispatch, never the worker.
    #[serde(default)]
    pub purpose: Option<Purpose>,
    /// Existing crew function selected by Lead for automatic dispatch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub function: Option<String>,
    #[serde(default)]
    pub requires_review: bool,
    pub role: String,
    pub scope: String,
    pub acceptance: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum NextStep {
    Role { role: String },
    Complete,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OmittedRole {
    pub role: String,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskPlan {
    #[serde(default)]
    pub finish: PlanFinish,
    pub responsibilities: Vec<RoleResponsibility>,
    pub omitted: Vec<OmittedRole>,
    pub reason: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanFinish {
    #[default]
    Lead,
    ReviewerReport,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RoleEvidence {
    #[serde(default)]
    pub purpose: Option<Purpose>,
    pub role: String,
    pub attempt_id: i64,
    pub workspace_revision: String,
    /// Last settled command included in the model input, not a later observation.
    pub last_command: Option<i64>,
    #[serde(default)]
    pub last_tool: Option<i64>,
    pub assessment: Assessment,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TaskPlanState {
    #[serde(rename = "team")]
    pub crew: CrewRef,
    pub revision: i64,
    pub plan: TaskPlan,
    pub evidence: Vec<RoleEvidence>,
}

/// Provider-native progress for the active attempt and turn, separate from the
/// durable responsibility plan. Absence means the provider supplied no list.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NativePlan {
    pub attempt_id: i64,
    pub role: String,
    pub turn_id: String,
    pub steps: Vec<NativePlanStep>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NativePlanStep {
    pub step: String,
    pub status: NativePlanStatus,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NativePlanStatus {
    Pending,
    InProgress,
    Completed,
}

#[cfg(target_os = "macos")]
pub(crate) fn native_plan(
    db: &Connection,
    flow: &crate::orchestration::Workflow,
) -> Result<Option<NativePlan>> {
    let Some(crate::orchestration::ActiveStep::Model(id)) = flow.active else {
        return Ok(None);
    };
    let attempt = attempt(db, id)?;
    if attempt.ended_ms.is_some()
        || attempt.stop_requested.is_some()
        || attempt.task_id != flow.task_id
    {
        return Ok(None);
    }
    let state: Option<String> = db
        .query_row(
            "SELECT data FROM provider_states WHERE attempt_id=?1",
            [id],
            |r| r.get(0),
        )
        .optional()?;
    let Some(state) = state else { return Ok(None) };
    crate::providers::native_plan(&attempt, &state)
}

impl TaskPlan {
    pub(crate) fn validate(&self, crew: &CrewConfig) -> Result<()> {
        ensure!(
            !self.reason.trim().is_empty(),
            "a task plan requires a reason"
        );
        ensure!(
            !self.responsibilities.is_empty(),
            "a task plan requires a responsibility"
        );
        let mut roles = HashSet::new();
        for duty in &self.responsibilities {
            crew.role(&duty.role)?;
            if let Some(function) = duty.function.as_deref() {
                ensure!(
                    function != LEAD_CONVERSATION_FUNCTION,
                    "a responsibility cannot use the prose-only Lead conversation"
                );
                crew.execution_preferences(&duty.role, Some(function))?;
            }
            ensure!(
                duty.next.is_some(),
                "each responsibility requires a next role or complete"
            );
            ensure!(roles.insert(&duty.role), "duplicate planned role");
            ensure!(
                !duty.scope.trim().is_empty() && !duty.acceptance.trim().is_empty(),
                "a responsibility requires scope and acceptance criteria"
            );
        }
        for duty in &self.responsibilities {
            if let Some(NextStep::Role { role: next }) = &duty.next {
                ensure!(
                    next != &duty.role && self.responsibilities.iter().any(|d| &d.role == next),
                    "next must name another assigned role or complete"
                );
            }
            ensure!(
                duty.purpose != Some(Purpose::FollowUp),
                "a responsibility cannot use follow_up"
            );
        }
        // Normal flow is finite. Further repair/review cycles are exception plans.
        for start in &self.responsibilities {
            let mut visited = HashSet::new();
            let mut duty = start;
            while let Some(NextStep::Role { role: next }) = &duty.next {
                ensure!(
                    visited.insert(&duty.role),
                    "planned next steps form a cycle"
                );
                duty = self
                    .responsibilities
                    .iter()
                    .find(|d| &d.role == next)
                    .context("next role is not assigned")?;
            }
        }
        if self.finish == PlanFinish::ReviewerReport {
            ensure!(
                self.responsibilities
                    .iter()
                    .any(|d| d.purpose == Some(Purpose::Review)
                        && d.next == Some(NextStep::Complete)
                        && Some(d.role.as_str()) != crew.orchestrator.as_deref()),
                "reviewer_report requires an independent terminal reviewer"
            );
        }
        for omitted in &self.omitted {
            ensure!(
                !crew.role(&omitted.role)?.required,
                "a required crew role cannot be omitted"
            );
            ensure!(
                roles.insert(&omitted.role),
                "a role cannot be assigned and omitted"
            );
            ensure!(
                !omitted.reason.trim().is_empty(),
                "an omitted role requires a reason"
            );
        }
        ensure!(
            roles.len() == crew.roles.len(),
            "assign or explain omission of every crew role"
        );
        Ok(())
    }
}

pub(crate) fn read(db: &Connection, task_id: i64) -> Result<Option<TaskPlanState>> {
    let raw: Option<String> = db
        .query_row(
            "SELECT data FROM task_plans WHERE task_id=?1",
            [task_id],
            |r| r.get(0),
        )
        .optional()?;
    raw.map(decode).transpose()
}

fn save(db: &Connection, task_id: i64, plan: &TaskPlanState) -> Result<()> {
    db.execute("INSERT INTO task_plans VALUES(?1,?2) ON CONFLICT(task_id) DO UPDATE SET data=excluded.data",
        params![task_id, encode(plan)?])?;
    Ok(())
}

pub(crate) fn invalidate_evidence(db: &Connection, task_id: i64) -> Result<()> {
    if let Some(mut plan) = read(db, task_id)? {
        plan.evidence.clear();
        save(db, task_id, &plan)?;
    }
    db.execute(
        "UPDATE verifications SET valid=0 WHERE task_id=?1",
        [task_id],
    )?;
    Ok(())
}

pub(crate) fn authorize_role(db: &Connection, task: &Task, role: &str) -> Result<()> {
    let crew = crate::crews::revision(db, task.crew.context("task has no crew")?)?;
    // The orchestration role can be called to explain or amend a plan, including
    // when it has no deliverable of its own in that plan.
    if crew.config.orchestrator.as_deref() == Some(role) {
        return Ok(());
    }
    let state = read(db, task.id)?.ok_or_else(|| {
        Rejected::new(
            Issue::MissingPlan,
            "the orchestration role must assign responsibilities first",
        )
    })?;
    ensure!(
        Some(state.crew) == task.crew,
        "crew changed; replan responsibilities before execution"
    );
    ensure!(
        state.plan.responsibilities.iter().any(|d| d.role == role),
        "role has no responsibility in the current task plan"
    );
    Ok(())
}

fn apply_plan(
    db: &Connection,
    task: &Task,
    attempt: &Attempt,
    proposal: Option<&TaskPlan>,
) -> Result<Option<TaskPlanState>> {
    let crew = crate::crews::revision(db, task.crew.context("task has no crew")?)?;
    ensure!(
        attempt.assignment.crew.as_ref().map(|t| t.crew) == Some(crew.reference),
        "role evidence belongs to another crew revision"
    );
    let mut current = read(db, task.id)?;
    if let Some(proposal) = proposal {
        ensure!(
            crew.config.orchestrator.as_deref() == Some(&attempt.assignment.role),
            "only the crew's orchestration role may change responsibilities"
        );
        proposal.validate(&crew.config)?;
        if crate::orchestration::storage::read(db, task.id)?.is_some() {
            ensure!(
                proposal
                    .responsibilities
                    .iter()
                    .any(|d| Some(d.role.as_str()) == crew.config.orchestrator.as_deref()),
                Rejected::new(Issue::Plan, "the lead responsibility cannot be omitted")
            );
        }
        if current
            .as_ref()
            .is_some_and(|p| p.crew == crew.reference && p.plan == *proposal)
        {
            return Ok(current);
        }
        let revision = current
            .as_ref()
            .map_or(0, |p| p.revision)
            .checked_add(1)
            .context("task plan revision overflow")?;
        current = Some(TaskPlanState {
            crew: crew.reference,
            revision,
            plan: proposal.clone(),
            evidence: vec![],
        });
        audit(
            db,
            task.id,
            Some(attempt.id),
            "responsibilities_planned",
            &current,
        )?;
    }
    Ok(current)
}

/// A continuing work turn may update its allocation, but its contribution is
/// superseded by the next turn and must not become completion evidence.
pub(crate) fn continue_plan(
    db: &Connection,
    task: &Task,
    attempt: &Attempt,
    proposal: Option<&TaskPlan>,
) -> Result<()> {
    ensure!(
        attempt.task_id == task.id
            && attempt.ended_ms.is_none()
            && attempt.stop_requested.is_none(),
        "attempt cannot continue its task plan"
    );
    if let Some(mut current) = apply_plan(db, task, attempt, proposal)? {
        let previous = current.evidence.len();
        current
            .evidence
            .retain(|e| e.role != attempt.assignment.role);
        if proposal.is_some() || previous != current.evidence.len() {
            save(db, task.id, &current)?;
        }
    }
    Ok(())
}

/// Called in the same transaction that accepts a completed model decision.
pub(crate) fn accept(
    db: &Connection,
    task: &Task,
    attempt_id: i64,
    saved: &Checkpoint,
    input_command: Option<i64>,
    proposal: Option<&TaskPlan>,
    contribution: Option<&Assessment>,
) -> Result<()> {
    let attempt: Attempt = decode(db.query_row(
        "SELECT data FROM attempts WHERE id=?1",
        [attempt_id],
        |r| r.get(0),
    )?)?;
    ensure!(
        attempt.task_id == task.id
            && attempt.outcome == Some(Outcome::Succeeded)
            && attempt.stop_requested.is_none()
            && attempt.stop.as_ref().is_some_and(StopEvidence::confirmed),
        "role evidence requires a successfully completed attempt"
    );
    let crew = crate::crews::revision(db, task.crew.context("task has no crew")?)?;
    let mut current = apply_plan(db, task, &attempt, proposal)?;
    if let Some(assessment) = contribution {
        assessment.validate()?;
        let current = current.as_mut().ok_or_else(|| {
            Rejected::new(
                Issue::MissingPlan,
                "assign responsibilities before reporting a role result",
            )
        })?;
        ensure!(
            current.crew == crew.reference,
            "role result belongs to an old crew plan"
        );
        let role = &attempt.assignment.role;
        ensure!(
            current
                .plan
                .responsibilities
                .iter()
                .any(|d| &d.role == role),
            "role has no assigned responsibility"
        );
        ensure!(
            saved.attempt_id == Some(attempt_id),
            "role result does not match the model checkpoint"
        );
        let evidence = RoleEvidence {
            purpose: attempt.assignment.purpose,
            role: role.clone(),
            attempt_id,
            workspace_revision: saved.workspace_revision.clone(),
            last_command: input_command,
            last_tool: crate::agent_tools::last_tool(db, task.id)?,
            assessment: assessment.clone(),
        };
        current.evidence.retain(|e| &e.role != role);
        audit(
            db,
            task.id,
            Some(attempt_id),
            "responsibility_completed",
            &evidence,
        )?;
        current.evidence.push(evidence);
    }
    if let Some(current) = current {
        save(db, task.id, &current)?;
    }
    Ok(())
}

/// A new attempt supersedes that role's previous result even if it later fails.
pub(crate) fn invalidate_role(db: &Connection, task_id: i64, role: &str) -> Result<()> {
    if let Some(mut current) = read(db, task_id)? {
        let previous = current.evidence.len();
        current.evidence.retain(|e| e.role != role);
        if previous != current.evidence.len() {
            save(db, task_id, &current)?;
        }
    }
    Ok(())
}

/// This also guards the lower-level completion API; calling complete_task cannot
/// bypass responsibilities that an orchestrated task has already accepted.
pub(crate) fn ensure_complete(db: &Connection, task: &Task, revision: &str) -> Result<()> {
    let orchestrated: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM orchestrations WHERE task_id=?1)",
        [task.id],
        |r| r.get(0),
    )?;
    let Some(current) = read(db, task.id)? else {
        if orchestrated {
            return Err(
                Rejected::new(Issue::MissingPlan, "the task has no responsibility plan").into(),
            );
        }
        if let Some(crew) = task.crew {
            ensure!(
                !crate::crews::revision(db, crew)?
                    .config
                    .roles
                    .iter()
                    .any(|r| r.required),
                "required crew roles need a recorded responsibility plan"
            );
        }
        return Ok(());
    };
    ensure!(
        Some(current.crew) == task.crew,
        "task plan belongs to another crew revision"
    );
    let crew = crate::crews::revision(db, current.crew)?;
    if orchestrated {
        let saved = latest_checkpoint(db, task.id)?.context("missing completion checkpoint")?;
        let owner = saved.attempt_id.map(|id| attempt(db, id)).transpose()?;
        let lead = crew
            .config
            .orchestrator
            .as_deref()
            .context("a task requires a lead")?;
        let final_role = owner
            .as_ref()
            .context("completion requires a model checkpoint")?;
        let allowed = match current.plan.finish {
            PlanFinish::Lead => final_role.assignment.role == lead,
            PlanFinish::ReviewerReport => current.plan.responsibilities.iter().any(|d| {
                d.role == final_role.assignment.role
                    && d.purpose == Some(Purpose::Review)
                    && d.role != lead
                    && d.next == Some(NextStep::Complete)
            }),
        };
        ensure!(
            saved.workspace_revision == revision
                && allowed
                && final_role.outcome == Some(Outcome::Succeeded)
                && final_role
                    .stop
                    .as_ref()
                    .is_some_and(StopEvidence::confirmed),
            Rejected::new(
                Issue::UnfinishedRole,
                "completion must follow the plan's final response owner"
            )
        );
    }
    ensure_responsibilities(db, task, revision, &current)
}

pub(crate) fn ensure_responsibilities(
    db: &Connection,
    task: &Task,
    revision: &str,
    current: &TaskPlanState,
) -> Result<()> {
    for duty in &current.plan.responsibilities {
        ensure_responsibility(db, task, revision, current, &duty.role, false)?;
    }
    Ok(())
}

pub(crate) fn ensure_responsibility(
    db: &Connection,
    task: &Task,
    revision: &str,
    current: &TaskPlanState,
    role: &str,
    pending_review: bool,
) -> Result<()> {
    let duty = current
        .plan
        .responsibilities
        .iter()
        .find(|d| d.role == role)
        .context("role has no assigned responsibility")?;
    let result = current
        .evidence
        .iter()
        .find(|r| r.role == duty.role)
        .ok_or_else(|| {
            Rejected::new(
                Issue::UnfinishedRole,
                format!("responsibility is unfinished: {}", duty.role),
            )
        })?;
    // A reviewer must have actual review-purpose evidence for its own scope.
    // requires_review belongs to the producer and needs a different role.
    let reviewed = if duty.purpose == Some(Purpose::Review) {
        ensure!(
            result.purpose == Some(Purpose::Review),
            Rejected::new(
                Issue::UnfinishedRole,
                "planned reviewer requires review-purpose evidence"
            )
        );
        Some(result)
    } else {
        None
    };
    let independent = if duty.requires_review && !pending_review {
        Some(
            current
                .evidence
                .iter()
                .find(|r| r.role != duty.role && r.purpose == Some(Purpose::Review))
                .ok_or_else(|| {
                    Rejected::new(
                        Issue::UnfinishedRole,
                        format!(
                            "responsibility requires an independent review by another role: {}",
                            duty.role
                        ),
                    )
                })?,
        )
    } else {
        None
    };
    for result in reviewed.into_iter().chain(independent) {
        let source = attempt(db, result.attempt_id)?;
        ensure!(
            source.assignment.purpose == Some(Purpose::Review)
                && !source.assignment.writes_workspace
                && source.outcome == Some(Outcome::Succeeded)
                && source.stop.as_ref().is_some_and(StopEvidence::confirmed),
            Rejected::new(Issue::UnfinishedRole, "responsibility requires a successful review-purpose attempt with confirmed cleanup")
        );
        let mut tools = db.prepare(
                "SELECT t.data,a.data FROM agent_tools t JOIN attempts a ON a.id=t.attempt_id WHERE t.task_id=?1 AND t.id>?2 ORDER BY t.id",
            )?;
        let rows = tools.query_map(params![task.id, result.last_tool.unwrap_or(0)], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?;
        for row in rows {
            let (tool, owner) = row?;
            let tool: AgentToolRun = decode(tool)?;
            let owner: Attempt = decode(owner)?;
            // Judge actual tools and artifact revisions, not permission to
            // write. A successful inspection can reuse review evidence in a
            // Work call too. File changes, failed tools and unknown cleanup
            // still require renewed review.
            ensure!(
                owner.outcome == Some(Outcome::Succeeded)
                    && owner.stop.as_ref().is_some_and(StopEvidence::confirmed)
                    && tool.status == AgentToolStatus::Completed
                    && matches!(
                        tool.tool,
                        AgentTool::Command {
                            exit_code: Some(0),
                            ..
                        } | AgentTool::Subagent { .. }
                    ),
                Rejected::new(
                    Issue::UnfinishedRole,
                    "later native agent tools require renewed review"
                )
            );
        }
        ensure!(
            result.workspace_revision == revision,
            Rejected::new(
                Issue::UnfinishedRole,
                "reviewed artifacts changed; repeat the assigned review"
            )
        );
        let mut query = db.prepare("SELECT data FROM commands WHERE task_id=?1 AND id>?2")?;
        let runs = query.query_map(params![task.id, result.last_command.unwrap_or(0)], |r| {
            r.get::<_, String>(0)
        })?;
        for raw in runs {
            let run: CommandRun = decode(raw?)?;
            ensure!(
                run.outcome == Some(Outcome::Succeeded)
                    && run.stop.as_ref().is_some_and(StopEvidence::confirmed)
                    && run.final_revision.as_ref() == Some(&run.input_revision),
                Rejected::new(
                    Issue::UnfinishedRole,
                    "a later command requires renewed review"
                )
            );
        }
    }
    if !duty.checks.is_empty() {
        // Newest result wins; scan once even when a responsibility needs several checks.
        let mut remaining: Vec<_> = duty.checks.iter().collect();
        let mut query =
            db.prepare("SELECT data FROM commands WHERE task_id=?1 ORDER BY id DESC")?;
        for raw in query.query_map([task.id], |r| r.get::<_, String>(0))? {
            let run: CommandRun = decode(raw?)?;
            if remaining.iter().any(|required| **required == run.request) {
                ensure!(
                    run.outcome == Some(Outcome::Succeeded)
                        && run.stop.as_ref().is_some_and(StopEvidence::confirmed)
                        && run.input_revision == revision
                        && run.final_revision.as_deref() == Some(revision),
                    Rejected::new(
                        Issue::UnfinishedRole,
                        format!(
                            "required check has no current passing result: {}",
                            run.request.program.display()
                        )
                    )
                );
                remaining.retain(|required| **required != run.request);
                if remaining.is_empty() {
                    break;
                }
            }
        }
        ensure!(
            remaining.is_empty(),
            Rejected::new(
                Issue::UnfinishedRole,
                "a required check has no recorded result"
            )
        );
    }
    Ok(())
}

impl Store {
    pub fn task_plan(&self, task_id: i64) -> Result<Option<TaskPlanState>> {
        read(&self.db, task_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn required_custom_roles_cannot_be_omitted_and_optional_ones_need_reasons() -> Result<()> {
        let model = ModelId {
            provider: "fixture".into(),
            account: "local".into(),
            product: "fixture".into(),
            model: "fixture".into(),
        };
        let mut crew = CrewConfig::new("Fixture")?;
        crew.preferences.model = Preference::Fixed(model);
        crew.preferences.effort = Preference::Fixed(Effort::ModelDefined);
        crew.roles.push(CrewRole {
            requires_computer_use: false,
            conversation: None,
            symbol: RoleSymbol::Sparkles,
            effort_requires_selection: false,
            definition: None,
            id: "compatibility".into(),
            name: "Compatibility".into(),
            required: true,
            instructions: "Check existing callers".into(),
            execution: ExecutionOverrides::default(),
            functions: vec![],
        });
        let duty = |role: &str| RoleResponsibility {
            function: None,
            next: Some(NextStep::Complete),
            checks: vec![],
            purpose: None,
            requires_review: false,
            role: role.into(),
            scope: "Request scope".into(),
            acceptance: "Acceptance criteria".into(),
        };
        let mut plan = TaskPlan {
            finish: Default::default(),
            responsibilities: vec![duty("orchestrator")],
            omitted: crew
                .roles
                .iter()
                .filter(|r| r.id != "orchestrator")
                .map(|r| OmittedRole {
                    role: r.id.clone(),
                    reason: "Outside this task".into(),
                })
                .collect(),
            reason: "Task allocation".into(),
        };
        assert!(plan.validate(&crew).is_err());
        plan.omitted.retain(|r| r.role != "compatibility");
        // A required role must not disappear from both lists either.
        assert!(plan.validate(&crew).is_err());
        plan.responsibilities.push(duty("compatibility"));
        plan.validate(&crew)?;
        let mut function_plan = plan.clone();
        function_plan.responsibilities[1].function = Some("inspect".into());
        assert!(function_plan.validate(&crew).is_err());
        crew.functions.push(CrewFunction {
            id: "inspect".into(),
            name: "Inspect".into(),
            instructions: "Inspect existing callers".into(),
            execution: None,
        });
        crew.roles
            .last_mut()
            .unwrap()
            .functions
            .push("inspect".into());
        assert!(function_plan.validate(&crew).is_err());
        crew.functions[0].execution = Some(ExecutionOverrides::default());
        function_plan.validate(&crew)?;
        let mut invalid = plan.clone();
        invalid.responsibilities[0].next = None;
        assert!(invalid.validate(&crew).is_err());
        invalid.responsibilities[0].next = Some(NextStep::Role {
            role: "not-assigned".into(),
        });
        assert!(invalid.validate(&crew).is_err());
        invalid.responsibilities[0].next = Some(NextStep::Role {
            role: "compatibility".into(),
        });
        invalid.responsibilities[1].next = Some(NextStep::Role {
            role: "orchestrator".into(),
        });
        assert!(invalid.validate(&crew).is_err());
        let mut reviewed = plan.clone();
        reviewed.finish = PlanFinish::ReviewerReport;
        assert!(reviewed.validate(&crew).is_err());
        reviewed.responsibilities[0].requires_review = true;
        reviewed.responsibilities[1].purpose = Some(Purpose::Work);
        assert!(reviewed.validate(&crew).is_err());
        reviewed.responsibilities[1].purpose = Some(Purpose::Review);
        reviewed.validate(&crew)?;
        // Optional roles also need an explicit omission reason.
        let omitted = plan.omitted.pop().unwrap();
        assert!(plan.validate(&crew).is_err());
        plan.omitted.push(omitted);
        plan.omitted[0].reason.clear();
        assert!(plan.validate(&crew).is_err());
        plan.omitted[0].reason = "Not needed".into();
        plan.responsibilities.push(duty("compatibility"));
        assert!(plan.validate(&crew).is_err());
        Ok(())
    }
}
