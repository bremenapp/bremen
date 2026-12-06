use super::{
    ensure, Active, Activity, AgentStop, AgentToolStatus, Attempt, Context, Discovery, Duration,
    Host, Outcome, PendingUserMessages, Result, StopEvidence, StopScope, Store,
};
use crate::providers::{
    ApprovalDecision, ApprovalResponse, NativeApproval, NativeSession, Terminal,
};

pub(super) struct Session {
    run: NativeSession,
    answer: Option<(NativeApproval, ApprovalResponse)>,
    handoff_requested: bool,
    message_handoff_requested: bool,
    cleanup: Option<String>,
    pending_terminal: Option<Terminal>,
    waiting_for_message_boundary: bool,
    role_calls_ready: bool,
    awaiting_user: bool,
    /// The last request this session put before the user.
    shown: Option<NativeApproval>,
}

const END_TURN: &str = "End your turn now.";

impl Session {
    /// Holds an approval the user has to answer, or an answer not yet sent.
    pub fn awaiting_approval(&self) -> bool {
        self.answer.is_some() || (self.run.running() && self.run.pending_approval_count() != 0)
    }
    /// The CLI's turn runs and nothing it sent is left to handle: only the
    /// CLI, a stop, a message or an answer to a shown approval can move the
    /// turn on.
    pub fn quiet(&self) -> bool {
        self.answer.is_none()
            && self.role_calls_ready
            && self.run.running()
            && self.pending_terminal.is_none()
            && !self.waiting_for_message_boundary
            && !self.handoff_requested
    }
    pub(crate) fn watch_output<'a>(&'a self, wait: &mut crate::provider_io::OutputWait<'a>) {
        self.run.watch_output(wait);
    }
    pub fn take_role_call(&mut self, store: &mut Store) -> Result<Option<crate::role_tools::Call>> {
        if !self.role_calls_ready {
            return Ok(None);
        }
        let call = self.run.take_role_call(store)?;
        if self.awaiting_user {
            if let Some(call) = &call {
                // The Lead went on instead of ending its turn: stop it as
                // before the turn could end on its own.
                let text = format!("The user's answer is pending. {END_TURN}");
                self.run.role_result(&call.receipt, &text, false)?;
                self.run.interrupt(store, Outcome::Fallback)?;
                return Ok(None);
            }
        }
        Ok(call)
    }
    pub fn role_result(
        &mut self,
        receipt: &serde_json::Value,
        text: &str,
        success: bool,
    ) -> Result<()> {
        self.run.role_result(receipt, text, success)
    }
    pub fn browser_result(
        &mut self,
        receipt: &serde_json::Value,
        output: crate::browser::Output,
    ) -> Result<()> {
        match &output.image {
            Some(image) => self.run.image_result(receipt, &output.text, image),
            None => self.run.role_result(receipt, &output.text, output.success),
        }
    }

    pub fn connect(discovery: &Discovery, store: &mut Store, id: i64) -> Result<Self> {
        Ok(Self {
            run: discovery.connect(store, id)?,
            answer: None,
            handoff_requested: false,
            message_handoff_requested: false,
            cleanup: None,
            pending_terminal: None,
            waiting_for_message_boundary: false,
            role_calls_ready: false,
            awaiting_user: false,
            shown: None,
        })
    }
    pub fn turns_started(&self) -> u64 {
        self.run.turns_started()
    }
    pub fn resumed(&self) -> bool {
        self.run.resumed()
    }
    pub fn session_instruction_bytes(&self) -> u64 {
        self.run.session_instruction_bytes()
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
        // The host shows one approval at a time; another session's waits.
        approvals: bool,
    ) -> Result<(Option<String>, Option<Terminal>)> {
        // Keep an exact receipt while draining already queued provider events.
        // Approvals must not overtake cancellation, quota or terminal observations.
        let had_answer = self.answer.is_some();
        let (event, idle) = self.run.poll(store, wait, had_answer)?;
        // Drain ready events before handing the workspace to a role. A native
        // tool queued beside the crew call must retain its execution boundary.
        self.role_calls_ready = idle && self.answer.is_none();
        if let Some(event) = &event {
            super::observe(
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
        if approvals && self.run.running() {
            host.approval_queue(self.run.pending_approval_count().saturating_sub(1));
            if let Some(request) = self.run.pending_approval() {
                // Read durable input before taking the host's accepted response.
                // A decline-with-instructions commits input while holding the
                // response lock. Taking that lock afterwards sees its decline;
                // otherwise its new input could cancel its own native response.
                let has_input =
                    self.message_handoff_requested || store.blocking_messages(attempt)? != 0;
                if self.answer.is_none() {
                    self.answer = host
                        .accepted_approval(&request)?
                        .map(|r| (request.clone(), r));
                }
                if host.cancelled(Active::Model(attempt.id))?
                    || store.attempt(attempt.id)?.stop_requested.is_some()
                {
                    self.answer = Some((request.clone(), ApprovalDecision::Cancel.into()));
                } else if has_input
                    && self
                        .answer
                        .as_ref()
                        .is_none_or(|(_, r)| r.decision == ApprovalDecision::Approve)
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
                    self.answer = Some((request.clone(), ApprovalDecision::Cancel.into()));
                } else if self.answer.is_none() {
                    // A task allowed to push answers its push and PR requests
                    // without the card.
                    let allowed = match request.allowed_for_task() {
                        Some(answer) if store.task_push_allowed(attempt.task_id)? => Some(answer),
                        _ => None,
                    };
                    if let Some(answer) = allowed {
                        self.answer = Some((request.clone(), answer));
                    } else {
                        if self.shown.as_ref() != Some(&request) {
                            self.shown = Some(request.clone());
                        }
                        self.answer = host
                            .approval_response(&request)?
                            .map(|decision| (request.clone(), decision));
                    }
                }
                if let Some((receipt, decision)) = self.answer.as_ref() {
                    ensure!(receipt == &request, "pending native approval changed");
                    if decision.decision != ApprovalDecision::Approve || (had_answer && idle) {
                        if let Err(error) = self.run.answer_response(store, receipt, decision) {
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
                || store.blocking_messages(attempt)? != 0)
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

    /// The session ended, so the host stops showing its request. A session
    /// that died gets no cancellation from its provider, and the host would
    /// refuse every other execution's request while it still held this one.
    /// The host ignores a request it has already retired.
    pub fn retire_approval(&mut self, host: &mut impl Host) -> Result<()> {
        match self.shown.take() {
            Some(request) => host.approval_retired(&request),
            None => Ok(()),
        }
    }

    pub fn settled(&self) -> bool {
        self.run.settled()
    }
    pub fn settle(&mut self, store: &mut Store, _host: &mut impl Host) -> Result<()> {
        if self.settled() || self.run.turn_id().is_none() {
            return Ok(());
        }
        self.run.settle_native(store)?;
        let turn = self
            .run
            .turn_id()
            .context("missing native turn")?
            .to_owned();
        self.cleanup = Some(turn);
        Ok(())
    }
    pub fn interrupt(&mut self, store: &mut Store) -> Result<()> {
        self.run.interrupt(store, Outcome::Cancelled)
    }
    /// Answer the question's tool call and let the turn end on its own, so
    /// the attempt succeeds and the next Lead run resumes this session
    /// instead of starting a new one. A later Bremen tool call stops the turn.
    pub fn pause_for_question(&mut self, receipt: &serde_json::Value, result: &str) -> Result<()> {
        self.run
            .role_result(receipt, &format!("{result} {END_TURN}"), true)?;
        self.awaiting_user = true;
        Ok(())
    }
    pub fn close(&mut self, store: &mut Store, _host: &mut impl Host) -> Result<StopEvidence> {
        let Some(turn) = self.cleanup.as_ref() else {
            return self.run.close(store);
        };
        let id = self.run.attempt_id();
        self.run.close_observed(store, &mut |store, process| {
            ensure!(store.agent_turn_tools(id, turn)?.iter().all(|run| run.status != AgentToolStatus::Running),
                "A provider tool is still active");
            ensure!(process.cleanup_owned(store)?, "app-owned processes are still active");
            Ok(AgentStop { scope: StopScope::OwnedProcesses, attempt_id: id, turn_id: turn.clone(), external_writers_stopped: false,
                detail: "Provider execution is terminal and app-owned processes stopped. External service and application effects are not covered by this receipt.".into() })
        })
    }

    pub fn abort(&mut self, store: &mut Store) -> Result<StopEvidence> {
        self.run.abort(store)
    }
}
