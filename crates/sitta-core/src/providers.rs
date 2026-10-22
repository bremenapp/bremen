//! The supported CLI adapters and their shared application boundary.
//! Protocols, quota evidence and physical cleanup remain adapter-owned.
pub(crate) mod catalog;
pub(crate) mod compatibility;
pub use catalog::{
    MissingModelReason, ModelCatalogDiagnostics, ModelCatalogSource, ModelExclusion,
    ModelExclusionReason,
};
mod inheritance;
pub use compatibility::{CLICompatibility, CompatibilityError, CompatibilityStatus};
pub(crate) mod launcher;
mod state;
pub use inheritance::{InheritanceItem, InheritanceState};
pub(crate) use state::{saved_usage, State};

use crate::{antigravity::*, claude::*, codex::*, *};
use anyhow::{ensure, Result};
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Provider {
    Codex,
    Claude,
    /// The Antigravity CLI (identity `google` / `antigravity-cli`). Saved
    /// settings, snapshots and the Swift app still spell this provider `gemini`.
    #[serde(rename = "gemini")]
    Antigravity,
}
impl Provider {
    pub fn identity(self) -> (&'static str, &'static str) {
        match self {
            Self::Codex => ("openai", "codex"),
            Self::Claude => ("anthropic", "claude-code"),
            Self::Antigravity => ("google", "antigravity-cli"),
        }
    }
    pub fn for_model(model: &ModelId) -> Option<Self> {
        [Self::Codex, Self::Claude, Self::Antigravity]
            .into_iter()
            .find(|p| p.matches(model))
    }
    pub(crate) fn matches(self, model: &ModelId) -> bool {
        let (provider, product) = self.identity();
        model.provider == provider && model.product == product
    }
    pub(crate) fn tool_instructions(self) -> &'static str {
        match self {
            Self::Codex => crate::codex::tool_instructions(),
            Self::Claude => crate::claude::tool_instructions(),
            Self::Antigravity => crate::antigravity::tool_instructions(),
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Client {
    pub provider: Provider,
    pub executable: PathBuf,
    /// Bound by metadata discovery, never inferred from a display name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    /// None retains the existing CLI login. Managed accounts use separate homes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Last accepted connection evidence; never an execution permission.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cli_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compatibility: Option<CLICompatibility>,
    /// Last accepted catalog diagnostics, used without launching the CLI.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_catalog: Option<ModelCatalogDiagnostics>,
}

/// Metadata-only connection progress. No stage starts a model turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionStage {
    FindingExecutable,
    CheckingLogin,
    SigningIn,
    LoadingModels,
    Connected,
    Failed,
    Cancelled,
}
impl Client {
    /// Installation maintenance uses the selected launcher and its companion
    /// runtime, without opening a model session or changing an account profile.
    pub fn update_command(&self) -> Result<crate::supervisor::ProcessCommand> {
        self.validate()?;
        let mut command = launcher::command(&self.executable)?;
        command.args = vec!["update".into()];
        Ok(command)
    }

    pub fn installed_version(&self, workspace: &Path) -> Result<String> {
        Ok(compatibility::Check::version(
            self.provider,
            launcher::command(&self.executable)?,
            workspace,
        )?
        .version)
    }

    pub fn new(provider: Provider, executable: PathBuf) -> Self {
        Self {
            provider,
            executable,
            account: None,
            profile: None,
            label: None,
            cli_version: None,
            compatibility: None,
            model_catalog: None,
        }
    }

    pub(crate) fn matches(&self, model: &ModelId) -> bool {
        self.provider.matches(model)
            && (self.account.is_some() || self.profile.is_none())
            && self
                .account
                .as_ref()
                .is_none_or(|account| account == &model.account)
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.executable.is_absolute(),
            "The executable path must be absolute"
        );
        if let Some(profile) = &self.profile {
            ensure!(
                matches!(self.provider, Provider::Codex | Provider::Claude),
                "This provider does not support multiple registered accounts"
            );
            ensure!(
                profile.is_absolute(),
                "The account profile folder was not found"
            );
        }
        ensure!(
            self.account.as_ref().is_none_or(|s| !s.is_empty()),
            "The account identity is empty"
        );
        Ok(())
    }

    /// Official login only; the CLI owns OAuth, credential storage and refresh.
    pub fn login_command(&self) -> Result<crate::supervisor::ProcessCommand> {
        self.validate()?;
        ensure!(
            self.profile.is_some(),
            "A separate account profile is required"
        );
        match self.provider {
            Provider::Codex => {
                crate::codex::login_command(&self.executable, self.profile.as_deref())
            }
            Provider::Claude => {
                crate::claude::login_command(&self.executable, self.profile.as_deref())
            }
            Provider::Antigravity => {
                anyhow::bail!("This provider does not support adding accounts")
            }
        }
    }

    pub fn validate_login_support(&self, version: &str, help: Result<String>) -> Result<()> {
        let check = compatibility::Check::new(self.provider, version);
        let help = check.require("subscription sign-in options", help)?;
        let supported = match self.provider {
            Provider::Codex => help.contains("--config") && help.contains("login"),
            Provider::Claude => help.contains("--claudeai"),
            Provider::Antigravity => false,
        };
        check.require(
            "subscription sign-in options",
            if supported {
                Ok(())
            } else {
                Err(anyhow::anyhow!("missing sign-in options"))
            },
        )
    }

    pub fn discover(&self, store: &mut Store, workspace: &Path) -> Result<Discovery> {
        self.discover_with_credits(store, workspace, false)
    }
    pub fn discover_with_credits(
        &self,
        store: &mut Store,
        workspace: &Path,
        allow_credits: bool,
    ) -> Result<Discovery> {
        self.discover_with_progress(store, workspace, allow_credits, &mut |_| {})
    }

    pub fn discover_with_progress(
        &self,
        store: &mut Store,
        workspace: &Path,
        allow_credits: bool,
        progress: &mut dyn FnMut(ConnectionStage),
    ) -> Result<Discovery> {
        self.validate()?;
        if let Some(profile) = &self.profile {
            ensure!(profile.is_dir(), "The account profile folder was not found");
        }
        progress(ConnectionStage::CheckingLogin);
        let discovery = match self.provider {
            Provider::Codex => CodexDiscovery::read_with_profile(
                store,
                &self.executable,
                workspace,
                allow_credits,
                self.profile.as_deref(),
                progress,
            )
            .map(Discovery::Codex),
            Provider::Claude => ClaudeDiscovery::read_with_profile(
                store,
                &self.executable,
                workspace,
                allow_credits,
                self.profile.as_deref(),
                progress,
            )
            .map(Discovery::Claude),
            Provider::Antigravity => AntigravityDiscovery::read_with_progress(
                store,
                &self.executable,
                allow_credits,
                progress,
            )
            .map(Discovery::Antigravity),
        }?;
        ensure!(
            self.account
                .as_deref()
                .is_none_or(|id| id == discovery.account()),
            "The signed-in account differs from the registered account. Check the connection."
        );
        Ok(discovery)
    }
}
pub enum Discovery {
    Codex(CodexDiscovery),
    Claude(ClaudeDiscovery),
    Antigravity(AntigravityDiscovery),
}
impl Discovery {
    pub fn account(&self) -> &str {
        match self {
            Self::Codex(d) => &d.account,
            Self::Claude(d) => &d.account,
            Self::Antigravity(d) => &d.account,
        }
    }

    /// Version established by the same handshake that checked the account and
    /// protocol; callers need not launch another CLI just to label a connection.
    pub fn cli_version(&self) -> &str {
        match self {
            Self::Codex(d) => &d.cli_version,
            Self::Claude(d) => &d.cli_version,
            Self::Antigravity(d) => &d.cli_version,
        }
    }

    /// Emitted only after every required adapter check succeeds, including
    /// for tested releases; optional checks that failed are listed by name.
    pub fn compatibility(&self) -> CLICompatibility {
        let (provider, unverified) = match self {
            Self::Codex(d) => (Provider::Codex, &d.unverified),
            Self::Claude(d) => (Provider::Claude, &d.unverified),
            Self::Antigravity(d) => (Provider::Antigravity, &d.unverified),
        };
        provider.compatibility(self.cli_version(), unverified)
    }

    pub fn model_catalog(&self) -> &ModelCatalogDiagnostics {
        match self {
            Self::Codex(d) => &d.model_catalog,
            Self::Claude(d) => &d.model_catalog,
            Self::Antigravity(d) => &d.model_catalog,
        }
    }

    pub fn capabilities(&self) -> Vec<ModelCapabilities> {
        match self {
            Self::Codex(d) => d.capabilities(),
            Self::Claude(d) => d.capabilities(),
            Self::Antigravity(d) => d.capabilities(),
        }
    }
    pub fn observations(&self) -> &[QuotaObservation] {
        match self {
            Self::Codex(d) => &d.quota.observations,
            Self::Claude(d) => &d.quota.observations,
            Self::Antigravity(d) => &d.quota.observations,
        }
    }
    pub fn authorize(&self, assignment: &Assignment, policy: &Policy) -> Result<()> {
        let at = crate::store::now()?;
        match self {
            Self::Codex(d) => d.quota.authorize(assignment, policy, at),
            Self::Claude(d) => d.quota.authorize(assignment, policy, at),
            Self::Antigravity(d) => d.quota.authorize(assignment, policy, at),
        }
    }
    pub(crate) fn connect(&self, store: &mut Store, id: i64) -> Result<NativeSession> {
        match self {
            Self::Codex(d) => CodexAttempt::connect_native(store, id, d)
                .map(|s| NativeSession::Codex(Box::new(s))),
            Self::Claude(d) => ClaudeAttempt::connect_native(store, id, d)
                .map(|s| NativeSession::Claude(Box::new(s))),
            Self::Antigravity(d) => AntigravityAttempt::connect_native(store, id, d)
                .map(|s| NativeSession::Antigravity(Box::new(s))),
        }
    }
}

/// The host's decision about the exact live request. Scope stays provider-defined:
/// Codex may request a turn permission or file root; Claude and Antigravity gate a call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApprovalDecision {
    Approve,
    Decline,
    Cancel,
}

/// A response to the exact pending request. Content is only for MCP elicitation;
/// it stays in memory and is never reused for another request.
#[derive(Clone, Debug, PartialEq)]
pub struct ApprovalResponse {
    pub decision: ApprovalDecision,
    pub content: Option<serde_json::Value>,
}
impl From<ApprovalDecision> for ApprovalResponse {
    fn from(decision: ApprovalDecision) -> Self {
        Self {
            decision,
            content: None,
        }
    }
}

pub(crate) mod elicitation;

/// No approval was sent. Poll provider events, then retry the same receipt and
/// decision if the request remains pending. Cancellation need not wait.
#[derive(Debug)]
pub struct ApprovalPendingInput;
impl std::fmt::Display for ApprovalPendingInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("provider input must be observed before approving this request")
    }
}
impl std::error::Error for ApprovalPendingInput {}

/// Retain connection-local identities and complete provider permission context.
/// This type cannot be deserialized into execution authority.
#[derive(Clone, Debug, PartialEq)]
pub enum NativeApproval {
    Codex(CodexApproval),
    Claude(ClaudeApproval),
    Antigravity(AntigravityApproval),
}

pub(crate) enum NativeSession {
    Codex(Box<CodexAttempt>),
    Claude(Box<ClaudeAttempt>),
    Antigravity(Box<AntigravityAttempt>),
}

pub(crate) enum Event {
    Codex(CodexEvent),
    Claude(ClaudeEvent),
    Antigravity(AntigravityEvent),
}

/// Borrowed provider observations, never execution authority or verified results.
#[derive(Debug)]
pub enum ProviderEvent<'a> {
    Codex(&'a CodexEvent),
    Claude(&'a ClaudeEvent),
    Antigravity(&'a AntigravityEvent),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Terminal {
    Completed,
    Interrupted,
    Failed,
}
impl Event {
    pub fn as_ref(&self) -> ProviderEvent<'_> {
        match self {
            Self::Codex(e) => ProviderEvent::Codex(e),
            Self::Claude(e) => ProviderEvent::Claude(e),
            Self::Antigravity(e) => ProviderEvent::Antigravity(e),
        }
    }
    // Retire host prompts when a provider resolves the matching request.
    // Codex replies sent here are already retired by the session itself.
    pub fn revoked_approval(&self) -> Option<NativeApproval> {
        match self {
            Self::Codex(CodexEvent::ApprovalRevoked(request)) => {
                Some(NativeApproval::Codex(request.clone()))
            }
            Self::Claude(ClaudeEvent::ApprovalResolved { request, .. }) => {
                Some(NativeApproval::Claude(request.clone()))
            }
            Self::Antigravity(AntigravityEvent::ApprovalResolved { request, .. }) => {
                Some(NativeApproval::Antigravity(request.clone()))
            }
            _ => None,
        }
    }
    pub fn result(self) -> (Option<String>, Option<Terminal>) {
        fn terminal(status: TurnStatus) -> Option<Terminal> {
            match status {
                TurnStatus::Completed => Some(Terminal::Completed),
                TurnStatus::Interrupted => Some(Terminal::Interrupted),
                TurnStatus::Failed => Some(Terminal::Failed),
                TurnStatus::Running => None,
            }
        }
        match self {
            Self::Codex(CodexEvent::Message {
                text,
                complete: true,
                final_answer: true,
                ..
            })
            | Self::Claude(ClaudeEvent::FinalAnswer { text }) => (Some(text), None),
            Self::Codex(CodexEvent::Turn { status, .. }) => (None, terminal(status)),
            Self::Claude(ClaudeEvent::Turn { status, .. }) => (None, terminal(status)),
            Self::Antigravity(AntigravityEvent::Turn {
                status, summary, ..
            }) => (Some(summary), terminal(status)),
            _ => (None, None),
        }
    }
}
impl NativeSession {
    /// None denotes the explicitly unsupported legacy transport. Some(None)
    /// denotes a supported tool that the current turn did not call.
    pub fn decision_arguments(&self) -> Option<Option<serde_json::Value>> {
        match self {
            Self::Codex(s) => s.decision.as_ref().map(|inbox| inbox.arguments()),
            Self::Claude(s) => s.decision.as_ref().map(|inbox| inbox.arguments()),
            Self::Antigravity(s) => s.decision.as_ref().map(|server| server.arguments()),
        }
    }

    pub fn decision_retry_exhausted(&self) -> bool {
        match self {
            Self::Codex(s) => s.decision.as_ref().is_some_and(|inbox| inbox.exhausted()),
            Self::Claude(s) => s.decision.as_ref().is_some_and(|inbox| inbox.exhausted()),
            Self::Antigravity(s) => s.decision.as_ref().is_some_and(|server| server.exhausted()),
        }
    }

    pub fn tool_schema_bytes(&self) -> u64 {
        let supplied = match self {
            Self::Codex(s) => s.decision.is_some() && !s.state().resumed,
            Self::Claude(s) => s.decision.is_some(),
            Self::Antigravity(s) => s.decision.is_some(),
        };
        if supplied {
            let spec = if matches!(self, Self::Claude(_)) {
                crate::decision_tool::claude_spec()
            } else {
                crate::decision_tool::spec()
            };
            spec.to_string().len() as u64
        } else {
            0
        }
    }
    /// The connection reopened an earlier attempt's conversation of this execution.
    pub fn resumed(&self) -> bool {
        match self {
            Self::Codex(s) => s.state().resumed,
            Self::Claude(s) => s.state().resumed,
            Self::Antigravity(s) => s.state().resumed,
        }
    }
    pub fn turns_started(&self) -> u64 {
        match self {
            Self::Codex(s) => s.state().turns_started,
            Self::Claude(s) => s.state().turns_started,
            Self::Antigravity(s) => s.state().turns_started,
        }
    }
    /// Bytes of the rules this connection handed to the CLI's session-level
    /// instructions, excluding the user's own inherited instructions.
    pub fn session_instruction_bytes(&self) -> u64 {
        match self {
            Self::Codex(s) => s.session_instruction_bytes(),
            Self::Claude(s) => s.session_instruction_bytes(),
            Self::Antigravity(s) => s.session_instruction_bytes(),
        }
    }
    pub fn start(&mut self, store: &mut Store, prompt: &str) -> Result<()> {
        match self {
            Self::Codex(s) => s.start_turn(store, prompt).map(drop),
            Self::Claude(s) => s.start_turn(store, prompt).map(drop),
            Self::Antigravity(s) => s.start_turn(store, prompt).map(drop),
        }
    }
    pub fn poll(
        &mut self,
        store: &mut Store,
        wait: Duration,
        draining: bool,
    ) -> Result<(Option<Event>, bool)> {
        self.stop_invalid_decision(store)?;
        let result = match self {
            Self::Codex(s) => s
                .poll_event(store, wait, draining)
                .map(|(event, idle)| (event.map(Event::Codex), idle)),
            Self::Claude(s) => s
                .poll_event(store, wait, draining)
                .map(|(event, idle)| (event.map(Event::Claude), idle)),
            Self::Antigravity(s) => s
                .poll_event(store, wait, draining)
                .map(|(event, idle)| (event.map(Event::Antigravity), idle)),
        };
        self.stop_invalid_decision(store)?;
        result
    }
    fn stop_invalid_decision(&mut self, store: &mut Store) -> Result<()> {
        if self.decision_retry_exhausted()
            && store.attempt(self.attempt_id())?.stop_requested.is_none()
        {
            self.interrupt(store, Outcome::Fallback)?;
        }
        Ok(())
    }
    pub fn running(&self) -> bool {
        match self {
            Self::Codex(s) => s.state().turn_status == Some(codex::TurnStatus::Running),
            Self::Claude(s) => s.state().turn_status == Some(claude::TurnStatus::Running),
            Self::Antigravity(s) => s.state().turn_status == Some(antigravity::TurnStatus::Running),
        }
    }
    pub fn pending_approval(&self) -> Option<NativeApproval> {
        match self {
            Self::Codex(s) => s.pending_approval().cloned().map(NativeApproval::Codex),
            Self::Claude(s) => s.pending_approval().cloned().map(NativeApproval::Claude),
            Self::Antigravity(s) => s
                .pending_approval()
                .cloned()
                .map(NativeApproval::Antigravity),
        }
    }
    pub fn message_background_running(&mut self, store: &mut Store) -> Result<bool> {
        match self {
            Self::Codex(s) => s.message_background_running(store),
            Self::Claude(_) | Self::Antigravity(_) => Ok(false),
        }
    }
    pub fn message_boundary_ready(&self, store: &Store) -> Result<bool> {
        match self {
            Self::Codex(s) => s.message_boundary_ready(store),
            Self::Claude(s) => s.message_boundary_ready(store),
            Self::Antigravity(s) => s.message_boundary_ready(store),
        }
    }
    pub fn answer_approval(
        &mut self,
        store: &mut Store,
        request: &NativeApproval,
        decision: ApprovalDecision,
    ) -> Result<()> {
        match (self, request) {
            (Self::Codex(s), NativeApproval::Codex(r)) => s.answer_approval(store, r, decision),
            (Self::Claude(s), NativeApproval::Claude(r)) => s.answer_approval(store, r, decision),
            (Self::Antigravity(s), NativeApproval::Antigravity(r)) => {
                s.answer_approval(store, r, decision)
            }
            _ => anyhow::bail!("approval belongs to another provider"),
        }
    }
    pub fn answer_response(
        &mut self,
        store: &mut Store,
        request: &NativeApproval,
        response: &ApprovalResponse,
    ) -> Result<()> {
        if let (Self::Codex(s), NativeApproval::Codex(r)) = (&mut *self, request) {
            return s.answer_approval_content(
                store,
                r,
                response.decision,
                response.content.as_ref(),
            );
        }
        anyhow::ensure!(
            response.content.is_none(),
            "This approval does not accept form content"
        );
        self.answer_approval(store, request, response.decision)
    }
    pub fn settled(&self) -> bool {
        match self {
            Self::Codex(s) => {
                !s.state().protocol_failed
                    && s.state().turn_id.is_some()
                    && s.state().settled_turn == s.state().turn_id
            }
            Self::Claude(s) => {
                !s.state().protocol_failed
                    && s.state().turn_id.is_some()
                    && s.state().settled_turn == s.state().turn_id
            }
            Self::Antigravity(s) => {
                !s.state().protocol_failed
                    && s.state().turn_id.is_some()
                    && s.state().settled_turn == s.state().turn_id
            }
        }
    }
    pub fn turn_id(&self) -> Option<&str> {
        match self {
            Self::Codex(s) => s.state().turn_id.as_deref(),
            Self::Claude(s) => s.state().turn_id.as_deref(),
            Self::Antigravity(s) => s.state().turn_id.as_deref(),
        }
    }
    pub fn deferred_turns(&self) -> &[String] {
        match self {
            Self::Codex(s) => &s.state().deferred_turns,
            Self::Claude(s) => &s.state().deferred_turns,
            Self::Antigravity(s) => &s.state().deferred_turns,
        }
    }
    pub fn protocol_failed(&self) -> bool {
        match self {
            Self::Codex(s) => s.state().protocol_failed,
            Self::Claude(s) => s.state().protocol_failed,
            Self::Antigravity(s) => s.state().protocol_failed,
        }
    }
    pub fn attempt_id(&self) -> i64 {
        match self {
            Self::Codex(s) => s.state().attempt_id,
            Self::Claude(s) => s.state().attempt_id,
            Self::Antigravity(s) => s.state().attempt_id,
        }
    }
    pub fn settle_native(&mut self, store: &mut Store) -> Result<Vec<AgentToolRun>> {
        match self {
            Self::Codex(s) => s.settle_native(store),
            Self::Claude(s) => s.settle_native(store),
            Self::Antigravity(s) => s.settle_native(store),
        }
    }
    pub fn defer(&mut self, store: &mut Store) -> Result<()> {
        match self {
            Self::Codex(s) => s.defer_native_stop(store),
            Self::Claude(s) => s.defer_native_stop(store),
            Self::Antigravity(s) => s.defer_native_stop(store),
        }
    }
    pub fn interrupt(&mut self, store: &mut Store, outcome: Outcome) -> Result<()> {
        match self {
            Self::Codex(s) => s.interrupt(store, outcome),
            Self::Claude(s) => s.interrupt(store, outcome),
            Self::Antigravity(s) => s.interrupt(store, outcome),
        }
    }
    pub fn close(&mut self, store: &mut Store) -> Result<StopEvidence> {
        match self {
            Self::Codex(s) => s.close(store),
            Self::Claude(s) => s.close(store),
            Self::Antigravity(s) => s.close(store),
        }
    }
    pub(crate) fn close_observed(
        &mut self,
        store: &mut Store,
        cleanup: &mut WriterCleanup<'_>,
    ) -> Result<StopEvidence> {
        match self {
            Self::Codex(s) => s.close_with_cleanup(store, Some(cleanup)),
            Self::Claude(s) => s.close_with_cleanup(store, Some(cleanup)),
            Self::Antigravity(s) => s.close_with_cleanup(store, Some(cleanup)),
        }
    }
    pub fn abort(&mut self, store: &mut Store) -> Result<StopEvidence> {
        match self {
            Self::Codex(s) => s.abort(store, Outcome::Failed),
            Self::Claude(s) => s.abort(store, Outcome::Failed),
            Self::Antigravity(s) => s.abort(store, Outcome::Failed),
        }
    }
}

/// Status established by the adapter's own terminal protocol.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TurnStatus {
    Running,
    Completed,
    Interrupted,
    Failed,
}

pub(crate) fn native_plan(attempt: &Attempt, raw: &str) -> Result<Option<NativePlan>> {
    match Provider::for_model(&attempt.assignment.model) {
        Some(Provider::Codex) => crate::codex::saved_native_plan(attempt, raw),
        // These adapters do not report a verified native step list.
        _ => Ok(None),
    }
}

pub(crate) type WriterCleanup<'a> =
    dyn FnMut(&mut Store, &mut crate::supervisor::RunningProcess) -> Result<AgentStop> + 'a;
