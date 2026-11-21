//! One Claude Code CLI execution, from discovery and spawn to confirmed stop.
//! Before the first input it checks the CLI's own report of its sandbox,
//! active permission deny rules and MCP servers against what it set. On a new
//! or resumed run, an excluded tool in the init tool list ends the run. A
//! process whose first turn never reports `system/init` ends as an
//! unresponsive CLI, so the Lead retries on a new process. A resumed run keeps
//! its session's temporary directory and waits for MCP servers before the
//! first request, so the CLI does not add its sandbox or MCP notices again.
use super::display;
use super::native;
use super::protocol;
use super::protocol::{ClaudeEvent, ClaudeModel, ClaudeQuota, ClaudeState, TurnStatus};
use super::sandbox;
use super::session;
use super::wire;
use super::wire::{Wire, RPC_WAIT};
use crate::providers::compatibility::Check;
use crate::providers::{ChangedConnection, Client, Provider};
use crate::supervisor::{self, ProcessCommand, ProviderStop, RunningProcess};
use crate::{
    Assignment, Effort, EffortSupport, ModelCapabilities, ModelId, Outcome, Policy, Speed,
    SpeedObservation, SpeedUnavailableReason, StopEvidence, StopScope, Store, UnavailableSpeed,
    Usage, UsageWindow,
};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, VecDeque};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
// Product decision: give screen usage reads a 45s budget. Recovery and execution
// RPCs keep their existing budget; shutdown never joins screen reads.
const SCREEN_USAGE_WAIT: Duration = Duration::from_secs(45);
// Product decision: a process's first turn must report system/init within 90s.
// Claude Code 2.1.325 sometimes accepted the turn and then sat idle for minutes
// without starting it. The CLI reports init only after the user's
// UserPromptSubmit hooks finish, so the limit outlasts their documented 60s
// default timeout.
pub(super) const FIRST_TURN_START: Duration =
    crate::provider_io::test_scaled(Duration::from_secs(90));

/// The initial control handshake identifies the account without a model turn.
pub(crate) fn read_usage(
    store: &mut Store,
    executable: &Path,
    workspace: &Path,
    profile: Option<&Path>,
    expected_account: &str,
    for_screen: bool,
    mut on_account: impl FnMut(String),
) -> Result<()> {
    let mut spec = command(executable, None, None)?;
    apply_profile(&mut spec, profile);
    let (guard, mut wire) = metadata_wire(spec, workspace)?;
    let init = wire.initialize(json!({"sdkMcpServers":[],"hooks":{}}))?;
    let (account, _) = protocol::account(&init)?;
    ensure!(
        account == expected_account,
        crate::providers::compatibility::AccountChanged(Provider::Claude)
    );
    if let Some(email) = crate::providers::account_email(&init) {
        on_account(email);
    }
    let usage = wire.call_with_timeout(
        "get_usage",
        json!({}),
        crate::provider_io::test_scaled(if for_screen {
            SCREEN_USAGE_WAIT
        } else {
            RPC_WAIT
        }),
        wire::metadata,
    )?;
    // Screen read failures preserve the entire last snapshot, including display-only windows.
    protocol::quota(&account, &usage, now()?)?;
    guard.stop()?;
    observe_quota(store, &account, &usage, now()?)?;
    Ok(())
}

pub(crate) const CLI_VERSION: &str = "2.1.325";
pub(super) fn validate_version(value: &Value, expected: &str) -> Result<()> {
    ensure!(
        protocol::text(value, "version")? == expected,
        "Claude changed after capability verification; reconnect the CLI"
    );
    Ok(())
}

pub(super) fn validate_receipt(v: &Value) -> Result<()> {
    ensure!(
        v.get("still_queued")
            .and_then(Value::as_array)
            .is_some_and(Vec::is_empty)
            && v.get("cancelled")
                .and_then(Value::as_array)
                .is_some_and(|a| a.iter().all(Value::is_string)),
        "Could not confirm Claude queue cancellation"
    );
    Ok(())
}

pub(super) fn now() -> Result<i64> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)?
        .as_millis()
        .try_into()?)
}
pub(super) fn command(
    executable: &Path,
    model: Option<(&str, Option<&str>)>,
    session: Option<&str>,
) -> Result<ProcessCommand> {
    ensure!(
        executable.is_absolute(),
        "The Claude executable path must be absolute"
    );
    let mut s = crate::providers::launcher::command(executable)?;
    s.args = [
        "-p",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--verbose",
        "--include-partial-messages",
        "--thinking-display",
        "summarized",
        "--tools",
        "",
        "--permission-mode",
        "dontAsk",
        "--no-session-persistence",
        "--safe-mode",
        "--restricted",
        "--no-chrome",
        "--disable-slash-commands",
        "--prompt-suggestions",
        "false",
        "--setting-sources",
        "",
        "--strict-mcp-config",
        "--mcp-config",
        "{\"mcpServers\":{}}",
        "--settings",
        "{\"ultracode\":false,\"disableAllHooks\":true,\"fastMode\":false,\"switchModelsOnFlag\":false,\"fallbackModel\":[],\"autoMemoryEnabled\":false,\"enabledPlugins\":{\"cc-plugin-agents-md@builtin\":false,\"cc-plugin-plugin-authoring@builtin\":false}}",
    ]
    .map(Into::into)
    .to_vec();
    if let Some((model, effort)) = model {
        s.args.extend(["--model".into(), model.into()]);
        if let Some(effort) = effort {
            s.args.extend(["--effort".into(), effort.into()]);
        }
    }
    if let Some(id) = session {
        s.args.extend(["--session-id".into(), id.into()]);
    }
    s.env_remove = std::env::vars_os()
        .filter_map(|(k, _)| {
            let name = k.to_string_lossy();
            (name.starts_with("ANTHROPIC_") || name.starts_with("CLAUDE_") || name == "CLAUDECODE")
                .then_some(k)
        })
        .collect();
    // The broad NONESSENTIAL_TRAFFIC switch also suppresses get_usage reads.
    // Keep quota traffic available while disabling these independent services.
    for name in [
        "DISABLE_AUTOUPDATER",
        "DISABLE_ERROR_REPORTING",
        "DISABLE_TELEMETRY",
        "CLAUDE_CODE_DISABLE_ADVISOR_TOOL",
        "CLAUDE_CODE_DISABLE_WORKFLOWS",
    ] {
        s.env.insert(name.into(), "1".into());
    }
    // Each run is a new process, and an MCP server or claude.ai connector
    // that connects after the first request is announced as removed and then
    // added again in every resumed session. Wait for them, up to Claude
    // Code's connect timeout (MCP_CONNECT_TIMEOUT_MS, 5 seconds by default).
    s.env
        .insert("MCP_CONNECTION_NONBLOCKING".into(), "0".into());
    s.env_remove.retain(|key| !s.env.contains_key(key));
    Ok(s)
}
/// This run's temporary directory. Claude Code lists it in the sandbox notice
/// it adds to the conversation and adds the whole notice again when a resumed
/// session's directory differs, so the name comes from the session. A short
/// name keeps Claude's socket below macOS's length limit; a name already
/// taken, by a leftover or by another user, falls back to a random one.
pub(super) fn runtime_directory(session: &str) -> Result<tempfile::TempDir> {
    let name = format!("sc-{}", &format!("{:x}", Sha256::digest(session))[..6]);
    match tempfile::Builder::new()
        .prefix(&name)
        .rand_bytes(0)
        .tempdir_in("/tmp")
    {
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            Ok(tempfile::Builder::new().prefix("sc-").tempdir_in("/tmp")?)
        }
        directory => Ok(directory?),
    }
}

pub(super) fn apply_profile(spec: &mut ProcessCommand, profile: Option<&Path>) {
    let profile = profile
        .map(Path::to_path_buf)
        .or_else(|| std::env::var_os("CLAUDE_CONFIG_DIR").map(PathBuf::from));
    if let Some(profile) = profile {
        spec.env_remove.retain(|key| key != "CLAUDE_CONFIG_DIR");
        spec.env
            .insert("CLAUDE_CONFIG_DIR".into(), profile.as_os_str().into());
    }
}

pub(super) fn configure_speed(spec: &mut ProcessCommand, fast: bool) -> Result<()> {
    let i = spec
        .args
        .iter()
        .position(|v| v == "--settings")
        .context("missing Claude settings")?
        + 1;
    let mut settings: Value =
        serde_json::from_str(spec.args[i].to_str().context("invalid Claude settings")?)?;
    settings["fastMode"] = fast.into();
    spec.args[i] = serde_json::to_string(&settings)?.into();
    Ok(())
}
pub(super) fn validate_fast_settings(
    v: &Value,
    model: Option<(&str, Option<&str>)>,
    fast: bool,
) -> Result<()> {
    ensure!(
        v.pointer("/effective/fastMode").and_then(Value::as_bool) == Some(fast),
        "The Claude speed setting changed"
    );
    // Reuse every existing isolation check, including the Standard default.
    let mut standard = v.clone();
    standard["effective"]["fastMode"] = false.into();
    validate_settings(&standard, model)
}
pub(super) fn fast_ready(init: &Value) -> bool {
    init.get("fast_mode_state").and_then(Value::as_str) == Some("on")
        && init
            .get("fast_mode_disabled_reason")
            .is_none_or(Value::is_null)
}
pub(super) struct MetadataProcess(pub(super) Option<Child>);
impl MetadataProcess {
    pub(super) fn stop(mut self) -> Result<()> {
        supervisor::stop_utility_child(
            self.0.as_mut().context("Missing Claude metadata process")?,
        )?;
        self.0.take();
        Ok(())
    }
}
impl Drop for MetadataProcess {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            if supervisor::peek_exit(&child).is_ok() {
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
pub(super) fn metadata_wire(
    spec: ProcessCommand,
    workspace: &Path,
) -> Result<(MetadataProcess, Wire)> {
    let mut cmd = Command::new(&spec.program);
    cmd.args(spec.args)
        .current_dir(workspace)
        .process_group(0)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .envs(spec.env);
    for key in spec.env_remove {
        cmd.env_remove(key);
    }
    let mut child = crate::providers::metadata_probe::spawn(&mut cmd)
        .context("Could not start the Claude query")?;
    let wire = Wire::try_new(
        child.stdin.take().context("Claude input is unavailable")?,
        child
            .stdout
            .take()
            .context("Claude output is unavailable")?,
        child
            .stderr
            .take()
            .context("Claude error output is unavailable")?,
    );
    let guard = MetadataProcess(Some(child));
    Ok((guard, wire?))
}

pub(super) fn initialize(wire: &mut Wire) -> Result<Value> {
    wire.initialize(json!({"sdkMcpServers":[crate::role_tools::SERVER],"hooks":{}}))
}
pub(super) fn validate_hooks(v: &Value) -> Result<()> {
    ensure!(
        v.pointer("/policy/allDisabled").and_then(Value::as_bool) == Some(true)
            && v.pointer("/policy/policyHookCount").and_then(Value::as_u64) == Some(0)
            && v.pointer("/policy/policyUnreadable").is_none()
            && v.get("safeMode").is_some(),
        "Could not verify Claude hook isolation"
    );
    Ok(())
}
pub(super) fn validate_settings(v: &Value, model: Option<(&str, Option<&str>)>) -> Result<()> {
    ensure!(
        v.pointer("/effective/disableAllHooks")
            .and_then(Value::as_bool)
            == Some(true)
            && v.pointer("/effective/fastMode").and_then(Value::as_bool) == Some(false),
        "Claude did not apply the settings for this run"
    );
    ensure!(
        v.pointer("/effective/switchModelsOnFlag")
            .and_then(Value::as_bool)
            == Some(false)
            && v.pointer("/effective/fallbackModel")
                .and_then(Value::as_array)
                .is_some_and(Vec::is_empty),
        "Claude automatic model switching is still enabled"
    );
    ensure!(
        v.pointer("/effective/apiKeyHelper")
            .is_none_or(Value::is_null)
            && v.pointer("/effective/env")
                .is_none_or(|v| v.as_object().is_some_and(serde_json::Map::is_empty)),
        "Claude managed settings change the authentication or execution environment"
    );
    ensure!(
        v.pointer("/applied/advisor").is_some_and(Value::is_null),
        "Could not disable Claude advisor. Check the advisorModel setting or --advisor option."
    );
    ensure!(
        v.pointer("/applied/ultracode").and_then(Value::as_bool) == Some(false),
        "Could not disable Claude ultracode. Check the ultracode setting or --effort ultracode option."
    );
    if let Some((model, effort)) = model {
        ensure!(
            v.pointer("/applied/model").and_then(Value::as_str) == Some(model)
                && match effort {
                    Some(effort) =>
                        v.pointer("/applied/effort").and_then(Value::as_str) == Some(effort),
                    None => v.pointer("/applied/effort").is_some_and(Value::is_null),
                },
            "The Claude model or effort changed"
        );
    }
    Ok(())
}
pub(super) fn validate_native_settings(
    v: &Value,
    model: Option<(&str, Option<&str>)>,
    fast: bool,
) -> Result<()> {
    ensure!(
        v.pointer("/effective/fastMode").and_then(Value::as_bool) == Some(fast),
        "The Claude speed setting changed"
    );
    ensure!(
        v.pointer("/effective/switchModelsOnFlag")
            .and_then(Value::as_bool)
            == Some(false)
            && v.pointer("/effective/fallbackModel")
                .and_then(Value::as_array)
                .is_some_and(Vec::is_empty),
        "Claude automatic main model switching is still enabled"
    );
    if let Some((model, effort)) = model {
        ensure!(
            v.pointer("/applied/model").and_then(Value::as_str) == Some(model)
                && v.pointer("/applied/effort").and_then(Value::as_str) == effort,
            "The Claude model or effort changed"
        );
    }
    Ok(())
}
/// A metadata probe runs with an empty MCP configuration; any listed server
/// means user or project integrations reached the isolated connection check.
pub(super) fn validate_mcp(v: &Value) -> Result<()> {
    let servers = v
        .get("mcpServers")
        .and_then(Value::as_array)
        .context("Claude MCP status is unavailable")?;
    ensure!(servers.is_empty(), "External Claude MCP tools are enabled");
    Ok(())
}

pub(super) fn merge_quota(
    store: &mut Store,
    account: &str,
    quota: ClaudeQuota,
    full_metadata: bool,
) -> Result<ClaudeQuota> {
    let at = now()?;
    store.merge_provider_snapshot("anthropic", account, |old| {
        let reported: Vec<_> = quota
            .observations
            .iter()
            .map(|o| o.bucket.clone())
            .collect();
        let mut merged = quota.merge(old, at);
        if full_metadata {
            merged.observations.retain(|o| {
                reported.contains(&o.bucket)
                    || (merged.blocked && merged.exhaustion_only && o.used_percent == 100.0)
            });
        }
        Ok(merged)
    })
}
pub(super) fn save_quota_snapshot(
    store: &mut Store,
    account: &str,
    result: Result<ClaudeQuota>,
    full_metadata: bool,
    plan: Option<String>,
    display: impl FnOnce() -> Vec<UsageWindow>,
) -> Result<ClaudeQuota> {
    match result {
        Ok(quota) => merge_quota(store, account, quota, full_metadata),
        Err(error) => {
            let mut windows = Some(display());
            if windows.as_ref().is_some_and(|w| !w.is_empty()) {
                store.merge_provider_snapshot(
                    "anthropic",
                    account,
                    |old: Option<ClaudeQuota>| {
                        let mut snapshot = old.unwrap_or_default();
                        crate::presentation::merge_display_windows(
                            &mut windows,
                            &[],
                            snapshot.display_windows.take(),
                            &snapshot.observations,
                        );
                        snapshot.display_windows = windows;
                        if full_metadata {
                            snapshot.plan = plan;
                        }
                        Ok(snapshot)
                    },
                )?;
            }
            Err(error)
        }
    }
}
pub(super) fn observe_quota(
    store: &mut Store,
    account: &str,
    value: &Value,
    at: i64,
) -> Result<ClaudeQuota> {
    // Only CLI usage metadata can add policy. Rate events below share
    // snapshot storage, but never enter this settings-writing boundary.
    let quota = protocol::quota(account, value, at);
    if let Ok(quota) = &quota {
        // A failed settings write must not publish even display-only metadata.
        store.observe_quota_metadata(&quota.observations)?;
    }
    save_quota_snapshot(
        store,
        account,
        quota,
        true,
        value
            .get("subscription_type")
            .and_then(Value::as_str)
            .filter(|plan| !plan.is_empty() && *plan != "unknown")
            .map(str::to_owned),
        || protocol::display_quota(value, at, &[]),
    )
}
pub(super) fn observe_rate_event(
    store: &mut Store,
    account: &str,
    value: &Value,
    at: i64,
) -> Result<ClaudeQuota> {
    save_quota_snapshot(
        store,
        account,
        protocol::rate_event(account, value, at),
        false,
        None,
        || protocol::display_rate_event(value, at, &[]),
    )
}
#[derive(Clone, Debug)]
pub(super) struct FastAvailability {
    pub(super) ready: bool,
    pub(super) reason: Option<String>,
}
impl FastAvailability {
    pub(super) fn from_init(init: &Value) -> Self {
        Self {
            ready: fast_ready(init),
            reason: init
                .get("fast_mode_disabled_reason")
                .and_then(Value::as_str)
                .map(str::to_owned),
        }
    }
}

// initialize.fast_mode_state is scoped to the selected model. Probe only an
// advertised Fast model when credits are explicitly enabled; never send input.
pub(super) fn probe_fast_model(
    executable: &Path,
    workspace: &Path,
    account: &str,
    (model, effort): (&str, Option<&str>),
    profile: Option<&Path>,
    hooks_verified: bool,
    check: &crate::providers::compatibility::Check,
) -> Result<FastAvailability> {
    let mut spec = command(executable, Some((model, effort)), None)?;
    apply_profile(&mut spec, profile);
    configure_speed(&mut spec, true)?;
    let (guard, mut wire) = metadata_wire(spec, workspace)?;
    let result = (|| {
        let init = initialize(&mut wire)?;
        validate_version(
            &wire.call("get_binary_version", json!({}), wire::metadata)?,
            &check.version,
        )?;
        ensure!(
            protocol::account(&init)?.0 == account,
            "The Claude account changed while checking Fast availability"
        );
        // The same optional check as discovery: an unverifiable hook listing
        // must not turn an advertised Fast tier into an unavailable one.
        if hooks_verified {
            validate_hooks(&wire.call("get_hooks_listing", json!({}), wire::metadata)?)?;
        }
        validate_fast_settings(
            &wire.call("get_settings", json!({}), wire::metadata)?,
            Some((model, effort)),
            true,
        )?;
        let mut available = FastAvailability::from_init(&init);
        available.ready &= protocol::models(&init)?
            .iter()
            .any(|m| m.model == model && m.supports_fast);
        Ok(available)
    })();
    check.require("metadata process termination", guard.stop())?;
    result
}

#[derive(Clone, Debug)]
pub struct ClaudeDiscovery {
    pub(crate) cli_version: String,
    pub(crate) role_tools: bool,
    /// Optional checks this connection could not confirm; see `CliCompatibility`.
    pub(crate) unverified: Vec<String>,
    pub(super) executable: PathBuf,
    pub(super) profile: Option<PathBuf>,
    pub account: String,
    pub account_email: Option<String>,
    pub plan: String,
    pub models: Vec<ClaudeModel>,
    pub model_catalog: crate::providers::ModelCatalogDiagnostics,
    pub quota: ClaudeQuota,
    pub(super) fast_models: BTreeMap<String, FastAvailability>,
    pub allow_credits: bool,
}
impl ClaudeDiscovery {
    pub(crate) fn read_for_execution(
        store: &mut Store,
        client: &Client,
        workspace: &Path,
        allow_credits: bool,
        assignment: &Assignment,
    ) -> Result<Self> {
        let evidence = client
            .connection_evidence
            .as_ref()
            .context("Missing connection evidence")?;
        let version = client
            .cli_version
            .as_deref()
            .context("Missing connection version")?;
        let selection = assignment
            .selection
            .as_ref()
            .context("Missing execution selection")?;
        let effort = match &selection.effort {
            Effort::Level(level) => Some(level.as_str()),
            Effort::ModelDefined => None,
        };
        let model = (&*assignment.model.model, effort);
        let fast = selection.preferences.speed == Speed::Fast;
        let mut spec = command(&client.executable, Some(model), None)?;
        apply_profile(&mut spec, client.profile.as_deref());
        configure_speed(&mut spec, fast)?;
        let permission = spec
            .args
            .iter()
            .position(|v| v == "--permission-mode")
            .context("missing Claude permission mode")?;
        spec.args[permission + 1] = "default".into();
        spec.args
            .extend(["--permission-prompt-tool".into(), "stdio".into()]);
        let (guard, mut wire) = metadata_wire(spec, workspace)?;
        let init = wire.initialize(json!({"sdkMcpServers":[],"hooks":{}}))?;
        let actual_version = wire.call("get_binary_version", json!({}), wire::metadata)?;
        if protocol::text(&actual_version, "version")? != version {
            guard.stop()?;
            return Err(ChangedConnection.into());
        }
        let check = Check::new(Provider::Claude, version);
        let (account, plan) = check.require(
            "subscription account identity and API-key exclusion",
            protocol::account(&init),
        )?;
        ensure!(
            client.account.as_deref() == Some(&account),
            "{}",
            Provider::Claude.changed_account()
        );
        // Hook isolation during metadata reads is optional, as in full discovery.
        let _ = check
            .prefer(
                "hook isolation",
                wire.call("get_hooks_listing", json!({}), wire::metadata),
            )
            .and_then(|hooks| check.prefer("hook isolation", validate_hooks(&hooks)));
        // Billing and permission settings still require the current user configuration.
        let settings = wire.call("get_settings", json!({}), wire::metadata)?;
        check.require(
            "billing and settings isolation",
            validate_fast_settings(&settings, Some(model), fast),
        )?;
        check.require(
            "host tool approval mode",
            (|| {
                ensure!(
                    init.get("current_permission_mode").and_then(Value::as_str) == Some("default"),
                    "wrong permission mode"
                );
                Ok(())
            })(),
        )?;
        let usage = wire.call("get_usage", json!({"skip_behaviors":true}), wire::metadata)?;
        check.require(
            "subscription limit availability",
            protocol::rate_limits_available(&usage),
        )?;
        let quota = check.require(
            "subscription usage and billing evidence",
            observe_quota(store, &account, &usage, now()?),
        )?;
        check.require(
            "complete usage windows and additional-billing status",
            (|| {
                ensure!(
                    quota.unsupported.is_empty()
                        && quota.overage.is_some()
                        && quota.credits_enabled.is_some(),
                    "incomplete billing evidence"
                );
                Ok(())
            })(),
        )?;
        if !client.has_current_evidence() {
            guard.stop()?;
            return Err(ChangedConnection.into());
        }
        guard.stop()?;
        let mut fast_models = BTreeMap::new();
        fast_models.insert(
            assignment.model.model.clone(),
            FastAvailability::from_init(&init),
        );
        Ok(Self {
            cli_version: version.to_owned(),
            role_tools: evidence.role_tools,
            unverified: client
                .compatibility
                .as_ref()
                .context("Missing connection compatibility")?
                .unverified
                .clone(),
            executable: client.executable.clone(),
            profile: client.profile.clone(),
            account,
            account_email: crate::providers::account_email(&init),
            plan,
            models: serde_json::from_value(evidence.models.clone())?,
            model_catalog: client
                .model_catalog
                .clone()
                .context("Missing model catalog evidence")?,
            quota,
            fast_models,
            allow_credits,
        })
    }

    #[must_use]
    pub fn capabilities(&self) -> Vec<ModelCapabilities> {
        crate::selection::normalize_capabilities(self.models.iter().map(|model| {
            let fast = self.fast_models.get(&model.model);
            let ready = self.allow_credits
                && fast.is_some_and(|f| f.ready)
                && self.quota.credits_enabled == Some(true);
            let provider_reason = fast.and_then(|f| f.reason.clone());
            let mut speeds = vec![Speed::Standard];
            let mut unavailable_speeds = Vec::new();
            if model.supports_fast {
                if ready {
                    speeds.push(Speed::Fast);
                } else {
                    unavailable_speeds.push(UnavailableSpeed {
                        value: Speed::Fast,
                        provider_reason: provider_reason.clone(),
                        reason: if self.quota.credits_enabled == Some(false) {
                            SpeedUnavailableReason::CreditsDisabled
                        } else if !self.allow_credits {
                            SpeedUnavailableReason::CreditsNotAllowed
                        } else if provider_reason.as_deref().is_some_and(|r| {
                            matches!(
                                r,
                                "free"
                                    | "preference"
                                    | "not_first_party"
                                    | "disabled_by_env"
                                    | "model_not_allowed"
                                    | "sdk_opt_in_required"
                            )
                        }) {
                            SpeedUnavailableReason::ProviderDisabled
                        } else {
                            SpeedUnavailableReason::Unknown
                        },
                    });
                }
            }
            ModelCapabilities {
                default_effort: None,
                speeds,
                unavailable_speeds,

                unavailable_efforts: Vec::new(),
                model: ModelId {
                    provider: "anthropic".into(),
                    account: self.account.clone(),
                    product: "claude-code".into(),
                    model: model.model.clone(),
                },
                effort: if model.efforts.is_empty() {
                    EffortSupport::ModelDefined
                } else {
                    EffortSupport::Levels(model.efforts.clone())
                },
            }
        }))
    }
    /// Reads metadata only. Account quota high-water marks persist across runs.
    pub fn read(store: &mut Store, executable: &Path, workspace: &Path) -> Result<Self> {
        Self::read_with_credits(store, executable, workspace, false)
    }
    pub fn read_with_credits(
        store: &mut Store,
        executable: &Path,
        workspace: &Path,
        allow_credits: bool,
    ) -> Result<Self> {
        Self::read_with_progress(store, executable, workspace, allow_credits, &mut |_| {})
    }
    pub(crate) fn read_with_progress(
        store: &mut Store,
        executable: &Path,
        workspace: &Path,
        allow_credits: bool,
        progress: &mut dyn FnMut(crate::providers::ConnectionStage),
    ) -> Result<Self> {
        Self::read_with_profile(store, executable, workspace, allow_credits, None, progress)
    }
    pub(crate) fn read_with_profile(
        store: &mut Store,
        executable: &Path,
        workspace: &Path,
        allow_credits: bool,
        profile: Option<&Path>,
        progress: &mut dyn FnMut(crate::providers::ConnectionStage),
    ) -> Result<Self> {
        let mut spec = command(executable, None, None)?;
        apply_profile(&mut spec, profile);
        let mut check = crate::providers::compatibility::Check::version(
            crate::providers::Provider::Claude,
            spec.clone(),
            workspace,
        )?;
        configure_speed(&mut spec, allow_credits)?;
        // Exercise the native approval transport without loading user hooks or
        // integrations during model-free discovery.
        let permission = spec
            .args
            .iter()
            .position(|v| v == "--permission-mode")
            .context("missing Claude permission mode")?;
        spec.args[permission + 1] = "default".into();
        spec.args
            .extend(["--permission-prompt-tool".into(), "stdio".into()]);
        let (_guard, mut wire) = check.require(
            "stream-json control protocol",
            metadata_wire(spec, workspace),
        )?;
        let init = check.require(
            "subscription account and control initialization",
            wire.initialize(json!({"sdkMcpServers":[crate::role_tools::SERVER],"hooks":{}})),
        )?;
        let version = check.require(
            "CLI version metadata",
            wire.call("get_binary_version", json!({}), wire::metadata),
        )?;
        check.require(
            "stable CLI version metadata",
            validate_version(&version, &check.version),
        )?;
        let (account, plan) = check.require(
            "subscription account identity and API-key exclusion",
            protocol::account(&init),
        )?;
        progress(crate::providers::ConnectionStage::LoadingModels);
        let (models, model_catalog) =
            check.require("model catalog", protocol::model_catalog(&init))?;
        check.record_catalog(&model_catalog);
        // The metadata probe asks the CLI to disable user hooks for itself.
        // Confirming that is optional: the connection also runs without hooks
        // during probes only, and native execution preserves them anyway.
        let hooks_verified = check
            .prefer(
                "hook isolation",
                wire.call("get_hooks_listing", json!({}), wire::metadata),
            )
            .and_then(|hooks| check.prefer("hook isolation", validate_hooks(&hooks)))
            .is_some();
        let settings = check.require(
            "billing and settings isolation",
            wire.call("get_settings", json!({}), wire::metadata),
        )?;
        check.require(
            "billing and settings isolation",
            validate_fast_settings(&settings, None, allow_credits),
        )?;
        // Rule metadata only describes the user's existing approval rules; the
        // approval path itself is the permission mode and prompt tool below.
        if let Some(rules) = check.prefer(
            "permission rule metadata",
            wire.call("list_permission_rules", json!({}), wire::metadata),
        ) {
            check.prefer(
                "permission rule metadata",
                if rules
                    .pointer("/state/rules")
                    .and_then(Value::as_array)
                    .is_some()
                {
                    Ok(())
                } else {
                    Err(anyhow::anyhow!(
                        "Claude permission rule metadata is unavailable"
                    ))
                },
            );
        }
        check.require(
            "host tool approval mode",
            if init.get("current_permission_mode").and_then(Value::as_str) == Some("default") {
                Ok(())
            } else {
                Err(anyhow::anyhow!("wrong permission mode"))
            },
        )?;
        // Whether the probe's empty MCP configuration was honoured and whether
        // the skill catalog is readable inform the screen; execution keeps the
        // user's integrations and verifies its own MCP state when it connects.
        if let Some(mut mcp) = check.prefer(
            "external tool isolation",
            wire.call("mcp_status", json!({}), wire::metadata),
        ) {
            if let Some(servers) = mcp["mcpServers"].as_array_mut() {
                servers.retain(|s| s["name"] != crate::role_tools::SERVER);
            }
            check.prefer("external tool isolation", validate_mcp(&mcp));
        }
        if let Some(skills) = check.prefer(
            "inherited skill catalog",
            wire.call("get_skills_dialog", json!({}), wire::metadata),
        ) {
            check.prefer(
                "inherited skill catalog",
                if skills.get("skills").and_then(Value::as_array).is_some() {
                    Ok(())
                } else {
                    Err(anyhow::anyhow!("Claude skill metadata is unavailable"))
                },
            );
        }
        let receipt = check.require(
            "queued-input cancellation receipt",
            wire.call("interrupt", json!({"cancel_queued":true}), wire::metadata),
        )?;
        check.require(
            "queued-input cancellation receipt",
            validate_receipt(&receipt),
        )?;
        let usage = check.require(
            "subscription usage and billing evidence",
            wire.call("get_usage", json!({"skip_behaviors":true}), wire::metadata),
        )?;
        check.require(
            "subscription limit availability",
            protocol::rate_limits_available(&usage),
        )?;
        let quota = check.require(
            "subscription usage and billing evidence",
            observe_quota(store, &account, &usage, now()?),
        )?;
        check.require(
            "complete usage windows and additional-billing status",
            if quota.unsupported.is_empty()
                && quota.overage.is_some()
                && quota.credits_enabled.is_some()
            {
                Ok(())
            } else {
                Err(anyhow::anyhow!("incomplete billing evidence"))
            },
        )?;
        let role_tools = check
            .prefer(
                crate::role_tools::CAPABILITY,
                wire.call("mcp_status", json!({}), wire::metadata)
                    .and_then(|status| {
                        wire::wait_tools(&status, || {
                            wire.call("mcp_status", json!({}), wire::metadata)
                        })
                    }),
            )
            .is_some();
        check.require("metadata process termination", _guard.stop())?;
        drop(wire);
        let mut fast_models = BTreeMap::new();
        let fast_capable_models = models.iter().filter(|m| m.supports_fast);
        for model in fast_capable_models {
            if fast_models.contains_key(&model.model) {
                continue;
            }
            if settings.pointer("/applied/model").and_then(Value::as_str) == Some(&model.model) {
                fast_models.insert(model.model.clone(), FastAvailability::from_init(&init));
            } else if allow_credits && quota.credits_enabled == Some(true) {
                fast_models.insert(
                    model.model.clone(),
                    probe_fast_model(
                        executable,
                        workspace,
                        &account,
                        (&model.model, model.efforts.first().map(String::as_str)),
                        profile,
                        hooks_verified,
                        &check,
                    )
                    .or_else(|error| {
                        if error.is::<crate::providers::CompatibilityError>() {
                            Err(error)
                        } else {
                            Ok(FastAvailability {
                                ready: false,
                                reason: None,
                            })
                        }
                    })?,
                );
            }
        }
        let mut discovery = Self {
            role_tools,
            cli_version: check.version.clone(),
            unverified: Vec::new(),
            fast_models,
            allow_credits,
            executable: executable.into(),
            profile: profile.map(Path::to_path_buf),
            account,
            account_email: crate::providers::account_email(&init),
            plan,
            models,
            model_catalog,
            quota,
        };
        let conflicts = discovery.model_catalog.conflicts(&discovery.capabilities());
        discovery
            .models
            .retain(|model| !conflicts.contains(&model.model));
        check.record_catalog(&discovery.model_catalog);
        check.require(
            "usable model catalog",
            if discovery.models.is_empty() {
                Err(anyhow::anyhow!("No usable Claude models"))
            } else {
                Ok(())
            },
        )?;
        discovery.unverified = check.unverified();
        Ok(discovery)
    }
}
pub struct ClaudeAttempt {
    pub(super) running: Option<RunningProcess>,
    closing: bool,
    pub(super) wire: Wire,
    pub(super) state: ClaudeState,
    pub(super) assignment: Assignment,
    pub(super) policy: Policy,
    pub(super) effort: Option<String>,
    pub(super) events: VecDeque<ClaudeEvent>,
    pub(super) interrupt_id: Option<String>,
    pub(super) last_result: Option<String>,
    pub(super) seen_requests: VecDeque<String>,
    pub(super) display: display::DisplayState,
    pub(super) native: native::NativeState,
    pub(super) usage_baseline: Vec<Usage>,
    /// Usage each API request of the current turn reported, by message id,
    /// as model and [input, cache read, cache creation, output].
    pub(super) requests: std::collections::BTreeMap<String, (String, [i64; 4])>,
    /// The latest request's model and prompt size, cache included.
    pub(super) last_prompt: Option<(String, i64)>,
    pub(super) session_instruction_bytes: u64,
    pub(crate) tools: crate::role_tools::Tools,
    inherit_extensions: bool,
    /// Until this process's first turn reports `system/init`: when it must.
    pub(super) first_turn_start: Option<Instant>,
    pub(super) _runtime: tempfile::TempDir,
}
impl ClaudeAttempt {
    pub(crate) fn tool_result(&mut self, receipt: &Value, text: &str, success: bool) -> Result<()> {
        wire::tool_reply(
            &mut self.wire,
            receipt,
            crate::role_tools::result(text, success),
        )
    }

    pub(crate) fn image_result(
        &mut self,
        receipt: &Value,
        text: &str,
        image: &crate::browser::Image,
    ) -> Result<()> {
        let mut result = crate::role_tools::result(text, true);
        result["content"]
            .as_array_mut()
            .context("tool result content")?
            .push(json!({"type":"image","data":image.base64(),"mimeType":image.mime}));
        wire::tool_reply(&mut self.wire, receipt, result)
    }

    #[must_use]
    pub fn session_instruction_bytes(&self) -> u64 {
        self.session_instruction_bytes
    }
    pub fn saved(store: &Store, id: i64) -> Result<Option<ClaudeState>> {
        store.provider_state(id)
    }
    #[must_use]
    pub fn state(&self) -> &ClaudeState {
        &self.state
    }
    /// Native development tools. Calls the platform allows, including Bash
    /// inside its sandbox, run without a host permission reply.
    pub fn connect_native(store: &mut Store, id: i64, d: &ClaudeDiscovery) -> Result<Self> {
        let attempt = store.attempt(id)?;
        let tools = crate::role_tools::Tools::for_attempt(store, &attempt, d.role_tools)?;
        let previous = session::previous(store, &attempt, &d.cli_version)?;
        let a = &attempt.assignment;
        ensure!(
            a.model.provider == "anthropic" && a.model.account == d.account,
            "The connected Claude account does not match the assignment"
        );
        let effort = match a.selected_effort(&d.capabilities())? {
            Effort::Level(effort) => Some(effort.clone()),
            Effort::ModelDefined => None,
        };
        let fast = a
            .selection
            .as_ref()
            .context("missing speed")?
            .preferences
            .speed
            == Speed::Fast;
        let policy = store.admission_policy(id)?;
        d.quota.authorize(a, &policy, now()?)?;
        let hash = format!(
            "{:x}",
            Sha256::digest(format!(
                "{}:{id}:{}:{:?}",
                d.account, attempt.started_ms, store.path
            ))
        );
        let session = previous
            .as_ref()
            .map(|s| s.session_id.clone())
            .unwrap_or_else(|| {
                format!(
                    "{}-{}-4{}-a{}-{}",
                    &hash[..8],
                    &hash[8..12],
                    &hash[13..16],
                    &hash[17..20],
                    &hash[20..32]
                )
            });
        let mut spec = command(
            &d.executable,
            Some((&a.model.model, effort.as_deref())),
            Some(&session),
        )?;
        apply_profile(&mut spec, d.profile.as_deref());
        configure_speed(&mut spec, fast)?;
        let lead_tools_restricted = previous
            .as_ref()
            .map_or(tools.lead, |state| state.lead_tools_restricted);
        let role_tools_restricted = match &previous {
            Some(state) => state.role_tools_restricted,
            None => !tools.lead && !store.is_standalone_chat(attempt.task_id)?,
        };
        let disallowed = match &previous {
            Some(state) => native::saved_disallowed_tools(state),
            None => native::disallowed_tools(lead_tools_restricted, role_tools_restricted),
        };
        let addition = native::system_prompt_addition(
            &crate::orchestration::session_instructions(store, &attempt)?,
            &disallowed,
        );
        native::configure(&mut spec, &addition)?;
        if !disallowed.is_empty() {
            native::restrict_tools(&mut spec, &disallowed);
        }
        let inherit_extensions = store.task_settings(attempt.task_id)?.inherit_cli_extensions;
        if !inherit_extensions {
            native::isolate_extensions(&mut spec, &store.task(attempt.task_id)?.workspace)?;
        }
        let git = crate::git_protection::GitProtection::prepare(store, attempt.task_id)?;
        if let Some(git) = &git {
            git.environment(&mut spec)?;
        }
        crate::task_port::environment(&mut spec, attempt.task_id);
        let workspace = store.task(attempt.task_id)?.workspace;
        let runtime = runtime_directory(&session)?;
        let forced = sandbox::apply(
            &mut spec,
            &workspace,
            &store.git_write_directories(attempt.task_id)?,
            &runtime.path().canonicalize()?,
            a.writes_workspace,
        )?;
        let session_persisted = a.writes_workspace
            || attempt.parent_attempt.is_some()
            || attempt.question_for.is_some()
            || crate::role_tools::is_lead(store, &attempt)?;
        if session_persisted {
            spec.args.retain(|arg| arg != "--no-session-persistence");
        }
        if previous.is_some() {
            let flag = spec
                .args
                .iter_mut()
                .find(|arg| *arg == "--session-id")
                .expect("The Claude command includes a session ID argument");
            *flag = "--resume".into();
        }
        let mut running = RunningProcess::spawn(store, id, spec)?;
        let wire = Wire::try_new(
            running
                .take_stdin()
                .context("Claude input is unavailable")?,
            running
                .take_stdout()
                .context("Claude output is unavailable")?,
            running
                .take_stderr()
                .context("Claude error output is unavailable")?,
        )?;
        let mut this = Self {
            running: Some(running),
            closing: false,
            wire,
            state: ClaudeState {
                attempt_id: id,
                cli_version: d.cli_version.clone(),
                account: d.account.clone(),
                session_id: session,
                turn_id: None,
                turn_status: None,
                turns_started: 0,
                quota: d.quota.clone(),
                usage: Vec::new(),
                usage_turn_id: None,
                isolation_verified: false,
                protocol_failed: false,
                external_writers_possible: false,
                queue_cleared: false,
                settled_turn: None,
                deferred_turns: Vec::new(),
                session_persisted,
                conversation_usage: Vec::new(),
                resumed: previous.is_some(),
                lead_tools_restricted,
                role_tools_restricted,
                disallowed_tools: Some(disallowed.clone()),
            },
            assignment: attempt.assignment,
            policy,
            effort,
            events: VecDeque::new(),
            interrupt_id: None,
            last_result: None,
            seen_requests: VecDeque::new(),
            display: display::DisplayState::default(),
            native: native::NativeState::default(),
            usage_baseline: previous.map(|s| s.conversation_usage).unwrap_or_default(),
            _runtime: runtime,
            requests: Default::default(),
            last_prompt: None,
            session_instruction_bytes: addition.len() as u64,
            inherit_extensions,
            first_turn_start: None,
            tools,
        };
        store.save_provider_state(id, &this.state)?;
        let startup = (|| -> Result<()> {
            if let Err(error) = this.refresh(store) {
                // --resume can exit before initialization when the CLI lost its
                // transcript. No user turn or native tool was sent on this process.
                if attempt.question_for.is_some()
                    && this.state.resumed
                    && this.state.turns_started == 0
                    && !this.state.external_writers_possible
                    && this.wire.output_closed()
                {
                    let proof = this
                    .running
                    .as_mut()
                    .context("The Claude process is missing")?
                    .stop(
                        store,
                        Outcome::Failed,
                        ProviderStop {
                            scope: StopScope::AllWriters,
                            attempt_id: Some(id),
                            provider_finished: true,
                            external_writers_stopped: true,
                            detail:
                                "The resumed CLI closed its output before a user turn was submitted"
                                    .into(),
                            confirmed_by: None,
                        },
                    )?;
                    ensure!(
                        proof.confirmed(),
                        "The unavailable session still requires cleanup"
                    );
                    return Err(crate::providers::ResumeUnavailable.into());
                }
                return Err(error);
            }
            let m = this.rpc(store, "mcp_status", json!({}))?;
            native::validate_mcp(&m, inherit_extensions)?;
            let dialog = this.rpc(store, "get_sandbox_dialog", json!({}))?;
            let rules = this.rpc(store, "list_permission_rules", json!({}))?;
            sandbox::verify(
                &dialog,
                &rules,
                &forced,
                &workspace,
                this.assignment.writes_workspace,
            )?;
            if !disallowed.is_empty() {
                native::verify_tool_rules(&rules, &disallowed)?;
            }
            if this.tools.enabled() {
                wire::wait_tools(&m, || this.rpc(store, "mcp_status", json!({})))?;
            }
            this.state.isolation_verified = true;
            store.save_provider_state(id, &this.state)?;
            Ok(())
        })();
        if let Err(error) = startup {
            if store.attempt(id)?.stop_requested == Some(Outcome::Cancelled) {
                this.abort(store, Outcome::Cancelled)?;
            }
            return Err(error);
        }
        Ok(this)
    }
    pub(super) fn rpc(&mut self, store: &mut Store, name: &str, data: Value) -> Result<Value> {
        let result = self.rpc_inner(store, name, data);
        if result.is_err() {
            self.state.protocol_failed = true;
            store.save_provider_state(self.state.attempt_id, &self.state)?;
        }
        result
    }
    pub(super) fn rpc_inner(
        &mut self,
        store: &mut Store,
        name: &str,
        data: Value,
    ) -> Result<Value> {
        let id = self.wire.request(name, data)?;
        let deadline = Instant::now() + RPC_WAIT;
        while let Some(v) = self
            .wire
            .next(deadline.saturating_duration_since(Instant::now()))?
        {
            if wire::response_id(&v) == Some(id.as_str()) {
                return wire::response(v);
            }
            self.handle(store, v)?;
            if Instant::now() >= deadline {
                break;
            }
        }
        Err(self
            .wire
            .no_answer(name, RPC_WAIT, "Timed out waiting for Claude"))
    }
    pub(super) fn refresh(&mut self, store: &mut Store) -> Result<()> {
        store.refresh_policy(
            store.attempt(self.state.attempt_id)?.task_id,
            &mut self.policy,
        )?;
        let result = self.refresh_observation(store);
        if result.is_err() {
            self.state.protocol_failed = true;
            store.save_provider_state(self.state.attempt_id, &self.state)?;
        }
        result?;
        self.state
            .quota
            .authorize(&self.assignment, &self.policy, now()?)
    }
    pub(super) fn refresh_observation(&mut self, store: &mut Store) -> Result<()> {
        let params = json!({"sdkMcpServers":if self.tools.enabled() { vec![crate::role_tools::SERVER] } else { vec![] },"hooks":{}});
        // Claude sends initialize again before every turn; only the first
        // one comes before any model request of this process.
        let init = self.rpc(store, "initialize", params).map_err(|error| {
            if self.state.turns_started == 0 {
                crate::provider_io::session_start(error)
            } else {
                error
            }
        })?;
        ensure!(
            init["current_permission_mode"] == "auto",
            "Claude did not apply auto mode for this execution"
        );
        ensure!(
            protocol::account(&init)?.0 == self.state.account,
            "The signed-in Claude account changed"
        );
        let version = self.rpc(store, "get_binary_version", json!({}))?;
        validate_version(&version, &self.state.cli_version)?;
        if self.effort.is_none() {
            let models = protocol::models(&init)?;
            let matching: Vec<_> = models
                .iter()
                .filter(|model| model.model == self.assignment.model.model)
                .collect();
            ensure!(
                !matching.is_empty() && matching.iter().all(|model| model.efforts.is_empty()),
                "The Claude model or effort changed"
            );
        }
        if self
            .assignment
            .selection
            .as_ref()
            .is_some_and(|s| s.preferences.speed == Speed::Fast)
        {
            anyhow::bail!(
                "Claude Fast uses credits outside the plan, which Bremen 0.1 does not support"
            );
        }
        let settings = self.rpc(store, "get_settings", json!({}))?;
        let selected = Some((&*self.assignment.model.model, self.effort.as_deref()));
        let fast = self
            .assignment
            .selection
            .as_ref()
            .is_some_and(|s| s.preferences.speed == Speed::Fast);
        validate_native_settings(&settings, selected, fast)?;
        if !self.inherit_extensions {
            native::validate_extension_settings(&settings)?;
        }
        self.refresh_quota_observation(store)
    }
    pub(super) fn refresh_quota_observation(&mut self, store: &mut Store) -> Result<()> {
        let value = self.rpc(store, "get_usage", json!({"skip_behaviors":true}))?;
        self.state.quota = observe_quota(store, &self.state.account, &value, now()?)?;
        store.refresh_policy(
            store.attempt(self.state.attempt_id)?.task_id,
            &mut self.policy,
        )?;
        store.save_provider_state(self.state.attempt_id, &self.state)?;
        Ok(())
    }
    pub fn start_turn(&mut self, store: &mut Store, input: &str) -> Result<String> {
        ensure!(
            !input.trim().is_empty()
                && !self.state.protocol_failed
                && self.state.isolation_verified
                && self.state.turn_status != Some(TurnStatus::Running),
            "Could not start the Claude turn"
        );
        ensure!(
            self.state.turns_started == 0
                || self.state.settled_turn == self.state.turn_id
                || (self
                    .state
                    .turn_id
                    .as_ref()
                    .is_some_and(|t| self.state.deferred_turns.contains(t))
                    && self.native_turn_quiet()),
            "Confirm that the previous Claude turn has stopped writing first"
        );
        self.refresh(store)?;
        self.native = native::NativeState::default();
        self.display = display::DisplayState::default();
        let previous = self.state.clone();
        self.state.turns_started = self
            .state
            .turns_started
            .checked_add(1)
            .context("The Claude turn counter overflowed")?;
        let hash = format!(
            "{:x}",
            Sha256::digest(format!(
                "{}:{}:{}",
                self.state.session_id, self.state.attempt_id, self.state.turns_started
            ))
        );
        let id = format!(
            "{}-{}-4{}-a{}-{}",
            &hash[..8],
            &hash[8..12],
            &hash[13..16],
            &hash[17..20],
            &hash[20..32]
        );
        self.state.turn_id = Some(id.clone());
        self.state.turn_status = Some(TurnStatus::Running);
        self.state.usage_turn_id = None;
        self.requests.clear();
        self.state.queue_cleared = false;
        self.state.settled_turn = None;
        let message = json!({"type":"user","uuid":id,"session_id":self.state.session_id,"parent_tool_use_id":null,"client_composed":true,"message":{"role":"user","content":[{"type":"text","text":input}]}});
        let mut sent = false;
        let result = store.activate_provider_action(
            self.state.attempt_id,
            &self.state,
            &self.policy,
            &self.state.quota.observations,
            true,
            || {
                sent = true;
                self.wire.send(&message)
            },
        );
        if !sent {
            self.state = previous;
            store.save_provider_state(self.state.attempt_id, &self.state)?;
        }
        if result.is_err() && sent {
            self.state.protocol_failed = true;
            store.save_provider_state(self.state.attempt_id, &self.state)?;
        }
        result?;
        if self.state.turns_started == 1 {
            self.first_turn_start = Some(Instant::now() + FIRST_TURN_START);
        }
        Ok(id)
    }
    /// Queues an event for the next `poll_event`. A lead waiting on a role is not
    /// polled until the role ends; the first request after that reads what the
    /// lead sent meanwhile, and all of it stays queued, in order.
    pub(super) fn emit(&mut self, e: ClaudeEvent) {
        self.events.push_back(e);
    }
    pub fn next_event(&mut self, store: &mut Store, wait: Duration) -> Result<Option<ClaudeEvent>> {
        Ok(self.poll_event(store, wait, false)?.0)
    }

    /// `idle` means the open transport reached a complete-frame boundary with
    /// no ready input. Consuming an ignored frame is progress, not proof of idle.
    /// While draining an accepted approval, wait only for an unfinished frame;
    /// otherwise process ready events without requiring a quiet time interval.
    pub(crate) fn poll_event(
        &mut self,
        store: &mut Store,
        wait: Duration,
        draining: bool,
    ) -> Result<(Option<ClaudeEvent>, bool)> {
        // An accepted approval may be waiting for a metadata retry. Use the
        // caller's normal event wait then, rather than spinning on idle input.
        let waiting_for_quota = self
            .native
            .quota_retry_after
            .is_some_and(|at| Instant::now() < at);
        let wait = if draining && !self.wire.has_partial_frame() && !waiting_for_quota {
            Duration::ZERO
        } else {
            wait
        };
        let deadline = Instant::now() + wait;
        loop {
            if let Some(event) = self.events.pop_front() {
                return Ok((Some(event), false));
            }
            if self.refresh_native_quota(store)? {
                // The metadata RPC can retire approvals or end the turn. Deliver
                // those events before an accepted host response may be sent.
                continue;
            }
            if self
                .first_turn_start
                .is_some_and(|start| Instant::now() >= start)
            {
                // No model request has started, so a new process may take the
                // same input again.
                let error = crate::provider_io::session_start(self.wire.no_answer(
                    "first turn start",
                    FIRST_TURN_START,
                    "Claude did not start the turn",
                ));
                self.state.protocol_failed = true;
                store.save_provider_state(self.state.attempt_id, &self.state)?;
                return Err(error);
            }
            let until = self
                .first_turn_start
                .map_or(deadline, |start| deadline.min(start));
            let value = match self
                .wire
                .next(until.saturating_duration_since(Instant::now()))
            {
                Ok(Some(value)) => value,
                // The first-turn limit fails on the next pass.
                Ok(None)
                    if !self.wire.output_closed()
                        && self.first_turn_start.is_some_and(|start| until >= start) =>
                {
                    continue
                }
                Ok(None) => {
                    return Ok((
                        None,
                        !self.wire.has_partial_frame() && !self.wire.output_closed(),
                    ))
                }
                Err(error) => {
                    self.state.protocol_failed = true;
                    store.save_provider_state(self.state.attempt_id, &self.state)?;
                    return Err(error);
                }
            };
            if let Err(error) = self.handle(store, value) {
                self.state.protocol_failed = true;
                store.save_provider_state(self.state.attempt_id, &self.state)?;
                return Err(error);
            }
            if self.events.is_empty() && Instant::now() >= deadline {
                return Ok((None, false));
            }
        }
    }

    pub(super) fn handle(&mut self, store: &mut Store, value: Value) -> Result<()> {
        match protocol::text(&value, "type")? {
            "control_request" => return self.control_request(store, value),
            "control_response" => {
                if let Some(id) = wire::response_id(&value)
                    .filter(|id| self.native.stop_requests.contains_key(*id))
                {
                    let id = id.to_owned();
                    // An acknowledgment requests a stop; only the tool result
                    // and physical process cleanup establish termination.
                    wire::response(value)?;
                    self.native.stop_requests.remove(&id);
                    return Ok(());
                }
                ensure!(
                    wire::response_id(&value) == self.interrupt_id.as_deref()
                        && self.interrupt_id.is_some(),
                    "Unexpected Claude control response"
                );
                let reply = wire::response(value)?;
                self.check_receipt(&reply)?;
                self.interrupt_id = None;
            }
            "rate_limit_event" => {
                self.state.quota = observe_rate_event(
                    store,
                    &self.state.account,
                    value
                        .get("rate_limit_info")
                        .context("The Claude usage limit event is missing")?,
                    now()?,
                )?;
                store.save_provider_state(self.state.attempt_id, &self.state)?;
                self.emit(ClaudeEvent::Quota(self.state.quota.clone()));
                self.enforce_native_quota(store)?;
            }
            "system" => self.system(store, &value)?,
            "assistant" => {
                if value.get("error").and_then(Value::as_str) == Some("authentication_failed") {
                    store.record_sign_out(self.state.attempt_id, Provider::Claude)?;
                }
                self.assistant(store, &value)?;
                if let Some(mut observed) = value
                    .get("message")
                    .and_then(crate::speed::claude_speed_observation)
                {
                    let requested = self
                        .assignment
                        .selection
                        .as_ref()
                        .context("missing speed selection")?
                        .preferences
                        .speed;
                    if observed.applied != Some(requested) {
                        observed.reason = Some("The applied speed differs from the requested speed. This usage report provides no reason for the change.".into());
                    }
                    let unauthorized = observed.applied == Some(Speed::Fast);
                    store.record_speed_observation(self.state.attempt_id, observed)?;
                    if unauthorized {
                        self.interrupt(store, Outcome::Fallback)?;
                    }
                }
            }
            "result" => self.result(store, &value)?,
            "stream_event" => {
                self.check_session(&value)?;
                if self.retired_child_tail(&value)? || self.child_parent(&value)?.is_some() {
                    return Ok(());
                }
                self.stream_display(&value)?;
                if let Some(t) = value.pointer("/event/delta/text").and_then(Value::as_str) {
                    self.emit(ClaudeEvent::Message { text: t.into() });
                }
                // Display deltas carry no durable provider state.
                return Ok(());
            }
            "user" => {
                self.check_session(&value)?;
                self.native_result(store, &value)?;
            }
            "control_cancel_request" => {
                self.cancel_permission(&value)?;
                return Ok(());
            }
            "keep_alive" => return Ok(()),
            "tool_progress" => return self.native_progress(&value),
            "tool_use_summary" => {
                self.check_session(&value)?;
                if !self.retired_child_tail(&value)? {
                    self.child_parent(&value)?;
                }
                return Ok(());
            }
            "command_lifecycle" => {
                self.check_session(&value)?;
                ensure!(
                    value.get("command_uuid").and_then(Value::as_str)
                        == self.state.turn_id.as_deref(),
                    "The queued Claude turn does not match"
                );
                // Informational queue states grant no authority and are not
                // terminal proof; only the interrupt receipt/result can close.
                protocol::text(&value, "state")?;
                return Ok(());
            }
            name => anyhow::bail!("Unverified Claude event: {name}"),
        }
        store.save_provider_state(self.state.attempt_id, &self.state)
    }
    pub(super) fn check_session(&self, v: &Value) -> Result<()> {
        ensure!(
            v.get("session_id").and_then(Value::as_str) == Some(&self.state.session_id),
            "The Claude event belongs to another session"
        );
        Ok(())
    }
    /// Record what the CLI sent before the adapter stops a turn over it, so
    /// the task's record names the message instead of only the consequence.
    pub(super) fn audit_unexpected(&self, store: &mut Store, kind: &str, name: &str) -> Result<()> {
        let task_id = store.attempt(self.state.attempt_id)?.task_id;
        crate::store::audit(
            &store.db,
            task_id,
            Some(self.state.attempt_id),
            "claude_unexpected_message",
            &json!({"kind":kind,"name":name,"turn_id":self.state.turn_id}),
        )
    }
    pub(super) fn system(&mut self, store: &mut Store, v: &Value) -> Result<()> {
        self.check_session(v)?;
        match protocol::text(v, "subtype")? {
            "init" => {
                self.first_turn_start = None;
                ensure!(
                    protocol::text(v, "model")? == self.assignment.model.model
                        && protocol::text(v, "apiKeySource")? == "none",
                    "The Claude model or authentication path changed"
                );
                ensure!(
                    v.get("tools").and_then(Value::as_array).is_some(),
                    "The Claude tool list is unavailable"
                );
                let disallowed = native::saved_disallowed_tools(&self.state);
                if !disallowed.is_empty() {
                    // The first model request may precede this init check.
                    // Permission rules and the role's sandbox are verified
                    // before input. An unexpected tool is a protocol error,
                    // stopping the execution, including on resume.
                    native::verify_tools(&v["tools"], &disallowed)?;
                }
                ensure!(
                    v.get("capabilities")
                        .and_then(Value::as_array)
                        .is_some_and(|a| a
                            .iter()
                            .any(|v| v.as_str() == Some("interrupt_cancel_queued_v1"))),
                    "Claude queue cancellation is unsupported"
                );
            }
            "notification"
                if v.get("key").and_then(Value::as_str) == Some("fast-mode-overage-rejected") =>
            {
                // The retry has not run yet. Only usage.speed confirms its speed.
                let source_id = format!(
                    "{}:fast-mode-overage-rejected",
                    self.state.turn_id.as_deref().unwrap_or("unknown")
                );
                store.record_speed_observation(
                    self.state.attempt_id,
                    SpeedObservation {
                        source_id,
                        model: None,
                        applied: None,
                        reason: v
                            .get("text")
                            .and_then(Value::as_str)
                            .map(|s| s.chars().take(2048).collect()),
                        estimated_cost: None,
                        billing: None,
                    },
                )?;
            }
            "status" | "compact_boundary" => {}
            // Native hooks and status banners are platform lifecycle reports,
            // including SessionStart hooks before init. They grant no permission
            // and do not prove process termination.
            "hook_started" | "hook_progress" | "hook_response" | "informational" => {}
            "permission_denied" => self.native_denied(v)?,
            subtype @ ("task_started" | "task_updated" | "task_progress" | "task_notification") => {
                if let Err(error) = self.child_system(store, v) {
                    self.state.external_writers_possible = true;
                    store.save_provider_state(self.state.attempt_id, &self.state)?;
                    self.audit_unexpected(store, "system", subtype)?;
                    self.interrupt(store, Outcome::Fallback)?;
                    return Err(error);
                }
            }
            // Progress estimates are neither billable usage nor writer activity.
            "thinking_tokens"
                if v.get("estimated_tokens").and_then(Value::as_u64).is_some()
                    && v.get("estimated_tokens_delta")
                        .and_then(Value::as_u64)
                        .is_some() => {}
            "session_state_changed"
                if matches!(
                    v.get("state").and_then(Value::as_str),
                    Some("idle" | "running")
                ) && !(v.get("state").and_then(Value::as_str) == Some("running")
                    && self.state.turn_status != Some(TurnStatus::Running)) => {}
            "background_tasks_changed" => {
                self.background_inventory(v)?;
            }
            // A lifecycle report this adapter does not know is recorded and
            // otherwise ignored. Claude Code 2.1.303 added post_turn_summary and
            // task_summary, and stopping the turn over each new banner blocked
            // every task on a newer CLI. Writer and termination evidence comes
            // from tool, task and process observations, never from a banner.
            other => self.audit_unexpected(store, "system", other)?,
        }
        Ok(())
    }
    pub(super) fn assistant(&mut self, store: &mut Store, v: &Value) -> Result<()> {
        self.observe_request(store, v)?;
        self.native_assistant(store, v)
    }
    pub(super) fn prompt_of(&self, model: &str) -> Option<i64> {
        self.last_prompt
            .as_ref()
            .filter(|(last, _)| last == model)
            .map(|(_, tokens)| *tokens)
    }
    /// The meter for the current turn's per-request sum, one per model.
    pub(super) fn request_meter(&self, model: &str) -> Option<String> {
        let turn = self.state.turn_id.as_deref()?;
        Some(format!(
            "claude:{}:{model}:turn:{turn}",
            self.state.session_id
        ))
    }
    /// Each API request reports its usage on its assistant message. Until the
    /// turn's result gives the total, their sum stands in, so a turn that
    /// fails before its result still shows what it used.
    pub(super) fn observe_request(&mut self, store: &mut Store, v: &Value) -> Result<()> {
        let message = v.get("message");
        let field = |key| message.and_then(|m| m.get(key));
        let (Some(id), Some(model), Some(usage)) = (
            field("id").and_then(Value::as_str),
            field("model").and_then(Value::as_str),
            field("usage"),
        ) else {
            return Ok(());
        };
        let n = |key| {
            usage
                .get(key)
                .and_then(Value::as_i64)
                .filter(|n| *n >= 0)
                .unwrap_or(0)
        };
        let seen = [
            n("input_tokens"),
            n("cache_read_input_tokens"),
            n("cache_creation_input_tokens"),
            n("output_tokens"),
        ];
        // A message repeats per content block; its counts only grow.
        let entry = self
            .requests
            .entry(id.to_owned())
            .or_insert_with(|| (model.to_owned(), [0; 4]));
        for (kept, seen) in entry.1.iter_mut().zip(seen) {
            *kept = (*kept).max(seen);
        }
        let [input, read, created, _] = entry.1;
        self.last_prompt = Some((
            model.to_owned(),
            input.saturating_add(read).saturating_add(created),
        ));
        let mut models = std::collections::BTreeMap::<&str, [i64; 4]>::new();
        for (model, counts) in self.requests.values() {
            let sum = models.entry(model).or_default();
            for (total, n) in sum.iter_mut().zip(counts) {
                *total = total.saturating_add(*n);
            }
        }
        for (model, [input, read, created, output]) in models {
            let Some(meter) = self.request_meter(model) else {
                continue;
            };
            let seq = store.attempt(self.state.attempt_id)?.last_seq + 1;
            store.record_usage(
                self.state.attempt_id,
                seq,
                Usage {
                    meter,
                    model: model.to_owned(),
                    input_tokens: Some(input.saturating_add(read).saturating_add(created)),
                    output_tokens: Some(output),
                    cached_input_tokens: Some(read),
                    cache_creation_input_tokens: Some(created),
                    reasoning_output_tokens: None,
                    cost: None,
                    is_final: false,
                    context_tokens: self.prompt_of(model),
                    context_window: None,
                },
            )?;
        }
        Ok(())
    }
    pub(super) fn control_request(&mut self, store: &mut Store, v: Value) -> Result<()> {
        let id = protocol::text(&v, "request_id")?.to_owned();
        ensure!(
            !self.seen_requests.contains(&id),
            "Duplicate Claude control request"
        );
        self.seen_requests.push_back(id.clone());
        if self.seen_requests.len() > 256 {
            self.seen_requests.pop_front();
        }
        let r = v
            .get("request")
            .context("The Claude control request is missing")?;
        if self.tools.enabled()
            && r["subtype"] == "mcp_message"
            && r["server_name"] == crate::role_tools::SERVER
        {
            let mut specs = self.tools.specs.clone();
            for spec in &mut specs {
                spec["_meta"] = json!({"anthropic/alwaysLoad":true});
            }
            if wire::tool_metadata(&mut self.wire, &v, &specs)? {
                return Ok(());
            }
            let accepted = (|| -> Result<()> {
                ensure!(
                    r["message"]["method"] == "tools/call",
                    "Unknown team MCP request"
                );
                ensure!(
                    self.state.turn_status == Some(TurnStatus::Running)
                        && self.state.isolation_verified
                        && !self.state.protocol_failed
                        && store
                            .attempt(self.state.attempt_id)?
                            .stop_requested
                            .is_none(),
                    "The tool call does not belong to the active lead turn"
                );
                let params = &r["message"]["params"];
                let name = protocol::text(params, "name")?;
                let native_name = format!("mcp__{}__{name}", crate::role_tools::SERVER);
                ensure!(
                    self.native
                        .tools
                        .values()
                        .any(|tool| tool.name == native_name
                            && tool.parent.is_none()
                            && tool.permission != Some(false)
                            && tool.input == params["arguments"]),
                    "The tool call has no matching lead request"
                );
                self.tools.enqueue(v.clone(), name, &params["arguments"])
            })();
            if let Err(error) = accepted {
                self.tool_result(&v, &error.to_string(), false)?;
            }
            return Ok(());
        }
        if r.get("subtype").and_then(Value::as_str) == Some("can_use_tool") {
            return self.native_permission(store, &id, r);
        }
        self.wire.deny(&id)?;
        self.state.external_writers_possible = true;
        store.save_provider_state(self.state.attempt_id, &self.state)?;
        self.audit_unexpected(store, "control_request", protocol::text(r, "subtype")?)?;
        self.emit(ClaudeEvent::RequestDenied {
            method: protocol::text(r, "subtype")?.into(),
        });
        self.interrupt(store, Outcome::Fallback)
    }
    pub(super) fn result(&mut self, store: &mut Store, v: &Value) -> Result<()> {
        self.check_session(v)?;
        let result_id = protocol::text(v, "uuid")?;
        if self.last_result.as_deref() == Some(result_id) {
            return Ok(());
        }
        // On --resume the CLI closes its report of a task the previous process
        // left running (see `child_system`) with a result that ran no model
        // turn. It belongs to no Bremen turn.
        if self.state.resumed
            && self.state.turns_started == 0
            && v.pointer("/origin/kind").and_then(Value::as_str) == Some("task-notification")
            && v.get("user_message_uuid").is_none()
            && v.get("num_turns").and_then(Value::as_u64) == Some(0)
            && v.get("is_error").and_then(Value::as_bool) == Some(false)
        {
            return Ok(());
        }
        ensure!(
            self.state.turn_status == Some(TurnStatus::Running),
            "A Claude result arrived without an active turn"
        );
        ensure!(
            v.get("user_message_uuid").and_then(Value::as_str) == self.state.turn_id.as_deref(),
            "The Claude result belongs to another turn"
        );
        self.last_result = Some(result_id.into());
        self.first_turn_start = None;
        self.retire_permissions()?;
        let failed = v
            .get("is_error")
            .and_then(Value::as_bool)
            .context("The Claude exit status is missing")?;
        let totals = protocol::usage(&self.state.session_id, v)?;
        // The result's totals replace the turn's per-request sum.
        let models: std::collections::BTreeSet<String> = self
            .requests
            .values()
            .map(|(model, _)| model.clone())
            .collect();
        for model in models {
            if let Some(meter) = self.request_meter(&model) {
                store.discard_usage(self.state.attempt_id, &meter)?;
            }
        }
        self.requests.clear();
        let mut usages = Vec::new();
        for total in &totals {
            if failed && total.input_tokens == Some(0) && total.output_tokens == Some(0) {
                continue;
            }
            let mut usage = session::usage_since(total, &self.usage_baseline)?;
            usage.context_tokens = self.prompt_of(&usage.model);
            let seq = store.attempt(self.state.attempt_id)?.last_seq + 1;
            store.record_usage(self.state.attempt_id, seq, usage.clone())?;
            self.emit(ClaudeEvent::Usage(usage.clone()));
            usages.push(usage);
        }
        if !usages.is_empty() && !failed {
            self.state.conversation_usage = totals;
            self.state.usage = usages;
            self.state.usage_turn_id = self.state.turn_id.clone();
        }
        let stop = store.attempt(self.state.attempt_id)?.stop_requested;
        let status = if stop.is_some() {
            TurnStatus::Interrupted
        } else if failed {
            TurnStatus::Failed
        } else {
            TurnStatus::Completed
        };
        self.state.turn_status = Some(status);
        if failed || self.state.usage_turn_id != self.state.turn_id {
            self.state.usage_turn_id = None;
        }
        if !failed && stop.is_none() {
            if let Some(text) = v.get("result").and_then(Value::as_str) {
                ensure!(
                    text.len() <= 64 * 1024,
                    "Claude final answer exceeds size limit"
                );
                self.emit(ClaudeEvent::FinalAnswer { text: text.into() });
            }
        }
        self.emit(ClaudeEvent::Turn {
            id: self
                .state
                .turn_id
                .clone()
                .context("The Claude turn number is missing")?,
            status,
        });
        Ok(())
    }
    pub(super) fn check_receipt(&mut self, v: &Value) -> Result<()> {
        validate_receipt(v)?;
        self.state.queue_cleared = true;
        if self.state.turn_status == Some(TurnStatus::Running)
            && v["cancelled"]
                .as_array()
                .context("Claude cancellation receipt is missing the cancelled list")?
                .iter()
                .any(|id| id.as_str() == self.state.turn_id.as_deref())
        {
            self.state.turn_status = Some(TurnStatus::Interrupted);
            self.state.usage_turn_id = None;
            self.retire_permissions()?;
            self.emit(ClaudeEvent::Turn {
                id: self
                    .state
                    .turn_id
                    .clone()
                    .context("The Claude turn number is missing")?,
                status: TurnStatus::Interrupted,
            });
        }
        Ok(())
    }
    pub fn interrupt(&mut self, store: &mut Store, outcome: Outcome) -> Result<()> {
        store.request_stop(self.state.attempt_id, outcome)?;
        self.interrupt_children()?;
        if self.interrupt_id.is_none() {
            self.interrupt_id = Some(
                self.wire
                    .request("interrupt", json!({"cancel_queued":true}))?,
            );
        }
        Ok(())
    }
    pub fn close(&mut self, store: &mut Store) -> Result<StopEvidence> {
        self.close_with_cleanup(store, None)
    }
    pub(crate) fn close_with_cleanup(
        &mut self,
        store: &mut Store,
        cleanup: Option<&mut crate::providers::WriterCleanup<'_>>,
    ) -> Result<StopEvidence> {
        if self
            .running
            .as_ref()
            .is_some_and(RunningProcess::has_pending_finish)
        {
            return self.finish_closed(store, ProviderStop::default());
        }
        ensure!(
            self.running.is_some() && self.state.turn_status != Some(TurnStatus::Running),
            "Wait for the Claude turn to end before closing the connection"
        );
        if !self.closing {
            let cancelled = self
                .rpc(store, "interrupt", json!({"cancel_queued":true}))
                .and_then(|reply| self.check_receipt(&reply));
            if let Err(error) = cancelled {
                self.state.protocol_failed = true;
                store.save_provider_state(self.state.attempt_id, &self.state)?;
                return Err(error);
            }
            if self.state.turn_status != Some(TurnStatus::Completed)
                && store
                    .attempt(self.state.attempt_id)?
                    .stop_requested
                    .is_none()
            {
                store.request_stop(self.state.attempt_id, Outcome::Failed)?;
            }
            self.wire.close_input();
            self.closing = true;
        }
        let deadline = Instant::now() + RPC_WAIT;
        loop {
            let running = self.running.as_mut().context("missing provider process")?;
            let exited = running.poll(store)?.is_some();
            // Owned children can keep output pipes open after the provider exits.
            if exited && cleanup.is_some() {
                running.cleanup_owned(store)?;
            }
            if exited && self.wire.output_closed() {
                break;
            }
            if Instant::now() >= deadline {
                return self.abort(store, Outcome::Failed);
            }
            match self.wire.next(Duration::from_millis(20)) {
                Ok(Some(v)) => {
                    if let Err(e) = self.handle(store, v) {
                        self.state.protocol_failed = true;
                        store.save_provider_state(self.state.attempt_id, &self.state)?;
                        return Err(e);
                    }
                }
                Ok(None) => {}
                Err(_) if self.wire.output_closed() => std::thread::sleep(Duration::from_millis(5)),
                Err(e) => {
                    self.state.protocol_failed = true;
                    store.save_provider_state(self.state.attempt_id, &self.state)?;
                    return Err(e);
                }
            }
        }
        if let Some(cleanup) = cleanup {
            let receipt = cleanup(
                store,
                self.running.as_mut().context("missing provider process")?,
            )?;
            self.confirm_native_stop(store, &receipt)?;
        }
        // app-owned processes are cleaned by the supervisor; external service
        // and application effects are outside this receipt.
        let writers_settled = self.state.isolation_verified
            && !self.state.external_writers_possible
            && (self.state.turns_started == 0 || self.state.settled_turn == self.state.turn_id)
            && self.state.deferred_turns.is_empty();
        let provider = ProviderStop {
            scope: StopScope::OwnedProcesses,
            attempt_id: Some(self.state.attempt_id),
            provider_finished: (self.state.turns_started == 0 || self.state.turn_status.is_some())
                && self.state.queue_cleared
                && !self.state.protocol_failed
                && writers_settled,
            external_writers_stopped: false,
            detail: "Provider terminal state, pending tools and queues checked; app-owned processes are cleaned by the supervisor. External service and application effects are outside this receipt.".into(),
            confirmed_by: None,
        };
        if provider.provider_finished
            && (provider.scope == StopScope::OwnedProcesses || provider.external_writers_stopped)
            && self.state.turn_status == Some(TurnStatus::Completed)
            && self.state.usage_turn_id == self.state.turn_id
        {
            for usage in &mut self.state.usage {
                usage.is_final = true;
                let seq = store.attempt(self.state.attempt_id)?.last_seq + 1;
                store.record_usage(self.state.attempt_id, seq, usage.clone())?;
            }
        }
        store.save_provider_state(self.state.attempt_id, &self.state)?;
        self.finish_closed(store, provider)
    }
    fn finish_closed(&mut self, store: &mut Store, provider: ProviderStop) -> Result<StopEvidence> {
        let evidence = self
            .running
            .as_mut()
            .context("The Claude process is missing")?
            .finish(store, provider)?;
        self.running = None;
        Ok(evidence)
    }
    pub fn abort(&mut self, store: &mut Store, outcome: Outcome) -> Result<StopEvidence> {
        // No input was submitted, so this execution cannot have queued a turn
        // or launched a provider task. Killing its local startup is sufficient.
        let before_input = self.state.turns_started == 0
            && !self.state.external_writers_possible
            && self.state.deferred_turns.is_empty()
            && self.native.tools.is_empty()
            && self.native.children.is_empty()
            && self.native.unlinked_tasks.is_empty()
            && self.native.background.is_empty();
        let provider = if before_input {
            ProviderStop {
                scope: StopScope::OwnedProcesses,
                attempt_id: Some(self.state.attempt_id),
                provider_finished: true,
                external_writers_stopped: false,
                detail: "No user input was submitted in this execution; no provider turn or task was started.".into(),
                confirmed_by: None,
            }
        } else {
            ProviderStop::default()
        };
        self.state.protocol_failed = true;
        store.save_provider_state(self.state.attempt_id, &self.state)?;
        self.running
            .as_mut()
            .context("The Claude process is missing")?
            .stop(store, outcome, provider)
    }
}
