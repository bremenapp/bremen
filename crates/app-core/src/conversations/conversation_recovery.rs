use super::{ContinuationStatus, ConversationRun};
use crate::store::{self, decode, encode};
use crate::{StopEvidence, Store};
use anyhow::{ensure, Result};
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

    /// Explicit acknowledgement that an uncertain continuation may already have
    /// run. This retires its intent; it never launches an execution itself.
    pub fn retry_conversation_continuation(&mut self, id: i64, previous_run: i64) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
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
