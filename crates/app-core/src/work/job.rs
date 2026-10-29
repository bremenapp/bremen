use super::work_store::{list, read, revision, save, text};
use super::{TeamRole, WorkTask};
use crate::conversations::conversation_store::insert_conversation;
use crate::Store;
use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};

/// User-recorded work progress, not provider execution state or proof of success.
/// Only the existing conversation runtime can report a live execution.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum JobProgress {
    Planned,
    InProgress,
    WaitingForInput { question: String },
    Completed { summary: String },
}

impl JobProgress {
    fn validate(&self) -> Result<()> {
        match self {
            Self::WaitingForInput { question } => text(question, "the question"),
            Self::Completed { summary } => text(summary, "a result summary"),
            Self::Planned | Self::InProgress => Ok(()),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Job {
    pub id: i64,
    pub address: String,
    pub task_id: i64,
    pub conversation_id: i64,
    pub revision: i64,
    pub purpose: String,
    /// Assigned team preset. Promotion preserves the conversation's existing
    /// settings separately; a later execution must validate its effective choice.
    pub role: TeamRole,
    pub progress: JobProgress,
}

pub(super) fn insert(
    db: &Connection,
    task: i64,
    conversation: i64,
    role: TeamRole,
    purpose: String,
) -> Result<Job> {
    let linked: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM work_jobs WHERE conversation_id=?1)",
        [conversation],
        |r| r.get(0),
    )?;
    anyhow::ensure!(!linked, "This conversation already belongs to a job");
    db.execute(
        "INSERT INTO work_jobs(task_id,conversation_id,data) VALUES(?1,?2,'{}')",
        params![task, conversation],
    )?;
    let id = db.last_insert_rowid();
    let job = Job {
        id,
        address: format!("bremen://jobs/{id}"),
        task_id: task,
        conversation_id: conversation,
        revision: 0,
        purpose,
        role,
        progress: JobProgress::Planned,
    };
    save(db, "work_jobs", id, &job)?;
    Ok(job)
}

impl Store {
    pub fn conversation_work_job(&self, conversation: i64) -> Result<Option<Job>> {
        self.conversation(conversation)?;
        let data: Option<String> = self
            .db
            .query_row(
                "SELECT data FROM work_jobs WHERE conversation_id=?1",
                [conversation],
                |r| r.get(0),
            )
            .optional()?;
        data.map(crate::store::decode).transpose()
    }

    pub fn create_work_job(&mut self, task_id: i64, role_id: &str, purpose: &str) -> Result<Job> {
        text(purpose, "a job purpose")?;
        let workspace = self.work_task(task_id)?.workspace;
        let current = self.conversation_workspace(&workspace)?;
        anyhow::ensure!(
            current == workspace,
            "The task workspace moved. Check its location before adding a job."
        );
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let task: WorkTask = read(&tx, "work_tasks", task_id)?;
        let role = task.team.definition.role(role_id)?;
        let conversation = insert_conversation(&tx, task.workspace, role.settings.clone())?;
        let job = insert(&tx, task_id, conversation.id, role, purpose.to_owned())?;
        tx.commit()?;
        Ok(job)
    }

    pub fn work_job(&self, id: i64) -> Result<Job> {
        read(&self.db, "work_jobs", id)
    }

    pub fn work_jobs(&self, task: i64) -> Result<Vec<Job>> {
        self.work_task(task)?;
        list(&self.db, "work_jobs", task)
    }

    pub fn update_work_job(
        &mut self,
        id: i64,
        expected: i64,
        purpose: &str,
        progress: JobProgress,
    ) -> Result<Job> {
        text(purpose, "a job purpose")?;
        progress.validate()?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut job: Job = read(&tx, "work_jobs", id)?;
        revision(job.revision, expected)?;
        job.purpose = purpose.to_owned();
        job.progress = progress;
        job.revision += 1;
        save(&tx, "work_jobs", id, &job)?;
        tx.commit()?;
        Ok(job)
    }
}
