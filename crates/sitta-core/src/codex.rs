//! Managed ChatGPT app-server adapter for validated Codex 0.159.0 and 0.159.2.
//!
//! One connection serves sequential turns of an admitted attempt. Native command
//! execution, hooks, plugins and delegation are disabled: their detached writers
//! cannot yet be reconciled by this adapter. Independent checks belong to Sitta.
use crate::file_tools as files;
mod protocol;
mod wire;

use crate::{
    supervisor::{self, ProcessCommand, ProviderStop, RunningProcess},
    *,
};
use anyhow::{ensure, Context, Result};
use protocol::text;
pub use protocol::{CodexEvent, CodexModel, CodexQuota, CodexState, TurnStatus};
use serde_json::{json, Value};
use std::{
    collections::VecDeque,
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use wire::{Wire, RPC_WAIT};

const CLI_VERSIONS: &[&str] = &["0.159.0", "0.159.2"];
const DISABLED: &[&str] = &[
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

fn now() -> Result<i64> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)?
        .as_millis()
        .try_into()?)
}

fn command(executable: &Path, mcp_names: &[String]) -> Result<ProcessCommand> {
    ensure!(
        executable.is_absolute(),
        "Codex executable must be an absolute path"
    );
    let mut spec = ProcessCommand::new(executable);
    spec.args = ["app-server", "--listen", "stdio://"]
        .map(Into::into)
        .to_vec();
    for value in [
        "forced_login_method=\"chatgpt\"",
        "model_provider=\"openai\"",
        "web_search=\"disabled\"",
        "notify=[]",
    ] {
        spec.args.extend(["-c".into(), value.into()]);
    }
    for feature in DISABLED {
        spec.args.extend(["--disable".into(), (*feature).into()]);
    }
    spec.args
        .extend(["--enable".into(), "code_mode_host".into()]);
    for name in mcp_names {
        ensure!(
            !name.is_empty()
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'),
            "unsupported MCP server name in Codex configuration"
        );
        spec.args.extend([
            "-c".into(),
            format!("mcp_servers.{name}.enabled=false").into(),
        ]);
    }
    spec.env_remove = ["OPENAI_API_KEY", "CODEX_API_KEY", "OPENAI_BASE_URL"]
        .map(Into::into)
        .to_vec();
    Ok(spec)
}

fn initialize(wire: &mut Wire) -> Result<()> {
    wire.call(
        "initialize",
        json!({"clientInfo":{"name":"sitta", "version":env!("CARGO_PKG_VERSION")},
        "capabilities":{"experimentalApi":true}}),
        metadata_event,
    )?;
    wire.send(&json!({"method":"initialized"}))
}
fn metadata_event(wire: &mut Wire, value: Value) -> Result<()> {
    wire.deny_request(&value)?;
    ensure!(
        value.get("method").is_some(),
        "unexpected Codex metadata response"
    );
    Ok(())
}

/// Metadata connections never start a provider thread or model turn. Their owned
/// child is killed on every exit path, with its unreaped PID as ownership anchor.
struct MetadataProcess(Option<Child>);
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

fn merge_quota(store: &mut Store, account: &str, quota: CodexQuota) -> Result<CodexQuota> {
    let at = now()?;
    store.merge_provider_snapshot("openai", account, |old| Ok(quota.merge(old, at)))
}

#[derive(Clone, Debug)]
pub struct CodexDiscovery {
    executable: PathBuf,
    mcp_names: Vec<String>,
    pub account: String,
    pub plan: String,
    pub models: Vec<CodexModel>,
    pub quota: CodexQuota,
}
impl CodexDiscovery {
    pub fn capabilities(&self) -> Vec<ModelCapabilities> {
        crate::selection::normalize_capabilities(self.models.iter().map(|model| {
            ModelCapabilities {
                model: ModelId {
                    provider: "openai".into(),
                    account: self.account.clone(),
                    product: "codex".into(),
                    model: model.model.clone(),
                },
                // The current file adapter cannot supervise ultra's delegation.
                effort: EffortSupport::Levels(
                    model
                        .efforts
                        .iter()
                        .filter(|level| level.as_str() != "ultra")
                        .cloned()
                        .collect(),
                ),
            }
        }))
    }
    /// Metadata-only discovery using the official client's existing login.
    /// Persists account quota evidence without model calls or login/config changes.
    pub fn read(store: &mut Store, executable: &Path, workspace: &Path) -> Result<Self> {
        let spec = command(executable, &[])?;
        let mut cmd = Command::new(&spec.program);
        cmd.args(spec.args)
            .current_dir(workspace)
            .process_group(0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for name in spec.env_remove {
            cmd.env_remove(name);
        }
        let mut child = cmd.spawn().context("cannot start Codex discovery")?;
        let wire = Wire::new(
            child.stdin.take().context("missing Codex stdin")?,
            child.stdout.take().context("missing Codex stdout")?,
            child.stderr.take().context("missing Codex stderr")?,
        );
        let _guard = MetadataProcess(Some(child));
        let mut wire = wire?;
        initialize(&mut wire)?;
        let account_value = wire.call(
            "account/read",
            json!({"refreshToken":false}),
            metadata_event,
        )?;
        let (account, plan) = protocol::account(&account_value)?;
        let quota = protocol::quota(
            &account,
            &wire.call("account/rateLimits/read", json!({}), metadata_event)?,
            now()?,
        )?;
        let quota = merge_quota(store, &account, quota)?;
        quota.check_included_usage()?;
        let mut models = Vec::new();
        let mut cursor: Option<String> = None;
        let mut cursors = std::collections::HashSet::new();
        loop {
            let page = wire.call(
                "model/list",
                json!({"cursor":cursor, "limit":100}),
                metadata_event,
            )?;
            models.extend(protocol::models(&page)?);
            cursor = page
                .get("nextCursor")
                .and_then(Value::as_str)
                .map(String::from);
            let Some(ref cursor) = cursor else { break };
            ensure!(
                cursors.insert(cursor.clone()) && models.len() < 10_000,
                "invalid Codex model pagination"
            );
        }
        let config = wire.call(
            "config/read",
            json!({"includeLayers":false}),
            metadata_event,
        )?;
        let mcp_names = config
            .get("config")
            .and_then(|v| v.get("mcp_servers"))
            .and_then(Value::as_object)
            .map(|m| m.keys().cloned().collect())
            .unwrap_or_default();
        Ok(Self {
            executable: executable.into(),
            mcp_names,
            account,
            plan,
            models,
            quota,
        })
    }
}

pub struct CodexAttempt {
    running: Option<RunningProcess>,
    wire: Wire,
    state: CodexState,
    assignment: Assignment,
    policy: Policy,
    effort: String,
    events: VecDeque<CodexEvent>,
    interrupt_id: Option<u64>,
}

impl CodexAttempt {
    pub fn saved(store: &Store, id: i64) -> Result<Option<CodexState>> {
        store.provider_state(id)
    }
    pub fn state(&self) -> &CodexState {
        &self.state
    }

    pub fn connect(store: &mut Store, id: i64, discovery: &CodexDiscovery) -> Result<Self> {
        let attempt = store.attempt(id)?;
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
        let mut running = RunningProcess::spawn(
            store,
            id,
            command(&discovery.executable, &discovery.mcp_names)?,
        )?;
        let wire = Wire::new(
            running.take_stdin().context("missing Codex input")?,
            running.take_stdout().context("missing Codex events")?,
            running.take_stderr().context("missing Codex diagnostics")?,
        )?;
        let mut this = Self {
            running: Some(running),
            wire,
            state: CodexState {
                attempt_id: id,
                cli_version: String::new(),
                account: discovery.account.clone(),
                thread_id: None,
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
            },
            assignment: attempt.assignment,
            policy,
            effort,
            events: VecDeque::new(),
            interrupt_id: None,
        };
        store.save_provider_state(id, &this.state)?;
        initialize(&mut this.wire)?;
        this.refresh_quota(store)?;
        let config = this.rpc(store, "config/read", json!({"includeLayers":false}))?;
        let config = config
            .get("config")
            .context("Codex effective configuration is unavailable")?;
        for feature in DISABLED {
            ensure!(
                config
                    .get("features")
                    .and_then(|v| v.get(*feature))
                    .and_then(Value::as_bool)
                    == Some(false),
                "Codex feature isolation was not applied: {feature}"
            );
        }
        ensure!(
            config
                .pointer("/features/code_mode_host")
                .and_then(Value::as_bool)
                == Some(true),
            "Codex dynamic tool host is unavailable"
        );
        ensure!(
            config
                .get("notify")
                .and_then(Value::as_array)
                .is_some_and(Vec::is_empty),
            "Codex external notification command is still enabled"
        );
        if let Some(servers) = config.get("mcp_servers").and_then(Value::as_object) {
            ensure!(
                servers
                    .values()
                    .all(|v| v.get("enabled").and_then(Value::as_bool) == Some(false)),
                "Codex MCP servers are still enabled"
            );
        }
        let workspace = store.task(attempt.task_id)?.workspace;
        let response = this.rpc(store, "thread/start", json!({"model":this.assignment.model.model,
            "modelProvider":"openai", "cwd":workspace, "ephemeral":true, "approvalPolicy":"never",
            "sandbox":"read-only",
            "allowProviderModelFallback":false, "environments":[{"environmentId":"local","cwd":workspace,"runtimeWorkspaceRoots":[workspace]}], "runtimeWorkspaceRoots":[workspace],
            "dynamicTools":files::specs(),
            "developerInstructions":"Sitta owns this task's planning, permissions, usage and verification. Work only on the supplied request. Use sitta_read_file and sitta_write_file for file work. Native shell, native patch, external tools and delegation are unavailable in this connection. Do not claim independent verification you did not perform."}))?;
        ensure!(
            text(&response, "model")? == this.assignment.model.model
                && text(&response, "modelProvider")? == "openai",
            "Codex selected a different model or provider"
        );
        ensure!(
            Path::new(text(&response, "cwd")?).canonicalize()? == workspace,
            "Codex workspace changed"
        );
        let sandbox = response
            .get("sandbox")
            .context("Codex sandbox is unavailable")?;
        ensure!(
            text(sandbox, "type")? == "readOnly",
            "Codex native tools must remain read-only"
        );
        let thread = response
            .get("thread")
            .context("Codex thread is unavailable")?;
        let cli_version = text(thread, "cliVersion")?;
        ensure!(
            CLI_VERSIONS.contains(&cli_version),
            "unsupported Codex CLI version; protocol validation required"
        );
        this.state.cli_version = cli_version.into();
        this.bind_thread(text(thread, "id")?)?;
        this.state.isolation_verified = true;
        store.save_provider_state(id, &this.state)?;
        Ok(this)
    }

    fn bind_thread(&mut self, id: &str) -> Result<()> {
        ensure!(
            self.state.thread_id.as_ref().is_none_or(|v| v == id),
            "Codex thread identity changed"
        );
        self.state.thread_id = Some(id.into());
        Ok(())
    }

    fn rpc(&mut self, store: &mut Store, method: &str, params: Value) -> Result<Value> {
        let id = self.wire.request(method, params)?;
        self.wait_response(store, id, method)
    }
    fn wait_response(&mut self, store: &mut Store, id: u64, method: &str) -> Result<Value> {
        let deadline = Instant::now() + RPC_WAIT;
        loop {
            let value = self
                .wire
                .next(deadline.saturating_duration_since(Instant::now()))?
                .context("Codex RPC response timed out")?;
            if value.get("method").is_none() && value.get("id").and_then(Value::as_u64) == Some(id)
            {
                return wire::response(value, method);
            }
            self.handle(store, value)?;
            ensure!(Instant::now() < deadline, "Codex RPC response timed out");
        }
    }

    fn refresh_quota(&mut self, store: &mut Store) -> Result<()> {
        let (account, _) =
            protocol::account(&self.rpc(store, "account/read", json!({"refreshToken":false}))?)?;
        ensure!(
            account == self.state.account,
            "Codex authenticated account changed"
        );
        let value = self.rpc(store, "account/rateLimits/read", json!({}))?;
        self.state.quota =
            merge_quota(store, &account, protocol::quota(&account, &value, now()?)?)?;
        // A policy rejection must not hide the observation that caused it.
        store.save_provider_state(self.state.attempt_id, &self.state)?;
        self.state
            .quota
            .authorize(&self.assignment, &self.policy, now()?)
    }

    /// Reuses this connection, but admits each new provider turn with fresh quota.
    pub fn start_turn(&mut self, store: &mut Store, input: &str) -> Result<String> {
        ensure!(!input.trim().is_empty(), "Codex input is empty");
        ensure!(
            !self.state.protocol_failed && self.state.turn_status != Some(TurnStatus::Running),
            "Codex turn cannot start"
        );
        let attempt = store.attempt(self.state.attempt_id)?;
        ensure!(
            attempt.ended_ms.is_none() && attempt.stop_requested.is_none(),
            "attempt cannot accept another turn"
        );
        self.refresh_quota(store)?;
        let previous = self.state.clone();
        self.state.turn_id = None;
        self.state.usage_turn_id = None;
        self.state.turn_status = Some(TurnStatus::Running);
        self.state.background_cleaned = false;
        self.state.turns_started = self
            .state
            .turns_started
            .checked_add(1)
            .context("Codex turn count overflow")?;
        let params = json!({"threadId":self.state.thread_id,
            "input":[{"type":"text","text":input}], "model":self.assignment.model.model,
            "effort":self.effort, "serviceTierForTurn":"default"});
        let mut sent = false;
        let submitted = store.activate_provider_turn(
            attempt.id,
            &self.state,
            &self.policy,
            &self.state.quota.observations,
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
        let response = submitted.and_then(|id| self.wait_response(store, id, "turn/start"));
        match response {
            Ok(value) => {
                let turn = value.get("turn").context("Codex turn is unavailable")?;
                self.bind_turn(text(turn, "id")?)?;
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

    fn bind_turn(&mut self, id: &str) -> Result<()> {
        ensure!(
            self.state.turn_id.as_ref().is_none_or(|v| v == id),
            "unexpected Codex turn identity"
        );
        self.state.turn_id = Some(id.into());
        Ok(())
    }

    pub fn next_event(&mut self, store: &mut Store, wait: Duration) -> Result<Option<CodexEvent>> {
        let deadline = Instant::now() + wait;
        loop {
            if let Some(event) = self.events.pop_front() {
                return Ok(Some(event));
            }
            let value = match self
                .wire
                .next(deadline.saturating_duration_since(Instant::now()))
            {
                Ok(Some(value)) => value,
                Ok(None) => return Ok(None),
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
                return Ok(None);
            }
        }
    }

    fn emit(&mut self, event: CodexEvent) -> Result<()> {
        ensure!(
            self.events.len() < 64,
            "Codex consumer did not drain normalized events"
        );
        self.events.push_back(event);
        Ok(())
    }

    fn handle(&mut self, store: &mut Store, value: Value) -> Result<()> {
        if value.get("method").and_then(Value::as_str) == Some("item/tool/call") {
            return self.file_tool(store, value);
        }
        if self.wire.deny_request(&value)? {
            self.emit(CodexEvent::RequestDenied {
                method: text(&value, "method")?.into(),
            })?;
            return Ok(());
        }
        if value.get("method").is_none() {
            ensure!(
                value.get("id").and_then(Value::as_u64) == self.interrupt_id
                    && self.interrupt_id.is_some(),
                "unexpected Codex response"
            );
            wire::response(value, "turn/interrupt")?;
            self.interrupt_id = None;
            return Ok(());
        }
        let method = text(&value, "method")?;
        let params = value.get("params").unwrap_or(&Value::Null);
        // This connection belongs to one attempt. Stale/foreign progress can
        // be ignored, but evidence of an unexpected writer cannot be ignored.
        if matches!(method, "item/started" | "item/completed") {
            let item = params.get("item").context("missing Codex item")?;
            let permitted = match text(item, "type")? {
                "dynamicToolCall" => item
                    .get("tool")
                    .and_then(Value::as_str)
                    .is_some_and(files::known),
                "agentMessage" | "userMessage" | "reasoning" | "plan" | "contextCompaction" => true,
                _ => false,
            };
            if !permitted {
                self.state.external_writers_possible = true;
                store.save_provider_state(self.state.attempt_id, &self.state)?;
                return self.interrupt(store, Outcome::Fallback);
            }
        }
        let mut state_changed = false;
        if method == "thread/started" {
            self.bind_thread(text(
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
            self.state.quota = store.merge_provider_snapshot(
                "openai",
                &self.state.account,
                |old: Option<CodexQuota>| {
                    let mut snapshot = old.context("Codex account quota snapshot is missing")?;
                    snapshot.update_bucket(&self.state.account, quota, now()?)?;
                    Ok(snapshot)
                },
            )?;
            let blocked = self
                .state
                .quota
                .authorize(&self.assignment, &self.policy, now()?)
                .is_err();
            self.emit(CodexEvent::Quota(self.state.quota.clone()))?;
            if blocked && self.state.turn_status == Some(TurnStatus::Running) {
                self.interrupt(store, Outcome::Fallback)?;
            }
            state_changed = true;
        } else if method == "hook/started" {
            self.state.external_writers_possible = true;
            self.interrupt(store, Outcome::Fallback)?;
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
                    | "item/started"
                    | "item/completed"
            ) {
                ensure!(
                    thread.is_some() && thread == self.state.thread_id.as_deref(),
                    "Codex event lacks its thread identity"
                );
            }
            match method {
                "turn/started" | "turn/completed" => {
                    let turn = params.get("turn").context("missing Codex turn event")?;
                    let id = text(turn, "id")?;
                    if method == "turn/completed" && self.state.turn_id.as_deref() != Some(id) {
                        return Ok(());
                    }
                    self.bind_turn(id)?;
                    let status = protocol::turn_status(text(turn, "status")?)?;
                    ensure!(
                        (method == "turn/started") == (status == TurnStatus::Running),
                        "inconsistent Codex turn event"
                    );
                    self.state.turn_status = Some(status.clone());
                    state_changed = true;
                    self.emit(CodexEvent::Turn {
                        id: id.into(),
                        status,
                    })?;
                    if method == "turn/started" {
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
                    let usage = protocol::usage(
                        self.state
                            .thread_id
                            .as_deref()
                            .context("missing Codex thread")?,
                        &self.assignment.model.model,
                        params
                            .get("tokenUsage")
                            .context("missing Codex usage event")?,
                    )?;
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
                    self.emit(CodexEvent::Usage(usage))?;
                }
                "turn/plan/updated" => {
                    if params.get("turnId").and_then(Value::as_str) != self.state.turn_id.as_deref()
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
                            let step = text(v, "step")?;
                            ensure!(step.len() <= 4096, "Codex plan step exceeds size limit");
                            Ok((step.to_owned(), text(v, "status")?.to_owned()))
                        })
                        .collect::<Result<_>>()?;
                    self.emit(CodexEvent::Plan(self.state.plan.clone()))?;
                    state_changed = true;
                }
                "item/agentMessage/delta" => {
                    if params.get("turnId").and_then(Value::as_str) != self.state.turn_id.as_deref()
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
                    ensure!(delta.len() <= 64 * 1024, "Codex message exceeds size limit");
                    self.emit(CodexEvent::Message {
                        item_id: text(params, "itemId")?.into(),
                        text: delta.into(),
                        complete: false,
                        final_answer: false,
                    })?;
                }
                "item/started" | "item/completed" => {
                    if params.get("turnId").and_then(Value::as_str) != self.state.turn_id.as_deref()
                    {
                        return Ok(());
                    }
                    let item = params.get("item").context("missing Codex item")?;
                    let id = text(item, "id")?;
                    match text(item, "type")? {
                        "agentMessage" if method == "item/completed" => {
                            let message = item
                                .get("text")
                                .and_then(Value::as_str)
                                .context("missing Codex message")?;
                            ensure!(
                                message.len() <= 64 * 1024,
                                "Codex message exceeds size limit"
                            );
                            self.emit(CodexEvent::Message {
                                item_id: id.into(),
                                text: message.into(),
                                complete: true,
                                final_answer: item.get("phase").and_then(Value::as_str)
                                    == Some("final_answer"),
                            })?;
                        }
                        _ => {} // Other permitted item types carry no saved progress.
                    }
                }
                _ => {} // Unused metadata/deltas are never interpreted as task instructions.
            }
        }
        if state_changed {
            store.save_provider_state(self.state.attempt_id, &self.state)?;
        }
        Ok(())
    }

    fn file_tool(&mut self, store: &mut Store, value: Value) -> Result<()> {
        let id = value
            .get("id")
            .filter(|v| v.is_string() || v.is_u64())
            .context("invalid Codex tool request ID")?;
        let params = value
            .get("params")
            .context("missing Codex tool parameters")?;
        ensure!(
            self.state.turn_status == Some(TurnStatus::Running)
                && !self.state.protocol_failed
                && params.get("threadId").and_then(Value::as_str)
                    == self.state.thread_id.as_deref()
                && params.get("turnId").and_then(Value::as_str) == self.state.turn_id.as_deref(),
            "Codex tool request does not belong to the active turn"
        );
        if let Err(error) = self
            .state
            .quota
            .authorize(&self.assignment, &self.policy, now()?)
        {
            self.interrupt(store, Outcome::Fallback)?;
            self.emit(CodexEvent::Quota(self.state.quota.clone()))?;
            return self.wire.send(&json!({"id":id,"result":{"success":false,"contentItems":[{
                "type":"inputText","text":format!("정책을 다시 확인해야 하므로 실행을 중단합니다: {error}")}]}}));
        }
        let name = text(params, "tool")?;
        let args = params
            .get("arguments")
            .context("missing Codex tool arguments")?;
        let result = (|| -> Result<Value> {
            ensure!(
                files::known(name) && params.get("namespace").is_none_or(Value::is_null),
                "unsupported Codex file tool"
            );
            let path = text(args, "path")?;
            let changed = (name == "sitta_write_file").then_some(path);
            let result = store.provider_file_tool(self.state.attempt_id, changed, |workspace| {
                files::run(workspace, name, args)
            })?;
            if changed.is_some() {
                self.emit(CodexEvent::FileChange {
                    paths: vec![path.into()],
                })?;
            }
            Ok(result)
        })();
        let success = result.is_ok();
        let output = match result {
            Ok(value) => serde_json::to_string(&value)?,
            Err(error) => format!("File tool rejected: {error}"),
        };
        self.wire.send(&json!({"id":id,"result":{"success":success,"contentItems":[{"type":"inputText","text":output}]}}))
    }

    /// Saves cancellation before sending even the protocol-level interrupt.
    /// The acknowledgement is not completion; continue pumping to turn/completed.
    pub fn interrupt(&mut self, store: &mut Store, outcome: Outcome) -> Result<()> {
        store.request_stop(self.state.attempt_id, outcome)?;
        if self.state.turn_status == Some(TurnStatus::Running) && self.interrupt_id.is_none() {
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
        ensure!(
            self.state.turn_status != Some(TurnStatus::Running),
            "Codex turn is still active; interrupt and observe completion first"
        );
        ensure!(self.running.is_some(), "Codex attempt is already closed");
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
            && terminals.as_ref().is_ok_and(|v| {
                v.get("data")
                    .and_then(Value::as_array)
                    .is_some_and(Vec::is_empty)
                    && v.get("nextCursor").is_none_or(Value::is_null)
            });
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
        let mut provider = ProviderStop { attempt_id:Some(self.state.attempt_id),
            provider_finished:idle && !self.state.protocol_failed,
            external_writers_stopped:self.state.isolation_verified && self.state.background_cleaned
                && !self.state.external_writers_possible,
            detail:"validated file-only Codex connection; terminal turn, idle thread and background cleanup checked separately".into() };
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
        self.wire.close_input();
        let deadline = Instant::now() + RPC_WAIT;
        while Instant::now() < deadline {
            if self
                .running
                .as_mut()
                .context("missing Codex process")?
                .poll(store)?
                .is_some()
                && self.wire.output_closed()
            {
                provider.provider_finished &= !self.state.protocol_failed
                    && self.state.turn_status != Some(TurnStatus::Running);
                provider.external_writers_stopped &= !self.state.external_writers_possible;
                if self.state.turn_status == Some(TurnStatus::Completed)
                    && self.state.usage_turn_id == self.state.turn_id
                    && provider.provider_finished
                    && provider.external_writers_stopped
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
                return self
                    .running
                    .take()
                    .context("missing Codex process")?
                    .finish(store, provider);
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

#[cfg(test)]
mod tests;
