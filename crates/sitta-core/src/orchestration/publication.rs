//! A completed result stays verified while its orchestrator interprets a
//! read-only follow-up. Publishing authority belongs to the host, never the model.
use super::*;
use rusqlite::{params, Connection, Transaction};

pub(crate) fn check_revision(db: &Connection, task_id: i64, revision: i64) -> Result<()> {
    ensure!(
        storage::read(db, task_id)?.is_some_and(|f| f.revision == revision),
        "publication workflow changed; reload before continuing"
    );
    Ok(())
}

pub(crate) fn cancel_linked_intent(db: &Connection, value: &GitPublication) -> Result<()> {
    if let Some(mut flow) = storage::read(db, value.task_id)? {
        if flow.publication == Some(value.id) && matches!(flow.action, Action::Publish { .. }) {
            storage::update(db, &mut flow)?;
        }
    }
    Ok(())
}

/// A linked publication may run only while it is still the requested action.
/// Called inside command admission/activation transactions, not just at approval.
pub(crate) fn check_intent(db: &Connection, value: &GitPublication) -> Result<()> {
    if let Some(flow) = storage::read(db, value.task_id)? {
        if flow.publication == Some(value.id) {
            ensure!(
                matches!(&flow.action, Action::Publish { request } if *request == value.request)
                    && flow.completed_followup == Some(value.verification_id),
                "publication is no longer the requested workflow action"
            );
        }
    }
    Ok(())
}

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
    let team = crate::teams::revision(db, flow.team)?;
    let candidates = model_candidates(request, &team)?;
    ensure!(
        boundary.is_some_and(|b| b.revision == flow.revision && b.checkpoint == flow.checkpoint)
            && request.purpose == Purpose::FollowUp
            && !assignment.writes_workspace
            && candidates
                .iter()
                .any(|candidate| candidate.assignment(flow.team).same_execution(assignment)),
        "completed follow-up must use its saved read-only orchestration request"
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
        !owner.assignment.writes_workspace
            && flow.source.purpose == Purpose::FollowUp
            && owner.outcome == Some(Outcome::Succeeded)
            && owner.stop_requested.is_none()
            && owner.stop.as_ref().is_some_and(StopEvidence::confirmed),
        "completed follow-up requires a successfully stopped read-only attempt"
    );
    ensure!(
        crate::messages::pending(&tx, task.id)? == 0,
        "new messages supersede this decision"
    );
    let verification: Verification = decode(tx.query_row(
        "SELECT data FROM verifications WHERE id=?1 AND task_id=?2 AND valid=1",
        params![id, task.id],
        |r| r.get(0),
    )?)?;
    ensure!(
        verification.workspace_revision == saved.workspace_revision,
        "completed files changed; reverify before publishing"
    );
    let mut next = flow.clone();
    match &decision.action {
        Action::Publish { .. } | Action::Reply | Action::Ask { .. } => {
            ensure!(decision.plan.is_none() && decision.contribution.is_none(), Rejected::new(Issue::Format, "a publication or reply cannot change completed responsibilities; hand off to work first"));
            if !matches!(decision.action, Action::Ask { .. }) {
                state(&tx, task.id, TaskState::Completed)?;
            }
        }
        Action::Model { request } => {
            ensure!(
                request.purpose != Purpose::FollowUp,
                Rejected::new(Issue::Format, "handoff must return to work or review")
            );
            crate::task_plan::invalidate_evidence(&tx, task.id)?;
            crate::task_plan::accept(
                &tx,
                task,
                attempt_id,
                saved,
                None,
                decision.plan.as_ref(),
                None,
            )?;
            ensure!(
                decision.contribution.is_none(),
                Rejected::new(
                    Issue::Assessment,
                    "follow-up interpretation is not a new role contribution"
                )
            );
            crate::task_plan::authorize_role(&tx, task, &request.role)?;
            next.completed_followup = None;
            next.verification = None;
            next.publication = None;
        }
        _ => {
            return Err(Rejected::new(
                Issue::Format,
                "completed follow-up must publish, reply, ask or hand off to new work",
            )
            .into())
        }
    }
    next.action = decision.action;
    next.consumed_user_message = flow.user_message;
    if decision.response.is_some() {
        next.last_response = decision.response.clone();
    }
    next.active = None;
    next.feedback.clear();
    next.decision_repair = None;
    next.checkpoint = Some(saved.id);
    storage::update(&tx, &mut next)?;
    crate::timeline::audit(
        &tx,
        task.id,
        Some(attempt_id),
        "decision_accepted",
        &json!({"action":next.action,"continuing":false,"response":decision.response}),
    )?;
    tx.commit()?;
    *flow = next;
    Ok(())
}

pub(super) fn advance(
    store: &mut Store,
    flow: &mut Workflow,
    host: &mut impl Host,
) -> Result<Status> {
    let Action::Publish { request } = &flow.action else {
        unreachable!()
    };
    check_revision(&store.db, flow.task_id, flow.revision)?;
    let mut value = if let Some(id) = flow.publication {
        let value = store.publication(id)?;
        ensure!(
            value.task_id == flow.task_id && Some(value.verification_id) == flow.completed_followup,
            "a publication already exists for this result; inspect and resume its saved scope"
        );
        if value.request == *request {
            value
        } else {
            let review = store.git_delivery_status(flow.task_id)?;
            store.prepare_publication(&review, request.clone())?
        }
    } else {
        let review = store.git_delivery_status(flow.task_id)?;
        store.prepare_publication(&review, request.clone())?
    };
    if flow.publication != Some(value.id) {
        let tx = store
            .db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        flow.publication = Some(value.id);
        storage::update(&tx, flow)?;
        tx.commit()?;
    }
    // Reopening is inert. Only this current explicit run may clear cancellation.
    if value.cancelled {
        store.resume_publication_at(value.id, Some(flow.revision))?;
        value = store.publication(value.id)?;
    }
    let permission = loop {
        if store.publication(value.id)?.cancelled {
            return Ok(Status::Interrupted);
        }
        check_revision(&store.db, flow.task_id, flow.revision)?;
        if store.pending_messages(flow.task_id)? != 0 {
            return Ok(Status::Advanced);
        }
        if host.cancelled(Active::Task(flow.task_id))? {
            store.cancel_publication(value.id)?;
            return Ok(Status::Interrupted);
        }
        if let Some(permission) = host.publication_permission(&value)? {
            break permission;
        }
        std::thread::sleep(POLL);
    };
    if !permission.allowed {
        return Ok(Status::Paused("PR 게시를 허용하지 않았습니다".into()));
    }
    store.authorize_publication(&value, permission.clone())?;
    let gh = host.github_executable()?;
    let mut scoped = ScopedHost { host, permission };
    match crate::publication::publish(store, value.id, &gh, &mut scoped) {
        Ok(value) => {
            let tx = store
                .db
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let previous = storage::read(&tx, flow.task_id)?.context("missing workflow")?;
            ensure!(
                previous.revision == flow.revision,
                "workflow changed during publication"
            );
            flow.action = Action::Reply;
            flow.last_response = value.pull_request.map(|pr| {
                let result = match pr.state.as_str() {
                    "merged" => "이미 병합된 PR입니다",
                    "closed" => "이미 닫힌 PR입니다",
                    _ => "PR을 게시했습니다",
                };
                format!("{result}: {}", pr.url)
            });
            storage::update(&tx, flow)?;
            tx.commit()?;
            Ok(Status::Completed)
        }
        Err(error) => Ok(Status::Paused(format!("{error:#}"))),
    }
}

struct ScopedHost<'a, H> {
    host: &'a mut H,
    permission: CommandPermission,
}
impl<H: Host> Host for ScopedHost<'_, H> {
    fn activity(&mut self, activity: Activity<'_>) {
        self.host.activity(activity);
    }
    fn command_permission(&mut self, _: &CommandRequest) -> Result<Option<CommandPermission>> {
        Ok(Some(self.permission.clone()))
    }
    fn command_stop(&mut self, command: &CommandRun) -> Result<CommandStop> {
        self.host.command_stop(command)
    }
    fn cancelled(&mut self, active: Active) -> Result<bool> {
        self.host.cancelled(active)
    }
}

/// Give read-only providers local destination names without exposing credentials
/// or copying the full file inventory and historical publications into a prompt.
pub(super) fn context(store: &Store, flow: &Workflow) -> Result<serde_json::Value> {
    let current = flow.publication.map(|id| store.publication(id)).transpose()?.map(|p| json!({
        "id":p.id,"request":p.request,"repository":p.repository,"task_branch":p.review.task_branch,
        "commit":p.commit,"pull_request":p.pull_request,"cancelled":p.cancelled,"last_error":p.last_error
    }));
    let Some(workspace) = store.git_workspace(flow.task_id)? else {
        return Ok(json!({"current":current}));
    };
    if flow.completed_followup.is_none() {
        return Ok(json!({"current":current}));
    }
    let remotes = store.publication_metadata(flow.task_id, &["remote"], false)?;
    let refs = store.publication_metadata(
        flow.task_id,
        &[
            "for-each-ref",
            "--count=128",
            "--format=%(refname:short) %(symref)",
            "refs/heads",
            "refs/remotes",
        ],
        false,
    )?;
    Ok(
        json!({"current":current,"task_branch":workspace.worktree.map(|w| w.branch),
        "remote_names":String::from_utf8_lossy(&remotes).lines().take(128).collect::<Vec<_>>(),
        "local_branch_refs":String::from_utf8_lossy(&refs),"refs_are_local_observations":true}),
    )
}
