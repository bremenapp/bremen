//! Explicit cleanup only: never opens a provider session or submits saved input.
use super::conversation_runtime::{Answer, WorkerState};
use super::{ConversationPermission, ConversationSession};
use crate::changes::{ChangeKind, Signal};
use crate::providers::ApprovalDecision;
use crate::supervisor::{self, ProviderStop};
use crate::{StopConfirmer, StopEvidence, StopScope, Store};
use anyhow::{ensure, Context, Result};
use serde_json::json;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::time::Duration;

pub(super) struct ConversationCleanup {
    pub store: Store,
    pub id: i64,
    pub run_id: i64,
    pub state: Arc<Mutex<WorkerState>>,
    pub stop: Arc<AtomicBool>,
    pub wake: Arc<Condvar>,
    pub answers: mpsc::Receiver<Answer>,
    pub signal: Arc<Signal>,
}

impl ConversationCleanup {
    pub fn run(mut self, mut retained: Option<ConversationSession>) -> Option<ConversationSession> {
        let mut intent_recorded = false;
        let mut result = self.run_inner(&mut retained, &mut intent_recorded);
        if let Some(error) = result.as_ref().err().filter(|_| intent_recorded) {
            if let Err(save) =
                self.store
                    .record_conversation_cleanup(self.id, self.run_id, &format!("{error:#}"))
            {
                result = Err(anyhow::anyhow!("{error:#}; cleanup status: {save:#}"));
            }
        }
        let mut state = self
            .state
            .lock()
            .expect("Conversation cleanup state must not be used after a panicking update");
        state.finished = true;
        state.recovering = false;
        state.approval = None;
        state.cleanup_required = retained.is_some()
            || result.is_err()
            || !self
                .store
                .conversation_cleanup_confirmed(self.id)
                .unwrap_or(false);
        state.error = result.err().map(|error| format!("{error:#}"));
        drop(state);
        self.signal.notify(ChangeKind::Overview);
        retained
    }

    fn run_inner(
        &mut self,
        retained: &mut Option<ConversationSession>,
        intent_recorded: &mut bool,
    ) -> Result<()> {
        self.store
            .conversation_cleanup_target(self.id, self.run_id)?;
        if self.stop.load(Ordering::Acquire) {
            return Ok(());
        }
        if let Some(session) = retained.as_mut() {
            ensure!(
                session.run().attempt_id == self.run_id,
                "The cleanup owner changed"
            );
            self.store.record_conversation_cleanup(
                self.id,
                self.run_id,
                "Execution cleanup recovery requested",
            )?;
            *intent_recorded = true;
            session.prepare_recovery()?;
            // Final cursor persistence succeeded and the owned processes stopped.
            // Dropping the transport releases its handle before restart recovery.
            *retained = None;
        }
        let attempt = self
            .store
            .conversation_attempt(self.id)?
            .context("The conversation execution is missing")?;
        let proof = if let Some(proof) = attempt.stop.filter(StopEvidence::confirmed) {
            self.store.record_conversation_cleanup(
                self.id,
                self.run_id,
                "Execution cleanup recovery requested",
            )?;
            *intent_recorded = true;
            proof
        } else {
            let provider = self.saved_provider_stop()?;
            let (id, run_id) = (self.id, self.run_id);
            supervisor::recover_with(&mut self.store, run_id, provider, |store| {
                store.record_conversation_cleanup(
                    id,
                    run_id,
                    "Execution cleanup recovery requested",
                )?;
                *intent_recorded = true;
                Ok(())
            })?
        };
        if !proof.confirmed() {
            ensure!(
                proof.owned_processes_stopped,
                "Could not confirm termination of the owned processes"
            );
            self.store.record_conversation_cleanup(self.id, self.run_id,
                "Owned processes stopped, but provider work and detached effects still need confirmation")?;
            if !self.confirm(&proof)? {
                return Ok(());
            }
            self.store
                .conversation_cleanup_target(self.id, self.run_id)?;
            // The receipt is bound to this run. Reacquire ownership and fresh
            // physical evidence; user confirmation alone never releases it.
            let proof = supervisor::recover(&mut self.store, self.run_id, ProviderStop {
                scope: StopScope::AllWriters,
                attempt_id: Some(self.run_id),
                provider_finished: true,
                external_writers_stopped: true,
                detail: "The user confirmed this execution's provider tasks, queues and detached effects have stopped".into(),
                confirmed_by: Some(StopConfirmer::User),
            })?;
            ensure!(proof.confirmed(), "Execution cleanup remains unconfirmed");
        }
        self.store.finish_conversation_cleanup(self.id, self.run_id)
    }

    fn saved_provider_stop(&self) -> Result<ProviderStop> {
        self.store
            .conversation_cleanup_target(self.id, self.run_id)?;
        Ok(self
            .store
            .attempt(self.run_id)?
            .stop
            .map_or_else(ProviderStop::default, |proof| ProviderStop {
                scope: proof.scope,
                attempt_id: Some(self.run_id),
                provider_finished: proof.provider_finished,
                external_writers_stopped: proof.external_writers_stopped,
                detail: proof.detail,
                confirmed_by: proof.confirmed_by,
            }))
    }

    fn confirm(&self, proof: &StopEvidence) -> Result<bool> {
        let receipt = crate::identity::fresh()?;
        let workspace = self.store.conversation(self.id)?.workspace;
        let mut state = self
            .state
            .lock()
            .expect("Conversation cleanup state must not be used after a panicking update");
        if self.stop.load(Ordering::Acquire) {
            return Ok(false);
        }
        state.approval = Some(ConversationPermission {
            receipt: receipt.clone(),
            run_id: self.run_id,
            kind: "execution_cleanup",
            detail: json!({"workspace":workspace,"stop":proof,
                "message":"Confirm only after this execution's provider tasks, queues and detached effects have stopped. Cleanup does not resend messages or resume work."}),
            answering: false,
        });
        self.signal.notify(ChangeKind::Overview);
        loop {
            if self.stop.load(Ordering::Acquire) {
                return Ok(false);
            }
            if let Ok(answer) = self.answers.try_recv() {
                ensure!(
                    answer.receipt == receipt && answer.run_id == self.run_id,
                    "The cleanup confirmation changed. Reload before responding."
                );
                ensure!(
                    answer.response.content.is_none(),
                    "Cleanup confirmation does not accept form content"
                );
                state.approval = None;
                return Ok(answer.response.decision == ApprovalDecision::Approve);
            }
            (state, _) = self
                .wake
                .wait_timeout(state, Duration::from_secs(30))
                .expect("Conversation cleanup state must not be used after a panicking update");
        }
    }
}
