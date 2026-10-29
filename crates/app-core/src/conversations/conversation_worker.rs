use super::conversation_runtime::{drive, Answer, WorkerState};
use super::{Conversation, ConversationRecovery, ConversationSession, RecoveryReason};
use crate::changes::{ChangeKind, Signal};
use crate::policy::QuotaLimitReached;
use crate::providers::Client;
use crate::{Policy, Store};
use anyhow::Result;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::time::Duration;

// Product decision: recheck official capacity five seconds after reset, at least
// thirty seconds between quota attempts. Only pre-submission transient failures
// get up to three retries (1, 2, 4 seconds). No model/account fallback is allowed.
const RESET_MARGIN_MS: i64 = 5_000;
const MIN_QUOTA_RETRY_MS: i64 = 30_000;
const MAX_TRANSIENT_RETRIES: u32 = 3;

pub(super) struct ConversationWorker {
    pub work: Option<crate::work::ToolConnection>,
    pub store: Store,
    pub conversation: Conversation,
    pub client: Client,
    pub policy: Policy,
    pub state: Arc<Mutex<WorkerState>>,
    pub stop: Arc<AtomicBool>,
    pub wake: Arc<Condvar>,
    pub answers: mpsc::Receiver<Answer>,
    pub signal: Arc<Signal>,
}

impl ConversationWorker {
    pub fn run(mut self) -> Option<ConversationSession> {
        let mut retained = None;
        let result = self.run_inner(&mut retained);
        let mut state = self
            .state
            .lock()
            .expect("Conversation state must not be used after a panicking update");
        state.finished = true;
        state.approval = None;
        state.cleanup_required = retained.is_some()
            || !self
                .store
                .conversation_cleanup_confirmed(self.conversation.id)
                .unwrap_or(false);
        state.error = result.err().map(|error| format!("{error:#}"));
        drop(state);
        self.signal.notify(ChangeKind::Overview);
        retained
    }

    fn run_inner(&mut self, retained: &mut Option<ConversationSession>) -> Result<()> {
        let id = self.conversation.id;
        let mut retry_count = 0;
        loop {
            if self.stop.load(Ordering::Acquire) {
                return Ok(());
            }
            {
                let mut state = self
                    .state
                    .lock()
                    .expect("Conversation state must not be used after a panicking update");
                state.started = false;
                state.finishing = false;
                state.waiting = false;
                state.error = None;
                state.approval = None;
            }
            self.signal.notify(ChangeKind::Overview);
            let previous = self.store.conversation_recovery(id)?;
            let mut turns_started = 0;
            let mut unfinished_turn = false;
            let mut quota = None;
            let result = (|| {
                let task_id = self.store.db.query_row(
                    "SELECT execution_task FROM conversations WHERE id=?1",
                    [id],
                    |r| r.get(0),
                )?;
                self.store.refresh_policy(task_id, &mut self.policy)?;
                let mut session = ConversationSession::connect_selected(
                    self.store.reopen_shared()?,
                    self.conversation.clone(),
                    &self.client,
                    &self.policy,
                    Some(self.stop.clone()),
                    self.work.as_ref(),
                )
                .inspect_err(|error| {
                    quota = error.downcast_ref::<QuotaLimitReached>().cloned();
                })?;
                let execution = session.initialize().and_then(|()| {
                    drive(
                        &mut session,
                        &self.state,
                        &self.stop,
                        &self.answers,
                        &self.signal,
                    )
                });
                turns_started = session.turns_started();
                let cleanup = session.close();
                // Cleanup drains provider events. Its final observations govern
                // whether any work remains, even if persistence must be retried.
                unfinished_turn = session.unfinished_turn();
                let observed_quota = session.quota_wait(execution.as_ref().err());
                if let Ok(observed) = &observed_quota {
                    quota = observed.clone();
                }
                if let Err(error) = cleanup {
                    *retained = Some(session);
                    return Err(error.context("Execution cleanup failed"));
                }
                observed_quota?;
                execution
            })();
            let clean = retained.is_none() && self.store.conversation_cleanup_confirmed(id)?;
            let uncertain = self.store.conversation_delivery_uncertain(id)?;
            if self.stop.load(Ordering::Acquire) && clean {
                // A paused continuation survives stop, but its timer does not.
                if let Some(mut recovery) = self.store.conversation_recovery(id)? {
                    recovery.retry_at_ms = None;
                    self.store.save_conversation_recovery(id, Some(&recovery))?;
                }
                return Ok(());
            }
            if result.is_ok() && quota.is_none() {
                self.store.save_conversation_recovery(id, None)?;
                return Ok(());
            }
            let now = crate::store::now()?;
            let latest = self.store.conversation_attempt(id)?;
            // Newly submitted work needs a continuation only for an observed
            // quota stop. Pre-submission failures retain the earlier intention.
            let resume_run = if unfinished_turn && quota.is_some() {
                latest.as_ref().map(|a| a.id)
            } else if turns_started == 0
                && previous.as_ref().is_some_and(|p| p.resume_run.is_some())
            {
                latest
                    .as_ref()
                    .map(|a| a.id)
                    .or_else(|| previous.as_ref().and_then(|p| p.resume_run))
            } else {
                None
            };
            let mut recovery = ConversationRecovery {
                reason: RecoveryReason::Failed,
                detail: result
                    .as_ref()
                    .err()
                    .map_or_else(|| "Waiting for quota capacity".into(), |e| format!("{e:#}")),
                window: quota.as_ref().map(|q| q.window.clone()),
                resets_ms: quota.as_ref().map(|q| q.resets_ms),
                retry_at_ms: None,
                retry_count,
                resume_run,
            };
            if !clean {
                recovery.reason = RecoveryReason::CleanupRequired;
            } else if uncertain {
                recovery.reason = RecoveryReason::DeliveryUncertain;
            } else if let Some(limit) = quota {
                recovery.reason = RecoveryReason::Quota;
                recovery.retry_at_ms = quota_retry_at(limit.resets_ms, now);
            } else if let Some(delay) = result
                .as_ref()
                .err()
                .and_then(|error| retry_delay(error, turns_started, retry_count))
            {
                recovery.reason = RecoveryReason::TemporaryError;
                recovery.retry_at_ms = Some(now.saturating_add(delay));
                retry_count += 1;
                recovery.retry_count = retry_count;
            }
            self.store.save_conversation_recovery(id, Some(&recovery))?;
            let Some(deadline) = recovery.retry_at_ms else {
                return result.and_then(|()| Err(anyhow::anyhow!(recovery.detail)));
            };
            self.wait(deadline)?;
            if self.stop.load(Ordering::Acquire) {
                recovery.retry_at_ms = None;
                self.store.save_conversation_recovery(id, Some(&recovery))?;
                return Ok(());
            }
        }
    }

    fn wait(&self, deadline: i64) -> Result<()> {
        let mut state = self
            .state
            .lock()
            .expect("Conversation state must not be used after a panicking update");
        state.waiting = true;
        state.approval = None;
        self.signal.notify(ChangeKind::Overview);
        while !self.stop.load(Ordering::Acquire) {
            let remaining = deadline.saturating_sub(crate::store::now()?);
            if remaining <= 0 {
                break;
            }
            // Re-evaluate the wall clock after sleep/suspend without polling the CLI.
            (state, _) = self
                .wake
                .wait_timeout(state, Duration::from_millis(remaining.min(30_000) as u64))
                .expect("Conversation state must not be used after a panicking update");
        }
        Ok(())
    }
}

fn quota_retry_at(resets_ms: i64, now: i64) -> Option<i64> {
    // A known reset may pass while the previous process is being cleaned up.
    (resets_ms > 0).then(|| {
        resets_ms
            .saturating_add(RESET_MARGIN_MS)
            .max(now.saturating_add(MIN_QUOTA_RETRY_MS))
    })
}

fn transient(error: &anyhow::Error) -> bool {
    let io_kind = error
        .downcast_ref::<std::io::Error>()
        .map(std::io::Error::kind)
        .or_else(|| {
            error
                .downcast_ref::<crate::providers::CompatibilityError>()
                .and_then(|error| error.io_kind)
        });
    if let Some(kind) = io_kind {
        return matches!(
            kind,
            std::io::ErrorKind::Interrupted
                | std::io::ErrorKind::WouldBlock
                | std::io::ErrorKind::TimedOut
                | std::io::ErrorKind::ConnectionReset
                | std::io::ErrorKind::ConnectionAborted
        );
    }
    error.downcast_ref::<rusqlite::Error>().is_some_and(|e| matches!(e, rusqlite::Error::SqliteFailure(code, _) if matches!(code.code, rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked)))
}

fn retry_delay(error: &anyhow::Error, turns_started: u64, retries: u32) -> Option<i64> {
    (turns_started == 0 && retries < MAX_TRANSIENT_RETRIES && transient(error))
        .then(|| 1_000_i64 << retries)
}

#[cfg(test)]
mod tests {
    use super::{quota_retry_at, retry_delay};

    #[test]
    fn quota_timer_uses_known_resets_and_handles_cleanup_crossing_the_reset() {
        assert_eq!(quota_retry_at(0, 100_000), None);
        assert_eq!(quota_retry_at(-1, 100_000), None);
        assert_eq!(quota_retry_at(200_000, 100_000), Some(205_000));
        assert_eq!(quota_retry_at(99_000, 100_000), Some(130_000));
    }

    #[test]
    fn temporary_retry_is_bounded_and_never_replays_a_submitted_turn() {
        let timeout = anyhow::Error::new(std::io::Error::from(std::io::ErrorKind::TimedOut))
            .context("Transport failed");
        assert_eq!(retry_delay(&timeout, 0, 0), Some(1_000));
        assert_eq!(retry_delay(&timeout, 0, 1), Some(2_000));
        assert_eq!(retry_delay(&timeout, 0, 2), Some(4_000));
        assert_eq!(retry_delay(&timeout, 0, 3), None);
        assert_eq!(retry_delay(&timeout, 1, 0), None);
        assert_eq!(
            retry_delay(&anyhow::anyhow!("timeout: retry this request"), 0, 0),
            None
        );
        let denied = anyhow::Error::new(std::io::Error::from(std::io::ErrorKind::PermissionDenied));
        assert_eq!(retry_delay(&denied, 0, 0), None);
        let busy = anyhow::Error::new(rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_BUSY),
            None,
        ));
        assert_eq!(retry_delay(&busy, 0, 0), Some(1_000));
        assert_eq!(retry_delay(&busy, 1, 0), None);
    }
}
