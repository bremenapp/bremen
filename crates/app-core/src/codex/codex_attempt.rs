//! One Codex app-server execution, from discovery and spawn to confirmed stop.
//! A new or resumed thread gets developer instructions that keep the
//! configured ones first, then the task rules and the `request_permissions`
//! guidance of the role's permission profile. A turn Codex rejects as
//! overloaded before any item of its own is sent again on the same thread
//! after a bounded wait, which Stop, quit or new input ends. While Codex
//! retries a failed response stream itself, the attempt reports it until the
//! turn produces anything or ends.
use super::compatibility;
use super::isolation;
use super::native;
use super::native::CodexApproval;
use super::protocol;
use super::protocol::{CodexEvent, CodexModel, CodexQuota, CodexState, TurnStatus};
use super::runtime;
use super::wire;
use super::wire::{rpc_wait, Wire};
use crate::providers::compatibility::Check;
use crate::providers::{ChangedConnection, Client, Provider};
use crate::supervisor::{ProcessCommand, ProviderStop, RunningProcess};
use crate::{
    AgentTool, AgentToolStatus, Assignment, Attempt, Effort, EffortSupport, ModelCapabilities,
    ModelId, NativePlan, Outcome, Policy, Speed, StopEvidence, StopScope, Store, UnavailableSpeed,
};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Child;
use std::time::{Duration, Instant};

/// Reads subscription metadata without verifying execution capabilities.
pub(crate) fn read_usage(
    store: &mut Store,
    executable: &Path,
    workspace: &Path,
    profile: Option<&Path>,
    expected_account: &str,
) -> Result<Option<String>> {
    let mut spec = command(executable, true)?;
    apply_profile(&mut spec, profile);
    let (guard, wire) = metadata_wire(crate::providers::metadata_probe::spawn_piped(
        spec, workspace,
    )?);
    let mut wire = wire?;
    initialize(&mut wire)?;
    let value = wire.call(
        "account/read",
        json!({"refreshToken":false}),
        metadata_event,
    )?;
    let (account, plan) = protocol::account(&value)?;
    ensure!(
        account == expected_account,
        crate::providers::compatibility::AccountChanged(Provider::Codex)
    );
    let usage = wire.call("account/rateLimits/read", json!({}), metadata_event)?;
    // Screen read failures preserve the entire last snapshot, including display-only windows.
    protocol::quota(&account, &usage, now()?)?;
    guard.stop()?;
    read_quota_snapshot(store, &account, &usage, Some(&plan))?;
    Ok(crate::providers::account_email(&value))
}

pub(crate) const CLI_VERSIONS: &[&str] = &[env!("CODEX_CLI_VERSION")];
// A best-effort desktop hint, not a visibility or access-control guarantee.
pub(super) const HIDDEN_THREAD_SOURCE: &str = "chatgpt_hidden";
pub(super) const DISABLED: &[&str] = &[
    "apps",
    "plugins",
    "hooks",
    "multi_agent",
    "multi_agent_v2",
    "browser_use",
    "browser_use_external",
    "computer_use",
    "image_generation",
    "memories",
    "shell_snapshot",
    "shell_snapshot_v2",
    "skill_search",
    "skill_mcp_dependency_install",
    "shell_tool",
    "unified_exec",
    "code_mode",
    "code_mode_only",
    "daemon_auto_start",
];

/// Run role commands without a login shell. Its startup files put the system
/// folders ahead of Bremen's `git` on the PATH (`git_protection`).
pub(super) const NO_LOGIN_SHELL: &str = "allow_login_shell=false";

pub(super) use crate::store::now;

/// A metadata probe disables delegation, notifications, web search and every
/// optional feature so a connection check observes only the CLI's own metadata
/// without starting a thread or model turn. An execution keeps the selected
/// profile's tools and authorization and disables only screen tools.
pub(super) fn command(executable: &Path, probe: bool) -> Result<ProcessCommand> {
    ensure!(
        executable.is_absolute(),
        "Codex executable must be an absolute path"
    );
    let mut spec = crate::providers::launcher::command(executable)?;
    spec.args = ["app-server", "--listen", "stdio://"]
        .map(Into::into)
        .to_vec();
    for value in [
        "forced_login_method=\"chatgpt\"",
        "model_provider=\"openai\"",
    ] {
        spec.args.extend(["-c".into(), value.into()]);
    }
    if probe {
        for value in [
            "notify=[]",
            "agents.enabled=false",
            "web_search=\"disabled\"",
        ] {
            spec.args.extend(["-c".into(), value.into()]);
        }
        for feature in DISABLED {
            spec.args.extend(["--disable".into(), (*feature).into()]);
        }
    } else {
        for feature in ["browser_use", "browser_use_external", "computer_use"] {
            spec.args.extend(["--disable".into(), feature.into()]);
        }
    }
    spec.env_remove = [
        "OPENAI_API_KEY",
        "CODEX_API_KEY",
        "CODEX_ACCESS_TOKEN",
        "OPENAI_BASE_URL",
    ]
    .map(Into::into)
    .to_vec();
    Ok(spec)
}

/// The CLI's own subscription sign-in for this profile, with the same environment
/// as every other Codex run.
pub(crate) fn sign_in_command(executable: &Path, profile: Option<&Path>) -> Result<ProcessCommand> {
    let mut spec = command(executable, false)?;
    spec.args = ["login", "-c", "forced_login_method=\"chatgpt\""]
        .map(Into::into)
        .to_vec();
    apply_profile(&mut spec, profile);
    Ok(spec)
}

pub(super) fn apply_profile(spec: &mut ProcessCommand, profile: Option<&Path>) {
    if let Some(profile) = profile {
        spec.env
            .insert("CODEX_HOME".into(), profile.as_os_str().into());
        spec.args
            .extend(["-c".into(), "cli_auth_credentials_store=\"file\"".into()]);
    }
}

/// Takes ownership of a metadata CLI and opens its JSON-RPC stream.
pub(super) fn metadata_wire(mut child: Child) -> (MetadataProcess, Result<Wire>) {
    let wire = (|| {
        Wire::try_new(
            child.stdin.take().context("missing Codex stdin")?,
            child.stdout.take().context("missing Codex stdout")?,
            child.stderr.take().context("missing Codex stderr")?,
        )
    })();
    (MetadataProcess::new(child), wire)
}
pub(super) fn initialize(wire: &mut Wire) -> Result<Value> {
    let initialized = wire
        .call(
            "initialize",
            json!({"clientInfo":{"name":"desktop_app", "version":env!("CARGO_PKG_VERSION")},
        "capabilities":{"experimentalApi":true}}),
            metadata_event,
        )
        .map_err(crate::provider_io::session_start)?;
    wire.send(&json!({"method":"initialized"}))?;
    Ok(initialized)
}
pub(super) fn metadata_event(wire: &mut Wire, value: Value) -> Result<()> {
    wire.deny_request(&value)?;
    ensure!(
        value.get("method").is_some(),
        "unexpected Codex metadata response"
    );
    Ok(())
}

/// Metadata connections never start a provider thread or model turn. Their owned
/// child is killed on every exit path, with its unreaped PID as ownership anchor.
pub(super) use crate::providers::metadata_probe::MetadataProcess;

pub(super) fn read_quota_snapshot(
    store: &mut Store,
    account: &str,
    value: &Value,
    account_plan: Option<&str>,
) -> Result<CodexQuota> {
    let at = now()?;
    match protocol::quota(account, value, at) {
        Ok(mut quota) => {
            store.observe_quota_metadata(&quota.observations)?;
            // Resolve this read's metadata before merging historical evidence.
            // A sparse quota reply must not hide a freshly changed account plan.
            if quota.plan.is_none() {
                quota.plan = account_plan
                    .filter(|plan| !plan.is_empty() && *plan != "unknown")
                    .map(str::to_owned);
            }
            let plan = quota.plan.clone();
            let reported: Vec<_> = quota
                .observations
                .iter()
                .map(|o| o.bucket.clone())
                .collect();
            store.merge_provider_snapshot("openai", account, |old| {
                let mut merged = quota.merge(old, at);
                // Display history survives independently. Only a provider's
                // explicit exhaustion can retain missing admission evidence.
                merged.observations.retain(|o| {
                    reported.contains(&o.bucket)
                        || (o.used_percent == 100.0
                            && merged.exhausted_products.contains(&o.bucket.product))
                });
                // This is a full read; unknown current metadata must not retain
                // a historical plan. Sparse rate events retain it separately.
                merged.plan = plan;
                Ok(merged)
            })
        }
        Err(error) => {
            let windows = protocol::display_quota(account, value, at);
            if !windows.is_empty() {
                store.merge_provider_snapshot("openai", account, |old: Option<CodexQuota>| {
                    let mut snapshot = old.unwrap_or_default();
                    snapshot.update_display(windows);
                    snapshot.plan = account_plan
                        .filter(|plan| !plan.is_empty() && *plan != "unknown")
                        .map(str::to_owned);
                    Ok(snapshot)
                })?;
            }
            Err(error)
        }
    }
}

pub(super) fn update_quota_snapshot(
    store: &mut Store,
    account: &str,
    value: &Value,
) -> Result<CodexQuota> {
    let at = now()?;
    let mut parse_error = None;
    let snapshot =
        store.merge_provider_snapshot("openai", account, |old: Option<CodexQuota>| {
            let mut snapshot = old.context("Codex account quota snapshot is missing")?;
            if let Err(error) = snapshot.update_bucket(account, value, at) {
                snapshot.update_display(protocol::display_bucket(value, at));
                parse_error = Some(error);
            }
            Ok(snapshot)
        })?;
    match parse_error {
        Some(error) => Err(error),
        None => Ok(snapshot),
    }
}

#[derive(Clone, Debug)]
pub struct CodexDiscovery {
    disabled_hooks: Vec<String>,
    disabled_servers: Vec<String>,
    pub(crate) cli_version: String,
    pub(crate) rehearsal: Option<crate::providers::Rehearsal>,
    /// Optional checks this connection could not confirm; see `CliCompatibility`.
    pub(crate) unverified: Vec<String>,
    /// New threads carry the hidden desktop source only when the schema declares it.
    pub(crate) source_tag_supported: bool,
    pub(crate) role_tools: bool,
    pub(crate) turns_list: bool,
    pub(crate) thread_revert: bool,
    pub(super) executable: PathBuf,
    pub(super) codex_home: runtime::Home,
    pub(super) profile: Option<PathBuf>,
    pub account: String,
    pub account_email: Option<String>,
    pub plan: String,
    pub models: Vec<CodexModel>,
    pub model_catalog: crate::providers::ModelCatalogDiagnostics,
    pub quota: CodexQuota,
}
pub(super) fn included_speed(
    speed: Speed,
    plan: &str,
    ordinary_usage_allowed: Option<bool>,
) -> bool {
    speed == Speed::Standard
        || (ordinary_usage_allowed == Some(true)
            && (matches!(plan, "pro" | "prolite" | "promax")
                || (speed == Speed::Fast
                    && matches!(plan, "plus" | "team" | "business" | "enterprise"))))
}

// Codex merges an empty table with user settings. Disable each discovered
// server by name in this process, then verify the effective configuration.
fn disabled_entries(config: &Value, path: &str) -> Result<Vec<String>> {
    let mut disabled = Vec::new();
    if let Some(entries) = config.pointer(path).and_then(Value::as_object) {
        for name in entries.keys() {
            ensure!(
                !name.chars().any(char::is_control),
                "Invalid external tool name"
            );
            if path == "/hooks/state" && name.starts_with("/<session-flags>/") {
                continue;
            }
            disabled.push(format!(
                "{}={{enabled=false}}",
                serde_json::to_string(name)?
            ));
        }
    }
    Ok(disabled)
}

const EXTERNAL_FEATURES: &[&str] = &[
    "apps",
    "plugins",
    "skill_mcp_dependency_install",
    "shell_snapshot",
    "shell_snapshot_v2",
];

impl CodexDiscovery {
    pub(crate) fn read_for_execution(
        store: &mut Store,
        client: &Client,
        workspace: &Path,
    ) -> Result<Self> {
        let executable = &client.executable;
        let profile = client.profile.as_deref();
        let evidence = client
            .connection_evidence
            .as_ref()
            .context("Missing connection evidence")?;
        let mut spec = command(executable, true)?;
        apply_profile(&mut spec, profile);
        let (guard, wire) = metadata_wire(crate::providers::metadata_probe::spawn_piped(
            spec, workspace,
        )?);
        let mut wire = wire?;
        let initialized = initialize(&mut wire)?;
        let (runtime, _) = runtime::identity(&mut wire, &initialized, Some(executable))?;
        if runtime.rehearsal != evidence.identity
            || client.cli_version.as_deref() != Some(&runtime.version)
        {
            guard.stop()?;
            return Err(ChangedConnection.into());
        }
        let check = Check::new(Provider::Codex, &runtime.version);
        let value = wire.call(
            "account/read",
            json!({"refreshToken":false}),
            metadata_event,
        )?;
        let (account, plan) = check.require(
            "subscription account identity and API-key exclusion",
            protocol::account(&value),
        )?;
        ensure!(
            client.account.as_deref() == Some(&account),
            "{}",
            Provider::Codex.changed_account()
        );
        // Account, billing and user configuration can change without a new executable.
        let usage = wire.call("account/rateLimits/read", json!({}), metadata_event)?;
        let quota = check.require(
            "account usage and billing evidence",
            read_quota_snapshot(store, &account, &usage, Some(&plan)),
        )?;
        check.require("allowed subscription billing", quota.check_usage())?;
        let config = wire.call(
            "config/read",
            json!({"includeLayers":false}),
            metadata_event,
        )?;
        check.require(
            "effective settings and feature isolation",
            runtime::settings(&config["config"], true),
        )?;
        let codex_home = check.require("runtime home identity", runtime::home(&initialized))?;
        if !runtime.rehearsal.is_current(&runtime.version) {
            guard.stop()?;
            return Err(ChangedConnection.into());
        }
        guard.stop()?;
        Ok(Self {
            disabled_hooks: disabled_entries(&config["config"], "/hooks/state")?,
            disabled_servers: disabled_entries(&config["config"], "/mcp_servers")?,
            cli_version: runtime.version,
            rehearsal: client.rehearsal.clone(),
            unverified: client
                .compatibility
                .as_ref()
                .context("Missing connection compatibility")?
                .unverified
                .clone(),
            source_tag_supported: evidence.source_tag_supported,
            role_tools: evidence.role_tools,
            turns_list: evidence.turns_list,
            thread_revert: evidence.thread_revert,
            executable: executable.clone(),
            codex_home,
            profile: client.profile.clone(),
            account,
            account_email: crate::providers::account_email(&value),
            plan,
            models: serde_json::from_value(evidence.models.clone())?,
            model_catalog: client
                .model_catalog
                .clone()
                .context("Missing model catalog evidence")?,
            quota,
        })
    }

    #[must_use]
    pub fn capabilities(&self) -> Vec<ModelCapabilities> {
        crate::selection::normalize_capabilities(self.models.iter().map(|model| {
            let mut speeds = vec![Speed::Standard];
            let mut unavailable_speeds = Vec::new();
            for tier in &model.service_tiers {
                let speed = match tier.as_str() {
                    "priority" => Speed::Fast,
                    "ultrafast" => Speed::Ultrafast,
                    _ => continue,
                };
                // Only included usage runs; a credit-billed tier stays unavailable.
                if included_speed(speed, &self.plan, self.quota.ordinary_usage_allowed) {
                    if !speeds.contains(&speed) {
                        speeds.push(speed);
                    }
                } else {
                    unavailable_speeds.push(UnavailableSpeed { value: speed });
                }
            }
            ModelCapabilities {
                default_effort: Some(Effort::Level(model.default_effort.clone())),
                speeds,
                unavailable_speeds,
                unavailable_efforts: Vec::new(),
                model: ModelId {
                    provider: "openai".into(),
                    account: self.account.clone(),
                    product: "codex".into(),
                    model: model.model.clone(),
                },
                effort: EffortSupport::Levels(model.efforts.clone()),
            }
        }))
    }
    #[cfg(any(test, feature = "test-support"))]
    /// Metadata-only discovery using the official client's existing login.
    /// Persists account quota evidence without model calls or login/config changes.
    pub fn read(store: &mut Store, executable: &Path, workspace: &Path) -> Result<Self> {
        Self::read_with_rehearsal(store, executable, workspace, None, None, &mut |_| {})
    }
    pub(crate) fn read_with_rehearsal(
        store: &mut Store,
        executable: &Path,
        workspace: &Path,
        profile: Option<&Path>,
        saved: Option<&crate::providers::Rehearsal>,
        progress: &mut dyn FnMut(crate::providers::ConnectionStage),
    ) -> Result<Self> {
        let mut spec = command(executable, true)?;
        apply_profile(&mut spec, profile);
        let mut check = crate::providers::compatibility::Check::version(
            crate::providers::Provider::Codex,
            spec.clone(),
            workspace,
        )?;
        let schema = compatibility::check(executable, workspace, &check)?;
        let (guard, wire) = metadata_wire(check.require(
            "app-server metadata process",
            crate::providers::metadata_probe::spawn_piped(spec, workspace).map_err(Into::into),
        )?);
        let mut wire = check.require("app-server metadata stream", wire)?;
        let initialized = check.require(
            "app-server initialization with app isolation settings",
            initialize(&mut wire),
        )?;
        let runtime = check.require(
            "code-mode host handshake and runtime identity",
            runtime::check_with_rehearsal(
                &mut wire,
                &initialized,
                workspace,
                Some(executable),
                saved,
            ),
        )?;
        let cli_version = runtime.version;
        let rehearsal = Some(runtime.rehearsal);
        check.require(
            "stable CLI version metadata",
            if cli_version == check.version {
                Ok(())
            } else {
                Err(anyhow::anyhow!("CLI changed"))
            },
        )?;
        let account_value = check.require(
            "subscription account identity",
            wire.call(
                "account/read",
                json!({"refreshToken":false}),
                metadata_event,
            ),
        )?;
        let (account, plan) = check.require(
            "subscription account identity and API-key exclusion",
            protocol::account(&account_value),
        )?;
        let usage = check.require(
            "account usage and billing evidence",
            wire.call("account/rateLimits/read", json!({}), metadata_event),
        )?;
        let quota = check.require(
            "account usage and billing evidence",
            read_quota_snapshot(store, &account, &usage, Some(&plan)),
        )?;
        check.require("allowed subscription billing", quota.check_usage())?;
        progress(crate::providers::ConnectionStage::LoadingModels);
        let mut models = Vec::new();
        let mut model_catalog = crate::providers::Provider::Codex.model_catalog();
        let mut rows_seen = 0usize;
        let mut cursor: Option<String> = None;
        let mut cursors = std::collections::HashSet::new();
        loop {
            let page = check.require(
                "model catalog",
                wire.call(
                    "model/list",
                    json!({"cursor":cursor, "limit":100}),
                    metadata_event,
                ),
            )?;
            let (page_models, page_report) =
                check.require("model catalog", protocol::models(&page))?;
            rows_seen += page["data"].as_array().map_or(0, Vec::len);
            model_catalog.observed = true;
            for entry in page_report.excluded {
                model_catalog.exclude(entry.model.as_deref(), entry.reason);
            }
            check.record_catalog(&model_catalog);
            models.extend(page_models);
            check.require(
                "model catalog size",
                if rows_seen <= 10_000 {
                    Ok(())
                } else {
                    Err(anyhow::anyhow!("model catalog too large"))
                },
            )?;
            cursor = check.require(
                "model catalog pagination",
                match page.get("nextCursor") {
                    None | Some(Value::Null) => Ok(None),
                    Some(Value::String(cursor)) if !cursor.is_empty() => Ok(Some(cursor.clone())),
                    _ => Err(anyhow::anyhow!("invalid model pagination")),
                },
            )?;
            let Some(ref cursor) = cursor else { break };
            check.require(
                "model catalog pagination",
                (|| {
                    ensure!(
                        cursors.insert(cursor.clone())
                            && cursors.len() < 10_000
                            && rows_seen < 10_000,
                        "invalid model pagination"
                    );
                    Ok(())
                })(),
            )?;
        }
        let config = check.require(
            "effective settings and feature isolation",
            wire.call(
                "config/read",
                json!({"includeLayers":false}),
                metadata_event,
            ),
        )?;
        check.require(
            "effective settings and feature isolation",
            runtime::settings(&config["config"], true),
        )?;
        let mut discovery = Self {
            disabled_hooks: disabled_entries(&config["config"], "/hooks/state")?,
            disabled_servers: disabled_entries(&config["config"], "/mcp_servers")?,
            rehearsal,
            cli_version,
            unverified: Vec::new(),
            source_tag_supported: schema.source_tag_supported,
            role_tools: schema.role_tools,
            turns_list: schema.turns_list,
            thread_revert: schema.thread_revert,
            executable: executable.into(),
            codex_home: check.require("runtime home identity", runtime::home(&initialized))?,
            profile: profile.map(Path::to_path_buf),
            account,
            account_email: crate::providers::account_email(&account_value),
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
                Err(anyhow::anyhow!("No usable Codex models"))
            } else {
                Ok(())
            },
        )?;
        check.require("metadata process termination", guard.stop())?;
        discovery.unverified = check.unverified();
        Ok(discovery)
    }
}

/// Product decision: resend an overloaded turn after 2, 5, then 15 seconds, then fail.
/// A rejected turn keeps its input in thread history, so each resend first
/// drops it with `thread/revert` (Codex 0.169.0 declares it stable: it replaces
/// a paginated thread's durable history with the prefix before one turn and
/// restores the thread's settings). Without the method, or when Codex refuses
/// it, as for a thread whose history is not paginated, each resend adds a copy,
/// at most `OVERLOAD_WAITS.len()`.
const OVERLOAD_WAITS: [Duration; 3] = [
    crate::provider_io::test_scaled(Duration::from_secs(2)),
    crate::provider_io::test_scaled(Duration::from_secs(5)),
    crate::provider_io::test_scaled(Duration::from_secs(15)),
];

/// The app's latest turn input, kept to send again after an overload rejection.
#[derive(Default)]
struct OverloadRetry {
    /// Held only while a resend is possible: dropped once the turn produces an
    /// item other than the user's input, or ends without a resend.
    input: Option<String>,
    /// Sends of `input` after an overload rejection.
    sent: usize,
    /// The next send while waiting.
    due: Option<Instant>,
}

pub struct CodexAttempt {
    pub(super) running: Option<RunningProcess>,
    // The thread-idle receipt remains valid while retrying persistence after EOF.
    closing_idle: Option<bool>,
    pub(super) wire: Wire,
    pub(super) state: CodexState,
    pub(super) assignment: Assignment,
    pub(super) policy: Policy,
    pub(super) effort: String,
    pub(super) native_policy: Option<isolation::NativePolicy>,
    pub(super) events: VecDeque<CodexEvent>,
    pub(super) interrupt_id: Option<u64>,
    pub(super) turn_started: bool,
    pub(super) approvals: Vec<CodexApproval>,
    pub(super) native_inflight: HashSet<String>,
    pub(super) denied_items: HashSet<String>,
    pub(super) platform_inflight: HashSet<String>,
    /// Open `clock.sleep` items. Their turn's end also ends them.
    waits: HashSet<String>,
    overload: OverloadRetry,
    /// Whether the last `RequestRetry` event is still shown.
    retrying: bool,
    pub(super) owned_children: BTreeMap<String, String>,
    /// The CLI's `thread/turns/list`, used to find an active child's turn.
    pub(super) turns_list: bool,
    /// The CLI's `thread/revert`, used before an overloaded turn's resend.
    thread_revert: bool,
    pub(super) message_background_items: HashSet<String>,
    pub(super) commentary_items: HashSet<String>,
    pub(super) session_instruction_bytes: u64,
    pub(crate) tools: crate::role_tools::Tools,
}

impl CodexAttempt {
    pub(crate) fn tool_result(&mut self, receipt: &Value, text: &str, success: bool) -> Result<()> {
        self.wire.send(&json!({"id":receipt,"result":{"success":success,"contentItems":[{"type":"inputText","text":text}]}}))
    }

    pub(crate) fn image_result(
        &mut self,
        receipt: &Value,
        text: &str,
        image: &crate::browser::Image,
    ) -> Result<()> {
        let url = format!("data:{};base64,{}", image.mime, image.base64());
        self.wire.send(
            &json!({"id":receipt,"result":{"success":true,"contentItems":[
            {"type":"inputText","text":text},{"type":"inputImage","imageUrl":url}]}}),
        )
    }

    pub fn saved(store: &Store, id: i64) -> Result<Option<CodexState>> {
        store.provider_state(id)
    }
    #[must_use]
    pub fn session_instruction_bytes(&self) -> u64 {
        self.session_instruction_bytes
    }
    #[must_use]
    pub fn state(&self) -> &CodexState {
        &self.state
    }

    /// Use Codex's own development tools within its workspace sandbox. Native
    /// permission requests must be answered by the trusted host; cleanup requires
    /// a fresh `AgentStop` receipt before another writer can own the workspace.
    pub fn connect_native(store: &mut Store, id: i64, discovery: &CodexDiscovery) -> Result<Self> {
        let attempt = store.attempt(id)?;
        let tools = crate::role_tools::Tools::for_attempt(store, &attempt, discovery.role_tools)?;
        let mut previous_thread = native::previous_thread(store, &attempt)?;
        ensure!(
            attempt.assignment.model.provider == "openai"
                && attempt.assignment.model.account == discovery.account,
            "Codex discovery does not match the admitted account"
        );
        let Effort::Level(effort) = attempt
            .assignment
            .selected_effort(&discovery.capabilities())?
        else {
            anyhow::bail!("Codex requires a resolved effort level");
        };
        let effort = effort.clone();
        let policy = store.admission_policy(id)?;
        discovery
            .quota
            .authorize(&attempt.assignment, &policy, now()?)?;
        let workspace = store.task(attempt.task_id)?.workspace;
        let mut spec = command(&discovery.executable, false)?;
        apply_profile(&mut spec, discovery.profile.as_deref());
        #[cfg(feature = "test-support")]
        let test_index = crate::TestDirectory::codex_index(store)?;
        #[cfg(feature = "test-support")]
        if let Some(path) = &test_index {
            super::cleanup::use_index(&mut spec, path)?;
        }
        if tools.lead {
            runtime::restrict_lead(&mut spec);
        }
        spec.args.extend(["-c".into(), "notify=[]".into()]);
        spec.args.extend([
            "-c".into(),
            format!("mcp_servers={{{}}}", discovery.disabled_servers.join(",")).into(),
        ]);
        super::tool_guard::apply(&mut spec, &discovery.disabled_hooks);
        for &feature in EXTERNAL_FEATURES {
            spec.args.extend(["--disable".into(), feature.into()]);
        }
        let git = crate::git_protection::GitProtection::prepare(store, attempt.task_id)?;
        if let Some(git) = &git {
            git.environment(&mut spec)?;
            if git.managed() {
                spec.args.extend(["-c".into(), NO_LOGIN_SHELL.into()]);
            }
        }
        crate::task_port::environment(&mut spec, attempt.task_id);
        let native_policy = Some(isolation::NativePolicy::apply(
            &mut spec,
            store,
            &workspace,
            &discovery.codex_home.logical,
            attempt.assignment.writes_workspace,
            git.as_ref(),
        )?);
        // the app's fixed task rules go to the thread's developer instructions,
        // which Codex renders ahead of the conversation as a developer message.
        let rules = format!(
            "{}\n\n{}",
            crate::orchestration::session_instructions(store, &attempt, &tools)?,
            isolation::PERMISSION_INSTRUCTIONS
        );
        let mut running = RunningProcess::spawn(store, id, spec)?;
        let wire = Wire::try_new(
            running.take_stdin().context("missing Codex input")?,
            running.take_stdout().context("missing Codex events")?,
            running.take_stderr().context("missing Codex diagnostics")?,
        )?;
        let mut this = Self {
            running: Some(running),
            closing_idle: None,
            wire,
            state: CodexState {
                workspace: Some(workspace.clone()),
                hidden_thread: discovery.source_tag_supported
                    && previous_thread.as_ref().is_none_or(|s| s.hidden_thread),
                attempt_id: id,
                cli_version: String::new(),
                account: discovery.account.clone(),
                thread_id: None,
                storage: None,
                conversation_deleted: false,
                turn_id: None,
                turn_status: None,
                plan: Vec::new(),
                usage: None,
                usage_turn_id: None,
                quota: discovery.quota.clone(),
                protocol_failed: false,
                external_writers_possible: false,
                background_cleaned: false,
                turns_started: 0,
                isolation_verified: false,
                settled_turn: None,
                resumed: previous_thread.is_some(),
                usage_baseline: previous_thread
                    .as_ref()
                    .and_then(|s| s.conversation_usage.clone()),
                conversation_usage: None,
            },
            assignment: attempt.assignment,
            policy,
            effort,
            native_policy,
            events: VecDeque::new(),
            interrupt_id: None,
            turn_started: false,
            approvals: Vec::new(),
            native_inflight: HashSet::new(),
            denied_items: HashSet::new(),
            platform_inflight: HashSet::new(),
            waits: HashSet::new(),
            overload: OverloadRetry::default(),
            retrying: false,
            owned_children: BTreeMap::new(),
            turns_list: discovery.turns_list,
            thread_revert: discovery.thread_revert,
            message_background_items: HashSet::new(),
            commentary_items: HashSet::new(),
            session_instruction_bytes: 0,
            tools,
        };
        store.save_provider_state(id, &this.state)?;
        #[cfg(feature = "test-support")]
        {
            this.wire.fresh_index = test_index.is_some();
        }
        let initialized = initialize(&mut this.wire)?;
        ensure!(
            runtime::home(&initialized)? == discovery.codex_home,
            "Codex home changed after discovery"
        );
        let workspace = store.task(attempt.task_id)?.workspace;
        let runtime = runtime::check(&mut this.wire, &initialized, &workspace)?;
        let running_version = runtime.version;
        ensure!(
            running_version == discovery.cli_version,
            "Codex changed after capability verification"
        );
        this.refresh_quota(store)?;
        let config = this.rpc(store, "config/read", json!({"includeLayers":false}))?;
        let config = config
            .get("config")
            .context("Codex effective configuration is unavailable")?;
        runtime::settings(config, false)?;
        ensure!(config.get("mcp_servers").is_none_or(|v| v.is_null() || v.as_object().is_some_and(|servers|
            servers.values().all(|server| server["enabled"] == false)))
            && EXTERNAL_FEATURES.iter().all(|feature| runtime::feature_off(config, feature))
            && config.get("notify").and_then(Value::as_array).is_some_and(Vec::is_empty),
            "Codex could not isolate external tools. Check the active profile’s MCP and plugin settings.");
        if this.tools.lead {
            runtime::lead_settings(config)?;
        }
        // Lead has no subagents. With user hooks off it can still ask via
        // team_ask. Other roles always require the ownership guard.
        if !this.tools.lead || !runtime::feature_off(config, "hooks") {
            super::tool_guard::verify_config(config)?;
            let hooks = this.rpc(store, "hooks/list", json!({"cwds":[&workspace]}))?;
            super::tool_guard::verify_list(&hooks)?;
            ensure!(hooks["data"].as_array().is_some_and(|groups| groups.iter().all(|group|
                group["hooks"].as_array().is_some_and(|items| items.iter().all(|hook|
                    hook["enabled"] == false || hook["source"] == "sessionFlags")))),
                "Codex has external hooks enabled. Disable them for this profile before starting work.");
        }
        let storage =
            super::cleanup::Storage::capture(&discovery.executable, &initialized, runtime.pid)?;
        #[cfg(feature = "test-support")]
        if let Some(path) = &test_index {
            storage.verify_index(path)?;
        }
        this.state.storage = Some(storage);
        store.save_provider_state(id, &this.state)?;
        if let Some(policy) = &this.native_policy {
            policy.verify(config)?;
        }
        let workspace = store.task(attempt.task_id)?.workspace;
        // The developerInstructions override replaces the configured value, so
        // the platform's own developer instructions are read back from the
        // effective configuration and kept in front of the rules.
        this.session_instruction_bytes = rules.len() as u64;
        let developer_instructions = match config
            .get("developer_instructions")
            .and_then(Value::as_str)
            .filter(|v| !v.trim().is_empty())
        {
            Some(configured) => format!("{configured}\n\n{rules}"),
            None => rules,
        };
        let mut params = json!({"model":this.assignment.model.model,
            "modelProvider":"openai", "cwd":workspace,
            "approvalPolicy":"on-request", "approvalsReviewer":"user",
            "developerInstructions":developer_instructions,
            "runtimeWorkspaceRoots":[workspace]});
        if let Some(policy) = &this.native_policy {
            params["permissions"] = json!(policy.name);
        }
        let start = params.clone();
        let response = match &previous_thread {
            Some(previous) => {
                params["threadId"] = json!(previous.thread_id);
                params["excludeTurns"] = json!(true);
                match this
                    .rpc(store, "thread/resume", params)
                    .map_err(crate::provider_io::session_start)
                {
                    // An archived conversation can't resume; the role starts a
                    // new one and receives the whole task data again.
                    Err(e) if e.is::<wire::ArchivedThread>() => {
                        previous_thread = None;
                        this.state.resumed = false;
                        this.state.usage_baseline = None;
                        this.state.hidden_thread = discovery.source_tag_supported;
                        this.start_thread(store, start)?
                    }
                    other => other?,
                }
            }
            None => this.start_thread(store, start)?,
        };
        if let Some(policy) = &this.native_policy {
            policy.verify_bindings()?;
        }
        ensure!(
            protocol::text(&response, "model")? == this.assignment.model.model
                && protocol::text(&response, "modelProvider")? == "openai",
            "Codex selected a different model or provider"
        );
        ensure!(
            Path::new(protocol::text(&response, "cwd")?).canonicalize()? == workspace,
            "Codex workspace changed"
        );
        ensure!(
            response["approvalPolicy"] == "on-request" && response["approvalsReviewer"] == "user",
            "Codex did not apply the requested approval policy"
        );
        if !this.assignment.writes_workspace {
            ensure!(
                response.pointer("/sandbox/type").and_then(Value::as_str) == Some("readOnly"),
                "Codex read-only role permissions changed"
            );
        }
        if let Some(policy) = &this.native_policy {
            ensure!(
                response
                    .pointer("/activePermissionProfile/id")
                    .and_then(Value::as_str)
                    == Some(&policy.name),
                "Codex read-only permission profile changed"
            );
        }
        let thread = response
            .get("thread")
            .context("Codex thread is unavailable")?;
        ensure!(
            thread.get("ephemeral").and_then(Value::as_bool) == Some(false),
            "Codex did not preserve a durable execution thread"
        );
        this.state.hidden_thread =
            thread.get("threadSource").and_then(Value::as_str) == Some(HIDDEN_THREAD_SOURCE);
        let cli_version = protocol::text(thread, "cliVersion")?;
        ensure!(
            cli_version == running_version,
            "Codex version changed after capability verification"
        );
        this.state.cli_version = cli_version.into();
        this.bind_thread(protocol::text(thread, "id")?)?;
        ensure!(
            previous_thread
                .as_ref()
                .is_none_or(|previous| this.state.thread_id == previous.thread_id),
            "Codex resumed another conversation"
        );
        this.state.isolation_verified = true;
        store.save_provider_state(id, &this.state)?;
        Ok(this)
    }

    pub(super) fn start_thread(&mut self, store: &mut Store, mut params: Value) -> Result<Value> {
        let workspace = params["cwd"].clone();
        params["ephemeral"] = json!(false);
        params["allowProviderModelFallback"] = json!(false);
        params["environments"] =
            json!([{"environmentId":"local","cwd":workspace,"runtimeWorkspaceRoots":[workspace]}]);
        if self.tools.enabled() {
            params["dynamicTools"] = json!(self.tools.specs);
        }
        if self.state.hidden_thread {
            params["threadSource"] = json!(HIDDEN_THREAD_SOURCE);
        }
        self.rpc(store, "thread/start", params)
            .map_err(crate::provider_io::session_start)
    }

    pub(super) fn bind_thread(&mut self, id: &str) -> Result<()> {
        ensure!(
            self.state.thread_id.as_ref().is_none_or(|v| v == id),
            "Codex thread identity changed"
        );
        self.state.thread_id = Some(id.into());
        Ok(())
    }

    pub(super) fn rpc(&mut self, store: &mut Store, method: &str, params: Value) -> Result<Value> {
        let id = self.wire.request(method, params)?;
        self.wait_response(store, id, method)
    }
    pub(super) fn wait_response(
        &mut self,
        store: &mut Store,
        id: u64,
        method: &str,
    ) -> Result<Value> {
        let deadline = Instant::now() + rpc_wait();
        while let Some(value) = self
            .wire
            .next(deadline.saturating_duration_since(Instant::now()))?
        {
            if value.get("method").is_none() && value.get("id").and_then(Value::as_u64) == Some(id)
            {
                return wire::response(value, method);
            }
            self.handle(store, value)?;
            if Instant::now() >= deadline {
                break;
            }
        }
        Err(self
            .wire
            .no_answer(method, rpc_wait(), "Codex RPC response timed out"))
    }

    pub(super) fn refresh_quota(&mut self, store: &mut Store) -> Result<()> {
        store.refresh_policy(
            store.attempt(self.state.attempt_id)?.task_id,
            &mut self.policy,
        )?;
        let (account, plan) =
            protocol::account(&self.rpc(store, "account/read", json!({"refreshToken":false}))?)?;
        ensure!(
            account == self.state.account,
            "Codex authenticated account changed"
        );
        let value = self.rpc(store, "account/rateLimits/read", json!({}))?;
        self.state.quota = read_quota_snapshot(store, &account, &value, Some(&plan))?;
        store.refresh_policy(
            store.attempt(self.state.attempt_id)?.task_id,
            &mut self.policy,
        )?;
        // A policy rejection must not hide the observation that caused it.
        store.save_provider_state(self.state.attempt_id, &self.state)?;
        ensure!(
            included_speed(
                self.assignment
                    .selection
                    .as_ref()
                    .context("missing speed selection")?
                    .preferences
                    .speed,
                &plan,
                self.state.quota.ordinary_usage_allowed,
            ),
            "The selected Codex speed is not included in this plan; Bremen 0.1 does not use additional credits"
        );
        self.state
            .quota
            .authorize(&self.assignment, &self.policy, now()?)
    }

    /// Reuses this connection, but admits each new provider turn with fresh quota.
    pub fn start_turn(&mut self, store: &mut Store, input: &str) -> Result<String> {
        ensure!(!input.trim().is_empty(), "Codex input is empty");
        ensure!(
            !self.state.protocol_failed
                && self.state.turn_status != Some(TurnStatus::Running)
                && self.native_inflight.is_empty(),
            "Codex turn cannot start"
        );
        ensure!(
            self.state.turn_id.is_none() || self.state.settled_turn == self.state.turn_id,
            "previous native Codex turn requires confirmed writer termination"
        );
        self.overload = OverloadRetry {
            input: Some(input.into()),
            ..OverloadRetry::default()
        };
        let turns = self
            .state
            .turns_started
            .checked_add(1)
            .context("Codex turn count overflow")?;
        self.send_turn(store, input, turns)
    }

    /// Admits and sends one provider turn, recording `turns` as the turns the
    /// app started.
    fn send_turn(&mut self, store: &mut Store, input: &str, turns: u64) -> Result<String> {
        let attempt = store.attempt(self.state.attempt_id)?;
        ensure!(
            attempt.ended_ms.is_none() && attempt.stop_requested.is_none(),
            "attempt cannot accept another turn"
        );
        self.refresh_quota(store)?;
        let previous = self.state.clone();
        self.state.turn_id = None;
        self.state.plan.clear();
        self.state.usage_turn_id = None;
        self.state.turn_status = Some(TurnStatus::Running);
        self.state.background_cleaned = false;
        self.state.settled_turn = None;
        self.state.turns_started = turns;
        let mut params = json!({"threadId":self.state.thread_id, "approvalPolicy":"on-request",
            "input":[{"type":"text","text":input}], "model":self.assignment.model.model,
            "effort":self.effort, "summary":"auto", "serviceTierForTurn":self.assignment.selection.as_ref().context("missing speed selection")?.preferences.speed.codex_tier()});
        if let Some(policy) = &self.native_policy {
            params["permissions"] = json!(policy.name);
        }
        let mut sent = false;
        let submitted = store.activate_provider_action(
            attempt.id,
            &self.state,
            &self.policy,
            &self.state.quota.observations,
            true,
            || {
                sent = true;
                self.wire.request("turn/start", params)
            },
        );
        if !sent {
            self.state = previous;
            store.save_provider_state(attempt.id, &self.state)?;
            return Err(submitted.err().context("provider turn was not submitted")?);
        }
        self.turn_started = false;
        let response = submitted.and_then(|id| self.wait_response(store, id, "turn/start"));
        match response {
            Ok(value) => {
                let turn = value.get("turn").context("Codex turn is unavailable")?;
                self.bind_turn(protocol::text(turn, "id")?)?;
                store.save_provider_state(attempt.id, &self.state)?;
                Ok(self.state.turn_id.clone().context("missing Codex turn")?)
            }
            Err(error) => {
                self.state.protocol_failed = true;
                store.save_provider_state(attempt.id, &self.state)?;
                Err(error)
            }
        }
    }

    pub(super) fn bind_turn(&mut self, id: &str) -> Result<()> {
        ensure!(
            self.state.turn_id.as_ref().is_none_or(|v| v == id),
            "unexpected Codex turn identity"
        );
        self.state.turn_id = Some(id.into());
        Ok(())
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn next_event(&mut self, store: &mut Store, wait: Duration) -> Result<Option<CodexEvent>> {
        Ok(self.poll_event(store, wait, false)?.0)
    }

    /// Add the CLI's pipes to `wait`. An event already read, such as one a
    /// metadata reply carried, ends the wait at once.
    pub(crate) fn watch_output<'a>(&'a self, wait: &mut crate::provider_io::OutputWait<'a>) {
        if self.events.is_empty() {
            self.wire.watch_output(wait);
        } else {
            wait.ready();
        }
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
    ) -> Result<(Option<CodexEvent>, bool)> {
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
            if self.overload.due.is_some_and(|due| due <= Instant::now()) {
                self.resend_overloaded(store)?;
                continue;
            }
            let until = self.overload.due.map_or(deadline, |due| due.min(deadline));
            let value = match self
                .wire
                .next(until.saturating_duration_since(Instant::now()))
            {
                Ok(Some(value)) => value,
                Ok(None) if until < deadline => continue,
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

    /// Queues an event for the next `poll_event`. A lead waiting on a role is not
    /// polled until the role ends, and the first request after that, such as the
    /// quota refresh before the result goes back, reads everything the lead sent
    /// meanwhile; all of it stays queued, in order, for the poll that follows.
    pub(super) fn emit(&mut self, event: CodexEvent) {
        if matches!(event, CodexEvent::Turn { .. }) {
            self.end_retry();
        }
        self.events.push_back(event);
    }

    /// Shows a failed model request going again at `at_ms`, or now.
    fn show_retry(&mut self, at_ms: Option<i64>) {
        self.retrying = true;
        self.events.push_back(CodexEvent::RequestRetry { at_ms });
    }

    /// Clears a shown request retry.
    fn end_retry(&mut self) {
        if std::mem::take(&mut self.retrying) {
            self.events.push_back(CodexEvent::RequestRetryEnded);
        }
    }

    /// Holds a failed turn as running when Codex rejected it as overloaded
    /// before producing anything, and a send of the same input remains.
    fn wait_overloaded(&mut self, store: &Store, turn: &Value) -> Result<bool> {
        let Some(&wait) = OVERLOAD_WAITS.get(self.overload.sent) else {
            return Ok(false);
        };
        if self.overload.input.is_none()
            || !turn.get("error").is_some_and(protocol::overloaded)
            || self.state.protocol_failed
            || self.interrupt_id.is_some()
            || store
                .attempt(self.state.attempt_id)?
                .stop_requested
                .is_some()
        {
            return Ok(false);
        }
        self.overload.sent += 1;
        self.overload.due = Some(Instant::now() + wait);
        crate::diagnostic!(
            "protocol",
            "Codex rejected turn {} as overloaded; sending it again in {}s",
            self.state.turn_id.as_deref().unwrap_or_default(),
            wait.as_secs_f32()
        );
        self.show_retry(Some(now()?.saturating_add(wait.as_millis() as i64)));
        Ok(true)
    }

    fn resend_overloaded(&mut self, store: &mut Store) -> Result<()> {
        let attempt = store.attempt(self.state.attempt_id)?;
        if attempt.stop_requested.is_some() {
            return self.end_overload_wait(store);
        }
        if store.blocking_messages(&attempt)? != 0 {
            // The run ends here so the next turn can carry the new input.
            store.request_stop(attempt.id, Outcome::Fallback)?;
            return self.end_overload_wait(store);
        }
        self.stop_waiting();
        let input = self.overload.input.clone().context("missing Codex input")?;
        if let Err(error) = self.revert_rejected(store) {
            self.state.protocol_failed = true;
            store.save_provider_state(self.state.attempt_id, &self.state)?;
            return Err(error);
        }
        // A resend is the same app turn, so the turn count stays.
        self.send_turn(store, &input, self.state.turns_started)
            .map(drop)
    }

    /// Drops the rejected turn from the thread's history so the resend does not
    /// add a second copy of the input. A missing method or a refusal leaves the
    /// history as it is; any other failure is the connection's.
    fn revert_rejected(&mut self, store: &mut Store) -> Result<()> {
        let turn = self.state.turn_id.clone().context("missing Codex turn")?;
        if !self.thread_revert {
            crate::diagnostic!(
                "protocol",
                "Codex has no thread/revert; turn {turn} stays in history before its resend"
            );
            return Ok(());
        }
        let thread = self
            .state
            .thread_id
            .clone()
            .context("missing Codex thread")?;
        match self.rpc(
            store,
            "thread/revert",
            json!({"threadId":thread,"beforeTurnId":turn}),
        ) {
            Ok(result) => ensure!(
                result.pointer("/thread/id").and_then(Value::as_str) == Some(thread.as_str()),
                "Codex reverted another conversation"
            ),
            Err(error) if error.is::<wire::Refused>() => crate::diagnostic!(
                "protocol",
                "{error}; turn {turn} stays in history before its resend"
            ),
            Err(error) => return Err(error),
        }
        Ok(())
    }

    /// Ends the wait and its notice.
    fn stop_waiting(&mut self) {
        self.overload.due = None;
        self.end_retry();
    }

    /// Nothing runs while waiting, so the held turn ends here as interrupted.
    fn end_overload_wait(&mut self, store: &mut Store) -> Result<()> {
        self.stop_waiting();
        self.overload.input = None;
        self.state.turn_status = Some(TurnStatus::Interrupted);
        store.save_provider_state(self.state.attempt_id, &self.state)?;
        let id = self.state.turn_id.clone().context("missing Codex turn")?;
        self.emit(CodexEvent::Turn {
            id,
            status: TurnStatus::Interrupted,
        });
        Ok(())
    }

    pub(super) fn handle(&mut self, store: &mut Store, value: Value) -> Result<()> {
        if let Some(method) = value.get("method").and_then(Value::as_str) {
            if protocol::turn_work(method, &value["params"]) {
                self.overload.input = None;
            }
        }
        if value
            .get("method")
            .and_then(Value::as_str)
            .is_some_and(native::approval_method)
        {
            return self.native_approval(store, value);
        }
        if value.get("method").and_then(Value::as_str) == Some("item/tool/call") {
            let params = &value["params"];
            let accepted = (|| -> Result<()> {
                ensure!(
                    params["threadId"].as_str() == self.state.thread_id.as_deref()
                        && params["turnId"].as_str() == self.state.turn_id.as_deref()
                        && self.state.turn_status == Some(TurnStatus::Running)
                        && self.state.isolation_verified
                        && !self.state.protocol_failed
                        && store
                            .attempt(self.state.attempt_id)?
                            .stop_requested
                            .is_none(),
                    "The tool call does not belong to the active lead turn"
                );
                self.tools.enqueue(
                    value["id"].clone(),
                    protocol::text(params, "tool")?,
                    &params["arguments"],
                )
            })();
            if let Err(error) = accepted {
                self.tool_result(&value["id"], &error.to_string(), false)?;
            }
            return Ok(());
        }
        if value["method"] == "serverRequest/resolved" {
            let params = &value["params"];
            if let Some(index) = self.approvals.iter().position(|request| {
                request.request_id == params["requestId"]
                    && request.params["threadId"] == params["threadId"]
            }) {
                let request = self.approvals.remove(index);
                self.emit(CodexEvent::ApprovalRevoked(request));
            }
            return Ok(());
        }
        if self.wire.deny_request(&value)? {
            self.emit(CodexEvent::RequestDenied {
                method: protocol::text(&value, "method")?.into(),
            });
            return Ok(());
        }
        if value.get("method").is_none() {
            ensure!(
                value.get("id").and_then(Value::as_u64) == self.interrupt_id
                    && self.interrupt_id.is_some(),
                "unexpected Codex response"
            );
            // A terminal event can win the race with an already-sent interrupt.
            // This response never counts as termination: keep pumping until the
            // matching turn/completed and normal cleanup evidence arrive.
            wire::interrupted(wire::response(value, "turn/interrupt"))?;
            self.interrupt_id = None;
            return Ok(());
        }
        let method = protocol::text(&value, "method")?;
        let params = value.get("params").unwrap_or(&Value::Null);
        if self.state.thread_id.is_some() {
            let event_thread = params
                .get("threadId")
                .and_then(Value::as_str)
                .or_else(|| params.pointer("/thread/id").and_then(Value::as_str));
            if let Some(child) =
                event_thread.filter(|id| Some(*id) != self.state.thread_id.as_deref())
            {
                if self.owned_children.contains_key(child) {
                    if method == "turn/completed" {
                        self.owned_children.insert(child.into(), "completed".into());
                    }
                    if method == "turn/started" {
                        self.owned_children.insert(child.into(), "running".into());
                    }
                    if method == "item/completed" {
                        if let Some(id) = params.pointer("/item/id").and_then(Value::as_str) {
                            self.native_inflight.remove(id);
                        }
                    }
                    if let Some(item) = params
                        .get("item")
                        .filter(|item| item["type"] == "collabAgentToolCall")
                    {
                        self.observe_children(item)?;
                    }
                }
                // Internal agents have their own model, turns and usage events.
                // Never attribute those events to the main role's selected model.
                return Ok(());
            }
        }
        if let Some(item) = params
            .get("item")
            .filter(|item| item["type"] == "collabAgentToolCall")
        {
            self.observe_children(item)?;
        }
        // This connection belongs to one attempt. Stale/foreign progress can
        // be ignored, but evidence of an unexpected writer cannot be ignored.
        if matches!(method, "item/started" | "item/completed") {
            let item = params.get("item").context("missing Codex item")?;
            if matches!(
                protocol::text(item, "type")?,
                "commandExecution" | "fileChange"
            ) {
                let current = params.get("threadId").and_then(Value::as_str)
                    == self.state.thread_id.as_deref()
                    && params.get("turnId").and_then(Value::as_str)
                        == self.state.turn_id.as_deref();
                if !current
                    || (method == "item/started"
                        && self.state.turn_status != Some(TurnStatus::Running))
                {
                    self.state.external_writers_possible = true;
                    store.save_provider_state(self.state.attempt_id, &self.state)?;
                    return self.interrupt(store, Outcome::Fallback);
                }
            }
        }
        let mut state_changed = false;
        if method == "thread/started" {
            self.bind_thread(protocol::text(
                params.get("thread").context("missing Codex thread")?,
                "id",
            )?)?;
            state_changed = true;
        } else if method == "account/updated" && self.state.thread_id.is_some() {
            // Authentication can change independently of the task. Rebinding a
            // live attempt would attribute usage to the wrong account.
            self.state.protocol_failed = true;
            self.interrupt(store, Outcome::Fallback)?;
            state_changed = true;
        } else if method == "account/rateLimits/updated" {
            let quota = params
                .get("rateLimits")
                .context("missing Codex quota event")?;
            // Bucket events have no account-wide permission field. Apply them
            // to the latest stored snapshot, not this connection's older copy.
            self.state.quota = update_quota_snapshot(store, &self.state.account, quota)?;
            let admission = self
                .state
                .quota
                .authorize(&self.assignment, &self.policy, now()?);
            self.emit(CodexEvent::Quota(self.state.quota.clone()));
            if let Err(error) = admission {
                if self.state.turn_status == Some(TurnStatus::Running) {
                    store.record_quota_stop(self.state.attempt_id, &error)?;
                    self.interrupt(store, Outcome::Fallback)?;
                }
            }
            state_changed = true;
        } else {
            let thread = params.get("threadId").and_then(Value::as_str);
            if thread.is_some() && thread != self.state.thread_id.as_deref() {
                // Never attach another thread's usage or progress to this task.
                return Ok(());
            }
            if matches!(
                method,
                "turn/started"
                    | "turn/completed"
                    | "thread/tokenUsage/updated"
                    | "turn/plan/updated"
                    | "item/agentMessage/delta"
                    | "item/reasoning/summaryTextDelta"
                    | "item/reasoning/summaryPartAdded"
                    | "item/commandExecution/outputDelta"
                    | "item/started"
                    | "item/completed"
            ) {
                ensure!(
                    thread.is_some() && thread == self.state.thread_id.as_deref(),
                    "Codex event lacks its thread identity"
                );
            }
            if protocol::turn_work(method, params) {
                self.end_retry();
            }
            match method {
                "turn/started" | "turn/completed" => {
                    let turn = params.get("turn").context("missing Codex turn event")?;
                    let id = protocol::text(turn, "id")?;
                    if method == "turn/completed" && self.state.turn_id.as_deref() != Some(id) {
                        return Ok(());
                    }
                    self.bind_turn(id)?;
                    if method == "turn/started" {
                        self.commentary_items.clear();
                    }
                    let status = protocol::turn_status(protocol::text(turn, "status")?)?;
                    ensure!(
                        (method == "turn/started") == (status == TurnStatus::Running),
                        "inconsistent Codex turn event"
                    );
                    if status == TurnStatus::Failed && self.wait_overloaded(store, turn)? {
                        return Ok(());
                    }
                    if method == "turn/completed" {
                        self.overload.input = None;
                    }
                    self.state.turn_status = Some(status);
                    if status == TurnStatus::Failed {
                        if let Some(error) = turn.get("error") {
                            let reason = protocol::stop_reason(error);
                            let attempt = store.attempt(self.state.attempt_id)?;
                            if reason == crate::LeadStopReason::SignedOut {
                                store.record_sign_out(attempt.id, Provider::Codex)?;
                            } else if attempt.parent_attempt.is_none() {
                                store.record_lead_reason(attempt.task_id, reason)?;
                            }
                        }
                    }
                    // `clock.sleep` only waits, and Codex 0.169.0 ends an
                    // interrupted turn without completing its item.
                    if method == "turn/completed" {
                        for wait in std::mem::take(&mut self.waits) {
                            self.platform_inflight.remove(&wait);
                            store.observe_native_tool(
                                self.state.attempt_id,
                                id,
                                &wait,
                                "sleep",
                                &Value::Null,
                                AgentToolStatus::Interrupted,
                            )?;
                        }
                    }
                    state_changed = true;
                    self.emit(CodexEvent::Turn {
                        id: id.into(),
                        status,
                    });
                    if method == "turn/started" {
                        self.turn_started = true;
                        if let Some(outcome) = store.attempt(self.state.attempt_id)?.stop_requested
                        {
                            self.interrupt(store, outcome)?;
                        }
                    }
                }
                "thread/tokenUsage/updated" => {
                    if params.get("turnId").and_then(Value::as_str) != self.state.turn_id.as_deref()
                    {
                        return Ok(());
                    }
                    let thread = self
                        .state
                        .thread_id
                        .as_deref()
                        .context("missing Codex thread")?;
                    let raw = params
                        .get("tokenUsage")
                        .context("missing Codex usage event")?;
                    // `last` is one inference's usage, not all tool iterations.
                    // Subtract only the saved conversation total before resume.
                    let total = protocol::usage(thread, &self.assignment.model.model, raw)?;
                    let usage = native::usage_since(
                        &total,
                        self.state.usage_baseline.as_ref(),
                        self.state.resumed,
                    )?;
                    self.state.conversation_usage = Some(total);
                    let seq = store
                        .attempt(self.state.attempt_id)?
                        .last_seq
                        .checked_add(1)
                        .context("event sequence overflow")?;
                    ensure!(
                        store.record_usage(self.state.attempt_id, seq, usage.clone())?,
                        "Codex usage arrived after attempt end"
                    );
                    self.state.usage = Some(usage.clone());
                    self.state.usage_turn_id = self.state.turn_id.clone();
                    state_changed = true;
                    self.emit(CodexEvent::Usage(usage));
                }
                "turn/plan/updated" => {
                    if params.get("turnId").and_then(Value::as_str) != self.state.turn_id.as_deref()
                        || self.state.turn_status != Some(TurnStatus::Running)
                    {
                        return Ok(());
                    }
                    let plan = params
                        .get("plan")
                        .and_then(Value::as_array)
                        .context("invalid Codex plan")?;
                    ensure!(plan.len() <= 256, "Codex plan exceeds size limit");
                    self.state.plan = plan
                        .iter()
                        .map(|v| {
                            let step = protocol::text(v, "step")?;
                            ensure!(step.len() <= 4096, "Codex plan step exceeds size limit");
                            let status = protocol::text(v, "status")?;
                            protocol::native_plan_step(step, status)?;
                            Ok((step.to_owned(), status.to_owned()))
                        })
                        .collect::<Result<_>>()?;
                    self.emit(CodexEvent::Plan(self.state.plan.clone()));
                    state_changed = true;
                }
                "item/reasoning/summaryTextDelta" | "item/commandExecution/outputDelta" => {
                    if params.get("turnId").and_then(Value::as_str) != self.state.turn_id.as_deref()
                        || self.state.turn_status != Some(TurnStatus::Running)
                    {
                        return Ok(());
                    }
                    let delta = protocol::text(params, "delta")?;
                    ensure!(
                        delta.len() <= 64 * 1024,
                        "Codex progress fragment exceeds size limit"
                    );
                    if !delta.is_empty() {
                        let item_id = protocol::text(params, "itemId")?.to_owned();
                        use crate::content::{ContentEvent, ContentKind, ContentOperation};
                        let mut content = ContentEvent::new(
                            (self
                                .state
                                .turn_id
                                .as_ref()
                                .context("The Codex turn number is missing")?)
                            .into(),
                            (&item_id).into(),
                            if method == "item/reasoning/summaryTextDelta" {
                                ContentKind::Thinking
                            } else {
                                ContentKind::Output
                            },
                            ContentOperation::Append,
                            delta.into(),
                        );
                        if content.kind == ContentKind::Thinking {
                            content.part = params
                                .get("summaryIndex")
                                .and_then(Value::as_u64)
                                .filter(|n| *n < 256)
                                .context("invalid Codex summary index")?
                                as u32;
                        }
                        self.emit(CodexEvent::Content(content));
                        self.emit(if method == "item/reasoning/summaryTextDelta" {
                            CodexEvent::ReasoningSummaryDelta {
                                item_id,
                                summary_index: params
                                    .get("summaryIndex")
                                    .and_then(Value::as_i64)
                                    .context("missing Codex summary index")?,
                                text: delta.into(),
                            }
                        } else {
                            CodexEvent::CommandOutputDelta {
                                item_id,
                                text: delta.into(),
                            }
                        });
                    }
                }
                "item/agentMessage/delta" => {
                    if params.get("turnId").and_then(Value::as_str) != self.state.turn_id.as_deref()
                        || self.state.turn_status != Some(TurnStatus::Running)
                    {
                        return Ok(());
                    }
                    let delta = params
                        .get("delta")
                        .and_then(Value::as_str)
                        .context("missing Codex text delta")?;
                    if delta.is_empty() {
                        return Ok(());
                    }
                    let item_id = protocol::text(params, "itemId")?;
                    if self.commentary_items.contains(item_id) {
                        self.emit(CodexEvent::Content(crate::content::ContentEvent::new(
                            (self
                                .state
                                .turn_id
                                .as_ref()
                                .context("The Codex turn number is missing")?)
                            .into(),
                            item_id.into(),
                            crate::content::ContentKind::Commentary,
                            crate::content::ContentOperation::Append,
                            delta.into(),
                        )));
                    }
                    self.emit(CodexEvent::Message {
                        item_id: item_id.into(),
                        text: delta.into(),
                        complete: false,
                        final_answer: false,
                    });
                }
                "item/started" | "item/completed" => {
                    if params.get("turnId").and_then(Value::as_str) != self.state.turn_id.as_deref()
                    {
                        return Ok(());
                    }
                    let item = params.get("item").context("missing Codex item")?;
                    let id = protocol::text(item, "id")?;
                    // Crew calls wait for this host. They are not concurrent
                    // platform writers; RoleCall records their child execution.
                    if item["type"] == "dynamicToolCall"
                        && item["tool"]
                            .as_str()
                            .is_some_and(|name| self.tools.hides(name))
                    {
                        return Ok(());
                    }
                    if matches!(protocol::text(item, "type")?, "reasoning" | "agentMessage")
                        && self.state.turn_status != Some(TurnStatus::Running)
                    {
                        return Ok(());
                    }
                    match protocol::text(item, "type")? {
                        "reasoning" => {
                            use crate::content::{ContentEvent, ContentKind, ContentOperation};
                            let operation = if method == "item/started" {
                                ContentOperation::Start
                            } else {
                                ContentOperation::End
                            };
                            let mut content = ContentEvent::new(
                                (self
                                    .state
                                    .turn_id
                                    .as_ref()
                                    .context("The Codex turn number is missing")?)
                                .into(),
                                id.into(),
                                ContentKind::Thinking,
                                operation,
                                "".into(),
                            );
                            if method == "item/completed" {
                                if let Some(parts) = item
                                    .get("summary")
                                    .and_then(Value::as_array)
                                    .filter(|v| !v.is_empty())
                                {
                                    ensure!(parts.len() <= 256, "Codex summary has too many parts");
                                    let parts = parts
                                        .iter()
                                        .map(|p| p.as_str().context("invalid Codex summary part"))
                                        .collect::<Result<Vec<_>>>()?;
                                    content.set_text(parts.join("\n\n"));
                                    content.operation = ContentOperation::Replace;
                                }
                            }
                            self.emit(CodexEvent::Content(content));
                        }
                        "agentMessage"
                            if method == "item/started"
                                && item.get("phase").and_then(Value::as_str)
                                    == Some("commentary") =>
                        {
                            ensure!(
                                self.commentary_items.len() < 128,
                                "too many open Codex messages"
                            );
                            if self.commentary_items.insert(id.into()) {
                                self.emit(CodexEvent::Content(crate::content::ContentEvent::new(
                                    (self
                                        .state
                                        .turn_id
                                        .as_ref()
                                        .context("The Codex turn number is missing")?)
                                    .into(),
                                    id.into(),
                                    crate::content::ContentKind::Commentary,
                                    crate::content::ContentOperation::Start,
                                    "".into(),
                                )));
                            }
                        }
                        "commandExecution" | "fileChange" => {
                            self.state.settled_turn = None;
                            self.state.background_cleaned = false;
                            let run = native::tool(
                                self.state.attempt_id,
                                self.state
                                    .turn_id
                                    .as_deref()
                                    .context("missing Codex turn")?,
                                item,
                                method == "item/completed",
                            )?;
                            if matches!(run.tool, AgentTool::FileChange { .. })
                                && run.status == AgentToolStatus::Completed
                                && !self.assignment.writes_workspace
                            {
                                self.state.external_writers_possible = true;
                                store.save_provider_state(self.state.attempt_id, &self.state)?;
                                anyhow::bail!("read-only Codex role changed files");
                            }
                            ensure!(
                                !self.denied_items.contains(id)
                                    || matches!(
                                        run.status,
                                        AgentToolStatus::Declined | AgentToolStatus::Failed
                                    ),
                                "Codex executed an explicitly denied tool"
                            );
                            store.flush_timeline()?;
                            let run = store.record_agent_tool(run)?;
                            if method == "item/completed" {
                                self.native_inflight.remove(id);
                            }
                            self.emit(CodexEvent::Tool(run));
                            if protocol::text(item, "type")? == "commandExecution" {
                                self.emit(CodexEvent::Content(crate::content::ContentEvent::new(
                                    (self
                                        .state
                                        .turn_id
                                        .as_ref()
                                        .context("The Codex turn number is missing")?)
                                    .into(),
                                    id.into(),
                                    crate::content::ContentKind::Output,
                                    if method == "item/started" {
                                        crate::content::ContentOperation::Start
                                    } else {
                                        crate::content::ContentOperation::End
                                    },
                                    "".into(),
                                )));
                            }
                            state_changed = true;
                        }
                        "agentMessage" if method == "item/completed" => {
                            let message = item
                                .get("text")
                                .and_then(Value::as_str)
                                .context("missing Codex message")?;
                            self.commentary_items.remove(id);
                            if item.get("phase").and_then(Value::as_str) == Some("commentary") {
                                self.emit(CodexEvent::Content(crate::content::ContentEvent::new(
                                    (self
                                        .state
                                        .turn_id
                                        .as_ref()
                                        .context("The Codex turn number is missing")?)
                                    .into(),
                                    id.into(),
                                    crate::content::ContentKind::Commentary,
                                    crate::content::ContentOperation::Replace,
                                    message.into(),
                                )));
                            }
                            self.emit(CodexEvent::Message {
                                item_id: id.into(),
                                text: message.into(),
                                complete: true,
                                final_answer: item.get("phase").and_then(Value::as_str)
                                    == Some("final_answer"),
                            });
                        }
                        kind if !matches!(
                            kind,
                            "userMessage" | "plan" | "contextCompaction" | "agentMessage"
                        ) =>
                        {
                            let completed = method == "item/completed";
                            let status = if !completed {
                                AgentToolStatus::Running
                            } else if item.get("status").and_then(Value::as_str) == Some("failed") {
                                AgentToolStatus::Failed
                            } else {
                                AgentToolStatus::Completed
                            };
                            ensure!(
                                !self.denied_items.contains(id)
                                    || status == AgentToolStatus::Failed,
                                "Codex executed an explicitly denied tool"
                            );
                            if completed {
                                self.platform_inflight.remove(id);
                                self.waits.remove(id);
                            } else {
                                self.platform_inflight.insert(id.into());
                                if kind == "sleep" {
                                    self.waits.insert(id.into());
                                }
                            }
                            store.observe_native_tool(
                                self.state.attempt_id,
                                self.state
                                    .turn_id
                                    .as_deref()
                                    .context("missing Codex turn")?,
                                id,
                                item.get("tool").and_then(Value::as_str).unwrap_or(kind),
                                item.get("arguments").unwrap_or(item),
                                status,
                            )?;
                        }
                        _ => {}
                    }
                }
                // Codex reconnects a failed response stream itself and gives no
                // time. An error it does not retry ends the turn as before.
                "error"
                    if params["willRetry"].as_bool() == Some(true)
                        && params["turnId"]
                            .as_str()
                            .is_some_and(|id| self.state.turn_id.as_deref() == Some(id))
                        && self.state.turn_status == Some(TurnStatus::Running) =>
                {
                    self.show_retry(None);
                }
                _ => {} // Unused metadata/deltas are never interpreted as task instructions.
            }
        }
        if state_changed {
            store.save_provider_state(self.state.attempt_id, &self.state)?;
        }
        Ok(())
    }

    /// Saves cancellation before sending even the protocol-level interrupt.
    /// The acknowledgement is not completion; continue pumping to turn/completed.
    pub fn interrupt(&mut self, store: &mut Store, outcome: Outcome) -> Result<()> {
        store.request_stop(self.state.attempt_id, outcome)?;
        if self.overload.due.is_some() {
            return self.end_overload_wait(store);
        }
        // turn/start can acknowledge a queued turn before it actually starts.
        // Persist the stop now; turn/started sends its interrupt when addressable.
        if self.turn_started
            && self.state.turn_status == Some(TurnStatus::Running)
            && self.interrupt_id.is_none()
        {
            if let Some(turn) = &self.state.turn_id {
                self.interrupt_id = Some(self.wire.request(
                    "turn/interrupt",
                    json!({"threadId":self.state.thread_id,"turnId":turn}),
                )?);
            }
        }
        Ok(())
    }

    /// Ends this attempt after an observed terminal turn. Closing does not mark
    /// the task complete; the core still requires independent verification.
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
            self.state.turn_status != Some(TurnStatus::Running),
            "Codex turn is still active; interrupt and observe completion first"
        );
        ensure!(self.running.is_some(), "Codex attempt is already closed");
        let idle = if let Some(idle) = self.closing_idle {
            idle
        } else {
            let thread = self
                .state
                .thread_id
                .clone()
                .context("missing Codex thread")?;
            let clean = self.rpc(
                store,
                "thread/backgroundTerminals/clean",
                json!({"threadId":thread}),
            );
            let terminals = self.rpc(
                store,
                "thread/backgroundTerminals/list",
                json!({"threadId":thread, "limit":100}),
            );
            self.state.background_cleaned = clean.is_ok()
                && terminals
                    .as_ref()
                    .is_ok_and(|v| protocol::no_background_terminals(v) == Some(true));
            let idle = self
                .rpc(
                    store,
                    "thread/read",
                    json!({"threadId":thread,"includeTurns":false}),
                )
                .is_ok_and(|v| {
                    v.pointer("/thread/id").and_then(Value::as_str) == Some(&thread)
                        && v.pointer("/thread/status/type").and_then(Value::as_str) == Some("idle")
                });
            if (self.state.turns_started == 0
                || self.state.protocol_failed
                || matches!(
                    self.state.turn_status,
                    Some(TurnStatus::Failed | TurnStatus::Interrupted)
                ))
                && store
                    .attempt(self.state.attempt_id)?
                    .stop_requested
                    .is_none()
            {
                store.request_stop(self.state.attempt_id, Outcome::Failed)?;
            }
            store.save_provider_state(self.state.attempt_id, &self.state)?;
            self.closing_idle = Some(idle);
            self.wire.close_input();
            idle
        };
        let deadline = Instant::now() + rpc_wait();
        while Instant::now() < deadline {
            let running = self.running.as_mut().context("missing provider process")?;
            let exited = running.poll(store)?.is_some();
            // Owned children can keep output pipes open after the provider exits.
            if exited && cleanup.is_some() {
                running.cleanup_owned(store)?;
            }
            if exited && self.wire.output_closed() {
                if let Some(cleanup) = cleanup {
                    let receipt = cleanup(
                        store,
                        self.running.as_mut().context("missing provider process")?,
                    )?;
                    self.confirm_native_stop(store, &receipt)?;
                }
                // app-owned processes are cleaned by the supervisor; external
                // service and application effects are outside this receipt.
                let writers_settled = self.state.isolation_verified
                    && self.state.background_cleaned
                    && !self.state.external_writers_possible
                    && (self.state.turns_started == 0
                        || (self.state.turn_id.is_some()
                            && self.state.settled_turn == self.state.turn_id));
                let provider = ProviderStop {
                    scope: StopScope::OwnedProcesses,
                    attempt_id: Some(self.state.attempt_id),
                    provider_finished: idle
                        && !self.state.protocol_failed
                        && self.state.turn_status != Some(TurnStatus::Running)
                        && writers_settled,
                    external_writers_stopped: false,
                    detail: "Provider terminal state, pending tools and queues checked; app-owned processes are cleaned by the supervisor. External service and application effects are outside this receipt.".into(),
                    confirmed_by: None,
                };
                if self.state.turn_status == Some(TurnStatus::Completed)
                    && self.state.usage_turn_id == self.state.turn_id
                    && provider.provider_finished
                    && (provider.scope == StopScope::OwnedProcesses
                        || provider.external_writers_stopped)
                    && !self.state.protocol_failed
                {
                    if let Some(usage) = &mut self.state.usage {
                        usage.is_final = true;
                        let seq = store
                            .attempt(self.state.attempt_id)?
                            .last_seq
                            .checked_add(1)
                            .context("event sequence overflow")?;
                        store.record_usage(self.state.attempt_id, seq, usage.clone())?;
                    }
                }
                store.save_provider_state(self.state.attempt_id, &self.state)?;
                return self.finish_closed(store, provider);
            }
            match self.wire.next(Duration::from_millis(50)) {
                Ok(Some(value)) => {
                    if let Err(error) = self.handle(store, value) {
                        self.state.protocol_failed = true;
                        store.save_provider_state(self.state.attempt_id, &self.state)?;
                        return Err(error);
                    }
                }
                Ok(None) => {}
                Err(error) if !self.wire.output_closed() => {
                    self.state.protocol_failed = true;
                    store.save_provider_state(self.state.attempt_id, &self.state)?;
                    return Err(error);
                }
                Err(_) => std::thread::sleep(Duration::from_millis(10)),
            }
        }
        self.state.protocol_failed = true;
        store.save_provider_state(self.state.attempt_id, &self.state)?;
        self.running
            .as_mut()
            .context("missing Codex process")?
            .stop(store, Outcome::Failed, ProviderStop::default())
    }

    fn finish_closed(&mut self, store: &mut Store, provider: ProviderStop) -> Result<StopEvidence> {
        let evidence = self
            .running
            .as_mut()
            .context("missing Codex process")?
            .finish(store, provider)?;
        self.running = None;
        Ok(evidence)
    }

    /// Connection loss or unparseable events cannot prove remote completion.
    /// Best-effort local stop retains the task lease for explicit reconciliation.
    pub fn abort(&mut self, store: &mut Store, outcome: Outcome) -> Result<StopEvidence> {
        self.state.protocol_failed = true;
        store.save_provider_state(self.state.attempt_id, &self.state)?;
        self.running
            .as_mut()
            .context("missing Codex process")?
            .stop(store, outcome, ProviderStop::default())
    }
}

/// Project only the saved plan fields; historical provider states remain intact.
pub(crate) fn saved_native_plan(attempt: &Attempt, raw: &str) -> Result<Option<NativePlan>> {
    #[derive(serde::Deserialize)]
    struct Plan {
        turn_status: Option<TurnStatus>,
        turn_id: Option<String>,
        #[serde(default)]
        plan: Vec<(String, String)>,
    }
    let saved: Plan = serde_json::from_str(raw)?;
    if saved.turn_status != Some(TurnStatus::Running) || saved.plan.is_empty() {
        return Ok(None);
    }
    let Some(turn_id) = saved.turn_id else {
        return Ok(None);
    };
    Ok(Some(NativePlan {
        attempt_id: attempt.id,
        role: attempt.assignment.role.clone(),
        turn_id,
        steps: saved
            .plan
            .iter()
            .map(|(step, status)| protocol::native_plan_step(step, status))
            .collect::<Result<_>>()?,
    }))
}

#[cfg(test)]
pub(crate) fn git_fixture_policy(
    spec: &mut ProcessCommand,
    store: &Store,
    workspace: &Path,
    home: &Path,
    git: &crate::git_protection::GitProtection,
) -> Result<String> {
    Ok(isolation::NativePolicy::apply(spec, store, workspace, home, true, Some(git))?.name)
}
