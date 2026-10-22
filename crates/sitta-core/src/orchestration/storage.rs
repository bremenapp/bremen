use super::*;
use rusqlite::{params, OptionalExtension, TransactionBehavior};

pub(super) enum Evidence<'a> {
    Commands(&'a [i64]),
    Assessment(&'a Assessment),
}

pub(crate) fn read(db: &rusqlite::Connection, id: i64) -> Result<Option<Workflow>> {
    let raw: Option<(i64, String)> = db
        .query_row(
            "SELECT revision,data FROM orchestrations WHERE task_id=?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    raw.map(|(revision, data)| {
        let mut value: Workflow = serde_json::from_str(&data)?;
        value.revision = revision;
        Ok(value)
    })
    .transpose()
}

fn writable(db: &rusqlite::Connection, id: i64) -> Result<Task> {
    let task = task(db, id)?;
    ensure!(matches!(task.state, TaskState::Ready | TaskState::Waiting),
        "stop and reconcile work, and explicitly resume cancellation before continuing orchestration");
    workspace_free(db, &task.workspace)?;
    Ok(task)
}

// Accepting a proposal and asking its author to repair it share the same saved
// execution boundary. Neither operation may conceal new work or unknown writers.
fn decision_boundary(
    db: &rusqlite::Connection,
    flow: &Workflow,
    attempt_id: i64,
    input_command: Option<i64>,
) -> Result<(Task, Checkpoint)> {
    let task = writable(db, flow.task_id)?;
    let previous = read(db, task.id)?.context("workflow disappeared")?;
    ensure!(
        previous.revision == flow.revision
            && matches!(previous.active, Some(ActiveStep::Model(id)) if id == attempt_id),
        "model decision belongs to another workflow dispatch"
    );
    ensure!(
        task.crew == Some(flow.crew),
        "crew changed during model execution"
    );
    let current_command: Option<i64> = db.query_row(
        "SELECT max(id) FROM commands WHERE task_id=?1",
        [task.id],
        |r| r.get(0),
    )?;
    ensure!(
        current_command == input_command,
        "commands changed after model input; inspect their results before continuing"
    );
    let saved = latest_checkpoint(db, task.id)?.context("missing model checkpoint")?;
    let latest: i64 = db.query_row(
        "SELECT max(id) FROM attempts WHERE task_id=?1",
        [task.id],
        |r| r.get(0),
    )?;
    ensure!(
        saved.attempt_id == Some(attempt_id)
            && latest == attempt_id
            && task_workspace_revision(db, &task.workspace)? == saved.workspace_revision,
        "model result was superseded or its artifacts changed"
    );
    Ok((task, saved))
}

// Older workflows did not retain their bootstrap request across role handoffs.
// Recover only the binding actually admitted for this pinned crew; historical
// attempts do not contain the model's alternative ordering, so never invent it.
fn previous_orchestration_request(
    db: &rusqlite::Connection,
    task_id: i64,
    crew: &CrewRevision,
    role: &str,
) -> Result<Option<ModelRequest>> {
    let mut query = db.prepare("SELECT data FROM attempts WHERE task_id=?1 ORDER BY id DESC")?;
    for data in query.query_map([task_id], |r| r.get::<_, String>(0))? {
        let attempt: Attempt = decode(data?)?;
        let assignment = attempt.assignment;
        let Some(binding) = assignment.crew else {
            continue;
        };
        if binding.crew != crew.reference || assignment.role != role {
            continue;
        }
        let (_, effort) = crew
            .config
            .configured_execution(role, binding.function.as_deref())?;
        return Ok(Some(ModelRequest {
            note_refs: vec![],
            speed: assignment
                .selection
                .as_ref()
                .map(|s| s.preferences.speed)
                .unwrap_or_default(),

            role: role.into(),
            function: binding.function,
            model: assignment.model,
            effort,
            purpose: assignment.purpose.unwrap_or(Purpose::Work),
            instructions: String::new(),
            reason: String::new(),
        }));
    }
    Ok(None)
}

pub(crate) fn update(db: &rusqlite::Connection, flow: &mut Workflow) -> Result<()> {
    if flow.next_instruction.is_some()
        && (!matches!(flow.action, Action::Complete { .. } | Action::Reply)
            || crate::messages::pending(db, flow.task_id)? != 0)
    {
        flow.next_instruction = None;
    }
    let next = flow
        .revision
        .checked_add(1)
        .context("workflow revision overflow")?;
    ensure!(
        db.execute(
            "UPDATE orchestrations SET revision=?2,data=?3 WHERE task_id=?1 AND revision=?4",
            params![flow.task_id, next, encode(flow)?, flow.revision]
        )? == 1,
        "orchestration changed; reload before dispatch"
    );
    flow.revision = next;
    audit(
        db,
        flow.task_id,
        None,
        "orchestration_updated",
        &json!({"revision":next,"active":flow.active}),
    )?;
    Ok(())
}

pub(super) fn lead_request(
    db: &rusqlite::Connection,
    crew: &CrewRevision,
    flow: &Workflow,
    instructions: &str,
) -> Result<ModelRequest> {
    let lead = crew
        .config
        .orchestrator
        .as_deref()
        .context("a task requires a lead")?;
    let previous = if flow.crew == crew.reference {
        let saved = flow
            .orchestration_request
            .as_ref()
            .filter(|r| r.role == lead);
        let source = (flow.source.role == lead).then_some(&flow.source);
        match saved.or(source) {
            Some(request) => Some(request.clone()),
            None => previous_orchestration_request(db, flow.task_id, crew, lead)?,
        }
    } else {
        None
    };
    let mut request = ModelRequest::configured(
        crew,
        lead,
        previous.as_ref().and_then(|r| r.function.as_deref()),
        instructions,
        "lead planning, exception handling or final response",
    )?;
    if let Some(previous) = previous.filter(|r| r.purpose != Purpose::FollowUp) {
        request.purpose = previous.purpose;
    }
    request.validate(crew)?;
    Ok(request)
}

impl Store {
    /// Persist user cancellation for the current owner, or invalidate an idle
    /// proposal atomically. It never supplies evidence that a writer stopped.
    pub fn cancel_task(&mut self, task_id: i64) -> Result<()> {
        self.cancel_task_inner(task_id, false)
    }
    pub(crate) fn cancel_task_on_shutdown(&mut self, task_id: i64) -> Result<()> {
        self.cancel_task_inner(task_id, true)
    }
    fn cancel_task_inner(&mut self, task_id: i64, allow_completed: bool) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let current = task(&tx, task_id)?;
        if allow_completed {
            if let Some(mut question) = crate::limits::read(&tx, task_id)? {
                workspace_free(&tx, &current.workspace)?;
                let mut flow = read(&tx, task_id)?.context("missing limited workflow")?;
                ensure!(flow.active.is_none(), "limit wait still owns an execution");
                question.waiting = false;
                tx.execute(
                    "UPDATE task_limits SET data=?2 WHERE task_id=?1",
                    params![task_id, encode(&question)?],
                )?;
                update(&tx, &mut flow)?;
                tx.commit()?;
                return Ok(());
            }
        }
        // Completion can commit before the worker clears its in-memory flag.
        if allow_completed
            && current.state == TaskState::Completed
            && crate::messages::outstanding(&tx, task_id)? == 0
        {
            return Ok(());
        }
        ensure!(
            current.state != TaskState::Completed
                || crate::messages::outstanding(&tx, task_id)? != 0,
            "completed task cannot be cancelled"
        );
        crate::messages::cancel_outstanding(&tx, task_id)?;
        let attempt: Option<i64> = tx
            .query_row(
                "SELECT attempt_id FROM leases WHERE task_id=?1",
                [task_id],
                |r| r.get(0),
            )
            .optional()?;
        let command: Option<i64> = tx
            .query_row(
                "SELECT command_id FROM command_leases WHERE task_id=?1",
                [task_id],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(id) = attempt {
            stop_attempt(&tx, id, Outcome::Cancelled)?;
        } else if let Some(id) = command {
            crate::command_store::stop_command(&tx, id, Outcome::Cancelled)?;
        } else {
            workspace_free(&tx, &current.workspace)?;
            let mut flow =
                read(&tx, task_id)?.context("task orchestration has not been initialized")?;
            tx.execute("DELETE FROM task_limits WHERE task_id=?1", [task_id])?;
            flow.active = Some(ActiveStep::Cancelled);
            flow.decision_repair = None;
            update(&tx, &mut flow)?;
            state(&tx, task_id, TaskState::Interrupted)?;
            audit(&tx, task_id, None, "user_cancelled", &())?;
        }
        tx.commit()?;
        Ok(())
    }
    pub fn workflow(&self, task_id: i64) -> Result<Option<Workflow>> {
        read(&self.db, task_id)
    }

    /// Start on the selected crew's orchestration role. This stores a supported
    /// host bootstrap choice; it does not invent a model or call one to choose it.
    pub fn start_workflow(&mut self, task_id: i64, bootstrap: ModelRequest) -> Result<Workflow> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let task = writable(&tx, task_id)?;
        let crew = crate::crews::revision(
            &tx,
            task.crew
                .context("select a crew before starting orchestration")?,
        )?;
        ensure!(
            crew.config.orchestrator.as_deref() == Some(bootstrap.role.as_str()),
            "bootstrap must use the crew's configured orchestration role"
        );
        bootstrap.validate(&crew)?;
        let saved = match latest_checkpoint(&tx, task_id)? {
            Some(saved) => saved,
            None => checkpoint(&tx, &task, None, Progress::default())?,
        };
        let value = Workflow {
            check_repair_role: None,
            pending_conversation: None,
            conversation_question: None,
            task_id,
            revision: 1,
            crew: crew.reference,
            checkpoint: Some(saved.id),
            action: Action::Model {
                request: bootstrap.clone(),
            },
            source: bootstrap.clone(),
            active: None,
            feedback: String::new(),
            verification: None,
            user_message: None,
            last_response: None,
            next_instruction: None,
            consumed_user_message: None,
            orchestration_request: Some(bootstrap),
            decision_repair: None,
            completed_followup: None,
            pull_request: None,
            title: None,
        };
        tx.execute(
            "INSERT INTO orchestrations VALUES(?1,1,?2)",
            params![task_id, encode(&value)?],
        )?;
        audit(&tx, task_id, None, "orchestration_started", &value.crew)?;
        tx.commit()?;
        Ok(value)
    }

    /// Persist cancellation at an idle boundary. The revision claim prevents
    /// cancelling a proposal another runner has already dispatched.
    pub(crate) fn cancel_workflow(&mut self, flow: &mut Workflow) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        writable(&tx, flow.task_id)?;
        crate::messages::cancel_outstanding(&tx, flow.task_id)?;
        let mut cancelled = flow.clone();
        cancelled.active = Some(ActiveStep::Cancelled);
        cancelled.decision_repair = None;
        update(&tx, &mut cancelled)?;
        state(&tx, flow.task_id, TaskState::Interrupted)?;
        audit(&tx, flow.task_id, None, "user_cancelled", &())?;
        tx.commit()?;
        *flow = cancelled;
        Ok(())
    }

    pub(crate) fn claim_workflow(&mut self, flow: &mut Workflow) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let task = writable(&tx, flow.task_id)?;
        ensure!(
            task.crew == Some(flow.crew),
            "crew changed; explicitly replan before continuing"
        );
        ensure!(
            latest_checkpoint(&tx, task.id)?.map(|c| c.id) == flow.checkpoint,
            "checkpoint changed; explicitly replan before continuing"
        );
        flow.active = Some(ActiveStep::Dispatching);
        update(&tx, flow)?;
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn save_workflow(&mut self, flow: &mut Workflow) -> Result<()> {
        self.save_workflow_with_check_return(flow, &[])
    }
    pub(crate) fn save_workflow_with_check_return(
        &mut self,
        flow: &mut Workflow,
        ids: &[i64],
    ) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let task = task(&tx, flow.task_id)?;
        ensure!(
            task.crew == Some(flow.crew),
            "crew changed during orchestration"
        );
        let saved = latest_checkpoint(&tx, task.id)?;
        let previous = read(&tx, task.id)?.context("workflow disappeared")?;
        if let Some(ActiveStep::Model(id)) = previous.active {
            if !matches!(flow.active, Some(ActiveStep::Model(_))) {
                let owner = attempt(&tx, id)?;
                let checkpoint_owner = if super::conversation::is_assignment(&owner.assignment) {
                    let pending = previous
                        .pending_conversation
                        .as_ref()
                        .context("missing accepted Lead decision")?;
                    ensure!(
                        saved.as_ref().map(|c| c.id) == previous.checkpoint,
                        "Lead checkpoint changed during conversation"
                    );
                    pending.attempt_id
                } else {
                    id
                };
                ensure!(
                    saved.as_ref().and_then(|c| c.attempt_id) == Some(checkpoint_owner),
                    "checkpoint changed after the model response; explicitly replan"
                );
                let latest: i64 = tx.query_row(
                    "SELECT max(id) FROM attempts WHERE task_id=?1",
                    [task.id],
                    |r| r.get(0),
                )?;
                ensure!(
                    latest == id,
                    "another model ran after this response; explicitly replan"
                );
                workspace_free(&tx, &task.workspace)?;
            }
        }
        flow.checkpoint = saved.map(|c| c.id);
        update(&tx, flow)?;
        if let Action::Model { request } = &flow.action {
            crate::timeline::check_handoff(&tx, flow.task_id, ids, request, true)?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Accept a model decision, its plan and role evidence under one revision.
    pub(crate) fn accept_workflow_decision(
        &mut self,
        flow: &mut Workflow,
        attempt_id: i64,
        input_command: Option<i64>,
        mut decision: Decision,
    ) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (task, saved) = decision_boundary(&tx, flow, attempt_id, input_command)?;
        notes::authorize(&tx, flow, attempt_id, &mut decision.action)?;
        if let Some(verification) = flow.completed_followup {
            let preserve = match &decision.action {
                Action::Reply => true, // Invalid completed replies receive repair feedback.
                Action::Ask { .. } if decision.plan.is_none() && decision.contribution.is_none() => {
                    tx.query_row("SELECT EXISTS(SELECT 1 FROM verifications WHERE id=?1 AND task_id=?2 AND valid=1 AND json_extract(data,'$.workspace_revision')=?3)",
                        params![verification, task.id, saved.workspace_revision], |r| r.get::<_, bool>(0))?
                }
                _ => false,
            };
            if preserve {
                return super::followup::accept(tx, flow, &task, &saved, attempt_id, decision);
            }
            // Changed artifacts or requirements return to normal validation,
            // including a question asked after editing the completed result.
            crate::task_plan::invalidate_evidence(&tx, task.id)?;
        }
        ensure!(
            !matches!(decision.action, Action::Reply),
            Rejected::new(
                Issue::Format,
                "reply requires an unchanged completed follow-up"
            )
        );
        let mut result_feedback = None;
        let crew = crate::limits::effective_execution(&tx, task.id)?;
        let lead = crew
            .config
            .orchestrator
            .as_deref()
            .context("a task requires a lead")?;
        let owner = attempt(&tx, attempt_id)?;
        let worker = owner.assignment.role != lead;
        let concern = decision
            .notes
            .iter()
            .any(|n| matches!(n, WorkNote::Question { .. } | WorkNote::Concern { .. }));
        let mut completed_role = false;
        if worker {
            let exception = match &decision.action {
                _ if concern => Some("role_question_or_concern"),
                Action::Ask { .. } => Some("role_question"),
                Action::Model { request }
                    if request.role == lead && decision.contribution.is_none() =>
                {
                    Some("role_escalation")
                }
                Action::Model { request }
                    if request.role != owner.assignment.role && decision.contribution.is_none() =>
                {
                    Some("review_rejection_or_disagreement")
                }
                _ => None,
            };
            if let Some(kind) = exception {
                let detail = serde_json::to_string(
                    &json!({"action":decision.action,"response":decision.response,"notes":decision.notes}),
                )?;
                let (action, feedback) =
                    super::routing::exception(&tx, &crew, flow, attempt_id, kind, &detail)?;
                decision.action = action;
                // Keep attributed completed work for the lead to resolve the
                // exception. This branch never advances the plan automatically.
                result_feedback = Some(feedback);
            } else {
                match &mut decision.action {
                    Action::Model { request } if request.role == owner.assignment.role => {
                        decision.contribution = None;
                    }
                    Action::Check {
                        on_failure,
                        on_success,
                        ..
                    } => {
                        let planned = crate::task_plan::read(&tx, task.id)?.is_some_and(|p| {
                            p.plan
                                .responsibilities
                                .iter()
                                .any(|d| d.role == owner.assignment.role && d.next.is_some())
                        });
                        let lead_request = lead_request(&tx, &crew, flow,
                            "The role could not satisfy its checks. Resolve the failure or revise the plan using recorded results.")?;
                        // A read-only reviewer cannot repair code. A work role gets one
                        // attempt at autonomous repair; this is an escalation boundary,
                        // not a task-wide retry or work limit.
                        *on_failure = if planned
                            && flow.check_repair_role.as_deref()
                                != Some(owner.assignment.role.as_str())
                            && owner.assignment.purpose == Some(Purpose::Work)
                        {
                            flow.source.clone()
                        } else {
                            lead_request.clone()
                        };
                        *on_success = Some(Box::new(lead_request));
                    }
                    Action::Complete { assessment } => {
                        if decision.contribution.is_none() {
                            decision.contribution = Some(assessment.clone());
                        }
                        completed_role = true;
                    }
                    Action::Model { .. } => completed_role = true,
                    _ => {}
                }
            }
        }
        crate::task_plan::accept(
            &tx,
            &task,
            attempt_id,
            &saved,
            input_command,
            decision.plan.as_ref(),
            decision.contribution.as_ref(),
        )?;
        if completed_role {
            let (action, feedback) =
                super::routing::after_result(&tx, &crew, flow, &task, &saved, attempt_id)?;
            decision.action = action;
            result_feedback = Some(feedback);
        }
        match &decision.action {
            Action::Ask { .. } => {}
            Action::Reply => unreachable!(),
            Action::Model { request } => {
                crate::task_plan::authorize_role(&tx, &task, &request.role)?
            }
            Action::Check {
                on_failure,
                on_success,
                ..
            } => {
                ensure!(
                    crate::task_plan::read(&tx, task.id)?.is_some(),
                    Rejected::new(
                        Issue::MissingPlan,
                        "assign responsibilities before checking"
                    )
                );
                crate::task_plan::authorize_role(&tx, &task, &on_failure.role)?;
                if let Some(next) = on_success {
                    crate::task_plan::authorize_role(&tx, &task, &next.role)?;
                }
            }
            Action::Complete { .. } => {
                crate::task_plan::ensure_complete(&tx, &task, &saved.workspace_revision)?;
            }
        }
        if worker
            && decision.response.is_none()
            && matches!(
                decision.action,
                Action::Complete { .. } | Action::Check { .. }
            )
            && crate::task_plan::read(&tx, task.id)?.is_some_and(|p| {
                p.plan.finish == PlanFinish::ReviewerReport
                    && p.plan.responsibilities.iter().any(|d| {
                        d.role == owner.assignment.role
                            && d.purpose == Some(Purpose::Review)
                            && d.next == Some(NextStep::Complete)
                    })
            })
        {
            // A reviewer-report ending must never reuse another role's prose.
            decision.response = decision.contribution.as_ref().map(|a| {
                std::iter::once(a.summary.as_str())
                    .chain(std::iter::once(a.evidence.as_str()))
                    .chain(a.limitations.iter().map(String::as_str))
                    .collect::<Vec<_>>()
                    .join("\n\n")
            });
        }
        let mut next = flow.clone();
        if !worker
            || matches!(&decision.action, Action::Model { request } if request.role != owner.assignment.role)
        {
            next.check_repair_role = None;
        }
        if crew.config.orchestrator.as_deref() == Some(flow.source.role.as_str()) {
            next.orchestration_request = Some(flow.source.clone());
        }
        next.completed_followup = None;
        crate::publication::accept_observation(
            &tx,
            &mut next,
            attempt_id,
            decision.pull_request.as_deref(),
        )
        .map_err(|e| Rejected::new(Issue::Format, e))?;
        super::accept_title(&tx, &mut next, attempt_id, decision.title.as_deref())?;
        super::routing::observations(
            &tx,
            flow.task_id,
            attempt_id,
            &decision.routing_observations,
        )?;
        notes::save(&tx, flow.task_id, attempt_id, &decision.notes)?;
        next.next_instruction = super::conversation::suggestion(&crew, &next, &decision);
        next.action = decision.action.clone();
        next.consumed_user_message = flow.user_message;
        if decision.response.is_some() {
            next.last_response = decision.response.clone();
        }
        next.active = None;
        next.feedback = result_feedback.unwrap_or_default();
        next.decision_repair = None;
        next.verification = None;
        next.checkpoint = Some(saved.id);
        let response_pending =
            super::conversation::queue(&crew, &mut next, &decision, attempt_id, false)?;
        update(&tx, &mut next)?;
        crate::timeline::audit(
            &tx,
            flow.task_id,
            Some(attempt_id),
            "decision_accepted",
            &json!({"action":decision.action,"continuing":next.active.is_some(),"response":decision.response,"contribution":decision.contribution,"response_pending":response_pending}),
        )?;
        tx.commit()?;
        *flow = next;
        Ok(())
    }

    /// Store feedback only after a successful, fully stopped attempt. The failed
    /// acceptance transaction has rolled back every proposed action and result.
    pub(crate) fn reject_workflow_decision(
        &mut self,
        flow: &mut Workflow,
        attempt_id: i64,
        input_command: Option<i64>,
        response: &str,
        error: &Rejected,
    ) -> Result<()> {
        ensure!(
            response.len() <= DECISION_LIMIT,
            "rejected decision exceeds the transport limit"
        );
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (task, saved) = decision_boundary(&tx, flow, attempt_id, input_command)?;
        ensure!(
            crate::messages::pending(&tx, task.id)? == 0,
            "new user messages supersede model response repair"
        );
        let owner = attempt(&tx, attempt_id)?;
        ensure!(
            owner.task_id == task.id
                && owner.outcome == Some(Outcome::Succeeded)
                && owner.stop_requested.is_none()
                && owner.stop.as_ref().is_some_and(StopEvidence::confirmed),
            "response repair requires a successfully completed attempt"
        );
        ensure!(
            owner
                .assignment
                .same_execution(&flow.source.assignment(flow.crew)),
            "response repair changed the admitted execution"
        );
        let crew = crate::limits::effective_execution(&tx, flow.task_id)?;
        if crew.config.orchestrator.as_deref() != Some(owner.assignment.role.as_str())
            && matches!(error.issue, Issue::Assessment | Issue::UnfinishedRole)
        {
            let (action, feedback) = super::routing::exception(
                &tx,
                &crew,
                flow,
                attempt_id,
                "completion_mismatch",
                &error.reason,
            )?;
            let mut next = flow.clone();
            next.action = action;
            next.feedback = feedback;
            next.active = None;
            next.checkpoint = Some(saved.id);
            next.decision_repair = None;
            next.verification = None;
            next.check_repair_role = None;
            update(&tx, &mut next)?;
            tx.commit()?;
            *flow = next;
            return Ok(());
        }
        let request = flow.source.clone();
        // Repair belongs to this author. Availability and quota are checked anew;
        // failure cannot authorize another model for this feedback.
        request.validate(&crate::limits::effective_execution(&tx, flow.task_id)?)?;
        let repair =
            DecisionRepair::new(flow.decision_repair.as_ref(), attempt_id, error, response);
        let mut next = flow.clone();
        next.action = Action::Model { request };
        // Keep a stopped dispatch marker on repetition so older readers that
        // do not know decision_repair cannot execute the saved request either.
        next.active = repair.repeated.then_some(ActiveStep::Dispatching);
        next.checkpoint = Some(saved.id);
        if next.completed_followup.is_none() {
            next.verification = None;
        }
        // Retain earlier feedback (such as a user's answer or a failed check).
        // The rejected response and its reason are separate prompt data.
        next.decision_repair = Some(repair);
        update(&tx, &mut next)?;
        crate::timeline::audit(
            &tx,
            task.id,
            Some(attempt_id),
            "decision_rejected",
            &json!({"reason":error.reason, "repeated":next.decision_repair.as_ref().unwrap().repeated}),
        )?;
        tx.commit()?;
        *flow = next;
        Ok(())
    }

    /// Save a same-role continuation while the native connection still owns the
    /// workspace. A continuing turn cannot certify its role as finished.
    pub(crate) fn continue_workflow_decision(
        &mut self,
        flow: &mut Workflow,
        attempt_id: i64,
        input_command: Option<i64>,
        mut decision: Decision,
    ) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        notes::authorize(&tx, flow, attempt_id, &mut decision.action)?;
        ensure!(
            crate::messages::pending(&tx, flow.task_id)? == 0,
            "new user messages require a fresh decision"
        );
        let task = task(&tx, flow.task_id)?;
        let owner = attempt(&tx, attempt_id)?;
        owns_lease(&tx, &owner)?;
        ensure!(
            task.state == TaskState::Running && task.crew == Some(flow.crew),
            "task cannot continue its native session"
        );
        let previous = read(&tx, task.id)?.context("workflow disappeared")?;
        ensure!(
            previous.revision == flow.revision
                && matches!(previous.active, Some(ActiveStep::Model(id)) if id == attempt_id),
            "model continuation belongs to another dispatch"
        );
        let current_command: Option<i64> = tx.query_row(
            "SELECT max(id) FROM commands WHERE task_id=?1",
            [task.id],
            |r| r.get(0),
        )?;
        ensure!(
            current_command == input_command,
            "commands changed after model input; inspect their results before continuing"
        );
        let saved = latest_checkpoint(&tx, task.id)?.context("missing model checkpoint")?;
        ensure!(
            saved.attempt_id == Some(attempt_id)
                && task_workspace_revision(&tx, &task.workspace)? == saved.workspace_revision,
            "model continuation artifacts changed"
        );
        let Action::Model { request } = &decision.action else {
            anyhow::bail!("continuation must request another model turn");
        };
        request.validate(&crate::limits::effective_execution(&tx, flow.task_id)?)?;
        ensure!(
            owner
                .assignment
                .same_execution(&request.assignment(flow.crew)),
            "native continuation changed execution settings"
        );
        crate::task_plan::continue_plan(&tx, &task, &owner, decision.plan.as_ref())?;
        crate::task_plan::authorize_role(&tx, &task, &request.role)?;
        let mut next = flow.clone();
        next.source = request.clone();
        next.completed_followup = None;
        crate::publication::accept_observation(
            &tx,
            &mut next,
            attempt_id,
            decision.pull_request.as_deref(),
        )
        .map_err(|e| Rejected::new(Issue::Format, e))?;
        super::accept_title(&tx, &mut next, attempt_id, decision.title.as_deref())?;
        super::routing::observations(
            &tx,
            flow.task_id,
            attempt_id,
            &decision.routing_observations,
        )?;
        notes::save(&tx, flow.task_id, attempt_id, &decision.notes)?;
        next.action = decision.action;
        next.consumed_user_message = flow.user_message;
        if decision.response.is_some() {
            next.last_response = decision.response.clone();
        }
        next.feedback.clear();
        next.decision_repair = None;
        next.verification = None;
        next.checkpoint = Some(saved.id);
        update(&tx, &mut next)?;
        crate::timeline::audit(
            &tx,
            flow.task_id,
            Some(attempt_id),
            "decision_accepted",
            &json!({"action":next.action,"continuing":next.active.is_some(),"response":decision.response,"contribution":decision.contribution}),
        )?;
        tx.commit()?;
        *flow = next;
        Ok(())
    }

    pub(crate) fn advance_planned_checks(
        &mut self,
        flow: &mut Workflow,
        ids: &[i64],
    ) -> Result<Option<Status>> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let task = writable(&tx, flow.task_id)?;
        let crew = crate::limits::effective_execution(&tx, task.id)?;
        if crew.config.orchestrator.as_deref() == Some(flow.source.role.as_str())
            || !crate::task_plan::read(&tx, task.id)?.is_some_and(|p| {
                p.plan
                    .responsibilities
                    .iter()
                    .any(|d| d.role == flow.source.role && d.next.is_some())
            })
        {
            return Ok(None);
        }
        let saved = latest_checkpoint(&tx, task.id)?.context("missing check checkpoint")?;
        check_workflow_boundary(
            &tx,
            task.id,
            saved.id,
            Some(WorkflowBoundary {
                checkpoint: flow.checkpoint,
                revision: flow.revision,
            }),
        )?;
        let verified = crate::command_store::record_command_verification(
            &tx,
            task.id,
            ids,
            "planned responsibility checks",
        )?;
        let attempt_id = saved
            .attempt_id
            .context("checks require an attributed result")?;
        let mut next = flow.clone();
        // The just-recorded checks close the role's single autonomous repair.
        next.check_repair_role = None;
        let (action, feedback) =
            super::routing::after_result(&tx, &crew, &next, &task, &saved, attempt_id)?;
        next.action = action;
        next.active = None;
        next.feedback = feedback;
        next.verification = Some(verified);
        update(&tx, &mut next)?;
        let completed = matches!(next.action, Action::Complete { .. });
        if completed {
            // The reviewer assessed the artifacts before these commands ran.
            // Complete from their recorded results, never pretend the earlier
            // assessment observed later commands or add a model call to do so.
            complete_task(&tx, task.id, verified)?;
        }
        if let Action::Model { request } = &next.action {
            crate::timeline::check_handoff(&tx, task.id, ids, request, false)?;
        }
        tx.commit()?;
        *flow = next;
        Ok(Some(if completed {
            Status::Completed
        } else {
            Status::Advanced
        }))
    }

    pub(crate) fn continue_after_checks(
        &mut self,
        flow: &mut Workflow,
        ids: &[i64],
        request: ModelRequest,
    ) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let task = writable(&tx, flow.task_id)?;
        ensure!(task.crew == Some(flow.crew), "crew changed during checks");
        let saved = latest_checkpoint(&tx, task.id)?.context("missing check checkpoint")?;
        check_workflow_boundary(
            &tx,
            task.id,
            saved.id,
            Some(WorkflowBoundary {
                checkpoint: flow.checkpoint,
                revision: flow.revision,
            }),
        )?;
        request.validate(&crate::limits::effective_execution(&tx, flow.task_id)?)?;
        crate::task_plan::authorize_role(&tx, &task, &request.role)?;
        let verified = crate::command_store::record_command_verification(
            &tx,
            task.id,
            ids,
            "supervised development checks",
        )?;
        let mut next = flow.clone();
        next.action = Action::Model { request };
        next.active = None;
        next.verification = Some(verified);
        next.feedback = "Development checks passed. Perform the assigned responsibility; these checks do not replace independent review.".into();
        update(&tx, &mut next)?;
        if let Action::Model { request } = &next.action {
            crate::timeline::check_handoff(&tx, task.id, ids, request, false)?;
        }
        tx.commit()?;
        *flow = next;
        Ok(())
    }

    /// Completion and its evidence belong to the same saved proposal. A new
    /// plan can win after command cleanup, but cannot be completed by this one.
    pub(super) fn complete_workflow(
        &mut self,
        flow: &mut Workflow,
        evidence: Evidence<'_>,
    ) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let task = task(&tx, flow.task_id)?;
        ensure!(
            task.crew == Some(flow.crew),
            "crew changed during orchestration"
        );
        let saved = latest_checkpoint(&tx, task.id)?.context("missing task checkpoint")?;
        check_workflow_boundary(
            &tx,
            task.id,
            saved.id,
            Some(WorkflowBoundary {
                checkpoint: flow.checkpoint,
                revision: flow.revision,
            }),
        )?;
        let verification = match evidence {
            Evidence::Commands(ids) => crate::command_store::record_command_verification(
                &tx,
                task.id,
                ids,
                "supervised local commands",
            )?,
            Evidence::Assessment(assessment) => {
                assessment.validate()?;
                insert_verification(
                    &tx,
                    task.id,
                    &Verification {
                        checkpoint_id: saved.id,
                        workspace_revision: saved.workspace_revision,
                        verifier: "model assessment".into(),
                        checks: vec![],
                        assessment: Some(ModelAssessment {
                            attempt_id: saved
                                .attempt_id
                                .context("assessment requires a model attempt")?,
                            assessment: assessment.clone(),
                        }),
                    },
                )?
            }
        };
        complete_task(&tx, task.id, verification)?;
        let mut completed = flow.clone();
        completed.active = None;
        completed.verification = Some(verification);
        update(&tx, &mut completed)?;
        tx.commit()?;
        *flow = completed;
        Ok(())
    }

    /// Explicit recovery after fresh process cleanup. Never replays an old model
    /// turn or command. The next model inspects saved work and command results.
    pub fn replan_workflow(
        &mut self,
        task_id: i64,
        request: ModelRequest,
        reason: &str,
    ) -> Result<()> {
        ensure!(!reason.trim().is_empty(), "replanning reason is required");
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        ensure!(
            crate::limits::read(&tx, task_id)?.is_none(),
            "answer the limit question before replanning"
        );
        let task = writable(&tx, task_id)?;
        let crew = crate::limits::effective_execution(&tx, task.id)?;
        request.validate(&crew)?;
        let mut flow =
            read(&tx, task_id)?.context("task orchestration has not been initialized")?;
        if flow.crew != crew.reference {
            tx.execute("DELETE FROM task_plans WHERE task_id=?1", [task_id])?;
            flow.orchestration_request = None;
        }
        if crew.config.orchestrator.as_deref() == Some(request.role.as_str()) {
            flow.orchestration_request = Some(request.clone());
        }
        crate::task_plan::authorize_role(&tx, &task, &request.role)?;
        flow.check_repair_role = None;
        flow.pending_conversation = None;
        flow.conversation_question = None;
        flow.decision_repair = None;
        flow.crew = crew.reference;
        flow.checkpoint = latest_checkpoint(&tx, task_id)?.map(|c| c.id);
        flow.source = request.clone();
        flow.action = Action::Model { request };
        flow.active = None;
        flow.verification = None;
        if flow.completed_followup.take().is_some() {
            crate::task_plan::invalidate_evidence(&tx, task_id)?;
        }
        flow.feedback = format!("Explicit replanning: {reason}. Earlier actions may already have executed. Inspect saved artifacts and actual command results; do not replay them on assumption.");
        ensure!(
            flow.feedback.len() <= DECISION_LIMIT,
            "replanning input exceeds the transport limit"
        );
        update(&tx, &mut flow)?;
        tx.commit()?;
        Ok(())
    }

    /// Incorporate new user intent only after every prior writer is reconciled.
    /// A message is an explicit request to work again, including after a completed
    /// or user-cancelled turn. It never accepts unexplained external file changes.
    pub(crate) fn apply_pending_messages(&mut self, flow: &mut Workflow) -> Result<bool> {
        if self.pending_messages(flow.task_id)? == 0 {
            return Ok(false);
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if crate::limits::read(&tx, flow.task_id)?.is_some()
            || crate::messages::pending(&tx, flow.task_id)? == 0
        {
            return Ok(false);
        }
        let previous = read(&tx, flow.task_id)?.context("workflow disappeared")?;
        ensure!(
            previous.revision == flow.revision,
            "workflow changed before applying user messages"
        );
        let task = task(&tx, flow.task_id)?;
        workspace_free(&tx, &task.workspace)?;
        ensure!(
            matches!(
                task.state,
                TaskState::Ready
                    | TaskState::Waiting
                    | TaskState::Interrupted
                    | TaskState::Completed
            ),
            "previous execution still needs cleanup"
        );
        let saved = latest_checkpoint(&tx, task.id)?.context("missing task checkpoint")?;
        ensure!(
            task_workspace_revision(&tx, &task.workspace)? == saved.workspace_revision,
            "files changed outside the saved work; reconcile before applying messages"
        );
        let crew = crate::limits::effective_execution(&tx, task.id)?;
        let instructions = "Incorporate the new user messages into this task. Use the saved work and actual results, decide how the new intent changes the remaining scope, and continue the appropriate responsibilities. Do not repeat completed actions on assumption.";
        let reason = "The user sent a follow-up message";
        let mut request = lead_request(&tx, &crew, flow, instructions)?;
        let completion = if flow.crew == crew.reference {
            flow.completed_followup.or_else(|| {
                (task.state == TaskState::Completed)
                    .then_some(flow.verification)
                    .flatten()
            })
        } else {
            None
        };
        request.purpose = Purpose::Work;
        request.instructions = instructions.into();
        request.reason = reason.into();
        request.validate(&crew)?;
        let last: i64 = tx.query_row(
            "SELECT max(id) FROM user_messages WHERE task_id=?1 AND status='pending'",
            [task.id],
            |r| r.get(0),
        )?;
        let mut next = flow.clone();
        next.check_repair_role = None;
        next.pending_conversation = None;
        next.conversation_question = None;
        next.decision_repair = None;
        next.crew = crew.reference;
        next.checkpoint = Some(saved.id);
        next.feedback = match &flow.action {
            Action::Ask { .. } => format!("The preceding question was: {}. Interpret the user's new messages in that context; they may answer it or change the request.", serde_json::to_string(&flow.action)?),
            _ => "New user messages supersede conflicting earlier instructions. Reassess the saved responsibility plan and completion evidence for this scope; retain completed work and inspect actual command results before deciding what to do next.".into(),
        };
        audit(
            &tx,
            task.id,
            None,
            "orchestration_exception",
            &json!({"kind":"user_message","through":last,"previous_role":flow.source.role}),
        )?;
        next.source = request.clone();
        next.orchestration_request = Some(request.clone());
        next.action = Action::Model { request };
        next.active = None;
        next.completed_followup = completion;
        next.verification = completion;
        // Re-editing an older applied message must not hide newer unsent input.
        next.user_message = Some(flow.user_message.unwrap_or(0).max(last));
        if flow.crew != crew.reference {
            tx.execute("DELETE FROM task_plans WHERE task_id=?1", [task.id])?;
        }
        if completion.is_none() {
            crate::task_plan::invalidate_evidence(&tx, task.id)?;
        }
        tx.execute(
            "UPDATE user_messages SET status='applied' WHERE task_id=?1 AND status='pending'",
            [task.id],
        )?;
        state(&tx, task.id, TaskState::Waiting)?;
        update(&tx, &mut next)?;
        audit(
            &tx,
            task.id,
            None,
            "user_messages_applied",
            &json!({"through":last}),
        )?;
        tx.commit()?;
        *flow = next;
        Ok(true)
    }

    pub fn answer_workflow(&mut self, task_id: i64, answer: &str) -> Result<()> {
        self.answer_workflow_at(task_id, None, answer)
    }

    /// Bind an answer to the question revision displayed by the application.
    pub fn answer_workflow_at(
        &mut self,
        task_id: i64,
        revision: Option<i64>,
        answer: &str,
    ) -> Result<()> {
        ensure!(
            !answer.trim().is_empty() && answer.len() <= DECISION_LIMIT,
            "answer is empty or too large"
        );
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let task = writable(&tx, task_id)?;
        let mut flow =
            read(&tx, task_id)?.context("task orchestration has not been initialized")?;
        ensure!(
            revision.is_none_or(|r| r == flow.revision),
            "question changed; reload before answering"
        );
        if crate::limits::read(&tx, task_id)?.is_some() {
            crate::limits::answer_text_in(&tx, task_id, flow.revision, answer)?;
            tx.commit()?;
            return Ok(());
        }
        ensure!(
            flow.active.is_none() && matches!(flow.action, Action::Ask { .. }),
            "task is not awaiting an answer"
        );
        ensure!(
            task.crew == Some(flow.crew),
            "crew changed; explicitly replan"
        );
        flow.feedback = format!(
            "Question: {}\nUser answer: {answer}",
            serde_json::to_string(&flow.action)?
        );
        flow.action = Action::Model {
            request: flow.source.clone(),
        };
        update(&tx, &mut flow)?;
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn last_workflow_command(
        &self,
        task_id: i64,
    ) -> Result<(Option<i64>, serde_json::Value)> {
        let id: Option<i64> = self.db.query_row(
            "SELECT max(id) FROM commands WHERE task_id=?1",
            [task_id],
            |r| r.get(0),
        )?;
        let Some(id) = id else {
            return Ok((None, serde_json::Value::Null));
        };
        let run = self.command(id)?;
        ensure!(
            run.ended_ms.is_some()
                && run.outcome.is_some()
                && run.stop.as_ref().is_some_and(StopEvidence::confirmed),
            "command results are not settled before model input"
        );
        let tail = |stream| -> Result<serde_json::Value> {
            let value = self.command_output(id, stream)?;
            let start = value.bytes.len().saturating_sub(16 * 1024);
            Ok(
                json!({"text":String::from_utf8_lossy(&value.bytes[start..]),
                "total_bytes":value.total_bytes,"truncated":start > 0 || value.truncated(),"closed":value.closed}),
            )
        };
        Ok((
            Some(id),
            json!({"run":run,"stdout":tail(OutputStream::Stdout)?,"stderr":tail(OutputStream::Stderr)?}),
        ))
    }
}
