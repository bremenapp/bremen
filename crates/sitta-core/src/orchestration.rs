//! A resumable task loop over the existing adapters and independent commands.
//! Model decisions are proposals; the host owns policy and command permissions.
//! One `advance` executes a check batch or contiguous native work for one role.
//! There is no task time/iteration cap,
//! idle worker or model call merely to interpret another model's decision.
mod activity;
pub(crate) mod conversation;
pub(crate) mod followup;
mod notes;
mod prompt;
mod question;
pub use question::QuestionOption;
mod repair;
mod session;
pub use crate::{SharedNote, WorkNote};
pub(crate) mod storage;
#[cfg(test)]
mod tests;

use crate::providers::{Discovery, Terminal};
use crate::{commands::RunningCommand, store::*, *};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::json;
use session::Session;
use std::time::Duration;

use crate::proposal::{Issue, Rejected};
pub use crate::providers::{Client, Provider, ProviderEvent};
pub use activity::Activity;
pub use repair::DecisionRepair;

fn observe(store: &mut Store, host: &mut impl Host, activity: Activity<'_>) -> Result<()> {
    store.capture_activity(&activity)?;
    host.activity(activity);
    Ok(())
}

/// Collects one writer receipt for every unconfirmed turn before a close.
fn settle_or_abort(store: &mut Store, session: &mut Session, host: &mut impl Host) -> Result<()> {
    if let Err(error) = session.settle(store, host) {
        let _ = session.abort(store);
        return Err(error);
    }
    Ok(())
}

fn candidate_failed(
    store: &mut Store,
    task_id: i64,
    attempt: Option<&Attempt>,
    model: &str,
    error: &anyhow::Error,
) -> Result<()> {
    let mut event = crate::timeline::entry(
        crate::timeline::TimelineKind::Error,
        "Cannot continue with the current candidate",
    );
    event.detail = format!("{model}: {error:#}");
    if let Some(attempt) = attempt {
        let chapter = crate::timeline::chapter(&store.db, attempt)?;
        event.source = Some(chapter.source);
        event.payload = Some(crate::timeline::TimelinePayload::Transition {
            end_reason: if error.is::<crate::policy::QuotaLimitReached>() {
                crate::timeline::AttemptEndReason::AwaitingResponse
            } else {
                crate::timeline::AttemptEndReason::Error
            },
            assessment: None,
            handoff: None,
            planned_work: chapter.planned_work,
        });
    }
    store.observe_timeline(task_id, event)
}

const DECISION_LIMIT: usize = 64 * 1024;
pub(crate) fn normalize_next_instruction(value: Option<&str>) -> Option<String> {
    let line: String = value?
        .split_whitespace()
        .flat_map(|word| word.chars().chain(std::iter::once(' ')))
        .filter(|c| !c.is_control())
        .take(160)
        .collect();
    let line = line.trim();
    (!line.is_empty()).then(|| line.to_owned())
}

/// A task name: one short line; anything else is dropped, never repaired.
fn deserialize_title<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<String>, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    let line: String = value
        .as_str()
        .unwrap_or_default()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .filter(|c| !c.is_control())
        .take(80)
        .collect();
    let line = line.trim();
    Ok((!line.is_empty()).then(|| line.to_owned()))
}

/// Lead names the task once; later or worker titles are ignored.
pub(crate) fn accept_title(
    db: &rusqlite::Connection,
    flow: &mut Workflow,
    attempt_id: i64,
    title: Option<&str>,
) -> Result<()> {
    let Some(title) = title else { return Ok(()) };
    if flow.title.is_some() {
        return Ok(());
    }
    let owner = crate::store::attempt(db, attempt_id)?;
    let crew = crate::limits::effective_execution(db, flow.task_id)?;
    if crew.config.orchestrator.as_deref() == Some(owner.assignment.role.as_str()) {
        flow.title = Some(title.to_owned());
    }
    Ok(())
}

fn deserialize_next_instruction<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<String>, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(normalize_next_instruction(value.as_str()))
}

/// Models often copy the observed PR object; its url is the same link.
fn deserialize_pull_request<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<String>, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    let url = value.get("url").unwrap_or(&value);
    match url {
        serde_json::Value::Null => Ok(None),
        serde_json::Value::String(url) => Ok(Some(url.clone())),
        _ => Err(serde::de::Error::custom("pull_request must be a PR URL")),
    }
}

const POLL: Duration = Duration::from_millis(50);

pub use crate::Purpose;

/// A resolved role handoff, retained in workflow history.
/// Model and effort come from pinned settings; purpose remains a model choice.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelRequest {
    /// Notes explicitly selected by the lead for this handoff, including questions to address.
    #[serde(default)]
    pub note_refs: Vec<i64>,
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

/// The model chooses scope, recipient and purpose; the host resolves model and effort.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoleRequest {
    #[serde(default)]
    pub note_refs: Vec<i64>,
    pub role: String,
    pub function: Option<String>,
    pub purpose: Purpose,
    pub instructions: String,
    pub reason: String,
}

/// Keep one action/decision shape for model proposals and resolved history.
pub type Decision = DecisionData<ModelRequest>;
pub type Action = ActionData<ModelRequest>;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DecisionData<R> {
    /// Optional public claims; malformed entries are ignored, never evidence.
    #[serde(default, deserialize_with = "notes::deserialize")]
    pub notes: Vec<WorkNote>,
    /// User-facing prose, independent of the machine-readable action. Publish
    /// only after the complete decision passes validation and commits.
    #[serde(default)]
    pub response: Option<String>,
    /// Display-only next user instruction; malformed suggestions are discarded.
    #[serde(default, deserialize_with = "deserialize_next_instruction")]
    pub next_instruction: Option<String>,
    /// URL backed by a completed native command returning PR JSON, never prose alone.
    #[serde(default, deserialize_with = "deserialize_pull_request")]
    pub pull_request: Option<String>,
    /// Lead's short name for the task, taken from its first decision that has one.
    #[serde(default, alias = "task_title", deserialize_with = "deserialize_title")]
    pub title: Option<String>,
    #[serde(default)]
    pub plan: Option<TaskPlan>,
    #[serde(default)]
    pub contribution: Option<Assessment>,
    pub progress: Progress,
    pub action: ActionData<R>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[serde(bound(deserialize = "R: Deserialize<'de>"))]
pub enum ActionData<R> {
    Model {
        request: R,
    },
    /// Either a work or review attempt may propose checks. Passing checks
    /// hand off or complete; failure returns to the configured repair role.
    Check {
        commands: Vec<CommandRequest>,
        on_failure: R,
        /// Passing development checks may hand off to an assigned reviewer.
        /// None requests task completion, subject to every responsibility.
        #[serde(default)]
        on_success: Option<Box<R>>,
    },
    /// Finish with an attributed assessment when command execution is not the
    /// appropriate verification method. This does not create a passing test.
    Complete {
        assessment: Assessment,
    },
    Ask {
        question: String,
        /// Optional model-selected answers. Older decisions omit this field.
        #[serde(default, deserialize_with = "question::deserialize_options")]
        options: Vec<QuestionOption>,
    },
    /// Answer a follow-up while retaining the completed result.
    Reply,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum ActiveStep {
    Dispatching,
    /// Cancellation invalidates the saved proposal until explicit replanning.
    Cancelled,
    Model(i64),
    Command(i64),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Workflow {
    #[serde(default)]
    pub pending_conversation: Option<conversation::PendingConversation>,
    /// Display-only wording. The accepted Ask action remains authoritative.
    #[serde(default)]
    pub conversation_question: Option<String>,
    pub task_id: i64,
    pub revision: i64,
    #[serde(rename = "team")]
    pub crew: CrewRef,
    pub checkpoint: Option<i64>,
    pub action: Action,
    /// Always retain the source request so interrupted decisions can be replanned.
    pub source: ModelRequest,
    pub active: Option<ActiveStep>,
    pub feedback: String,
    pub verification: Option<i64>,
    /// Last user message incorporated into this proposal's requirements.
    #[serde(default)]
    pub user_message: Option<i64>,
    #[serde(default)]
    pub last_response: Option<String>,
    #[serde(default)]
    pub next_instruction: Option<String>,
    /// The task's name from Lead; listings show the request until it is set.
    #[serde(default)]
    pub title: Option<String>,
    /// Highest message retained in an accepted decision's saved progress.
    /// Missing on older workflows means consumption is not yet confirmed.
    #[serde(default)]
    pub consumed_user_message: Option<i64>,
    /// Preserve the configured orchestration binding across other role handoffs.
    #[serde(default)]
    pub orchestration_request: Option<ModelRequest>,
    /// Saved proposal feedback, cleared by an accepted decision or new intent.
    #[serde(default)]
    pub decision_repair: Option<DecisionRepair>,
    /// Original verification retained only while completed artifacts stay unchanged.
    #[serde(default)]
    pub completed_followup: Option<i64>,
    /// Most recent provider-observed PR, independent of completed artifact evidence.
    #[serde(default)]
    pub pull_request: Option<PullRequestObservation>,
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
    /// An idle task boundary, before executing any saved proposal.
    Task(i64),
    Model(i64),
    Command(i64),
}

/// Implemented by the trusted application, never deserialized from model output.
/// Command authorization must cover the exact invocation; cleanup evidence must
/// cover detached/remote work too. There is deliberately no permissive default.
pub trait Host {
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
    /// Authorize the exact live request, preserving its provider-defined scope.
    /// Return promptly with None while input is pending. The default forwards
    /// to the original provider hooks for existing hosts; new hosts need only
    /// implement this method and approval_resolved.
    fn approval(
        &mut self,
        request: &crate::providers::NativeApproval,
    ) -> Result<Option<crate::providers::ApprovalDecision>> {
        use crate::providers::NativeApproval;
        match request {
            NativeApproval::Codex(r) => self.codex_approval(r),
            NativeApproval::Claude(r) => self.claude_approval(r),
            NativeApproval::Antigravity(r) => self.antigravity_approval(r),
        }
    }
    /// Form-capable hosts return user content with the same live receipt.
    fn approval_response(
        &mut self,
        request: &crate::providers::NativeApproval,
    ) -> Result<Option<crate::providers::ApprovalResponse>> {
        Ok(self.approval(request)?.map(Into::into))
    }
    /// Retire this exact request, including provider revocation or supersession.
    fn approval_resolved(&mut self, request: &crate::providers::NativeApproval) -> Result<()> {
        use crate::providers::NativeApproval;
        match request {
            NativeApproval::Codex(r) => self.codex_approval_resolved(r),
            NativeApproval::Claude(r) => self.claude_approval_resolved(r),
            NativeApproval::Antigravity(r) => self.antigravity_approval_resolved(r),
        }
    }
    /// Native permission requests retain their provider context, including
    /// ordinary commands and file changes. Return promptly with None while input
    /// is pending so the core can still enforce cancellation and new instructions.
    fn codex_approval(
        &mut self,
        _request: &crate::codex::CodexApproval,
    ) -> Result<Option<crate::providers::ApprovalDecision>> {
        Ok(Some(crate::providers::ApprovalDecision::Decline))
    }
    /// Retire this exact permission prompt and any queued answer after the core
    /// resolves it, including when newer user intent supersedes the request.
    /// A later cleanup confirmation must obtain its own fresh host input.
    fn codex_approval_resolved(&mut self, _request: &crate::codex::CodexApproval) -> Result<()> {
        Ok(())
    }
    /// Claude routes every enabled native tool through this exact-request gate.
    /// A grant executes only this call, never a persistent permission rule.
    fn claude_approval(
        &mut self,
        _request: &crate::claude::ClaudeApproval,
    ) -> Result<Option<crate::providers::ApprovalDecision>> {
        Ok(Some(crate::providers::ApprovalDecision::Decline))
    }
    fn claude_approval_resolved(&mut self, _request: &crate::claude::ClaudeApproval) -> Result<()> {
        Ok(())
    }
    /// Antigravity's immutable PreToolUse hook waits for this exact call.
    fn antigravity_approval(
        &mut self,
        _request: &crate::antigravity::AntigravityApproval,
    ) -> Result<Option<crate::providers::ApprovalDecision>> {
        Ok(Some(crate::providers::ApprovalDecision::Decline))
    }
    fn antigravity_approval_resolved(
        &mut self,
        _request: &crate::antigravity::AntigravityApproval,
    ) -> Result<()> {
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

/// Metadata reads use existing provider logins, without making model calls.
/// Unavailable providers are reported separately instead of hiding healthy ones.
pub fn discover(
    store: &mut Store,
    task_id: i64,
    clients: &[Client],
    policy: &Policy,
) -> Result<(Vec<ModelCapabilities>, Vec<String>)> {
    let workspace = store.task(task_id)?.workspace;
    let mut models = Vec::new();
    let mut failures = Vec::new();
    for client in clients
        .iter()
        .filter(|c| c.account.is_some() || c.profile.is_none())
    {
        match client.discover_with_credits(
            store,
            &workspace,
            policy.allows_credits(client.provider, client.account.as_deref().unwrap_or("")),
        ) {
            Ok(discovery) => models.extend(discovery.capabilities()),
            Err(error) => failures.push(format!("{:?}: {error:#}", client.provider)),
        }
    }
    Ok((crate::selection::normalize_capabilities(models), failures))
}

impl ModelRequest {
    /// Build the initial or next request from the pinned crew's actual settings.
    /// Model and effort are copied, never selected by another model call.
    pub fn configured(
        crew: &CrewRevision,
        role: &str,
        function: Option<&str>,
        instructions: impl Into<String>,
        reason: impl Into<String>,
    ) -> Result<Self> {
        let (model, effort) = crew.config.configured_execution(role, function)?;
        let value = Self {
            note_refs: vec![],
            speed: crew.config.execution_preferences(role, function)?.speed,
            role: role.into(),
            function: function.map(str::to_owned),
            model,
            effort,
            purpose: if function == Some(LEAD_CONVERSATION_FUNCTION) {
                Purpose::ReadOnly
            } else {
                Purpose::Work
            },
            instructions: instructions.into(),
            reason: reason.into(),
        };
        value.validate(crew)?;
        Ok(value)
    }

    fn assignment(&self, crew: CrewRef) -> Assignment {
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
    fn validate(&self, crew: &CrewRevision) -> Result<()> {
        ensure!(
            self.note_refs.len() <= 32,
            "too many shared note references"
        );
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
            "model request changed the configured crew execution"
        );
        if self.function.as_deref() == Some(LEAD_CONVERSATION_FUNCTION) {
            ensure!(
                self.purpose == Purpose::ReadOnly && self.note_refs.is_empty(),
                "Lead conversation is prose-only"
            );
        }
        if self.purpose == Purpose::FollowUp {
            ensure!(
                crew.config.orchestrator.as_deref() == Some(self.role.as_str()),
                "only the configured orchestrator may interpret completed follow-ups"
            );
        }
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

#[derive(Deserialize)]
#[serde(untagged)]
enum IncomingRequest {
    Role(RoleRequest),
    // Resumed conversations may still answer using the old contract. Its values
    // must match the resolved settings; partial or unknown overrides are rejected.
    Legacy(ModelRequest),
}

impl RoleRequest {
    fn resolve(self, crew: &CrewRevision) -> Result<ModelRequest> {
        let (model, effort) = crew
            .config
            .configured_execution(&self.role, self.function.as_deref())?;
        let request = ModelRequest {
            note_refs: self.note_refs,
            speed: crew
                .config
                .execution_preferences(&self.role, self.function.as_deref())?
                .speed,

            role: self.role,
            function: self.function,
            model,
            effort,
            purpose: self.purpose,
            instructions: self.instructions,
            reason: self.reason,
        };
        request.validate(crew)?;
        Ok(request)
    }
}

impl IncomingRequest {
    fn resolve(self, crew: &CrewRevision) -> Result<ModelRequest> {
        let mut request = match self {
            Self::Role(request) => request.resolve(crew)?,
            Self::Legacy(request) => {
                request.validate(crew)?;
                request
            }
        };
        ensure!(
            request.function.as_deref() != Some(LEAD_CONVERSATION_FUNCTION),
            "conversation calls are scheduled only by Sitta"
        );
        request.note_refs.sort_unstable();
        request.note_refs.dedup();
        Ok(request)
    }
}

impl DecisionData<IncomingRequest> {
    fn resolve(self, crew: &CrewRevision) -> Result<Decision> {
        let action = match self.action {
            ActionData::Model { request } => Action::Model {
                request: request.resolve(crew)?,
            },
            ActionData::Check {
                commands,
                on_failure,
                on_success,
            } => Action::Check {
                commands,
                on_failure: on_failure.resolve(crew)?,
                on_success: on_success
                    .map(|r| r.resolve(crew).map(Box::new))
                    .transpose()?,
            },
            ActionData::Complete { assessment } => Action::Complete { assessment },
            ActionData::Ask { question, options } => Action::Ask { question, options },
            ActionData::Reply => Action::Reply,
        };
        Ok(Decision {
            notes: self.notes,
            response: self.response,
            next_instruction: self.next_instruction,
            pull_request: self.pull_request,
            title: self.title,
            plan: self.plan,
            contribution: self.contribution,
            progress: self.progress,
            action,
        })
    }
}

impl Decision {
    fn parse(text: &str, crew: &CrewRevision) -> Result<Self> {
        ensure!(
            text.len() <= DECISION_LIMIT,
            "model decision exceeds the transport limit"
        );
        let value = serde_json::from_str(text).map_err(|error| {
            Rejected::new(
                Issue::Format,
                format!("expected one complete decision JSON object: {error}"),
            )
        })?;
        Self::from_arguments(value, crew)
    }

    fn from_arguments(value: serde_json::Value, crew: &CrewRevision) -> Result<Self> {
        let proposal: DecisionData<IncomingRequest> =
            serde_json::from_value(value).map_err(|error| Rejected::new(Issue::Format, error))?;
        let decision = proposal.resolve(crew)?;
        if let Some(response) = &decision.response {
            if response.len() > 32 * 1024 || response.trim().is_empty() {
                return Err(
                    Rejected::new(Issue::Format, "user response is empty or too large").into(),
                );
            }
        }
        if let Some(plan) = &decision.plan {
            plan.validate(&crew.config)
                .map_err(|e| Rejected::new(Issue::Plan, e))?;
        }
        if let Some(contribution) = &decision.contribution {
            contribution
                .validate()
                .map_err(|e| Rejected::new(Issue::Assessment, e))?;
        }
        match &decision.action {
            Action::Model { .. } => {}
            Action::Check { commands, .. } => {
                if commands.is_empty() {
                    return Err(
                        Rejected::new(Issue::Format, "a check action requires commands").into(),
                    );
                }
            }
            Action::Complete { assessment } => assessment
                .validate()
                .map_err(|e| Rejected::new(Issue::Assessment, e))?,
            Action::Ask { question, .. } if question.trim().is_empty() => {
                return Err(Rejected::new(Issue::Format, "question is empty").into());
            }
            Action::Ask { .. } | Action::Reply => {}
        }
        Ok(decision)
    }
}

/// Advances a saved proposal, retaining a native connection across same-role
/// continuations until it yields to another role, host checks, input or completion.
/// The revision/checkpoint claim serializes competing runners before dispatch.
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

/// Start only the proposal revision shown to the caller. The normal claim also
/// rejects changes between this read and admission.
pub fn advance_at(
    store: &mut Store,
    task_id: i64,
    clients: &[Client],
    catalog: &[ModelCapabilities],
    policy: &Policy,
    host: &mut impl Host,
    revision: Option<i64>,
) -> Result<Status> {
    let mut flow = store
        .workflow(task_id)?
        .context("task orchestration has not been initialized")?;
    ensure!(
        revision.is_none_or(|r| r == flow.revision),
        "proposal changed; reload before starting"
    );
    store.apply_pending_messages(&mut flow)?;
    let task = store.task(task_id)?;
    if task.state == TaskState::Completed {
        return Ok(Status::Completed);
    }
    if task.state == TaskState::Interrupted {
        return Ok(Status::Interrupted);
    }
    if let Some(repair) = &flow.decision_repair {
        if repair.repeated {
            return Ok(Status::Paused(repair.status()));
        }
    }
    ensure!(
        flow.active.is_none(),
        "previous action or cancellation requires explicit replanning after any required cleanup"
    );
    if host.cancelled(Active::Task(task_id))? {
        store.cancel_workflow(&mut flow)?;
        observe(
            store,
            host,
            Activity::Status {
                task_id,
                status: &Status::Interrupted,
            },
        )?;
        return Ok(Status::Interrupted);
    }
    if let Some(status) = store.limit_status(&mut flow)? {
        return Ok(status);
    }
    if let Action::Ask { question, .. } = &flow.action {
        return Ok(Status::AwaitingInput(
            flow.conversation_question
                .clone()
                .unwrap_or_else(|| question.clone()),
        ));
    }
    store.claim_workflow(&mut flow)?;
    let result = match flow.action.clone() {
        Action::Model { request } => {
            model_step(store, &mut flow, request, clients, catalog, policy, host)
        }
        Action::Check {
            commands,
            on_failure,
            on_success,
        } => check_step(store, &mut flow, commands, on_failure, on_success, host),
        Action::Complete { assessment } => store
            .complete_workflow(&mut flow, storage::Evidence::Assessment(&assessment))
            .map(|_| Status::Completed),
        Action::Ask { .. } | Action::Reply => unreachable!(),
    };
    let status = result.unwrap_or_else(|error| Status::Paused(format!("{error:#}")));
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

fn model_step(
    store: &mut Store,
    flow: &mut Workflow,
    request: ModelRequest,
    clients: &[Client],
    catalog: &[ModelCapabilities],
    policy: &Policy,
    host: &mut impl Host,
) -> Result<Status> {
    let crew = store.task_crew_revision(flow.task_id)?;
    request.validate(&crew)?;
    let candidate = request;
    let error = 'execution: {
        let mut current_policy = policy.clone();
        store.refresh_policy(flow.task_id, &mut current_policy)?;
        observe(
            store,
            host,
            Activity::Preparing {
                task_id: flow.task_id,
                request: &candidate,
            },
        )?;
        let prepared = (|| -> Result<(Discovery, Assignment)> {
            let client = clients
                .iter()
                .find(|c| c.matches(&candidate.model))
                .context("The selected account is not connected")?;
            ensure!(
                clients
                    .iter()
                    .filter(|c| c.matches(&candidate.model))
                    .count()
                    == 1,
                "The selected account has duplicate connections"
            );
            store.refresh_policy(flow.task_id, &mut current_policy)?;
            let discovery = client.discover_with_credits(
                store,
                &store.task(flow.task_id)?.workspace,
                current_policy.allows_credits(client.provider, &candidate.model.account),
            )?;
            let assignment = store.resolve_crew_assignment(
                flow.task_id,
                candidate.assignment(flow.crew),
                candidate.function.clone(),
                &discovery.capabilities(),
            )?;
            store.refresh_policy(flow.task_id, &mut current_policy)?;
            discovery.authorize(&assignment, &current_policy)?;
            Ok((discovery, assignment))
        })();
        let (discovery, assignment) = match prepared {
            Ok(value) => value,
            Err(error) => {
                candidate_failed(store, flow.task_id, None, &candidate.model.model, &error)?;

                break 'execution error;
            }
        };
        let policy = &current_policy;
        let is_conversation = candidate.function.as_deref() == Some(LEAD_CONVERSATION_FUNCTION);
        let (mut build, input_command, mut message_ids) = if is_conversation {
            (None, None, vec![])
        } else {
            let (build, input_command, message_ids) = prompt(store, flow, &candidate)?;
            (Some(build), input_command, message_ids)
        };
        let admitted = store.start_attempt_in_workflow(
            flow.task_id,
            assignment,
            policy,
            discovery.observations(),
            &candidate.reason,
            Some(WorkflowBoundary {
                checkpoint: flow.checkpoint,
                revision: flow.revision,
            }),
        );
        let attempt = match admitted {
            Ok(attempt) => attempt,
            Err(error) if error.is::<crate::policy::QuotaLimitReached>() => {
                candidate_failed(store, flow.task_id, None, &candidate.model.model, &error)?;

                break 'execution error;
            }
            Err(error) => return Err(error),
        };
        observe(store, host, Activity::Assigned(&attempt))?;
        flow.active = Some(ActiveStep::Model(attempt.id));
        flow.source = candidate.clone();
        store.save_workflow(flow)?;
        let mut session = match Session::connect(&discovery, store, attempt.id) {
            Ok(session) => session,
            Err(error) => {
                if store.process(attempt.id)?.is_none() {
                    store.finish_attempt(
                        attempt.id,
                        Outcome::Failed,
                        StopEvidence {
                            scope: crate::StopScope::AllWriters,
                            provider_finished: true,
                            owned_processes_stopped: true,
                            external_writers_stopped: true,
                            detail: "connection rejected before any supervised launch was prepared"
                                .into(),
                        },
                    )?;
                    flow.active = Some(ActiveStep::Dispatching);
                    store.save_workflow(flow)?;
                    candidate_failed(
                        store,
                        flow.task_id,
                        Some(&attempt),
                        &candidate.model.model,
                        &error,
                    )?;

                    break 'execution error;
                }
                return Err(error.context(
                    "connection failed after launch preparation; fresh cleanup is required",
                ));
            }
        };
        if let Some(build) = &mut build {
            build.rules.fixed = prompt::session_rules(
                Provider::for_model(&candidate.model).context("Unsupported provider")?,
                &candidate.role,
                &crew.config,
                session.decision_arguments().is_some(),
            );
        }
        // Whether the provider reopened an earlier conversation is known only
        // after the connection, so the text is rendered here.
        let mut prompt = match &build {
            Some(build) => {
                let held = if session.resumed() {
                    conversation_held(store, &attempt)?
                } else {
                    None
                };
                build.render(session.resumed(), held.as_ref())?
            }
            None => conversation::prompt(flow)?,
        };
        loop {
            let response = run_model(store, &mut session, &attempt, &prompt, &message_ids, host);
            let (terminal, text) = match response {
                Ok(value) => value,
                Err(error) => {
                    if error.is::<PendingUserMessages>() {
                        // Atomic admission rejected the unsent turn. Preserve the
                        // last terminal receipt instead of corrupting it via abort.
                        store.end_timeline_turn(flow.task_id)?;
                        session.request_handoff(store)?;
                        settle_or_abort(store, &mut session, host)?;
                        let evidence = session.close(store, host)?;
                        observe(
                            store,
                            host,
                            Activity::Stopped {
                                attempt: &attempt,
                                evidence: &evidence,
                            },
                        )?;
                        ensure!(evidence.confirmed(), "provider cleanup remains unconfirmed");
                        if store.apply_pending_messages(flow)? {
                            return Ok(Status::Advanced);
                        }
                        if store.task(flow.task_id)?.state == TaskState::Interrupted {
                            return Ok(Status::Interrupted);
                        }
                        if let Some(limit) = store.quota_stop(attempt.id)? {
                            flow.active = Some(ActiveStep::Dispatching);
                            store.save_workflow(flow)?;
                            return store.ask_limit(flow, catalog, &limit);
                        }
                        return continue_after_withdrawn_message(store, flow);
                    }
                    if session.between_turns() || (is_conversation && session.turns_started() == 0)
                    {
                        // An unsent turn closes normally before asking about
                        // its limit, including a conversation's first turn.
                        session.request_handoff(store)?;
                        settle_or_abort(store, &mut session, host)?;
                        let evidence = session.close(store, host)?;
                        observe(
                            store,
                            host,
                            Activity::Stopped {
                                attempt: &attempt,
                                evidence: &evidence,
                            },
                        )?;
                        ensure!(evidence.confirmed(), "provider cleanup remains unconfirmed");
                        if store.task(flow.task_id)?.state == TaskState::Interrupted {
                            return Ok(Status::Interrupted);
                        }
                        flow.active = Some(ActiveStep::Dispatching);
                        store.save_workflow(flow)?;
                        candidate_failed(
                            store,
                            flow.task_id,
                            Some(&attempt),
                            &flow.source.model.model,
                            &error,
                        )?;

                        break 'execution error;
                    }
                    if is_conversation {
                        let evidence = session.abort(store)?;
                        ensure!(
                            evidence.confirmed(),
                            "conversation cleanup remains unconfirmed"
                        );
                        if store.task(flow.task_id)?.state == TaskState::Interrupted {
                            return Ok(Status::Interrupted);
                        }
                        if error.is::<crate::policy::QuotaLimitReached>() {
                            flow.active = Some(ActiveStep::Dispatching);
                            store.save_workflow(flow)?;
                            break 'execution error;
                        }
                        return conversation::finish(store, flow, None, Err(error));
                    }
                    let _ = session.abort(store);
                    return Err(error);
                }
            };
            if is_conversation {
                settle_or_abort(store, &mut session, host)?;
                let evidence = session.close(store, host)?;
                observe(
                    store,
                    host,
                    Activity::Stopped {
                        attempt: &attempt,
                        evidence: &evidence,
                    },
                )?;
                ensure!(evidence.confirmed(), "provider cleanup remains unconfirmed");
                if store.apply_pending_messages(flow)? {
                    return Ok(Status::Advanced);
                }
                if store.task(flow.task_id)?.state == TaskState::Interrupted {
                    return Ok(Status::Interrupted);
                }
                if let Some(limit) = store.quota_stop(attempt.id)? {
                    flow.active = Some(ActiveStep::Dispatching);
                    store.save_workflow(flow)?;
                    break 'execution anyhow::Error::new(limit);
                }
                let prose = if terminal == Terminal::Completed {
                    conversation::parse(
                        &text,
                        flow.pending_conversation
                            .as_ref()
                            .context("missing conversation")?,
                    )
                } else {
                    Err(anyhow::anyhow!("Lead conversation did not complete"))
                };
                return conversation::finish(store, flow, Some(attempt.id), prose);
            }
            let arguments = session.decision_arguments();
            let rejected_response = match &arguments {
                Some(Some(arguments)) => serde_json::to_string(arguments)?,
                Some(None) => String::new(),
                None => text.clone(),
            };
            let decision = if session.decision_retry_exhausted()
                && store.attempt(attempt.id)?.stop_requested == Some(Outcome::Fallback)
                && store.quota_stop(attempt.id)?.is_none()
            {
                Err(Rejected::new(
                    Issue::ArgumentRetries,
                    crate::decision_tool::RETRY_EXHAUSTED,
                )
                .into())
            } else if terminal == Terminal::Completed
                && store.attempt(attempt.id)?.stop_requested.is_none()
            {
                match arguments {
                    Some(Some(arguments)) => Decision::from_arguments(arguments, &crew),
                    Some(None) => Err(Rejected::new(
                        Issue::Format,
                        "The turn ended without calling sitta_decide",
                    )
                    .into()),
                    None => Decision::parse(&text, &crew),
                }
            } else {
                Err(store
                    .quota_stop(attempt.id)?
                    .map(anyhow::Error::new)
                    .unwrap_or_else(|| {
                        anyhow::anyhow!("model execution did not produce a completed decision")
                    }))
            };
            observe(store, host, Activity::Settling(&attempt))?;
            if let Err(error) = session.check_turn(store) {
                let _ = session.abort(store);
                return Err(error);
            }
            let decision = decision.and_then(|decision| {
                ensure!(
                    store.attempt(attempt.id)?.stop_requested.is_none(),
                    "model stopped before its decision was accepted"
                );
                Ok(decision)
            });
            if let Ok(decision) = &decision {
                let seq = store
                    .attempt(attempt.id)?
                    .last_seq
                    .checked_add(1)
                    .context("event sequence overflow")?;
                store.save_checkpoint(attempt.id, seq, decision.progress.clone())?;
            }
            let pending_messages = store.pending_messages(flow.task_id)? != 0;
            let continuation = decision.as_ref().ok().and_then(|d| match &d.action {
                Action::Model { request }
                    if session.can_continue()
                        && flow.completed_followup.is_none()
                        && !pending_messages
                        && (request.purpose != Purpose::Review
                            || request.note_refs == flow.source.note_refs
                            || (request.note_refs.is_empty()
                                && crew.config.orchestrator.as_deref()
                                    != Some(request.role.as_str())))
                        && attempt
                            .assignment
                            .same_execution(&request.assignment(flow.crew)) =>
                {
                    Some(request.clone())
                }
                _ => None,
            });
            if continuation.is_some() {
                let continued = store
                    .continue_workflow_decision(flow, attempt.id, input_command, decision?)
                    .and_then(|()| notes::continuation_prompt(store, flow));
                let next_prompt = match continued {
                    Ok(prompt) => prompt,
                    Err(error) => {
                        settle_or_abort(store, &mut session, host)?;
                        let evidence = session.close(store, host)?;
                        observe(
                            store,
                            host,
                            Activity::Stopped {
                                attempt: &attempt,
                                evidence: &evidence,
                            },
                        )?;
                        ensure!(evidence.confirmed(), "provider cleanup remains unconfirmed");
                        if store.apply_pending_messages(flow)? {
                            return Ok(Status::Advanced);
                        }
                        if store.task(flow.task_id)?.state == TaskState::Interrupted {
                            return Ok(Status::Interrupted);
                        }
                        return repair::reject(
                            store,
                            flow,
                            attempt.id,
                            input_command,
                            &rejected_response,
                            error,
                        );
                    }
                };
                if let Err(error) = session.defer(store) {
                    let _ = session.abort(store);
                    return Err(error);
                }
                observe(
                    store,
                    host,
                    Activity::Decision {
                        task_id: flow.task_id,
                        attempt_id: attempt.id,
                        action: &flow.action,
                        continuing: true,
                    },
                )?;
                // The active conversation already has the request, crew and work.
                // Send the changed instruction and durable allocation, not a copy
                // of the full history or a new orchestration call per tool.
                message_ids.clear();
                prompt = next_prompt;
                continue;
            }
            settle_or_abort(store, &mut session, host)?;
            let evidence = session.close(store, host)?;
            observe(
                store,
                host,
                Activity::Stopped {
                    attempt: &attempt,
                    evidence: &evidence,
                },
            )?;
            ensure!(evidence.confirmed(), "provider cleanup remains unconfirmed");
            if store.apply_pending_messages(flow)? {
                return Ok(Status::Advanced);
            }
            if store.task(flow.task_id)?.state == TaskState::Interrupted {
                return Ok(Status::Interrupted);
            }
            if session.message_handoff_requested()
                && store.attempt(attempt.id)?.stop_requested == Some(Outcome::Fallback)
                && store.quota_stop(attempt.id)?.is_none()
                && terminal != Terminal::Failed
            {
                // A queued follow-up can be deleted after it has already stopped
                // further tool admission. Keep the old decision discarded and let
                // the same assignment inspect the completed work before continuing.
                return continue_after_withdrawn_message(store, flow);
            }
            let decision = match decision {
                Ok(value) => value,
                Err(error) => {
                    if error.is::<Rejected>() {
                        return repair::reject(
                            store,
                            flow,
                            attempt.id,
                            input_command,
                            &rejected_response,
                            error,
                        );
                    }
                    flow.active = Some(ActiveStep::Dispatching);
                    store.save_workflow(flow)?;
                    candidate_failed(
                        store,
                        flow.task_id,
                        Some(&attempt),
                        &flow.source.model.model,
                        &error,
                    )?;

                    break 'execution error;
                }
            };
            if let Err(error) =
                store.accept_workflow_decision(flow, attempt.id, input_command, decision)
            {
                return repair::reject(
                    store,
                    flow,
                    attempt.id,
                    input_command,
                    &rejected_response,
                    error,
                );
            }
            observe(
                store,
                host,
                Activity::Decision {
                    task_id: flow.task_id,
                    attempt_id: attempt.id,
                    action: &flow.action,
                    continuing: false,
                },
            )?;
            return Ok(match &flow.action {
                Action::Ask { question, .. } => Status::AwaitingInput(question.clone()),
                _ => Status::Advanced,
            });
        }
    };
    if let Some(limit) = error.downcast_ref::<crate::policy::QuotaLimitReached>() {
        return store.ask_limit(flow, catalog, limit);
    }
    if flow.pending_conversation.is_some() {
        return conversation::finish(store, flow, None, Err(error));
    }
    Err(error)
}

fn continue_after_withdrawn_message(store: &mut Store, flow: &mut Workflow) -> Result<Status> {
    flow.active = None;
    flow.feedback = "The queued follow-up was withdrawn after interrupting further execution. Continue the existing request from the saved artifacts and actual tool results. Some proposed actions may not have run; do not replay completed actions or reuse an interrupted decision.".into();
    store.save_workflow(flow)?;
    Ok(Status::Advanced)
}

fn run_model(
    store: &mut Store,
    session: &mut Session,
    attempt: &Attempt,
    prompt: &Prompt,
    message_ids: &[i64],
    host: &mut impl Host,
) -> Result<(Terminal, String)> {
    let id = attempt.id;
    if session.between_turns() && host.cancelled(Active::Model(id))? {
        session.interrupt(store)?;
        return Ok((Terminal::Interrupted, String::new()));
    }
    store.begin_timeline_turn(attempt.task_id)?;
    let sending = store.record_message_sending(attempt.task_id, attempt.id, message_ids)?;
    let turns = session.turns_started();
    let started = session.start(store, &prompt.text);
    if started.is_err() && session.turns_started() == turns {
        store.record_messages_unsent(attempt.task_id, attempt.id, sending)?;
    }
    started?;
    store.record_message_delivery(attempt.task_id, attempt.id, message_ids)?;
    let mut input = prompt.input.clone();
    input.turn = session.turns_started();
    input.resumed = session.resumed();
    input.session_bytes = if input.turn == 1 {
        session.session_instruction_bytes()
    } else {
        0
    };
    input.tool_schema_bytes = if input.turn == 1 {
        session.tool_schema_bytes()
    } else {
        0
    };
    store.record_prompt_input(attempt.id, &input)?;
    let mut final_text = String::new();
    let mut stopping = false;
    loop {
        if !stopping && host.cancelled(Active::Model(id))? {
            session.interrupt(store)?;
            stopping = true;
        }
        store.flush_timeline_due()?;
        let (text, terminal) = session.poll(store, POLL, attempt, host)?;
        if let Some(text) = text {
            ensure!(
                text.len() <= DECISION_LIMIT,
                "model decision exceeds the transport limit"
            );
            final_text = text;
        }
        if let Some(terminal) = terminal {
            store.end_timeline_turn(attempt.task_id)?;
            return Ok((terminal, final_text));
        }
    }
}

fn check_step(
    store: &mut Store,
    flow: &mut Workflow,
    commands: Vec<CommandRequest>,
    on_failure: ModelRequest,
    on_success: Option<Box<ModelRequest>>,
    host: &mut impl Host,
) -> Result<Status> {
    ensure!(!commands.is_empty(), "a check action requires commands");
    let mut ids = Vec::new();
    for request in commands {
        let permission = loop {
            if host.cancelled(Active::Task(flow.task_id))? {
                store.cancel_task(flow.task_id)?;
                return Ok(Status::Interrupted);
            }
            if store.task(flow.task_id)?.state == TaskState::Interrupted {
                return Ok(Status::Interrupted);
            }
            if store.apply_pending_messages(flow)? {
                return Ok(Status::Advanced);
            }
            if let Some(permission) = host.command_permission(&request)? {
                break permission;
            }
            std::thread::sleep(POLL);
        };
        let mut running = RunningCommand::start_in_workflow(
            store,
            flow.task_id,
            request,
            &permission,
            Some(WorkflowBoundary {
                checkpoint: flow.checkpoint,
                revision: flow.revision,
            }),
        )?;
        let id = running.id();
        flow.active = Some(ActiveStep::Command(id));
        store.save_workflow(flow)?;
        let run = store.command(id)?;
        observe(store, host, Activity::CheckStarted(&run))?;
        loop {
            if host.cancelled(Active::Command(id))? {
                // Persist before asking for cleanup evidence or sending signals.
                store.request_command_stop(id, Outcome::Cancelled)?;
                let stopped = running.settle(store)?;
                let evidence = match running.observed_stop(store, &stopped)? {
                    Some(proof) => proof,
                    None => host.command_stop(&stopped)?,
                };
                let run = running.cancel(store, evidence)?;
                observe(store, host, Activity::CheckFinished(&run))?;
                ensure!(
                    run.stop.as_ref().is_some_and(StopEvidence::confirmed),
                    "command cleanup remains unconfirmed"
                );
                return Ok(Status::Interrupted);
            }
            if running.poll(store, POLL)? {
                break;
            }
        }
        let stopped = running.settle(store)?;
        let external = match running.observed_stop(store, &stopped)? {
            Some(proof) => proof,
            None => host.command_stop(&stopped)?,
        };
        let run = running.finish(store, external)?;
        observe(store, host, Activity::CheckFinished(&run))?;
        ensure!(
            run.stop.as_ref().is_some_and(StopEvidence::confirmed),
            "command cleanup remains unconfirmed"
        );
        if store.apply_pending_messages(flow)? {
            return Ok(Status::Advanced);
        }
        if store.task(flow.task_id)?.state == TaskState::Interrupted {
            return Ok(Status::Interrupted);
        }
        let failed = run.outcome != Some(Outcome::Succeeded)
            || run.final_revision.as_ref() != Some(&run.input_revision);
        ids.push(id);
        if failed {
            break;
        }
    }
    let runs = ids
        .iter()
        .map(|id| store.command(*id))
        .collect::<Result<Vec<_>>>()?;
    let unchanged = runs
        .iter()
        .all(|run| run.final_revision.as_ref() == Some(&run.input_revision));
    if unchanged
        && runs
            .iter()
            .all(|run| run.outcome == Some(Outcome::Succeeded))
    {
        if let Some(next) = on_success {
            store.continue_after_checks(flow, &ids, *next)?;
            return Ok(Status::Advanced);
        }
        store.complete_workflow(flow, storage::Evidence::Commands(&ids))?;
        return Ok(Status::Completed);
    }
    // Include actual persisted exit/output evidence in the next model input.
    flow.feedback = "Checks did not verify the current artifacts. Inspect the recorded command result and changed artifacts, repair if needed, and choose the verification appropriate to the task. Do not report failed or unrun checks as passing.".into();
    flow.action = Action::Model {
        request: on_failure,
    };
    flow.active = None;
    store.save_workflow_with_check_return(flow, &ids)?;
    Ok(Status::Advanced)
}

/// The model needs role instructions and availability, not execution settings.
fn prompt_crew(crew: &CrewRevision) -> serde_json::Value {
    let config = &crew.config;
    let unavailable = |role: &str, function: Option<&str>| {
        config
            .configured_execution(role, function)
            .err()
            .map(|e| e.to_string())
    };
    let roles: Vec<_> = config
        .roles
        .iter()
        .map(|role| {
            let functions: Vec<_> = role
                .functions
                .iter()
                .map(|id| json!({"id":id,"unavailable":unavailable(&role.id, Some(id))}))
                .collect();
            json!({"id":role.id,"name":role.name,
            "required":role.required,"instructions":role.instructions,
            "unavailable":unavailable(&role.id, None),"functions":functions})
        })
        .collect();
    let functions: Vec<_> = config
        .functions
        .iter()
        .filter(|f| config.roles.iter().any(|r| r.functions.contains(&f.id)))
        .map(|f| json!({"id":f.id,"name":f.name,"instructions":f.instructions}))
        .collect();
    json!({"reference":crew.reference,"name":config.name,
        "instructions":config.instructions,"orchestrator":config.orchestrator,
        "roles":roles,"functions":functions})
}

/// One outer turn's text with the measured composition Sitta records for it.
/// The turn number and resumed flag are filled in when the turn starts.
pub(crate) struct Prompt {
    pub text: String,
    pub input: PromptInput,
}
impl Prompt {
    /// Measure a prompt made of a fixed text followed by one JSON object,
    /// recording the encoded size of each top-level piece. Nested `handoff`
    /// pieces are measured separately because they change at different rates.
    fn measured(
        shape: PromptShape,
        rules: &str,
        heading: &str,
        context: &serde_json::Map<String, serde_json::Value>,
        lead: bool,
        purpose: Option<Purpose>,
        decision_repair: bool,
    ) -> Result<Self> {
        let mut pieces = std::collections::BTreeMap::new();
        pieces.insert("rules".to_owned(), rules.len() as u64);
        for (key, value) in context {
            match value.as_object().filter(|_| key == "handoff") {
                Some(nested) => {
                    for (inner, value) in nested {
                        pieces.insert(
                            format!("{key}.{inner}"),
                            serde_json::to_vec(value)?.len() as u64,
                        );
                    }
                }
                None => {
                    pieces.insert(key.clone(), serde_json::to_vec(value)?.len() as u64);
                }
            }
        }
        let data = serde_json::to_string(context)?;
        let text = if rules.is_empty() {
            format!("{heading}\n{data}")
        } else {
            format!("{rules}\n{heading}\n{data}")
        };
        Ok(Self {
            input: PromptInput {
                turn: 0,
                shape,
                total_bytes: text.len() as u64,
                session_bytes: 0,
                tool_schema_bytes: 0,
                pieces,
                omitted: vec![],
                held: Default::default(),
                resumed: false,
                lead,
                purpose,
                decision_repair,
                notes: Default::default(),
            },
            text,
        })
    }
}

/// Task-data pieces a resumed conversation keeps from its earlier turns.
/// Everything else (the assignment, messages, plan, checks, tools, responses)
/// is sent each time. The fixed rules are not a message piece: the adapter
/// hands them to the CLI's session-level instructions, and `held` records
/// their digest under `rules` so a resumed conversation whose session holds
/// other rules receives the current ones in the message.
const STABLE_PIECES: [&str; 6] = [
    "handoff.task",
    "handoff.team",
    "workspace_root_entries",
    "root_listing_may_be_partial",
    "native_tool_context_is_partial",
    "starting_commit",
];

fn digest(bytes: &[u8]) -> String {
    use sha2::Digest;
    format!("{:x}", sha2::Sha256::digest(bytes))
}

/// The rules the adapter hands to the CLI's session-level instructions when
/// it opens or resumes the conversation of this attempt. They depend only on
/// the provider, the role and the task's pinned crew, so every attempt of one
/// execution hands over the same text.
pub(crate) fn session_instructions(
    store: &Store,
    attempt: &Attempt,
    decision_tool: bool,
) -> Result<String> {
    let provider = Provider::for_model(&attempt.assignment.model)
        .context("selected provider product is unsupported")?;
    let crew = store.task_crew_revision(attempt.task_id)?;
    Ok(prompt::session_rules(
        provider,
        &attempt.assignment.role,
        &crew.config,
        decision_tool,
    ))
}

/// Task data gathered before admission; the text is rendered once the
/// connection says whether the conversation was resumed.
pub(crate) struct PromptBuild {
    rules: prompt::Instructions,
    context: serde_json::Map<String, serde_json::Value>,
    lead: bool,
    purpose: Purpose,
    decision_repair: bool,
    notes: crate::NoteInput,
}
impl PromptBuild {
    /// Digest of each stable piece as this request would send it. The task's
    /// state is left out: it only says Ready or Waiting at admission.
    fn digests(&self) -> Result<std::collections::BTreeMap<String, String>> {
        let mut digests = std::collections::BTreeMap::new();
        digests.insert("rules".into(), digest(self.rules.fixed.as_bytes()));
        for piece in &STABLE_PIECES {
            let value = match piece.split_once('.') {
                Some((outer, inner)) => self.context[outer].get(inner),
                None => self.context.get(*piece),
            };
            let Some(value) = value else { continue };
            let mut value = value.clone();
            if *piece == "handoff.task" {
                value.as_object_mut().map(|task| task.remove("state"));
            }
            digests.insert((*piece).into(), digest(&serde_json::to_vec(&value)?));
        }
        Ok(digests)
    }

    /// A new conversation carries the fixed rules in its session-level
    /// instructions, so the message holds only the conditional rules and the
    /// task data. A resumed conversation already holds its earlier turns, so
    /// pieces whose digest matches what it holds are left out with a line
    /// saying so; when the rules its session holds differ from the current
    /// text, or are unknown, the message repeats the current rules. A
    /// decision repair and a review always receive the full task data: the
    /// first corrects a proposal that may have lost context, the second never
    /// resumes. A conversation without recorded digests gets the full context.
    fn render(
        &self,
        resumed: bool,
        held: Option<&std::collections::BTreeMap<String, String>>,
    ) -> Result<Prompt> {
        let digests = self.digests()?;
        let repeat_rules = resumed && held.is_none_or(|h| h.get("rules") != digests.get("rules"));
        let held =
            held.filter(|_| resumed && !self.decision_repair && self.purpose != Purpose::Review);
        let mut context = self.context.clone();
        let mut omitted = Vec::new();
        if let Some(held) = held {
            for piece in STABLE_PIECES {
                if digests
                    .get(piece)
                    .is_some_and(|d| held.get(piece) == Some(d))
                {
                    match piece.split_once('.') {
                        Some((outer, inner)) => {
                            context[outer].as_object_mut().map(|o| o.remove(inner));
                        }
                        None => {
                            context.remove(piece);
                        }
                    }
                    omitted.push(piece.to_owned());
                }
            }
        }
        let mut parts = Vec::new();
        if repeat_rules {
            parts.push("The session instructions this conversation started with no longer apply; these rules replace them.".to_owned());
            parts.push(self.rules.fixed.clone());
        }
        if !omitted.is_empty() {
            parts.push(format!(
                "Earlier turns of this conversation already hold {} and they still apply; this turn sends only what changed.",
                omitted.join(", ")
            ));
        }
        if !self.rules.conditional.is_empty() {
            parts.push(self.rules.conditional.clone());
        }
        let rules = parts.join("\n");
        let mut prompt = Prompt::measured(
            if omitted.is_empty() {
                PromptShape::Full
            } else {
                PromptShape::Delta
            },
            &rules,
            "Task data:",
            &context,
            self.lead,
            Some(self.purpose),
            self.decision_repair,
        )?;
        prompt.input.omitted = omitted;
        prompt.input.held = digests;
        prompt.input.notes = self.notes;
        Ok(prompt)
    }
}

/// What the conversation this attempt resumed already holds: the digests its
/// latest earlier attempt of the same execution recorded with its first turn.
fn conversation_held(
    store: &Store,
    attempt: &Attempt,
) -> Result<Option<std::collections::BTreeMap<String, String>>> {
    use rusqlite::OptionalExtension;
    let mut query = store
        .db
        .prepare("SELECT id,data FROM attempts WHERE task_id=?1 AND id<?2 ORDER BY id DESC")?;
    let rows = query.query_map(rusqlite::params![attempt.task_id, attempt.id], |r| {
        Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
    })?;
    for row in rows {
        let (id, raw) = row?;
        let previous: Attempt = decode(raw)?;
        if !attempt.assignment.same_execution(&previous.assignment) {
            continue;
        }
        let raw: Option<String> = store
            .db
            .query_row(
                "SELECT data FROM prompt_inputs WHERE attempt_id=?1 AND turn=1",
                [id],
                |r| r.get(0),
            )
            .optional()?;
        return Ok(raw
            .map(decode::<PromptInput>)
            .transpose()?
            .map(|input| input.held)
            .filter(|held| !held.is_empty()));
    }
    Ok(None)
}

fn prompt(
    store: &Store,
    flow: &Workflow,
    request: &ModelRequest,
) -> Result<(PromptBuild, Option<i64>, Vec<i64>)> {
    let mut handoff = store.handoff(flow.task_id)?;
    handoff.crew = Some(store.task_crew_revision(flow.task_id)?);
    let (input_command, last_command) = store.last_workflow_command(flow.task_id)?;
    let responsibilities = store.task_plan(flow.task_id)?;
    let shared_notes = notes::context(&store.db, flow.task_id, request)?;
    let notes = shared_notes.measure;
    let mut recent_native_tools = store.recent_agent_tools(flow.task_id)?;
    if request.purpose == Purpose::Review {
        // Native helpers also carry model prose. Their prompts and conclusions
        // must not bypass the lead's explicit note selection for a review.
        recent_native_tools.retain(|run| !matches!(run.tool, crate::AgentTool::Subagent { .. }));
    }
    let checks = flow
        .verification
        .map(|id| store.verification(flow.task_id, id))
        .transpose()?;
    let snapshot = handoff.crew.as_ref().context("task crew is missing")?;
    let instructions = prompt::instructions(flow, request, snapshot)?;
    let mut entries = Vec::new();
    {
        for entry in std::fs::read_dir(&handoff.task.workspace)?.take(256) {
            let entry = entry?;
            entries.push(entry.file_name().to_string_lossy().into_owned());
        }
        entries.sort();
    }
    let user_messages = store.message_context(flow.task_id, flow.user_message)?;
    let message_ids = user_messages["messages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| m["id"].as_i64())
        .collect();
    // Keep task evidence intact; project execution settings instead of sending
    // the discovery catalog, policy and historical configuration to the model.
    let crew = prompt_crew(snapshot);
    let handoff = json!({"task":handoff.task,"checkpoint":handoff.checkpoint,
        "previous_attempt":handoff.previous_attempt,"team":crew});
    let execution = json!({"role":request.role,"function":request.function,
        "purpose":request.purpose,"instructions":request.instructions,"reason":request.reason,"note_refs":request.note_refs});
    let mut context = json!({"shared_notes":shared_notes,"handoff":handoff, "execution":execution,
        "user_messages":user_messages, "previous_response":flow.last_response,
        "responsibilities":responsibilities,"verified_checks":checks,"completed_followup":flow.completed_followup,"task_title":flow.title,"pull_request":flow.pull_request,"feedback":flow.feedback, "last_command":last_command,
        "recent_native_tools":recent_native_tools, "native_tool_context_is_partial":true,
        "workspace_root_entries":entries, "root_listing_may_be_partial":entries.len() == 256});
    // Only a start that missed the remote needs context: the model decides
    // whether newer remote commits matter, without an extra call otherwise.
    if let Some(error) = store
        .git_workspace(flow.task_id)?
        .and_then(|git| git.fetch_error)
    {
        context["starting_commit"] = json!({"source":"local_fallback",
            "meaning":"Refreshing the starting branch from its remote failed, so the worktree starts from the local commit; the remote may have newer commits.",
            "fetch_error":error.chars().take(500).collect::<String>()});
    }
    if request.purpose == Purpose::Review {
        context["previous_response"] = serde_json::Value::Null;
        context["feedback"] = serde_json::Value::Null;
        context["handoff"]["checkpoint"] = serde_json::Value::Null;
        context["handoff"]["previous_attempt"] = serde_json::Value::Null;
        if let Some(plan) = context["responsibilities"].as_object_mut() {
            plan.remove("evidence");
        }
        if let Some(checks) = context["verified_checks"].as_object_mut() {
            checks.remove("assessment");
        }
    }
    if let Some(repair) = &flow.decision_repair {
        context["decision_repair"] = if request.purpose == Purpose::Review {
            // Rejected model prose cannot bypass independent review selection.
            json!({"reason":repair.reason})
        } else {
            json!({"reason":repair.reason, "rejected_response":repair.rejected_response})
        };
    }
    check_context_size(&serde_json::to_string(&context)?)?;
    let serde_json::Value::Object(context) = context else {
        unreachable!("task context is an object")
    };
    Ok((
        PromptBuild {
            rules: instructions,
            context,
            lead: snapshot.config.orchestrator.as_deref() == Some(request.role.as_str()),
            purpose: request.purpose,
            decision_repair: flow.decision_repair.is_some(),
            notes,
        },
        input_command,
        message_ids,
    ))
}

fn check_context_size(context: &str) -> Result<()> {
    ensure!(
        context.len() <= 512 * 1024,
        "task context exceeds one prompt; reduce stored context before continuing"
    );
    Ok(())
}
