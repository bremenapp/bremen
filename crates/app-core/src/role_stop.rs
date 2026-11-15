//! Stopping one delegated role call from the screen. The call ends as cancelled;
//! after cleanup its lease returns to the Lead, which continues. A whole-task
//! cancel overrides this and stops the Lead too.
use crate::{store, Outcome, Store, TaskState};
use anyhow::{ensure, Result};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};

#[derive(Clone, Debug, serde::Serialize)]
pub struct RunningRole {
    pub attempt_id: i64,
    pub role: Option<crate::RoleIdentity>,
    pub started_ms: i64,
}

pub(crate) fn install(db: &Connection) -> Result<()> {
    db.execute_batch("CREATE TABLE IF NOT EXISTS role_stop_requests(attempt_id INTEGER PRIMARY KEY REFERENCES attempts(id) ON DELETE CASCADE,task_id INTEGER NOT NULL REFERENCES tasks(id) ON DELETE CASCADE);")?;
    Ok(())
}
impl Store {
    pub fn running_role(&self, task_id: i64) -> Result<Option<RunningRole>> {
        let id = self
            .db
            .query_row(
                "SELECT attempt_id FROM leases WHERE task_id=?1",
                [task_id],
                |r| r.get::<_, i64>(0),
            )
            .optional()?;
        let Some(id) = id else {
            return Ok(None);
        };
        let attempt = self.attempt(id)?;
        if attempt.parent_attempt.is_none()
            || attempt.ended_ms.is_some()
            || attempt.stop_requested.is_some()
        {
            return Ok(None);
        }
        Ok(Some(RunningRole {
            attempt_id: id,
            role: self.attempt_role_identity(id)?,
            started_ms: attempt.started_ms,
        }))
    }
    /// Stop the displayed delegated attempt. Its lead resumes after cleanup.
    pub fn stop_role(&mut self, task_id: i64, attempt_id: i64) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let task = store::task(&tx, task_id)?;
        let attempt = store::attempt(&tx, attempt_id)?;
        ensure!(
            task.state == TaskState::Running
                && attempt.task_id == task_id
                && attempt.parent_attempt.is_some()
                && attempt.ended_ms.is_none()
                && attempt.stop_requested.is_none(),
            "This role is no longer running"
        );
        store::owns_lease(&tx, &attempt)?;
        tx.execute(
            "INSERT INTO role_stop_requests(attempt_id,task_id) VALUES(?1,?2)",
            params![attempt_id, task_id],
        )?;
        store::stop_attempt(&tx, attempt_id, Outcome::Cancelled)?;
        tx.commit()?;
        Ok(())
    }
}
