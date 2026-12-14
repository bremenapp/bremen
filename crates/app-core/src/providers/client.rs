use super::catalog::ModelCatalogDiagnostics;
use super::compatibility;
use super::compatibility::{CliCompatibility, ConnectionFailure};
use super::launcher;
use super::metadata_probe::MetadataProbe;
use super::state::{Ledger, State};
use super::usage_session::UsageSession;
use crate::claude::{ClaudeApproval, ClaudeAttempt, ClaudeDiscovery, ClaudeEvent};
use crate::codex::{CodexApproval, CodexAttempt, CodexDiscovery, CodexEvent};
use crate::{
    claude, codex, AgentStop, AgentToolRun, Assignment, Attempt, ModelCapabilities, ModelId,
    NativePlan, Outcome, Policy, QuotaObservation, StopEvidence, Store,
};
use anyhow::{ensure, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub(crate) fn account_email(value: &Value) -> Option<String> {
    value
        .pointer("/account/email")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty() && s.len() <= 320 && !s.chars().any(char::is_control))
        .map(str::to_owned)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Provider {
    Codex,
    Claude,
}
impl Provider {
    /// Supported subscriptions in Settings order. Model menus have their own order.
    pub const ALL: [Self; 2] = [Self::Claude, Self::Codex];

    #[must_use]
    pub fn identity(self) -> (&'static str, &'static str) {
        match self {
            Self::Codex => ("openai", "codex"),
            Self::Claude => ("anthropic", "claude-code"),
        }
    }
    pub(crate) fn for_usage_provider(provider: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.identity().0 == provider)
    }
    #[must_use]
    pub fn for_model(model: &ModelId) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.matches(model))
    }
    pub(crate) fn matches(self, model: &ModelId) -> bool {
        let (provider, product) = self.identity();
        model.provider == provider && model.product == product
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
    /// Display-only email from the verified CLI account handshake. Never an
    /// execution identity or a credential; absent when the CLI does not report it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_email: Option<String>,
    /// None retains the existing CLI login. Managed accounts use separate homes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Last accepted connection evidence; never an execution permission.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cli_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compatibility: Option<CliCompatibility>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rehearsal: Option<super::Rehearsal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connection_evidence: Option<Box<super::ConnectionEvidence>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connection_error: Option<String>,
    /// The kind of `connection_error`, set and cleared with it. Held in
    /// memory only: an older build refuses a settings field it does not know,
    /// and the launch check finds the kind again. A saved one is read and
    /// dropped, so None beside a saved error until that check finishes.
    #[serde(default, skip_serializing, deserialize_with = "drop_saved")]
    pub connection_failure: Option<Box<ConnectionFailure>>,
    /// Orders completed metadata checks so an older settings edit cannot replace newer evidence.
    #[serde(default)]
    pub connection_checked_at_ns: u128,
    /// Last accepted catalog diagnostics, used without launching the CLI.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_catalog: Option<ModelCatalogDiagnostics>,
}

// Builds before the kind stayed in memory saved it in settings.
fn drop_saved<'de, D>(deserializer: D) -> Result<Option<Box<ConnectionFailure>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    serde::de::IgnoredAny::deserialize(deserializer)?;
    Ok(None)
}

/// Retired connections are ignored on load and omitted on the next settings save.
/// Inspect the provider tag before decoding removed adapter-specific metadata.
pub(crate) fn deserialize_clients<'de, D>(deserializer: D) -> Result<Vec<Client>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Vec::<Value>::deserialize(deserializer)?
        .into_iter()
        .filter(|value| value.get("provider").and_then(Value::as_str) != Some("antigravity"))
        .map(|value| serde_json::from_value(value).map_err(serde::de::Error::custom))
        .collect()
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
    /// Accept only a successful metadata connection; this never changes execution policy.
    pub fn accept_discovery(&mut self, discovery: &Discovery) -> Result<()> {
        ensure!(
            self.account
                .as_deref()
                .is_none_or(|id| id == discovery.account()),
            super::AccountChanged(self.provider)
        );
        let provider = match discovery {
            Discovery::Codex(_) => Provider::Codex,
            Discovery::Claude(_) => Provider::Claude,
        };
        ensure!(
            self.provider == provider,
            "Connection evidence belongs to another provider"
        );
        let identity = match discovery.rehearsal() {
            Some(identity) => identity.clone(),
            None => super::Rehearsal::read(discovery.cli_version(), &[&self.executable])?,
        };
        self.connection_evidence = Some(Box::new(match discovery {
            Discovery::Codex(d) => super::ConnectionEvidence {
                identity,
                models: serde_json::to_value(&d.models)?,
                role_tools: d.role_tools,
                source_tag_supported: d.source_tag_supported,
                turns_list: d.turns_list,
                thread_revert: d.thread_revert,
            },
            Discovery::Claude(d) => super::ConnectionEvidence {
                identity,
                models: serde_json::to_value(&d.models)?,
                role_tools: d.role_tools,
                source_tag_supported: false,
                turns_list: false,
                thread_revert: false,
            },
        }));
        self.connection_checked_at_ns = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos();
        self.connection_error = None;
        self.connection_failure = None;
        self.account = Some(discovery.account().to_owned());
        self.account_email = discovery.account_email().map(str::to_owned);
        self.cli_version = Some(discovery.cli_version().to_owned());
        self.compatibility = Some(discovery.compatibility());
        self.rehearsal = discovery.rehearsal().cloned();
        self.model_catalog = Some(discovery.model_catalog().clone());
        Ok(())
    }

    /// Remember a failed required connection check without discarding its diagnostic reason.
    pub fn reject_connection(&mut self, error: &anyhow::Error) -> Result<()> {
        self.compatibility = None;
        self.connection_error = Some(error.to_string());
        self.connection_failure = Some(Box::new(ConnectionFailure::of(self.provider, error)));
        self.connection_checked_at_ns = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos();
        Ok(())
    }

    /// Executable identity only; account and user settings still require a fresh read.
    #[must_use]
    pub fn has_current_evidence(&self) -> bool {
        self.connection_evidence.as_ref().is_some_and(|evidence| {
            self.cli_version.as_deref().is_some_and(|version| {
                evidence
                    .identity
                    .matches_executable(&self.executable, version)
            })
        })
    }

    pub(crate) fn same_connection(&self, other: &Self) -> bool {
        self.provider == other.provider
            && self.account == other.account
            && self.profile == other.profile
            && self.executable == other.executable
    }

    /// Retain the current display name and any previously verified email that
    /// this metadata result omits. Other connection evidence stays unchanged.
    pub fn retain_display_metadata(&mut self, current: &Self) {
        if self.same_connection(current) {
            self.label = current.label.clone();
            if self.account_email.is_none() {
                self.account_email = current.account_email.clone();
            }
        }
    }

    pub fn installed_version(&self, workspace: &Path) -> Result<String> {
        Ok(compatibility::Check::version(
            self.provider,
            launcher::command(&self.executable)?,
            workspace,
        )?
        .version)
    }

    #[must_use]
    pub fn new(provider: Provider, executable: PathBuf) -> Self {
        Self {
            provider,
            executable,
            account: None,
            account_email: None,
            profile: None,
            label: None,
            cli_version: None,
            compatibility: None,
            rehearsal: None,
            connection_evidence: None,
            connection_error: None,
            connection_failure: None,
            connection_checked_at_ns: 0,
            model_catalog: None,
        }
    }

    #[must_use]
    pub fn matches(&self, model: &ModelId) -> bool {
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
                self.provider.properties().multiple_accounts,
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

    /// The CLI's own sign-in for this account's profile, so it signs in the
    /// login this account runs on. The CLI opens the browser and keeps the
    /// credentials.
    pub fn sign_in_command(&self) -> Result<crate::supervisor::ProcessCommand> {
        self.validate()?;
        match self.provider {
            Provider::Codex => codex::sign_in_command(&self.executable, self.profile.as_deref()),
            Provider::Claude => claude::sign_in_command(&self.executable, self.profile.as_deref()),
        }
    }

    pub fn validate_login_support(&self, version: &str, help: Result<String>) -> Result<()> {
        let check = compatibility::Check::new(self.provider, version);
        let help = check.require("subscription sign-in options", help)?;
        let supported = match self.provider {
            Provider::Codex => codex::CliText::supports_login(&help),
            Provider::Claude => claude::CliText::supports_login(&help),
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

    /// Reports the display email from the same verified account response.
    /// Claude reports it before usage, including when the usage read later fails.
    /// A cached session or omitted email emits nothing; no extra read is made.
    pub fn read_usage(
        &self,
        store: &mut Store,
        workspace: &Path,
        on_account: impl FnMut(String),
    ) -> Result<()> {
        self.read_usage_inner(store, workspace, false, on_account)
    }
    /// A cached/owned usage session is not evidence that a failed connection
    /// recovered. Reconnection requires a fresh official account/usage RPC.
    pub(crate) fn probe_connection(&self, store: &mut Store, workspace: &Path) -> Result<()> {
        self.read_usage_inner(store, workspace, true, |_| {})
    }
    fn read_usage_inner(
        &self,
        store: &mut Store,
        workspace: &Path,
        require_read: bool,
        mut on_account: impl FnMut(String),
    ) -> Result<()> {
        let probe = MetadataProbe::start(self.provider, "usage");
        let result = (|| {
            self.validate()?;
            let account = self
                .account
                .as_deref()
                .ok_or_else(|| anyhow::anyhow!("Connect an account before reading usage."))?;
            if !require_read && UsageSession::contains(store, self.provider, account) {
                return Ok(());
            }
            match self.provider {
                Provider::Codex => codex::read_usage(
                    store,
                    &self.executable,
                    workspace,
                    self.profile.as_deref(),
                    account,
                )
                .map(|email| {
                    if let Some(email) = email {
                        on_account(email);
                    }
                }),
                Provider::Claude => claude::read_usage(
                    store,
                    &self.executable,
                    workspace,
                    self.profile.as_deref(),
                    account,
                    !require_read,
                    on_account,
                ),
            }
        })();
        probe.finish(result)
    }

    pub fn discover(&self, store: &mut Store, workspace: &Path) -> Result<Discovery> {
        self.discover_with_progress(store, workspace, &mut |_| {})
    }
    /// Refresh account/configuration evidence; invalid saved evidence requires one full discovery.
    pub fn discover_for_execution(
        &self,
        store: &mut Store,
        workspace: &Path,
        assignment: &Assignment,
    ) -> Result<Discovery> {
        let probe = MetadataProbe::start(self.provider, "execution_selected");
        let result = (|| {
            let mut client = {
                let connections = store.connections.read().map_err(|_| {
                    anyhow::anyhow!("Connection evidence is unavailable after a failed update")
                })?;
                if let Some(client) = connections
                    .clients
                    .iter()
                    .find(|client| self.same_connection(client))
                {
                    // A rejected metadata read can leave no accepted catalog.
                    // It must perform full discovery again; that path verifies
                    // this selection before any execution session is opened.
                    ensure!(
                        client.connection_error.is_some()
                            || connections
                                .catalog
                                .iter()
                                .any(|entry| entry.model == assignment.model),
                        "The selected model is not in the connected account's catalog"
                    );
                    client.clone()
                } else {
                    self.clone()
                }
            };
            client.validate()?;
            ensure!(
                client.account.is_some(),
                "The selected account is not connected"
            );
            ensure!(
                client.matches(&assignment.model),
                "The selected account is not connected"
            );
            // Model identity is checked against saved metadata before opening any execution session.
            if let Some(evidence) = &client.connection_evidence {
                let known = match client.provider {
                    Provider::Codex => serde_json::from_value::<Vec<crate::codex::CodexModel>>(
                        evidence.models.clone(),
                    )?
                    .iter()
                    .any(|m| m.model == assignment.model.model),
                    Provider::Claude => serde_json::from_value::<Vec<crate::claude::ClaudeModel>>(
                        evidence.models.clone(),
                    )?
                    .iter()
                    .any(|m| m.model == assignment.model.model),
                };
                ensure!(
                    known,
                    "The selected model is not in the connected account's catalog"
                );
            }
            if client.compatibility.is_some()
                && client.connection_error.is_none()
                && client.has_current_evidence()
            {
                let read = match client.provider {
                    Provider::Codex => {
                        CodexDiscovery::read_for_execution(store, &client, workspace)
                            .map(Discovery::Codex)
                    }
                    Provider::Claude => {
                        ClaudeDiscovery::read_for_execution(store, &client, workspace, assignment)
                            .map(Discovery::Claude)
                    }
                };
                match read {
                    Err(error) if error.is::<super::ChangedConnection>() => {}
                    Err(error) => return Err(error),
                    Ok(discovery) => {
                        let connections = store.connections.read().map_err(|_| {
                            anyhow::anyhow!(
                                "Connection evidence is unavailable after a failed update"
                            )
                        })?;
                        // A completed check may invalidate saved evidence while the CLI is read.
                        if let Some(current) = connections.clients.iter().find(|current| {
                            client.same_connection(current)
                                && current.connection_checked_at_ns
                                    > client.connection_checked_at_ns
                        }) {
                            ensure!(
                                current.connection_error.is_some() || current.compatibility.is_none(),
                                "Check the connection again because a newer check finished while this read was running."
                            );
                            client = current.clone();
                        } else {
                            return Ok(discovery);
                        }
                    }
                }
            }
            let mut updated = client.clone();
            let result = client
                .discover_metadata(store, workspace, &mut |_| {})
                .and_then(|discovery| {
                    updated.accept_discovery(&discovery)?;
                    Ok(discovery)
                });
            let catalog = match &result {
                Ok(discovery) => Some(discovery.capabilities()),
                Err(error) => {
                    updated.reject_connection(error)?;
                    None
                }
            };
            // Persist before publishing to other workers; model messages never enter this boundary.
            let mut connections = store.connections.write().map_err(|_| {
                anyhow::anyhow!("Connection evidence is unavailable after a failed update")
            })?;
            if let Some(saved) = connections
                .clients
                .iter()
                .find(|saved| client.same_connection(saved))
            {
                ensure!(
                    saved.connection_checked_at_ns <= updated.connection_checked_at_ns,
                    "Check the connection again because a newer check finished before this result could be saved."
                );
                // Metadata cannot replace a name edited while the CLI was being read.
                updated.retain_display_metadata(saved);
            }
            if let Some(policy) = &store.metadata_policy {
                policy.save_connection(&updated, catalog.as_deref())?;
            }
            if let Some(saved) = connections
                .clients
                .iter_mut()
                .find(|saved| client.same_connection(saved))
            {
                *saved = updated;
            } else {
                connections.clients.push(updated);
            }
            if let Some(catalog) = catalog {
                connections
                    .catalog
                    .retain(|entry| !client.matches(&entry.model));
                connections.catalog.extend(catalog);
            }
            let discovery = result?;
            ensure!(
                discovery
                    .capabilities()
                    .iter()
                    .any(|entry| entry.model == assignment.model),
                "The selected model is not in the connected account's catalog"
            );
            Ok(discovery)
        })();
        probe.finish(result)
    }

    pub fn discover_with_progress(
        &self,
        store: &mut Store,
        workspace: &Path,
        progress: &mut dyn FnMut(ConnectionStage),
    ) -> Result<Discovery> {
        let probe = MetadataProbe::start(self.provider, "connection");
        let result = self.discover_metadata(store, workspace, progress);
        probe.finish(result)
    }

    fn discover_metadata(
        &self,
        store: &mut Store,
        workspace: &Path,
        progress: &mut dyn FnMut(ConnectionStage),
    ) -> Result<Discovery> {
        self.validate()?;
        if let Some(profile) = &self.profile {
            ensure!(profile.is_dir(), "The account profile folder was not found");
        }
        progress(ConnectionStage::CheckingLogin);
        let discovery = match self.provider {
            Provider::Codex => CodexDiscovery::read_with_rehearsal(
                store,
                &self.executable,
                workspace,
                self.profile.as_deref(),
                self.rehearsal.as_ref(),
                progress,
            )
            .map(Discovery::Codex),
            Provider::Claude => ClaudeDiscovery::read_with_profile(
                store,
                &self.executable,
                workspace,
                self.profile.as_deref(),
                progress,
            )
            .map(Discovery::Claude),
        }?;
        ensure!(
            self.account
                .as_deref()
                .is_none_or(|id| id == discovery.account()),
            super::AccountChanged(self.provider)
        );
        Ok(discovery)
    }
}
pub enum Discovery {
    Codex(CodexDiscovery),
    Claude(ClaudeDiscovery),
}
impl Discovery {
    #[must_use]
    pub fn rehearsal(&self) -> Option<&super::Rehearsal> {
        match self {
            Self::Codex(discovery) => discovery.rehearsal.as_ref(),
            Self::Claude(_) => None,
        }
    }

    #[must_use]
    pub fn account(&self) -> &str {
        match self {
            Self::Codex(d) => &d.account,
            Self::Claude(d) => &d.account,
        }
    }

    #[must_use]
    pub fn account_email(&self) -> Option<&str> {
        match self {
            Self::Codex(d) => d.account_email.as_deref(),
            Self::Claude(d) => d.account_email.as_deref(),
        }
    }

    /// Version established by the same handshake that checked the account and
    /// protocol; callers need not launch another CLI just to label a connection.
    #[must_use]
    pub fn cli_version(&self) -> &str {
        match self {
            Self::Codex(d) => &d.cli_version,
            Self::Claude(d) => &d.cli_version,
        }
    }

    /// Emitted only after every required adapter check succeeds, including
    /// for tested releases; optional checks that failed are listed by name.
    #[must_use]
    pub fn compatibility(&self) -> CliCompatibility {
        let (provider, unverified) = match self {
            Self::Codex(d) => (Provider::Codex, &d.unverified),
            Self::Claude(d) => (Provider::Claude, &d.unverified),
        };
        provider.compatibility(self.cli_version(), unverified)
    }

    #[must_use]
    pub fn model_catalog(&self) -> &ModelCatalogDiagnostics {
        match self {
            Self::Codex(d) => &d.model_catalog,
            Self::Claude(d) => &d.model_catalog,
        }
    }

    #[must_use]
    pub fn capabilities(&self) -> Vec<ModelCapabilities> {
        match self {
            Self::Codex(d) => d.capabilities(),
            Self::Claude(d) => d.capabilities(),
        }
    }
    #[must_use]
    pub fn observations(&self) -> &[QuotaObservation] {
        match self {
            Self::Codex(d) => &d.quota.observations,
            Self::Claude(d) => &d.quota.observations,
        }
    }
    pub fn authorize(&self, assignment: &Assignment, policy: &Policy) -> Result<()> {
        let at = crate::store::now()?;
        match self {
            Self::Codex(d) => d.quota.authorize(assignment, policy, at),
            Self::Claude(d) => d.quota.authorize(assignment, policy, at),
        }
    }
    pub(crate) fn connect(&self, store: &mut Store, id: i64) -> Result<NativeSession> {
        match self {
            Self::Codex(d) => CodexAttempt::connect_native(store, id, d).map(|s| {
                NativeSession::Codex(
                    Box::new(s),
                    UsageSession::register(store, Provider::Codex, &d.account),
                )
            }),
            Self::Claude(d) => ClaudeAttempt::connect_native(store, id, d).map(|s| {
                NativeSession::Claude(
                    Box::new(s),
                    UsageSession::register(store, Provider::Claude, &d.account),
                )
            }),
        }
    }
}

/// A saved conversation failed before any user turn was submitted. Cleanup
/// is confirmed; the caller may rebuild context in one fresh attempt.
#[derive(Debug)]
pub(crate) struct ResumeUnavailable;
impl std::fmt::Display for ResumeUnavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("The saved provider session is unavailable")
    }
}
impl std::error::Error for ResumeUnavailable {}

/// The host's decision about the exact live request. Scope stays provider-defined:
/// Codex may request a turn permission or file root; Claude gates a call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApprovalDecision {
    Approve,
    Decline,
    Cancel,
}

/// A response to the exact pending request. Content contains native question or approval data;
/// it stays in memory and is never reused for another request.
#[derive(Clone, Debug, PartialEq)]
pub struct ApprovalResponse {
    pub decision: ApprovalDecision,
    pub content: Option<serde_json::Value>,
    /// The chosen platform option as the thread records it; None for answers
    /// that are not one of the platform's approval options.
    pub answered: Option<&'static str>,
}
impl From<ApprovalDecision> for ApprovalResponse {
    fn from(decision: ApprovalDecision) -> Self {
        Self {
            decision,
            content: None,
            answered: None,
        }
    }
}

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
}

pub(crate) enum NativeSession {
    Codex(Box<CodexAttempt>, UsageSession),
    Claude(Box<ClaudeAttempt>, UsageSession),
}

pub(crate) enum Event {
    Codex(CodexEvent),
    Claude(ClaudeEvent),
}

/// Borrowed provider observations, never execution authority or verified results.
#[derive(Debug)]
pub enum ProviderEvent<'a> {
    Codex(&'a CodexEvent),
    Claude(&'a ClaudeEvent),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Terminal {
    Completed,
    Interrupted,
    Failed,
}
#[cfg(test)]
impl Event {
    /// Content reads the same from every provider, so tests outside providers
    /// send it through this without naming an adapter.
    pub(crate) fn content(content: crate::content::ContentEvent) -> Self {
        Self::Codex(CodexEvent::Content(content))
    }
}
impl Event {
    pub fn as_ref(&self) -> ProviderEvent<'_> {
        match self {
            Self::Codex(e) => ProviderEvent::Codex(e),
            Self::Claude(e) => ProviderEvent::Claude(e),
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
            _ => (None, None),
        }
    }
}
impl NativeSession {
    pub(crate) fn take_role_call(
        &mut self,
        store: &mut Store,
    ) -> Result<Option<crate::role_tools::Call>> {
        match self {
            Self::Codex(run, _) => run.take_role_call(store),
            // A role call returns at once, so it never holds the batch's
            // later tools; Claude runs them in order after its result.
            Self::Claude(run, _) => Ok(run.tools.pending.pop_front()),
        }
    }
    pub(crate) fn role_result(
        &mut self,
        receipt: &serde_json::Value,
        text: &str,
        success: bool,
    ) -> Result<()> {
        match self {
            Self::Codex(run, _) => run.tool_result(receipt, text, success),
            Self::Claude(run, _) => run.tool_result(receipt, text, success),
        }
    }

    pub(crate) fn image_result(
        &mut self,
        receipt: &serde_json::Value,
        text: &str,
        image: &crate::browser::Image,
    ) -> Result<()> {
        match self {
            Self::Codex(run, _) => run.image_result(receipt, text, image),
            Self::Claude(run, _) => run.image_result(receipt, text, image),
        }
    }

    /// The saved turn ledger, whose fields mean the same for every provider.
    fn ledger(&self) -> Ledger<'_> {
        match self {
            Self::Codex(s, _) => s.state().ledger(),
            Self::Claude(s, _) => s.state().ledger(),
        }
    }
    /// The connection reopened an earlier attempt's conversation of this execution.
    pub fn resumed(&self) -> bool {
        self.ledger().resumed
    }
    pub fn turns_started(&self) -> u64 {
        self.ledger().turns_started
    }
    /// Bytes of the rules this connection handed to the CLI's session-level
    /// instructions, excluding the user's own inherited instructions.
    pub fn session_instruction_bytes(&self) -> u64 {
        match self {
            Self::Codex(s, _) => s.session_instruction_bytes(),
            Self::Claude(s, _) => s.session_instruction_bytes(),
        }
    }
    pub fn start(&mut self, store: &mut Store, prompt: &str) -> Result<()> {
        match self {
            Self::Codex(s, _) => s.start_turn(store, prompt).map(drop),
            Self::Claude(s, _) => s.start_turn(store, prompt).map(drop),
        }
    }
    pub fn poll(
        &mut self,
        store: &mut Store,
        wait: Duration,
        draining: bool,
    ) -> Result<(Option<Event>, bool)> {
        match self {
            Self::Codex(s, _) => s
                .poll_event(store, wait, draining)
                .map(|(event, idle)| (event.map(Event::Codex), idle)),
            Self::Claude(s, _) => s
                .poll_event(store, wait, draining)
                .map(|(event, idle)| (event.map(Event::Claude), idle)),
        }
    }
    pub fn running(&self) -> bool {
        self.ledger().turn_status == Some(TurnStatus::Running)
    }
    /// Add the CLI's pipes to `wait`, or end it at once when an event is
    /// already read. The next `poll` reads what arrived.
    pub(crate) fn watch_output<'a>(&'a self, wait: &mut crate::provider_io::OutputWait<'a>) {
        match self {
            Self::Codex(s, _) => s.watch_output(wait),
            Self::Claude(s, _) => s.watch_output(wait),
        }
    }
    pub fn pending_approval_count(&self) -> usize {
        match self {
            Self::Codex(s, _) => s.pending_approval_count(),
            Self::Claude(s, _) => s.pending_approval_count(),
        }
    }
    pub fn pending_approval(&self) -> Option<NativeApproval> {
        match self {
            Self::Codex(s, _) => s.pending_approval().cloned().map(NativeApproval::Codex),
            Self::Claude(s, _) => s.pending_approval().cloned().map(NativeApproval::Claude),
        }
    }
    pub fn message_background_running(&mut self, store: &mut Store) -> Result<bool> {
        match self {
            Self::Codex(s, _) => s.message_background_running(store),
            Self::Claude(_, _) => Ok(false),
        }
    }
    pub fn message_boundary_ready(&self, store: &Store) -> Result<bool> {
        match self {
            Self::Codex(s, _) => s.message_boundary_ready(store),
            Self::Claude(s, _) => s.message_boundary_ready(store),
        }
    }
    pub fn answer_approval(
        &mut self,
        store: &mut Store,
        request: &NativeApproval,
        decision: ApprovalDecision,
    ) -> Result<()> {
        match (self, request) {
            (Self::Codex(s, _), NativeApproval::Codex(r)) => s.answer_approval(store, r, decision),
            (Self::Claude(s, _), NativeApproval::Claude(r)) => {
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
        if let (Self::Codex(s, _), NativeApproval::Codex(r)) = (&mut *self, request) {
            return s.answer_approval_labeled(
                store,
                r,
                response.decision,
                response.content.as_ref(),
                response.answered,
            );
        }
        if let (Self::Claude(s, _), NativeApproval::Claude(r)) = (&mut *self, request) {
            return s.answer_approval_labeled(
                store,
                r,
                response.decision,
                response.content.as_ref(),
                response.answered,
            );
        }
        anyhow::ensure!(
            response.content.is_none(),
            "This approval does not accept form content"
        );
        self.answer_approval(store, request, response.decision)
    }
    pub fn settled(&self) -> bool {
        let ledger = self.ledger();
        !ledger.protocol_failed && ledger.turn_id.is_some() && ledger.settled_turn == ledger.turn_id
    }
    pub fn turn_id(&self) -> Option<&str> {
        self.ledger().turn_id
    }
    pub fn attempt_id(&self) -> i64 {
        self.ledger().attempt_id
    }
    pub fn settle_native(&mut self, store: &mut Store) -> Result<Vec<AgentToolRun>> {
        match self {
            Self::Codex(s, _) => s.settle_native(store),
            Self::Claude(s, _) => s.settle_native(store),
        }
    }
    pub fn interrupt(&mut self, store: &mut Store, outcome: Outcome) -> Result<()> {
        match self {
            Self::Codex(s, _) => s.interrupt(store, outcome),
            Self::Claude(s, _) => s.interrupt(store, outcome),
        }
    }
    pub fn close(&mut self, store: &mut Store) -> Result<StopEvidence> {
        match self {
            Self::Codex(s, usage) => {
                let result = s.close(store);
                if result.is_ok() {
                    usage.release();
                }
                result
            }
            Self::Claude(s, usage) => {
                let result = s.close(store);
                if result.is_ok() {
                    usage.release();
                }
                result
            }
        }
    }
    pub(crate) fn close_observed(
        &mut self,
        store: &mut Store,
        cleanup: &mut WriterCleanup<'_>,
    ) -> Result<StopEvidence> {
        match self {
            Self::Codex(s, usage) => {
                let result = s.close_with_cleanup(store, Some(cleanup));
                if result.is_ok() {
                    usage.release();
                }
                result
            }
            Self::Claude(s, usage) => {
                let result = s.close_with_cleanup(store, Some(cleanup));
                if result.is_ok() {
                    usage.release();
                }
                result
            }
        }
    }
    pub fn abort(&mut self, store: &mut Store) -> Result<StopEvidence> {
        match self {
            Self::Codex(s, usage) => {
                let result = s.abort(store, Outcome::Failed);
                if result.is_ok() {
                    usage.release();
                }
                result
            }
            Self::Claude(s, usage) => {
                let result = s.abort(store, Outcome::Failed);
                if result.is_ok() {
                    usage.release();
                }
                result
            }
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

#[cfg(test)]
#[path = "client_tests.rs"]
mod tests;
