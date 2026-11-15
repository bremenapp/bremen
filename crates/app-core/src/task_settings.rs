//! A task's own execution settings, such as whether its CLI runs inherit the user's
//! extensions. Desktop creation pins them in the transaction that creates the task; a headless
//! task may pin them before its first run. Every later run of the task, a resume or a hand-off
//! to a team included, reads the same copy. A task without a copy keeps extensions inherited.
use crate::Store;
use anyhow::{ensure, Result};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};

/// Desktop execution preferences copied once when a task is created.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TaskSettings {
    pub inherit_cli_extensions: bool,
}

impl Default for TaskSettings {
    fn default() -> Self {
        Self {
            inherit_cli_extensions: true,
        }
    }
}

pub(crate) fn install(db: &Connection) -> Result<()> {
    db.execute_batch("CREATE TABLE IF NOT EXISTS task_settings(task_id INTEGER PRIMARY KEY REFERENCES tasks(id) ON DELETE CASCADE,data TEXT NOT NULL);")?;
    Ok(())
}

pub(crate) fn pin(db: &Connection, task_id: i64, settings: &TaskSettings) -> Result<()> {
    db.execute(
        "INSERT INTO task_settings(task_id,data) VALUES(?1,?2)",
        params![task_id, serde_json::to_string(settings)?],
    )?;
    Ok(())
}

impl Store {
    /// Missing snapshots belong to older or headless tasks and retain inheritance.
    pub fn task_settings(&self, task_id: i64) -> Result<TaskSettings> {
        self.task(task_id)?;
        let saved: Option<String> = self
            .db
            .query_row(
                "SELECT data FROM task_settings WHERE task_id=?1",
                [task_id],
                |row| row.get(0),
            )
            .optional()?;
        saved
            .map(|data| Ok(serde_json::from_str(&data)?))
            .unwrap_or_else(|| Ok(TaskSettings::default()))
    }

    /// Pin a headless task before its first execution; desktop creation pins in its transaction.
    /// A saved snapshot or a task that has already started cannot be changed.
    pub fn pin_task_settings(&mut self, task_id: i64, settings: &TaskSettings) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        crate::store::task(&tx, task_id)?;
        let started: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM attempts WHERE task_id=?1)",
            [task_id],
            |row| row.get(0),
        )?;
        ensure!(!started, "Task settings are fixed before execution starts");
        pin(&tx, task_id, settings)?;
        tx.commit()?;
        Ok(())
    }
}
