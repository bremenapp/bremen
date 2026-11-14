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

/// A deliberately bounded user-facing error: never append raw CLI output,
/// account data, paths, or a transport error chain to the connection result.
#[derive(Debug)]
pub struct CompatibilityError {
    pub version: String,
    pub model_catalog: ModelCatalogDiagnostics,
    provider: Provider,
    feature: &'static str,
    // Preserve classification without exposing the unsanitized source chain.
    pub(crate) io_kind: Option<std::io::ErrorKind>,
    pub(crate) stop_reason: Option<crate::LeadStopReason>,
    pub(crate) retryable: bool,
}
impl CompatibilityError {
    /// Only a failure the CLI version could explain names the tested versions.
    /// A sign-out or a lost connection has its own cause, and a tested version
    /// already matches the list. A missing file stays possible: an older CLI
    /// may not write a schema file at all.
    fn version_may_explain(&self) -> bool {
        self.stop_reason.is_none()
            && !self.retryable
            && !self.provider.is_tested_version(&self.version)
    }
}
impl std::fmt::Display for CompatibilityError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let name = self.provider.properties().cli_name;
        // A signed-out CLI needs the user to sign in, not a closer look at
        // the feature the check stopped on.
        if self.stop_reason == Some(crate::LeadStopReason::SignedOut) {
            return write!(
                f,
                "{name} is signed out. Run \"{}\" in Terminal, then connect again.",
                self.provider.login_command()
            );
        }
        write!(
            f,
            "{name} {} cannot connect because {} could not be verified.",
            self.version, self.feature
        )?;
        if !self.version_may_explain() {
            return Ok(());
        }
        write!(
            f,
            " Tested versions: {}.",
            self.provider.tested_versions().join(", ")
        )
    }
}
impl std::error::Error for CompatibilityError {}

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
        result.map_err(|error| {
            let retryable = crate::LeadStopReason::retryable_error(&error);
            let stop_reason = match crate::LeadStopReason::from_error(&error) {
                crate::LeadStopReason::Other => None,
                reason => Some(reason),
            };
            let io_kind = error
                .downcast_ref::<std::io::Error>()
                .map(std::io::Error::kind)
                .or_else(|| {
                    error
                        .downcast_ref::<CompatibilityError>()
                        .and_then(|error| error.io_kind)
                });
            CompatibilityError {
                provider: self.provider,
                version: self.version.clone(),
                model_catalog: self.model_catalog.clone(),
                feature,
                io_kind,
                stop_reason,
                retryable,
            }
            .into()
        })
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
        let output = unknown.require("CLI version metadata", output(spec, workspace))?;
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
            return Err(provider_io::timeout("metadata timed out"));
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
            error.downcast_ref::<CompatibilityError>().unwrap().io_kind,
            Some(std::io::ErrorKind::TimedOut)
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
            refused
                .downcast_ref::<CompatibilityError>()
                .unwrap()
                .io_kind,
            None
        );
    }

    #[test]
    fn tested_versions_appear_only_when_the_version_may_explain_the_failure() {
        let message = |version: &str, error: anyhow::Error| {
            Check::new(Provider::Claude, version)
                .require::<()>("account identity", Err(error))
                .unwrap_err()
                .to_string()
        };
        let tested = Provider::Claude.tested_versions().join(", ");
        for error in [
            anyhow::anyhow!("missing field"),
            // An older CLI may not write a schema file at all.
            std::io::Error::from(std::io::ErrorKind::NotFound).into(),
        ] {
            assert_eq!(
                message("2.1.305", error),
                format!(
                    "Claude Code 2.1.305 cannot connect because account identity could not be verified. \
                     Tested versions: {tested}."
                )
            );
        }
        for error in [
            anyhow::anyhow!("pipe closed").context(crate::providers::ConnectionLost("closed")),
            std::io::Error::from(std::io::ErrorKind::TimedOut).into(),
        ] {
            assert_eq!(
                message("2.1.305", error),
                "Claude Code 2.1.305 cannot connect because account identity could not be verified."
            );
        }
        assert!(
            !message(crate::claude::CLI_VERSION, anyhow::anyhow!("missing field"))
                .contains("Tested versions")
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
        let check = Check::new(Provider::Codex, "0.166.0");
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
        let compatibility = Provider::Codex.compatibility("0.166.0", &check.unverified());
        assert_eq!(compatibility.status, CompatibilityStatus::TestedVersion);
        assert_eq!(compatibility.unverified, ["durable hidden threads"]);
        let saved: CliCompatibility =
            serde_json::from_str(r#"{"status":"tested_version","tested_versions":["0.166.0"]}"#)
                .unwrap();
        assert!(saved.unverified.is_empty());
    }
}
