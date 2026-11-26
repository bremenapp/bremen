//! Why a task's Lead stopped: signed out, disconnected, an unresponsive CLI or
//! other. It decides whether a connection retry may follow.
use crate::Store;
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

/// Machine evidence only; provider prose is never used to classify a failure.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LeadStopReason {
    SignedOut,
    Disconnected,
    /// The local CLI never answered a session-start request, before any model
    /// request. The network is not involved.
    Unresponsive,
    Other,
}
impl std::fmt::Display for LeadStopReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::SignedOut => "The subscription login has ended",
            Self::Disconnected => "The provider connection was lost",
            Self::Unresponsive => "The provider CLI stopped responding",
            Self::Other => "Execution stopped",
        })
    }
}
impl std::error::Error for LeadStopReason {}
impl LeadStopReason {
    /// A stop that a fresh process may get past, so the connection retry
    /// waits it out.
    pub(crate) fn waits_for_retry(self) -> bool {
        matches!(self, Self::Disconnected | Self::Unresponsive)
    }
    /// The worker status while the connection retry waits this stop out.
    pub(crate) fn retry_status(self) -> &'static str {
        match self {
            Self::Unresponsive => "The CLI stopped responding. Waiting to start it again.",
            _ => "Connection lost. Waiting for the same account to reconnect.",
        }
    }
    /// The worker status once the connection retry gave up on a CLI that
    /// kept failing while its account answered.
    pub(crate) fn gave_up_status(self) -> &'static str {
        match self {
            Self::Unresponsive => "The CLI kept failing to respond, so Bremen stopped retrying.",
            _ => "The CLI kept exiting before finishing a turn, so Bremen stopped retrying.",
        }
    }
    pub(crate) fn retryable_error(error: &anyhow::Error) -> bool {
        error.is::<crate::providers::ConnectionLost>()
            || error
                .downcast_ref::<Self>()
                .is_some_and(|r| r.waits_for_retry())
            || error
                .downcast_ref::<crate::providers::CompatibilityError>()
                .is_some_and(|e| e.retryable)
    }
    pub(crate) fn from_error(error: &anyhow::Error) -> Self {
        use crate::providers::compatibility::FailureCause;
        match FailureCause::of(error) {
            FailureCause::SignedOut => Self::SignedOut,
            FailureCause::Disconnected => Self::Disconnected,
            FailureCause::Unresponsive => Self::Unresponsive,
            FailureCause::Refused(_) | FailureCause::NotStarted | FailureCause::Unverified => {
                Self::Other
            }
        }
    }
}
pub(crate) fn install(db: &Connection) -> Result<()> {
    db.execute_batch("CREATE TABLE IF NOT EXISTS task_stop_reasons(task_id INTEGER PRIMARY KEY REFERENCES tasks(id) ON DELETE CASCADE,data TEXT NOT NULL);")?;
    let exists: bool = db.query_row("SELECT EXISTS(SELECT 1 FROM pragma_table_info('task_stop_reasons') WHERE name='retryable')",[],|r|r.get(0))?;
    if !exists {
        db.execute_batch(
            "ALTER TABLE task_stop_reasons ADD COLUMN retryable INTEGER NOT NULL DEFAULT 0;",
        )?;
    }
    Ok(())
}
impl Store {
    pub fn lead_stop_reason(&self, id: i64) -> Result<Option<LeadStopReason>> {
        let data = self
            .db
            .query_row(
                "SELECT data FROM task_stop_reasons WHERE task_id=?1",
                [id],
                |r| r.get::<_, String>(0),
            )
            .optional()?;
        data.map(crate::store::decode).transpose()
    }
    pub(crate) fn record_lead_error(&self, id: i64, error: &anyhow::Error) -> Result<()> {
        self.db.execute("INSERT INTO task_stop_reasons(task_id,data,retryable) VALUES(?1,?2,?3) ON CONFLICT(task_id) DO UPDATE SET data=excluded.data,retryable=excluded.retryable",rusqlite::params![id,crate::store::encode(&LeadStopReason::from_error(error))?, LeadStopReason::retryable_error(error)])?;
        Ok(())
    }
    pub(crate) fn can_retry_connection(&self, id: i64) -> Result<bool> {
        Ok(self
            .db
            .query_row(
                "SELECT retryable FROM task_stop_reasons WHERE task_id=?1",
                [id],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or(false)
            && self
                .lead_stop_reason(id)?
                .is_some_and(LeadStopReason::waits_for_retry))
    }
    /// The model the task's latest Lead ran on, and when it ended.
    fn last_lead(&self, task: i64) -> Result<Option<crate::Attempt>> {
        let raw: Option<String> = self
            .db
            .query_row(
                "SELECT data FROM attempts WHERE task_id=?1 AND json_extract(data,'$.parent_attempt') IS NULL ORDER BY id DESC LIMIT 1",
                [task],
                |r| r.get(0),
            )
            .optional()?;
        raw.map(crate::store::decode).transpose()
    }
    /// Whether a signed-out Lead's sign-out still holds, and the account the
    /// Lead ran on when one did. It lifts once that account passed a
    /// connection check after the Lead stopped, so the task can go on from
    /// wherever the user reconnected. A sign-out before any Lead ran holds
    /// with no account.
    pub(crate) fn sign_out(&self, task: i64) -> Result<(bool, Option<String>)> {
        if self.lead_stop_reason(task)? != Some(LeadStopReason::SignedOut) {
            return Ok((false, None));
        }
        let Some(lead) = self.last_lead(task)? else {
            return Ok((true, None));
        };
        let model = &lead.assignment.model;
        let stopped_ns =
            u128::try_from(lead.ended_ms.unwrap_or(lead.started_ms)).unwrap_or(0) * 1_000_000;
        let connections = self.connections.read().map_err(|_| {
            anyhow::anyhow!("Connection evidence is unavailable after a failed update")
        })?;
        let signed_in_again = connections.clients.iter().any(|client| {
            client.provider.identity().0 == model.provider
                && client.account.as_deref() == Some(model.account.as_str())
                && client.compatibility.is_some()
                && client.connection_error.is_none()
                && client.connection_checked_at_ns > stopped_ns
        });
        Ok(if signed_in_again {
            (false, None)
        } else {
            (true, Some(model.account.clone()))
        })
    }
    /// A run's CLI reported its sign-in ended. A Lead stops the task on the
    /// signed-out row. A role's card and its report to the Lead say how to
    /// sign in again, so the Lead can tell the user instead of retrying.
    pub(crate) fn record_sign_out(
        &mut self,
        attempt_id: i64,
        provider: crate::providers::Provider,
    ) -> Result<()> {
        let attempt = self.attempt(attempt_id)?;
        if attempt.parent_attempt.is_none() {
            return self.record_lead_error(attempt.task_id, &LeadStopReason::SignedOut.into());
        }
        let text = provider.signed_out();
        crate::store::audit(
            &self.db,
            attempt.task_id,
            Some(attempt_id),
            "role_signed_out",
            &serde_json::json!({ "text": text }),
        )?;
        let mut entry = crate::timeline::entry(crate::timeline::TimelineKind::Error, text);
        entry.payload = Some(crate::timeline::TimelinePayload::Problem {
            cause: crate::timeline::ProblemCause::SignedOut,
        });
        entry.source = Some(crate::timeline::source(&self.db, attempt_id)?);
        self.observe_timeline(attempt.task_id, entry)
    }
    /// What a role's report says when its CLI signed out during the run.
    pub(crate) fn role_sign_out(&self, attempt_id: i64) -> Result<Option<String>> {
        Ok(self
            .db
            .query_row(
                "SELECT json_extract(data,'$.text') FROM events WHERE attempt_id=?1 AND kind='role_signed_out' ORDER BY id DESC LIMIT 1",
                [attempt_id],
                |r| r.get(0),
            )
            .optional()?)
    }
    pub(crate) fn clear_lead_error(&self, id: i64) -> Result<()> {
        self.db
            .execute("DELETE FROM task_stop_reasons WHERE task_id=?1", [id])?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn classification_uses_machine_errors_and_survives_sanitization() {
        let check = crate::providers::compatibility::Check::new(
            crate::providers::Provider::Codex,
            crate::test_support::Provider::Codex.fixture_version(),
        );
        for (error, expected) in [
            (
                anyhow::Error::new(LeadStopReason::SignedOut),
                LeadStopReason::SignedOut,
            ),
            (
                std::io::Error::from(std::io::ErrorKind::ConnectionReset).into(),
                LeadStopReason::Disconnected,
            ),
            (
                anyhow::anyhow!("signed out; connection reset"),
                LeadStopReason::Other,
            ),
            (
                crate::provider_io::session_start(crate::provider_io::timeout("no answer")),
                LeadStopReason::Unresponsive,
            ),
        ] {
            let sanitized = check
                .require::<()>("account identity", Err(error))
                .unwrap_err();
            assert_eq!(LeadStopReason::from_error(&sanitized), expected);
        }
    }

    #[test]
    fn only_an_unanswered_session_start_is_an_unresponsive_cli() {
        let stalled = crate::provider_io::session_start(crate::provider_io::timeout("no answer"));
        assert_eq!(
            LeadStopReason::from_error(&stalled),
            LeadStopReason::Unresponsive
        );
        assert!(LeadStopReason::retryable_error(&stalled));
        // A timeout outside a session start, or a closed pipe during one, stays a lost connection.
        let closed = crate::provider_io::session_start(
            anyhow::Error::new(std::io::Error::from(std::io::ErrorKind::UnexpectedEof))
                .context(crate::providers::ConnectionLost("closed")),
        );
        for error in [crate::provider_io::timeout("no answer"), closed] {
            assert_eq!(
                LeadStopReason::from_error(&error),
                LeadStopReason::Disconnected
            );
        }
        // Other failures of a session-start request keep their own cause.
        assert_eq!(
            LeadStopReason::from_error(&crate::provider_io::session_start(anyhow::anyhow!(
                "invalid response"
            ))),
            LeadStopReason::Other
        );
    }
}
