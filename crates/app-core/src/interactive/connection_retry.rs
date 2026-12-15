//! Waiting out a lost connection in the same worker. After confirmed transport
//! loss it reads official account metadata again with backoff, then resumes
//! through normal admission on the same account and model. It continues only when
//! input delivery is certain and nothing else holds the task; Stop, quit or a
//! signed-out account ends the wait. A restart never restores this worker.
//! When the account answers but the CLI has failed again after every resume
//! since the Lead last completed a turn, it stops instead on a saved
//! `kept_exiting` or `kept_not_responding` reason, with a problem in the
//! thread, so a crashing CLI does not spend a turn of usage forever.
use super::{flow, Arc, Context, Path, Result, RuntimeSettings, Shared, Store, TaskState};
use crate::LeadStopReason;
use std::time::Duration;

/// Product decision: three automatic resumes in a row without a completed Lead
/// turn, then the task stops for Try again. A failed metadata read is not a
/// resume, so an outage never reaches the cap. The count lives in the worker,
/// so Try again or a message to the stopped task, which start a new worker,
/// count from zero. A restart never resumes automatically, so the count need
/// not be saved.
const MAX_RESUMES: u32 = 3;

/// What the worker does after `wait`.
pub(super) enum Retry {
    /// Run again from this workflow revision.
    Resume(i64),
    Stop,
    /// The CLI kept failing while the account answered; the saved stop reason
    /// and text say so.
    GaveUp,
}

/// The first wait before account metadata is read again. Each failed read
/// doubles the wait, up to `MAX_RETRY_DELAY`.
pub(super) const FIRST_RETRY_DELAY: Duration =
    crate::provider_io::test_scaled(Duration::from_secs(1));
const MAX_RETRY_DELAY: Duration = crate::provider_io::test_scaled(Duration::from_secs(30));

// A session-start timeout has already waited for the local CLI. Probe the
// account immediately once, then retain the normal backoff on any failure.
fn initial_pause(reason: LeadStopReason, resumes: u32, delay: Duration) -> Duration {
    if reason == LeadStopReason::Unresponsive && resumes == 0 && delay == FIRST_RETRY_DELAY {
        Duration::ZERO
    } else {
        delay
    }
}

fn next_delay(delay: Duration) -> Duration {
    (delay * 2).min(MAX_RETRY_DELAY)
}

struct RetryState(Arc<Shared>);
impl Drop for RetryState {
    fn drop(&mut self) {
        let mut state = self.0.lock();
        state.retrying_connection = false;
        state.connection_retry_at_ms = None;
        state.changed();
        self.0.ready.notify_all();
    }
}
fn cancelled(shared: &Shared) -> bool {
    let state = shared.lock();
    state.closed || state.cancelling
}
/// A sending receipt is uncertain delivery. A lease or workspace conflict
/// requires explicit recovery rather than automatic work.
fn eligible(store: &Store, task_id: i64) -> Result<bool> {
    if !store.can_retry_connection(task_id)? || store.task_archived(task_id)? {
        return Ok(false);
    }
    crate::trash::ensure_active(&store.db, task_id)?;
    let task = store.task(task_id)?;
    if !matches!(task.state, TaskState::Ready | TaskState::Waiting) {
        return Ok(false);
    }
    if super::recovery::owner(store, task_id)?.is_some() || store.limit_question(task_id)?.is_some()
    {
        return Ok(false);
    }
    let flow = store
        .workflow(task_id)?
        .context("The execution record is missing")?;
    if flow.active.is_some()
        || flow.workspace_conflict.is_some()
        || !matches!(flow.action, flow::Action::Model { .. })
    {
        return Ok(false);
    }
    // A cancelled message is never sent again, so its unknown delivery does
    // not make a resumed session uncertain.
    let uncertain:bool=store.db.query_row("SELECT json_extract(initial_delivery,'$.state') IS NULL OR EXISTS(SELECT 1 FROM user_messages WHERE task_id=?1 AND delivery='sending' AND status!='cancelled') FROM tasks WHERE id=?1",[task_id],|r|r.get(0))?;
    Ok(!uncertain)
}

pub(super) fn wait(
    path: &Path,
    task_id: i64,
    config: &Arc<RuntimeSettings>,
    shared: Arc<Shared>,
    retry_delay: &mut Duration,
    resumes: &mut u32,
) -> Result<Retry> {
    let mut store = Store::open(path)?;
    if !eligible(&store, task_id)? {
        *retry_delay = FIRST_RETRY_DELAY;
        return Ok(Retry::Stop);
    }
    store.connections = config.connections.clone();
    store.metadata_policy = config.metadata_policy.clone();
    store.live_policy = Some(config.policy.clone());
    let retry_state = RetryState(shared.clone());
    let mut delay = *retry_delay;
    let mut reason = store
        .lead_stop_reason(task_id)?
        .unwrap_or(LeadStopReason::Disconnected);
    let mut pause = initial_pause(reason, *resumes, delay);
    *retry_delay = next_delay(*retry_delay);
    loop {
        {
            let mut state = shared.lock();
            if state.closed || state.cancelling {
                return Ok(Retry::Stop);
            }
            state.retrying_connection = true;
            state.connection_retry_at_ms =
                Some(crate::store::now()?.saturating_add(pause.as_millis() as i64));
            state.status = Some(reason.retry_status().into());
            state.changed();
            let _state = shared
                .ready
                .wait_timeout_while(state, pause, |state| !state.closed && !state.cancelling)
                .expect("Runtime state must not be poisoned")
                .0;
        }
        if cancelled(&shared) || !eligible(&store, task_id)? {
            return Ok(Retry::Stop);
        }
        let saved = store
            .workflow(task_id)?
            .context("The execution record is missing")?;
        let model = match &saved.action {
            flow::Action::Model { request } => &request.model,
            _ => return Ok(Retry::Stop),
        };
        let client = config
            .connections
            .read()
            .expect("Connection settings must not be poisoned")
            .clients
            .iter()
            .find(|client| client.matches(model))
            .cloned()
            .context("The selected account is no longer connected")?;
        let workspace = path
            .parent()
            .context("Missing app data folder")?
            .join("discovery");
        std::fs::create_dir_all(&workspace)?;
        // Official account/usage metadata, without starting a model turn. The
        // following execution still performs its normal model/account admission.
        match client.probe_connection(&mut store, &workspace) {
            Ok(()) => {
                if cancelled(&shared) || !eligible(&store, task_id)? {
                    return Ok(Retry::Stop);
                }
                if *resumes >= MAX_RESUMES {
                    // The account answers, so the CLI, not the network, keeps
                    // failing. A give-up is not retried automatically.
                    store.record_give_up(task_id, reason)?;
                    return Ok(Retry::GaveUp);
                }
                *resumes += 1;
                let revision = store
                    .workflow(task_id)?
                    .context("The execution record is missing")?
                    .revision;
                drop(retry_state);
                return Ok(Retry::Resume(revision));
            }
            Err(error) => {
                store.record_retry_error(task_id, &error)?;
                reason = LeadStopReason::from_error(&error);
                if !LeadStopReason::retryable_error(&error) || !reason.waits_for_retry() {
                    return Ok(Retry::Stop);
                }
            }
        }
        delay = next_delay(delay);
        pause = delay;
        *retry_delay = delay;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_the_first_stalled_start_skips_the_initial_pause() {
        let first = FIRST_RETRY_DELAY;
        let stalled = LeadStopReason::Unresponsive;
        assert_eq!(initial_pause(stalled, 0, first), Duration::ZERO);
        assert_eq!(initial_pause(stalled, 1, first), first);
        assert_eq!(
            initial_pause(stalled, 0, next_delay(first)),
            next_delay(first)
        );
        assert_eq!(initial_pause(LeadStopReason::Disconnected, 0, first), first);
    }

    #[test]
    fn automatic_retry_requires_transport_evidence_and_known_input_delivery() -> Result<()> {
        let (_root, mut view, _) = super::super::tests::fixture()?;
        let id = view.task_id;
        view.store
            .record_lead_error(id, &crate::provider_io::timeout("provider RPC timed out"))?;
        assert!(!eligible(&view.store, id)?); // No receipt in the historical fixture.
        view.store.db.execute(
            "UPDATE tasks SET initial_delivery='{\"state\":\"pending\"}' WHERE id=?1",
            [id],
        )?;
        let mut flow = view.store.workflow(id)?.unwrap();
        flow.action = flow::Action::Model {
            request: flow.source.clone(),
        };
        view.store.save_workflow(&mut flow)?;
        assert!(eligible(&view.store, id)?);
        // A CLI that stalled while starting its session is retried the same way.
        view.store.record_lead_error(
            id,
            &crate::provider_io::session_start(crate::provider_io::timeout("no answer")),
        )?;
        assert!(eligible(&view.store, id)?);
        view.store
            .send_message(id, "followup", "Additional instructions")?;
        view.store.db.execute(
            "UPDATE user_messages SET delivery='sending' WHERE task_id=?1",
            [id],
        )?;
        assert!(!eligible(&view.store, id)?);
        // Stop cancels the message whose start failed; it is not sent again.
        view.store.db.execute(
            "UPDATE user_messages SET status='cancelled' WHERE task_id=?1",
            [id],
        )?;
        assert!(eligible(&view.store, id)?);
        view.store.db.execute(
            "UPDATE user_messages SET delivery='pending' WHERE task_id=?1",
            [id],
        )?;
        for error in [
            anyhow::anyhow!("connection reset"),
            anyhow::Error::new(LeadStopReason::SignedOut),
            std::io::Error::from(std::io::ErrorKind::TimedOut).into(),
        ] {
            view.store.record_lead_error(id, &error)?;
            assert!(!eligible(&view.store, id)?);
        }
        Ok(())
    }

    #[test]
    fn a_give_up_is_saved_with_the_failure_text_and_is_never_retried() -> Result<()> {
        let (_root, mut view, _) = super::super::tests::fixture()?;
        let id = view.task_id;
        let mut problems = Vec::new();
        for (failure, gave_up, title) in [
            (
                crate::provider_io::timeout("provider RPC timed out"),
                LeadStopReason::KeptExiting,
                "CLI keeps exiting",
            ),
            (
                crate::provider_io::session_start(crate::provider_io::timeout("no answer")),
                LeadStopReason::KeptNotResponding,
                "CLI still not responding",
            ),
        ] {
            let text = format!("{failure:#}");
            view.store.record_lead_error(id, &failure)?;
            assert!(view.store.can_retry_connection(id)?);
            let reason = view.store.lead_stop_reason(id)?.unwrap();
            // A failed account check while waiting keeps the Lead's own text.
            view.store
                .record_retry_error(id, &crate::provider_io::timeout("usage read"))?;
            view.store.record_give_up(id, reason)?;
            // A restart reads the same row; only the worker's status is lost.
            let reopened = Store::open(&view.store.path)?;
            // The thread keeps one problem per give-up, named for it.
            problems.push(title);
            let shown: Vec<_> = reopened
                .thread_open(id, 40)?
                .items
                .into_iter()
                .filter_map(|item| match item.value {
                    crate::thread::Item::Problem { title, .. } => title,
                    _ => None,
                })
                .collect();
            assert_eq!(shown, problems);
            assert_eq!(reopened.lead_stop_reason(id)?, Some(gave_up));
            assert_eq!(
                reopened.lead_stop(id)?.and_then(|stop| stop.detail),
                Some(text)
            );
            assert!(!reopened.can_retry_connection(id)?);
        }
        Ok(())
    }
}
