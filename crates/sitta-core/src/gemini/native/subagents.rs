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
            .context("Gemini 위임 역할이 팀에 없습니다")?;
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
                .context("Gemini 위임 기능이 팀에 없습니다")?;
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
            .unwrap_or("지원하지 않는 위임")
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
            "Gemini 종료 훅 뒤 위임 결과가 도착했습니다"
        );
        let tool = native
            .tools
            .remove(&index)
            .context("Gemini 위임 결과에 해당하는 시작이 없습니다")?;
        ensure!(
            tool.name == "invoke_subagent",
            "Gemini 위임 결과 이름이 바뀌었습니다"
        );
        let failed = step["state"] == "ERROR";
        ensure!(
            failed || step["state"] == "DONE",
            "Gemini 위임 결과 상태가 잘못됐습니다"
        );
        let children = step
            .pointer("/subagent_info/subagents")
            .and_then(Value::as_array)
            .context("Gemini 위임 결과에 하위 실행 목록이 없습니다")?;
        if failed {
            ensure!(
                children.is_empty(),
                "실패한 Gemini 위임에 하위 실행이 남아 있습니다"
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
        let input = tool.input.context("Gemini 위임 승인 인수가 없습니다")?;
        ensure!(
            tool.permission == Some(true) && valid_request(&input) && children.len() == 1,
            "승인한 Gemini 위임과 하위 실행 수가 다릅니다"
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
            "Gemini 하위 실행의 요청·작업 공간이 다릅니다"
        );
        ensure!(
            native.children.len() < 64,
            "Gemini 미종료 하위 실행이 너무 많습니다"
        );
        let mut run = tool.run.context("Gemini 위임 기록이 없습니다")?;
        let AgentTool::Subagent { provider_id, .. } = &mut run.tool else {
            anyhow::bail!("Gemini 위임 기록 종류가 다릅니다")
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
        ensure!(valid_id(id), "Gemini 하위 실행 번호가 잘못됐습니다");
        let native = self.native.as_mut().unwrap();
        let Some(child) = native.children.get_mut(id) else {
            ensure!(
                native
                    .tools
                    .values()
                    .any(|t| t.name == "invoke_subagent" && t.permission == Some(true)),
                "승인한 Gemini 위임에 속하지 않는 하위 실행입니다"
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
            "Gemini 하위 실행의 모델·작업 경로가 다릅니다"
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
                "Gemini 하위 도구 종료를 확인할 수 없습니다"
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
            .context("Gemini 하위 도구 인수가 없습니다")?;
        let step = value["stepIdx"]
            .as_u64()
            .context("Gemini 하위 도구 단계 번호가 없습니다")?;
        if post {
            let tool = child
                .tools
                .remove(&step)
                .context("Gemini 하위 도구 결과에 해당하는 승인이 없습니다")?;
            ensure!(
                tool.permission && tool.name == name && tool.input == *input,
                "Gemini 하위 도구 결과가 승인과 다릅니다"
            );
            native.bridge.reply(channel, bridge::OBSERVED)?;
            return Ok(true);
        }
        ensure!(
            child.tools.len() < 64 && child.last_step.is_none_or(|old| step > old),
            "Gemini 하위 도구가 중복됐거나 보관 한도를 넘었습니다"
        );
        ensure!(
            READS.contains(&name)
                || name == "finish"
                || (name == "send_message"
                    && input["Recipient"] == self.state.session_id
                    && input["Message"]
                        .as_str()
                        .is_some_and(|s| !s.is_empty() && s.len() <= 64 * 1024)),
            "허용하지 않은 Gemini 하위 도구입니다: {name}"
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
            .context("Gemini 하위 승인이 현재 요청과 다릅니다")?;
        ensure!(
            self.state.turn_status == Some(TurnStatus::Running)
                && self.state.turn_id.as_deref() == Some(&request.turn_id)
                && !self.state.protocol_failed,
            "Gemini 하위 승인 턴이 종료됐습니다"
        );
        let stopping = store.attempt(self.state.attempt_id)?.stop_requested;
        if stopping.is_some() {
            decision = ApprovalDecision::Cancel;
        }
        let child = native
            .children
            .get_mut(request.child.as_ref().unwrap())
            .context("Gemini 하위 실행이 없습니다")?;
        let tool = child
            .tools
            .get_mut(&request.step)
            .context("Gemini 하위 승인 도구가 없습니다")?;
        let field = match tool.name.as_str() {
            "view_file" => "AbsolutePath",
            "list_dir" => "DirectoryPath",
            "find_by_name" => "SearchDirectory",
            "grep_search" => "SearchPath",
            _ => anyhow::bail!("Gemini 하위 읽기 승인이 아닙니다"),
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
