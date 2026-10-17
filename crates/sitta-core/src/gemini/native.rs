use super::*;
use crate::providers::ApprovalDecision;
use std::collections::BTreeMap;
mod subagents;
pub(super) use subagents::child_instructions;

const TOOLS: &[&str] = &[
    "view_file",
    "list_dir",
    "find_by_name",
    "grep_search",
    "read_url_content",
    "write_to_file",
    "replace_file_content",
    "multi_replace_file_content",
    "run_command",
    "manage_task",
    "invoke_subagent",
    "finish",
];

#[derive(Clone, Debug, PartialEq)]
pub struct GeminiApproval {
    identity: String,
    channel: u64,
    step: u64,
    child: Option<String>,
    pub attempt_id: i64,
    pub turn_id: String,
    pub params: Value,
}

pub(super) struct NativeState {
    pub bridge: bridge::Bridge,
    workspace: PathBuf,
    tools: BTreeMap<u64, Tool>,
    waiting: Vec<(u64, Value)>,
    approvals: Vec<GeminiApproval>,
    pub(super) last_started: Option<u64>,
    pub(super) stop_seen: bool,
    children: BTreeMap<String, subagents::Child>,
    command_seen: bool,
}
struct Tool {
    name: String,
    parameters: Value,
    input: Option<Value>,
    permission: Option<bool>,
    run: Option<AgentToolRun>,
}
impl NativeState {
    pub fn new(bridge: bridge::Bridge, workspace: PathBuf) -> Self {
        Self {
            bridge,
            workspace,
            tools: BTreeMap::new(),
            waiting: Vec::new(),
            approvals: Vec::new(),
            last_started: None,
            stop_seen: false,
            children: BTreeMap::new(),
            command_seen: false,
        }
    }
    pub fn clear_turn(&mut self) -> Result<()> {
        ensure!(
            self.tools.is_empty()
                && self.children.is_empty()
                && self.approvals.is_empty()
                && self.waiting.is_empty()
                && self.bridge.empty(),
            "The previous Gemini tool has not stopped"
        );
        self.stop_seen = false;
        self.command_seen = false;
        Ok(())
    }
}

// CLI 1.2.14 shortens long stream parameters to 512 characters plus an
// ellipsis. The protected hook supplies the full arguments shown for approval.
// A truncated stream value is only a prefix witness, never the executed input.
fn parameter_matches(observed: &Value, full: &Value) -> bool {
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

impl GeminiAttempt {
    pub(crate) fn message_boundary_ready(&self, _store: &Store) -> Result<bool> {
        let Some(native) = &self.native else {
            return Ok(true);
        };
        // CLI 1.2.14 can emit DONE after WaitMsBeforeAsync while the command
        // still runs. Neither that frame nor a later manage_task response is
        // a structured process-exit receipt. Defer message handoff to the
        // normal turn boundary after any admitted command in this turn.
        Ok(!native.command_seen
            && !native.tools.values().any(|tool| {
                tool.permission == Some(true)
                    && !matches!(tool.name.as_str(), "invoke_subagent" | "finish")
            })
            && native
                .children
                .values()
                .all(|child| child.tools.values().all(|tool| !tool.permission)))
    }

    pub(crate) fn pending_approval(&self) -> Option<&GeminiApproval> {
        self.native.as_ref()?.approvals.first()
    }
    pub(super) fn refresh_native_quota(&mut self, store: &mut Store) -> Result<()> {
        if self.native.is_none()
            || self.state.turn_status != Some(TurnStatus::Running)
            || store
                .attempt(self.state.attempt_id)?
                .stop_requested
                .is_some()
        {
            return Ok(());
        }
        let at = now()?;
        let rule = self
            .policy
            .models
            .iter()
            .find(|r| r.model == self.assignment.model)
            .context("The Gemini model policy is missing")?;
        let age = rule
            .limits
            .iter()
            .map(|l| l.max_age_ms)
            .min()
            .context("The Gemini usage limit policy is missing")?;
        let stale = self
            .state
            .quota
            .observations
            .iter()
            .any(|o| at - o.observed_ms > age || o.resets_ms <= at)
            || at - self.state.quota.credits_checked_ms > age;
        if stale {
            self.state.quota = refresh(store, &self.profile, &self.state.account)?;
            store.save_provider_state(self.state.attempt_id, &self.state)?;
            self.emit(GeminiEvent::Quota(self.state.quota.clone()))?;
        }
        if let Err(error) = self
            .state
            .quota
            .authorize(&self.assignment, &self.policy, now()?)
        {
            store.record_quota_stop(self.state.attempt_id, &error)?;
            self.interrupt(store, Outcome::Fallback)?;
        }
        Ok(())
    }
    pub(super) fn native_step(&mut self, store: &mut Store, step: &Value) -> Result<()> {
        let index = step["step_index"]
            .as_u64()
            .context("The Gemini tool step number is missing")?;
        let name = if step["step_type"] == "finish" {
            "finish"
        } else {
            text(step, "tool_name")?
        };
        ensure!(TOOLS.contains(&name), "Unauthorized Gemini tool: {name}");
        ensure!(
            !self.turn_closed(),
            "A Gemini tool arrived after termination confirmation"
        );
        if let Some(info) = step.get("tool_info") {
            ensure!(info["name"] == name, "The Gemini tool name changed");
        }
        if name == "invoke_subagent" && step["state"] != "ACTIVE" {
            return self.finish_spawn(store, index, step);
        }
        let native = self.native.as_mut().unwrap();
        ensure!(
            !native.stop_seen,
            "A Gemini tool arrived after the termination hook"
        );
        match text(step, "state")? {
            "ACTIVE" => {
                let parameters = step
                    .pointer("/tool_info/parameters")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                ensure!(parameters.is_object(), "Invalid Gemini tool arguments");
                if let Some(previous) = native.tools.get(&index) {
                    ensure!(
                        previous.name == name && previous.parameters == parameters,
                        "The Gemini tool changed during execution"
                    );
                    return Ok(());
                }
                ensure!(
                    native.tools.len() < 64 && native.last_started.is_none_or(|last| index > last),
                    "Duplicate Gemini tool or tool retention limit exceeded"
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
                    .context("The Gemini tool result has no matching start")?;
                ensure!(tool.name == name, "The Gemini tool result name changed");
                if name != "finish" {
                    ensure!(
                        step.pointer("/tool_info/parameters") == Some(&tool.parameters),
                        "The Gemini tool result arguments changed"
                    );
                }
                let failed = step["state"] == "ERROR";
                ensure!(
                    tool.permission == Some(true) || failed,
                    "A Gemini tool ran without approval"
                );
                if let Some(i) = native
                    .approvals
                    .iter()
                    .position(|r| r.child.is_none() && r.step == index)
                {
                    let request = native.approvals.remove(i);
                    // A failed hook can finish before the user answers. Its
                    // exact receipt is retired; a late answer cannot grant it.
                    let _ = native.bridge.reply(request.channel, bridge::DENY);
                    self.emit(GeminiEvent::ApprovalResolved {
                        request,
                        decision: None,
                    })?;
                }
                if tool.run.is_none() {
                    let status = if tool.permission != Some(true) {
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
                    run.status = if tool.permission != Some(true) {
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
                    self.emit(GeminiEvent::Tool(run))?;
                }
            }
            _ => anyhow::bail!("Unverified Gemini tool status"),
        }
        Ok(())
    }
    pub(super) fn native_hooks(&mut self, store: &mut Store) -> Result<()> {
        if self.native.is_none() {
            return Ok(());
        }
        let requests = self.native.as_mut().unwrap().bridge.drain()?;
        self.native.as_mut().unwrap().waiting.extend(requests);
        let waiting = std::mem::take(&mut self.native.as_mut().unwrap().waiting);
        for (channel, value) in waiting {
            ensure!(
                self.state.turn_status == Some(TurnStatus::Running)
                    && !self.state.protocol_failed
                    && !self.turn_closed(),
                "The Gemini hook does not belong to the active turn"
            );
            let post = value.get("postToolUse");
            let hook = post.unwrap_or(&value);
            let session = text(hook, "conversationId")?;
            if session != self.state.session_id {
                if !self.child_hook(store, channel, hook, post.is_some())? {
                    self.native.as_mut().unwrap().waiting.push((channel, value));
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
                "The Gemini hook account, execution, model or workspace does not match"
            );
            if post.is_some() {
                // Parent completion is already supplied by the stream. Only
                // child tools need the post-hook as their terminal witness.
                self.native
                    .as_mut()
                    .unwrap()
                    .bridge
                    .reply(channel, bridge::OBSERVED)?;
                continue;
            }
            if value.get("toolCall").is_none() {
                // The pinned CLI starts this execution counter at 0 for every
                // user turn. This gate never asks the Stop hook to continue.
                ensure!(
                    value["executionNum"].as_u64() == Some(0)
                        && value["fullyIdle"].is_boolean()
                        && value["terminationReason"].is_string(),
                    "Could not verify the Gemini termination hook"
                );
                let native = self.native.as_mut().unwrap();
                // Pipe and socket delivery may be reordered. Wait until all
                // already emitted tool terminal frames have been processed.
                if value["fullyIdle"] == false {
                    // The parent may wait while children run, then wake with
                    // their reports. This is not the end of the user turn.
                    self.state.fully_idle = false;
                    native.bridge.reply(channel, bridge::STOP)?;
                    continue;
                }
                if !native.tools.is_empty() || !native.children.is_empty() {
                    native.waiting.push((channel, value));
                    continue;
                }
                ensure!(
                    !native.stop_seen && native.approvals.is_empty(),
                    "Duplicate Gemini termination hook or outstanding approval"
                );
                native.stop_seen = true;
                self.state.fully_idle = value["fullyIdle"] == true;
                native.bridge.reply(channel, bridge::STOP)?;
                store.save_provider_state(self.state.attempt_id, &self.state)?;
                continue;
            }
            let index = value["stepIdx"]
                .as_u64()
                .context("The Gemini approval step number is missing")?;
            let name = text(&value["toolCall"], "name")?;
            ensure!(
                TOOLS.contains(&name),
                "Unauthorized Gemini hook tool: {name}"
            );
            let native = self.native.as_mut().unwrap();
            let Some(tool) = native.tools.get_mut(&index) else {
                ensure!(
                    native.last_started.is_none_or(|last| index > last),
                    "The Gemini hook refers to a finished tool"
                );
                native.waiting.push((channel, value));
                continue;
            };
            let input = value
                .pointer("/toolCall/args")
                .filter(|v| v.is_object())
                .context("Gemini approval arguments are missing")?;
            ensure!(
                tool.name == name
                    && tool.input.is_none()
                    && tool
                        .parameters
                        .as_object()
                        .unwrap()
                        .iter()
                        .all(|(k, v)| input.get(k).is_some_and(|full| parameter_matches(v, full))),
                "Gemini tool and approval arguments differ or are duplicated"
            );
            tool.input = Some(input.clone());
            if name == "finish" {
                // No filesystem or process effect. The same gate still has to
                // be present, matched to this step, and return a valid response.
                tool.permission = Some(true);
                native.bridge.reply(channel, bridge::ALLOW)?;
                continue;
            }
            let run = match name {
                "run_command" => Some(AgentTool::Command {
                    command: text(input, "CommandLine")?.into(),
                    directory: text(input, "Cwd")?.into(),
                    exit_code: None,
                    output: None,
                    output_truncated: false,
                }),
                "write_to_file" | "replace_file_content" | "multi_replace_file_content" => {
                    Some(AgentTool::FileChange {
                        paths: vec![text(input, "TargetFile")?.into()],
                    })
                }
                "invoke_subagent" => Some(subagents::tool(&self.assignment, input)),
                _ => None,
            }
            .map(|tool| {
                store.record_agent_tool(AgentToolRun {
                    display: None,
                    id: 0,
                    attempt_id: self.state.attempt_id,
                    turn_id: self.state.turn_id.clone().unwrap(),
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
            let request = GeminiApproval {
                identity: crate::identity::fresh()?,
                channel,
                step: index,
                child: None,
                attempt_id: self.state.attempt_id,
                turn_id: self.state.turn_id.clone().unwrap(),
                params: json!({"tool_name":name,"input":input}),
            };
            native.approvals.push(request.clone());
            if let Some(run) = run {
                self.emit(GeminiEvent::Tool(run))?;
            }
            self.emit(GeminiEvent::Approval(request))?;
        }
        Ok(())
    }
    /// `ApprovalPendingInput` means no answer was sent: poll events, then retry
    /// the same decision while this exact request remains pending.
    pub fn answer_approval(
        &mut self,
        store: &mut Store,
        request: &GeminiApproval,
        mut decision: ApprovalDecision,
    ) -> Result<()> {
        store.refresh_policy(
            store.attempt(self.state.attempt_id)?.task_id,
            &mut self.policy,
        )?;
        if decision == ApprovalDecision::Approve {
            self.refresh_native_quota(store)?;
        }
        if request.child.is_some() {
            return self.answer_child(store, request, decision);
        }
        let native = self
            .native
            .as_mut()
            .context("This is not a native Gemini execution")?;
        let index = native
            .approvals
            .iter()
            .position(|r| r == request)
            .context("The Gemini approval does not match the current request")?;
        ensure!(
            self.state.turn_status == Some(TurnStatus::Running)
                && self.state.turn_id.as_deref() == Some(&request.turn_id)
                && !self.state.protocol_failed,
            "The Gemini approval turn has ended"
        );
        let stopping = store.attempt(self.state.attempt_id)?.stop_requested;
        if stopping.is_some() {
            decision = ApprovalDecision::Cancel;
        }
        let tool = native
            .tools
            .get(&request.step)
            .context("The Gemini approval tool is missing")?;
        let input = tool
            .input
            .as_ref()
            .context("Gemini approval arguments are missing")?;
        let writes = matches!(
            tool.name.as_str(),
            "write_to_file" | "replace_file_content" | "multi_replace_file_content"
        );
        if decision == ApprovalDecision::Approve
            && ((!self.assignment.writes_workspace && writes)
                || input.get("RunPersistent").and_then(Value::as_bool) == Some(true))
        {
            decision = ApprovalDecision::Decline;
        }
        // Approved reads can reach inherited skills and references at their
        // original paths. Writes and command working directories stay in the
        // assigned workspace; the OS profile also confines resolved writes.
        let field = match tool.name.as_str() {
            "view_file" => Some("AbsolutePath"),
            "list_dir" => Some("DirectoryPath"),
            "find_by_name" => Some("SearchDirectory"),
            "grep_search" => Some("SearchPath"),
            "write_to_file" | "replace_file_content" | "multi_replace_file_content" => {
                Some("TargetFile")
            }
            "run_command" => Some("Cwd"),
            _ => None,
        };
        if let Some(field) = field.filter(|_| decision == ApprovalDecision::Approve) {
            let path = Path::new(text(input, field)?);
            if !path.is_absolute()
                || ((writes || tool.name == "run_command") && !path.starts_with(&native.workspace))
                || path
                    .components()
                    .any(|p| matches!(p, std::path::Component::ParentDir))
            {
                decision = ApprovalDecision::Decline;
            }
        }
        if tool.name == "manage_task"
            && !matches!(
                input.get("Action").and_then(Value::as_str),
                Some("list" | "status")
            )
        {
            decision = if decision == ApprovalDecision::Approve {
                ApprovalDecision::Decline
            } else {
                decision
            };
        }
        if tool.name == "invoke_subagent" && !subagents::valid_request(input) {
            decision = if decision == ApprovalDecision::Approve {
                ApprovalDecision::Decline
            } else {
                decision
            };
        }
        let allow = decision == ApprovalDecision::Approve;
        if allow {
            self.state
                .quota
                .authorize(&self.assignment, &self.policy, now()?)?;
            store.activate_provider_turn(
                self.state.attempt_id,
                &self.state,
                &self.policy,
                &self.state.quota.observations,
                || {
                    self.wire.ensure_approval_idle()?;
                    native.bridge.reply(request.channel, bridge::ALLOW)
                },
            )?;
            if native.tools[&request.step].name == "run_command" {
                native.command_seen = true;
            }
        } else {
            let sent = native.bridge.reply(request.channel, bridge::DENY);
            if decision != ApprovalDecision::Cancel {
                sent?;
            }
        }
        native.tools.get_mut(&request.step).unwrap().permission = Some(allow);
        native.approvals.remove(index);
        if decision == ApprovalDecision::Cancel {
            self.interrupt(store, stopping.unwrap_or(Outcome::Cancelled))?;
        }
        self.emit(GeminiEvent::ApprovalResolved {
            request: request.clone(),
            decision: Some(decision),
        })
    }
    pub(super) fn retire_native_permissions(&mut self) -> Result<()> {
        let Some(native) = &mut self.native else {
            return Ok(());
        };
        let requests = std::mem::take(&mut native.approvals);
        for request in &requests {
            let _ = native.bridge.reply(request.channel, bridge::DENY);
            if let Some(child) = &request.child {
                if let Some(child) = native.children.get_mut(child) {
                    child.tools.remove(&request.step);
                }
            } else if let Some(tool) = native.tools.get_mut(&request.step) {
                tool.permission = Some(false);
            }
        }
        for request in requests {
            self.emit(GeminiEvent::ApprovalResolved {
                request,
                decision: None,
            })?;
        }
        Ok(())
    }
    /// A settled or deferred turn accepts no further tool activity.
    fn turn_closed(&self) -> bool {
        self.state.settled_turn.is_some()
            || self
                .state
                .turn_id
                .as_ref()
                .is_some_and(|t| self.state.deferred_turns.contains(t))
    }

    /// The terminal-turn checks of `settle_native`, without the writer receipt.
    pub(super) fn native_turn_quiet(&self) -> bool {
        self.native.as_ref().is_some_and(|native| {
            self.state.turn_status.is_some()
                && self.state.turn_status != Some(TurnStatus::Running)
                && !self.state.protocol_failed
                && self.state.fully_idle
                && native.stop_seen
                && native.tools.is_empty()
                && native.children.is_empty()
                && native.approvals.is_empty()
                && native.waiting.is_empty()
                && native.bridge.empty()
        })
    }

    pub fn settle_native(&mut self, store: &mut Store) -> Result<Vec<AgentToolRun>> {
        ensure!(
            self.native.is_some(),
            "This is not a native Gemini execution"
        );
        ensure!(
            self.native_turn_quiet(),
            "Could not confirm native Gemini tool termination"
        );
        store.agent_turn_tools(
            self.state.attempt_id,
            self.state
                .turn_id
                .as_deref()
                .context("The Gemini turn number is missing")?,
        )
    }
    /// After `settle_native`, lets the same attempt start another turn. The
    /// writer receipt for this turn is collected with the handoff's receipt.
    pub fn defer_native_stop(&mut self, store: &mut Store) -> Result<()> {
        self.settle_native(store)?;
        let turn = self
            .state
            .turn_id
            .clone()
            .context("The Gemini turn number is missing")?;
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
                && receipt.external_writers_stopped
                && !receipt.detail.trim().is_empty(),
            "Could not confirm that Gemini external writes have stopped"
        );
        self.state.settled_turn = self.state.turn_id.clone();
        self.state.deferred_turns.clear();
        store.save_provider_state(self.state.attempt_id, &self.state)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stream_truncation_is_only_a_prefix_witness_for_full_hook_input() {
        let prefix = "한".repeat(512);
        assert!(parameter_matches(
            &json!(format!("{prefix}…")),
            &json!(format!("{prefix}full tail"))
        ));
        assert!(!parameter_matches(
            &json!(format!("{prefix}…")),
            &json!(format!("changed {prefix}"))
        ));
        assert!(!parameter_matches(&json!("short…"), &json!("shorter")));
        assert!(!parameter_matches(
            &json!(format!("{prefix}…")),
            &json!(prefix)
        ));
        assert!(parameter_matches(&json!("literal…"), &json!("literal…")));
    }
}
