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
use super::storage;
use crate::providers::Client;
use crate::providers::Terminal;
use crate::providers::{ApprovalResponse, NativeApproval};
use crate::store;
use crate::store::{Store, WorkflowBoundary};
use crate::Purpose;
use crate::{
    AgentStop, AgentToolRun, Assignment, Attempt, Billing, CommandPermission, CommandRequest,
    CommandRun, CommandStop, CrewBinding, CrewRef, CrewRevision, Effort, ExecutionPreferences,
    ExecutionSelection, ModelCapabilities, ModelId, Outcome, Policy, PromptInput,
    PullRequestObservation, Speed, StopEvidence, StopScope, TaskState,
};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};
pub(super) const POLL: Duration = Duration::from_millis(50);
/// How long a provider may take to end its turn after Stop. Past it the run
/// fails, so its process group is stopped and the stop is checked as for any
/// run that ended without the provider's report.
const STOP_WAIT: Duration = crate::provider_io::test_scaled(Duration::from_secs(20));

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
    pub checkpoint: Option<i64>,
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
    /// The open question's team proposal, cleared with `question_options`.
    #[serde(default)]
    pub team_proposal: Option<super::TeamProposal>,
    /// Set only on Auto tasks: whether the user approved the team.
    #[serde(default)]
    pub auto_team: Option<super::AutoTeam>,
    /// The team revision whose roster the Lead last received.
    #[serde(default)]
    pub roster: Option<CrewRef>,
}
impl Workflow {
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
    /// The open question's detail for the conversation history.
    fn question_detail(&self) -> String {
        self.team_proposal.as_ref().map_or_else(
            || question_choices_text(&self.question_options),
            |proposal| proposal.text(self.proposal_question()),
        )
    }
}

pub(super) fn question_choices_text(options: &[QuestionOption]) -> String {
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
    /// The caller may refresh/reconnect and explicitly retry. No automatic spin.
    Paused(String),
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

pub(super) const QUEUED_INPUT: &str = "New user input is queued and will be delivered automatically when this turn ends. End this turn without retrying this call, then address the new input before finishing.";

/// Implemented by the trusted application, never deserialized from model output.
/// Command authorization must cover the exact invocation; cleanup evidence must
/// cover detached/remote work too. There is deliberately no permissive default.
pub trait Host {
    fn approval_queue(&mut self, _queued: usize) {}
    fn accepted_approval(&mut self, _request: &NativeApproval) -> Result<Option<ApprovalResponse>> {
        Ok(None)
    }
    /// Observe progress without changing the execution result. Return promptly;
    /// enqueue bounded UI work rather than rendering or doing blocking I/O here.
    /// This callback has no permission or cancellation semantics.
    fn activity(&mut self, _activity: Activity<'_>) {}
    /// Return promptly with None while input is pending. The core must keep
    /// observing task cancellation before it admits a command.
    fn command_permission(&mut self, request: &CommandRequest)
        -> Result<Option<CommandPermission>>;
    /// Called only after local process cleanup, with the workspace still leased.
    /// New tasks call this only when process/output observations cannot confirm
    /// cleanup. Historical tasks retain the host receipt for every command.
    fn command_stop(&mut self, command: &CommandRun) -> Result<CommandStop>;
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
    if flow.direct.is_some() {
        return super::direct::advance(store, &mut flow, clients, catalog, policy, host);
    }
    if let Action::Ask { question } = &flow.action {
        return Ok(Status::AwaitingInput(question.clone()));
    }
    // A limit decision may have changed a worker's execution. The lead receives
    // the saved reports and continues from the native tool boundary.
    let crew = store.task_crew_revision(task_id)?;
    let request = storage::lead_request(&crew, &flow, &flow.feedback)?;
    flow.source = request.clone();
    flow.orchestration_request = Some(request.clone());
    flow.action = Action::Model {
        request: request.clone(),
    };
    flow.question_options.clear();
    flow.team_proposal = None;
    flow.next_instruction = None;
    store.claim_workflow(&mut flow)?;
    store.clear_lead_error(task_id)?;
    let result = Runner {
        clients,
        policy,
        host,
    }
    .execute(store, &mut flow, request, None);
    let status = match result {
        Ok(result) => {
            flow.active = None;
            if store.task(task_id)?.state == TaskState::Interrupted {
                store.save_workflow(&mut flow)?;
                Status::Interrupted
            } else if store.apply_pending_messages(&mut flow)? {
                Status::Advanced
            } else if let Some(question) = result.question {
                flow.consumed_user_message = flow.user_message;
                flow.feedback.clear();
                flow.action = Action::Ask {
                    question: question.clone(),
                };
                store.save_workflow(&mut flow)?;
                Status::AwaitingInput(question)
            } else if result.terminal != Terminal::Completed {
                store.save_workflow(&mut flow)?;
                Status::Paused("The lead response was interrupted".into())
            } else {
                flow.last_response = Some(result.text.clone());
                flow.consumed_user_message = flow.user_message;
                flow.feedback.clear();
                if result.finished || store.is_standalone_chat(task_id)? {
                    match store.finish_workflow(&mut flow) {
                        Ok(()) => Status::Completed,
                        Err(error) => {
                            // The lead can change files after its finish call.
                            // Cleanup succeeded, so a rejected final commit must
                            // leave a resumable boundary, not a stale active run.
                            flow.feedback = error.to_string();
                            store.save_workflow(&mut flow)?;
                            Status::Paused(format!("{error:#}"))
                        }
                    }
                } else {
                    flow.action = Action::Ask {
                        question: result.text.clone(),
                    };
                    store.save_workflow(&mut flow)?;
                    Status::AwaitingInput(result.text)
                }
            }
        }
        Err(_) if store.task(task_id)?.state == TaskState::Interrupted => {
            // A cancelled startup can fail its next admission check after the
            // process stop has already released the workspace.
            flow.active = None;
            store.clear_lead_error(task_id)?;
            store.save_workflow(&mut flow)?;
            Status::Interrupted
        }
        Err(error) => {
            store.record_lead_error(task_id, &error)?;
            failed(store, &mut flow, catalog, &error)?
        }
    };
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
    if let Some(limit) = error.downcast_ref::<crate::policy::QuotaLimitReached>() {
        flow.active = None;
        store.save_workflow(flow)?;
        store.ask_limit(flow, catalog, limit)
    } else {
        Ok(Status::Paused(format!("{error:#}")))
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
    pub(super) policy: &'a Policy,
    pub(super) host: &'a mut H,
}

impl<H: Host> Runner<'_, H> {
    pub(super) fn execute(
        &mut self,
        store: &mut Store,
        flow: &mut Workflow,
        mut request: ModelRequest,
        parent: Option<i64>,
    ) -> Result<RunResult> {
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
        // A direct turn runs between Lead turns and keeps the Lead's action.
        if flow.direct.is_none() {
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
                    checkpoint: flow.checkpoint,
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
            });
        }
        flow.active = Some(ActiveStep::Model(attempt.id));
        store.save_workflow(flow)?;
        observe(store, self.host, Activity::Assigned(&attempt))?;
        let mut session = match Session::connect(&discovery, store, attempt.id) {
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
        let (prompt, messages) = prompt::build(
            store,
            flow,
            &request,
            parent.is_none() && attempt.question_for.is_none(),
            session.resumed(),
        )?;
        let response = self.turn(store, flow, &mut session, &attempt, &prompt, &messages);
        match response {
            Ok(response) => {
                observe(store, self.host, Activity::Settling(&attempt))?;
                if let Err(error) = session.settle(store, self.host) {
                    let _ = session.abort(store);
                    return Err(error);
                }
                let evidence = session.close(store, self.host)?;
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
                    let mut entry = crate::timeline::entry(
                        crate::timeline::TimelineKind::Response,
                        question.clone(),
                    );
                    entry.source = Some(crate::timeline::source(&store.db, attempt.id)?);
                    entry.detail = flow.question_detail();
                    store.observe_timeline(flow.task_id, entry)?;
                }
                if parent.is_none() && attempt.question_for.is_none() {
                    crate::publication::refresh_observation(&store.db, flow, attempt.id)?;
                }
                if response.terminal == Terminal::Completed {
                    if let Some(call) = flow
                        .calls
                        .iter_mut()
                        .find(|call| call.attempt_id == attempt.id)
                    {
                        call.report = Some(response.text.clone());
                    }
                }
                Ok(response)
            }
            Err(error) => {
                // A nested role must return the workspace lease before the lead
                // can receive a result or be stopped through its native path.
                let error = store.quota_stop_error(attempt.id)?.unwrap_or(error);
                let mut evidence = session
                    .abort(store)
                    .map_err(|cleanup| anyhow::anyhow!("{error:#}; cleanup: {cleanup:#}"))?;
                // The provider rarely reports a stop it was not asked for. With
                // its group stopped and nothing it started left in the workspace,
                // the stop is confirmed here, so the caller can still handle the
                // original error, a usage limit included.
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
                    "{error:#}; provider cleanup remains unconfirmed"
                );
                Err(error)
            }
        }
    }

    pub(super) fn turn(
        &mut self,
        store: &mut Store,
        flow: &mut Workflow,
        session: &mut Session,
        attempt: &Attempt,
        prompt: &Prompt,
        messages: &[i64],
    ) -> Result<RunResult> {
        let id = attempt.id;
        if attempt.parent_attempt.is_none() {
            store.begin_timeline_turn(attempt.task_id)?;
        }
        let sending = store.record_message_sending(attempt.task_id, id, messages)?;
        let turns = session.turns_started();
        let start = session.start(store, &prompt.text);
        if start.is_err() && session.turns_started() == turns {
            store.record_messages_unsent(attempt.task_id, id, sending)?;
        }
        start?;
        store.record_message_delivery(attempt.task_id, id, messages)?;
        if prompt.input.lead {
            // The Lead now holds every direct conversation the input carried.
            let through = prompt.exchanges_through.or(flow.delivered_exchange);
            if flow.paused_for.is_some() || through != flow.delivered_exchange {
                flow.paused_for = None;
                flow.delivered_exchange = through;
                store.save_workflow(flow)?;
            }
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
        let mut text = String::new();
        let mut finished = false;
        let mut question = None;
        let mut stopping = false;
        let mut cancelled_at = None;
        loop {
            if (!stopping || question.is_some()) && self.host.cancelled(Active::Model(id))? {
                question = None;
                session.interrupt(store)?;
                stopping = true;
                cancelled_at = Some(Instant::now());
            }
            store.flush_timeline_due()?;
            let (update, terminal) = session.poll(store, POLL, attempt, self.host)?;
            ensure!(
                terminal.is_some() || cancelled_at.is_none_or(|at| at.elapsed() < STOP_WAIT),
                "The provider did not stop within {} seconds",
                STOP_WAIT.as_secs()
            );
            if let Some(update) = update {
                text = update;
            }
            if let Some(terminal) = terminal {
                if attempt.parent_attempt.is_none() {
                    store.end_timeline_turn(attempt.task_id)?;
                }
                return Ok(RunResult {
                    terminal,
                    text,
                    finished,
                    question,
                });
            }
            if let Some(call) = session.take_role_call(store)? {
                // Recording a finding starts no work, so a queued message or
                // a stop does not turn it away.
                if call.name == crate::role_tools::BLOCK {
                    let result = store.block(attempt, call.arguments);
                    let success = result.is_ok();
                    let text = result.unwrap_or_else(|error| error.to_string());
                    session.role_result(&call.receipt, &text, success)?;
                    continue;
                }
                let superseded = if store.attempt(id)?.stop_requested.is_some() {
                    Some("The user stopped this run. Do not continue or finish it.")
                } else if store.pending_messages(attempt.task_id)? != 0 {
                    Some(QUEUED_INPUT)
                } else {
                    None
                };
                if let Some(message) = superseded {
                    session.role_result(&call.receipt, message, false)?;
                    continue;
                }
                if call.name == crate::browser::TOOL {
                    let output = match browser_request(store, attempt, call.arguments) {
                        Ok(request) => crate::browser::run(request, &mut || {
                            self.host.cancelled(Active::Model(id)).unwrap_or(true)
                        }),
                        Err(error) => crate::browser::Output::failed(error.to_string()),
                    };
                    session.browser_result(&call.receipt, output)?;
                    continue;
                }
                if call.name == crate::role_tools::TITLE {
                    // The first valid title is final; later calls succeed without
                    // changing it so the lead has no reason to retry.
                    let result = (|| -> Result<&str> {
                        let title: crate::role_tools::Title =
                            serde_json::from_value(call.arguments)?;
                        ensure!(
                            !title.title.trim().is_empty(),
                            "The title must not be empty"
                        );
                        if flow.title.is_some() {
                            return Ok("The task already has a title; it stays unchanged.");
                        }
                        let mut next = flow.clone();
                        next.title = Some(title.title.trim().to_owned());
                        store.save_workflow(&mut next)?;
                        *flow = next;
                        Ok("Task title saved.")
                    })();
                    let success = result.is_ok();
                    let message = match result {
                        Ok(message) => message.to_owned(),
                        Err(error) => error.to_string(),
                    };
                    session.role_result(&call.receipt, &message, success)?;
                    continue;
                }
                if call.name == crate::role_tools::PLAN {
                    let result = serde_json::from_value::<crate::TaskPlan>(call.arguments)
                        .map_err(anyhow::Error::from)
                        .and_then(|plan| store.save_task_plan(flow.task_id, &plan));
                    let success = result.is_ok();
                    let message = result
                        .err()
                        .map(|e| e.to_string())
                        .unwrap_or_else(|| "Plan saved.".into());
                    session.role_result(&call.receipt, &message, success)?;
                    continue;
                }
                if call.name == crate::role_tools::HISTORY {
                    let result =
                        serde_json::from_value::<crate::role_tools::History>(call.arguments)
                            .map_err(anyhow::Error::from)
                            .and_then(|query| query.read(store, flow.task_id));
                    let success = result.is_ok();
                    let text = result.unwrap_or_else(|error| error.to_string());
                    session.role_result(&call.receipt, &text, success)?;
                    continue;
                }
                if call.name == crate::role_tools::ASK {
                    let result = serde_json::from_value::<crate::role_tools::Ask>(call.arguments)
                        .map_err(anyhow::Error::from)
                        .and_then(|ask| ask.choices(&store.task(flow.task_id)?.workspace));
                    let (text, choices) = match result {
                        Ok(question) => question,
                        Err(error) => {
                            session.role_result(&call.receipt, &error.to_string(), false)?;
                            continue;
                        }
                    };
                    flow.question_options = choices;
                    flow.team_proposal = None;
                    flow.last_response = Some(format!("{text}\n\n{}", flow.question_detail()));
                    pause_for_user(
                        store,
                        flow,
                        session,
                        &call.receipt,
                        &text,
                        "Waiting for the user's answer.",
                    )?;
                    question = Some(text);
                    finished = false;
                    stopping = true;
                    continue;
                }
                if call.name == crate::role_tools::PROPOSE {
                    let result = serde_json::from_value::<super::Propose>(call.arguments.clone())
                        .map_err(anyhow::Error::from)
                        .and_then(|propose| {
                            propose.proposal(
                                &store.roles()?,
                                &store.task_crew_revision(flow.task_id)?.config,
                            )
                        });
                    let proposal = match result {
                        Ok(proposal) => proposal,
                        Err(error) => {
                            session.role_result(&call.receipt, &error.to_string(), false)?;
                            continue;
                        }
                    };
                    flow.question_options.clear();
                    flow.team_proposal = Some(proposal);
                    if let Some(auto) = flow.auto_team.as_mut() {
                        auto.rejected = false;
                    }
                    flow.last_response = Some(flow.question_detail());
                    let asked = flow.proposal_question();
                    pause_for_user(
                        store,
                        flow,
                        session,
                        &call.receipt,
                        asked,
                        if flow.awaiting_team() {
                            "Waiting for the user to approve the team."
                        } else {
                            "Waiting for the user. If they reply instead of approving, the roles were not added: continue with the current team, or propose again if the reply asks for it."
                        },
                    )?;
                    question = Some(asked.into());
                    finished = false;
                    stopping = true;
                    continue;
                }
                if call.name == crate::role_tools::FINISH {
                    let result = (|| {
                        let finish: crate::role_tools::Finish =
                            serde_json::from_value(call.arguments)?;
                        let suggestion = finish.suggestion()?;
                        Ok::<_, anyhow::Error>(suggestion)
                    })();
                    finished = result.is_ok();
                    flow.next_instruction = result.as_ref().ok().cloned().flatten();
                    let message = result.err().map(|e| e.to_string()).unwrap_or_else(|| {
                        "Task finished. Give the user your final response.".into()
                    });
                    session.role_result(&call.receipt, &message, finished)?;
                    continue;
                }
                finished = false;
                flow.next_instruction = None;
                let crew = store.task_crew_revision(flow.task_id)?;
                let request = role_request(&crew, flow, &call);
                let review = request.as_ref().is_ok_and(|r| r.purpose == Purpose::Review);
                // The call execute records, if it got that far, is the one to cite.
                let cited = flow.calls.len();
                let report = match request {
                    Err(error) => {
                        session.role_result(&call.receipt, &error.to_string(), false)?;
                        continue;
                    }
                    Ok(request) => {
                        observe(
                            store,
                            self.host,
                            Activity::RoleCall {
                                parent: attempt,
                                request: &request,
                            },
                        )?;
                        self.execute(store, flow, request, Some(id))
                    }
                };
                let (report, success) = match report {
                    Ok(report) => (report.text, report.terminal == Terminal::Completed),
                    Err(error) => {
                        let report = format!("Role failed: {error:#}");
                        if let Some(ActiveStep::Model(child)) = flow.active {
                            if let Some(call) =
                                flow.calls.iter_mut().find(|call| call.attempt_id == child)
                            {
                                call.report = Some(report.clone());
                                store.save_workflow(flow)?;
                            }
                        }
                        if error.is::<crate::policy::QuotaLimitReached>()
                            || store::owns_lease(&store.db, &store.attempt(id)?).is_err()
                        {
                            return Err(error);
                        }
                        (report, false)
                    }
                };
                flow.active = Some(ActiveStep::Model(id));
                flow.source = flow
                    .orchestration_request
                    .clone()
                    .context("Missing lead request")?;
                flow.action = Action::Model {
                    request: flow.source.clone(),
                };
                store.save_workflow(flow)?;
                session.before_role_result(store)?;
                let mut result = match flow.calls.get(cited) {
                    Some(child) => super::prompt::cited_report(child.attempt_id, &report),
                    None => super::prompt::role_report(&report),
                };
                // Bremen's own status of the review's findings, outside the report.
                if review {
                    if let Some(problems) = store.problems_status(flow.task_id)? {
                        result.push_str("\n\n");
                        result.push_str(&problems);
                    }
                }
                session.role_result(&call.receipt, &result, success)?;
            }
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
    let home = crate::task_port::home(task.id);
    let mut action = crate::browser::action(arguments)?;
    if let crate::browser::Action::Open { url } = &mut action {
        if url.is_empty() {
            url.clone_from(&home);
        }
    }
    Ok(crate::browser::Request {
        project,
        task_id: task.id,
        actor,
        home,
        action,
    })
}

/// End the Lead's turn on a question already saved in `flow`'s payload.
fn pause_for_user(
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
        "The user has not approved a team yet. Propose one with team_propose and end your turn; call roles after the approval."
    );
    let config = &crew.config;
    let (role, instructions) = if call.name == crate::role_tools::CALL {
        let input: crate::role_tools::Instructions =
            serde_json::from_value(call.arguments.clone())?;
        let wanted = input
            .role
            .as_deref()
            .context("Name the role to call")?
            .trim();
        let mut named = config
            .callable_roles()
            .filter(|r| r.name.eq_ignore_ascii_case(wanted));
        let role = config
            .callable_roles()
            .find(|r| r.id == wanted)
            .or_else(|| named.next().filter(|_| named.next().is_none()))
            .with_context(|| {
                let roster = config
                    .callable_roles()
                    .map(|r| format!("{} {}", r.id, r.name))
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("No single role {wanted:?} in this task's team. Call one of: {roster}")
            })?;
        (role, input)
    } else {
        // A session started before team_call names roles by roster position.
        let lead = config.orchestrator.as_deref();
        let role = crate::role_tools::legacy_index(&call.name)
            .and_then(|index| config.roles.get(index))
            .filter(|role| lead != Some(role.id.as_str()))
            .context("Unknown team role tool")?;
        (role, serde_json::from_value(call.arguments.clone())?)
    };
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
}
pub(crate) fn session_instructions(store: &Store, attempt: &Attempt) -> Result<String> {
    let crew = store.task_crew_revision(attempt.task_id)?;
    session_instructions_in(store, attempt.task_id, &attempt.assignment, &crew.config)
}

/// The rules a session of `assignment` gets under one revision of the team.
pub(crate) fn session_instructions_in(
    store: &Store,
    task_id: i64,
    assignment: &Assignment,
    crew: &crate::CrewConfig,
) -> Result<String> {
    let rules = if store.is_standalone_chat(task_id)? {
        let general = "Respond to the user's messages in their language. Use the available CLI tools when needed for their request.";
        let role = crew.role(&assignment.role)?;
        // A role working alone keeps its own instructions. The Lead's coordinate
        // a team it does not have here, so the Lead alone gets only the general rule.
        if role.name == "Lead" || role.instructions.trim().is_empty() {
            general.into()
        } else {
            format!("{}\n\n{general}", role.instructions)
        }
    } else {
        prompt::session_rules(assignment, crew)?
    };
    Ok(format!(
        "{rules}\n{}",
        crate::task_port::instruction(task_id)
    ))
}
