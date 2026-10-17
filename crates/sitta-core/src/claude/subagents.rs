//! Foreground, read-only native helpers. A helper is part of the admitted role,
//! not a new team assignment or an independent completion assessment.
use super::*;

pub(super) fn is_tool(name: &str) -> bool {
    matches!(name, "Agent" | "Task")
}

pub(super) const NAME: &str = "sitta-reader";
pub(super) const READ_TOOLS: &[&str] = &["Read", "Glob", "Grep", "Skill"];

pub(super) fn valid_request(input: &Value) -> bool {
    input.as_object().is_some_and(|o| {
        o.keys().all(|k| {
            matches!(
                k.as_str(),
                "subagent_type" | "prompt" | "description" | "run_in_background"
            )
        }) && input["subagent_type"].as_str() == Some(NAME)
            && ["prompt", "description"].iter().all(|k| {
                input[*k]
                    .as_str()
                    .is_some_and(|s| !s.trim().is_empty() && s.len() <= 64 * 1024)
            })
            && input
                .get("run_in_background")
                .is_none_or(|v| v.as_bool() == Some(false))
    })
}

impl ClaudeAttempt {
    pub(super) fn child_definition(&self, store: &Store) -> Result<Value> {
        let mut instructions = String::from("You are a read-only helper for the parent's current Sitta role. Follow the bounded delegation request. Inspect actual files using Read, Glob and Grep. Return concise findings with file references and limitations. Do not write files, execute commands, spawn agents, change models, or claim to complete another role. Return a report, not a Sitta Decision object.");
        if let Some(execution) = &self.assignment.team {
            let team = store.execution_snapshot(execution.team)?.config;
            let role = team
                .roles
                .iter()
                .find(|r| r.id == self.assignment.role)
                .context("The delegated Claude role is not in the team")?;
            instructions.push_str(&format!(
                "\nTeam instructions:\n{}\nRole {}:\n{}",
                team.instructions, role.name, role.instructions
            ));
            if let Some(id) = execution
                .function
                .as_ref()
                .filter(|id| id.as_str() != LEAD_CONVERSATION_FUNCTION)
            {
                let function = team
                    .functions
                    .iter()
                    .find(|f| &f.id == id)
                    .context("The delegated Claude function is not in the team")?;
                instructions.push_str(&format!(
                    "\nFunction {}:\n{}",
                    function.name, function.instructions
                ));
            }
        }
        let mut definition = json!({NAME:{"description":"Read-only exploration or review within the current assigned role; returns findings to the parent.",
            "prompt":instructions,"tools":READ_TOOLS,"disallowedTools":["Agent","Bash","Write","Edit"],
            "model":self.assignment.model.model,"omitClaudeMd":false}});
        if let Some(effort) = &self.effort {
            definition[NAME]["effort"] = effort.clone().into();
        }
        Ok(definition)
    }

    pub(super) fn check_child_definition(&self, init: &Value) -> Result<()> {
        let agents = init
            .get("agents")
            .and_then(Value::as_array)
            .context("The Claude subagent configuration is missing")?;
        ensure!(
            agents.len() == 1
                && agents[0]["name"] == NAME
                && agents[0]["model"] == self.assignment.model.model,
            "The Claude subagent or model configuration changed"
        );
        Ok(())
    }

    pub(super) fn subagent_tool(&self, input: &Value) -> AgentTool {
        AgentTool::Subagent {
            role: self.assignment.role.clone(),
            model: self.assignment.model.model.clone(),
            effort: self
                .effort
                .clone()
                .unwrap_or_else(|| "model-defined".into()),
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

    pub(super) fn child_parent(&self, value: &Value) -> Result<Option<String>> {
        let Some(id) = value.get("parent_tool_use_id").filter(|v| !v.is_null()) else {
            return Ok(None);
        };
        let id = id
            .as_str()
            .context("Invalid Claude child execution parent ID")?;
        ensure!(
            self.state.turn_status == Some(TurnStatus::Running)
                && self.native.tools.get(id).is_some_and(|t| is_tool(&t.name)
                    && t.permission == Some(true)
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
                agent.is_some_and(|id| self.native.children.get(id) == Some(parent))
                    && READ_TOOLS.contains(&tool.name.as_str()),
                "The Claude child tool execution ID or permissions do not match"
            ),
            None => ensure!(
                agent.is_none(),
                "The primary Claude tool has a child execution ID"
            ),
        }
        Ok(())
    }

    pub(super) fn child_progress(&mut self, parent: &str, text: String) -> Result<()> {
        let run = self
            .native
            .tools
            .get(parent)
            .and_then(|t| t.run.as_ref())
            .context("The Claude delegation record is missing")?;
        self.emit(ClaudeEvent::SubagentProgress {
            run_id: run.id,
            text,
        })
    }

    pub(super) fn child_system(&mut self, store: &mut Store, value: &Value) -> Result<()> {
        let id = text(value, "task_id")?;
        ensure!(
            id.len() <= 1024,
            "The Claude child execution ID is too long"
        );
        match text(value, "subtype")? {
            "task_started" => {
                let parent = text(value, "tool_use_id")?;
                let tool = self
                    .native
                    .tools
                    .get_mut(parent)
                    .context("The Claude child execution has no matching delegation")?;
                ensure!(
                    is_tool(&tool.name)
                        && tool.permission == Some(true)
                        && value["subagent_type"] == NAME
                        && value["task_type"] == "local_agent"
                        && value["is_backgrounded"] == false
                        && value["spawn_depth"] == 1
                        && !self.native.children.contains_key(id),
                    "The Claude child execution configuration differs from the approval"
                );
                let run = tool
                    .run
                    .as_mut()
                    .context("The Claude delegation record is missing")?;
                let AgentTool::Subagent { provider_id, .. } = &mut run.tool else {
                    anyhow::bail!("The Claude delegation type does not match")
                };
                ensure!(provider_id.is_none(), "The Claude delegation started twice");
                *provider_id = Some(id.into());
                *run = store.record_agent_tool(run.clone())?;
                self.native.children.insert(id.into(), parent.into());
                if let Some(outcome) = store.attempt(self.state.attempt_id)?.stop_requested {
                    self.interrupt(store, outcome)?;
                }
            }
            "task_updated" | "task_progress" | "task_notification" => {
                let status = value
                    .pointer("/patch/status")
                    .or_else(|| value.get("status"))
                    .and_then(Value::as_str);
                if self.native.retired_children.iter().any(|old| old == id) {
                    ensure!(
                        matches!(status, Some("completed" | "failed" | "killed" | "stopped"))
                            && value.pointer("/patch/is_backgrounded") != Some(&json!(true)),
                        "A finished Claude child execution became active again"
                    );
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
                ensure!(
                    value
                        .pointer("/patch/is_backgrounded")
                        .and_then(Value::as_bool)
                        != Some(true),
                    "The Claude child execution moved to the background"
                );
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
        key: &str,
        value: &Value,
        block: &Value,
    ) -> Result<()> {
        let Some(tool) = self.native.tools.get(key).filter(|t| is_tool(&t.name)) else {
            return Ok(());
        };
        let allowed = tool.permission == Some(true);
        // The CLI cancels a waiting child permission, then returns the failed
        // Agent result without a separate result for that unexecuted read.
        // Only explicitly denied/revoked read calls can be retired this way.
        if block["is_error"] == true {
            self.native.tools.retain(|_, t| {
                !(t.parent.as_deref() == Some(key)
                    && t.permission == Some(false)
                    && READ_TOOLS.contains(&t.name.as_str()))
            });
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
        if let Some(output) = output {
            ensure!(
                output
                    .get("resolvedModel")
                    .is_none_or(|m| m.as_str() == Some(&self.assignment.model.model))
                    && output
                        .get("modelsUsed")
                        .is_none_or(|models| models.as_array().is_some_and(|models| models
                            .iter()
                            .all(|m| m.as_str() == Some(&self.assignment.model.model)))),
                "The Claude child execution used a different model"
            );
        }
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
            .unwrap()
            .run
            .as_mut()
            .context("The Claude delegation record is missing")?;
        let AgentTool::Subagent {
            provider_id,
            result,
            result_truncated,
            reported_tokens,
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
        if let Some(id) = provider_id {
            self.native.children.remove(id);
            self.native.retired_children.push_back(id.clone());
            while self.native.retired_children.len() > 64 {
                self.native.retired_children.pop_front();
            }
        }
        Ok(())
    }

    pub(super) fn interrupt_children(&mut self) -> Result<()> {
        for child in self.native.children.keys() {
            if !self.native.stop_requests.values().any(|id| id == child) {
                let request = self.wire.request("stop_task", json!({"task_id":child}))?;
                self.native.stop_requests.insert(request, child.clone());
            }
        }
        Ok(())
    }
}
