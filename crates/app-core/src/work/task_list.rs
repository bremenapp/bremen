use super::work_store::{read, revision};
use super::WorkTask;
use crate::store::{decode, encode};
use crate::Store;
use anyhow::Result;
use rusqlite::{params, TransactionBehavior};
use serde::{Deserialize, Serialize};

/// Opaque editable text. Ordering, dependencies and instructions are never parsed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskList {
    pub task_id: i64,
    pub revision: i64,
    pub body: String,
}

impl Store {
    pub fn work_task_list(&self, task: i64, version: Option<i64>) -> Result<TaskList> {
        decode(self.db.query_row("SELECT data FROM work_task_lists WHERE task_id=?1 AND (?2 IS NULL OR revision=?2) ORDER BY revision DESC LIMIT 1", params![task, version], |r| r.get(0))?)
    }

    pub fn update_work_task_list(
        &mut self,
        task: i64,
        expected: i64,
        body: String,
    ) -> Result<TaskList> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let _: WorkTask = read(&tx, "work_tasks", task)?;
        let current: i64 = tx.query_row(
            "SELECT MAX(revision) FROM work_task_lists WHERE task_id=?1",
            [task],
            |r| r.get(0),
        )?;
        revision(current, expected)?;
        let list = TaskList {
            task_id: task,
            revision: current + 1,
            body,
        };
        tx.execute(
            "INSERT INTO work_task_lists(task_id,revision,data) VALUES(?1,?2,?3)",
            params![task, list.revision, encode(&list)?],
        )?;
        tx.commit()?;
        Ok(list)
    }
}
