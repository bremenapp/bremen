use super::*;
use crate::providers::{ApprovalDecision, NativeApproval, NativeSession, Terminal};

pub(super) struct Session {
    run: NativeSession,
    answer: Option<(NativeApproval, ApprovalDecision)>,
    handoff_requested: bool,
    message_handoff_requested: bool,
    cleanup: Option<(String, Vec<String>)>,
    pending_terminal: Option<Terminal>,
    waiting_for_message_boundary: bool,
}
impl Session {
    pub fn connect(discovery: &Discovery, store: &mut Store, id: i64) -> Result<Self> {
        Ok(Self {
            run: discovery.connect(store, id)?,
            answer: None,
            handoff_requested: false,
            message_handoff_requested: false,
            cleanup: None,
            pending_terminal: None,
            waiting_for_message_boundary: false,
        })
    }
    pub fn turns_started(&self) -> u64 {
        self.run.turns_started()
    }
    pub fn start(&mut self, store: &mut Store, prompt: &str) -> Result<()> {
        self.run.start(store, prompt)
    }
    pub fn poll(
        &mut self,
        store: &mut Store,
        wait: Duration,
        attempt: &Attempt,
        host: &mut impl Host,
    ) -> Result<(Option<String>, Option<Terminal>)> {
        // Keep an exact receipt while draining already queued provider events.
        // Approvals must not overtake cancellation, quota or terminal observations.
        let had_answer = self.answer.is_some();
        let (event, idle) = self.run.poll(store, wait, had_answer)?;
        if let Some(event) = &event {
            observe(
                store,
                host,
                Activity::Provider {
                    attempt,
                    event: event.as_ref(),
                },
            )?;
            if let Some(request) = event.revoked_approval() {
                host.approval_resolved(&request)?;
                if self.answer.as_ref().is_some_and(|(r, _)| r == &request) {
                    self.answer = None;
                }
            }
        }
        if self.run.running() {
            if let Some(request) = self.run.pending_approval() {
                if host.cancelled(Active::Model(attempt.id))?
                    || store.attempt(attempt.id)?.stop_requested.is_some()
                {
                    self.answer = Some((request.clone(), ApprovalDecision::Cancel));
                } else if self.message_handoff_requested
                    || store.pending_messages(attempt.task_id)? != 0
                {
                    // Decline stale calls while admitted commands finish. Holding
                    // an approval can deadlock a batch whose earlier command failed
                    // before the CLI emitted its start/completion notifications.
                    if !self.run.message_boundary_ready(store)? {
                        self.answer = None;
                        self.run
                            .answer_approval(store, &request, ApprovalDecision::Decline)?;
                        host.approval_resolved(&request)?;
                        self.handoff_requested = true;
                        self.message_handoff_requested = true;
                        return Ok(event.map_or((None, None), |e| e.result()));
                    }
                    self.run.interrupt(store, Outcome::Fallback)?;
                    self.handoff_requested = true;
                    self.message_handoff_requested = true;
                    self.answer = Some((request.clone(), ApprovalDecision::Cancel));
                } else if super::conversation::is_assignment(&attempt.assignment) {
                    self.answer = Some((request.clone(), ApprovalDecision::Decline));
                } else if self.answer.is_none() {
                    self.answer = host
                        .approval(&request)?
                        .map(|decision| (request.clone(), decision));
                }
                if let Some((receipt, decision)) = self.answer.as_ref() {
                    ensure!(receipt == &request, "pending native approval changed");
                    if *decision != ApprovalDecision::Approve || (had_answer && idle) {
                        if let Err(error) = self.run.answer_approval(store, receipt, *decision) {
                            if error.is::<crate::providers::ApprovalPendingInput>() {
                                // The same accepted receipt survives another poll.
                                // Host cancellation and new messages are checked
                                // before any subsequent approval retry.
                                return Ok(event.map_or((None, None), |e| e.result()));
                            } else if error.is::<PendingUserMessages>() {
                                if !self.run.message_boundary_ready(store)? {
                                    self.run.answer_approval(
                                        store,
                                        receipt,
                                        ApprovalDecision::Decline,
                                    )?;
                                    host.approval_resolved(receipt)?;
                                    self.answer = None;
                                    self.handoff_requested = true;
                                    self.message_handoff_requested = true;
                                    return Ok(event.map_or((None, None), |e| e.result()));
                                }
                                self.run.interrupt(store, Outcome::Fallback)?;
                                self.handoff_requested = true;
                                self.message_handoff_requested = true;
                                self.run.answer_approval(
                                    store,
                                    receipt,
                                    ApprovalDecision::Cancel,
                                )?;
                            } else if error.is::<crate::policy::QuotaLimitReached>() {
                                store.record_quota_stop(attempt.id, &error)?;
                                self.run.interrupt(store, Outcome::Fallback)?;
                                self.run.answer_approval(
                                    store,
                                    receipt,
                                    ApprovalDecision::Cancel,
                                )?;
                            } else {
                                return Err(error);
                            }
                        }
                        host.approval_resolved(receipt)?;
                        self.answer = None;
                    }
                }
            }
        }
        let (text, terminal) = event.map_or((None, None), |e| e.result());
        if let Some(terminal) = terminal {
            self.pending_terminal = Some(terminal);
        }
        if self.pending_terminal.is_some()
            && store.attempt(attempt.id)?.stop_requested.is_none()
            && (self.waiting_for_message_boundary
                || self.message_handoff_requested
                || store.pending_messages(attempt.task_id)? != 0)
            && self.run.message_background_running(store)?
        {
            // A model turn can finish while an admitted command is still alive.
            // Keep draining its results before normal cleanup can terminate it.
            // Editing or deleting queued input cannot cancel that command.
            self.waiting_for_message_boundary = true;
            return Ok((text, None));
        }
        if self.handoff_requested
            && self.pending_terminal.is_some()
            && store.attempt(attempt.id)?.stop_requested.is_none()
        {
            store.request_stop(attempt.id, Outcome::Fallback)?;
        }
        if self.pending_terminal.is_some() {
            self.waiting_for_message_boundary = false;
        }
        Ok((text, self.pending_terminal.take()))
    }

    pub fn message_handoff_requested(&self) -> bool {
        self.message_handoff_requested
    }

    pub fn settled(&self) -> bool {
        self.run.settled()
    }
    pub fn between_turns(&self) -> bool {
        self.settled()
            || (!self.run.protocol_failed()
                && self
                    .run
                    .turn_id()
                    .is_some_and(|t| self.run.deferred_turns().iter().any(|d| d == t)))
    }
    pub fn check_turn(&mut self, store: &mut Store) -> Result<()> {
        if self.settled() {
            return Ok(());
        }
        self.run.settle_native(store).map(drop)
    }
    pub fn defer(&mut self, store: &mut Store) -> Result<()> {
        if self.settled() {
            return Ok(());
        }
        self.run.defer(store)
    }
    pub fn settle(&mut self, store: &mut Store, host: &mut impl Host) -> Result<()> {
        if self.settled() || self.run.turn_id().is_none() {
            return Ok(());
        }
        let deferred = self.run.deferred_turns().to_vec();
        let current = self.run.settle_native(store)?;
        let turn = self
            .run
            .turn_id()
            .context("missing native turn")?
            .to_owned();
        let id = self.run.attempt_id();
        let mut tools = Vec::new();
        for earlier in deferred.iter().filter(|t| **t != turn) {
            tools.extend(store.agent_turn_tools(id, earlier)?);
        }
        tools.extend(current);
        let receipt = if tools.iter().all(|r| {
            r.status == AgentToolStatus::Declined || !matches!(r.tool, AgentTool::Command { .. })
        }) {
            AgentStop { attempt_id:id, turn_id:turn, external_writers_stopped:true,
                detail:"only synchronous native file tools or no native tools executed in any unconfirmed turn; no commands or external integrations ran".into() }
        } else {
            let attempt = store.attempt(id)?;
            if store.observed_cleanup(attempt.task_id)? {
                let mut turns = deferred;
                if !turns.contains(&turn) {
                    turns.push(turn.clone());
                }
                self.cleanup = Some((turn, turns));
                return Ok(());
            }
            loop {
                let cancelled = host.cancelled(Active::Model(id))?;
                let stop = store.attempt(id)?.stop_requested;
                let superseded = (self.handoff_requested || store.quota_stop(id)?.is_some())
                    && stop == Some(Outcome::Fallback);
                if cancelled || (stop.is_some() && !superseded) {
                    self.run
                        .interrupt(store, stop.unwrap_or(Outcome::Cancelled))?;
                    anyhow::bail!(
                        "native cleanup cancelled; external writer termination remains unconfirmed"
                    );
                }
                if let Some(receipt) = host.agent_stop(&attempt, &turn, &tools)? {
                    break receipt;
                }
                std::thread::sleep(POLL);
            }
        };
        self.run.confirm_stop(store, &receipt)
    }
    pub fn interrupt(&mut self, store: &mut Store) -> Result<()> {
        self.run.interrupt(store, Outcome::Cancelled)
    }
    /// An unsent continuation closes for handoff, while a real user cancellation
    /// remains sticky and still prevents a new cleanup prompt.
    pub fn request_handoff(&mut self, store: &mut Store) -> Result<()> {
        store.request_stop(self.run.attempt_id(), Outcome::Fallback)?;
        self.handoff_requested = true;
        Ok(())
    }
    pub fn close(&mut self, store: &mut Store, host: &mut impl Host) -> Result<StopEvidence> {
        self.close_inner(store, host, false)
    }
    pub fn close_for_messages(
        &mut self,
        store: &mut Store,
        host: &mut impl Host,
    ) -> Result<StopEvidence> {
        self.close_inner(store, host, true)
    }
    fn close_inner(
        &mut self,
        store: &mut Store,
        host: &mut impl Host,
        for_messages: bool,
    ) -> Result<StopEvidence> {
        let Some((turn, turns)) = self.cleanup.as_ref() else {
            return if for_messages {
                self.run.close_for_messages(store)
            } else {
                self.run.close(store)
            };
        };
        let id = self.run.attempt_id();
        let superseded = self.handoff_requested;
        self.run.close_observed(store, for_messages, &mut |store, process| {
            let attempt = store.attempt(id)?;
            let mut tools = Vec::new();
            for turn in turns { tools.extend(store.agent_turn_tools(id, turn)?); }
            let terminal = tools.iter().all(|run| {
                if run.status == AgentToolStatus::Declined { return true; }
                match &run.tool {
                    AgentTool::Command { command, .. } =>
                        matches!(run.status, AgentToolStatus::Completed | AgentToolStatus::Failed)
                        && !crate::supervisor::external_execution_hint(command),
                    _ => run.status != AgentToolStatus::Running,
                }
            });
            // Completed/Failed records require the adapter's final tool event.
            // Claude/Gemini can omit both exit code and output on a valid result.
            let observed = process.observed_writers_stopped(store).unwrap_or(false);
            if terminal && observed {
                return Ok(AgentStop { attempt_id: id, turn_id: turn.clone(), external_writers_stopped: true,
                    detail: "provider output closed, all command results are terminal, owned processes terminated, and two local process observations found no unexplained surviving writers".into() });
            }
            crate::store::state(&store.db, attempt.task_id, TaskState::Blocked)?;
            loop {
                let stop = store.attempt(id)?.stop_requested;
                let fallback = (superseded || store.quota_stop(id)?.is_some()) && stop == Some(Outcome::Fallback);
                if host.cancelled(Active::Model(id))? || stop.is_some() && !fallback {
                    anyhow::bail!("native cleanup cancelled; writer termination remains unconfirmed");
                }
                if let Some(receipt) = host.agent_stop(&attempt, turn, &tools)? { return Ok(receipt); }
                std::thread::sleep(POLL);
            }
        })
    }
    pub fn abort(&mut self, store: &mut Store) -> Result<StopEvidence> {
        self.run.abort(store)
    }
}
