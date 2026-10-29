use super::work_store::{list, read, save, text};
use super::{SourceVersion, WorkTask};
use crate::Store;
use anyhow::{ensure, Result};
use rusqlite::{params, TransactionBehavior};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum DecisionChange {
    Add {
        text: String,
    },
    Amend {
        decision_id: i64,
        text: String,
    },
    Cancel {
        decision_id: i64,
        reason: Option<String>,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Decision {
    pub id: i64,
    pub address: String,
    pub task_id: i64,
    pub seq: i64,
    /// A correction or cancellation appends a record; the target stays immutable.
    pub change: DecisionChange,
    pub source: Option<SourceVersion>,
}

impl Store {
    /// The desktop user is the author. This is not a model-authenticated tool.
    pub fn append_work_decision(
        &mut self,
        task: i64,
        change: DecisionChange,
        source: Option<SourceVersion>,
    ) -> Result<Decision> {
        let target = match &change {
            DecisionChange::Add { text: value } => {
                text(value, "the decision")?;
                None
            }
            DecisionChange::Amend {
                decision_id,
                text: value,
            } => {
                text(value, "the corrected decision")?;
                Some(*decision_id)
            }
            DecisionChange::Cancel {
                decision_id,
                reason,
            } => {
                if let Some(reason) = reason {
                    text(reason, "a cancellation reason")?;
                }
                Some(*decision_id)
            }
        };
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let _: WorkTask = read(&tx, "work_tasks", task)?;
        if let Some(reference) = source {
            let source = super::source::load(&tx, reference.id, Some(reference.revision))?;
            ensure!(
                source.task_id == task,
                "The decision source belongs to another task"
            );
        }
        if let Some(id) = target {
            let prior: Decision = read(&tx, "work_decisions", id)?;
            ensure!(
                prior.task_id == task,
                "The decision belongs to another task"
            );
            ensure!(
                !matches!(prior.change, DecisionChange::Cancel { .. }),
                "The decision is already canceled"
            );
            let replaced: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM work_decisions WHERE target_id=?1)",
                [id],
                |r| r.get(0),
            )?;
            ensure!(
                !replaced,
                "The decision changed. Reload before correcting it."
            );
        }
        let seq: i64 = tx.query_row(
            "SELECT COALESCE(MAX(seq),0)+1 FROM work_decisions WHERE task_id=?1",
            [task],
            |r| r.get(0),
        )?;
        tx.execute("INSERT INTO work_decisions(task_id,seq,target_id,source_id,source_revision,data) VALUES(?1,?2,?3,?4,?5,'{}')", params![task, seq, target, source.map(|s| s.id), source.map(|s| s.revision)])?;
        let id = tx.last_insert_rowid();
        let decision = Decision {
            id,
            address: format!("bremen://decisions/{id}"),
            task_id: task,
            seq,
            change,
            source,
        };
        save(&tx, "work_decisions", id, &decision)?;
        tx.commit()?;
        Ok(decision)
    }

    pub fn work_decision(&self, id: i64) -> Result<Decision> {
        read(&self.db, "work_decisions", id)
    }

    pub fn work_decisions(&self, task: i64) -> Result<Vec<Decision>> {
        self.work_task(task)?;
        list(&self.db, "work_decisions", task)
    }
}
