use super::super::{
    bridge, ensure, json, protocol, AgentStop, AgentTool, AgentToolRun, AgentToolStatus,
    AntigravityAttempt, AntigravityEvent, Assignment, Context, Duration, Instant, Outcome, Result,
    StopScope, Store, TurnStatus, Value, RPC_WAIT,
};
use super::subagents;
use crate::providers::ApprovalDecision;
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq)]
pub struct AntigravityApproval {
    pub attempt_id: i64,
    pub turn_id: String,
    pub params: Value,
}

pub(in crate::antigravity) struct NativeState {
    pub bridge: bridge::Bridge,
    pub(super) tools: BTreeMap<u64, Tool>,
    pub(super) waiting: Vec<(u64, Value)>,
    pub(in crate::antigravity) last_started: Option<u64>,
    pub(in crate::antigravity) stop_seen: bool,
    pub(super) terminal_stop_seen: bool,
    pub(super) children: BTreeMap<String, subagents::Child>,
    pub(super) command_seen: bool,
    /// Commands the platform refused this turn, for the role's report.
    pub(in crate::antigravity) denied_commands: Vec<String>,
}
pub(super) struct Tool {
    pub(super) name: String,
    pub(super) parameters: Value,
    pub(super) input: Option<Value>,
    pub(super) permission: Option<bool>,
    pub(super) run: Option<AgentToolRun>,
}
impl NativeState {
    pub fn new(bridge: bridge::Bridge) -> Self {
        Self {
            bridge,
            tools: BTreeMap::new(),
            waiting: Vec::new(),
            last_started: None,
            stop_seen: false,
            terminal_stop_seen: false,
            children: BTreeMap::new(),
            command_seen: false,
            denied_commands: Vec::new(),
        }
    }
    pub fn clear_turn(&mut self) -> Result<()> {
        ensure!(
            self.tools.is_empty()
                && self.children.is_empty()
                && self.waiting.is_empty()
                && self.bridge.empty(),
            "The previous Antigravity tool has not stopped"
        );
        self.stop_seen = false;
        self.terminal_stop_seen = false;
        self.command_seen = false;
        self.denied_commands.clear();
        Ok(())
    }

    pub(super) fn role_boundary_ready(&self) -> bool {
        !self.command_seen
            && self
                .tools
                .values()
                .all(|tool| tool.permission == Some(false) || crew_name(&tool.name).is_some())
            // A child's command can return before its process exits. Only its
            // fully idle Stop removes the child and permits a workspace handoff.
            && self.children.is_empty()
    }
}

// CLI 1.2.14 shortens long stream parameters to 512 characters plus an
// ellipsis. The protected hook supplies the full arguments shown for approval.
// A truncated stream value is only a prefix witness, never the executed input.
pub(super) fn parameter_matches(observed: &Value, full: &Value) -> bool {
    if observed == full {
        return true;
    }
    match (observed.as_str(), full.as_str()) {
        (Some(short), Some(full)) if short.chars().count() == 513 => short
            .strip_suffix('…')
            .is_some_and(|prefix| full.starts_with(prefix) && full.len() > prefix.len()),
        _ => false,
    }
}

pub(super) fn recorded_tool(
    name: &str,
    input: &Value,
    assignment: &Assignment,
) -> Result<Option<AgentTool>> {
    Ok(match name {
        "run_command" => Some(AgentTool::Command {
            command: protocol::text(input, "CommandLine")?.into(),
            directory: protocol::text(input, "Cwd")?.into(),
            exit_code: None,
            output: None,
            output_truncated: false,
        }),
        "write_to_file" | "replace_file_content" | "multi_replace_file_content" => {
            Some(AgentTool::FileChange {
                paths: vec![protocol::text(input, "TargetFile")?.into()],
            })
        }
        "invoke_subagent" => Some(subagents::tool(assignment, input)),
        _ => None,
    })
}

pub(super) fn crew_name(name: &str) -> Option<&str> {
    name.strip_prefix("mcp_app_team_")
}
impl AntigravityAttempt {
    pub(crate) fn take_role_call(
        &self,
        store: &mut Store,
    ) -> Result<Option<crate::role_tools::Call>> {
        let Some(server) = &self.tools else {
            return Ok(None);
        };
        let Some(call) = server.take() else {
            return Ok(None);
        };
        let ready = self.native.role_boundary_ready();
        if !ready && call.name.starts_with("team_role_") {
            // Antigravity proves command shutdown only at Stop.fullyIdle.
            // Keep this turn-wide restriction in this adapter; Codex and
            // Claude can prove completion of individual commands.
            let message = if self.native.command_seen {
                let attempt = store.attempt(self.state.attempt_id)?;
                crate::store::audit(
                    &store.db,
                    attempt.task_id,
                    Some(attempt.id),
                    "role_call_refused",
                    &json!({"provider":"antigravity", "reason":"command_termination_unconfirmed",
                        "turn_id":self.state.turn_id, "tool":call.name}),
                )?;
                "This role call was refused because a command you ran in this turn has no termination evidence yet. Call roles before running commands in a turn, or in a new turn."
            } else {
                "A native tool or agent is still running. Wait for it to finish before calling a team role."
            };
            server.respond(&call.receipt, message, false)?;
            return Ok(None);
        }
        Ok(Some(call))
    }
    pub(crate) fn before_role_result(&mut self, store: &mut Store) -> Result<()> {
        self.refresh(store)
    }

    pub(crate) fn message_boundary_ready(&self, _store: &Store) -> Result<bool> {
        let native = &self.native;
        // CLI 1.2.14 can emit DONE after WaitMsBeforeAsync while the command
        // still runs. Neither that frame nor a later manage_task response is
        // a structured process-exit receipt. Defer message handoff to the
        // normal turn boundary after any admitted command in this turn.
        Ok(!native.command_seen
            && !native.tools.values().any(|tool| {
                tool.permission != Some(false)
                    && !matches!(tool.name.as_str(), "invoke_subagent" | "finish")
            })
            && native.children.values().all(|child| child.tools.is_empty()))
    }

    pub(crate) fn pending_approval(&self) -> Option<&AntigravityApproval> {
        None
    }
    pub(in crate::antigravity) fn refresh_native_quota(&mut self, store: &mut Store) -> Result<()> {
        if self.state.turn_status != Some(TurnStatus::Running)
            || store
                .attempt(self.state.attempt_id)?
                .stop_requested
                .is_some()
        {
            return Ok(());
        }
        let at = super::super::now()?;
        let rule = self
            .policy
            .models
            .iter()
            .find(|r| r.model == self.assignment.model)
            .context("The Antigravity model policy is missing")?;
        let age = rule
            .limits
            .iter()
            .map(|l| l.max_age_ms)
            .min()
            .context("The Antigravity usage limit policy is missing")?;
        let stale = self
            .state
            .quota
            .observations
            .iter()
            .any(|o| at - o.observed_ms > age || o.resets_ms <= at)
            || at - self.state.quota.credits_checked_ms > age;
        if stale {
            self.state.quota = super::super::refresh(store, &self.profile, &self.state.account)?;
            store.save_provider_state(self.state.attempt_id, &self.state)?;
            self.emit(AntigravityEvent::Quota(self.state.quota.clone()));
        }
        if let Err(error) =
            self.state
                .quota
                .authorize(&self.assignment, &self.policy, super::super::now()?)
        {
            store.record_quota_stop(self.state.attempt_id, &error)?;
            self.interrupt(store, Outcome::Fallback)?;
        }
        Ok(())
    }
    pub(in crate::antigravity) fn native_step(
        &mut self,
        store: &mut Store,
        step: &Value,
    ) -> Result<()> {
        let index = step["step_index"]
            .as_u64()
            .context("The Antigravity tool step number is missing")?;
        let name = if step["step_type"] == "finish" {
            "finish"
        } else {
            protocol::text(step, "tool_name")?
        };
        ensure!(
            !self.turn_closed(),
            "A Antigravity tool arrived after termination confirmation"
        );
        if let Some(info) = step.get("tool_info") {
            ensure!(info["name"] == name, "The Antigravity tool name changed");
        }
        if name == "invoke_subagent" && step["state"] != "ACTIVE" {
            return self.finish_spawn(store, index, step);
        }
        let native = &mut self.native;
        ensure!(
            !native.stop_seen,
            "A Antigravity tool arrived after the termination hook"
        );
        match protocol::text(step, "state")? {
            "ACTIVE" => {
                let parameters = step
                    .pointer("/tool_info/parameters")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                ensure!(parameters.is_object(), "Invalid Antigravity tool arguments");
                if let Some(previous) = native.tools.get(&index) {
                    ensure!(
                        previous.name == name && previous.parameters == parameters,
                        "The Antigravity tool changed during execution"
                    );
                    return Ok(());
                }
                ensure!(
                    native.tools.len() < 64 && native.last_started.is_none_or(|last| index > last),
                    "Duplicate Antigravity tool or tool retention limit exceeded"
                );
                native.last_started = Some(index);
                native.tools.insert(
                    index,
                    Tool {
                        name: name.into(),
                        parameters,
                        input: None,
                        permission: None,
                        run: None,
                    },
                );
            }
            "DONE" | "ERROR" => {
                let mut tool = native
                    .tools
                    .remove(&index)
                    .context("The Antigravity tool result has no matching start")?;
                ensure!(
                    tool.name == name,
                    "The Antigravity tool result name changed"
                );
                if name != "finish" {
                    ensure!(
                        step.pointer("/tool_info/parameters") == Some(&tool.parameters),
                        "The Antigravity tool result arguments changed"
                    );
                }
                let failed = step["state"] == "ERROR";
                // The observer allowed it; the platform's saved permissions did not.
                let platform_denied = failed && protocol::permission_denied(step);
                if platform_denied && name == "run_command" {
                    let input = tool.input.as_ref().unwrap_or(&tool.parameters);
                    if let Some(command) = input.get("CommandLine").and_then(Value::as_str) {
                        native.denied_commands.push(command.into());
                    }
                }
                ensure!(
                    tool.permission != Some(false) || failed,
                    "A Antigravity tool ran without approval"
                );

                if tool.run.is_none() {
                    if let Some(recorded) = recorded_tool(
                        name,
                        tool.input.as_ref().unwrap_or(&tool.parameters),
                        &self.assignment,
                    )? {
                        tool.run = Some(
                            store.record_agent_tool(AgentToolRun {
                                started_ms: None,
                                display: None,
                                id: 0,
                                attempt_id: self.state.attempt_id,
                                turn_id: self
                                    .state
                                    .turn_id
                                    .clone()
                                    .context("missing Antigravity turn")?,
                                item_id: index.to_string(),
                                status: AgentToolStatus::Running,
                                tool: recorded,
                            })?,
                        );
                    }
                }
                ensure!(
                    self.assignment.writes_workspace
                        || failed
                        || !matches!(
                            tool.run.as_ref().map(|r| &r.tool),
                            Some(AgentTool::FileChange { .. })
                        ),
                    "A read-only Antigravity role changed files"
                );
                if tool.run.is_none() && crew_name(&tool.name).is_none() {
                    let status = if tool.permission == Some(false) || platform_denied {
                        AgentToolStatus::Declined
                    } else if failed {
                        AgentToolStatus::Failed
                    } else {
                        AgentToolStatus::Completed
                    };
                    store.observe_native_tool(
                        self.state.attempt_id,
                        self.state.turn_id.as_deref().unwrap_or_default(),
                        &index.to_string(),
                        &tool.name,
                        tool.input.as_ref().unwrap_or(&tool.parameters),
                        status,
                    )?;
                }
                if let Some(run) = &mut tool.run {
                    run.status = if tool.permission == Some(false) || platform_denied {
                        AgentToolStatus::Declined
                    } else if failed {
                        AgentToolStatus::Failed
                    } else {
                        AgentToolStatus::Completed
                    };
                    if let AgentTool::Command {
                        output,
                        output_truncated,
                        ..
                    } = &mut run.tool
                    {
                        // The pinned stream exposes output, but no exit code.
                        // DONE means the tool returned; it is not test success.
                        let observed = step
                            .pointer("/tool_info/output")
                            .and_then(Value::as_str)
                            .or_else(|| {
                                step.pointer("/tool_info/error/message")
                                    .and_then(Value::as_str)
                            });
                        if let Some(value) = observed {
                            let mut end = value.len().min(16 * 1024);
                            while !value.is_char_boundary(end) {
                                end -= 1;
                            }
                            *output = Some(value[..end].into());
                            *output_truncated = end != value.len();
                        }
                    }
                    let run = store.record_agent_tool(run.clone())?;
                    self.emit(AntigravityEvent::Tool(run));
                }
            }
            _ => anyhow::bail!("Unverified Antigravity tool status"),
        }
        Ok(())
    }
    pub(in crate::antigravity) fn native_hooks(&mut self, store: &mut Store) -> Result<()> {
        let requests = self.native.bridge.drain()?;
        self.native.waiting.extend(requests);
        let waiting = std::mem::take(&mut self.native.waiting);
        for (channel, value) in waiting {
            let post = value.get("postToolUse");
            let hook = post.unwrap_or(&value);
            let session = protocol::text(hook, "conversationId")?;
            let late_child = self.state.turn_status == Some(TurnStatus::Completed)
                && self.native.terminal_stop_seen
                && session != self.state.session_id
                && (post.is_some() || hook.get("toolCall").is_none());
            ensure!(
                (self.state.turn_status == Some(TurnStatus::Running) || late_child)
                    && !self.state.protocol_failed
                    && !self.turn_closed(),
                "The Antigravity hook does not belong to the active turn"
            );
            if session != self.state.session_id {
                if crew_name(hook["toolCall"]["name"].as_str().unwrap_or_default()).is_some()
                    && post.is_none()
                {
                    self.native.bridge.reply(channel, bridge::DENY)?;
                    continue;
                }
                if !self.child_hook(store, channel, hook, post.is_some())? {
                    self.native.waiting.push((channel, value));
                }
                continue;
            }
            let brain = self
                .profile
                .root
                .join("antigravity-cli/brain")
                .join(&self.state.session_id);
            ensure!(
                hook["modelName"] == self.assignment.model.model
                    && hook["workspacePaths"] == json!([self.profile.cwd])
                    && hook["artifactDirectoryPath"] == json!(brain)
                    && hook["transcriptPath"]
                        == json!(brain.join(".system_generated/logs/transcript_full.jsonl")),
                "The Antigravity hook account, execution, model or workspace does not match"
            );
            if post.is_some() {
                // Parent completion is already supplied by the stream. Only
                // child tools need the post-hook as their terminal witness.
                self.native.bridge.reply(channel, bridge::OBSERVED)?;
                continue;
            }
            if value.get("toolCall").is_none() {
                // The pinned CLI starts this execution counter at 0 for every
                // user turn. This gate never asks the Stop hook to continue.
                ensure!(
                    value["executionNum"].as_u64() == Some(0)
                        && value["fullyIdle"].is_boolean()
                        && value["terminationReason"].is_string(),
                    "Could not verify the Antigravity termination hook"
                );
                let native = &mut self.native;
                // Pipe and socket delivery may be reordered. Wait until all
                // already emitted tool terminal frames have been processed.
                if value["fullyIdle"] == false {
                    // A terminal finish can precede the browser child's Stop
                    // hook. Preserve the reported idle state; that connection
                    // must close before any further work is admitted.
                    native.terminal_stop_seen |= value["terminationReason"] == "TERMINAL_STEP_TYPE";
                    self.state.fully_idle = false;
                    native.bridge.reply(channel, bridge::STOP)?;
                    continue;
                }
                if !native.tools.is_empty()
                    || native
                        .children
                        .values()
                        .any(|child| !child.tools.is_empty())
                {
                    native.waiting.push((channel, value));
                    continue;
                }
                ensure!(
                    !native.stop_seen,
                    "Duplicate Antigravity termination hook or outstanding approval"
                );
                for (_, mut child) in std::mem::take(&mut native.children) {
                    child.run.status = AgentToolStatus::Completed;
                    store.record_agent_tool(child.run)?;
                }
                native.stop_seen = true;
                if let Some(server) = &self.tools {
                    server.disarm();
                }
                self.state.fully_idle = value["fullyIdle"] == true;
                native.bridge.reply(channel, bridge::STOP)?;
                store.save_provider_state(self.state.attempt_id, &self.state)?;
                continue;
            }
            let index = value["stepIdx"]
                .as_u64()
                .context("The Antigravity approval step number is missing")?;
            let name = protocol::text(&value["toolCall"], "name")?;
            let native = &mut self.native;
            let Some(tool) = native.tools.get_mut(&index) else {
                ensure!(
                    native.last_started.is_none_or(|last| index > last),
                    "The Antigravity hook refers to a finished tool"
                );
                native.waiting.push((channel, value));
                continue;
            };
            let input = value
                .pointer("/toolCall/args")
                .filter(|v| v.is_object())
                .context("Antigravity approval arguments are missing")?;
            ensure!(
                tool.name == name
                    && tool.input.is_none()
                    && tool
                        .parameters
                        .as_object()
                        .is_some_and(|parameters| parameters.iter().all(|(key, value)| {
                            input
                                .get(key)
                                .is_some_and(|full| parameter_matches(value, full))
                        })),
                "Antigravity tool and approval arguments differ or are duplicated"
            );
            tool.input = Some(input.clone());
            if let Some(name) = crew_name(name) {
                if let Some(server) = &self.tools {
                    let denied = !server.contains(name)
                        || store
                            .attempt(self.state.attempt_id)?
                            .stop_requested
                            .is_some()
                        || store.pending_messages(store.attempt(self.state.attempt_id)?.task_id)?
                            != 0;
                    if !denied {
                        server.permit(name, input);
                    }
                    tool.permission = Some(!denied);
                    native
                        .bridge
                        .reply(channel, if denied { bridge::DENY } else { bridge::ALLOW })?;
                    continue;
                }
            }
            if name == "finish" {
                // No filesystem or process effect. The same gate still has to
                // be present, matched to this step, and return a valid response.
                tool.permission = Some(true);
                native.bridge.reply(channel, bridge::ALLOW)?;
                continue;
            }
            let run = recorded_tool(name, input, &self.assignment)?
                .map(|tool| {
                    store.record_agent_tool(AgentToolRun {
                        started_ms: None,
                        display: None,
                        id: 0,
                        attempt_id: self.state.attempt_id,
                        turn_id: self
                            .state
                            .turn_id
                            .clone()
                            .context("The Antigravity turn number is missing")?,
                        item_id: index.to_string(),
                        status: AgentToolStatus::Running,
                        tool,
                    })
                })
                .transpose()?;
            if run.is_none() {
                store.observe_native_tool(
                    self.state.attempt_id,
                    self.state.turn_id.as_deref().unwrap_or_default(),
                    &index.to_string(),
                    name,
                    input,
                    AgentToolStatus::Running,
                )?;
            }
            tool.run = run.clone();
            // This hook observes the call and enforces the role boundary. An
            // allow response defers to the platform's own permission policy.
            let denied = store
                .attempt(self.state.attempt_id)?
                .stop_requested
                .is_some()
                || (!self.assignment.writes_workspace
                    && matches!(
                        name,
                        "write_to_file" | "replace_file_content" | "multi_replace_file_content"
                    ));
            tool.permission = Some(!denied);
            native.command_seen |= name == "run_command" && !denied;
            native
                .bridge
                .reply(channel, if denied { bridge::DENY } else { bridge::ALLOW })?;
            if let Some(run) = run {
                self.emit(AntigravityEvent::Tool(run));
            }
        }
        Ok(())
    }
    /// Headless permission decisions belong to the platform; there is no
    /// interactive request to answer through this connection.
    pub fn answer_approval(
        &mut self,
        _store: &mut Store,
        _request: &AntigravityApproval,
        _decision: ApprovalDecision,
    ) -> Result<()> {
        anyhow::bail!("Antigravity headless has no pending interactive approval")
    }
    /// A settled or deferred turn accepts no further tool activity.
    pub(super) fn turn_closed(&self) -> bool {
        self.state.settled_turn.is_some()
            || self
                .state
                .turn_id
                .as_ref()
                .is_some_and(|t| self.state.deferred_turns.contains(t))
    }

    /// Only a fully idle connection can continue without process cleanup.
    pub(crate) fn native_turn_quiet(&self) -> bool {
        self.state.fully_idle && self.native_terminal_ready()
    }

    pub(in crate::antigravity) fn native_terminal_ready(&self) -> bool {
        let native = &self.native;
        self.state.turn_status.is_some()
            && self.state.turn_status != Some(TurnStatus::Running)
            && !self.state.protocol_failed
            && ((self.state.fully_idle && native.stop_seen) || native.terminal_stop_seen)
            && native.tools.is_empty()
            && native.children.is_empty()
            && native.waiting.is_empty()
            && native.bridge.empty()
    }

    pub fn settle_native(&mut self, store: &mut Store) -> Result<Vec<AgentToolRun>> {
        // The final response and known child lifecycle hooks use different
        // channels. Drain that bounded transport exchange before closing; this
        // does not certify process exit or permit connection reuse.
        let deadline = Instant::now() + RPC_WAIT;
        while !self.native_terminal_ready()
            && !self.state.protocol_failed
            && self.state.turn_status == Some(TurnStatus::Completed)
            && self.native.terminal_stop_seen
            && Instant::now() < deadline
        {
            self.next_event(store, Duration::from_millis(20))?;
        }
        ensure!(
            self.native_terminal_ready(),
            "Could not confirm native Antigravity tool termination"
        );
        store.agent_turn_tools(
            self.state.attempt_id,
            self.state
                .turn_id
                .as_deref()
                .context("The Antigravity turn number is missing")?,
        )
    }
    /// After `settle_native`, lets the same attempt start another turn. The
    /// writer receipt for this turn is collected with the handoff's receipt.
    pub fn defer_native_stop(&mut self, store: &mut Store) -> Result<()> {
        self.settle_native(store)?;
        ensure!(
            self.native_turn_quiet(),
            "The Antigravity connection must close before another turn"
        );
        let turn = self
            .state
            .turn_id
            .clone()
            .context("The Antigravity turn number is missing")?;
        if !self.state.deferred_turns.contains(&turn) {
            self.state.deferred_turns.push(turn);
        }
        store.save_provider_state(self.state.attempt_id, &self.state)
    }

    pub fn confirm_native_stop(&mut self, store: &mut Store, receipt: &AgentStop) -> Result<()> {
        self.settle_native(store)?;
        ensure!(
            receipt.attempt_id == self.state.attempt_id
                && self.state.turn_id.as_deref() == Some(&receipt.turn_id)
                && (receipt.scope == StopScope::OwnedProcesses || receipt.external_writers_stopped)
                && !receipt.detail.trim().is_empty(),
            "Could not confirm that Antigravity external writes have stopped"
        );
        self.state.settled_turn = self.state.turn_id.clone();
        self.state.deferred_turns.clear();
        store.save_provider_state(self.state.attempt_id, &self.state)
    }
}
