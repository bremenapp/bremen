use super::team::{snapshot, TeamVersion};
use super::work_store::{read, revision, save, text};
use super::{Job, Team};
use crate::store::{decode, encode};
use crate::Store;
use anyhow::{ensure, Result};
use rusqlite::{params, Connection, TransactionBehavior};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskDetails {
    pub title: String,
    pub goal: String,
}

impl TaskDetails {
    fn validate(&self) -> Result<()> {
        text(&self.title, "a task title")?;
        text(&self.goal, "a task goal")
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WorkTask {
    pub id: i64,
    pub address: String,
    pub revision: i64,
    pub details: TaskDetails,
    pub workspace: PathBuf,
    #[serde(default)]
    pub team_revision: i64,
    /// A complete copy of the selected team revision, not a live team reference.
    pub team: Team,
}

pub(super) fn insert(
    db: &Connection,
    details: TaskDetails,
    workspace: PathBuf,
    team: Team,
) -> Result<WorkTask> {
    db.execute("INSERT INTO work_tasks(data) VALUES('{}')", [])?;
    let id = db.last_insert_rowid();
    let task = WorkTask {
        id,
        address: format!("bremen://tasks/{id}"),
        revision: 0,
        details,
        workspace,
        team_revision: 0,
        team,
    };
    save(db, "work_tasks", id, &task)?;
    super::task_team::append(db, &task)?;
    let list = super::TaskList {
        task_id: id,
        revision: 0,
        body: String::new(),
    };
    db.execute(
        "INSERT INTO work_task_lists(task_id,revision,data) VALUES(?1,0,?2)",
        params![id, encode(&list)?],
    )?;
    Ok(task)
}

impl Store {
    pub fn create_work_task(
        &mut self,
        details: TaskDetails,
        workspace: &Path,
        team: TeamVersion,
    ) -> Result<WorkTask> {
        details.validate()?;
        let workspace = self.conversation_workspace(workspace)?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        crate::trash::ensure_workspace_available(&tx, &workspace)?;
        let team = snapshot(&tx, team)?;
        let task = insert(&tx, details, workspace, team)?;
        tx.commit()?;
        Ok(task)
    }

    /// Atomically gives a standalone conversation a task and job. No messages,
    /// settings, execution owners or provider sessions are changed.
    pub fn promote_conversation(
        &mut self,
        conversation_id: i64,
        details: TaskDetails,
        team: TeamVersion,
        role_id: &str,
        purpose: &str,
    ) -> Result<(WorkTask, Job)> {
        details.validate()?;
        text(purpose, "a job purpose")?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let conversation =
            read::<crate::conversations::Conversation>(&tx, "conversations", conversation_id)?;
        let team = snapshot(&tx, team)?;
        let role = team.definition.role(role_id)?;
        let task = insert(&tx, details, conversation.workspace.clone(), team)?;
        let job = super::job::insert(&tx, task.id, conversation.id, role, purpose.to_owned())?;
        tx.commit()?;
        Ok((task, job))
    }

    pub fn work_task(&self, id: i64) -> Result<WorkTask> {
        read(&self.db, "work_tasks", id)
    }

    pub fn work_tasks(&self, before: Option<i64>, limit: usize) -> Result<Vec<WorkTask>> {
        ensure!(
            (1..=200).contains(&limit),
            "Request between 1 and 200 tasks"
        );
        let mut query = self.db.prepare(
            "SELECT data FROM work_tasks WHERE (?1 IS NULL OR id<?1) ORDER BY id DESC LIMIT ?2",
        )?;
        let rows = query.query_map(params![before, limit as i64], |r| r.get::<_, String>(0))?;
        rows.map(|r| decode(r?)).collect()
    }

    pub fn update_work_task(
        &mut self,
        id: i64,
        expected: i64,
        details: TaskDetails,
    ) -> Result<WorkTask> {
        details.validate()?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut task: WorkTask = read(&tx, "work_tasks", id)?;
        revision(task.revision, expected)?;
        task.details = details;
        task.revision += 1;
        save(&tx, "work_tasks", id, &task)?;
        tx.commit()?;
        Ok(task)
    }
}
