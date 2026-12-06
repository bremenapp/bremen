//! Codex's native turn: app-server permission requests, tool items, child
//! agents, and the saved thread a run resumes. A read-only Lead resumes its
//! thread like a work role; Review starts a new one each time.
use super::{
    ensure, json, rpc_wait, AgentStop, AgentTool, AgentToolRun, AgentToolStatus, ApprovalDecision,
    Attempt, CodexAttempt, CodexEvent, CodexState, Context, Duration, HashSet, Instant, Outcome,
    Result, StopEvidence, StopScope, Store, TurnStatus, Usage, Value,
};
use crate::codex::{protocol, wire};

/// A native app-server request, with its complete permission context preserved
/// for the trusted host. `params` is provider data, never authority to approve.
#[derive(Clone, Debug, PartialEq)]
pub struct CodexApproval {
    identity: String,
    turn_id: String,
    pub request_id: Value,
    pub attempt_id: i64,
    pub method: String,
    pub params: Value,
}

#[cfg(test)]
impl CodexApproval {
    /// A request for tests outside the adapter, which never sees one emitted.
    pub(crate) fn fixture(method: &str, params: Value) -> Self {
        Self {
            identity: "fixture".into(),
            turn_id: "fixture-turn".into(),
            request_id: Value::from(1),
            attempt_id: 42,
            method: method.into(),
            params,
        }
    }
}

pub(super) fn approval_method(method: &str) -> bool {
    matches!(
        method,
        "item/commandExecution/requestApproval"
            | "item/fileChange/requestApproval"
            | "item/permissions/requestApproval"
            | "mcpServer/elicitation/request"
            | super::user_input::METHOD
    )
}

fn bounded(value: &str, max: usize) -> String {
    let mut end = value.len().min(max);
    while !value.is_char_boundary(end) {
        end -= 1;
    }
    value[..end].into()
}

pub(super) fn tool(
    attempt_id: i64,
    turn_id: &str,
    item: &Value,
    completed: bool,
) -> Result<AgentToolRun> {
    let mut status = if completed {
        match protocol::text(item, "status")? {
            "completed" => AgentToolStatus::Completed,
            "failed" => AgentToolStatus::Failed,
            "declined" => AgentToolStatus::Declined,
            _ => anyhow::bail!("invalid completed Codex tool status"),
        }
    } else {
        ensure!(
            protocol::text(item, "status")? == "inProgress",
            "invalid started Codex tool status"
        );
        AgentToolStatus::Running
    };
    let tool = match protocol::text(item, "type")? {
        "commandExecution" => {
            // The record keeps the start of a long command; Codex ran all of it.
            let command = bounded(protocol::text(item, "command")?, 64 * 1024);
            let directory = protocol::text(item, "cwd")?;
            ensure!(
                directory.len() <= 8192,
                "Codex command metadata is too large"
            );
            let exit_code = item
                .get("exitCode")
                .filter(|v| !v.is_null())
                .map(|v| {
                    v.as_i64()
                        .context("invalid Codex exit code")
                        .and_then(|n| Ok(i32::try_from(n)?))
                })
                .transpose()?;
            ensure!(
                status != AgentToolStatus::Completed || exit_code.is_some(),
                "Codex command completion has no exit code"
            );
            if status == AgentToolStatus::Completed && exit_code != Some(0) {
                status = AgentToolStatus::Failed;
            }
            let output = item.get("aggregatedOutput").and_then(Value::as_str);
            AgentTool::Command {
                command,
                directory: directory.into(),
                exit_code,
                output: output.map(|s| bounded(s, 16 * 1024)),
                output_truncated: output.is_some_and(|s| s.len() > 16 * 1024),
            }
        }
        "fileChange" => {
            let changes = item
                .get("changes")
                .and_then(Value::as_array)
                .context("missing Codex file changes")?;
            ensure!(changes.len() <= 1024, "Codex file change list is too large");
            let paths = changes
                .iter()
                .map(|change| {
                    let path = protocol::text(change, "path")?;
                    ensure!(path.len() <= 8192, "Codex file path is too large");
                    Ok(path.to_string())
                })
                .collect::<Result<_>>()?;
            ensure!(
                changes
                    .iter()
                    .filter_map(|c| c.get("path").and_then(Value::as_str))
                    .map(str::len)
                    .sum::<usize>()
                    <= 64 * 1024,
                "Codex file change metadata is too large"
            );
            AgentTool::FileChange { paths }
        }
        _ => anyhow::bail!("unsupported Codex native tool record"),
    };
    let mut display = crate::timeline::ToolMetadata::from_tool(&tool);
    if display.kind == crate::timeline::ToolKind::Modify && status == AgentToolStatus::Completed {
        for (target, change) in display
            .targets
            .iter_mut()
            .zip(item["changes"].as_array().into_iter().flatten())
        {
            if let Some((add, del)) = change
                .get("diff")
                .and_then(Value::as_str)
                .filter(|d| d.len() <= 1024 * 1024)
                .and_then(crate::timeline::patch_counts)
            {
                target.additions = Some(add);
                target.deletions = Some(del);
            }
        }
    }
    if let Some(actions) = item
        .get("commandActions")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty() && a.len() <= 128)
    {
        let kind = match actions[0]["type"].as_str() {
            Some("read") => Some(crate::timeline::ToolKind::Read),
            Some("search") | Some("listFiles") => Some(crate::timeline::ToolKind::Search),
            _ => None,
        };
        if let Some(kind) = kind.filter(|_| actions.iter().all(|a| a["type"] == actions[0]["type"]))
        {
            display.kind = kind;
            display.targets = actions
                .iter()
                .filter_map(|a| a.get("path").and_then(Value::as_str))
                .filter(|p| p.len() <= 8192)
                .take(16)
                .map(|p| crate::timeline::ToolTarget {
                    path: p.into(),
                    additions: None,
                    deletions: None,
                })
                .collect();
        }
    }
    Ok(AgentToolRun {
        started_ms: None,
        ended_ms: None,
        display: Some(display),
        id: 0,
        attempt_id,
        turn_id: turn_id.into(),
        item_id: protocol::text(item, "id")?.into(),
        status,
        tool,
    })
}

pub(super) fn previous_thread(store: &Store, owner: &Attempt) -> Result<Option<CodexState>> {
    // Review runs start independently. The Lead and work roles may return to
    // their own previous conversation after another role or command finishes.
    if !owner.assignment.writes_workspace
        && owner.question_for.is_none()
        && !crate::role_tools::is_lead(store, owner)?
    {
        return Ok(None);
    }
    let target = crate::providers::conversation_target::<CodexState>(store, owner)?;
    let mut query = store
        .db
        .prepare("SELECT data FROM attempts WHERE task_id=?1 AND id<?2 ORDER BY id DESC")?;
    let rows = query.query_map(rusqlite::params![owner.task_id, owner.id], |r| {
        r.get::<_, String>(0)
    })?;
    for raw in rows {
        let previous: Attempt = crate::store::decode(raw?)?;
        if !crate::providers::conversation_matches::<CodexState>(
            store,
            owner,
            &previous,
            target.as_deref(),
        )? {
            continue;
        }
        if previous.outcome != Some(Outcome::Succeeded)
            || !previous.stop.as_ref().is_some_and(StopEvidence::confirmed)
        {
            return Ok(None);
        }
        let state: Option<CodexState> = store.provider_state(previous.id)?;
        return Ok(state.filter(|s| {
            !s.protocol_failed
                && !s.conversation_deleted
                && s.settled_turn.is_some()
                && s.thread_id.is_some()
        }));
    }
    Ok(None)
}

pub(super) fn usage_since(total: &Usage, baseline: Option<&Usage>, resumed: bool) -> Result<Usage> {
    let delta = |value: Option<i64>, before: Option<i64>| -> Result<Option<i64>> {
        if !resumed {
            return Ok(value);
        }
        match (value, before) {
            (Some(value), Some(before)) => {
                ensure!(
                    value >= before,
                    "resumed Codex usage regressed below its saved baseline"
                );
                Ok(Some(value - before))
            }
            _ => Ok(None),
        }
    };
    let mut result = total.clone();
    result.input_tokens = delta(total.input_tokens, baseline.and_then(|v| v.input_tokens))?;
    result.output_tokens = delta(total.output_tokens, baseline.and_then(|v| v.output_tokens))?;
    result.cached_input_tokens = delta(
        total.cached_input_tokens,
        baseline.and_then(|v| v.cached_input_tokens),
    )?;
    result.reasoning_output_tokens = delta(
        total.reasoning_output_tokens,
        baseline.and_then(|v| v.reasoning_output_tokens),
    )?;
    Ok(result)
}

impl CodexAttempt {
    pub(crate) fn take_role_call(
        &mut self,
        store: &mut Store,
    ) -> Result<Option<crate::role_tools::Call>> {
        // Work tools only read or append records; they do not hand execution to
        // another role and need not wait for unrelated native commands/agents.
        if self
            .tools
            .pending
            .front()
            .is_some_and(|call| call.name.starts_with("work_") || call.name == crate::browser::TOOL)
        {
            return Ok(self.tools.pending.pop_front());
        }
        if self.tools.pending.is_empty() || !self.message_boundary_ready(store)? {
            return Ok(None);
        }
        if !self.role_children_ready(store)? {
            if let Some(call) = self.tools.pending.pop_front() {
                self.tool_result(
                    &call.receipt,
                    "A native agent or its command is still running. Wait for it to finish or close it before calling a team role.",
                    false,
                )?;
            }
            return Ok(None);
        }
        // The metadata replies may have delivered another native tool event.
        if !self.events.is_empty() || !self.message_boundary_ready(store)? {
            return Ok(None);
        }
        Ok(self.tools.pending.pop_front())
    }

    pub(super) fn role_children_ready(&mut self, store: &mut Store) -> Result<bool> {
        let children: Vec<_> = self
            .owned_children
            .iter()
            .filter(|(_, state)| !matches!(state.as_str(), "shutdown" | "notFound"))
            .map(|(id, _)| id.clone())
            .collect();
        for child in children {
            let current = self.rpc(
                store,
                "thread/read",
                json!({"threadId":child,"includeTurns":false}),
            )?;
            ensure!(
                current.pointer("/thread/id").and_then(Value::as_str) == Some(&child),
                "Codex child identity changed"
            );
            if current
                .pointer("/thread/status/type")
                .and_then(Value::as_str)
                != Some("idle")
            {
                return Ok(false);
            }
            // An idle model turn can still own a yielded shell process.
            let terminals = self.rpc(
                store,
                "thread/backgroundTerminals/list",
                json!({"threadId":child}),
            )?;
            if !protocol::no_background_terminals(&terminals)
                .context("invalid Codex child background terminal list")?
            {
                return Ok(false);
            }
        }
        Ok(true)
    }

    pub(super) fn observe_children(&mut self, item: &Value) -> Result<()> {
        if matches!(item["tool"].as_str(), Some("spawnAgent" | "resumeAgent")) {
            if let Some(ids) = item["receiverThreadIds"].as_array() {
                for id in ids {
                    let id = id.as_str().context("invalid Codex child identity")?;
                    self.owned_children
                        .entry(id.into())
                        .or_insert_with(|| "pendingInit".into());
                }
            }
        }
        if let Some(states) = item["agentsStates"].as_object() {
            for (id, state) in states {
                if let Some(status) = self.owned_children.get_mut(id) {
                    *status = protocol::text(state, "status")?.into();
                }
            }
        }
        Ok(())
    }

    /// The id of a child's latest turn. A CLI without `thread/turns/list`
    /// returns the whole history, which may exceed the frame limit.
    fn latest_turn(&mut self, store: &mut Store, child: &str) -> Result<String> {
        let turn = if self.turns_list {
            self.rpc(
                store,
                "thread/turns/list",
                json!({"threadId":child,"limit":1,"sortDirection":"desc","itemsView":"notLoaded"}),
            )?
            .pointer("/data/0/id")
            .cloned()
        } else {
            self.rpc(
                store,
                "thread/read",
                json!({"threadId":child,"includeTurns":true}),
            )?
            .pointer("/thread/turns")
            .and_then(Value::as_array)
            .and_then(|turns| turns.last())
            .and_then(|turn| turn.get("id"))
            .cloned()
        };
        turn.as_ref()
            .and_then(Value::as_str)
            .map(Into::into)
            .context("Active Codex child has no interruptible turn")
    }

    fn settle_children(&mut self, store: &mut Store) -> Result<()> {
        let children: Vec<_> = self
            .owned_children
            .iter()
            .filter(|(_, state)| !matches!(state.as_str(), "shutdown" | "notFound"))
            .map(|(id, _)| id.clone())
            .collect();
        for child in children {
            // Read status only: a child's full history can exceed the frame limit.
            let current = self.rpc(
                store,
                "thread/read",
                json!({"threadId":child,"includeTurns":false}),
            )?;
            ensure!(
                current.pointer("/thread/id").and_then(Value::as_str) == Some(&child),
                "Codex child identity changed"
            );
            if current
                .pointer("/thread/status/type")
                .and_then(Value::as_str)
                != Some("idle")
            {
                let turn = self.latest_turn(store, &child)?;
                // The child can finish between the read and the interrupt;
                // the idle wait below confirms either way.
                wire::interrupted(self.rpc(
                    store,
                    "turn/interrupt",
                    json!({"threadId":child,"turnId":turn}),
                ))?;
                let deadline = Instant::now() + rpc_wait();
                loop {
                    let current = self.rpc(
                        store,
                        "thread/read",
                        json!({"threadId":child,"includeTurns":false}),
                    )?;
                    if current.pointer("/thread/id").and_then(Value::as_str) == Some(&child)
                        && current
                            .pointer("/thread/status/type")
                            .and_then(Value::as_str)
                            == Some("idle")
                    {
                        break;
                    }
                    ensure!(
                        Instant::now() < deadline,
                        "Codex child remains active after interruption"
                    );
                    std::thread::sleep(Duration::from_millis(20));
                }
            }
            self.rpc(
                store,
                "thread/backgroundTerminals/clean",
                json!({"threadId":child}),
            )?;
            self.owned_children.insert(child, "interrupted".into());
        }
        Ok(())
    }

    /// The supported CLI lists only processes that have not exited. A model
    /// turn may complete while a yielded command remains in this list, so a
    /// pending user message must wait before cleanup can terminate terminals.
    pub(crate) fn message_background_running(&mut self, store: &mut Store) -> Result<bool> {
        let thread = self
            .state
            .thread_id
            .clone()
            .context("missing Codex thread")?;
        let response = self.rpc(
            store,
            "thread/backgroundTerminals/list",
            // Omitting the limit returns every live terminal in the supported
            // CLI. Remember all of them, including parallel commands.
            json!({"threadId":thread}),
        )?;
        let terminals = response
            .get("data")
            .and_then(Value::as_array)
            .context("invalid Codex background terminal list")?;
        for terminal in terminals {
            self.message_background_items
                .insert(protocol::text(terminal, "itemId")?.to_owned());
        }
        // Process exit removes the live entry before its output/completion
        // watcher necessarily finishes. Wait for each observed command's own
        // completion; never-observed launch failures still reach blocked cleanup.
        let tools = store.agent_turn_tools(
            self.state.attempt_id,
            self.state
                .turn_id
                .as_deref()
                .context("missing Codex turn")?,
        )?;
        self.message_background_items.retain(|id| {
            tools
                .iter()
                .find(|tool| &tool.item_id == id)
                .is_none_or(|tool| tool.status == AgentToolStatus::Running)
        });
        // One live entry is sufficient; a further page also prevents cleanup.
        // The RPC can queue completion events. Let the host observe those
        // before releasing the buffered turn completion.
        Ok(!terminals.is_empty()
            || response.get("nextCursor").is_some_and(|v| !v.is_null())
            || !self.message_background_items.is_empty()
            || !self.events.is_empty())
    }

    /// Approval-waiting items have started records but have not executed.
    /// Let other running tools finish before interrupting for pending input.
    pub(crate) fn message_boundary_ready(&self, store: &Store) -> Result<bool> {
        if !self.native_inflight.is_empty() || !self.platform_inflight.is_empty() {
            return Ok(false);
        }
        let Some(turn) = self.state.turn_id.as_deref() else {
            return Ok(false);
        };
        let pending: HashSet<_> = self
            .approvals
            .iter()
            .filter_map(|approval| approval.params.get("itemId").and_then(Value::as_str))
            .collect();
        Ok(store
            .agent_turn_tools(self.state.attempt_id, turn)?
            .iter()
            .all(|tool| {
                tool.status != AgentToolStatus::Running || pending.contains(tool.item_id.as_str())
            }))
    }

    pub(crate) fn pending_approval_count(&self) -> usize {
        self.approvals.len()
    }

    pub(crate) fn pending_approval(&self) -> Option<&CodexApproval> {
        self.approvals.first()
    }

    pub(super) fn native_approval(&mut self, store: &mut Store, value: Value) -> Result<()> {
        let params = value
            .get("params")
            .context("missing Codex approval context")?;
        let request_id = value
            .get("id")
            .filter(|v| v.is_string() || v.is_u64())
            .context("invalid Codex approval ID")?;
        let running = self.state.turn_status == Some(TurnStatus::Running);
        let owned_child = params
            .get("threadId")
            .and_then(Value::as_str)
            .is_some_and(|id| self.owned_children.contains_key(id));
        // A spawned child can outlive the parent's turn until it is settled.
        // Nobody can answer its request any more, so it is cancelled.
        if !running && owned_child {
            let method = value["method"].as_str().unwrap_or_default();
            let result = approval_result(method, params, ApprovalDecision::Cancel, None)?;
            return self.wire.send(&json!({"id":request_id,"result":result}));
        }
        ensure!(
            running
                && ((params.get("threadId").and_then(Value::as_str)
                    == self.state.thread_id.as_deref()
                    && (params.get("turnId").and_then(Value::as_str)
                        == self.state.turn_id.as_deref()
                        || (value["method"] == "mcpServer/elicitation/request"
                            && params.get("turnId").is_none_or(Value::is_null))))
                    || owned_child),
            "Codex approval does not belong to the active turn"
        );
        ensure!(
            self.approvals.len() < 64
                && !self.approvals.iter().any(|a| &a.request_id == request_id),
            "invalid pending Codex approval"
        );
        let request = CodexApproval {
            identity: crate::identity::fresh()?,
            turn_id: self
                .state
                .turn_id
                .clone()
                .context("missing active Codex turn")?,
            request_id: request_id.clone(),
            attempt_id: self.state.attempt_id,
            method: protocol::text(&value, "method")?.into(),
            params: params.clone(),
        };
        self.approvals.push(request.clone());
        // Retain turn identity before handing the request to an external UI.
        store.save_provider_state(self.state.attempt_id, &self.state)?;
        self.emit(CodexEvent::Approval(request));
        Ok(())
    }

    /// Answer the complete request received from this connection, including its
    /// opaque identity. Provider IDs and payloads may repeat; they alone cannot
    /// authorize another request, turn or attempt. No persistent grant is added.
    /// `ApprovalPendingInput` means no answer was sent: poll events, then retry
    /// the same decision while this exact request remains pending.
    pub fn answer_approval(
        &mut self,
        store: &mut Store,
        request: &CodexApproval,
        decision: ApprovalDecision,
    ) -> Result<()> {
        self.answer_approval_content(store, request, decision, None)
    }

    pub fn answer_approval_content(
        &mut self,
        store: &mut Store,
        request: &CodexApproval,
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
        request: &CodexApproval,
        mut decision: ApprovalDecision,
        content: Option<&Value>,
        label: Option<&'static str>,
    ) -> Result<()> {
        let requested = decision;
        let mut answered = None;
        if request.method == super::user_input::METHOD {
            super::user_input::response(&request.params, decision, content)?;
        } else if request.method == "mcpServer/elicitation/request" {
            crate::providers::elicitation::validate(&request.params, decision, content)?;
        } else if let Some(content) = content {
            let choice =
                super::approval_choice::response(&request.method, &request.params, content)?;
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
        ensure!(
            self.approvals.iter().any(|pending| pending == request),
            "Codex approval no longer belongs to this attempt, turn or request"
        );
        if let Some(outcome) = store.attempt(self.state.attempt_id)?.stop_requested {
            self.interrupt(store, outcome)?;
            decision = ApprovalDecision::Cancel;
        } else if decision == ApprovalDecision::Cancel
            && request.method != "mcpServer/elicitation/request"
        {
            self.interrupt(store, Outcome::Cancelled)?;
        }
        // Native commands retain the named read-only profile, including after
        // sandbox failure. Patch and additional grants cannot broaden a review.
        if !self.assignment.writes_workspace
            && decision == ApprovalDecision::Approve
            && (matches!(
                request.method.as_str(),
                "item/fileChange/requestApproval" | "item/permissions/requestApproval"
            ) || request
                .params
                .get("additionalPermissions")
                .is_some_and(|v| !v.is_null()))
        {
            decision = ApprovalDecision::Decline;
        }
        if decision == ApprovalDecision::Approve {
            let admission =
                if self
                    .state
                    .quota
                    .refresh_required(&self.assignment, &self.policy, super::now()?)
                {
                    self.refresh_quota(store)
                } else {
                    self.state
                        .quota
                        .authorize(&self.assignment, &self.policy, super::now()?)
                };
            if let Err(error) = admission {
                if error.is::<crate::policy::QuotaLimitReached>() {
                    store.record_quota_stop(self.state.attempt_id, &error)?;
                    self.interrupt(store, Outcome::Fallback)?;
                    decision = ApprovalDecision::Cancel;
                } else {
                    return Err(error);
                }
            }
        }
        // Metadata RPCs may consume terminal, account-change or cancellation
        // events. Recheck the same request after that observation boundary.
        let index = self
            .approvals
            .iter()
            .position(|pending| pending == request)
            .context("Codex approval no longer belongs to this attempt, turn or request")?;
        let request = self.approvals[index].clone();
        ensure!(
            !self.state.protocol_failed
                && self.state.turn_status == Some(TurnStatus::Running)
                && Some(request.turn_id.as_str()) == self.state.turn_id.as_deref(),
            "Codex approval turn ended"
        );
        if let Some(outcome) = store.attempt(self.state.attempt_id)?.stop_requested {
            self.interrupt(store, outcome)?;
            decision = ApprovalDecision::Cancel;
        }
        // The platform's own option, unless the app sent another decision.
        let chosen = content.filter(|_| decision == requested);
        let result = approval_result(&request.method, &request.params, decision, chosen)?;
        let response = json!({"id":request.request_id,"result":result});
        if decision == ApprovalDecision::Approve {
            let state = self.state.clone();
            store.activate_provider_turn(
                state.attempt_id,
                &state,
                &self.policy,
                &state.quota.observations,
                || {
                    self.wire.ensure_input_idle()?;
                    if matches!(
                        request.method.as_str(),
                        "item/commandExecution/requestApproval" | "item/fileChange/requestApproval"
                    ) {
                        self.native_inflight
                            .insert(protocol::text(&request.params, "itemId")?.to_owned());
                    }
                    self.wire.send(&response)
                },
            )?;
        } else {
            self.wire.send(&response)?;
        }
        if decision != ApprovalDecision::Approve {
            if let Some(item) = request.params.get("itemId").and_then(Value::as_str) {
                self.denied_items.insert(item.into());
            }
        }
        self.approvals.remove(index);
        let sent = decision == requested && decision == ApprovalDecision::Approve;
        self.emit(CodexEvent::ApprovalResolved {
            answers: content
                .filter(|_| sent && request.method == super::user_input::METHOD)
                .cloned(),
            request,
            decision,
            choice: answered.filter(|_| decision == requested),
        });
        Ok(())
    }

    /// Observe the provider boundary while retaining its process and workspace
    /// ownership. This is NOT `StopEvidence` and cannot release the lease.
    pub fn settle_native(&mut self, store: &mut Store) -> Result<Vec<AgentToolRun>> {
        ensure!(
            self.state.turn_status.is_some() && self.state.turn_status != Some(TurnStatus::Running),
            "native Codex turn is not terminal"
        );
        self.settle_children(store)?;
        let thread = self
            .state
            .thread_id
            .clone()
            .context("missing Codex thread")?;
        self.rpc(
            store,
            "thread/backgroundTerminals/clean",
            json!({"threadId":thread}),
        )?;
        let terminals = self.rpc(
            store,
            "thread/backgroundTerminals/list",
            json!({"threadId":thread,"limit":100}),
        )?;
        ensure!(
            protocol::no_background_terminals(&terminals) == Some(true),
            "native Codex background work remains active"
        );
        let current = self.rpc(
            store,
            "thread/read",
            json!({"threadId":thread,"includeTurns":false}),
        )?;
        ensure!(
            current.pointer("/thread/id").and_then(Value::as_str) == Some(&thread)
                && current
                    .pointer("/thread/status/type")
                    .and_then(Value::as_str)
                    == Some("idle"),
            "native Codex thread is not idle"
        );
        ensure!(
            !self.state.protocol_failed
                && !self.state.external_writers_possible
                && self.approvals.is_empty()
                && self.platform_inflight.is_empty(),
            "native Codex activity remains unconfirmed"
        );
        let tools = store.agent_turn_tools(
            self.state.attempt_id,
            self.state
                .turn_id
                .as_deref()
                .context("missing Codex turn")?,
        )?;
        ensure!(
            tools.iter().all(|r| r.status != AgentToolStatus::Running),
            "native Codex tool has no terminal result"
        );
        // Clear admission markers only after authoritative cleanup. Codex can
        // emit a synthetic start for approval, then omit completion after a
        // sandbox launch failure. Such a recorded running item must retain the
        // lease: an idle thread does not prove that tool's terminal result.
        self.native_inflight.clear();
        self.message_background_items.clear();
        self.state.background_cleaned = true;
        store.save_provider_state(self.state.attempt_id, &self.state)?;
        Ok(tools)
    }

    pub fn confirm_native_stop(&mut self, store: &mut Store, receipt: &AgentStop) -> Result<()> {
        ensure!(
            self.state.background_cleaned
                && self.state.turn_status != Some(TurnStatus::Running)
                && receipt.attempt_id == self.state.attempt_id
                && Some(receipt.turn_id.as_str()) == self.state.turn_id.as_deref()
                && (receipt.scope == StopScope::OwnedProcesses || receipt.external_writers_stopped)
                && !receipt.detail.trim().is_empty(),
            "native Codex writer termination remains unconfirmed"
        );
        self.state.settled_turn = self.state.turn_id.clone();
        store.save_provider_state(self.state.attempt_id, &self.state)
    }
}

/// The reply Codex expects for `decision` on a request of `method`. `chosen`
/// is the platform's own option or the user's answers, kept only when the
/// decision is the one the user sent.
fn approval_result(
    method: &str,
    params: &Value,
    decision: ApprovalDecision,
    chosen: Option<&Value>,
) -> Result<Value> {
    let word = match decision {
        ApprovalDecision::Approve => "accept",
        ApprovalDecision::Decline => "decline",
        ApprovalDecision::Cancel => "cancel",
    };
    Ok(if method == super::user_input::METHOD {
        super::user_input::response(params, decision, chosen)?
    } else if method == "mcpServer/elicitation/request" {
        json!({"action":word,
            "content":if decision == ApprovalDecision::Approve && params["mode"] != "url" { chosen.cloned().unwrap_or_else(|| json!({})) } else { Value::Null }})
    } else if let Some(content) = chosen {
        content.clone()
    } else if method == "item/permissions/requestApproval" {
        json!({"permissions":if decision == ApprovalDecision::Approve {
            params.get("permissions").cloned().context("missing requested Codex permissions")?
        } else { json!({}) },"scope":"turn"})
    } else {
        json!({"decision":word})
    })
}
