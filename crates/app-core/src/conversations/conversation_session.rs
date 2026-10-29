use super::{
    ContinuationStatus, Conversation, ConversationConnection, ConversationMessage, ConversationRun,
    FollowUpMode, MessageKind, RecoveryReason,
};
use crate::orchestration::Activity;
use crate::providers::{
    ApprovalDecision, ApprovalResponse, Client, NativeApproval, NativeSession, ProviderEvent,
    Terminal,
};
use crate::store::encode;
use crate::{Outcome, Policy, StopEvidence, Store};
use anyhow::{ensure, Context, Result};
use rusqlite::params;
use std::fmt::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

// Product decision: allow the official interrupt protocol five seconds to
// report terminal events before falling back to supervised process shutdown.
const STOP_DRAIN: Duration = Duration::from_secs(5);

#[derive(Clone, Debug, PartialEq)]
pub struct ConversationApproval {
    pub run_id: i64,
    pub request: NativeApproval,
}

/// One native execution, driven by the host's event pump. Other conversations
/// can be polled independently. Dropping a view must not drop this owner.
/// The host calls `close` at application shutdown and reports cleanup errors.
pub struct ConversationSession {
    store: Store,
    native: NativeSession,
    run: ConversationRun,
    terminal: Option<Terminal>,
    closed: bool,
    cancelling: bool,
    quiet: bool,
    stop: Option<Arc<AtomicBool>>,
    continuation_needed: bool,
    input_pending: bool,
}

impl ConversationSession {
    pub fn start(
        store: Store,
        conversation_id: i64,
        client: &Client,
        policy: &Policy,
    ) -> Result<Self> {
        let conversation = store.conversation(conversation_id)?;
        let work =
            crate::work::ToolConnection::bind(&store.db, conversation_id, &conversation.settings)?;
        let mut session =
            Self::connect_selected(store, conversation, client, policy, None, work.as_ref())?;
        session.initialize()?;
        Ok(session)
    }

    pub(super) fn connect_selected(
        store: Store,
        conversation: Conversation,
        client: &Client,
        policy: &Policy,
        stop: Option<Arc<AtomicBool>>,
        work: Option<&crate::work::ToolConnection>,
    ) -> Result<Self> {
        Self::connect_once(store, conversation, client, policy, true, stop, work)
    }

    fn connect_once(
        mut store: Store,
        conversation: Conversation,
        client: &Client,
        policy: &Policy,
        retry_unavailable: bool,
        stop: Option<Arc<AtomicBool>>,
        work: Option<&crate::work::ToolConnection>,
    ) -> Result<Self> {
        let conversation_id = conversation.id;
        ensure!(
            !stop.as_ref().is_some_and(|s| s.load(Ordering::Acquire)),
            "Conversation start was cancelled"
        );
        ensure!(
            store
                .conversation_attempt(conversation_id)?
                .is_none_or(|a| a.ended_ms.is_some()
                    && a.stop.as_ref().is_some_and(StopEvidence::confirmed)),
            "The previous execution has not stopped. Confirm cleanup before resuming."
        );
        ensure!(
            !store
                .conversation_recovery(conversation_id)?
                .is_some_and(|r| r.reason == RecoveryReason::CleanupRequired),
            "Recover execution cleanup before starting this conversation"
        );
        ensure!(
            !store.conversation_delivery_uncertain(conversation_id)?,
            "A previous message or continuation has no delivery receipt. Check that execution before retrying."
        );
        ensure!(
            client.matches(&conversation.settings.model),
            "Choose the connection for this model and account"
        );
        let previous_attempt = store.conversation_attempt(conversation_id)?;
        let continuation_needed = store
            .conversation_recovery(conversation_id)?
            .and_then(|r| r.resume_run)
            .is_some_and(|id| previous_attempt.as_ref().is_some_and(|a| a.id == id));
        ensure!(
            continuation_needed || store.conversation_has_pending_input(conversation_id)?,
            "Add a message before starting this conversation"
        );
        let assignment = conversation.settings.assignment();
        let discovery = client.discover_for_execution(
            &mut store,
            &conversation.workspace,
            policy.allows_credits(client.provider, &conversation.settings.model.account),
            &assignment,
        )?;
        conversation
            .settings
            .selection
            .validate_capabilities(&conversation.settings.model, &discovery.capabilities())?;
        discovery.authorize(&assignment, policy)?;
        ensure!(
            !stop.as_ref().is_some_and(|s| s.load(Ordering::Acquire)),
            "Conversation start was cancelled"
        );

        let connection = ConversationConnection {
            provider: client.provider,
            account: discovery.account().into(),
            billing: conversation.settings.billing,
            executable: client.executable.clone(),
            profile: client.profile.clone(),
            cli_version: discovery.cli_version().into(),
        };
        let attempt = store.admit_conversation(
            &conversation,
            connection,
            policy,
            discovery.observations(),
            work,
        )?;
        let connected = (|| {
            let run = store
                .conversation_run(attempt.id)?
                .context("Conversation execution record is missing")?;
            discovery
                .connect(&mut store, attempt.id)
                .map(|native| (run, native))
        })();
        let (run, native) = match connected {
            Ok(connected) => connected,
            Err(error) => {
                if retry_unavailable && error.is::<crate::providers::ResumeUnavailable>() {
                    // This typed adapter error certifies cleanup before any user
                    // turn was sent. The failed latest attempt selects a fresh session.
                    return Self::connect_once(
                        store,
                        conversation,
                        client,
                        policy,
                        false,
                        stop,
                        work,
                    );
                }
                if store.process(attempt.id)?.is_none() {
                    store.finish_attempt(
                        attempt.id,
                        Outcome::Failed,
                        StopEvidence {
                            scope: crate::StopScope::OwnedProcesses,
                            provider_finished: true,
                            owned_processes_stopped: true,
                            external_writers_stopped: false,
                            detail: "Connection rejected before supervised launch".into(),
                            confirmed_by: None,
                        },
                    )?;
                }
                return Err(error);
            }
        };
        // Establish ownership before any fallible initialization or submission.
        Ok(Self {
            store,
            native,
            run,
            terminal: None,
            closed: false,
            cancelling: false,
            quiet: false,
            stop,
            continuation_needed,
            input_pending: false,
        })
    }

    pub(super) fn initialize(&mut self) -> Result<()> {
        self.run.session_id = self.native.session_id();
        if self.native.resumed() {
            self.run.context_through = self
                .store
                .conversation_runs(self.run.conversation_id)?
                .iter()
                .filter(|prior| {
                    prior.attempt_id != self.run.attempt_id && self.run.shares_native_session(prior)
                })
                .map(|prior| prior.context_through)
                .max()
                .unwrap_or(0);
        }
        self.store.save_conversation_run(&self.run)?;
        self.submit()
    }

    fn stop_requested(&self) -> bool {
        self.stop
            .as_ref()
            .is_some_and(|s| s.load(Ordering::Acquire))
    }

    #[must_use]
    pub fn run(&self) -> &ConversationRun {
        &self.run
    }

    /// Message acceptance only. Sending does not interrupt a command or certify delivery.
    pub fn send(
        &mut self,
        client_id: &str,
        text: &str,
        source: Option<String>,
    ) -> Result<ConversationMessage> {
        let message = self.store.send_conversation_message(
            self.run.conversation_id,
            client_id,
            text,
            source,
        )?;
        self.input_pending();
        Ok(message)
    }

    pub(super) fn input_pending(&mut self) {
        self.input_pending = true;
    }

    #[must_use]
    pub fn follow_up_mode(&self) -> FollowUpMode {
        if self.native.supports_steering() {
            FollowUpMode::CurrentTurn
        } else {
            FollowUpMode::AfterTurn
        }
    }

    #[must_use]
    pub fn pending_approval(&self) -> Option<ConversationApproval> {
        if self.closed || self.cancelling {
            return None;
        }
        self.native
            .pending_approval()
            .map(|request| ConversationApproval {
                run_id: self.run.attempt_id,
                request,
            })
    }

    pub fn answer(
        &mut self,
        approval: &ConversationApproval,
        response: &ApprovalResponse,
    ) -> Result<()> {
        ensure!(
            !self.closed && !self.cancelling,
            "This execution is stopping or has stopped"
        );
        ensure!(
            self.pending_approval().as_ref() == Some(approval),
            "This approval request changed or belongs to another execution"
        );
        self.native
            .answer_response(&mut self.store, &approval.request, response)
    }

    /// Requests interruption. Only `close` returns physical cleanup evidence.
    pub fn interrupt(&mut self) -> Result<()> {
        ensure!(!self.closed, "This execution has stopped");
        self.interrupt_with(Outcome::Cancelled)
    }

    fn interrupt_with(&mut self, outcome: Outcome) -> Result<()> {
        self.cancelling = true;
        // Resolve the exact outstanding permission through the adapter. A turn
        // interrupt alone does not retire the provider's request receipt.
        let answer = match self.native.pending_approval() {
            Some(request) => self.native.answer_response(
                &mut self.store,
                &request,
                &ApprovalDecision::Cancel.into(),
            ),
            None => Ok(()),
        };
        let interrupted = self.native.interrupt(&mut self.store, outcome);
        answer?;
        interrupted?;
        Ok(())
    }

    /// The callback preserves provider-specific observations alongside the common lifecycle.
    pub fn poll(
        &mut self,
        wait: Duration,
        mut observe: impl FnMut(ProviderEvent<'_>),
    ) -> Result<bool> {
        ensure!(!self.closed, "This execution has stopped");
        let (event, _) = self.native.poll(&mut self.store, wait, self.cancelling)?;
        if let Some(event) = event {
            let attempt = self.store.attempt(self.run.attempt_id)?;
            self.store.capture_activity(&Activity::Provider {
                attempt: &attempt,
                event: event.as_ref(),
            })?;
            observe(event.as_ref());
            let (answer, terminal) = event.result();
            if let Some(answer) = answer.filter(|s| !s.is_empty()) {
                // Queued user messages may precede this output. Do not skip them by
                // advancing the input cursor to the new output's sequence number.
                self.store.append_conversation_message(
                    self.run.conversation_id,
                    None,
                    MessageKind::Assistant,
                    &answer,
                    None,
                    Some(self.run.attempt_id),
                )?;
            }
            if terminal.is_some() {
                self.terminal = terminal;
            }
        }
        if self.run.work.is_some() {
            // The connection supplies its admitted run ID; tool arguments cannot
            // choose another job, turn a report into a decision, or launch work.
            if let Some(call) = self.native.take_role_call(&mut self.store)? {
                let stopped = self.closed || self.cancelling || self.terminal.is_some();
                let stop = self.stop.as_deref();
                let result = crate::work::execute_tool(
                    &mut self.store,
                    self.run.attempt_id,
                    &call.name,
                    call.arguments,
                    || stopped || stop.is_some_and(|s| s.load(Ordering::Acquire)),
                );
                let (text, success) = match result {
                    Ok(value) => (serde_json::to_string(&value)?, true),
                    Err(error) => (error.to_string(), false),
                };
                self.native.role_result(&call.receipt, &text, success)?;
            }
        }
        self.store.flush_timeline_due()?;
        if std::mem::take(&mut self.input_pending)
            && self.terminal.is_none()
            && !self.cancelling
            && !self.stop_requested()
            && self.native.supports_steering()
        {
            self.steer_pending()?;
        }
        if self.terminal.is_some() {
            let pending = self
                .store
                .conversation_has_pending_input(self.run.conversation_id)?;
            if !self.cancelling
                && pending
                && self.native.message_background_running(&mut self.store)?
            {
                return Ok(false);
            }
            if !self.quiet {
                self.native.settle_native(&mut self.store)?;
                self.quiet = true;
            }
            if !self.cancelling && self.stop_requested() {
                self.interrupt()?;
                return Ok(true);
            }
            if !self.cancelling && self.terminal == Some(Terminal::Completed) && pending {
                self.native.defer_stop(&mut self.store)?;
                self.submit()?;
                return Ok(false);
            }
            return Ok(true);
        }
        Ok(false)
    }

    pub(super) fn can_continue(&self) -> Result<bool> {
        Ok(!self.cancelling
            && self.terminal == Some(Terminal::Completed)
            && self
                .store
                .conversation_has_pending_input(self.run.conversation_id)?)
    }

    fn steer_pending(&mut self) -> Result<()> {
        use crate::providers::InputSubmission;
        let messages: Vec<_> = self
            .store
            .conversation_messages(self.run.conversation_id)?
            .into_iter()
            .filter(|message| message.kind == MessageKind::User && message.submitted_run.is_none())
            .collect();
        if messages.is_empty() {
            return Ok(());
        }
        let mut prompt = String::from("Additional user instructions for this conversation, in order. Source identifies quoted material.\n");
        for message in &messages {
            writeln!(
                prompt,
                "{}",
                serde_json::json!({"role":message.kind,"text":message.text,"source":message.source})
            )?;
        }
        self.prepare_input(&messages)?;
        let stop = self.stop.as_deref();
        match self.native.steer(&mut self.store, &prompt, || {
            stop.is_some_and(|s| s.load(Ordering::Acquire))
        }) {
            InputSubmission::Accepted => self.confirm_input(&messages),
            InputSubmission::Deferred => {
                self.restore_input(&messages)?;
                // Pending protocol events can change admission or the active
                // turn. Poll them before trying this still-unsent input again.
                self.input_pending();
                Ok(())
            }
            InputSubmission::NotSent(error) => {
                self.restore_input(&messages)?;
                Err(error)
            }
            InputSubmission::Uncertain(error) => Err(error),
        }
    }

    fn submit(&mut self) -> Result<()> {
        ensure!(!self.stop_requested(), "Conversation start was cancelled");
        let messages = self.store.conversation_messages(self.run.conversation_id)?;
        let runs = self.store.conversation_runs(self.run.conversation_id)?;
        let mut prompt = String::new();
        for message in messages.iter().filter(|m| {
            m.seq > self.run.context_through
                || (m.kind == MessageKind::User && m.submitted_run.is_none())
        }) {
            // The native session already contains its own output. Other model output
            // is quoted context, never converted into a system instruction.
            if message.kind == MessageKind::Assistant
                && message.submitted_run.is_some_and(|id| {
                    id == self.run.attempt_id
                        || runs
                            .iter()
                            .any(|r| r.attempt_id == id && self.run.shares_native_session(r))
                })
            {
                continue;
            }
            writeln!(
                prompt,
                "{}",
                serde_json::json!({"role":message.kind,"text":message.text,"source":message.source,"pending":message.kind == MessageKind::User && message.submitted_run.is_none()})
            )?;
        }
        if self.continuation_needed {
            writeln!(prompt, "Continue the interrupted work from the recorded progress. Check the current state before repeating any action; respond to any new pending user messages.")?;
        }
        ensure!(!prompt.is_empty(), "There is no new conversation input");
        let task_id = self.store.attempt(self.run.attempt_id)?.task_id;
        self.store.begin_timeline_turn(task_id)?;
        self.prepare_input(&messages)?;
        let started = self.native.turns_started();
        let submission = if self.stop_requested() {
            Err(anyhow::anyhow!("Conversation start was cancelled"))
        } else {
            self.native.start(&mut self.store, &format!("Continue this conversation. The following JSON records are conversation history in order; source identifies quoted material. Respond to the pending user messages.\n{prompt}"))
        };
        if let Err(error) = submission {
            // Adapters restore this counter only when their send callback was
            // never entered. A partial write or lost reply keeps the intent.
            if self.native.turns_started() == started {
                self.restore_input(&messages)?;
            }
            return Err(error);
        }
        self.confirm_input(&messages)?;
        self.terminal = None;
        self.quiet = false;
        Ok(())
    }

    fn prepare_input(&mut self, messages: &[ConversationMessage]) -> Result<()> {
        let tx = self.store.db.transaction()?;
        for message in messages
            .iter()
            .filter(|m| m.kind == MessageKind::User && m.submitted_run.is_none())
        {
            ensure!(message.submission_started_run.is_none(), "This message has no delivery receipt. Check the previous execution before resending.");
            let mut sending = message.clone();
            sending.submission_started_run = Some(self.run.attempt_id);
            tx.execute(
                "UPDATE conversation_messages SET data=?3 WHERE conversation_id=?1 AND seq=?2",
                params![self.run.conversation_id, message.seq, encode(&sending)?],
            )?;
        }
        if self.continuation_needed {
            self.run.continuation = Some(ContinuationStatus::Sending);
            tx.execute(
                "UPDATE conversation_runs SET data=?2 WHERE attempt_id=?1",
                params![self.run.attempt_id, encode(&self.run)?],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    fn restore_input(&mut self, messages: &[ConversationMessage]) -> Result<()> {
        let tx = self.store.db.transaction()?;
        for message in messages
            .iter()
            .filter(|m| m.kind == MessageKind::User && m.submitted_run.is_none())
        {
            tx.execute(
                "UPDATE conversation_messages SET data=?3 WHERE conversation_id=?1 AND seq=?2",
                params![self.run.conversation_id, message.seq, encode(message)?],
            )?;
        }
        if self.continuation_needed {
            self.run.continuation = None;
            tx.execute(
                "UPDATE conversation_runs SET data=?2 WHERE attempt_id=?1",
                params![self.run.attempt_id, encode(&self.run)?],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    fn confirm_input(&mut self, messages: &[ConversationMessage]) -> Result<()> {
        // Successful submission is not proof that the model read the input.
        let tx = self.store.db.transaction()?;
        for message in messages {
            if message.kind == MessageKind::User && message.submitted_run.is_none() {
                let mut delivered = message.clone();
                delivered.submitted_run = Some(self.run.attempt_id);
                delivered.submission_started_run = Some(self.run.attempt_id);
                tx.execute(
                    "UPDATE conversation_messages SET data=?3 WHERE conversation_id=?1 AND seq=?2",
                    params![self.run.conversation_id, message.seq, encode(&delivered)?],
                )?;
            }
        }
        let mut submitted = self.run.clone();
        if self.continuation_needed {
            submitted.continuation = Some(ContinuationStatus::Submitted);
        }
        submitted.context_through = messages.last().map_or(0, |m| m.seq);
        tx.execute(
            "UPDATE conversation_runs SET data=?2 WHERE attempt_id=?1",
            params![submitted.attempt_id, encode(&submitted)?],
        )?;
        tx.execute(
            "DELETE FROM conversation_recovery WHERE conversation_id=?1",
            [self.run.conversation_id],
        )?;
        tx.commit()?;
        // Keep Sending in memory too if persistence fails, so close cannot
        // overwrite uncertain delivery with an uncommitted receipt.
        self.run = submitted;
        self.continuation_needed = false;
        Ok(())
    }

    pub fn close(&mut self) -> Result<StopEvidence> {
        let attempt = self.store.attempt(self.run.attempt_id)?;
        if self.closed {
            return attempt.stop.context("Cleanup evidence is missing");
        }
        if attempt.ended_ms.is_some() && !attempt.stop.as_ref().is_some_and(StopEvidence::confirmed)
        {
            anyhow::bail!(
                "Execution cleanup is not confirmed. Check the previous execution before resuming."
            );
        }
        if attempt.ended_ms.is_some() {
            let evidence = attempt.stop.context("Cleanup evidence is missing")?;
            self.finish_close()?;
            return Ok(evidence);
        }
        if self.terminal.is_none() && self.native.turns_started() != 0 {
            if !self.cancelling {
                let outcome = if !self.stop_requested()
                    && self.store.quota_stop(self.run.attempt_id)?.is_some()
                {
                    Outcome::Fallback
                } else {
                    Outcome::Cancelled
                };
                let _ = self.interrupt_with(outcome);
            }
            let deadline = Instant::now() + STOP_DRAIN;
            while Instant::now() < deadline {
                match self.poll(Duration::from_millis(20), |_| {}) {
                    Ok(false) => {}
                    Ok(true) | Err(_) => break,
                }
            }
        }
        let evidence = if self.native.turns_started() == 0 {
            self.native.close(&mut self.store)?
        } else if self.terminal.is_some() && self.quiet {
            self.native.close_owned(&mut self.store)?
        } else {
            self.native.abort(&mut self.store)?
        };
        ensure!(evidence.confirmed(), "Execution cleanup is not confirmed");
        let outcome = if self.cancelling {
            Outcome::Cancelled
        } else {
            match self.terminal {
                Some(Terminal::Completed) => Outcome::Succeeded,
                Some(Terminal::Interrupted) => Outcome::Cancelled,
                _ => Outcome::Failed,
            }
        };
        if self.store.attempt(self.run.attempt_id)?.ended_ms.is_none() {
            self.store
                .finish_attempt(self.run.attempt_id, outcome, evidence.clone())?;
        }
        self.finish_close()?;
        Ok(evidence)
    }

    /// Retry a retained owner's physical cleanup and final local writes before
    /// restart recovery can acquire its supervisor claim. This never submits input.
    pub(super) fn prepare_recovery(&mut self) -> Result<()> {
        if self.close().is_ok() {
            return Ok(());
        }
        if !self
            .store
            .attempt(self.run.attempt_id)?
            .stop
            .as_ref()
            .is_some_and(|proof| proof.owned_processes_stopped)
        {
            self.native.abort(&mut self.store)?;
        }
        ensure!(
            self.store
                .attempt(self.run.attempt_id)?
                .stop
                .as_ref()
                .is_some_and(|proof| proof.owned_processes_stopped),
            "Execution cleanup could not stop the owned processes"
        );
        self.finish_close()
    }

    fn finish_close(&mut self) -> Result<()> {
        // Extend the native cursor over only output belonging to this session;
        // pending input remains after the cursor for the next submission.
        let context_through = self.run.context_through;
        for message in self
            .store
            .conversation_messages(self.run.conversation_id)?
            .into_iter()
            .filter(|m| m.seq > context_through)
        {
            if message.submitted_run != Some(self.run.attempt_id) {
                break;
            }
            self.run.context_through = message.seq;
        }
        self.store.save_conversation_run(&self.run)?;
        self.store
            .end_timeline_turn(self.store.attempt(self.run.attempt_id)?.task_id)?;
        self.closed = true;
        Ok(())
    }

    pub(super) fn quota_wait(
        &self,
        error: Option<&anyhow::Error>,
    ) -> Result<Option<crate::policy::QuotaLimitReached>> {
        if self.terminal == Some(Terminal::Completed)
            && !self
                .store
                .conversation_has_pending_input(self.run.conversation_id)?
        {
            return Ok(None);
        }
        Ok(self.store.quota_stop(self.run.attempt_id)?.or_else(|| {
            error
                .and_then(|error| error.downcast_ref::<crate::policy::QuotaLimitReached>())
                .cloned()
        }))
    }

    /// A retained owner's cleanup has just succeeded. Preserve interrupted
    /// work for an explicit start, but never restore its automatic timer.
    pub(super) fn reconcile_recovery(&self) -> Result<()> {
        let id = self.run.conversation_id;
        let Some(mut recovery) = self.store.conversation_recovery(id)? else {
            return Ok(());
        };
        if recovery.reason != RecoveryReason::CleanupRequired {
            return Ok(());
        }
        let quota = self.quota_wait(None)?;
        recovery.detail = format!(
            "Cleanup is now confirmed. Previous error: {}",
            recovery.detail
        );
        recovery.reason = if self.store.conversation_delivery_uncertain(id)? {
            RecoveryReason::DeliveryUncertain
        } else if quota.is_some() {
            RecoveryReason::Quota
        } else {
            RecoveryReason::Failed
        };
        if let Some(quota) = quota {
            if recovery.reason == RecoveryReason::Quota {
                recovery.detail = quota.to_string();
            }
            recovery.window = Some(quota.window);
            recovery.resets_ms = Some(quota.resets_ms);
            if self.unfinished_turn() {
                recovery.resume_run = Some(self.run.attempt_id);
            }
        }
        if self.terminal == Some(Terminal::Completed) {
            recovery.resume_run = None;
        }
        recovery.retry_at_ms = None;
        self.store.save_conversation_recovery(id, Some(&recovery))
    }

    pub(super) fn unfinished_turn(&self) -> bool {
        self.native.turns_started() > 0 && self.terminal != Some(Terminal::Completed)
    }

    pub(super) fn turns_started(&self) -> u64 {
        self.native.turns_started()
    }

    pub fn messages(&self) -> Result<Vec<ConversationMessage>> {
        self.store.conversation_messages(self.run.conversation_id)
    }
}

impl Drop for ConversationSession {
    fn drop(&mut self) {
        if !self.closed {
            let _ = self.close();
        }
    }
}
