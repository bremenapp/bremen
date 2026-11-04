//! Native helper hooks correlate observed calls with their completion. The
//! platform owns tool permissions and can normalize arguments during execution.
use super::{
    bridge, ensure, json, transcript, AgentTool, AgentToolRun, AgentToolStatus, AntigravityAttempt,
    AntigravityEvent, Assignment, BTreeMap, Context, Result, Store, Usage, Value,
};
use crate::antigravity;
use crate::antigravity::protocol;

pub(super) struct Child {
    pub(super) run: AgentToolRun,
    pub(super) tools: BTreeMap<u64, String>,
    last_step: Option<u64>,
}

pub(super) fn tool(assignment: &Assignment, input: &Value) -> AgentTool {
    let child = &input["Subagents"][0];
    AgentTool::Subagent {
        role: assignment.role.clone(),
        model: "unreported".into(),
        effort: "model-defined".into(),
        description: child["Role"]
            .as_str()
            .unwrap_or("Unsupported delegation")
            .chars()
            .take(512)
            .collect(),
        prompt: child["Prompt"]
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

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
}

impl AntigravityAttempt {
    pub(super) fn finish_spawn(
        &mut self,
        store: &mut Store,
        index: u64,
        step: &Value,
    ) -> Result<()> {
        let native = &mut self.native;
        ensure!(
            !native.stop_seen,
            "A Antigravity delegation result arrived after the termination hook"
        );
        let tool = native
            .tools
            .remove(&index)
            .context("The Antigravity delegation result has no matching start")?;
        ensure!(
            tool.name == "invoke_subagent",
            "The Antigravity delegation result name changed"
        );
        let failed = step["state"] == "ERROR";
        ensure!(
            failed || step["state"] == "DONE",
            "Invalid Antigravity delegation result status"
        );
        let children = step
            .pointer("/subagent_info/subagents")
            .and_then(Value::as_array)
            .context("The Antigravity delegation result has no child execution list")?;
        if failed {
            ensure!(
                children.is_empty(),
                "Child executions remain after failed Antigravity delegation"
            );
            if let Some(mut run) = tool.run {
                run.status = if tool.permission == Some(true) {
                    AgentToolStatus::Failed
                } else {
                    AgentToolStatus::Declined
                };
                self.emit(AntigravityEvent::Tool(store.record_agent_tool(run)?));
            }
            return Ok(());
        }
        let input = tool.input.unwrap_or(tool.parameters);
        ensure!(
            tool.permission != Some(false),
            "Antigravity executed a denied delegation"
        );
        ensure!(
            children.len() <= 64,
            "Too many reported Antigravity children"
        );
        let mut events = Vec::new();
        for (child_index, child) in children.iter().enumerate() {
            let requested = &input["Subagents"][child_index];
            let id = protocol::text(child, "conversation_id")?;
            ensure!(
                valid_id(id)
                    && id != self.state.session_id
                    && !native.children.contains_key(id)
                    && child["role"] == requested["Role"]
                    && child["initial_prompt"] == requested["Prompt"],
                "The Antigravity child execution request or workspace does not match"
            );
            ensure!(
                native.children.len() < 64,
                "Too many unfinished Antigravity child executions"
            );
            let mut run = tool.run.clone().unwrap_or(AgentToolRun {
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
                tool: self::tool(&self.assignment, &input),
            });
            if child_index > 0 {
                run.id = 0;
                run.item_id = format!("{index}:{id}");
            }
            run.tool = self::tool(&self.assignment, &json!({"Subagents":[requested]}));
            let AgentTool::Subagent { provider_id, .. } = &mut run.tool else {
                anyhow::bail!("The Antigravity delegation record type does not match")
            };
            *provider_id = Some(id.into());
            let run = store.record_agent_tool(run)?;
            native.children.insert(
                id.into(),
                Child {
                    run: run.clone(),
                    tools: BTreeMap::new(),
                    last_step: None,
                },
            );
            // The pinned parent result reports its own steps. Child tokens are not
            // exposed by this stream or the hook transcript. Keep a missing meter
            // instead of calling the parent subtotal complete or inventing zeros.
            let usage = Usage {
                meter: format!("gemini-child:{id}"),
                model: "unreported".into(),
                input_tokens: None,
                output_tokens: None,
                cached_input_tokens: None,
                cache_creation_input_tokens: None,
                reasoning_output_tokens: None,
                cost: None,
                is_final: false,
                context_tokens: None,
                context_window: None,
            };
            let seq = store.attempt(self.state.attempt_id)?.last_seq + 1;
            store.record_usage(self.state.attempt_id, seq, usage.clone())?;
            events.push(AntigravityEvent::Tool(run));
            events.push(AntigravityEvent::Usage(usage));
        }
        for event in events {
            self.emit(event);
        }
        Ok(())
    }

    pub(super) fn child_hook(
        &mut self,
        store: &mut Store,
        channel: u64,
        value: &Value,
        post: bool,
    ) -> Result<bool> {
        let id = protocol::text(value, "conversationId")?;
        ensure!(valid_id(id), "Invalid Antigravity child execution number");
        let native = &mut self.native;
        let Some(child) = native.children.get_mut(id) else {
            // Nested and platform-internal sessions need not appear in the
            // primary stream. This grants nothing: the platform applies policy.
            native.bridge.reply(
                channel,
                if post {
                    bridge::OBSERVED
                } else if value.get("toolCall").is_none() {
                    bridge::STOP
                } else if store
                    .attempt(self.state.attempt_id)?
                    .stop_requested
                    .is_some()
                {
                    bridge::DENY
                } else {
                    bridge::ALLOW
                },
            )?;
            return Ok(true);
        };
        let brain = self.profile.root.join("antigravity-cli/brain").join(id);
        ensure!(
            value["artifactDirectoryPath"] == json!(brain)
                && value["transcriptPath"]
                    == json!(brain.join(".system_generated/logs/transcript_full.jsonl")),
            "The Antigravity child execution model or workspace does not match"
        );
        if value.get("toolCall").is_none() {
            ensure!(
                !post
                    && value["executionNum"].as_u64() == Some(0)
                    && value["fullyIdle"] == true
                    && value["terminationReason"].is_string()
                    && child.tools.is_empty(),
                "Could not confirm Antigravity child tool termination"
            );
            let mut child = native
                .children
                .remove(id)
                .context("The Antigravity child record is missing")?;
            let failed = value
                .get("error")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.is_empty());
            child.run.status = if failed {
                AgentToolStatus::Failed
            } else {
                AgentToolStatus::Completed
            };
            // This log supplies display text, not the read/idle receipts above.
            // Missing or damaged display evidence must not turn confirmed
            // provider cleanup into a protocol failure or retain the lease.
            let (report, clipped) =
                transcript::child_report(&self.profile.root, id).unwrap_or((None, true));
            if let AgentTool::Subagent {
                result,
                result_truncated,
                ..
            } = &mut child.run.tool
            {
                *result = report;
                *result_truncated = clipped;
            }
            let run = store.record_agent_tool(child.run)?;
            native.bridge.reply(channel, bridge::STOP)?;
            self.emit(AntigravityEvent::Tool(run));
            return Ok(true);
        }
        let call = &value["toolCall"];
        let name = protocol::text(call, "name")?;
        ensure!(
            call["args"].is_object(),
            "Antigravity child tool arguments are missing"
        );
        let step = value["stepIdx"]
            .as_u64()
            .context("The Antigravity child tool step number is missing")?;
        if post {
            let tool = child
                .tools
                .remove(&step)
                .context("The Antigravity child tool result has no matching start")?;
            // Official browser tools can change includeSnapshot after the
            // pre-hook. Completion is bound to the child, step and tool name;
            // this observer does not replace the platform's approval contract.
            ensure!(
                tool == name,
                "The Antigravity child tool result name differs from its start"
            );
            native.bridge.reply(channel, bridge::OBSERVED)?;
            return Ok(true);
        }
        ensure!(
            child.tools.len() < 64 && child.last_step.is_none_or(|old| step > old),
            "Duplicate Antigravity child tool or tool retention limit exceeded"
        );
        child.last_step = Some(step);
        let denied = store
            .attempt(self.state.attempt_id)?
            .stop_requested
            .is_some()
            || (!self.assignment.writes_workspace
                && matches!(
                    name,
                    "write_to_file" | "replace_file_content" | "multi_replace_file_content"
                ));
        if denied {
            native.bridge.reply(channel, bridge::DENY)?;
            return Ok(true);
        }
        child.tools.insert(step, name.into());
        self.state
            .quota
            .authorize(&self.assignment, &self.policy, antigravity::now()?)?;
        store.activate_provider_turn(
            self.state.attempt_id,
            &self.state,
            &self.policy,
            &self.state.quota.observations,
            || native.bridge.reply(channel, bridge::ALLOW),
        )?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::antigravity::native::NativeState;

    #[test]
    fn role_handoff_waits_for_child_stop_after_command_result() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let bridge = bridge::Bridge::bind(&directory.path().join("g"))?;
        let mut native = NativeState::new(bridge);
        assert!(native.role_boundary_ready());
        native.children.insert(
            "child".into(),
            Child {
                run: AgentToolRun {
                    started_ms: None,
                    display: None,
                    id: 1,
                    attempt_id: 1,
                    turn_id: "turn".into(),
                    item_id: "spawn".into(),
                    status: AgentToolStatus::Running,
                    tool: AgentTool::Subagent {
                        role: "lead".into(),
                        model: "unreported".into(),
                        effort: "model-defined".into(),
                        description: "Inspect the workspace".into(),
                        prompt: "Run a command".into(),
                        provider_id: Some("child".into()),
                        result: None,
                        result_truncated: false,
                        reported_tokens: None,
                    },
                },
                tools: BTreeMap::from([(1, "run_command".into())]),
                last_step: Some(1),
            },
        );
        assert!(!native.role_boundary_ready());
        // PostToolUse removes the call even when WaitMsBeforeAsync returned
        // while the command process is still running. It cannot release a role.
        native.children.get_mut("child").unwrap().tools.remove(&1);
        assert!(!native.role_boundary_ready());
        // The fullyIdle Stop hook retires the child after its calls finish.
        native.children.remove("child");
        assert!(native.role_boundary_ready());
        Ok(())
    }
}
