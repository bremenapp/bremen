//! Stopping one delegated role call from the screen. The call ends as cancelled.
//! A whole-task cancel overrides this and stops the Lead too.
use crate::{store, Outcome, Store, TaskState};
use anyhow::{ensure, Result};
use rusqlite::{params, Connection, TransactionBehavior};

#[derive(Clone, Debug, serde::Serialize)]
pub struct RunningRole {
    pub attempt_id: i64,
    pub role: Option<crate::RoleIdentity>,
    pub started_ms: i64,
}

/// A work call waiting for the running writer, in call order.
#[derive(Clone, Debug, serde::Serialize)]
pub struct QueuedRole {
    pub role: Option<crate::RoleIdentity>,
    /// The Lead's instructions for the call.
    pub instructions: String,
}

pub(crate) fn install(db: &Connection) -> Result<()> {
    db.execute_batch("CREATE TABLE IF NOT EXISTS role_stop_requests(attempt_id INTEGER PRIMARY KEY REFERENCES attempts(id) ON DELETE CASCADE,task_id INTEGER NOT NULL REFERENCES tasks(id) ON DELETE CASCADE);")?;
    Ok(())
}
/// Whether the user stopped this role call alone. A whole-task cancel removes
/// the request, so the call then stops with the task. A primary-key lookup.
pub(crate) fn requested(db: &Connection, attempt_id: i64) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM role_stop_requests WHERE attempt_id=?1)",
        [attempt_id],
        |r| r.get(0),
    )?)
}

impl Store {
    /// Role calls running under the task's lease, oldest first.
    pub fn running_roles(&self, task_id: i64) -> Result<Vec<RunningRole>> {
        store::holders(&self.db, task_id)?
            .into_iter()
            .filter(store::running_role)
            .map(|a| {
                Ok(RunningRole {
                    attempt_id: a.id,
                    role: self.task_role_identity(task_id, &a.assignment.role)?,
                    started_ms: a.started_ms,
                })
            })
            .collect()
    }
    /// Role calls asked to stop that have not ended yet, by attempt id.
    pub fn stopping_roles(&self, task_id: i64) -> Result<Vec<i64>> {
        Ok(store::holders(&self.db, task_id)?
            .into_iter()
            .filter(|a| {
                a.parent_attempt.is_some() && a.ended_ms.is_none() && a.stop_requested.is_some()
            })
            .map(|a| a.id)
            .collect())
    }
    pub(crate) fn queued_roles(
        &self,
        task_id: i64,
        queued: &[crate::orchestration::QueuedCall],
    ) -> Result<Vec<QueuedRole>> {
        queued
            .iter()
            .map(|queued| {
                Ok(QueuedRole {
                    role: self.task_role_identity(task_id, &queued.request.role)?,
                    instructions: queued.request.instructions.clone(),
                })
            })
            .collect()
    }
    /// Whether the user stopped this role call alone, asked by a running
    /// execution on every poll.
    pub(crate) fn role_stop_requested(&self, attempt_id: i64) -> Result<bool> {
        requested(&self.db, attempt_id)
    }
    /// Stop one running role call. The others and the Lead keep working.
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
