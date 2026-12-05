//! Platform-managed native helpers. A helper is part of the admitted role,
//! not a new crew assignment or an independent completion assessment.
use super::{
    ensure, json, AgentTool, AgentToolStatus, ClaudeAttempt, ClaudeEvent, Context, Result, Store,
    TurnStatus, Value,
};
use crate::claude::protocol;

pub(super) fn is_tool(name: &str) -> bool {
    matches!(name, "Agent" | "Task")
}

/// How a background task's terminal status records its run. A task Bremen
/// stopped while cleaning up the call was cut short, not failed: its result
/// stays unobserved. A task that fails on its own is still a failure.
pub(super) fn background_end(status: Option<&str>, stopped_by_bremen: bool) -> AgentToolStatus {
    match status {
        Some("completed") => AgentToolStatus::Completed,
        Some("killed" | "stopped") if stopped_by_bremen => AgentToolStatus::Interrupted,
        _ => AgentToolStatus::Failed,
    }
}

pub(super) fn valid_request(input: &Value) -> bool {
    input.is_object()
        && input
            .get("prompt")
            .and_then(Value::as_str)
            .is_some_and(|p| !p.trim().is_empty())
}

impl ClaudeAttempt {
    pub(super) fn background_inventory(&mut self, value: &Value) -> Result<()> {
        let tasks = value["tasks"]
            .as_array()
            .context("The Claude background task inventory is missing")?;
        for task in tasks {
            let id = protocol::text(task, "task_id")?;
            ensure!(
                id.len() <= 1024,
                "The Claude child execution ID is too long"
            );
            if !self.native.children.contains_key(id)
                && !self
                    .native
                    .retired_children
                    .iter()
                    .any(|(old, _)| old == id)
            {
                self.native.unlinked_tasks.insert(id.into());
            }
        }
        if self.state.turn_status.is_some() && self.state.turn_status != Some(TurnStatus::Running) {
            self.interrupt_children()?;
        }
        Ok(())
    }

    pub(super) fn retire_child(&mut self, id: &str) {
        if let Some(parent) = self.native.children.remove(id) {
            self.native.retired_children.push_back((id.into(), parent));
        }
        self.native.unlinked_tasks.remove(id);
        while self.native.retired_children.len() > 64 {
            self.native.retired_children.pop_front();
        }
    }

    pub(super) fn subagent_tool(&self, input: &Value) -> AgentTool {
        AgentTool::Subagent {
            role: self.assignment.role.clone(),
            model: "unreported".into(),
            effort: "platform-managed".into(),
            description: input["description"]
                .as_str()
                .unwrap_or("Unsupported delegation")
                .chars()
                .take(512)
                .collect(),
            prompt: input["prompt"]
                .as_str()
                .unwrap_or_default()
                .chars()
                .take(64 * 1024)
                .collect(),
            provider_id: None,
            result: None,
            result_truncated: false,
            reported_tokens: None,
        }
    }

    /// A terminal task notification can precede queued forwarded text.
    /// A late display frame grants no authority and must not reopen the task.
    /// Tool calls, results and permission requests still use active correlation.
    pub(super) fn retired_child_tail(&self, value: &Value) -> Result<bool> {
        let Some(parent) = value.get("parent_tool_use_id").and_then(Value::as_str) else {
            return Ok(false);
        };
        let Some((child, _)) = self
            .native
            .retired_children
            .iter()
            .find(|(_, p)| p == parent)
        else {
            return Ok(false);
        };
        self.check_session(value)?;
        ensure!(
            value
                .get("agent_id")
                .is_none_or(|id| id.as_str() == Some(child)),
            "The retired Claude child execution ID does not match"
        );
        Ok(match value["type"].as_str() {
            Some("stream_event" | "tool_use_summary") => true,
            Some("assistant") => value
                .pointer("/message/content")
                .and_then(Value::as_array)
                .is_some_and(|blocks| {
                    blocks.iter().all(|block| {
                        matches!(
                            block["type"].as_str(),
                            Some("text" | "thinking" | "redacted_thinking")
                        )
                    })
                }),
            _ => false,
        })
    }

    pub(super) fn child_parent(&self, value: &Value) -> Result<Option<String>> {
        let Some(id) = value.get("parent_tool_use_id").filter(|v| !v.is_null()) else {
            return Ok(None);
        };
        let id = id
            .as_str()
            .context("Invalid Claude child execution parent ID")?;
        ensure!(
            self.native.tools.get(id).is_some_and(|t| is_tool(&t.name)
                && t.permission != Some(false)
                && valid_request(&t.input)),
            "The child execution is not part of the approved Claude delegation"
        );
        Ok(Some(id.into()))
    }

    pub(super) fn check_child_permission(&self, key: &str, params: &Value) -> Result<()> {
        let tool = self
            .native
            .tools
            .get(key)
            .context("The Claude approval has no matching tool")?;
        let agent = params.get("agent_id").and_then(Value::as_str);
        match &tool.parent {
            Some(parent) => ensure!(
                agent.is_some_and(|id| self.native.children.get(id) == Some(parent)),
                "The Claude child tool execution ID or permissions do not match"
            ),
            None => ensure!(
                agent.is_none(),
                "The primary Claude tool has a child execution ID"
            ),
        }
        Ok(())
    }

    /// Shows a child's progress under its parent's record. A parent tool
    /// without a record, such as Monitor, shows none.
    pub(super) fn child_progress(&mut self, parent: &str, text: String) -> Result<()> {
        let tool = self
            .native
            .tools
            .get(parent)
            .context("The Claude child execution has no matching tool")?;
        let Some(run) = &tool.run else {
            return Ok(());
        };
        self.emit(ClaudeEvent::SubagentProgress {
            run_id: run.id,
            text,
        });
        Ok(())
    }

    pub(super) fn child_system(&mut self, store: &mut Store, value: &Value) -> Result<()> {
        let id = protocol::text(value, "task_id")?;
        ensure!(
            id.len() <= 1024,
            "The Claude child execution ID is too long"
        );
        match protocol::text(value, "subtype")? {
            "task_started" => {
                let parent = protocol::text(value, "tool_use_id")?;
                let tool = self
                    .native
                    .tools
                    .get_mut(parent)
                    .context("The Claude child execution has no matching delegation")?;
                ensure!(
                    tool.permission != Some(false) && !self.native.children.contains_key(id),
                    "The Claude child execution configuration differs from the approval"
                );
                // A delegation records its child's ID. Other tools, such as
                // Monitor, can run as a task too; they keep no record here, but
                // the child is still linked so its status and stop are tracked.
                if let Some(run) = tool.run.as_mut() {
                    if let AgentTool::Subagent { provider_id, .. } = &mut run.tool {
                        ensure!(provider_id.is_none(), "The Claude delegation started twice");
                        *provider_id = Some(id.into());
                    }
                    *run = store.record_agent_tool(run.clone())?;
                }
                self.native.children.insert(id.into(), parent.into());
                self.native.unlinked_tasks.remove(id);
                self.native.retired_children.retain(|(old, _)| old != id);
                if self.state.turn_status != Some(TurnStatus::Running) {
                    self.interrupt_children()?;
                } else if let Some(outcome) = store.attempt(self.state.attempt_id)?.stop_requested {
                    self.interrupt(store, outcome)?;
                }
            }
            "task_updated" | "task_progress" | "task_notification" => {
                let status = value
                    .pointer("/patch/status")
                    .or_else(|| value.get("status"))
                    .and_then(Value::as_str);
                let finished =
                    matches!(status, Some("completed" | "failed" | "killed" | "stopped"));
                if let Some((_, parent)) = self
                    .native
                    .retired_children
                    .iter()
                    .find(|(old, _)| old == id)
                {
                    ensure!(
                        value
                            .get("tool_use_id")
                            .is_none_or(|v| v.as_str() == Some(parent)),
                        "The Claude child status has a different delegation ID"
                    );
                    ensure!(
                        finished,
                        "A finished Claude child execution became active again"
                    );
                    return Ok(());
                }
                // On --resume the CLI reports that a task the previous process
                // left running did not finish, before or after the first prompt.
                // This process never ran that task: no tool of its own started
                // it and it never listed it.
                let unowned = !self.native.children.contains_key(id)
                    && !self.native.unlinked_tasks.contains(id)
                    && value
                        .get("tool_use_id")
                        .and_then(Value::as_str)
                        .is_none_or(|tool| !self.native.tools.contains_key(tool));
                if self.state.resumed && finished && unowned {
                    return Ok(());
                }
                let parent = self
                    .native
                    .children
                    .get(id)
                    .context("Unknown Claude child execution status")?
                    .clone();
                ensure!(
                    value
                        .get("tool_use_id")
                        .is_none_or(|v| v.as_str() == Some(&parent)),
                    "The Claude child status has a different delegation ID"
                );
                if finished && self.native.background.remove(&parent) {
                    ensure!(
                        !self
                            .native
                            .tools
                            .values()
                            .any(|t| t.parent.as_deref() == Some(&parent)),
                        "A Claude background task still has active tools"
                    );
                    if let Some(mut tool) = self.native.tools.remove(&parent) {
                        if let Some(mut run) = tool.run.take() {
                            run.status = background_end(status, tool.stopped);
                            let run = store.record_agent_tool(run)?;
                            self.emit(ClaudeEvent::Tool(run));
                        }
                    }
                    self.retire_child(id);
                    return Ok(());
                }
                if let Some(status) = status {
                    self.child_progress(&parent, format!("Child execution status · {status}"))?;
                } else if value["subtype"] == "task_progress" {
                    self.child_progress(&parent, "Child execution progress".into())?;
                }
            }
            _ => anyhow::bail!("Unsupported Claude child execution event"),
        }
        Ok(())
    }

    pub(super) fn finish_subagent(
        &mut self,
        store: &mut Store,
        key: &str,
        value: &Value,
        block: &Value,
    ) -> Result<()> {
        let Some(tool) = self.native.tools.get(key).filter(|t| is_tool(&t.name)) else {
            return Ok(());
        };
        let allowed = tool.permission != Some(false);
        if value
            .pointer("/tool_use_result/status")
            .and_then(Value::as_str)
            .is_some_and(|s| matches!(s, "running" | "async_launched"))
        {
            return Ok(());
        }
        // The CLI cancels a waiting child permission, then returns the failed
        // Agent result without a separate result for that unexecuted tool.
        // Only explicitly denied/revoked calls can be retired this way; one
        // already shown, such as a file change, ends as declined.
        if block["is_error"] == true {
            let revoked: Vec<_> = self
                .native
                .tools
                .extract_if(.., |_, t| {
                    t.parent.as_deref() == Some(key) && t.permission == Some(false)
                })
                .filter_map(|(_, t)| t.run)
                .collect();
            for mut run in revoked {
                run.status = AgentToolStatus::Declined;
                let run = store.record_agent_tool(run)?;
                self.emit(ClaudeEvent::Tool(run));
            }
        }
        ensure!(
            !self
                .native
                .tools
                .values()
                .any(|t| t.parent.as_deref() == Some(key)),
            "The Claude child tool has not stopped"
        );
        let output = value.get("tool_use_result");
        if allowed && block["is_error"] != true {
            ensure!(
                output.and_then(|v| v.get("status")).and_then(Value::as_str) == Some("completed"),
                "Could not confirm Claude delegation completion"
            );
        }
        let run = self
            .native
            .tools
            .get_mut(key)
            .context("The Claude child tool record is missing")?
            .run
            .as_mut()
            .context("The Claude delegation record is missing")?;
        let AgentTool::Subagent {
            provider_id,
            result,
            result_truncated,
            reported_tokens,
            model,
            ..
        } = &mut run.tool
        else {
            unreachable!()
        };
        if allowed && block["is_error"] != true {
            ensure!(
                provider_id.is_some(),
                "Could not confirm the Claude child execution start"
            );
        }
        if let Some(actual) = output
            .and_then(|o| o.get("agentId"))
            .and_then(Value::as_str)
        {
            ensure!(
                provider_id.as_deref() == Some(actual),
                "The Claude delegation result has a different execution ID"
            );
        }
        if let Some(actual) = output
            .and_then(|o| o.get("resolvedModel"))
            .and_then(Value::as_str)
        {
            *model = actual.into();
        }
        let content = &block["content"];
        let text = content
            .as_str()
            .map(String::from)
            .unwrap_or_else(|| content.to_string());
        let (clipped, truncated) = crate::timeline::clip(&text, 16 * 1024);
        *result = Some(clipped);
        *result_truncated = truncated;
        *reported_tokens = output
            .and_then(|o| o.get("totalTokens"))
            .and_then(Value::as_i64)
            .filter(|n| *n >= 0);
        if let Some(id) = provider_id.clone() {
            self.retire_child(&id);
        }
        Ok(())
    }

    pub(super) fn interrupt_children(&mut self) -> Result<()> {
        let owned_children = self
            .native
            .children
            .keys()
            .chain(self.native.unlinked_tasks.iter());
        for child in owned_children {
            if !self.native.stop_requests.values().any(|id| id == child) {
                let request = self.wire.request("stop_task", json!({"task_id":child}))?;
                self.native.stop_requests.insert(request, child.clone());
            }
        }
        for parent in self.native.children.values() {
            if let Some(tool) = self.native.tools.get_mut(parent) {
                tool.stopped = true;
            }
        }
        Ok(())
    }
}
