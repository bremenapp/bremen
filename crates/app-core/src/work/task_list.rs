use super::work_store::{read, revision, text};
use super::{Job, WorkTask};
use crate::store::{decode, encode};
use crate::Store;
use anyhow::{ensure, Result};
use rusqlite::{params, Connection, TransactionBehavior};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// IDs and ordering come from the editor. Completion is an explicit input,
/// never inferred from a linked job's execution or the item's wording.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskListItem {
    pub id: String,
    pub text: String,
    pub job_ids: Vec<i64>,
    pub done: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskList {
    pub task_id: i64,
    pub revision: i64,
    pub items: Vec<TaskListItem>,
}

impl Store {
    pub fn work_task_list(&self, task: i64, version: Option<i64>) -> Result<TaskList> {
        decode(self.db.query_row("SELECT data FROM work_task_lists WHERE task_id=?1 AND (?2 IS NULL OR revision=?2) ORDER BY revision DESC LIMIT 1", params![task, version], |r| r.get(0))?)
    }

    pub fn update_work_task_list(
        &mut self,
        task: i64,
        expected: i64,
        items: Vec<TaskListItem>,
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
        let mut ids = BTreeSet::new();
        for item in &items {
            text(&item.id, "an item ID")?;
            text(&item.text, "an item description")?;
            ensure!(ids.insert(&item.id), "Each item ID must appear only once");
            let mut jobs = BTreeSet::new();
            for id in &item.job_ids {
                ensure!(jobs.insert(*id), "A job may appear only once in an item");
                let job: Job = read(&tx, "work_jobs", *id)?;
                ensure!(
                    job.task_id == task,
                    "The linked job belongs to another task"
                );
            }
        }
        let list = TaskList {
            task_id: task,
            revision: current + 1,
            items,
        };
        tx.execute(
            "INSERT INTO work_task_lists(task_id,revision,data) VALUES(?1,?2,?3)",
            params![task, list.revision, encode(&list)?],
        )?;
        tx.commit()?;
        Ok(list)
    }
}

// Keep old text as one item, without interpreting Markdown or inventing job
// links/completion. Convert every saved revision so history remains readable.
pub(super) fn migrate(db: &Connection) -> Result<()> {
    if !db.query_row(
        "SELECT EXISTS(SELECT 1 FROM work_task_lists WHERE json_type(data,'$.body')='text')",
        [],
        |row| row.get::<_, bool>(0),
    )? {
        return Ok(());
    }
    let tx = rusqlite::Transaction::new_unchecked(db, TransactionBehavior::Immediate)?;
    let rows: Vec<(i64, i64, String)> = {
        let mut query = tx.prepare("SELECT task_id,revision,json_extract(data,'$.body') FROM work_task_lists WHERE json_type(data,'$.body')='text'")?;
        let rows = query.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    for (task_id, revision, body) in rows {
        let items = if body.is_empty() {
            Vec::new()
        } else {
            vec![TaskListItem {
                id: "legacy".into(),
                text: body,
                job_ids: Vec::new(),
                done: false,
            }]
        };
        let list = TaskList {
            task_id,
            revision,
            items,
        };
        tx.execute(
            "UPDATE work_task_lists SET data=?3 WHERE task_id=?1 AND revision=?2",
            params![task_id, revision, encode(&list)?],
        )?;
    }
    tx.commit()?;
    Ok(())
}
