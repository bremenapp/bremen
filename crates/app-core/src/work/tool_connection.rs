use super::work_store::read;
use super::{Job, WorkTask};
use crate::conversations::{ConversationRun, ConversationSettings};
use crate::Attempt;
use anyhow::{ensure, Context, Result};
use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

/// Stored at admission and supplied by the owning native connection, never by
/// model arguments. It grants task-scoped reads and reports for one job only.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolConnection {
    pub task_id: i64,
    pub job_id: i64,
    pub team_revision: i64,
}

impl ToolConnection {
    pub(crate) fn bind(
        db: &Connection,
        conversation: i64,
        settings: &ConversationSettings,
    ) -> Result<Option<Self>> {
        let job: Option<String> = db
            .query_row(
                "SELECT data FROM work_jobs WHERE conversation_id=?1",
                [conversation],
                |r| r.get(0),
            )
            .optional()?;
        let Some(job) = job else {
            return Ok(None);
        };
        let job: Job = crate::store::decode(job)?;
        let task: WorkTask = read(db, "work_tasks", job.task_id)?;
        let role = task.team.definition.role(&job.role.id)?;
        ensure!(role.settings.model == settings.model,
            "The selected model is not assigned to this job's role in the task team. Update the conversation settings or the task team before starting.");
        Ok(Some(Self {
            task_id: task.id,
            job_id: job.id,
            team_revision: task.team_revision,
        }))
    }

    pub(super) fn authorize(db: &Connection, run_id: i64) -> Result<(Self, Job)> {
        let run: ConversationRun = crate::store::decode(db.query_row(
            "SELECT data FROM conversation_runs WHERE attempt_id=?1",
            [run_id],
            |r| r.get(0),
        )?)?;
        let connection = run.work.context("This connection has no work tools")?;
        let job: Job = read(db, "work_jobs", connection.job_id)?;
        let task: WorkTask = read(db, "work_tasks", connection.task_id)?;
        ensure!(
            job.task_id == task.id
                && job.conversation_id == run.conversation_id
                && task.team_revision == connection.team_revision,
            "This work connection's authority changed. Start a new execution."
        );
        let attempt: Attempt = read(db, "attempts", run_id)?;
        ensure!(
            attempt.ended_ms.is_none() && attempt.stop_requested.is_none(),
            "This work connection has stopped"
        );
        ensure!(db.query_row("SELECT EXISTS(SELECT 1 FROM conversations c JOIN leases l ON l.task_id=c.execution_task WHERE c.id=?1 AND l.attempt_id=?2)",rusqlite::params![run.conversation_id,run_id],|r|r.get::<_,bool>(0))?,"This work connection no longer owns the execution");
        Ok((connection, job))
    }
}
