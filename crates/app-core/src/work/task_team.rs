use super::team::{snapshot, TeamVersion};
use super::work_store::{read, revision, save};
use super::{Team, WorkTask};
use crate::store::{decode, encode};
use crate::Store;
use anyhow::Result;
use rusqlite::{params, Connection, TransactionBehavior};
use serde::{Deserialize, Serialize};

/// A task's applied team version, independent of the saved team's revision.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskTeam {
    pub task_id: i64,
    pub revision: i64,
    pub team: Team,
}

pub(super) fn append(db: &Connection, task: &WorkTask) -> Result<()> {
    let value = TaskTeam {
        task_id: task.id,
        revision: task.team_revision,
        team: task.team.clone(),
    };
    db.execute(
        "INSERT INTO work_task_teams(task_id,revision,data) VALUES(?1,?2,?3)",
        params![task.id, task.team_revision, encode(&value)?],
    )?;
    Ok(())
}

impl Store {
    /// Explicitly applies a saved team version. Existing jobs and conversations
    /// retain their own settings; this only changes the source for new jobs.
    pub fn update_work_task_team(
        &mut self,
        id: i64,
        expected: i64,
        team: TeamVersion,
    ) -> Result<WorkTask> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut task: WorkTask = read(&tx, "work_tasks", id)?;
        revision(task.revision, expected)?;
        task.team = snapshot(&tx, team)?;
        task.team_revision += 1;
        task.revision += 1;
        append(&tx, &task)?;
        save(&tx, "work_tasks", id, &task)?;
        tx.commit()?;
        Ok(task)
    }

    pub fn work_task_team(&self, task: i64, version: Option<i64>) -> Result<TaskTeam> {
        decode(self.db.query_row(
            "SELECT data FROM work_task_teams WHERE task_id=?1 AND (?2 IS NULL OR revision=?2) ORDER BY revision DESC LIMIT 1",
            params![task, version], |r| r.get(0),
        )?)
    }
}
