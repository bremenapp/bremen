//! A task's saved workflow and the loop that runs it: the Lead's turn, each role it calls, and
//! the tool calls they make within that turn.
//!
//! A run stopped for quota delivers its saved reason once cleanup ends. A failed authorization
//! pauses the Lead or becomes the calling role's failure report; a reached usage limit becomes
//! the task's limit question.
//!
//! A browser call runs within the turn that made it.
use super::activity::Activity;
use super::prompt;
use super::session::Session;
use crate::providers::Client;
use crate::providers::Terminal;
use crate::providers::{ApprovalResponse, NativeApproval};
use crate::store;
use crate::store::{Store, WorkflowBoundary};
use crate::Purpose;
use crate::{
    AgentStop, AgentToolRun, Assignment, Attempt, Billing, CrewBinding, CrewRef, CrewRevision,
    Effort, ExecutionPreferences, ExecutionSelection, ModelCapabilities, ModelId, Outcome, Policy,
    PromptInput, PullRequestObservation, Speed, StopEvidence, StopScope, TaskState,
};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};
pub(super) const POLL: Duration = Duration::from_millis(50);
/// How long a provider may take to end its turn after Stop. Past it the run
/// fails, so its process group is stopped and the stop is checked as for any
/// run that ended without the provider's report.
const STOP_WAIT: Duration = Duration::from_secs(20);

pub(super) fn observe(
    store: &mut Store,
    host: &mut impl Host,
    activity: Activity<'_>,
) -> Result<()> {
    store.capture_activity(&activity)?;
    host.activity(activity);
    Ok(())
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ModelRequest {
    pub role: String,
    pub function: Option<String>,
    pub model: ModelId,
    pub effort: Effort,
    #[serde(default)]
    pub speed: Speed,
    pub purpose: Purpose,
    pub instructions: String,
    pub reason: String,
}

/// Persisted execution state, never parsed from a model's answer.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Action {
    Model { request: ModelRequest },
    Ask { question: String },
    Complete,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum ActiveStep {
    Dispatching,
    Cancelled,
    Model(i64),
    Command(i64),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RoleCall {
    /// The Lead's role call a direct user turn answers; the user's message is
    /// in `instructions`.
    #[serde(default)]
    pub question_for: Option<i64>,
    pub role: String,
    pub purpose: Purpose,
    pub instructions: String,
    pub attempt_id: i64,
    pub report: Option<String>,
    /// Finished, and the Lead has not received its report yet.
    #[serde(default)]
    pub undelivered: bool,
}
impl RoleCall {
    /// A finished role call whose report the Lead has not read. Direct
    /// exchanges reach the Lead separately.
    pub(super) fn unread(&self) -> bool {
        self.undelivered && self.question_for.is_none()
    }
}

/// A role call whose connection dropped (E64). The worker checks the
/// account again without holding up the other roles, then continues the call
/// in a new attempt: its session resumed, or a new one with the same
/// instructions when the old one could not.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct OfflineRole {
    /// The attempt that lost its connection.
    pub attempt_id: i64,
    pub since_ms: i64,
    /// When the account is checked next; none once the wait ended.
    pub retry_at_ms: Option<i64>,
    /// The attempt the call continued in.
    #[serde(default)]
    pub continued_in: Option<i64>,
    /// The call continued in a new session with the same instructions.
    #[serde(default)]
    pub restarted: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct QuestionOption {
    pub label: String,
    pub description: String,
    pub recommended: bool,
    /// A workspace-relative file that shows this choice, checked when asked.
    #[serde(default)]
    pub preview: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Workflow {
    /// A user's message to a role call, accepted and not yet answered.
    #[serde(default)]
    pub direct: Option<super::direct::DirectTurn>,
    /// The last direct turn the Lead received; later ones reach its next input.
    #[serde(default)]
    pub delivered_exchange: Option<i64>,
    /// The role call whose direct conversation stopped the Lead's work. The
    /// task waits for the user until a Lead input carries the conversation.
    #[serde(default)]
    pub paused_for: Option<i64>,
    pub task_id: i64,
    pub revision: i64,
    #[serde(rename = "team")]
    pub crew: CrewRef,
    /// The saved checkpoint whose files no longer match; cleared only by a user decision.
    #[serde(default)]
    pub workspace_conflict: Option<i64>,
    pub action: Action,
    pub source: ModelRequest,
    pub active: Option<ActiveStep>,
    pub feedback: String,
    pub user_message: Option<i64>,
    pub last_response: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub question_options: Vec<QuestionOption>,
    #[serde(default)]
    pub next_instruction: Option<String>,
    #[serde(default)]
    pub consumed_user_message: Option<i64>,
    #[serde(default)]
    pub orchestration_request: Option<ModelRequest>,
    #[serde(default)]
    pub calls: Vec<RoleCall>,
    #[serde(default)]
    /// One entry per PR URL in first-observed order; each holds its latest observation.
    pub pull_requests: Vec<PullRequestObservation>,
    /// Every command at or below this tool id had ended when PR observations
    /// were last refreshed, so its output was already read.
    #[serde(default)]
    pub observed_through: i64,
    /// The last `git push` in the task's app-managed worktree, saved when the
    /// Lead's turn ends.
    #[serde(default)]
    pub push: Option<crate::PushResult>,
    /// The task branch merged into its local starting branch by Merge into
    /// main, until the next message continues on a new branch.
    #[serde(default)]
    pub local_merge: Option<crate::LocalMerge>,
    /// The branch commit the user chose Keep the branch for; Merge into main
    /// asks again once the branch moves.
    #[serde(default)]
    pub kept_branch: Option<String>,
    /// The open question's rounds when the Lead asks to stop roles going
    /// back and forth on one point, cleared with `question_options`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub question_loop_rounds: Option<u32>,
    /// The open question's team proposal, cleared with `question_options`.
    #[serde(default)]
    pub team_proposal: Option<super::TeamProposal>,
    /// Set only on Auto tasks: whether the user approved the team.
    #[serde(default)]
    pub auto_team: Option<super::AutoTeam>,
    /// The team revision whose roster the Lead last received.
    #[serde(default)]
    pub roster: Option<CrewRef>,
    /// The Lead ended its turn while roles ran; it wakes when they finish.
    #[serde(default)]
    pub awaiting_roles: bool,
    /// Role calls whose connection dropped, waiting or continued (E64).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub offline_roles: Vec<OfflineRole>,
    /// The current question and the revision that set it. Saving keeps it
    /// while the question stays the same, so a role that ends does not outdate
    /// a reply.
    #[serde(default)]
    pub asked: Option<Asked>,
    /// Work calls waiting for the running writer, in call order.
    #[serde(default)]
    pub queued: Vec<super::QueuedCall>,
    /// Queued calls that could not start, for the Lead's next input.
    #[serde(default)]
    pub start_failures: Vec<String>,
    /// Calls whose texts are saved outside the row (see `storage::CALL_TEXT`),
    /// as read or saved; never itself saved.
    #[serde(skip)]
    pub(crate) saved_texts: std::collections::BTreeSet<i64>,
}
/// What the user sees as the Lead's question: its text, choices and any team
/// proposal.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Asked {
    pub revision: i64,
    question: String,
    options: Vec<QuestionOption>,
    proposal: Option<super::TeamProposal>,
}

/// Whether a reply made while the workflow was at `seen` answers the current
/// question: it was asked by then and not replaced or answered.
pub(crate) fn question_seen(asked: Option<i64>, current: i64, seen: i64) -> bool {
    asked.is_some_and(|asked| asked <= seen) && seen <= current
}

impl Workflow {
    /// Keep the question's identity across saves that leave it in place;
    /// `next` is the revision this save writes.
    pub(super) fn track_question(&mut self, next: i64) {
        let Action::Ask { question } = &self.action else {
            self.asked = None;
            return;
        };
        let same = self.asked.as_ref().is_some_and(|asked| {
            asked.question == *question
                && asked.options == self.question_options
                && asked.proposal == self.team_proposal
        });
        if !same {
            self.asked = Some(Asked {
                revision: next,
                question: question.clone(),
                options: self.question_options.clone(),
                proposal: self.team_proposal.clone(),
            });
        }
    }
    /// An Auto task before the user approves its team: the Lead proposes
    /// instead of working, and `team_call` refuses.
    pub(crate) fn awaiting_team(&self) -> bool {
        self.auto_team.as_ref().is_some_and(|auto| !auto.approved)
    }
    /// What a team proposal asks: the whole team before approval, additions after.
    pub(crate) fn proposal_question(&self) -> &'static str {
        if self.awaiting_team() {
            super::auto_team::QUESTION
        } else {
            super::auto_team::ADD_QUESTION
        }
    }
    /// Mark the user's Stop of a task in which nothing runs.
    pub(crate) fn stop(&mut self) {
        self.active = Some(ActiveStep::Cancelled);
        self.discard_queued();
    }
    /// A full Stop discards the work calls that waited for the writer.
    /// Returns whether any waited. A saved direct turn stays: the next input
    /// replaces it, and Resume runs it.
    pub(super) fn discard_queued(&mut self) -> bool {
        let waited = !self.queued.is_empty();
        self.queued.clear();
        waited
    }
    /// The open question's detail for the conversation history.
    pub(super) fn question_detail(&self) -> String {
        self.team_proposal.as_ref().map_or_else(
            || question_choices_text(&self.question_options),
            |proposal| proposal.text(self.proposal_question()),
        )
    }
}

pub(crate) fn question_choices_text(options: &[QuestionOption]) -> String {
    options
        .iter()
        .map(|option| format!("- {}: {}", option.label, option.description))
        .collect::<Vec<_>>()
        .join("\n")
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    Advanced,
    AwaitingInput(String),
    Interrupted,
    /// The caller may refresh/reconnect and explicitly retry. No automatic
    /// spin. The cause names the stop; the text explains it.
    Paused(crate::timeline::ProblemCause, String),
    /// The user explicitly chose to wait. Only the current live worker may
    /// wait; reopening a stored task never starts execution.
    QuotaWait {
        resets_ms: i64,
        reason: String,
    },
    Completed,
}

#[derive(Clone, Copy, Debug)]
pub enum Active {
    /// An idle task boundary, before starting a saved execution.
    Task(i64),
    Model(i64),
    Command(i64),
}

/// The Lead's call did not run because the user wrote again. Short and plain,
/// since the Lead tends to repeat a refusal to the user.
pub(super) const QUEUED_INPUT: &str =
    "Not run: the user added to the request. End this turn now; their message comes next.";

/// Implemented by the trusted application, never deserialized from model output.
/// Cleanup evidence must cover detached/remote work too. There is deliberately
/// no permissive default.
pub trait Host {
    fn approval_queue(&mut self, _queued: usize) {}
    fn accepted_approval(&mut self, _request: &NativeApproval) -> Result<Option<ApprovalResponse>> {
        Ok(None)
    }
    /// Observe progress without changing the execution result. Return promptly;
    /// enqueue bounded UI work rather than rendering or doing blocking I/O here.
    /// This callback has no permission or cancellation semantics.
    fn activity(&mut self, _activity: Activity<'_>) {}
    fn cancelled(&mut self, active: Active) -> Result<bool>;
    /// Authorize the exact live request, preserving its provider-defined scope:
    /// Codex's command, file and permission requests, every enabled Claude tool
    /// call (a grant runs only this call and never adds a persistent rule). Return
    /// promptly with None while input is pending so the core can still enforce
    /// cancellation and new instructions. A host that does not answer declines.
    fn approval(
        &mut self,
        _request: &crate::providers::NativeApproval,
    ) -> Result<Option<crate::providers::ApprovalDecision>> {
        Ok(Some(crate::providers::ApprovalDecision::Decline))
    }
    /// Form-capable hosts return user content with the same live receipt.
    fn approval_response(
        &mut self,
        request: &crate::providers::NativeApproval,
    ) -> Result<Option<crate::providers::ApprovalResponse>> {
        Ok(self.approval(request)?.map(Into::into))
    }
    /// Retire this exact request and any queued answer after the core resolves
    /// it, including provider revocation or newer user intent superseding it. A
    /// later cleanup confirmation must obtain its own fresh host input.
    fn approval_resolved(&mut self, _request: &crate::providers::NativeApproval) -> Result<()> {
        Ok(())
    }
    /// Retire a request whose session ended before anyone answered it, so the
    /// host can tell a later answer that it went nowhere.
    fn approval_retired(&mut self, request: &crate::providers::NativeApproval) -> Result<()> {
        self.approval_resolved(request)
    }
    /// Fresh evidence for detached/remote writers beyond provider terminal
    /// cleanup, asked for historical tasks or uncertain observations at handoff.
    /// `tools` covers every unconfirmed turn of
    /// the attempt; `turn_id` is the latest. Return promptly with None while
    /// user input is pending: the core
    /// must remain able to cancel the live provider and its owned processes.
    /// There is no permissive default for arbitrary native commands.
    fn agent_stop(
        &mut self,
        _attempt: &Attempt,
        _turn_id: &str,
        _tools: &[AgentToolRun],
    ) -> Result<Option<AgentStop>> {
        anyhow::bail!("the host must confirm native agent writer termination")
    }
}

impl ModelRequest {
    /// Build the initial or next request from the pinned crew's actual settings.
    /// Model and effort are copied, never selected by another model call.
    pub fn configured(
        crew: &CrewRevision,
        role: &str,
        function: Option<&str>,
        instructions: String,
        reason: String,
    ) -> Result<Self> {
        let (model, effort) = crew.config.configured_execution(role, function)?;
        let value = Self {
            speed: crew.config.execution_preferences(role, function)?.speed,
            role: role.into(),
            function: function.map(str::to_owned),
            model,
            effort,
            purpose: Purpose::Work,
            instructions,
            reason,
        };
        value.validate(crew)?;
        Ok(value)
    }

    /// The same call under the task's team as it is now: its model, effort
    /// and speed as configured, for a call queued before the user changed them.
    pub(super) fn reconfigured(&self, crew: &CrewRevision) -> Result<Self> {
        let mut next = Self::configured(
            crew,
            &self.role,
            self.function.as_deref(),
            self.instructions.clone(),
            self.reason.clone(),
        )?;
        next.purpose = self.purpose;
        Ok(next)
    }

    // Read overrides when a probe starts or ends, never on every poll.
    pub(super) fn refresh_model(&mut self, store: &Store, task_id: i64) -> Result<bool> {
        let next = self.reconfigured(&store.task_crew_revision(task_id)?)?;
        let changed = self.model != next.model;
        *self = next;
        Ok(changed)
    }

    pub(super) fn assignment(&self, crew: CrewRef) -> Assignment {
        Assignment {
            purpose: Some(self.purpose),
            role: self.role.clone(),
            crew: Some(CrewBinding {
                crew,
                function: self.function.clone(),
            }),
            model: self.model.clone(),
            selection: Some(ExecutionSelection {
                preferences: ExecutionPreferences {
                    speed: self.speed,
                    ..ExecutionPreferences::default()
                },
                effort: self.effort.clone(),
                reason: self.reason.clone(),
            }),
            billing: Billing::Subscription,
            writes_workspace: self.purpose == Purpose::Work,
        }
    }
    pub(super) fn validate(&self, crew: &CrewRevision) -> Result<()> {
        ensure!(
            !self.instructions.trim().is_empty(),
            "model instructions are required"
        );
        let (model, effort) = crew
            .config
            .configured_execution(&self.role, self.function.as_deref())?;
        ensure!(
            self.model == model
                && self.effort == effort
                && self.speed
                    == crew
                        .config
                        .execution_preferences(&self.role, self.function.as_deref())?
                        .speed,
            "model request changed the configured team execution"
        );
        let preferences = crew
            .config
            .execution_preferences(&self.role, self.function.as_deref())?;
        ExecutionSelection {
            preferences,
            effort: self.effort.clone(),
            reason: self.reason.clone(),
        }
        .validate(&self.model)
    }
}

pub fn advance(
    store: &mut Store,
    task_id: i64,
    clients: &[Client],
    catalog: &[ModelCapabilities],
    policy: &Policy,
    host: &mut impl Host,
) -> Result<Status> {
    advance_at(store, task_id, clients, catalog, policy, host, None)
}

pub fn advance_at(
    store: &mut Store,
    task_id: i64,
    clients: &[Client],
    catalog: &[ModelCapabilities],
    policy: &Policy,
    host: &mut impl Host,
    revision: Option<i64>,
) -> Result<Status> {
    let mut flow = store.workflow(task_id)?.context("task has no workflow")?;
    ensure!(
        revision.is_none_or(|r| r == flow.revision),
        "Task changed; reload before starting"
    );
    store.apply_pending_messages(&mut flow)?;
    ensure!(
        flow.workspace_conflict.is_none(),
        "Review the changed files and choose Use current files first."
    );
    match store.task(task_id)?.state {
        TaskState::Completed => return Ok(Status::Completed),
        TaskState::Interrupted => return Ok(Status::Interrupted),
        _ => {}
    }
    ensure!(
        flow.active.is_none(),
        "Previous execution requires cleanup before resuming"
    );
    if host.cancelled(Active::Task(task_id))? {
        store.cancel_workflow(&mut flow)?;
        return Ok(Status::Interrupted);
    }
    if let Some(status) = store.limit_status(&mut flow)? {
        return Ok(status);
    }
    let status = super::pool::Pool::new(
        Runner {
            clients,
            catalog,
            policy,
            host,
        },
        catalog,
    )
    .run(store, &mut flow)?;
    observe(
        store,
        host,
        Activity::Status {
            task_id,
            status: &status,
        },
    )?;
    Ok(status)
}

/// A run that failed after cleanup: free the workflow once the workspace lease
/// is back, keep a changed-files conflict, and turn a usage cap into its question.
pub(super) fn failed(
    store: &mut Store,
    flow: &mut Workflow,
    catalog: &[ModelCapabilities],
    error: &anyhow::Error,
) -> Result<Status> {
    if store::workspace_free(&store.db, &store.task(flow.task_id)?.workspace).is_ok() {
        flow.active = None;
        if let Some(changed) = error.downcast_ref::<store::WorkspaceChanged>() {
            flow.workspace_conflict = Some(changed.checkpoint);
        }
        store.save_workflow(flow)?;
    }
    // A CLI that reports no included usage left at launch waits for its
    // reset like any provider limit.
    let exhausted = error
        .downcast_ref::<crate::providers::CompatibilityError>()
        .and_then(|e| e.exhausted.as_ref())
        .map(|e| crate::policy::QuotaLimitReached {
            can_continue: false,
            window: e.window.clone(),
            resets_ms: e.resets_ms,
        });
    if let Some(limit) = error
        .downcast_ref::<crate::policy::QuotaLimitReached>()
        .or(exhausted.as_ref())
    {
        flow.active = None;
        store.save_workflow(flow)?;
        store.ask_limit(flow, catalog, limit)
    } else {
        Ok(Status::paused(error))
    }
}

impl Status {
    /// A stop on an error, with its cause and what the task shows.
    pub(crate) fn paused(error: &anyhow::Error) -> Self {
        Self::Paused(
            crate::timeline::ProblemCause::of(error),
            stopped_detail(error),
        )
    }
}

/// What a stopped task shows. A connection failure is already a whole
/// sentence with its remedy; anything else says execution stopped.
pub(crate) fn stopped_detail(error: &anyhow::Error) -> String {
    match error.downcast_ref::<crate::providers::CompatibilityError>() {
        Some(connection) => connection.to_string(),
        None => format!("Execution stopped: {error:#}"),
    }
}

pub(super) struct RunResult {
    pub(super) terminal: Terminal,
    pub(super) text: String,
    pub(super) finished: bool,
    pub(super) question: Option<String>,
}
pub(super) struct Runner<'a, H> {
    pub(super) clients: &'a [Client],
    /// Connected models, which an Auto Lead may give the roles it proposes.
    pub(super) catalog: &'a [ModelCapabilities],
    pub(super) policy: &'a Policy,
    pub(super) host: &'a mut H,
}

/// One running execution of the task: a Lead turn, a role call or a direct
/// turn. Several run at once; each holds the task's workspace lease.
pub(super) struct Live {
    pub(super) attempt: Attempt,
    pub(super) session: Session,
    pub(super) request: ModelRequest,
    text: String,
    pub(super) finished: bool,
    pub(super) question: Option<String>,
    pub(super) stopping: bool,
    cancelled_at: Option<Instant>,
}
impl Live {
    pub(super) fn id(&self) -> i64 {
        self.attempt.id
    }
}

/// What one poll of a running execution produced.
pub(super) enum Polled {
    Running,
    /// A team tool call the Lead made; the caller answers it.
    Call(crate::role_tools::Call),
    Ended(RunResult),
}

impl<H: Host> Runner<'_, H> {
    /// Admit, connect and send the first input. `parent` is the Lead turn that
    /// called this role; without it, this is the Lead's turn or a direct turn.
    pub(super) fn launch(
        &mut self,
        store: &mut Store,
        flow: &mut Workflow,
        mut request: ModelRequest,
        parent: Option<i64>,
        previous: Option<i64>,
    ) -> Result<Live> {
        let crew = store.task_crew_revision(flow.task_id)?;
        // Apply the current execution policy to each new Lead attempt, including
        // requests restored from older workflows, without editing pinned roles.
        if parent.is_none()
            && flow.direct.is_none()
            && crew.config.orchestrator.as_deref() == Some(request.role.as_str())
            && !store.is_standalone_chat(flow.task_id)?
        {
            request.purpose = Purpose::ReadOnly;
        }
        request.validate(&crew)?;
        // Role calls and direct turns keep the Lead's action.
        if parent.is_none() && flow.direct.is_none() {
            flow.action = Action::Model {
                request: request.clone(),
            };
            flow.source = request.clone();
        }
        observe(
            store,
            self.host,
            Activity::Preparing {
                task_id: flow.task_id,
                request: &request,
            },
        )?;
        let mut policy = self.policy.clone();
        store.refresh_policy(flow.task_id, &mut policy)?;
        let client = self
            .clients
            .iter()
            .find(|c| c.matches(&request.model))
            .context("The selected account is not connected")?;
        ensure!(
            self.clients
                .iter()
                .filter(|c| c.matches(&request.model))
                .count()
                == 1,
            "The selected account has duplicate connections"
        );
        let discovery = client.discover_for_execution(
            store,
            &store.task(flow.task_id)?.workspace,
            &request.assignment(flow.crew),
        )?;
        let assignment = store.resolve_crew_assignment(
            flow.task_id,
            request.assignment(flow.crew),
            request.function.clone(),
            &discovery.capabilities(),
        )?;
        store.refresh_policy(flow.task_id, &mut policy)?;
        discovery.authorize(&assignment, &policy)?;
        let attempt = if let Some(parent) = parent {
            store.start_role_attempt(
                parent,
                assignment,
                &policy,
                discovery.observations(),
                &request.reason,
            )?
        } else {
            store.start_attempt_in_workflow(
                flow.task_id,
                assignment,
                &policy,
                discovery.observations(),
                &request.reason,
                Some(WorkflowBoundary {
                    revision: flow.revision,
                }),
            )?
        };
        if parent.is_some() || attempt.question_for.is_some() {
            flow.calls.push(RoleCall {
                question_for: attempt.question_for,
                role: request.role.clone(),
                purpose: request.purpose,
                instructions: request.instructions.clone(),
                attempt_id: attempt.id,
                report: None,
                undelivered: false,
            });
        }
        if parent.is_none() || flow.active.is_none() {
            flow.active = Some(ActiveStep::Model(attempt.id));
        }
        store.save_workflow(flow)?;
        observe(store, self.host, Activity::Assigned(&attempt))?;
        let session = match Session::connect(&discovery, store, attempt.id) {
            Ok(session) => session,
            Err(error) => {
                if store.process(attempt.id)?.is_none() {
                    store.finish_attempt(
                        attempt.id,
                        Outcome::Failed,
                        StopEvidence {
                            scope: StopScope::AllWriters,
                            provider_finished: true,
                            owned_processes_stopped: true,
                            external_writers_stopped: true,
                            detail: "Connection rejected before supervised launch".into(),
                            confirmed_by: None,
                        },
                    )?;
                }
                return Err(error);
            }
        };
        let mut live = Live {
            attempt,
            session,
            request,
            text: String::new(),
            finished: false,
            question: None,
            stopping: false,
            cancelled_at: None,
        };
        match self.begin(store, flow, &mut live, previous) {
            Ok(()) => Ok(live),
            Err(error) => Err(self.abort(store, flow, &mut live, error)),
        }
    }

    fn begin(
        &mut self,
        store: &mut Store,
        flow: &mut Workflow,
        live: &mut Live,
        previous: Option<i64>,
    ) -> Result<()> {
        let attempt = &live.attempt;
        // First, so that any failure below ends a capture this turn opened.
        if attempt.parent_attempt.is_none() {
            store.begin_timeline_turn(attempt.task_id)?;
        }
        let session = &mut live.session;
        let lead = attempt.is_lead();
        let (mut prompt, messages) = prompt::build(
            store,
            flow,
            &live.request,
            lead,
            session.resumed(),
            self.catalog,
        )?;
        if let Some(previous) = previous {
            let prior = store.attempt(previous)?;
            ensure!(
                prior.task_id == attempt.task_id
                    && prior.assignment.role == attempt.assignment.role
                    && prior.parent_attempt == attempt.parent_attempt,
                "The interrupted call no longer matches this role"
            );
            let note = prompt::continuation(store, flow, previous, session.resumed())?;
            prompt
                .input
                .pieces
                .insert("continuation".into(), note.len() as u64);
            prompt.text.push_str("\n\n");
            prompt.text.push_str(&note);
            prompt.input.total_bytes = prompt.text.len() as u64;
        }
        let id = attempt.id;
        let sending = store.record_message_sending(attempt.task_id, id, &messages)?;
        let turns = session.turns_started();
        let start = session.start(store, &prompt.text);
        if start.is_err() && session.turns_started() == turns {
            store.record_messages_unsent(attempt.task_id, id, sending)?;
        }
        start?;
        store.record_message_delivery(attempt.task_id, id, &messages)?;
        if prompt.input.lead {
            // The Lead now holds every direct conversation and finished role
            // report the input carried.
            let through = prompt.exchanges_through.or(flow.delivered_exchange);
            for call in flow
                .calls
                .iter_mut()
                .filter(|call| prompt.reports.contains(&call.attempt_id))
            {
                call.undelivered = false;
            }
            flow.start_failures.clear();
            flow.awaiting_roles = false;
            flow.paused_for = None;
            flow.delivered_exchange = through;
            store.save_workflow(flow)?;
        }
        if prompt.input.pieces.contains_key("roster") && flow.roster != Some(flow.crew) {
            flow.roster = Some(flow.crew);
            store.save_workflow(flow)?;
        }
        let mut input = prompt.input.clone();
        input.turn = session.turns_started();
        input.resumed = session.resumed();
        input.session_bytes = session.session_instruction_bytes();
        store.record_prompt_input(id, &input)?;
        Ok(())
    }

    /// The user stopped the task, which the host reports, or only this role
    /// call, which is saved with the task.
    fn stop_asked(&mut self, store: &Store, id: i64) -> Result<bool> {
        Ok(self.host.cancelled(Active::Model(id))? || store.role_stop_requested(id)?)
    }

    /// Poll one execution for up to `wait`. Browser calls are answered here;
    /// team tool calls go back to the caller, which owns the other executions.
    pub(super) fn poll(
        &mut self,
        store: &mut Store,
        live: &mut Live,
        wait: Duration,
        approvals: bool,
    ) -> Result<Polled> {
        let id = live.attempt.id;
        if (!live.stopping || live.question.is_some()) && self.stop_asked(store, id)? {
            live.question = None;
            live.session.interrupt(store)?;
            live.stopping = true;
            live.cancelled_at = Some(Instant::now());
        }
        store.flush_timeline_due()?;
        let (update, terminal) =
            live.session
                .poll(store, wait, &live.attempt, self.host, approvals)?;
        let stop_wait = crate::provider_io::deadline(STOP_WAIT);
        ensure!(
            terminal.is_some() || live.cancelled_at.is_none_or(|at| at.elapsed() < stop_wait),
            "The provider did not stop within {} seconds",
            stop_wait.as_secs()
        );
        if let Some(update) = update {
            live.text = update;
        }
        if let Some(terminal) = terminal {
            if live.attempt.parent_attempt.is_none() {
                store.end_timeline_turn(live.attempt.task_id)?;
            }
            return Ok(Polled::Ended(RunResult {
                terminal,
                text: std::mem::take(&mut live.text),
                finished: live.finished,
                question: live.question.take(),
            }));
        }
        let Some(call) = live.session.take_role_call(store)? else {
            return Ok(Polled::Running);
        };
        // Recording a finding starts no work, so a queued message or a stop
        // does not turn it away.
        if call.name == crate::role_tools::BLOCK {
            let result = store.block(&live.attempt, call.arguments);
            let success = result.is_ok();
            let text = result.unwrap_or_else(|error| error.to_string());
            live.session.role_result(&call.receipt, &text, success)?;
            return Ok(Polled::Running);
        }
        let superseded = if store.attempt(id)?.stop_requested.is_some() {
            Some("The user stopped this run. Do not continue or finish it.")
        } else if live.attempt.is_lead() && store.pending_messages(live.attempt.task_id)? != 0 {
            // The pool decides a finish; any other call waits for the message.
            (call.name != crate::role_tools::FINISH).then_some(QUEUED_INPUT)
        } else {
            None
        };
        if let Some(message) = superseded {
            live.session.role_result(&call.receipt, message, false)?;
            return Ok(Polled::Running);
        }
        if call.name == crate::browser::TOOL {
            let output = match browser_request(store, &live.attempt, call.arguments) {
                Ok(request) => {
                    crate::browser::run(request, &mut || self.stop_asked(store, id).unwrap_or(true))
                }
                Err(error) => crate::browser::Output::failed(error.to_string()),
            };
            live.session.browser_result(&call.receipt, output)?;
            return Ok(Polled::Running);
        }
        Ok(Polled::Call(call))
    }

    /// Settle and close an execution whose provider ended or failed, and save
    /// a role's report. The workspace lease is released on return.
    pub(super) fn conclude(
        &mut self,
        store: &mut Store,
        flow: &mut Workflow,
        live: &mut Live,
        result: Result<RunResult>,
    ) -> Result<RunResult> {
        let retired = live.session.retire_approval(self.host);
        let attempt = live.attempt.clone();
        let settled = result
            .and_then(|response| retired.map(|()| response))
            .and_then(|response| {
                observe(store, self.host, Activity::Settling(&attempt))?;
                live.session.settle(store, self.host).map(|()| response)
            });
        let response = match settled {
            Ok(response) => response,
            Err(error) => return Err(self.abort(store, flow, live, error)),
        };
        let evidence = live.session.close(store, self.host)?;
        observe(
            store,
            self.host,
            Activity::Stopped {
                attempt: &attempt,
                evidence: &evidence,
            },
        )?;
        ensure!(evidence.confirmed(), "Provider cleanup remains unconfirmed");
        if let Some(error) = store.quota_stop_error(attempt.id)? {
            return Err(error);
        }
        if let Some(question) = &response.question {
            let mut entry =
                crate::timeline::entry(crate::timeline::TimelineKind::Response, question.clone());
            entry.source = Some(crate::timeline::source(&store.db, attempt.id)?);
            entry.detail = flow.question_detail();
            store.observe_timeline(flow.task_id, entry)?;
        }
        if attempt.is_lead() {
            crate::publication::refresh_observation(&store.db, flow, attempt.id)?;
            crate::git_protection::refresh_push(store, flow)?;
        }
        // A role that signed out reports how to sign in again.
        let report = if response.terminal == Terminal::Completed {
            Some(response.text.clone())
        } else {
            store.role_sign_out(attempt.id)?
        };
        if let Some(report) = report {
            if let Some(call) = flow
                .calls
                .iter_mut()
                .find(|call| call.attempt_id == attempt.id)
            {
                call.report = Some(report);
            }
        }
        Ok(response)
    }

    /// Stop a failed execution and confirm its cleanup, so the caller can
    /// still handle the original error, a usage limit included.
    fn abort(
        &mut self,
        store: &mut Store,
        flow: &Workflow,
        live: &mut Live,
        error: anyhow::Error,
    ) -> anyhow::Error {
        let attempt = live.attempt.clone();
        let result = (|| -> Result<()> {
            let error_text = format!("{error:#}");
            let mut evidence = live
                .session
                .abort(store)
                .map_err(|cleanup| anyhow::anyhow!("{error_text}; cleanup: {cleanup:#}"))?;
            // The provider rarely reports a stop it was not asked for. With
            // its group stopped and nothing it started left in the workspace,
            // the stop is confirmed here.
            if !evidence.confirmed() && evidence.owned_processes_stopped {
                let workspace = store.task(flow.task_id)?.workspace;
                if let crate::supervisor::survivors::Scan::Clear(detail) =
                    crate::supervisor::survivors::scan(&workspace, attempt.started_ms)?
                {
                    evidence = crate::supervisor::recover(
                        store,
                        attempt.id,
                        crate::supervisor::ProviderStop {
                            scope: crate::StopScope::AllWriters,
                            attempt_id: Some(attempt.id),
                            provider_finished: true,
                            external_writers_stopped: true,
                            detail,
                            confirmed_by: Some(crate::StopConfirmer::Scan),
                        },
                    )?;
                }
            }
            observe(
                store,
                self.host,
                Activity::Stopped {
                    attempt: &attempt,
                    evidence: &evidence,
                },
            )?;
            ensure!(
                evidence.confirmed(),
                "{error_text}; provider cleanup remains unconfirmed"
            );
            // A confirmed stop sends nothing more, so the turn's capture ends
            // as it does when the turn ends on its own. An unconfirmed one
            // stays open: the provider may still be writing.
            if attempt.parent_attempt.is_none() {
                store
                    .end_timeline_turn(attempt.task_id)
                    .map_err(|end| anyhow::anyhow!("{error_text}; timeline: {end:#}"))?;
            }
            Ok(())
        })();
        let error = store
            .quota_stop_error(attempt.id)
            .ok()
            .flatten()
            .unwrap_or(error);
        match result {
            Ok(()) => error,
            Err(cleanup) => cleanup,
        }
    }
}

fn browser_request(
    store: &Store,
    attempt: &Attempt,
    arguments: serde_json::Value,
) -> Result<crate::browser::Request> {
    let task = store.task(attempt.task_id)?;
    let project = store
        .git_workspace(task.id)?
        .map_or(task.workspace, |git| git.source);
    let actor = store.attempt_role_name(attempt)?;
    let mut action = crate::browser::action(arguments)?;
    if let crate::browser::Action::Open { url } = &mut action {
        if url.is_empty() {
            *url = crate::task_port::home(task.id);
        }
    }
    Ok(crate::browser::Request {
        project,
        task_id: task.id,
        actor,
        action,
    })
}

/// End the Lead's turn on a question already saved in `flow`'s payload.
pub(super) fn pause_for_user(
    store: &mut Store,
    flow: &mut Workflow,
    session: &mut Session,
    receipt: &serde_json::Value,
    question: &str,
    result: &str,
) -> Result<()> {
    flow.next_instruction = None;
    flow.action = Action::Ask {
        question: question.into(),
    };
    store.save_workflow(flow)?;
    session.pause_for_question(receipt, result)
}

pub(super) fn role_request(
    crew: &CrewRevision,
    flow: &Workflow,
    call: &crate::role_tools::Call,
) -> Result<ModelRequest> {
    ensure!(
        !flow.awaiting_team(),
        "Not run: the team is not approved yet. Propose a team and end your turn; call roles once the user approves it."
    );
    ensure!(call.name == crate::role_tools::CALL, "Unknown team tool");
    let config = &crew.config;
    let instructions: crate::role_tools::Instructions =
        serde_json::from_value(call.arguments.clone())?;
    let wanted = instructions.role.trim();
    let mut named = config
        .callable_roles()
        .filter(|r| crate::crews::same_role_name(&r.name, wanted));
    let role = config
        .callable_roles()
        .find(|r| r.id == wanted)
        .or_else(|| named.next().filter(|_| named.next().is_none()))
        .with_context(|| {
            let roster = config
                .callable_roles()
                .map(|r| r.name.clone())
                .collect::<Vec<_>>()
                .join(", ");
            format!("No single role {wanted:?} in this task's team. Call one of: {roster}")
        })?;
    ensure!(
        matches!(
            instructions.purpose,
            Purpose::Work | Purpose::ReadOnly | Purpose::Review
        ),
        "Unknown role purpose"
    );
    let mut request = ModelRequest::configured(
        crew,
        &role.id,
        None,
        instructions.instructions,
        "Lead called this role".into(),
    )?;
    request.purpose = instructions.purpose;
    Ok(request)
}

pub(crate) struct Prompt {
    pub text: String,
    pub input: PromptInput,
    /// The newest direct turn this Lead input carries.
    pub exchanges_through: Option<i64>,
    /// The finished role calls whose reports this Lead input carries.
    pub reports: Vec<i64>,
}
pub(crate) fn session_instructions(
    store: &Store,
    attempt: &Attempt,
    tools: &crate::role_tools::Tools,
) -> Result<String> {
    let crew = store.task_crew_revision(attempt.task_id)?;
    let rules = session_instructions_in(store, attempt.task_id, &attempt.assignment, &crew.config)?;
    Ok(match tools.session_rule() {
        Some(rule) => format!("{rule}\n{rules}"),
        None => rules,
    })
}

/// The rules a session of `assignment` gets under one revision of the team.
pub(crate) fn session_instructions_in(
    store: &Store,
    task_id: i64,
    assignment: &Assignment,
    crew: &crate::CrewConfig,
) -> Result<String> {
    let mut rules = if store.is_standalone_chat(task_id)? {
        let general = "Respond to the user's messages in their language. Use the available CLI tools when needed for their request.";
        let role = crew.role(&assignment.role)?;
        // A role working alone keeps its own instructions. The Lead's coordinate
        // a team it does not have here, so the Lead alone gets only the general rule.
        if role.name == "Lead" {
            general.into()
        } else if role.instructions.trim().is_empty() {
            format!("{general}\n\n{}", prompt::WAIT_FOR_COMMANDS)
        } else {
            format!(
                "{}\n\n{general}\n\n{}",
                role.instructions,
                prompt::WAIT_FOR_COMMANDS
            )
        }
    } else {
        prompt::session_rules(assignment, crew)?
    };
    if let Some(git) = store.git_workspace(task_id)? {
        if let Some(worktree) = git.worktree.filter(|_| assignment.writes_workspace) {
            use std::fmt::Write;
            write!(rules,
                "\nYou may push the task branch {} and open its PR without asking when the task calls for it. After opening or updating the PR, run gh pr view <url> --json {} as a separate command so Bremen can display it.",
                worktree.branch, crate::publication::PR_FIELDS
            )?;
        } else {
            rules.push_str("\nDo not publish changes from this role.");
        }
    }
    rules.push_str("\nNever push to main or the base branch. Do not merge a PR, enable auto-merge or merge into the base branch. Leave merging to the user in Bremen.");
    Ok(format!(
        "{rules}\n{}",
        crate::task_port::instruction(task_id)
    ))
}
