//! Claude's native turn: the tools and extensions a run starts with, its
//! permission requests and tool events, and quota enforcement while it runs.
//! A standalone Chat keeps the built-ins that task roles lose, and a resumed
//! session keeps the exclusion it started with. Stale usage metadata is read
//! again without dropping the turn or its pending approvals; a real quota
//! denial is recorded before the stop.
use super::{
    ensure, json, rpc_wait, subagents, AgentStop, AgentTool, AgentToolRun, AgentToolStatus,
    ApprovalDecision, BTreeMap, ClaudeAttempt, ClaudeEvent, Context, Instant, Outcome,
    ProcessCommand, Result, StopScope, Store, TurnStatus, Value, VecDeque,
};
use crate::claude::protocol;

/// Provider context plus a connection-local identity. Never reconstruct approval
/// from saved JSON or a model response; answer the exact emitted request.
#[derive(Clone, Debug, PartialEq)]
pub struct ClaudeApproval {
    identity: String,
    pub request_id: String,
    pub attempt_id: i64,
    pub turn_id: String,
    pub params: Value,
}

#[cfg(test)]
impl ClaudeApproval {
    /// A request for tests outside the adapter, which never sees one emitted.
    pub(crate) fn fixture(params: Value) -> Self {
        Self {
            identity: "fixture".into(),
            request_id: "fixture-request".into(),
            attempt_id: 42,
            turn_id: "fixture-turn".into(),
            params,
        }
    }
}

#[derive(Default)]
pub(super) struct NativeState {
    approvals: Vec<ClaudeApproval>,
    pub(super) quota_retry_after: Option<Instant>,
    pub(super) tools: BTreeMap<String, Tool>,
    pub(super) children: BTreeMap<String, String>,
    // The CLI can publish its task inventory before task_started. Preserve
    // unmatched IDs until the execution is correlated; an empty later snapshot
    // alone is not terminal evidence.
    pub(super) unlinked_tasks: std::collections::HashSet<String>,
    pub(super) background: std::collections::HashSet<String>,
    // Keep task and delegation IDs together for late informational frames.
    pub(super) retired_children: VecDeque<(String, String)>,
    pub(super) stop_requests: BTreeMap<String, String>,
}
pub(super) struct Tool {
    pub(super) name: String,
    pub(super) input: Value,
    pub(super) permission: Option<bool>,
    pub(super) run: Option<AgentToolRun>,
    pub(super) parent: Option<String>,
    // Bremen sent `stop_task` for this tool's background task. Unlike
    // `stop_requests`, it outlives the acknowledgment until the task ends.
    pub(super) stopped: bool,
}

/// The text appended to Claude's default system prompt: the app's lead-in and
/// the task rules that hold for every call of this execution. The system
/// prompt is the layer Claude Code caches ahead of the project context and
/// the conversation, and a resumed conversation keeps the prompt it started
/// with until compaction.
pub(super) fn system_prompt_addition(rules: &str, disallowed: &[impl AsRef<str>]) -> String {
    let tools = if excludes(disallowed, "Agent") {
        "Use Bremen's role tools for delegation, questions, plans and completion. Use the platform's reading tools, skills and integrations within the assigned role and user authorization."
    } else if !disallowed.is_empty() {
        "Use the platform's tools, skills, integrations and internal delegation within the assigned role and user authorization, and report the results to Bremen."
    } else {
        "Use the platform's tools, skills, integrations and internal delegation within the assigned role and user authorization."
    };
    format!("The host coordinates this task's team, usage and handoffs. {tools} Follow existing permission settings and approval requests. Report actual results separately from your assessment. A review or read-only role must remain read-only.\n\n{rules}")
}

// The product contract states this rule and leaves the names to this list,
// which changes with Claude Code versions. Three groups:
// - Overlap with Bremen's role tools: Artifact*, Workflow, ScheduleWakeup,
//   ReportFindings, and Agent (the Lead delegates through Bremen's roles).
// - Reach outside the task's team: ListAgents and SendMessage reach the
//   user's other Claude sessions on this Mac and Remote Control sessions.
// - Command execution (Bash, Monitor): see the note on those entries below.
// Keep this a denylist so new built-ins and user extensions remain available
// by default.
pub(super) const LEAD_DISALLOWED_TOOLS: &[&str] = &[
    "Artifact",
    "ArtifactCheck",
    "ArtifactComments",
    "ArtifactData",
    "Workflow",
    "ScheduleWakeup",
    "Agent",
    "ListAgents",
    "SendMessage",
    "ReportFindings",
    // The Task Lead leaves builds and tests to `work` roles and reads their
    // saved commands, exit codes and output through `team_history`, so it
    // runs no command. Without Bash, Claude offers Glob and Grep.
    "Bash",
    "Monitor",
];

// Team roles (not a role working alone) lose the same set except Agent, Bash
// and Monitor. They keep platform subagents and command tools for their
// assigned work.
// Without ListAgents and SendMessage, a role cannot continue a running
// subagent, but Agent still returns each subagent's result.
pub(super) const ROLE_DISALLOWED_TOOLS: &[&str] = &[
    "Artifact",
    "ArtifactCheck",
    "ArtifactComments",
    "ArtifactData",
    "Workflow",
    "ScheduleWakeup",
    "ListAgents",
    "SendMessage",
    "ReportFindings",
];

/// The exclusion a new session starts with.
pub(super) fn disallowed_tools(lead: bool, role: bool) -> Vec<String> {
    let tools = if lead {
        LEAD_DISALLOWED_TOOLS
    } else if role {
        ROLE_DISALLOWED_TOOLS
    } else {
        &[]
    };
    tools.iter().map(ToString::to_string).collect()
}

/// The exclusion a session started with, which it keeps on resume. Sessions
/// saved before the list was stored get the lists in use then.
pub(super) fn saved_disallowed_tools(state: &super::ClaudeState) -> Vec<String> {
    if let Some(tools) = &state.disallowed_tools {
        return tools.clone();
    }
    let tools: &[&str] = if state.lead_tools_restricted {
        &[
            "Artifact",
            "ArtifactCheck",
            "ArtifactComments",
            "ArtifactData",
            "Workflow",
            "ScheduleWakeup",
            "Agent",
            "ListAgents",
            "SendMessage",
            "ReportFindings",
        ]
    } else if state.role_tools_restricted {
        &[
            "Artifact",
            "ArtifactCheck",
            "ArtifactComments",
            "ArtifactData",
            "Workflow",
            "ScheduleWakeup",
            "ListAgents",
            "SendMessage",
            "ReportFindings",
        ]
    } else {
        &[]
    };
    tools.iter().map(ToString::to_string).collect()
}

fn excludes(disallowed: &[impl AsRef<str>], name: &str) -> bool {
    disallowed.iter().any(|tool| tool.as_ref() == name)
}

fn tool_scope(disallowed: &[impl AsRef<str>]) -> &'static str {
    if excludes(disallowed, "Agent") {
        "Task Lead"
    } else {
        "Task role"
    }
}

pub(super) fn restrict_tools(spec: &mut ProcessCommand, disallowed: &[impl AsRef<str>]) {
    // Bare names remove definitions from Claude's context. --allowedTools
    // would grant permissions, and --tools would replace the inherited set.
    let names: Vec<&str> = disallowed.iter().map(AsRef::as_ref).collect();
    spec.args
        .extend(["--disallowedTools".into(), names.join(",").into()]);
}

pub(super) fn verify_tool_rules(value: &Value, disallowed: &[impl AsRef<str>]) -> Result<()> {
    let rules = value
        .pointer("/state/rules")
        .and_then(Value::as_array)
        .context("Claude Code's permission rules are unavailable")?;
    let scope = tool_scope(disallowed);
    for name in disallowed.iter().map(AsRef::as_ref) {
        ensure!(
            rules.iter().any(|rule| rule["behavior"] == "deny"
                && rule["source"] == "cliArg"
                && rule["rule"] == name
                && rule.get("notInEffect").is_none_or(|value| value == false)),
            "Claude Code does not apply the {scope} tool exclusion for {name}"
        );
    }
    Ok(())
}

pub(super) fn verify_tools(value: &Value, disallowed: &[impl AsRef<str>]) -> Result<()> {
    let tools = value
        .as_array()
        .context("The Claude tool list is unavailable")?;
    let scope = tool_scope(disallowed);
    for tool in tools {
        let name = tool.as_str().context("Invalid Claude tool name")?;
        // system/init uses the compatibility name Task for Agent.
        ensure!(
            !(name == "Task" && excludes(disallowed, "Agent")) && !excludes(disallowed, name),
            "Claude Code exposed the excluded {scope} tool {name}"
        );
    }
    Ok(())
}

/// `addition` is the whole text appended to the system prompt.
pub(super) fn configure(spec: &mut ProcessCommand, addition: &str) -> Result<()> {
    for flag in [
        "--tools",
        "--permission-mode",
        "--allowedTools",
        "--setting-sources",
        "--mcp-config",
    ] {
        if let Some(index) = spec.args.iter().position(|v| v == flag) {
            spec.args.drain(index..=index + 1);
        }
    }
    spec.args.retain(|v| {
        ![
            "--safe-mode",
            "--restricted",
            "--disable-slash-commands",
            "--strict-mcp-config",
        ]
        .iter()
        .any(|flag| v == flag)
    });
    spec.args
        .extend(["--append-system-prompt".into(), addition.into()]);
    let index = spec
        .args
        .iter()
        .position(|v| v == "--settings")
        .context("missing Claude settings")?
        + 1;
    let mut settings: Value =
        serde_json::from_str(spec.args[index].to_str().context("invalid settings")?)?;
    let object = settings
        .as_object_mut()
        .context("Claude settings must be an object")?;
    for key in ["disableAllHooks", "autoMemoryEnabled", "enabledPlugins"] {
        object.remove(key);
    }
    spec.args[index] = serde_json::to_string(&settings)?.into();
    spec.args.extend([
        "--permission-prompt-tool".into(),
        "stdio".into(),
        "--forward-subagent-text".into(),
    ]);
    spec.env_remove.retain(|key| {
        matches!(
            key.to_str(),
            Some(
                "ANTHROPIC_API_KEY"
                    | "ANTHROPIC_AUTH_TOKEN"
                    | "ANTHROPIC_BASE_URL"
                    | "ANTHROPIC_MODEL"
                    | "CLAUDE_CODE_USE_BEDROCK"
                    | "CLAUDE_CODE_USE_VERTEX"
                    | "CLAUDE_CODE_USE_FOUNDRY"
                    | "CLAUDE_CODE_OAUTH_TOKEN"
                    | "CLAUDE_CONFIG_DIR"
                    | "CLAUDECODE"
            )
        )
    });
    for key in [
        "CLAUDE_CODE_DISABLE_ADVISOR_TOOL",
        "CLAUDE_CODE_DISABLE_WORKFLOWS",
    ] {
        spec.env.remove(std::ffi::OsStr::new(key));
    }
    // Each task run is a new process, and an MCP server or claude.ai
    // connector that connects after the first request is announced as
    // removed and then added again in every resumed session. Wait for them,
    // up to Claude Code's connect timeout (MCP_CONNECT_TIMEOUT_MS, 5 seconds
    // by default).
    spec.env
        .insert("MCP_CONNECTION_NONBLOCKING".into(), "0".into());
    Ok(())
}

/// Exclude user extensions without removing settings sources, instruction files,
/// or hooks registered in settings. Plugin-owned hooks leave with their plugin.
/// The SDK team server is registered separately by `initialize`.
pub(super) fn isolate_extensions(
    spec: &mut ProcessCommand,
    workspace: &std::path::Path,
) -> Result<()> {
    let mut list = spec.clone();
    list.args = ["plugin", "list", "--json"].map(Into::into).to_vec();
    let inventory: Value =
        serde_json::from_str(&crate::providers::compatibility::output(list, workspace)?)?;
    let disabled = disabled_plugins(&inventory)?;
    let index = spec
        .args
        .iter()
        .position(|arg| arg == "--settings")
        .context("missing Claude settings")?
        + 1;
    let mut settings: Value = serde_json::from_str(
        spec.args[index]
            .to_str()
            .context("invalid Claude settings")?,
    )?;
    settings["enabledPlugins"] = disabled;
    spec.args[index] = serde_json::to_string(&settings)?.into();
    spec.args.extend([
        "--disable-slash-commands".into(),
        "--strict-mcp-config".into(),
        "--mcp-config".into(),
        r#"{"mcpServers":{}}"#.into(),
    ]);
    Ok(())
}

fn disabled_plugins(inventory: &Value) -> Result<Value> {
    let mut disabled = serde_json::Map::new();
    for plugin in inventory
        .as_array()
        .context("Claude plugin inventory is unavailable")?
    {
        let id = plugin
            .get("id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .context("Claude plugin identity is missing")?;
        // Built-in instruction support is not a user plugin.
        if !id.ends_with("@builtin") {
            disabled.insert(id.into(), Value::Bool(false));
        }
    }
    Ok(Value::Object(disabled))
}

pub(super) fn validate_extension_settings(settings: &Value) -> Result<()> {
    let plugins = settings
        .pointer("/effective/enabledPlugins")
        .and_then(Value::as_object)
        .context("Claude plugin settings are unavailable")?;
    ensure!(
        plugins
            .iter()
            .all(|(id, enabled)| id.ends_with("@builtin") || enabled == &Value::Bool(false)),
        "Claude kept a user plugin enabled while task extensions are disabled"
    );
    Ok(())
}

pub(super) fn validate_mcp(value: &Value, inherit_extensions: bool) -> Result<()> {
    let servers = value
        .get("mcpServers")
        .and_then(Value::as_array)
        .context("Claude MCP status is unavailable")?;
    ensure!(
        inherit_extensions
            || servers
                .iter()
                .all(|server| server["name"] == crate::role_tools::SERVER
                    && server
                        .get("config")
                        .filter(|config| !config.is_null())
                        .is_none_or(|config| config["type"] == "sdk")),
        "Claude loaded an external MCP server while task extensions are disabled"
    );
    Ok(())
}

fn clipped(text: &str) -> String {
    let mut end = text.len().min(16 * 1024);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].into()
}

/// Claude Code's id prefix for a tool call a plugin made, not the model.
const PLUGIN_CALL: &str = "toolu_plugin_";

/// Hook events whose long runs Claude Code reports with a heartbeat.
const HEARTBEAT_HOOKS: [&str; 7] = [
    "UserPromptSubmit",
    "PreToolUse",
    "PostToolUse",
    "PostToolUseFailure",
    "Stop",
    "PreCompact",
    "PostCompact",
];

/// Since 2.1.323 Claude Code beats on a long hook as
/// `hook-<event>-<run id>-heartbeat-<n>` with `heartbeat: true`, the event as
/// `tool_name` and the hook run (not a tool) as parent. It reports elapsed
/// time only and can arrive before `init`.
fn is_hook_heartbeat(value: &Value, id: &str, parent: Option<&str>) -> bool {
    let (Some(parent), Some(event)) = (parent, value.get("tool_name").and_then(Value::as_str))
    else {
        return false;
    };
    value.get("heartbeat").and_then(Value::as_bool) == Some(true)
        && HEARTBEAT_HOOKS.contains(&event)
        && id
            .strip_prefix("hook-")
            .and_then(|rest| rest.strip_prefix(event))
            .and_then(|rest| rest.strip_prefix('-'))
            .and_then(|rest| rest.strip_prefix(parent))
            .and_then(|rest| rest.strip_prefix("-heartbeat-"))
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

impl ClaudeAttempt {
    pub(super) fn refresh_native_quota(&mut self, store: &mut Store) -> Result<bool> {
        if self.state.turn_status != Some(TurnStatus::Running)
            || self.state.protocol_failed
            || self
                .native
                .quota_retry_after
                .is_some_and(|at| Instant::now() < at)
            || !self
                .state
                .quota
                .refresh_required(&self.assignment, &self.policy, super::now()?)
            || store
                .attempt(self.state.attempt_id)?
                .stop_requested
                .is_some()
        {
            return Ok(false);
        }
        if let Err(error) = self.refresh_quota_observation(store) {
            self.state.protocol_failed = true;
            store.save_provider_state(self.state.attempt_id, &self.state)?;
            return Err(error);
        }
        self.emit(ClaudeEvent::Quota(self.state.quota.clone()));
        self.enforce_native_quota(store)?;
        // Product decision: incomplete cached metadata retries at the ordinary
        // usage freshness interval, without spinning or cancelling approvals.
        self.native.quota_retry_after = self
            .state
            .quota
            .refresh_required(&self.assignment, &self.policy, super::now()?)
            .then(|| {
                Instant::now()
                    + std::time::Duration::from_millis(
                        crate::policy::DEFAULT_QUOTA_MAX_AGE_MS as u64,
                    )
            });
        Ok(true)
    }

    pub(super) fn enforce_native_quota(&mut self, store: &mut Store) -> Result<()> {
        if self.state.turn_status == Some(TurnStatus::Running) {
            if let Err(error) =
                self.state
                    .quota
                    .authorize(&self.assignment, &self.policy, super::now()?)
            {
                if self.state.quota.blocked || !error.is::<crate::policy::QuotaRefreshRequired>() {
                    store.record_quota_stop(self.state.attempt_id, &error)?;
                    self.interrupt(store, Outcome::Fallback)?;
                }
            }
        }
        Ok(())
    }

    pub(crate) fn message_boundary_ready(&self, _store: &Store) -> Result<bool> {
        // Wait for observed calls; a helper can remain open while its child
        // is waiting for a platform approval.
        Ok(!self
            .native
            .tools
            .values()
            .any(|tool| tool.permission != Some(false) && !subagents::is_tool(&tool.name)))
    }

    pub(crate) fn pending_approval_count(&self) -> usize {
        self.native.approvals.len()
    }

    pub(crate) fn pending_approval(&self) -> Option<&ClaudeApproval> {
        self.native.approvals.first()
    }

    pub(super) fn native_assistant(&mut self, store: &mut Store, value: &Value) -> Result<()> {
        self.check_session(value)?;
        if self.retired_child_tail(value)? {
            return Ok(());
        }
        let parent = self.child_parent(value)?;
        ensure!(
            self.state.turn_status == Some(TurnStatus::Running) || parent.is_some(),
            "The Claude response does not belong to the current execution"
        );
        if let Some(model) = value.pointer("/message/model").and_then(Value::as_str) {
            ensure!(
                parent.is_some() || model == self.assignment.model.model,
                "Claude responded with a different model"
            );
        }
        self.completed_display(value)?;
        let blocks = value
            .pointer("/message/content")
            .and_then(Value::as_array)
            .context("The Claude response has no content")?;
        for block in blocks {
            if block.get("type").and_then(Value::as_str) != Some("tool_use") {
                if let (Some(parent), Some(text)) =
                    (&parent, block.get("text").and_then(Value::as_str))
                {
                    self.child_progress(parent, text.into())?;
                }
                continue;
            }
            ensure!(
                !self.turn_closed() && self.state.turn_status == Some(TurnStatus::Running),
                "A Claude tool arrived after its parent turn ended"
            );
            let name = protocol::text(block, "name")?;
            let id = protocol::text(block, "id")?;
            let input = block
                .get("input")
                .filter(|v| v.is_object())
                .context("Claude tool arguments are missing")?;
            // Kept until the tool ends, to match its approval. A Write of a
            // large generated file must not end the turn, so the bound sits
            // above what one model reply can hold.
            ensure!(
                serde_json::to_vec(input)?.len() <= 1024 * 1024,
                "Claude tool arguments are too large"
            );
            ensure!(
                id.len() <= 1024
                    && self.native.tools.len() < 64
                    && !self.native.tools.contains_key(id),
                "Duplicate Claude tool request or tool retention limit exceeded"
            );
            let workspace = store
                .task(store.attempt(self.state.attempt_id)?.task_id)?
                .workspace;
            let tool = match name {
                "Bash" => {
                    // The record keeps the start of a long command, such as
                    // a heredoc that writes a file; the CLI runs all of it.
                    let (command, _) =
                        crate::timeline::clip(protocol::text(input, "command")?, 64 * 1024);
                    Some(AgentTool::Command {
                        command,
                        directory: workspace.to_string_lossy().into(),
                        exit_code: None,
                        output: None,
                        output_truncated: false,
                    })
                }
                "Write" | "Edit" => Some(AgentTool::FileChange {
                    paths: vec![protocol::text(input, "file_path")?.into()],
                }),
                "Agent" | "Task" => Some(self.subagent_tool(input)),
                _ => None,
            };
            if tool.is_none()
                && !name
                    .strip_prefix("mcp__app_team__")
                    .is_some_and(|name| self.tools.hides(name))
            {
                store.observe_native_tool(
                    self.state.attempt_id,
                    self.state.turn_id.as_deref().unwrap_or_default(),
                    id,
                    name,
                    input,
                    AgentToolStatus::Running,
                )?;
            }
            let run = tool
                .map(|tool| {
                    store.record_agent_tool(AgentToolRun {
                        started_ms: None,
                        ended_ms: None,
                        display: None,
                        id: 0,
                        attempt_id: self.state.attempt_id,
                        turn_id: self
                            .state
                            .turn_id
                            .clone()
                            .context("The Claude turn number is missing")?,
                        item_id: id.into(),
                        status: AgentToolStatus::Running,
                        tool,
                    })
                })
                .transpose()?;
            if let Some(run) = &run {
                self.emit(ClaudeEvent::Tool(run.clone()));
            }
            self.native.tools.insert(
                id.into(),
                Tool {
                    name: name.into(),
                    input: input.clone(),
                    permission: None,
                    run,
                    parent: parent.clone(),
                    stopped: false,
                },
            );
            if let Some(parent) = &parent {
                self.child_progress(
                    parent,
                    format!(
                        "{name} · {}",
                        input
                            .get("file_path")
                            .or_else(|| input.get("pattern"))
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                    ),
                )?;
            }
        }
        Ok(())
    }

    pub(super) fn native_permission(
        &mut self,
        store: &mut Store,
        id: &str,
        params: &Value,
    ) -> Result<()> {
        let running = self.state.turn_status == Some(TurnStatus::Running);
        ensure!(
            self.state.isolation_verified && !self.state.protocol_failed,
            "The Claude tool request does not belong to the current primary execution"
        );
        let key = protocol::text(params, "tool_use_id")?;
        self.check_child_permission(key, params)?;
        let tool = self
            .native
            .tools
            .get(key)
            .context("The Claude response does not match the approval request")?;
        ensure!(
            tool.name == protocol::text(params, "tool_name")?
                && params.get("input") == Some(&tool.input)
                && tool.permission.is_none()
                && !self.native.approvals.iter().any(|p| p
                    .params
                    .get("tool_use_id")
                    .and_then(Value::as_str)
                    == Some(key))
                && self.native.approvals.len() < 64,
            "The Claude approval request changed or was duplicated"
        );
        // A background child can outlive its parent's turn until it is
        // settled. Nobody can answer the request of a tool it announced
        // earlier, so that request is denied; anything else still fails.
        ensure!(
            running || tool.parent.is_some(),
            "The Claude tool request does not belong to the current primary execution"
        );
        if !running {
            self.native
                .tools
                .get_mut(key)
                .context("The Claude tool record is missing")?
                .permission = Some(false);
            return self.wire.reply(
                id,
                json!({"behavior":"deny","message":"The parent turn has ended","toolUseID":key}),
            );
        }
        if tool
            .name
            .strip_prefix("mcp__app_team__")
            .is_some_and(|name| self.tools.contains(name))
        {
            let attempt = store.attempt(self.state.attempt_id)?;
            // A waiting message stops the Lead at its next call. A role call
            // or a direct turn keeps its tools: the message waits for it.
            let lead = attempt.is_lead();
            let allow = tool.parent.is_none()
                && attempt.stop_requested.is_none()
                && (!lead || store.pending_messages(attempt.task_id)? == 0);
            let response = if allow {
                json!({"behavior":"allow","updatedInput":tool.input,"toolUseID":key})
            } else {
                json!({"behavior":"deny","message":"Only the active lead can call team tools","toolUseID":key})
            };
            self.native
                .tools
                .get_mut(key)
                .context("The Claude tool record is missing")?
                .permission = Some(allow);
            return self.wire.reply(id, response);
        }
        let request = ClaudeApproval {
            identity: crate::identity::fresh()?,
            request_id: id.into(),
            attempt_id: self.state.attempt_id,
            turn_id: self
                .state
                .turn_id
                .clone()
                .context("The Claude turn number is missing")?,
            params: params.clone(),
        };
        self.native.approvals.push(request.clone());
        store.save_provider_state(self.state.attempt_id, &self.state)?;
        self.emit(ClaudeEvent::Approval(request));
        Ok(())
    }

    /// `ApprovalPendingInput` means no answer was sent: poll events, then retry
    /// the same decision while this exact request remains pending.
    pub fn answer_approval(
        &mut self,
        store: &mut Store,
        request: &ClaudeApproval,
        decision: ApprovalDecision,
    ) -> Result<()> {
        self.answer_approval_content(store, request, decision, None)
    }
    pub fn answer_approval_content(
        &mut self,
        store: &mut Store,
        request: &ClaudeApproval,
        decision: ApprovalDecision,
        content: Option<&Value>,
    ) -> Result<()> {
        self.answer_approval_labeled(store, request, decision, content, None)
    }

    /// As `answer_approval_content`, recording `label` as the answer instead
    /// of the chosen option's own, as for a request the task's push
    /// permission answered.
    pub(crate) fn answer_approval_labeled(
        &mut self,
        store: &mut Store,
        request: &ClaudeApproval,
        mut decision: ApprovalDecision,
        content: Option<&Value>,
        label: Option<&'static str>,
    ) -> Result<()> {
        let question = request.params["tool_name"] == "AskUserQuestion";
        let requested = decision;
        let mut answered = None;
        if question {
            super::question_input(&request.params, decision, content)?;
        } else if let Some(content) = content {
            let choice = super::approval_choice_response(&request.params, content)?;
            ensure!(
                choice.decision == decision,
                "The platform response changed its approval decision"
            );
            answered = label.or(choice.answered);
        }
        store.refresh_policy(
            store.attempt(self.state.attempt_id)?.task_id,
            &mut self.policy,
        )?;
        if decision == ApprovalDecision::Approve {
            if let Err(error) =
                self.state
                    .quota
                    .authorize(&self.assignment, &self.policy, super::now()?)
            {
                // Refresh paths below still handle stale metadata; a known quota
                // ceiling can immediately deny this exact tool request.
                if error.is::<crate::policy::QuotaLimitReached>() {
                    store.record_quota_stop(self.state.attempt_id, &error)?;
                    self.interrupt(store, Outcome::Fallback)?;
                    decision = ApprovalDecision::Cancel;
                }
            }
        }
        if decision == ApprovalDecision::Approve {
            self.refresh_native_quota(store)?;
        }
        let index = self
            .native
            .approvals
            .iter()
            .position(|p| p == request)
            .context("The Claude approval does not match the current request")?;
        ensure!(
            self.state.turn_status == Some(TurnStatus::Running)
                && self.state.turn_id.as_deref() == Some(&request.turn_id)
                && !self.state.protocol_failed,
            "The Claude approval turn has ended"
        );
        if let Some(outcome) = store.attempt(self.state.attempt_id)?.stop_requested {
            self.interrupt(store, outcome)?;
            decision = ApprovalDecision::Cancel;
        } else if decision == ApprovalDecision::Cancel {
            self.interrupt(store, Outcome::Cancelled)?;
        }
        let key = protocol::text(&request.params, "tool_use_id")?;
        let tool = self
            .native
            .tools
            .get(key)
            .context("The Claude tool is missing")?;
        if !self.assignment.writes_workspace
            && matches!(tool.name.as_str(), "Write" | "Edit" | "NotebookEdit")
        {
            decision = ApprovalDecision::Decline;
        }
        let allow = decision == ApprovalDecision::Approve;
        let denial = "The app did not authorize this tool execution";
        let response = if allow {
            let input = if question {
                super::question_input(&request.params, decision, content)?
                    .context("Question answers are missing")?
            } else {
                tool.input.clone()
            };
            let mut response = json!({"behavior":"allow","updatedInput":input,"toolUseID":key});
            if !question {
                if let Some(updates) = content.and_then(|value| value.get("updatedPermissions")) {
                    response["updatedPermissions"] = updates.clone();
                }
            }
            response
        } else {
            json!({"behavior":"deny","message":denial,"interrupt":decision == ApprovalDecision::Cancel,"toolUseID":key})
        };
        if allow {
            let result = (|| {
                self.state
                    .quota
                    .authorize(&self.assignment, &self.policy, super::now()?)?;
                let state = self.state.clone();
                store.activate_provider_turn(
                    state.attempt_id,
                    &state,
                    &self.policy,
                    &state.quota.observations,
                    || {
                        self.wire.ensure_input_idle()?;
                        self.wire.reply(&request.request_id, response)
                    },
                )
            })();
            result.map_err(|error| {
                if !self.state.quota.blocked && error.is::<crate::policy::QuotaRefreshRequired>() {
                    // Keep the accepted response attached to this request while
                    // metadata is refreshed, including expiry at the store's
                    // final admission check. No denial was sent.
                    crate::providers::ApprovalPendingInput.into()
                } else {
                    error
                }
            })?;
        } else {
            self.wire.reply(&request.request_id, response)?;
        }
        self.native
            .tools
            .get_mut(key)
            .context("The Claude tool record is missing")?
            .permission = Some(allow);
        self.native.approvals.remove(index);
        self.emit(ClaudeEvent::ApprovalResolved {
            request: request.clone(),
            decision: Some(decision),
            // The chosen option or answers, unless the app sent another decision.
            choice: answered.filter(|_| decision == requested),
            answers: content
                .filter(|_| question && allow && decision == requested)
                .cloned(),
        });
        Ok(())
    }

    pub(super) fn cancel_permission(&mut self, value: &Value) -> Result<()> {
        let id = protocol::text(value, "request_id")?;
        if let Some(index) = self
            .native
            .approvals
            .iter()
            .position(|r| r.request_id == id)
        {
            let request = self.native.approvals.remove(index);
            if let Some(tool) = self
                .native
                .tools
                .get_mut(protocol::text(&request.params, "tool_use_id")?)
            {
                tool.permission = Some(false);
            }
            self.emit(ClaudeEvent::ApprovalResolved {
                request,
                decision: None,
                choice: None,
                answers: None,
            });
        }
        Ok(())
    }
    pub(super) fn retire_permissions(&mut self) -> Result<()> {
        for request in std::mem::take(&mut self.native.approvals) {
            if let Some(tool) = self
                .native
                .tools
                .get_mut(protocol::text(&request.params, "tool_use_id")?)
            {
                tool.permission = Some(false);
            }
            self.emit(ClaudeEvent::ApprovalResolved {
                request,
                decision: None,
                choice: None,
                answers: None,
            });
        }
        Ok(())
    }

    pub(super) fn native_denied(&mut self, value: &Value) -> Result<()> {
        let id = protocol::text(value, "tool_use_id")?;
        // A plugin's own call (`$.tool.call`) that needs a person is denied
        // without asking since Claude Code 2.1.321. Nothing ran, and the
        // model never saw the call.
        if id.starts_with(PLUGIN_CALL) && !self.native.tools.contains_key(id) {
            return Ok(());
        }
        self.check_child_permission(id, value)?;
        let tool = self
            .native
            .tools
            .get_mut(protocol::text(value, "tool_use_id")?)
            .context("The Claude denial has no matching tool")?;
        ensure!(
            tool.name == protocol::text(value, "tool_name")? && tool.permission != Some(true),
            "The Claude tool denial differs from the existing approval"
        );
        tool.permission = Some(false);
        Ok(())
    }

    pub(super) fn native_progress(&self, value: &Value) -> Result<()> {
        self.check_session(value)?;
        let id = protocol::text(value, "tool_use_id")?;
        let parent = value.get("parent_tool_use_id").and_then(Value::as_str);
        // Claude Code beats every 30 s on a running tool as `<tool id>-heartbeat-<n>`
        // under that tool. It reports elapsed time only.
        let heartbeat = parent.filter(|parent| {
            id.strip_prefix(parent)
                .and_then(|rest| rest.strip_prefix("-heartbeat-"))
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        });
        if heartbeat.is_some_and(|tool| !self.turn_closed() && self.native.tools.contains_key(tool))
        {
            return Ok(());
        }
        if !self.turn_closed() && is_hook_heartbeat(value, id, parent) {
            return Ok(());
        }
        let tool = self.native.tools.get(id);
        if self.turn_closed() || tool.is_none_or(|tool| tool.parent.as_deref() != parent) {
            // Which condition failed, without the event's content, so a rejected
            // progress event can be traced to the CLI behaviour behind it.
            crate::diagnostic!(
                "protocol",
                "Claude tool_progress rejected: turn closed {}, tool known {}, background {}, \
                 parent sent {}, parent known {:?}, tool name {:?}, keys {:?}",
                self.turn_closed(),
                tool.is_some(),
                self.native.background.contains(id),
                parent.is_some(),
                tool.map(|tool| tool.parent.is_some()),
                value.get("tool_name").and_then(Value::as_str),
                value
                    .as_object()
                    .map(|o| o.keys().cloned().collect::<Vec<_>>())
            );
            anyhow::bail!("The Claude progress event has no matching active tool");
        }
        Ok(())
    }

    pub(super) fn native_result(&mut self, store: &mut Store, value: &Value) -> Result<()> {
        let parent = self.child_parent(value)?;
        let Some(blocks) = value.pointer("/message/content").and_then(Value::as_array) else {
            return Ok(());
        };
        for block in blocks {
            if block.get("type").and_then(Value::as_str) != Some("tool_result") {
                continue;
            }
            ensure!(
                !self.turn_closed(),
                "A Claude tool result arrived after termination confirmation"
            );
            let key = protocol::text(block, "tool_use_id")?;
            let output = value.get("tool_use_result");
            let background = output
                .and_then(|o| o.get("backgroundTaskId"))
                .and_then(Value::as_str)
                .or_else(|| {
                    output
                        .filter(|o| {
                            o.get("status")
                                .and_then(Value::as_str)
                                .is_some_and(|s| matches!(s, "running" | "async_launched"))
                        })
                        .and_then(|o| o.get("agentId"))
                        .and_then(Value::as_str)
                });
            if let Some(task) = background {
                let tool = self
                    .native
                    .tools
                    .get(key)
                    .context("Unknown Claude background task")?;
                ensure!(
                    matches!(tool.name.as_str(), "Bash" | "Agent" | "Task"),
                    "Unexpected Claude background result type"
                );
                ensure!(
                    tool.permission != Some(false)
                        && !self
                            .native
                            .approvals
                            .iter()
                            .any(|a| a.params["tool_use_id"] == key),
                    "Claude background task bypassed a pending or denied approval"
                );
                ensure!(
                    self.native
                        .children
                        .get(task)
                        .is_none_or(|parent| parent == key),
                    "Claude background task identity changed"
                );
                self.native.children.insert(task.into(), key.into());
                self.native.unlinked_tasks.remove(task);
                self.native.background.insert(key.into());
                continue;
            }
            self.finish_subagent(store, key, value, block)?;
            self.native.background.remove(key);
            let mut tool = self
                .native
                .tools
                .remove(key)
                .context("The Claude tool result has no matching request")?;
            ensure!(
                tool.parent == parent,
                "The Claude tool result has a different parent"
            );
            let failed = block
                .get("is_error")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            ensure!(
                (tool.permission != Some(false) || failed)
                    && !self.native.approvals.iter().any(|a| a
                        .params
                        .get("tool_use_id")
                        .and_then(Value::as_str)
                        == Some(key)),
                "A Claude tool ran without approval"
            );
            if !subagents::is_tool(&tool.name) {
                let children: Vec<_> = self
                    .native
                    .children
                    .iter()
                    .filter(|(_, parent)| parent.as_str() == key)
                    .map(|(id, _)| id.clone())
                    .collect();
                for id in children {
                    self.retire_child(&id);
                }
            }
            if tool.run.is_none()
                && !tool
                    .name
                    .strip_prefix("mcp__app_team__")
                    .is_some_and(|name| self.tools.hides(name))
            {
                let status = if tool.permission == Some(false) {
                    AgentToolStatus::Declined
                } else if failed {
                    AgentToolStatus::Failed
                } else {
                    AgentToolStatus::Completed
                };
                store.observe_native_tool(
                    self.state.attempt_id,
                    self.state.turn_id.as_deref().unwrap_or_default(),
                    key,
                    &tool.name,
                    &tool.input,
                    status,
                )?;
            }
            let output = value.get("tool_use_result");
            if let Some(run) = &mut tool.run {
                run.status = if tool.permission == Some(false) {
                    AgentToolStatus::Declined
                } else if failed
                    || output.is_some_and(|o| {
                        o.get("interrupted").and_then(Value::as_bool) == Some(true)
                            || o.get("staged").and_then(Value::as_bool) == Some(true)
                    })
                {
                    AgentToolStatus::Failed
                } else {
                    AgentToolStatus::Completed
                };
                if let AgentTool::Command {
                    output: saved,
                    output_truncated,
                    ..
                } = &mut run.tool
                {
                    // The pinned SDK's BashOutput does not expose an exit code.
                    // Keep it unknown, retain the actual result, never parse prose.
                    let content = block.get("content").cloned().unwrap_or(Value::Null);
                    let text = if let Some(s) = content.as_str() {
                        s.to_owned()
                    } else {
                        serde_json::to_string(&content)?
                    };
                    *output_truncated = text.len() > 16 * 1024
                        || output.is_some_and(|o| o.get("persistedOutputPath").is_some());
                    *saved = Some(clipped(&text));
                }
                ensure!(
                    self.assignment.writes_workspace
                        || run.status != AgentToolStatus::Completed
                        || !matches!(run.tool, AgentTool::FileChange { .. }),
                    "A read-only Claude role changed files"
                );
                let run = store.record_agent_tool(run.clone())?;
                self.emit(ClaudeEvent::Tool(run));
            }
        }
        Ok(())
    }

    /// Terminal result plus all admitted tools settled; physical cleanup still
    /// happens in close, where new-task process observations can establish a
    /// writer receipt. Historical or uncertain executions require the host.
    pub fn settle_native(&mut self, store: &mut Store) -> Result<Vec<AgentToolRun>> {
        ensure!(
            self.state.turn_status.is_some() && self.state.turn_status != Some(TurnStatus::Running),
            "The Claude turn has not ended"
        );
        // A background task can outlive its parent's result. Stop those tasks
        // through the official transport and consume their terminal events.
        self.interrupt_children()?;
        let reply = self.rpc(store, "interrupt", json!({"cancel_queued":true}))?;
        self.check_receipt(&reply)?;
        let deadline = Instant::now() + rpc_wait();
        while !self.native.children.is_empty()
            || !self.native.unlinked_tasks.is_empty()
            || !self.native.stop_requests.is_empty()
        {
            ensure!(
                !self.state.protocol_failed,
                "The Claude protocol failed during cleanup"
            );
            let value = self
                .wire
                .next(deadline.saturating_duration_since(Instant::now()))?
                .ok_or_else(|| {
                    self.wire.no_answer(
                        "task termination",
                        rpc_wait(),
                        "Timed out waiting for Claude task termination",
                    )
                })?;
            if let Err(error) = self.handle(store, value) {
                self.state.protocol_failed = true;
                store.save_provider_state(self.state.attempt_id, &self.state)?;
                return Err(error);
            }
            if Instant::now() >= deadline {
                return Err(self.wire.no_answer(
                    "task termination",
                    rpc_wait(),
                    "Timed out waiting for Claude task termination",
                ));
            }
        }
        ensure!(
            !self.state.protocol_failed
                && !self.state.external_writers_possible
                && self.native.approvals.is_empty()
                && self.native.tools.is_empty()
                && self.native.children.is_empty()
                && self.native.unlinked_tasks.is_empty()
                && self.native.stop_requests.is_empty(),
            "Could not confirm Claude tool termination"
        );
        store.agent_turn_tools(
            self.state.attempt_id,
            self.state
                .turn_id
                .as_deref()
                .context("The Claude turn number is missing")?,
        )
    }
    /// A settled turn accepts no further tool activity.
    fn turn_closed(&self) -> bool {
        self.state.settled_turn.is_some()
    }

    pub fn confirm_native_stop(&mut self, store: &mut Store, receipt: &AgentStop) -> Result<()> {
        ensure!(
            self.state.queue_cleared
                && self.state.turn_status.is_some()
                && self.state.turn_status != Some(TurnStatus::Running)
                && !self.state.protocol_failed
                && !self.state.external_writers_possible
                && self.native.approvals.is_empty()
                && self.native.tools.is_empty()
                && self.native.children.is_empty()
                && self.native.unlinked_tasks.is_empty()
                && self.native.stop_requests.is_empty()
                && receipt.attempt_id == self.state.attempt_id
                && self.state.turn_id.as_deref() == Some(&receipt.turn_id)
                && (receipt.scope == StopScope::OwnedProcesses || receipt.external_writers_stopped)
                && !receipt.detail.trim().is_empty(),
            "Could not confirm that Claude external writes have stopped"
        );
        self.state.settled_turn = self.state.turn_id.clone();
        store.save_provider_state(self.state.attempt_id, &self.state)
    }
}

#[cfg(test)]
mod extension_tests {
    use super::*;

    #[test]
    fn plugin_inventory_disables_each_user_plugin_without_a_wildcard_or_builtin_override() {
        let disabled = disabled_plugins(&json!([
            {"id":"enabled@user","enabled":true},
            {"id":"disabled@project","enabled":false},
            {"id":"instructions@builtin","enabled":true},
            {"id":"personal@skills-dir","enabled":true}
        ]))
        .unwrap();
        assert_eq!(
            disabled,
            json!({"enabled@user":false,"disabled@project":false,"personal@skills-dir":false})
        );
        assert!(disabled_plugins(&json!({})).is_err());
        assert!(disabled_plugins(&json!([{"enabled":true}])).is_err());
    }

    #[test]
    fn enabled_plugins_from_higher_priority_settings_cannot_silently_restore_inheritance() {
        assert!(validate_extension_settings(&json!({"effective":{"enabledPlugins":{"user@market":false,"instructions@builtin":true}}})).is_ok());
        assert!(validate_extension_settings(
            &json!({"effective":{"enabledPlugins":{"user@market":true}}})
        )
        .is_err());
        assert!(validate_extension_settings(&json!({"effective":{}})).is_err());
    }

    #[test]
    fn isolated_mcp_accepts_only_the_bremen_sdk_server() {
        let own = json!({"mcpServers":[{"name":"app_team","config":{"type":"sdk"}}]});
        assert!(validate_mcp(&own, false).is_ok());
        // The SDK status contract makes config optional, including while connecting.
        assert!(validate_mcp(
            &json!({"mcpServers":[{"name":"app_team","status":"pending"}]}),
            false
        )
        .is_ok());
        assert!(validate_mcp(&json!({"mcpServers":[]}), false).is_ok());
        for external in [
            json!({"name":"user-server"}),
            json!({"name":"app_team","config":{"type":"stdio"}}),
        ] {
            let status = json!({"mcpServers":[external]});
            assert!(validate_mcp(&status, false).is_err());
            assert!(validate_mcp(&status, true).is_ok());
        }
    }
}
