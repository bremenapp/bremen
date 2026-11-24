//! Connection evidence describes this executable, not a version-based grant.
use super::{ModelCatalogDiagnostics, Provider};
use crate::provider_io;
use crate::provider_io::JsonLines;
use crate::supervisor::ProcessCommand;
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompatibilityStatus {
    TestedVersion,
    CapabilitiesVerified,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CliCompatibility {
    pub status: CompatibilityStatus,
    pub tested_versions: Vec<String>,
    /// Optional capabilities or configuration caveats (including a nested Claude sandbox). Billing,
    /// approval, termination and account checks never appear here: their
    /// failure refuses the connection. Empty for connections saved before
    /// optional checks existed.
    #[serde(default)]
    pub unverified: Vec<String>,
}

impl Provider {
    fn is_tested_version(self, version: &str) -> bool {
        self.tested_versions().contains(&version)
    }

    pub(crate) fn compatibility(self, version: &str, unverified: &[String]) -> CliCompatibility {
        CliCompatibility {
            status: if self.is_tested_version(version) {
                CompatibilityStatus::TestedVersion
            } else {
                CompatibilityStatus::CapabilitiesVerified
            },
            tested_versions: self.tested_versions().iter().map(|v| (*v).into()).collect(),
            unverified: unverified.to_vec(),
        }
    }
}

/// The CLI answered with a value that refuses the connection. A parser
/// returns this only after reading the structured field that says so; a
/// missing or unfamiliar field stays an ordinary error, which the version
/// may explain.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Refusal {
    /// An API key, a cloud provider, or another sign-in that is not the
    /// subscription Bremen runs on.
    SignInMethod,
    /// A subscription Bremen does not support.
    Plan,
    /// The subscription has no included usage left.
    UsageLimit,
}
impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::SignInMethod => "not a subscription sign-in",
            Self::Plan => "unsupported subscription plan",
            Self::UsageLimit => "no included usage left",
        })
    }
}
impl std::error::Error for Refusal {}

/// No included usage left, with the window that ran out and when it resets,
/// so a stopped task can wait for the reset like any usage limit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct UsageExhausted {
    pub window: String,
    pub resets_ms: i64,
}
impl std::fmt::Display for UsageExhausted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        Refusal::UsageLimit.fmt(f)
    }
}
impl std::error::Error for UsageExhausted {}

/// Why a required check failed, decided once in `Check::require` from typed
/// errors only. It chooses the message and whether the version may explain
/// the failure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FailureCause {
    SignedOut,
    Disconnected,
    /// The CLI never answered a session-start request; see `provider_io::session_start`.
    Unresponsive,
    Refused(Refusal),
    /// The CLI did not run at all: its launcher is missing, broken or exits
    /// before answering `--version`.
    NotStarted,
    /// The CLI did not give the expected answer. An untested version may
    /// explain this, and so may a missing file: an older CLI may not write a
    /// schema file at all.
    Unverified,
}
impl FailureCause {
    pub(crate) fn of(error: &anyhow::Error) -> Self {
        if let Some(error) = error.downcast_ref::<CompatibilityError>() {
            return error.cause;
        }
        if let Some(refusal) = error.downcast_ref::<Refusal>() {
            return Self::Refused(*refusal);
        }
        if error.is::<UsageExhausted>() {
            return Self::Refused(Refusal::UsageLimit);
        }
        // An unresponsive CLI's timeout also carries ConnectionLost, so the
        // typed stop reason is read first.
        match error.downcast_ref::<crate::LeadStopReason>() {
            Some(crate::LeadStopReason::SignedOut) => return Self::SignedOut,
            Some(crate::LeadStopReason::Disconnected) => return Self::Disconnected,
            Some(crate::LeadStopReason::Unresponsive) => return Self::Unresponsive,
            Some(crate::LeadStopReason::Other) | None => {}
        }
        if error.is::<crate::providers::ConnectionLost>() {
            return Self::Disconnected;
        }
        match error
            .downcast_ref::<std::io::Error>()
            .map(std::io::Error::kind)
        {
            Some(
                std::io::ErrorKind::ConnectionRefused
                | std::io::ErrorKind::ConnectionReset
                | std::io::ErrorKind::ConnectionAborted
                | std::io::ErrorKind::NotConnected
                | std::io::ErrorKind::BrokenPipe
                | std::io::ErrorKind::UnexpectedEof
                | std::io::ErrorKind::TimedOut
                | std::io::ErrorKind::NetworkDown
                | std::io::ErrorKind::NetworkUnreachable
                | std::io::ErrorKind::HostUnreachable,
            ) => Self::Disconnected,
            _ => Self::Unverified,
        }
    }
}

/// A deliberately bounded user-facing error: its message never carries raw
/// CLI output, account data, paths, or a transport error chain. The error it
/// replaced reaches a screen only masked, as `ConnectionFailure::cli_text`.
#[derive(Debug)]
pub struct CompatibilityError {
    pub version: String,
    pub model_catalog: ModelCatalogDiagnostics,
    provider: Provider,
    feature: &'static str,
    // Preserve classification without exposing the unsanitized source chain.
    pub(crate) cause: FailureCause,
    pub(crate) retryable: bool,
    /// With no included usage left: the window that ran out and its reset.
    pub(crate) exhausted: Option<UsageExhausted>,
    /// The replaced error, masked as diagnostics mask CLI stderr.
    detail: String,
}
impl CompatibilityError {
    /// Only a failure the CLI version could explain names the tested versions.
    /// Every other cause has its own remedy, and a tested version already
    /// matches the list. Some(true) when the CLI is newer than every tested
    /// version, Some(false) when it is older, None when the version does
    /// not explain the failure.
    fn version_gap(&self) -> Option<bool> {
        (self.cause == FailureCause::Unverified
            && !self.retryable
            && !self.provider.is_tested_version(&self.version))
        .then(|| newer(&self.version, self.provider.tested_versions()))
        .flatten()
    }
}
impl std::fmt::Display for CompatibilityError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let name = self.provider.properties().cli_name;
        let login = self.provider.login_command();
        let subscription = self.provider.subscription_name();
        // An account the user must change needs that remedy, not a closer
        // look at the feature the check stopped on.
        match self.cause {
            FailureCause::SignedOut => write!(
                f,
                "{name} is signed out. Run \"{login}\" in Terminal, then connect again."
            ),
            FailureCause::Refused(Refusal::SignInMethod) => write!(
                f,
                "{name} is not using a {subscription} subscription. Run \"{login}\" in Terminal to sign in with one, then connect again."
            ),
            FailureCause::Refused(Refusal::Plan) => write!(
                f,
                "{name} is signed in with a plan Bremen does not support. Run \"{login}\" in Terminal with a {subscription} account, then connect again."
            ),
            FailureCause::Refused(Refusal::UsageLimit) => write!(
                f,
                "{name} has no included usage left. Connect again after the usage limit resets."
            ),
            FailureCause::NotStarted => write!(
                f,
                "{name} could not be started. Reinstall it, then connect again."
            ),
            // What happened and what to do come first; the check the CLI
            // stopped on comes last, for a copied report.
            FailureCause::Disconnected | FailureCause::Unresponsive => write!(
                f,
                "{name} stopped responding. Connect again. Stopped at: {}.",
                self.feature
            ),
            FailureCause::Unverified => {
                // The remedy depends on which side is behind: an older CLI
                // updates. A newer one needs a Bremen update: installing the
                // tested release would not last, as Claude Code updates
                // itself. Bremen keeps no minimum version.
                let tested = self.provider.tested_versions();
                let latest = tested.last().copied().unwrap_or_default();
                let version = &self.version;
                match self.version_gap() {
                    Some(false) => write!(
                        f,
                        "{name} {version} is older than Bremen's tested {latest}. Run \"{}\" in Terminal, then connect again.",
                        self.provider.update_command()
                    )?,
                    Some(true) => write!(
                        f,
                        "{name} {version} is newer than Bremen's tested {latest}. Bremen needs an update for it."
                    )?,
                    None if version == "unknown" => {
                        write!(f, "{name} failed a required check. Connect again.")?
                    }
                    None => write!(f, "{name} {version} failed a required check. Connect again.")?,
                }
                write!(f, " Failed check: {}.", self.feature)
            }
        }
    }
}
impl std::error::Error for CompatibilityError {}

/// The CLI answered for another account than the one Bremen connected.
#[derive(Clone, Copy, Debug)]
pub struct AccountChanged(pub Provider);
impl std::fmt::Display for AccountChanged {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0.changed_account())
    }
}
impl std::error::Error for AccountChanged {}

/// No executable was found for the CLI, or the path the user chose does not
/// run.
#[derive(Clone, Debug)]
pub struct CliMissing {
    pub provider: Provider,
    pub chosen: Option<std::path::PathBuf>,
}
impl std::fmt::Display for CliMissing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.chosen {
            Some(path) => write!(
                f,
                "The selected CLI path is missing or not executable: {}",
                path.display()
            ),
            None => write!(
                f,
                "Could not find {}. Install it, then connect again.",
                self.provider.properties().cli_name
            ),
        }
    }
}
impl std::error::Error for CliMissing {}

/// What a failed connection check asks of the user, read beside its prose.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionFailureKind {
    CliMissing,
    SignedOut,
    VersionUnsupported,
    /// Signed in to another account than the connected one, or to one
    /// Bremen cannot run on: an API key or an unsupported plan.
    WrongAccount,
    CheckFailed,
}

/// A failed connection check's kind, decided from typed errors only, like
/// its prose; text is never classified.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConnectionFailure {
    pub kind: ConnectionFailureKind,
    /// With `version_unsupported`: the CLI's version and the newest version
    /// Bremen was tested with.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub found: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required: Option<String>,
    /// With `version_unsupported`: true when the CLI is newer than Bremen
    /// supports, so Bremen needs the update and no CLI command helps.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cli_newer: bool,
    /// The official command the user runs in a terminal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// The error the CLI check ran into, masked as diagnostics mask CLI
    /// stderr. Bremen's own words when the CLI gave none, such as a timeout.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cli_text: Option<String>,
}
impl ConnectionFailure {
    fn new(kind: ConnectionFailureKind) -> Self {
        Self {
            kind,
            found: None,
            required: None,
            cli_newer: false,
            command: None,
            cli_text: None,
        }
    }
    fn with_command(mut self, command: &str) -> Self {
        self.command = Some(command.into());
        self
    }

    #[must_use]
    pub fn of(provider: Provider, error: &anyhow::Error) -> Self {
        use ConnectionFailureKind as Kind;
        if error.is::<CliMissing>() {
            return Self::new(Kind::CliMissing);
        }
        if error.is::<AccountChanged>() {
            return Self::new(Kind::WrongAccount).with_command(provider.login_command());
        }
        let checked = error.downcast_ref::<CompatibilityError>();
        let mut failure = match FailureCause::of(error) {
            FailureCause::SignedOut => {
                Self::new(Kind::SignedOut).with_command(provider.login_command())
            }
            FailureCause::Refused(Refusal::SignInMethod | Refusal::Plan) => {
                Self::new(Kind::WrongAccount).with_command(provider.login_command())
            }
            _ => match checked.and_then(|e| Some((e, e.version_gap()?))) {
                Some((checked, newer)) => Self {
                    found: Some(checked.version.clone()),
                    required: provider.tested_versions().last().map(|v| (*v).into()),
                    cli_newer: newer,
                    command: (!newer).then(|| provider.update_command().into()),
                    ..Self::new(Kind::VersionUnsupported)
                },
                None => Self::new(Kind::CheckFailed),
            },
        };
        failure.cli_text = checked
            .map(|e| e.detail.clone())
            .filter(|text| !text.is_empty());
        failure
    }
}

/// What a failed usage read tells the user, decided from typed errors only:
/// neither CLI output nor a credential reaches the screen.
#[must_use]
pub fn usage_read_failure(provider: Provider, error: &anyhow::Error) -> String {
    if let Some(connection) = error.downcast_ref::<CompatibilityError>() {
        return connection.to_string();
    }
    if let Some(changed) = error.downcast_ref::<AccountChanged>() {
        return changed.to_string();
    }
    if error.is::<crate::metadata_policy::LimitsNotSaved>() {
        return "Bremen could not save the new usage limits. Refresh to try again.".into();
    }
    let name = provider.properties().cli_name;
    match FailureCause::of(error) {
        FailureCause::SignedOut => provider.signed_out(),
        FailureCause::Refused(Refusal::UsageLimit) => format!("{name} has no included usage left."),
        // The sign-in method and plan say how to sign in, as a connection does.
        cause @ FailureCause::Refused(_) => Check::new(provider, "unknown")
            .failure("usage", error, cause)
            .to_string(),
        FailureCause::NotStarted => {
            format!("{name} could not be started. Reinstall it, then connect again.")
        }
        FailureCause::Disconnected | FailureCause::Unresponsive => {
            format!("{name} stopped responding while reading usage. Refresh to try again.")
        }
        FailureCause::Unverified => {
            format!("{name} did not return usage Bremen could read. Refresh to try again.")
        }
    }
}

/// Whether a connection check failed because the CLI stopped answering, which
/// one more try usually clears, rather than for a reason the user must fix.
#[must_use]
pub fn connection_stalled(error: &anyhow::Error) -> bool {
    matches!(
        FailureCause::of(error),
        FailureCause::Disconnected | FailureCause::Unresponsive
    )
}

/// Whether `version` is newer than every tested version, compared by dotted
/// numbers. None when either side is not a plain dotted version.
fn newer(version: &str, tested: &[&str]) -> Option<bool> {
    let parse = |v: &str| -> Option<Vec<u64>> { v.split('.').map(|n| n.parse().ok()).collect() };
    let version = parse(version)?;
    let tested: Vec<Vec<u64>> = tested.iter().map(|v| parse(v)).collect::<Option<_>>()?;
    Some(tested.iter().all(|t| &version > t))
}

pub(crate) struct Check {
    provider: Provider,
    pub version: String,
    model_catalog: ModelCatalogDiagnostics,
    unverified: RefCell<Vec<&'static str>>,
}
impl Check {
    pub fn new(provider: Provider, version: &str) -> Self {
        Self {
            provider,
            version: version_atom(version).unwrap_or("unknown").into(),
            model_catalog: provider.model_catalog(),
            unverified: RefCell::new(Vec::new()),
        }
    }

    /// A required capability: billing path and API-key exclusion, tool
    /// approval, termination and write-stop confirmation, account identity and
    /// the model catalog. Failure refuses the connection with this feature name.
    pub fn require<T>(&self, feature: &'static str, result: Result<T>) -> Result<T> {
        result.map_err(|error| self.failure(feature, &error, FailureCause::of(&error)))
    }

    fn failure(
        &self,
        feature: &'static str,
        error: &anyhow::Error,
        cause: FailureCause,
    ) -> anyhow::Error {
        CompatibilityError {
            provider: self.provider,
            version: self.version.clone(),
            model_catalog: self.model_catalog.clone(),
            feature,
            cause,
            retryable: crate::LeadStopReason::retryable_error(error),
            exhausted: error.downcast_ref::<UsageExhausted>().cloned(),
            // A check that wraps another keeps the first error's text.
            detail: error.downcast_ref::<CompatibilityError>().map_or_else(
                || provider_io::masked_text(&format!("{error:#}")),
                |inner| inner.detail.clone(),
            ),
        }
        .into()
    }

    /// An optional capability: the connection proceeds without it and names
    /// it in `CliCompatibility::unverified` so the screen can say what the app
    /// could not confirm. Never use this for a check that guards money,
    /// permissions, termination or account identity.
    pub fn prefer<T>(&self, feature: &'static str, result: Result<T>) -> Option<T> {
        match result {
            Ok(value) => Some(value),
            Err(_) => {
                let mut unverified = self.unverified.borrow_mut();
                if !unverified.contains(&feature) {
                    unverified.push(feature);
                }
                None
            }
        }
    }

    pub fn unverified(&self) -> Vec<String> {
        self.unverified
            .borrow()
            .iter()
            .map(|feature| (*feature).into())
            .collect()
    }

    pub fn record_catalog(&mut self, catalog: &ModelCatalogDiagnostics) {
        self.model_catalog = catalog.clone();
    }

    pub fn version(provider: Provider, mut spec: ProcessCommand, workspace: &Path) -> Result<Self> {
        spec.args = vec!["--version".into()];
        let unknown = Self::new(provider, "unknown");
        // A CLI that cannot answer `--version` is broken or gone, whatever its
        // version; only a stall keeps its own cause.
        let output = output(spec, workspace).map_err(|error| {
            let cause = match FailureCause::of(&error) {
                cause @ (FailureCause::Disconnected | FailureCause::Unresponsive) => cause,
                _ => FailureCause::NotStarted,
            };
            unknown.failure("CLI version metadata", &error, cause)
        })?;
        let version = match provider {
            Provider::Codex => crate::codex::CliText::version(&output),
            Provider::Claude => crate::claude::CliText::version(&output),
        };
        let version =
            unknown.require("CLI version metadata", version.context("missing version"))?;
        Ok(Self::new(provider, version))
    }
}

/// Bound a version already extracted by the provider or a structured handshake.
/// This validator never selects a token from CLI prose.
pub(crate) fn version_atom(text: &str) -> Option<&str> {
    (text.len() <= 80
        && text.as_bytes().first().is_some_and(u8::is_ascii_digit)
        && text.bytes().filter(|b| *b == b'.').count() >= 2
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-+".contains(&b)))
    .then_some(text)
}

struct Process(Option<Child>);
impl Drop for Process {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            if crate::supervisor::peek_exit(&child).is_ok() {
                // SAFETY: kill takes no pointers. The unreaped child or verified process
                // identity still anchors this owned process group; std only signals one child.
                unsafe {
                    libc::kill(-(child.id() as i32), libc::SIGKILL);
                }
            }
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        }
    }
}

/// Only explicit metadata subcommands use this helper; input is always closed.
/// Bound pipes, output and elapsed time even when the CLI fails before a handshake.
pub(crate) fn output(spec: ProcessCommand, workspace: &Path) -> Result<String> {
    let mut command = Command::new(&spec.program);
    command
        .args(spec.args)
        .envs(spec.env)
        .current_dir(workspace)
        .process_group(0)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for key in spec.env_remove {
        command.env_remove(key);
    }
    let mut process = Process(None);
    let child = process
        .0
        .insert(super::metadata_probe::spawn(&mut command)?);
    let mut wire = JsonLines::try_new(
        child
            .stdin
            .take()
            .expect("The child was spawned with piped stdin"),
        child
            .stdout
            .take()
            .expect("The child was spawned with piped stdout"),
        child
            .stderr
            .take()
            .expect("The child was spawned with piped stderr"),
    )?;
    wire.read_text_lines();
    wire.close_input();
    let deadline = Instant::now() + crate::provider_io::RPC_WAIT;
    let mut output = String::new();
    loop {
        match wire.next(deadline.saturating_duration_since(Instant::now())) {
            Ok(Some(line)) => {
                let line = line.as_str().context("invalid metadata line")?;
                ensure!(
                    output.len() + line.len() < 64 * 1024,
                    "metadata output too large"
                );
                output.push_str(line);
                output.push('\n');
            }
            Ok(None) => {}
            Err(_) if wire.output_closed() => break,
            Err(error) => return Err(error),
        }
        if Instant::now() >= deadline {
            return Err(wire.no_answer(
                "metadata",
                crate::provider_io::RPC_WAIT,
                "metadata timed out",
            ));
        }
    }
    loop {
        if let Some(status) = crate::supervisor::peek_exit(child)? {
            ensure!(status.success(), "metadata command failed");
            if crate::supervisor::utility_group_stopped(child)? {
                child.wait()?;
                break;
            }
        }
        if Instant::now() >= deadline {
            return Err(provider_io::timeout("metadata exit timed out"));
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    process.0.take();
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::ModelExclusionReason;

    #[test]
    fn late_connection_failure_preserves_observed_catalog() {
        let mut check = Check::new(Provider::Claude, crate::claude::CLI_VERSION);
        let mut catalog = Provider::Claude.model_catalog();
        catalog.observed = true;
        catalog.exclude(Some("opus"), ModelExclusionReason::UnresolvedAlias);
        check.record_catalog(&catalog);
        let error = check
            .require::<()>(
                "metadata process termination",
                Err(anyhow::anyhow!("private detail")),
            )
            .unwrap_err();
        let error = error.downcast_ref::<CompatibilityError>().unwrap();
        assert_eq!(error.version, crate::claude::CLI_VERSION);
        assert!(error.model_catalog.observed);
        assert_eq!(error.model_catalog.source, catalog.source);
        assert_eq!(error.model_catalog.excluded, catalog.excluded);
        assert!(!error.to_string().contains("private detail"));
    }

    #[test]
    fn bounded_connection_errors_preserve_timeout_kind_without_private_details() {
        let check = Check::new(Provider::Codex, "0.159.2");
        let raw = std::io::Error::new(std::io::ErrorKind::TimedOut, "private transport detail");
        let error = check
            .require::<()>("account identity", Err(raw.into()))
            .unwrap_err();
        let error = check
            .require::<()>("connection metadata", Err(error))
            .unwrap_err();
        assert_eq!(
            error.downcast_ref::<CompatibilityError>().unwrap().cause,
            FailureCause::Disconnected
        );
        assert_eq!(error.chain().count(), 1);
        assert!(!format!("{error:#}").contains("private transport detail"));
        let refused = check
            .require::<()>(
                "account identity",
                Err(anyhow::anyhow!("request timed out")),
            )
            .unwrap_err();
        assert_eq!(
            refused.downcast_ref::<CompatibilityError>().unwrap().cause,
            FailureCause::Unverified
        );
    }

    #[test]
    fn an_unverified_check_names_the_remedy_for_the_side_that_is_behind() {
        let message = |provider: Provider, version: &str, error: anyhow::Error| {
            Check::new(provider, version)
                .require::<()>("account identity", Err(error))
                .unwrap_err()
                .to_string()
        };
        let tested = crate::claude::CLI_VERSION;
        for error in [
            anyhow::anyhow!("missing field"),
            // An older CLI may not write a schema file at all.
            std::io::Error::from(std::io::ErrorKind::NotFound).into(),
        ] {
            assert_eq!(
                message(Provider::Claude, "2.1.305", error),
                format!(
                    "Claude Code 2.1.305 is older than Bremen's tested {tested}. Run \"claude update\" in Terminal, \
                     then connect again. Failed check: account identity."
                )
            );
        }
        assert_eq!(
            message(Provider::Claude, "9.0.0", anyhow::anyhow!("missing field")),
            format!(
                "Claude Code 9.0.0 is newer than Bremen's tested {tested}. Bremen needs an update for it. \
                 Failed check: account identity."
            )
        );
        assert_eq!(
            message(Provider::Claude, tested, anyhow::anyhow!("missing field")),
            format!(
                "Claude Code {tested} failed a required check. Connect again. Failed check: account identity."
            )
        );
        for error in [
            anyhow::anyhow!("pipe closed").context(crate::providers::ConnectionLost("closed")),
            std::io::Error::from(std::io::ErrorKind::TimedOut).into(),
        ] {
            assert_eq!(
                message(Provider::Claude, "2.1.305", error),
                "Claude Code stopped responding. Connect again. Stopped at: account identity."
            );
        }
    }

    #[test]
    fn a_connection_failure_kind_follows_the_same_typed_cause_as_its_prose() {
        use ConnectionFailureKind as Kind;
        let p = Provider::Claude;
        let tested = crate::claude::CLI_VERSION;
        let checked = |version: &str, error: anyhow::Error| {
            let error = Check::new(p, version)
                .require::<()>("account identity", Err(error))
                .unwrap_err();
            ConnectionFailure::of(p, &error)
        };
        let kind = |failure: ConnectionFailure| (failure.kind, failure.command);
        let login = Some("claude auth login".to_owned());
        assert_eq!(
            kind(checked(tested, crate::LeadStopReason::SignedOut.into())),
            (Kind::SignedOut, login.clone())
        );
        for refusal in [Refusal::SignInMethod, Refusal::Plan] {
            assert_eq!(
                kind(checked("0.1.0", refusal.into())),
                (Kind::WrongAccount, login.clone())
            );
        }
        assert_eq!(
            kind(ConnectionFailure::of(p, &AccountChanged(p).into())),
            (Kind::WrongAccount, login)
        );
        let missing = CliMissing {
            provider: p,
            chosen: None,
        };
        assert_eq!(
            ConnectionFailure::of(p, &missing.into()),
            ConnectionFailure::new(Kind::CliMissing)
        );
        // Only an untested version names one; the prose says the same.
        let older = checked("2.1.305", anyhow::anyhow!("missing field"));
        assert_eq!(
            (
                older.kind,
                older.found.as_deref(),
                older.required.as_deref()
            ),
            (Kind::VersionUnsupported, Some("2.1.305"), Some(tested))
        );
        assert!(!older.cli_newer);
        assert_eq!(older.command.as_deref(), Some("claude update"));
        let newer = checked("9.0.0", anyhow::anyhow!("missing field"));
        assert_eq!(newer.kind, Kind::VersionUnsupported);
        assert!(newer.cli_newer);
        assert_eq!(newer.command, None);
        for (version, error) in [
            (tested, anyhow::anyhow!("missing field")),
            (
                "2.1.305",
                std::io::Error::from(std::io::ErrorKind::TimedOut).into(),
            ),
            ("2.1.305", Refusal::UsageLimit.into()),
        ] {
            assert_eq!(checked(version, error).kind, Kind::CheckFailed);
        }
        // Text is never classified.
        assert_eq!(
            ConnectionFailure::of(p, &anyhow::anyhow!("signed out; another account")),
            ConnectionFailure::new(Kind::CheckFailed)
        );
    }

    #[test]
    fn a_connection_failure_shows_the_replaced_error_masked() {
        let home = std::env::var("HOME").unwrap();
        let check = Check::new(Provider::Codex, "0.1.0");
        let inner = check
            .require::<()>(
                "account identity",
                Err(anyhow::anyhow!(
                    "401 for user@example.com\nkey sk_abcdefghijklmnopqrstuvwx in {home}/.codex"
                )
                .context("account/read failed")),
            )
            .unwrap_err();
        // A check that wraps another keeps the first error's text.
        let error = check
            .require::<()>("connection metadata", Err(inner))
            .unwrap_err();
        assert!(!error.to_string().contains("401"));
        assert_eq!(
            ConnectionFailure::of(Provider::Codex, &error)
                .cli_text
                .as_deref(),
            Some("account/read failed: 401 for <redacted> key <redacted> in ~/.codex")
        );
    }

    #[test]
    fn a_usage_read_failure_names_its_cause_from_typed_errors_only() {
        let p = Provider::Claude;
        let reason = |error: anyhow::Error| usage_read_failure(p, &error);
        assert_eq!(
            reason(crate::LeadStopReason::SignedOut.into()),
            p.signed_out()
        );
        assert_eq!(reason(AccountChanged(p).into()), p.changed_account());
        for stalled in [
            std::io::Error::from(std::io::ErrorKind::TimedOut).into(),
            anyhow::Error::new(crate::LeadStopReason::Unresponsive),
        ] {
            assert!(connection_stalled(&stalled));
            assert_eq!(
                reason(stalled),
                "Claude Code stopped responding while reading usage. Refresh to try again."
            );
        }
        assert_eq!(
            reason(anyhow::anyhow!("disk").context(crate::metadata_policy::LimitsNotSaved)),
            "Bremen could not save the new usage limits. Refresh to try again."
        );
        // Prose is never classified: text that mentions a sign-out is not one.
        assert_eq!(
            reason(anyhow::anyhow!("signed out; timed out; another account")),
            "Claude Code did not return usage Bremen could read. Refresh to try again."
        );
        assert_eq!(
            reason(Refusal::Plan.into()),
            Check::new(p, "unknown")
                .require::<()>("usage", Err(Refusal::Plan.into()))
                .unwrap_err()
                .to_string()
        );
    }

    #[test]
    fn a_cli_that_does_not_run_is_not_blamed_on_its_version() -> Result<()> {
        let workspace = tempfile::tempdir()?;
        let mut spec = ProcessCommand::new("/nonexistent/claude".into());
        spec.args = Vec::new();
        let error = Check::version(Provider::Claude, spec, workspace.path())
            .err()
            .unwrap();
        assert_eq!(
            error.to_string(),
            "Claude Code could not be started. Reinstall it, then connect again."
        );
        Ok(())
    }

    #[test]
    fn each_account_refusal_names_its_remedy_instead_of_the_tested_versions() {
        let message = |provider: Provider, refusal: Refusal| {
            // An untested version, where a version problem would show the list.
            let error = Check::new(provider, "0.1.0")
                .require::<()>("account identity", Err(refusal.into()))
                .unwrap_err();
            assert_eq!(
                crate::LeadStopReason::from_error(&error),
                crate::LeadStopReason::Other
            );
            assert!(!crate::LeadStopReason::retryable_error(&error));
            error.to_string()
        };
        for (provider, refusal, expected) in [
            (
                Provider::Claude,
                Refusal::SignInMethod,
                "Claude Code is not using a Claude Pro or Max subscription. Run \"claude auth login\" in Terminal to sign in with one, then connect again.",
            ),
            (
                Provider::Codex,
                Refusal::SignInMethod,
                "Codex is not using a ChatGPT subscription. Run \"codex login\" in Terminal to sign in with one, then connect again.",
            ),
            (
                Provider::Claude,
                Refusal::Plan,
                "Claude Code is signed in with a plan Bremen does not support. Run \"claude auth login\" in Terminal with a Claude Pro or Max account, then connect again.",
            ),
            (
                Provider::Codex,
                Refusal::UsageLimit,
                "Codex has no included usage left. Connect again after the usage limit resets.",
            ),
        ] {
            assert_eq!(message(provider, refusal), expected);
        }
        // A cause survives a second check that wraps the first one.
        let check = Check::new(Provider::Claude, "0.1.0");
        let inner = check
            .require::<()>("fast mode", Err(Refusal::Plan.into()))
            .unwrap_err();
        let outer = check
            .require::<()>("model catalog", Err(inner))
            .unwrap_err();
        assert_eq!(
            outer.downcast_ref::<CompatibilityError>().unwrap().cause,
            FailureCause::Refused(Refusal::Plan)
        );
    }

    #[test]
    fn a_signed_out_cli_says_how_to_sign_in() {
        for (provider, expected) in [
            (
                Provider::Claude,
                "Claude Code is signed out. Run \"claude auth login\" in Terminal, then connect again.",
            ),
            (
                Provider::Codex,
                "Codex is signed out. Run \"codex login\" in Terminal, then connect again.",
            ),
        ] {
            let error = Check::new(provider, "0.1.0")
                .require::<()>(
                    "account identity",
                    Err(crate::LeadStopReason::SignedOut.into()),
                )
                .unwrap_err();
            assert_eq!(error.to_string(), expected);
            // The classification survives for the retry rules.
            assert_eq!(
                crate::LeadStopReason::from_error(&error),
                crate::LeadStopReason::SignedOut
            );
        }
    }

    #[test]
    fn optional_checks_record_their_feature_once_and_never_refuse() {
        let tested = crate::test_support::Provider::Codex.fixture_version();
        let check = Check::new(Provider::Codex, tested);
        assert_eq!(check.prefer("durable hidden threads", Ok(1)), Some(1));
        assert!(check.unverified().is_empty());
        assert_eq!(
            check.prefer::<()>("durable hidden threads", Err(anyhow::anyhow!("missing"))),
            None
        );
        assert_eq!(
            check.prefer::<()>("durable hidden threads", Err(anyhow::anyhow!("again"))),
            None
        );
        assert_eq!(check.unverified(), ["durable hidden threads"]);
        let compatibility = Provider::Codex.compatibility(tested, &check.unverified());
        assert_eq!(compatibility.status, CompatibilityStatus::TestedVersion);
        assert_eq!(compatibility.unverified, ["durable hidden threads"]);
        let saved: CliCompatibility =
            serde_json::from_str(r#"{"status":"tested_version","tested_versions":["1.0.0"]}"#)
                .unwrap();
        assert!(saved.unverified.is_empty());
    }
}
