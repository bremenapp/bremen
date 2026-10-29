use super::{ContinuationStatus, ConversationRun};
use crate::store::{self, decode, encode};
use crate::{StopEvidence, Store};
use anyhow::{ensure, Context, Result};
use rusqlite::{params, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecoveryReason {
    Quota,
    TemporaryError,
    DeliveryUncertain,
    CleanupRequired,
    Failed,
}

/// Durable explanation of a stopped execution. A saved retry time never starts
/// a worker: only the current runtime owns automatic recovery.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ConversationRecovery {
    pub reason: RecoveryReason,
    pub detail: String,
    pub window: Option<String>,
    pub resets_ms: Option<i64>,
    pub retry_at_ms: Option<i64>,
    pub retry_count: u32,
    /// The interrupted work to continue, without resending its user messages.
    pub resume_run: Option<i64>,
}

impl Store {
    pub(super) fn reopen_shared(&self) -> Result<Self> {
        let mut store = Self::open(&self.path)?;
        store.connections = self.connections.clone();
        store.metadata_policy = self.metadata_policy.clone();
        store.live_policy = self.live_policy.clone();
        Ok(store)
    }

    pub(super) fn conversation_recovery(&self, id: i64) -> Result<Option<ConversationRecovery>> {
        self.db
            .query_row(
                "SELECT data FROM conversation_recovery WHERE conversation_id=?1",
                [id],
                |r| r.get::<_, String>(0),
            )
            .optional()?
            .map(decode)
            .transpose()
    }

    pub(super) fn save_conversation_recovery(
        &self,
        id: i64,
        recovery: Option<&ConversationRecovery>,
    ) -> Result<()> {
        if let Some(value) = recovery {
            self.db.execute("INSERT INTO conversation_recovery VALUES(?1,?2) ON CONFLICT(conversation_id) DO UPDATE SET data=excluded.data", params![id, encode(value)?])?;
        } else {
            self.db.execute(
                "DELETE FROM conversation_recovery WHERE conversation_id=?1",
                [id],
            )?;
        }
        Ok(())
    }

    pub(super) fn conversation_delivery_uncertain(&self, id: i64) -> Result<bool> {
        Ok(self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM conversation_messages WHERE conversation_id=?1 AND json_extract(data,'$.submission_started_run') IS NOT NULL AND json_extract(data,'$.submitted_run') IS NULL) OR EXISTS(SELECT 1 FROM conversation_runs WHERE conversation_id=?1 AND json_extract(data,'$.continuation')='sending')",
            [id], |row| row.get(0),
        )?)
    }

    pub(super) fn conversation_cleanup_confirmed(&self, id: i64) -> Result<bool> {
        Ok(self.conversation_attempt(id)?.is_none_or(|a| {
            a.ended_ms.is_some() && a.stop.as_ref().is_some_and(StopEvidence::confirmed)
        }))
    }

    pub(super) fn conversation_cleanup_target(
        &self,
        id: i64,
        run_id: i64,
    ) -> Result<ConversationRun> {
        ensure!(
            self.conversation_attempt(id)?
                .is_some_and(|a| a.id == run_id),
            "The conversation execution changed. Reload before recovering it."
        );
        let run = self
            .conversation_run(run_id)?
            .context("The conversation execution is missing")?;
        ensure!(
            run.conversation_id == id,
            "This execution belongs to another conversation"
        );
        Ok(run)
    }

    pub(super) fn record_conversation_cleanup(
        &self,
        id: i64,
        run_id: i64,
        detail: &str,
    ) -> Result<()> {
        let tx = self.db.unchecked_transaction()?;
        self.conversation_cleanup_target(id, run_id)?;
        let mut recovery = self
            .conversation_recovery(id)?
            .unwrap_or(ConversationRecovery {
                reason: RecoveryReason::CleanupRequired,
                detail: String::new(),
                window: None,
                resets_ms: None,
                retry_at_ms: None,
                retry_count: 0,
                resume_run: None,
            });
        recovery.reason = RecoveryReason::CleanupRequired;
        recovery.detail = detail.into();
        recovery.retry_at_ms = None;
        self.save_conversation_recovery(id, Some(&recovery))?;
        tx.commit()?;
        Ok(())
    }

    /// Reconcile only the selected latest run. Delivery journals and provider
    /// history remain unchanged; a new execution always requires an explicit start.
    pub(super) fn finish_conversation_cleanup(&self, id: i64, run_id: i64) -> Result<()> {
        let tx = self.db.unchecked_transaction()?;
        let run = self.conversation_cleanup_target(id, run_id)?;
        ensure!(
            self.conversation_cleanup_confirmed(id)?,
            "Execution cleanup remains unconfirmed"
        );
        let completed = crate::providers::saved_turn_status(self, run.connection.provider, run_id)?
            == Some(crate::providers::TurnStatus::Completed);
        let uncertain = self.conversation_delivery_uncertain(id)?;
        let submitted = run.continuation == Some(ContinuationStatus::Submitted)
            || self.db.query_row(
                "SELECT EXISTS(SELECT 1 FROM conversation_messages WHERE conversation_id=?1 AND json_extract(data,'$.submitted_run')=?2)",
                params![id, run_id], |r| r.get::<_, bool>(0),
            )?;
        let previous = self.conversation_recovery(id)?;
        let resume_run = (!completed
            && (submitted || previous.as_ref().and_then(|r| r.resume_run) == Some(run_id)))
        .then_some(run_id);
        let quota = if !completed || self.conversation_has_pending_input(id)? {
            self.quota_stop(run_id)?
        } else {
            None
        };
        let recovery = ConversationRecovery {
            reason: if uncertain {
                RecoveryReason::DeliveryUncertain
            } else if quota.is_some() {
                RecoveryReason::Quota
            } else {
                RecoveryReason::Failed
            },
            detail: if uncertain {
                "Cleanup is confirmed. Check uncertain delivery before explicitly retrying the message or continuation.".into()
            } else if let Some(quota) = &quota {
                quota.to_string()
            } else {
                "Execution cleanup is confirmed. No input was sent.".into()
            },
            window: quota.as_ref().map(|q| q.window.clone()),
            resets_ms: quota.as_ref().map(|q| q.resets_ms),
            retry_at_ms: None,
            retry_count: previous.as_ref().map_or(0, |r| r.retry_count),
            resume_run,
        };
        self.save_conversation_recovery(id, Some(&recovery))?;
        store::audit(
            &tx,
            self.attempt(run_id)?.task_id,
            Some(run_id),
            "conversation_cleanup_reconciled",
            &recovery,
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Explicit acknowledgement that an uncertain continuation may already have
    /// run. This retires its intent; it never launches an execution itself.
    pub fn retry_conversation_continuation(&mut self, id: i64, previous_run: i64) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        ensure!(
            !tx.query_row("SELECT EXISTS(SELECT 1 FROM conversation_recovery WHERE conversation_id=?1 AND json_extract(data,'$.reason')='cleanup_required')", [id], |r| r.get::<_, bool>(0))?,
            "Finish execution cleanup recovery before retrying input"
        );
        let mut run: ConversationRun = decode(tx.query_row(
            "SELECT data FROM conversation_runs WHERE conversation_id=?1 AND attempt_id=?2",
            params![id, previous_run],
            |r| r.get(0),
        )?)?;
        ensure!(
            run.continuation == Some(ContinuationStatus::Sending),
            "The continuation delivery state changed. Reload before retrying."
        );
        let attempt = store::attempt(&tx, previous_run)?;
        ensure!(
            attempt.ended_ms.is_some()
                && attempt.stop.as_ref().is_some_and(StopEvidence::confirmed),
            "Confirm execution cleanup before retrying this continuation"
        );
        store::audit(
            &tx,
            attempt.task_id,
            Some(previous_run),
            "conversation_continuation_retry",
            &run,
        )?;
        run.continuation = None;
        tx.execute(
            "UPDATE conversation_runs SET data=?2 WHERE attempt_id=?1",
            params![previous_run, encode(&run)?],
        )?;
        let recovery = ConversationRecovery {
            reason: RecoveryReason::Failed,
            detail: "Continuation retry requested".into(),
            window: None,
            resets_ms: None,
            retry_at_ms: None,
            retry_count: 0,
            resume_run: Some(previous_run),
        };
        tx.execute("INSERT INTO conversation_recovery VALUES(?1,?2) ON CONFLICT(conversation_id) DO UPDATE SET data=excluded.data", params![id, encode(&recovery)?])?;
        tx.commit()?;
        Ok(())
    }
}
