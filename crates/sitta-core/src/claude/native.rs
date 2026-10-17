use super::*;

const TOOLS: &[&str] = &[
    "Read", "Write", "Edit", "Glob", "Grep", "Bash", "Agent", "Skill",
];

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

#[derive(Default)]
pub(super) struct NativeState {
    approvals: Vec<ClaudeApproval>,
    pub(super) tools: BTreeMap<String, Tool>,
    pub(super) children: BTreeMap<String, String>,
    pub(super) retired_children: VecDeque<String>,
    pub(super) stop_requests: BTreeMap<String, String>,
}
pub(super) struct Tool {
    pub(super) name: String,
    pub(super) input: Value,
    pub(super) permission: Option<bool>,
    pub(super) run: Option<AgentToolRun>,
    pub(super) parent: Option<String>,
}

pub(super) fn configure(spec: &mut ProcessCommand) -> Result<()> {
    let replace = |args: &mut Vec<std::ffi::OsString>, flag: &str, value: &str| -> Result<()> {
        let index = args
            .iter()
            .position(|v| v == flag)
            .context("missing Claude flag")?;
        args[index + 1] = value.into();
        Ok(())
    };
    replace(&mut spec.args, "--tools", &TOOLS.join(","))?;
    replace(&mut spec.args, "--permission-mode", "default")?;
    replace(&mut spec.args, "--allowedTools", "")?;
    replace(&mut spec.args, "--system-prompt", "Sitta coordinates the task, role, permissions, usage and verification. Use native development tools within the assigned workspace. Each tool request is authorized by the host. When useful, use Agent with subagent_type sitta-reader for a bounded read-only exploration or review within your current role. It uses your assigned model and effort; omit model, resume, isolation and background options. Wait for the result. The helper's report informs your judgment and does not satisfy another team's role. Keep commands in the foreground, report actual results separately from your assessment, and do not change configuration. A review or read-only call must remain read-only.")?;
    let i = spec.args.iter().position(|v| v == "--settings").unwrap() + 1;
    let mut settings: Value =
        serde_json::from_str(spec.args[i].to_str().context("invalid settings")?)?;
    settings["permissions"] = json!({"ask":TOOLS});
    spec.args[i] = serde_json::to_string(&settings)?.into();
    spec.args
        .extend(["--permission-prompt-tool".into(), "stdio".into()]);
    spec.args.push("--forward-subagent-text".into());
    spec.env
        .insert("CLAUDE_AGENT_SDK_DISABLE_BUILTIN_AGENTS".into(), "1".into());
    spec.env
        .insert("CLAUDE_CODE_DISABLE_BUNDLED_SKILLS".into(), "1".into());
    spec.env
        .insert("CLAUDE_CODE_DISABLE_BACKGROUND_TASKS".into(), "1".into());
    spec.env.insert(
        "CLAUDE_BASH_MAINTAIN_PROJECT_WORKING_DIR".into(),
        "1".into(),
    );
    spec.env_remove.retain(|key| !spec.env.contains_key(key));
    Ok(())
}

pub(super) fn validate_rules(value: &Value) -> Result<()> {
    let state = value.get("state").context("Claude 권한 규칙이 없습니다")?;
    let rules = state
        .get("rules")
        .and_then(Value::as_array)
        .context("Claude 권한 규칙이 없습니다")?;
    ensure!(
        state
            .get("errors")
            .is_none_or(|v| v.as_array().is_some_and(Vec::is_empty))
            && TOOLS.iter().all(|name| rules.iter().any(|r| r
                .get("behavior")
                .and_then(Value::as_str)
                == Some("ask")
                && r.get("source").and_then(Value::as_str) == Some("flagSettings")
                && r.get("rule").and_then(Value::as_str) == Some(name)
                && r.get("notInEffect").and_then(Value::as_bool) != Some(true))),
        "Claude 도구별 승인 규칙이 적용되지 않았습니다"
    );
    Ok(())
}
pub(super) fn validate_tools(names: &[Value]) -> Result<()> {
    // The pinned CLI emits its internal Task name in init, while SDK tool
    // frames and permission rules may use the public Agent alias.
    let names: Vec<Value> = names
        .iter()
        .map(|name| {
            if name == "Task" {
                json!("Agent")
            } else {
                name.clone()
            }
        })
        .collect();
    // Native distributions can provide search through Bash instead of Glob/Grep.
    ensure!(
        !names.is_empty()
            && names.len() <= TOOLS.len()
            && names
                .iter()
                .all(|n| n.as_str().is_some_and(|s| TOOLS.contains(&s)))
            && names
                .iter()
                .filter_map(Value::as_str)
                .collect::<std::collections::BTreeSet<_>>()
                .len()
                == names.len(),
        "Claude 도구 구성이 승인 범위를 벗어났습니다: {:?}",
        names
            .iter()
            .take(32)
            .filter_map(Value::as_str)
            .map(|s| s.chars().take(128).collect::<String>())
            .collect::<Vec<_>>()
    );
    Ok(())
}
pub(super) fn validate_mcp(value: &Value) -> Result<bool> {
    ensure!(
        value
            .get("mcpServers")
            .and_then(Value::as_array)
            .is_some_and(Vec::is_empty),
        "Claude 외부 MCP가 활성화됐습니다"
    );
    Ok(true)
}
fn clipped(text: &str) -> String {
    let mut end = text.len().min(16 * 1024);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].into()
}

impl ClaudeAttempt {
    pub(super) fn refresh_native_quota(&mut self, store: &mut Store) -> Result<bool> {
        if !self.state.native_tools
            || self.state.turn_status != Some(TurnStatus::Running)
            || self.state.protocol_failed
            || !self
                .state
                .quota
                .refresh_required(&self.assignment, &self.policy, now()?)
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
        self.emit(ClaudeEvent::Quota(self.state.quota.clone()))?;
        if self.state.turn_status == Some(TurnStatus::Running) {
            if let Err(error) = self
                .state
                .quota
                .authorize(&self.assignment, &self.policy, now()?)
            {
                store.record_quota_stop(self.state.attempt_id, &error)?;
                self.interrupt(store, Outcome::Fallback)?;
            }
        }
        Ok(true)
    }

    pub(crate) fn message_boundary_ready(&self, _store: &Store) -> Result<bool> {
        // Every tool is gated. An approval still waiting for an answer has not
        // executed, and the Agent wrapper can wait on its own child's gate.
        Ok(!self
            .native
            .tools
            .values()
            .any(|tool| tool.permission == Some(true) && !subagents::is_tool(&tool.name)))
    }

    pub(crate) fn pending_approval(&self) -> Option<&ClaudeApproval> {
        self.native.approvals.first()
    }

    pub(super) fn native_assistant(&mut self, store: &mut Store, value: &Value) -> Result<()> {
        self.check_session(value)?;
        let parent = self.child_parent(value)?;
        ensure!(
            self.state.turn_status == Some(TurnStatus::Running),
            "Claude 응답이 현재 실행에 속하지 않습니다"
        );
        if let Some(model) = value.pointer("/message/model").and_then(Value::as_str) {
            ensure!(
                model == self.assignment.model.model,
                "Claude가 다른 모델로 응답했습니다"
            );
        }
        self.completed_display(value)?;
        let blocks = value
            .pointer("/message/content")
            .and_then(Value::as_array)
            .context("Claude 응답 내용이 없습니다")?;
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
                !self.turn_closed(),
                "종료 확인 뒤 Claude 도구가 도착했습니다"
            );
            let name = text(block, "name")?;
            if !(TOOLS.contains(&name) || subagents::is_tool(name))
                || (parent.is_some() && !subagents::READ_TOOLS.contains(&name))
            {
                self.state.external_writers_possible = true;
                store.save_provider_state(self.state.attempt_id, &self.state)?;
                self.interrupt(store, Outcome::Fallback)?;
                anyhow::bail!("허용하지 않은 Claude 도구입니다: {name}");
            }
            let id = text(block, "id")?;
            let input = block
                .get("input")
                .filter(|v| v.is_object())
                .context("Claude 도구 인수가 없습니다")?;
            ensure!(
                serde_json::to_vec(input)?.len() <= 256 * 1024,
                "Claude 도구 인수가 너무 큽니다"
            );
            ensure!(
                id.len() <= 1024
                    && self.native.tools.len() < 64
                    && !self.native.tools.contains_key(id),
                "Claude 도구 요청이 중복됐거나 보관 한도를 넘었습니다"
            );
            let workspace = store
                .task(store.attempt(self.state.attempt_id)?.task_id)?
                .workspace;
            let tool = match name {
                "Bash" => {
                    let command = text(input, "command")?;
                    ensure!(command.len() <= 64 * 1024, "Claude 명령이 너무 큽니다");
                    Some(AgentTool::Command {
                        command: command.into(),
                        directory: workspace.to_string_lossy().into(),
                        exit_code: None,
                        output: None,
                        output_truncated: false,
                    })
                }
                "Write" | "Edit" => Some(AgentTool::FileChange {
                    paths: vec![text(input, "file_path")?.into()],
                }),
                "Agent" | "Task" => Some(self.subagent_tool(input)),
                _ => None,
            };
            if tool.is_none() {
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
                        display: None,
                        id: 0,
                        attempt_id: self.state.attempt_id,
                        turn_id: self
                            .state
                            .turn_id
                            .clone()
                            .context("Claude 턴 번호가 없습니다")?,
                        item_id: id.into(),
                        status: AgentToolStatus::Running,
                        tool,
                    })
                })
                .transpose()?;
            if let Some(run) = &run {
                self.emit(ClaudeEvent::Tool(run.clone()))?;
            }
            self.native.tools.insert(
                id.into(),
                Tool {
                    name: name.into(),
                    input: input.clone(),
                    permission: None,
                    run,
                    parent: parent.clone(),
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
        ensure!(
            self.state.turn_status == Some(TurnStatus::Running)
                && self.state.isolation_verified
                && !self.state.protocol_failed,
            "Claude 도구 요청이 현재 주 실행에 속하지 않습니다"
        );
        let key = text(params, "tool_use_id")?;
        self.check_child_permission(key, params)?;
        let tool = self
            .native
            .tools
            .get(key)
            .context("Claude 응답과 승인 요청이 일치하지 않습니다")?;
        ensure!(
            tool.name == text(params, "tool_name")?
                && params.get("input") == Some(&tool.input)
                && tool.permission.is_none()
                && !self.native.approvals.iter().any(|p| p
                    .params
                    .get("tool_use_id")
                    .and_then(Value::as_str)
                    == Some(key))
                && self.native.approvals.len() < 64,
            "Claude 승인 요청이 바뀌었거나 중복됐습니다"
        );
        let request = ClaudeApproval {
            identity: crate::identity::fresh()?,
            request_id: id.into(),
            attempt_id: self.state.attempt_id,
            turn_id: self
                .state
                .turn_id
                .clone()
                .context("Claude 턴 번호가 없습니다")?,
            params: params.clone(),
        };
        self.native.approvals.push(request.clone());
        store.save_provider_state(self.state.attempt_id, &self.state)?;
        self.emit(ClaudeEvent::Approval(request))
    }

    /// `ApprovalPendingInput` means no answer was sent: poll events, then retry
    /// the same decision while this exact request remains pending.
    pub fn answer_approval(
        &mut self,
        store: &mut Store,
        request: &ClaudeApproval,
        mut decision: ApprovalDecision,
    ) -> Result<()> {
        store.refresh_policy(
            store.attempt(self.state.attempt_id)?.task_id,
            &mut self.policy,
        )?;
        if decision == ApprovalDecision::Approve {
            if let Err(error) = self
                .state
                .quota
                .authorize(&self.assignment, &self.policy, now()?)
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
            .context("Claude 승인이 현재 요청과 일치하지 않습니다")?;
        ensure!(
            self.state.turn_status == Some(TurnStatus::Running)
                && self.state.turn_id.as_deref() == Some(&request.turn_id)
                && !self.state.protocol_failed,
            "Claude 승인 턴이 종료됐습니다"
        );
        if let Some(outcome) = store.attempt(self.state.attempt_id)?.stop_requested {
            self.interrupt(store, outcome)?;
            decision = ApprovalDecision::Cancel;
        } else if decision == ApprovalDecision::Cancel {
            self.interrupt(store, Outcome::Cancelled)?;
        }
        let key = text(&request.params, "tool_use_id")?;
        let tool = self
            .native
            .tools
            .get(key)
            .context("Claude 도구가 없습니다")?;
        // The launch profile confines read-only shell calls to private runtime
        // writes. File edits and background execution remain unavailable.
        if (!self.assignment.writes_workspace && matches!(tool.name.as_str(), "Write" | "Edit"))
            || tool.input.get("run_in_background").and_then(Value::as_bool) == Some(true)
            || request
                .params
                .get("requires_user_interaction")
                .and_then(Value::as_bool)
                == Some(true)
            || (subagents::is_tool(&tool.name) && !subagents::valid_request(&tool.input))
            || (tool.name == "Skill" && !self.inherited_skills.permits(&tool.input))
        {
            decision = ApprovalDecision::Decline;
        }
        let allow = decision == ApprovalDecision::Approve;
        let denial = if tool.name == "Skill" {
            "Sitta에서 이 스킬의 안전한 실행 구성을 확인하지 못했습니다. 모델·권한·별도 실행 설정이 없는 사용자·프로젝트 스킬만 호출할 수 있습니다."
        } else {
            "Sitta에서 이 도구 실행을 허용하지 않았습니다"
        };
        let response = if allow {
            json!({"behavior":"allow","updatedInput":tool.input,"toolUseID":key})
        } else {
            json!({"behavior":"deny","message":denial,"interrupt":decision == ApprovalDecision::Cancel,"toolUseID":key})
        };
        if allow {
            self.state
                .quota
                .authorize(&self.assignment, &self.policy, now()?)?;
            let state = self.state.clone();
            store.activate_provider_turn(
                state.attempt_id,
                &state,
                &self.policy,
                &state.quota.observations,
                || {
                    self.wire.ensure_approval_idle()?;
                    self.wire.reply(&request.request_id, response)
                },
            )?;
        } else {
            self.wire.reply(&request.request_id, response)?;
        }
        self.native.tools.get_mut(key).unwrap().permission = Some(allow);
        self.native.approvals.remove(index);
        self.emit(ClaudeEvent::ApprovalResolved {
            request: request.clone(),
            decision: Some(decision),
        })
    }

    pub(super) fn cancel_permission(&mut self, value: &Value) -> Result<()> {
        let id = text(value, "request_id")?;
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
                .get_mut(text(&request.params, "tool_use_id")?)
            {
                tool.permission = Some(false);
            }
            self.emit(ClaudeEvent::ApprovalResolved {
                request,
                decision: None,
            })?;
        }
        Ok(())
    }
    pub(super) fn retire_permissions(&mut self) -> Result<()> {
        for request in std::mem::take(&mut self.native.approvals) {
            if let Some(tool) = self
                .native
                .tools
                .get_mut(text(&request.params, "tool_use_id")?)
            {
                tool.permission = Some(false);
            }
            self.emit(ClaudeEvent::ApprovalResolved {
                request,
                decision: None,
            })?;
        }
        Ok(())
    }

    pub(super) fn native_denied(&mut self, value: &Value) -> Result<()> {
        self.check_child_permission(text(value, "tool_use_id")?, value)?;
        let tool = self
            .native
            .tools
            .get_mut(text(value, "tool_use_id")?)
            .context("Claude 거절에 해당하는 도구가 없습니다")?;
        ensure!(
            tool.name == text(value, "tool_name")? && tool.permission != Some(true),
            "Claude 도구 거절이 기존 승인과 다릅니다"
        );
        tool.permission = Some(false);
        Ok(())
    }

    pub(super) fn native_progress(&self, value: &Value) -> Result<()> {
        self.check_session(value)?;
        ensure!(
            !self.turn_closed()
                && self
                    .native
                    .tools
                    .get(text(value, "tool_use_id")?)
                    .is_some_and(|tool| tool.parent.as_deref()
                        == value.get("parent_tool_use_id").and_then(Value::as_str)),
            "Claude 진행 이벤트에 해당하는 실행 중 도구가 없습니다"
        );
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
                "종료 확인 뒤 Claude 도구 결과가 도착했습니다"
            );
            let key = text(block, "tool_use_id")?;
            self.finish_subagent(key, value, block)?;
            let mut tool = self
                .native
                .tools
                .remove(key)
                .context("Claude 도구 결과에 해당하는 요청이 없습니다")?;
            ensure!(tool.parent == parent, "Claude 도구 결과의 부모가 다릅니다");
            let failed = block
                .get("is_error")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            ensure!(
                tool.permission == Some(true) || (tool.permission == Some(false) && failed),
                "승인 없이 Claude 도구가 실행됐습니다"
            );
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
                    key,
                    &tool.name,
                    &tool.input,
                    status,
                )?;
            }
            let output = value.get("tool_use_result");
            if output.is_some_and(|o| o.get("backgroundTaskId").is_some_and(|v| !v.is_null())) {
                self.state.external_writers_possible = true;
                store.save_provider_state(self.state.attempt_id, &self.state)?;
                anyhow::bail!("Claude 배경 명령의 종료를 확인할 수 없습니다");
            }
            if let Some(run) = &mut tool.run {
                run.status = if tool.permission != Some(true) {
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
                let run = store.record_agent_tool(run.clone())?;
                self.emit(ClaudeEvent::Tool(run))?;
            }
        }
        Ok(())
    }

    /// Terminal result plus all admitted tools settled; physical cleanup still
    /// happens in close, where new-task process observations can establish a
    /// writer receipt. Historical or uncertain executions require the host.
    pub fn settle_native(&mut self, store: &mut Store) -> Result<Vec<AgentToolRun>> {
        ensure!(
            self.state.native_tools
                && self.state.turn_status.is_some()
                && self.state.turn_status != Some(TurnStatus::Running),
            "Claude 턴이 아직 종료되지 않았습니다"
        );
        let reply = self.rpc(store, "interrupt", json!({"cancel_queued":true}))?;
        self.check_receipt(&reply)?;
        ensure!(
            !self.state.protocol_failed
                && !self.state.external_writers_possible
                && self.native.approvals.is_empty()
                && self.native.tools.is_empty()
                && self.native.children.is_empty()
                && self.native.stop_requests.is_empty(),
            "Claude 도구 종료를 확인할 수 없습니다"
        );
        store.agent_turn_tools(
            self.state.attempt_id,
            self.state
                .turn_id
                .as_deref()
                .context("Claude 턴 번호가 없습니다")?,
        )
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

    /// The terminal-turn checks of `confirm_native_stop`, without the receipt.
    pub(super) fn native_turn_quiet(&self) -> bool {
        self.state.native_tools
            && self.state.queue_cleared
            && self.state.turn_status.is_some()
            && self.state.turn_status != Some(TurnStatus::Running)
            && !self.state.protocol_failed
            && !self.state.external_writers_possible
            && self.native.approvals.is_empty()
            && self.native.tools.is_empty()
            && self.native.children.is_empty()
            && self.native.stop_requests.is_empty()
    }

    /// After `settle_native`, lets the same attempt start another turn. The
    /// writer receipt for this turn is collected with the handoff's receipt.
    pub fn defer_native_stop(&mut self, store: &mut Store) -> Result<()> {
        ensure!(
            self.native_turn_quiet(),
            "Claude 턴 종료를 확인할 수 없습니다"
        );
        let turn = self
            .state
            .turn_id
            .clone()
            .context("Claude 턴 번호가 없습니다")?;
        if !self.state.deferred_turns.contains(&turn) {
            self.state.deferred_turns.push(turn);
        }
        store.save_provider_state(self.state.attempt_id, &self.state)
    }

    pub fn confirm_native_stop(&mut self, store: &mut Store, receipt: &AgentStop) -> Result<()> {
        ensure!(
            self.state.native_tools
                && self.state.queue_cleared
                && self.state.turn_status.is_some()
                && self.state.turn_status != Some(TurnStatus::Running)
                && !self.state.protocol_failed
                && !self.state.external_writers_possible
                && self.native.approvals.is_empty()
                && self.native.tools.is_empty()
                && self.native.children.is_empty()
                && self.native.stop_requests.is_empty()
                && receipt.attempt_id == self.state.attempt_id
                && self.state.turn_id.as_deref() == Some(&receipt.turn_id)
                && receipt.external_writers_stopped
                && !receipt.detail.trim().is_empty(),
            "Claude 외부 쓰기 종료를 확인할 수 없습니다"
        );
        self.state.settled_turn = self.state.turn_id.clone();
        self.state.deferred_turns.clear();
        store.save_provider_state(self.state.attempt_id, &self.state)
    }
}
