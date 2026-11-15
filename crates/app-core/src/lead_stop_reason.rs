//! Why a task's Lead stopped: signed out, disconnected or other. The reason comes
//! from structured errors only, never from CLI or provider prose, and decides
//! whether a connection retry may follow.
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
    Other,
}
impl std::fmt::Display for LeadStopReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::SignedOut => "The subscription login has ended",
            Self::Disconnected => "The provider connection was lost",
            Self::Other => "Execution stopped",
        })
    }
}
impl std::error::Error for LeadStopReason {}
impl LeadStopReason {
    pub(crate) fn retryable_error(error: &anyhow::Error) -> bool {
        error.is::<crate::providers::ConnectionLost>()
            || error.downcast_ref::<Self>() == Some(&Self::Disconnected)
            || error
                .downcast_ref::<crate::providers::CompatibilityError>()
                .is_some_and(|e| e.retryable)
    }
    pub(crate) fn from_error(error: &anyhow::Error) -> Self {
        if let Some(reason) = error.downcast_ref::<Self>() {
            return *reason;
        }
        if let Some(reason) = error
            .downcast_ref::<crate::providers::CompatibilityError>()
            .and_then(|e| e.stop_reason)
        {
            return reason;
        }
        let kind = error
            .downcast_ref::<std::io::Error>()
            .map(std::io::Error::kind)
            .or_else(|| {
                error
                    .downcast_ref::<crate::providers::CompatibilityError>()
                    .and_then(|e| e.io_kind)
            });
        match kind {
            Some(
                std::io::ErrorKind::ConnectionRefused
                | std::io::ErrorKind::ConnectionReset
                | std::io::ErrorKind::ConnectionAborted
                | std::io::ErrorKind::NotConnected
                | std::io::ErrorKind::BrokenPipe
                | std::io::ErrorKind::UnexpectedEof
                | std::io::ErrorKind::TimedOut
                | std::io::ErrorKind::NetworkDown
                | std::io::ErrorKind::NetworkUnreachable
                | std::io::ErrorKind::HostUnreachable,
            ) => Self::Disconnected,
            _ => Self::Other,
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
            && self.lead_stop_reason(id)? == Some(LeadStopReason::Disconnected))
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
            "0.166.0",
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
        ] {
            let sanitized = check
                .require::<()>("account identity", Err(error))
                .unwrap_err();
            assert_eq!(LeadStopReason::from_error(&sanitized), expected);
        }
    }
}
