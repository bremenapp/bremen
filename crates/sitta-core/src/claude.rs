//! Claude Code subscription adapter. The selected official CLI owns authentication
//! and native tools; Sitta owns admission, permission replies and stop evidence.
mod display;
mod inheritance;
mod native;
mod session;
mod subagents;
use crate::providers::ApprovalDecision;
pub use native::ClaudeApproval;
mod protocol;
mod scoped_quota;
mod wire;
use crate::{
    file_tools as files,
    supervisor::{self, ProcessCommand, ProviderStop, RunningProcess},
    *,
};
use anyhow::{ensure, Context, Result};
use protocol::text;
pub use protocol::{
    ClaudeEvent, ClaudeModel, ClaudeQuota, ClaudeState, OverageEvidence, TurnStatus,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, VecDeque},
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use wire::{Wire, RPC_WAIT};
pub(crate) const CLI_VERSION: &str = "2.1.286";
fn validate_version(value: &Value, expected: &str) -> Result<()> {
    ensure!(
        text(value, "version")? == expected,
        "Claude changed after capability verification; reconnect the CLI"
    );
    Ok(())
}

fn validate_receipt(v: &Value) -> Result<()> {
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

fn now() -> Result<i64> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)?
        .as_millis()
        .try_into()?)
}
fn command(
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
        "--allowedTools",
        "mcp__sitta__sitta_read_file,mcp__sitta__sitta_write_file",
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
        "--system-prompt",
        "Sitta owns this task, permissions, usage and verification. Use only the supplied sitta_read_file and sitta_write_file tools. Read before replacement and use the returned SHA-256. Do not run commands, delegate, modify configuration, or claim independent checks you did not run.",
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
    s.env_remove.retain(|key| !s.env.contains_key(key));
    Ok(s)
}
fn apply_profile(spec: &mut ProcessCommand, profile: Option<&Path>) {
    if let Some(profile) = profile {
        spec.env_remove.retain(|key| key != "CLAUDE_CONFIG_DIR");
        spec.env
            .insert("CLAUDE_CONFIG_DIR".into(), profile.as_os_str().into());
    }
}

pub(crate) fn login_command(executable: &Path, profile: Option<&Path>) -> Result<ProcessCommand> {
    let mut spec = command(executable, None, None)?;
    spec.args = ["auth", "login", "--claudeai"].map(Into::into).to_vec();
    apply_profile(&mut spec, profile);
    Ok(spec)
}

fn configure_speed(spec: &mut ProcessCommand, fast: bool) -> Result<()> {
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
fn validate_fast_settings(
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
fn fast_ready(init: &Value) -> bool {
    init.get("fast_mode_state").and_then(Value::as_str) == Some("on")
        && init
            .get("fast_mode_disabled_reason")
            .is_none_or(Value::is_null)
}
struct MetadataProcess(Option<Child>);
impl MetadataProcess {
    fn stop(mut self) -> Result<()> {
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
fn metadata_wire(spec: ProcessCommand, workspace: &Path) -> Result<(MetadataProcess, Wire)> {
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
    let mut child = cmd.spawn().context("Could not start the Claude query")?;
    let wire = Wire::new(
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

fn initialize(wire: &mut Wire) -> Result<Value> {
    wire.call(
        "initialize",
        json!({"sdkMcpServers":["sitta"],"hooks":{}}),
        wire::metadata,
    )
}
fn validate_hooks(v: &Value) -> Result<()> {
    ensure!(
        v.pointer("/policy/allDisabled").and_then(Value::as_bool) == Some(true)
            && v.pointer("/policy/policyHookCount").and_then(Value::as_u64) == Some(0)
            && v.pointer("/policy/policyUnreadable").is_none()
            && v.get("safeMode").is_some(),
        "Could not verify Claude hook isolation"
    );
    Ok(())
}
fn validate_settings(v: &Value, model: Option<(&str, Option<&str>)>) -> Result<()> {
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
fn validate_native_settings(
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
fn validate_mcp(v: &Value) -> Result<bool> {
    let servers = v
        .get("mcpServers")
        .and_then(Value::as_array)
        .context("Claude MCP status is unavailable")?;
    ensure!(servers.len() <= 1, "External Claude MCP tools are enabled");
    if servers.is_empty() {
        return Ok(false);
    }
    let s = &servers[0];
    ensure!(
        text(s, "name")? == "sitta" && text(s, "source")? == "sdk",
        "External Claude MCP tools are enabled"
    );
    if text(s, "status")? != "connected" {
        return Ok(false);
    }
    let names = s
        .get("tools")
        .and_then(Value::as_array)
        .context("The Claude file tool list is unavailable")?;
    ensure!(
        names.len() == 2
            && names.iter().all(|v| v
                .get("name")
                .and_then(Value::as_str)
                .is_some_and(files::known))
            && names[0].get("name") != names[1].get("name"),
        "The Claude file tool configuration does not match"
    );
    Ok(true)
}
fn merge_quota(
    store: &mut Store,
    account: &str,
    quota: ClaudeQuota,
    full_metadata: bool,
) -> Result<ClaudeQuota> {
    let at = now()?;
    store.merge_provider_snapshot("anthropic", account, |old| {
        let credits_enabled = quota.credits_enabled;
        let mut merged = quota.merge(old, at);
        if full_metadata {
            // A fresh unknown setting revokes previous opt-in evidence.
            // Only sparse rate events may retain the previous setting.
            merged.credits_enabled = credits_enabled;
        }
        Ok(merged)
    })
}
fn save_quota_snapshot(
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
fn observe_quota(store: &mut Store, account: &str, value: &Value, at: i64) -> Result<ClaudeQuota> {
    save_quota_snapshot(
        store,
        account,
        protocol::quota(account, value, at),
        true,
        value
            .get("subscription_type")
            .and_then(Value::as_str)
            .filter(|plan| !plan.is_empty() && *plan != "unknown")
            .map(str::to_owned),
        || protocol::display_quota(value, at, &[]),
    )
}
fn observe_rate_event(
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
struct FastAvailability {
    ready: bool,
    reason: Option<String>,
}
impl FastAvailability {
    fn from_init(init: &Value) -> Self {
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
fn probe_fast_model(
    executable: &Path,
    workspace: &Path,
    account: &str,
    model: &str,
    effort: Option<&str>,
    profile: Option<&Path>,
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
        validate_hooks(&wire.call("get_hooks_listing", json!({}), wire::metadata)?)?;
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
    executable: PathBuf,
    profile: Option<PathBuf>,
    pub account: String,
    pub plan: String,
    pub models: Vec<ClaudeModel>,
    pub model_catalog: crate::providers::ModelCatalogDiagnostics,
    pub quota: ClaudeQuota,
    fast_models: BTreeMap<String, FastAvailability>,
    pub allow_credits: bool,
}
impl ClaudeDiscovery {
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
            wire.call(
                "initialize",
                json!({"sdkMcpServers":[],"hooks":{}}),
                wire::metadata,
            ),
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
        let hooks = check.require(
            "hook isolation",
            wire.call("get_hooks_listing", json!({}), wire::metadata),
        )?;
        check.require("hook isolation", validate_hooks(&hooks))?;
        let settings = check.require(
            "billing and settings isolation",
            wire.call("get_settings", json!({}), wire::metadata),
        )?;
        check.require(
            "billing and settings isolation",
            validate_fast_settings(&settings, None, allow_credits),
        )?;
        let rules = check.require(
            "per-tool approval rules",
            wire.call("list_permission_rules", json!({}), wire::metadata),
        )?;
        check.require(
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
        )?;
        check.require(
            "host tool approval mode",
            if init.get("current_permission_mode").and_then(Value::as_str) == Some("default") {
                Ok(())
            } else {
                Err(anyhow::anyhow!("wrong permission mode"))
            },
        )?;
        let mcp = check.require(
            "external tool isolation",
            wire.call("mcp_status", json!({}), wire::metadata),
        )?;
        check.require("external tool isolation", validate_mcp(&mcp))?;
        let skills = check.require(
            "inherited skill catalog",
            wire.call("get_skills_dialog", json!({}), wire::metadata),
        )?;
        check.require(
            "inherited skill catalog",
            if skills.get("skills").and_then(Value::as_array).is_some() {
                Ok(())
            } else {
                Err(anyhow::anyhow!("Claude skill metadata is unavailable"))
            },
        )?;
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
            if usage.get("rate_limits_available").and_then(Value::as_bool) == Some(true) {
                Ok(())
            } else {
                Err(anyhow::anyhow!("subscription limits unavailable"))
            },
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
        check.require("metadata process termination", _guard.stop())?;
        drop(wire);
        let mut fast_models = BTreeMap::new();
        for model in models.iter().filter(|m| m.supports_fast) {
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
                        &model.model,
                        model.efforts.first().map(String::as_str),
                        profile,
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
            cli_version: check.version.clone(),
            fast_models,
            allow_credits,
            executable: executable.into(),
            profile: profile.map(Path::to_path_buf),
            account,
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
        Ok(discovery)
    }
}
pub struct ClaudeAttempt {
    running: Option<RunningProcess>,
    wire: Wire,
    state: ClaudeState,
    assignment: Assignment,
    policy: Policy,
    effort: Option<String>,
    events: VecDeque<ClaudeEvent>,
    interrupt_id: Option<String>,
    pending_tools: BTreeMap<String, (String, Value)>,
    last_result: Option<String>,
    seen_requests: VecDeque<String>,
    display: display::DisplayState,
    native: native::NativeState,
    _runtime: Option<tempfile::TempDir>,
    usage_baseline: Vec<Usage>,
}
impl ClaudeAttempt {
    pub fn saved(store: &Store, id: i64) -> Result<Option<ClaudeState>> {
        store.provider_state(id)
    }
    pub fn state(&self) -> &ClaudeState {
        &self.state
    }
    /// Legacy Sitta-owned file tools. New hosts should use `connect_native` and
    /// implement native approval and termination confirmation.
    #[deprecated(note = "use connect_native with native approvals and cleanup evidence")]
    pub fn connect(store: &mut Store, id: i64, d: &ClaudeDiscovery) -> Result<Self> {
        Self::connect_mode(store, id, d, false)
    }
    /// Native development tools; every tool requires a host permission reply.
    pub fn connect_native(store: &mut Store, id: i64, d: &ClaudeDiscovery) -> Result<Self> {
        Self::connect_mode(store, id, d, true)
    }
    fn connect_mode(store: &mut Store, id: i64, d: &ClaudeDiscovery, native: bool) -> Result<Self> {
        let attempt = store.attempt(id)?;
        let previous = if native {
            session::previous(store, &attempt, &d.cli_version)?
        } else {
            None
        };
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
        if native {
            native::configure(&mut spec)?;
        }
        let runtime = if native && !a.writes_workspace {
            Some(inheritance::read_only(&mut spec)?)
        } else {
            None
        };
        let session_persisted = native && a.writes_workspace;
        if session_persisted {
            spec.args.retain(|arg| arg != "--no-session-persistence");
        }
        if previous.is_some() {
            let flag = spec
                .args
                .iter_mut()
                .find(|arg| *arg == "--session-id")
                .unwrap();
            *flag = "--resume".into();
        }
        let mut running = RunningProcess::spawn(store, id, spec)?;
        let wire = Wire::new(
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
                native_tools: native,
                settled_turn: None,
                deferred_turns: Vec::new(),
                session_persisted,
                conversation_usage: Vec::new(),
            },
            assignment: attempt.assignment,
            policy,
            effort,
            events: VecDeque::new(),
            interrupt_id: None,
            pending_tools: BTreeMap::new(),
            last_result: None,
            seen_requests: VecDeque::new(),
            display: display::DisplayState::default(),
            native: native::NativeState::default(),
            _runtime: runtime,
            usage_baseline: previous.map(|s| s.conversation_usage).unwrap_or_default(),
        };
        store.save_provider_state(id, &this.state)?;
        this.refresh(store)?;
        let deadline = Instant::now() + RPC_WAIT;
        loop {
            let m = this.rpc(store, "mcp_status", json!({}))?;
            if if native {
                native::validate_mcp(&m)?
            } else {
                validate_mcp(&m)?
            } {
                break;
            }
            ensure!(
                Instant::now() < deadline,
                "The Claude file tool connection is incomplete"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        this.state.isolation_verified = true;
        store.save_provider_state(id, &this.state)?;
        Ok(this)
    }
    fn rpc(&mut self, store: &mut Store, name: &str, data: Value) -> Result<Value> {
        let result = self.rpc_inner(store, name, data);
        if result.is_err() {
            self.state.protocol_failed = true;
            store.save_provider_state(self.state.attempt_id, &self.state)?;
        }
        result
    }
    fn rpc_inner(&mut self, store: &mut Store, name: &str, data: Value) -> Result<Value> {
        let id = self.wire.request(name, data)?;
        let deadline = Instant::now() + RPC_WAIT;
        loop {
            let v = self
                .wire
                .next(deadline.saturating_duration_since(Instant::now()))?
                .context("Timed out waiting for Claude")?;
            if wire::response_id(&v) == Some(id.as_str()) {
                return wire::response(v);
            }
            self.handle(store, v)?;
            ensure!(Instant::now() < deadline, "Timed out waiting for Claude");
        }
    }
    fn refresh(&mut self, store: &mut Store) -> Result<()> {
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
    fn refresh_observation(&mut self, store: &mut Store) -> Result<()> {
        let params = json!({"sdkMcpServers":if self.state.native_tools { vec![] } else { vec!["sitta"] },"hooks":{}});
        let init = self.rpc(store, "initialize", params)?;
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
            ensure!(
                self.policy.allows_credits(
                    crate::providers::Provider::Claude,
                    &self.assignment.model.account
                ) && fast_ready(&init)
                    && protocol::models(&init)?
                        .iter()
                        .any(|m| m.model == self.assignment.model.model && m.supports_fast),
                "Could not verify Claude Fast availability"
            );
        }
        if !self.state.native_tools {
            validate_hooks(&self.rpc(store, "get_hooks_listing", json!({}))?)?;
        }
        let settings = self.rpc(store, "get_settings", json!({}))?;
        let selected = Some((&*self.assignment.model.model, self.effort.as_deref()));
        let fast = self
            .assignment
            .selection
            .as_ref()
            .is_some_and(|s| s.preferences.speed == Speed::Fast);
        if self.state.native_tools {
            validate_native_settings(&settings, selected, fast)?;
        } else {
            validate_fast_settings(&settings, selected, fast)?;
        }
        self.refresh_quota_observation(store)
    }
    fn refresh_quota_observation(&mut self, store: &mut Store) -> Result<()> {
        let value = self.rpc(store, "get_usage", json!({"skip_behaviors":true}))?;
        self.state.quota = observe_quota(store, &self.state.account, &value, now()?)?;
        store.save_provider_state(self.state.attempt_id, &self.state)?;
        Ok(())
    }
    pub fn start_turn(&mut self, store: &mut Store, input: &str) -> Result<String> {
        ensure!(
            !input.trim().is_empty()
                && !self.state.protocol_failed
                && self.state.isolation_verified
                && self.state.turn_status != Some(TurnStatus::Running)
                && self.pending_tools.is_empty(),
            "Could not start the Claude turn"
        );
        ensure!(
            !self.state.native_tools
                || self.state.turns_started == 0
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
        self.state.queue_cleared = false;
        self.state.settled_turn = None;
        let message = json!({"type":"user","uuid":id,"session_id":self.state.session_id,"parent_tool_use_id":null,"client_composed":true,"message":{"role":"user","content":[{"type":"text","text":input}]}});
        let mut sent = false;
        let result = store.activate_provider_action(
            self.state.attempt_id,
            &self.state,
            &self.policy,
            &self.state.quota.observations,
            self.state.native_tools,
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
        Ok(id)
    }
    fn emit(&mut self, e: ClaudeEvent) -> Result<()> {
        ensure!(
            self.events.len() < 64,
            "Consume the pending Claude event first"
        );
        self.events.push_back(e);
        Ok(())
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
        let wait = if draining && !self.wire.has_partial_frame() {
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
            let value = match self
                .wire
                .next(deadline.saturating_duration_since(Instant::now()))
            {
                Ok(Some(value)) => value,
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

    fn handle(&mut self, store: &mut Store, value: Value) -> Result<()> {
        match text(&value, "type")? {
            "control_request" => return self.control_request(store, value),
            "control_response" => {
                if wire::response_id(&value)
                    .is_some_and(|id| self.native.stop_requests.contains_key(id))
                {
                    let id = wire::response_id(&value).unwrap().to_owned();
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
                self.emit(ClaudeEvent::Quota(self.state.quota.clone()))?;
                if self.state.turn_status == Some(TurnStatus::Running)
                    && !(self.state.native_tools
                        && self.state.quota.refresh_required(
                            &self.assignment,
                            &self.policy,
                            now()?,
                        ))
                {
                    if let Err(error) =
                        self.state
                            .quota
                            .authorize(&self.assignment, &self.policy, now()?)
                    {
                        store.record_quota_stop(self.state.attempt_id, &error)?;
                        self.interrupt(store, Outcome::Fallback)?;
                    }
                }
            }
            "system" => self.system(store, &value)?,
            "assistant" => {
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
                    let unauthorized = observed.applied == Some(Speed::Fast)
                        && !self.policy.allows_credits(
                            crate::providers::Provider::Claude,
                            &self.assignment.model.account,
                        );
                    store.record_speed_observation(self.state.attempt_id, observed)?;
                    if unauthorized {
                        self.interrupt(store, Outcome::Fallback)?;
                    }
                }
            }
            "result" => self.result(store, &value)?,
            "stream_event" => {
                self.check_session(&value)?;
                if self.state.native_tools && self.child_parent(&value)?.is_some() {
                    return Ok(());
                }
                self.stream_display(&value)?;
                if let Some(t) = value.pointer("/event/delta/text").and_then(Value::as_str) {
                    self.emit(ClaudeEvent::Message { text: t.into() })?;
                }
                // Display deltas carry no durable provider state.
                return Ok(());
            }
            "user" => {
                self.check_session(&value)?;
                if self.state.native_tools {
                    self.native_result(store, &value)?;
                }
            }
            "control_cancel_request" => {
                if self.state.native_tools {
                    self.cancel_permission(&value)?;
                }
                return Ok(());
            }
            "keep_alive" => return Ok(()),
            "tool_progress" if self.state.native_tools => return self.native_progress(&value),
            "tool_use_summary" if self.state.native_tools => {
                self.check_session(&value)?;
                self.child_parent(&value)?;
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
                text(&value, "state")?;
                return Ok(());
            }
            name => anyhow::bail!("Unverified Claude event: {name}"),
        }
        store.save_provider_state(self.state.attempt_id, &self.state)
    }
    fn check_session(&self, v: &Value) -> Result<()> {
        ensure!(
            v.get("session_id").and_then(Value::as_str) == Some(&self.state.session_id),
            "The Claude event belongs to another session"
        );
        Ok(())
    }
    fn system(&mut self, store: &mut Store, v: &Value) -> Result<()> {
        self.check_session(v)?;
        match text(v, "subtype")? {
            "init" => {
                ensure!(
                    text(v, "model")? == self.assignment.model.model
                        && (self.state.native_tools || text(v, "permissionMode")? == "dontAsk")
                        && text(v, "apiKeySource")? == "none",
                    "The Claude model, permissions or authentication path changed"
                );
                let names = v
                    .get("tools")
                    .and_then(Value::as_array)
                    .context("The Claude tool list is unavailable")?;
                if !self.state.native_tools {
                    ensure!(
                        names.len() == 2
                            && names.iter().all(|n| matches!(
                                n.as_str(),
                                Some(
                                    "mcp__sitta__sitta_read_file" | "mcp__sitta__sitta_write_file"
                                )
                            )),
                        "Claude native or external tools are enabled"
                    );
                }
                ensure!(
                    self.state.native_tools
                        || v.get("plugins")
                            .and_then(Value::as_array)
                            .is_some_and(Vec::is_empty),
                    "Claude plugins are enabled"
                );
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
            "hook_started" | "hook_progress" | "hook_response" | "informational"
                if self.state.native_tools => {}
            "permission_denied" if self.state.native_tools => self.native_denied(v)?,
            "task_started" | "task_updated" | "task_progress" | "task_notification"
                if self.state.native_tools =>
            {
                if let Err(error) = self.child_system(store, v) {
                    self.state.external_writers_possible = true;
                    store.save_provider_state(self.state.attempt_id, &self.state)?;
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
                ) && !(self.state.native_tools
                    && v.get("state").and_then(Value::as_str) == Some("running")
                    && self.state.turn_status != Some(TurnStatus::Running)) => {}
            "background_tasks_changed" if self.state.native_tools => {
                self.background_inventory(v)?;
            }
            "background_tasks_changed"
                if v.get("tasks")
                    .and_then(Value::as_array)
                    .is_some_and(Vec::is_empty) => {}
            _ => {
                self.state.external_writers_possible = true;
                store.save_provider_state(self.state.attempt_id, &self.state)?;
                self.interrupt(store, Outcome::Fallback)?;
            }
        }
        Ok(())
    }
    fn assistant(&mut self, store: &mut Store, v: &Value) -> Result<()> {
        if self.state.native_tools {
            return self.native_assistant(store, v);
        }
        let blocks = v
            .pointer("/message/content")
            .and_then(Value::as_array)
            .context("The Claude response has no content")?;
        // Unsafe activity is evidence even when its session/turn is stale.
        for b in blocks {
            if b.get("type").and_then(Value::as_str) == Some("tool_use") {
                let name = text(b, "name")?;
                if !matches!(
                    name,
                    "mcp__sitta__sitta_read_file" | "mcp__sitta__sitta_write_file"
                ) || !v.get("parent_tool_use_id").is_none_or(Value::is_null)
                {
                    self.state.external_writers_possible = true;
                    store.save_provider_state(self.state.attempt_id, &self.state)?;
                    self.interrupt(store, Outcome::Fallback)?;
                    return Ok(());
                }
            }
        }
        self.check_session(v)?;
        ensure!(
            self.state.turn_status == Some(TurnStatus::Running),
            "A Claude response arrived without an active turn"
        );
        if let Some(model) = v.pointer("/message/model").and_then(Value::as_str) {
            ensure!(
                model == self.assignment.model.model,
                "Claude responded with a different model"
            );
        }
        self.completed_display(v)?;
        for b in blocks {
            if b.get("type").and_then(Value::as_str) == Some("tool_use") {
                ensure!(
                    self.pending_tools.len() < 64,
                    "The Claude tool queue is too large"
                );
                let id = text(b, "id")?.to_owned();
                let pair = (
                    text(b, "name")?
                        .trim_start_matches("mcp__sitta__")
                        .to_owned(),
                    b.get("input")
                        .context("Claude tool arguments are missing")?
                        .clone(),
                );
                ensure!(
                    self.pending_tools.insert(id, pair).is_none(),
                    "Duplicate Claude tool request"
                );
            }
        }
        Ok(())
    }
    fn control_request(&mut self, store: &mut Store, v: Value) -> Result<()> {
        let id = text(&v, "request_id")?.to_owned();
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
        if self.state.native_tools
            && r.get("subtype").and_then(Value::as_str) == Some("can_use_tool")
        {
            return self.native_permission(store, &id, r);
        }
        if r.get("subtype").and_then(Value::as_str) == Some("mcp_message")
            && r.get("server_name").and_then(Value::as_str) == Some("sitta")
        {
            ensure!(
                !self.state.native_tools,
                "The file proxy is unavailable in a native Claude session"
            );
            let msg = r
                .get("message")
                .context("The Claude MCP message is missing")?;
            if msg.get("method").and_then(Value::as_str) != Some("tools/call") {
                return wire::metadata(&mut self.wire, v);
            }
            ensure!(
                self.state.turn_status == Some(TurnStatus::Running)
                    && self.state.isolation_verified
                    && !self.state.protocol_failed,
                "Could not execute the Claude file request"
            );
            let name = text(
                msg.get("params")
                    .context("Claude tool arguments are missing")?,
                "name",
            )?;
            let args = msg
                .pointer("/params/arguments")
                .context("Claude tool arguments are missing")?;
            let key = self
                .pending_tools
                .iter()
                .find(|(_, p)| p.0 == name && p.1 == *args)
                .map(|(k, _)| k.clone())
                .context("The Claude response does not match the file request")?;
            self.pending_tools.remove(&key);
            if let Err(error) = self
                .state
                .quota
                .authorize(&self.assignment, &self.policy, now()?)
            {
                store.record_quota_stop(self.state.attempt_id, &error)?;
                // The model cannot repair missing authorization with file tools.
                // Persist stop before replying: another model round or late tool
                // must not treat this as an ordinary recoverable file error.
                self.interrupt(store, Outcome::Fallback)?;
                self.emit(ClaudeEvent::Quota(self.state.quota.clone()))?;
                return wire::mcp_reply(
                    &mut self.wire,
                    &v,
                    json!({"content":[{"type":"text","text":format!("Execution stopped because the policy needs checking again: {error}")}],"isError":true}),
                );
            }
            let result = (|| -> Result<Value> {
                ensure!(files::known(name), "Unknown Claude file tool");
                let path = text(args, "path")?;
                let changed = (name == "sitta_write_file").then_some(path);
                let output =
                    store.provider_file_tool(self.state.attempt_id, changed, |workspace| {
                        files::run(workspace, name, args)
                    })?;
                if changed.is_some() {
                    self.emit(ClaudeEvent::FileChange {
                        paths: vec![path.into()],
                    })?;
                }
                Ok(output)
            })();
            let ok = result.is_ok();
            let output = match result {
                Ok(v) => serde_json::to_string(&v)?,
                Err(e) => format!("File request rejected: {e}"),
            };
            return wire::mcp_reply(
                &mut self.wire,
                &v,
                json!({"content":[{"type":"text","text":output}],"isError":!ok}),
            );
        }
        self.wire.deny(&id)?;
        self.state.external_writers_possible = true;
        store.save_provider_state(self.state.attempt_id, &self.state)?;
        self.emit(ClaudeEvent::RequestDenied {
            method: text(r, "subtype")?.into(),
        })?;
        self.interrupt(store, Outcome::Fallback)
    }
    fn result(&mut self, store: &mut Store, v: &Value) -> Result<()> {
        self.check_session(v)?;
        let result_id = text(v, "uuid")?;
        if self.last_result.as_deref() == Some(result_id) {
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
        if self.state.native_tools {
            self.retire_permissions()?;
        }
        let failed = v
            .get("is_error")
            .and_then(Value::as_bool)
            .context("The Claude exit status is missing")?;
        let totals = protocol::usage(&self.state.session_id, v)?;
        let mut usages = Vec::new();
        for total in &totals {
            if failed && total.input_tokens == Some(0) && total.output_tokens == Some(0) {
                continue;
            }
            let usage = session::usage_since(total, &self.usage_baseline)?;
            let seq = store.attempt(self.state.attempt_id)?.last_seq + 1;
            store.record_usage(self.state.attempt_id, seq, usage.clone())?;
            self.emit(ClaudeEvent::Usage(usage.clone()))?;
            usages.push(usage);
        }
        ensure!(
            self.state.native_tools
                || usages
                    .iter()
                    .all(|u| u.model == self.assignment.model.model),
            "Claude reported usage for an unassigned model"
        );
        if !usages.is_empty() && !failed {
            self.state.conversation_usage = totals;
            self.state.usage = usages;
            self.state.usage_turn_id = self.state.turn_id.clone();
        }
        let stop = store.attempt(self.state.attempt_id)?.stop_requested;
        self.state.turn_status = Some(if stop.is_some() {
            TurnStatus::Interrupted
        } else if failed {
            TurnStatus::Failed
        } else {
            TurnStatus::Completed
        });
        if failed || self.state.usage_turn_id != self.state.turn_id {
            self.state.usage_turn_id = None;
        }
        if !failed && stop.is_none() {
            if let Some(text) = v.get("result").and_then(Value::as_str) {
                ensure!(
                    text.len() <= 64 * 1024,
                    "Claude final answer exceeds size limit"
                );
                self.emit(ClaudeEvent::FinalAnswer { text: text.into() })?;
            }
        }
        // Interrupted in-flight tool proposals never execute after the terminal result.
        self.pending_tools.clear();
        self.emit(ClaudeEvent::Turn {
            id: self
                .state
                .turn_id
                .clone()
                .context("The Claude turn number is missing")?,
            status: self.state.turn_status.unwrap(),
        })?;
        Ok(())
    }
    fn check_receipt(&mut self, v: &Value) -> Result<()> {
        validate_receipt(v)?;
        self.state.queue_cleared = true;
        if self.state.turn_status == Some(TurnStatus::Running)
            && v["cancelled"]
                .as_array()
                .unwrap()
                .iter()
                .any(|id| id.as_str() == self.state.turn_id.as_deref())
        {
            self.state.turn_status = Some(TurnStatus::Interrupted);
            self.state.usage_turn_id = None;
            self.pending_tools.clear();
            self.retire_permissions()?;
            self.emit(ClaudeEvent::Turn {
                id: self.state.turn_id.clone().unwrap(),
                status: TurnStatus::Interrupted,
            })?;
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
        ensure!(
            self.running.is_some() && self.state.turn_status != Some(TurnStatus::Running),
            "Wait for the Claude turn to end before closing the connection"
        );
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
        let mut provider = ProviderStop {
            scope: crate::StopScope::AllWriters,
            attempt_id: Some(self.state.attempt_id),
            provider_finished: (self.state.turns_started == 0 || self.state.turn_status.is_some())
                && self.state.queue_cleared
                && !self.state.protocol_failed,
            external_writers_stopped: self.state.isolation_verified
                && !self.state.external_writers_possible
                && (!self.state.native_tools
                    || self.state.turns_started == 0
                    || self.state.settled_turn == self.state.turn_id)
                && self.state.deferred_turns.is_empty(),
            detail: "Confirmed Claude tool permissions, turn completion, queue cancellation, write termination and output completion"
                .into(),
        };
        if self.state.native_tools {
            provider.scope = StopScope::OwnedProcesses;
            provider.provider_finished &= provider.external_writers_stopped;
            provider.external_writers_stopped = false;
            provider.detail = "Provider terminal state, pending tools and queues checked; Sitta-owned processes are cleaned by the supervisor. External service and application effects are outside this receipt.".into();
        }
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
        self.running
            .take()
            .context("The Claude process is missing")?
            .finish(store, provider)
    }
    pub fn abort(&mut self, store: &mut Store, outcome: Outcome) -> Result<StopEvidence> {
        self.state.protocol_failed = true;
        store.save_provider_state(self.state.attempt_id, &self.state)?;
        self.running
            .as_mut()
            .context("The Claude process is missing")?
            .stop(store, outcome, ProviderStop::default())
    }
}
#[cfg(test)]
mod tests;

/// Instructions for the native tools enabled by this adapter.
pub(crate) fn tool_instructions() -> &'static str {
    "Use the platform's native tools, skills, plugins, MCP servers and delegation when useful for the assigned role. Follow the platform's permission policy and the user's instructions. Keep the selected main model, effort and speed; the platform manages internal helper models. Read-only roles must not modify files. Record actual checks in your evidence; use a Check action for a separate host-supervised check when useful. Helper findings do not count as another team role's contribution."
}
