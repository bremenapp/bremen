//! Native helpers stay inside the admitted role. Only the spawn gate grants a
//! child identity; its protected hooks witness reads and final idle state.
use super::*;

const NAME: &str = "sitta-reader";
const READS: &[&str] = &["view_file", "list_dir", "find_by_name", "grep_search"];

pub(super) struct Child {
    run: AgentToolRun,
    pub(super) tools: BTreeMap<u64, ChildTool>,
    last_step: Option<u64>,
}
pub(super) struct ChildTool {
    name: String,
    input: Value,
    permission: bool,
}

pub(in crate::gemini) fn child_instructions(
    store: &Store,
    assignment: &Assignment,
    workspace: &Path,
) -> Result<String> {
    let mut instructions = String::from("You are a read-only helper for the parent's current Sitta role. Inspect the assigned workspace using view_file, list_dir, find_by_name and grep_search. Return concise findings with file references and limitations, then finish. Your final response automatically returns to the parent. Do not write, execute commands, spawn agents, change models, or claim to complete another role. Do not send messages to other agents. Return a report, not a Sitta Decision object.");
    instructions.push_str(&format!(
        "\nAssigned task workspace: {}\nYour CLI working directory is an isolated configuration directory, not the task workspace. Resolve relative task paths against the assigned task workspace and use absolute paths for reads.",
        serde_json::to_string(workspace)?
    ));
    if let Some(execution) = &assignment.team {
        let team = store.execution_snapshot(execution.team)?.config;
        let role = team
            .roles
            .iter()
            .find(|r| r.id == assignment.role)
            .context("The delegated Gemini role is not in the team")?;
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
                .context("The delegated Gemini function is not in the team")?;
            instructions.push_str(&format!(
                "\nFunction {}:\n{}",
                function.name, function.instructions
            ));
        }
    }
    Ok(instructions)
}

pub(super) fn valid_request(input: &Value) -> bool {
    input.as_object().is_some_and(|v| {
        v.keys()
            .all(|k| matches!(k.as_str(), "Subagents" | "toolAction" | "toolSummary"))
    }) && input["Subagents"].as_array().is_some_and(|children| {
        children.len() == 1
            && children[0].as_object().is_some_and(|child| {
                child.keys().all(|k| {
                    matches!(
                        k.as_str(),
                        "TypeName" | "Role" | "Prompt" | "Model" | "Workspace"
                    )
                }) && child.get("TypeName").and_then(Value::as_str) == Some(NAME)
                    && ["Model", "Workspace"]
                        .iter()
                        .all(|k| child.get(*k).is_none_or(|v| v.as_str() == Some("inherit")))
                    && [("Role", 512), ("Prompt", 64 * 1024)]
                        .iter()
                        .all(|(k, max)| {
                            child
                                .get(*k)
                                .and_then(Value::as_str)
                                .is_some_and(|s| !s.trim().is_empty() && s.len() <= *max)
                        })
            })
    })
}

pub(super) fn tool(assignment: &Assignment, input: &Value) -> AgentTool {
    let child = &input["Subagents"][0];
    AgentTool::Subagent {
        role: assignment.role.clone(),
        model: assignment.model.model.clone(),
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

impl GeminiAttempt {
    pub(super) fn finish_spawn(
        &mut self,
        store: &mut Store,
        index: u64,
        step: &Value,
    ) -> Result<()> {
        let native = self.native.as_mut().unwrap();
        ensure!(
            !native.stop_seen,
            "A Gemini delegation result arrived after the termination hook"
        );
        let tool = native
            .tools
            .remove(&index)
            .context("The Gemini delegation result has no matching start")?;
        ensure!(
            tool.name == "invoke_subagent",
            "The Gemini delegation result name changed"
        );
        let failed = step["state"] == "ERROR";
        ensure!(
            failed || step["state"] == "DONE",
            "Invalid Gemini delegation result status"
        );
        let children = step
            .pointer("/subagent_info/subagents")
            .and_then(Value::as_array)
            .context("The Gemini delegation result has no child execution list")?;
        if failed {
            ensure!(
                children.is_empty(),
                "Child executions remain after failed Gemini delegation"
            );
            if let Some(i) = native
                .approvals
                .iter()
                .position(|r| r.child.is_none() && r.step == index)
            {
                let request = native.approvals.remove(i);
                let _ = native.bridge.reply(request.channel, bridge::DENY);
                self.emit(GeminiEvent::ApprovalResolved {
                    request,
                    decision: None,
                })?;
            }
            if let Some(mut run) = tool.run {
                run.status = if tool.permission == Some(true) {
                    AgentToolStatus::Failed
                } else {
                    AgentToolStatus::Declined
                };
                self.emit(GeminiEvent::Tool(store.record_agent_tool(run)?))?;
            }
            return Ok(());
        }
        let input = tool
            .input
            .context("Gemini delegation approval arguments are missing")?;
        ensure!(
            tool.permission == Some(true) && valid_request(&input) && children.len() == 1,
            "The Gemini child execution count differs from the approved delegation"
        );
        let child = &children[0];
        let requested = &input["Subagents"][0];
        let id = text(child, "conversation_id")?;
        ensure!(
            valid_id(id)
                && id != self.state.session_id
                && !native.children.contains_key(id)
                && child["type_name"] == NAME
                && child["role"] == requested["Role"]
                && child["initial_prompt"] == requested["Prompt"]
                && child["workspace_uris"]
                    == json!([format!("file://{}", self.profile.cwd.display())]),
            "The Gemini child execution request or workspace does not match"
        );
        ensure!(
            native.children.len() < 64,
            "Too many unfinished Gemini child executions"
        );
        let mut run = tool
            .run
            .context("The Gemini delegation record is missing")?;
        let AgentTool::Subagent { provider_id, .. } = &mut run.tool else {
            anyhow::bail!("The Gemini delegation record type does not match")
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
            model: self.assignment.model.model.clone(),
            input_tokens: None,
            output_tokens: None,
            cached_input_tokens: None,
            cache_creation_input_tokens: None,
            reasoning_output_tokens: None,
            cost: None,
            is_final: false,
        };
        let seq = store.attempt(self.state.attempt_id)?.last_seq + 1;
        store.record_usage(self.state.attempt_id, seq, usage.clone())?;
        self.emit(GeminiEvent::Tool(run))?;
        self.emit(GeminiEvent::Usage(usage))
    }

    pub(super) fn child_hook(
        &mut self,
        store: &mut Store,
        channel: u64,
        value: &Value,
        post: bool,
    ) -> Result<bool> {
        let id = text(value, "conversationId")?;
        ensure!(valid_id(id), "Invalid Gemini child execution number");
        let native = self.native.as_mut().unwrap();
        let Some(child) = native.children.get_mut(id) else {
            ensure!(
                native
                    .tools
                    .values()
                    .any(|t| t.name == "invoke_subagent" && t.permission == Some(true)),
                "The child execution is not part of the approved Gemini delegation"
            );
            // The socket can arrive before the spawn result on stdout.
            return Ok(false);
        };
        let brain = self.profile.root.join("antigravity-cli/brain").join(id);
        ensure!(
            value["modelName"] == self.assignment.model.model
                && value["workspacePaths"] == json!([self.profile.cwd])
                && value["artifactDirectoryPath"] == json!(brain)
                && value["transcriptPath"]
                    == json!(brain.join(".system_generated/logs/transcript_full.jsonl")),
            "The Gemini child execution model or workspace does not match"
        );
        if value.get("toolCall").is_none() {
            ensure!(
                !post
                    && value["executionNum"].as_u64() == Some(0)
                    && value["fullyIdle"] == true
                    && value["terminationReason"].is_string()
                    && child.tools.is_empty()
                    && !native
                        .approvals
                        .iter()
                        .any(|r| r.child.as_deref() == Some(id)),
                "Could not confirm Gemini child tool termination"
            );
            let mut child = native.children.remove(id).unwrap();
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
            self.emit(GeminiEvent::Tool(run))?;
            return Ok(true);
        }
        let call = &value["toolCall"];
        let name = text(call, "name")?;
        let input = call
            .get("args")
            .filter(|v| v.is_object())
            .context("Gemini child tool arguments are missing")?;
        let step = value["stepIdx"]
            .as_u64()
            .context("The Gemini child tool step number is missing")?;
        if post {
            let tool = child
                .tools
                .remove(&step)
                .context("The Gemini child tool result has no matching approval")?;
            ensure!(
                tool.permission && tool.name == name && tool.input == *input,
                "The Gemini child tool result differs from the approval"
            );
            native.bridge.reply(channel, bridge::OBSERVED)?;
            return Ok(true);
        }
        ensure!(
            child.tools.len() < 64 && child.last_step.is_none_or(|old| step > old),
            "Duplicate Gemini child tool or tool retention limit exceeded"
        );
        ensure!(
            READS.contains(&name)
                || name == "finish"
                || (name == "send_message"
                    && input["Recipient"] == self.state.session_id
                    && input["Message"]
                        .as_str()
                        .is_some_and(|s| !s.is_empty() && s.len() <= 64 * 1024)),
            "Unauthorized Gemini child tool: {name}"
        );
        child.last_step = Some(step);
        let internal = matches!(name, "finish" | "send_message");
        child.tools.insert(
            step,
            ChildTool {
                name: name.into(),
                input: input.clone(),
                permission: internal,
            },
        );
        if internal {
            self.state
                .quota
                .authorize(&self.assignment, &self.policy, now()?)?;
            store.activate_provider_turn(
                self.state.attempt_id,
                &self.state,
                &self.policy,
                &self.state.quota.observations,
                || native.bridge.reply(channel, bridge::ALLOW),
            )?;
        } else {
            let request = GeminiApproval {
                identity: crate::identity::fresh()?,
                channel,
                step,
                child: Some(id.into()),
                attempt_id: self.state.attempt_id,
                turn_id: self.state.turn_id.clone().unwrap(),
                params: json!({"tool_name":name,"input":input,"child_id":id,"parent_item_id":child.run.item_id}),
            };
            native.approvals.push(request.clone());
            self.emit(GeminiEvent::Approval(request))?;
        }
        Ok(true)
    }

    pub(super) fn answer_child(
        &mut self,
        store: &mut Store,
        request: &GeminiApproval,
        mut decision: ApprovalDecision,
    ) -> Result<()> {
        let native = self.native.as_mut().unwrap();
        let index = native
            .approvals
            .iter()
            .position(|r| r == request)
            .context("The Gemini child approval does not match the current request")?;
        ensure!(
            self.state.turn_status == Some(TurnStatus::Running)
                && self.state.turn_id.as_deref() == Some(&request.turn_id)
                && !self.state.protocol_failed,
            "The Gemini child approval turn has ended"
        );
        let stopping = store.attempt(self.state.attempt_id)?.stop_requested;
        if stopping.is_some() {
            decision = ApprovalDecision::Cancel;
        }
        let child = native
            .children
            .get_mut(request.child.as_ref().unwrap())
            .context("The Gemini child execution is missing")?;
        let tool = child
            .tools
            .get_mut(&request.step)
            .context("The Gemini child approval tool is missing")?;
        let field = match tool.name.as_str() {
            "view_file" => "AbsolutePath",
            "list_dir" => "DirectoryPath",
            "find_by_name" => "SearchDirectory",
            "grep_search" => "SearchPath",
            _ => anyhow::bail!("This is not a Gemini child read approval"),
        };
        if decision == ApprovalDecision::Approve {
            let path = Path::new(text(&tool.input, field)?);
            if !path.is_absolute()
                || !path.starts_with(&native.workspace)
                || path
                    .components()
                    .any(|c| matches!(c, std::path::Component::ParentDir))
            {
                decision = ApprovalDecision::Decline;
            }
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
            tool.permission = true;
        } else {
            let sent = native.bridge.reply(request.channel, bridge::DENY);
            if decision != ApprovalDecision::Cancel {
                sent?;
            }
            // A rejected PreToolUse has no PostToolUse in the pinned CLI.
            child.tools.remove(&request.step);
        }
        native.approvals.remove(index);
        if decision == ApprovalDecision::Cancel {
            self.interrupt(store, stopping.unwrap_or(Outcome::Cancelled))?;
        }
        self.emit(GeminiEvent::ApprovalResolved {
            request: request.clone(),
            decision: Some(decision),
        })
    }
}
