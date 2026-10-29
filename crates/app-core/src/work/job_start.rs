use super::work_store::{read, text};
use super::{Job, ToolConnection, WorkTask};
use crate::conversations::conversation_store::{insert_conversation, insert_message};
use crate::conversations::MessageKind;
use crate::store::{decode, encode};
use crate::Store;
use anyhow::{ensure, Result};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// Durable acceptance, not proof of provider launch or message delivery.
/// Retrying this request reads the original job; it never starts it again.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct JobStart {
    pub request_id: String,
    pub task_id: i64,
    pub job_id: i64,
    pub conversation_id: i64,
    pub team_revision: i64,
    pub input_seq: i64,
    pub dispatch_error: Option<String>,
}

impl JobStart {
    pub(crate) fn authority(&self) -> ToolConnection {
        ToolConnection {
            task_id: self.task_id,
            job_id: self.job_id,
            team_revision: self.team_revision,
        }
    }
}

fn prior(db: &Connection, task: i64, request: &str, args: &Value) -> Result<Option<JobStart>> {
    let row: Option<(String, String)> = db
        .query_row(
            "SELECT arguments,data FROM work_job_starts WHERE task_id=?1 AND request_id=?2",
            params![task, request],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    row.map(|(previous, data)| {
        ensure!(
            serde_json::from_str::<Value>(&previous)? == *args,
            "This start request ID already has different arguments"
        );
        decode(data)
    })
    .transpose()
}

impl Store {
    /// The caller launches only when `created` is true. Allocation, initial
    /// message and request identity commit together before any external work.
    pub fn prepare_work_job_start(
        &mut self,
        task_id: i64,
        request_id: &str,
        role_id: &str,
        purpose: &str,
    ) -> Result<(JobStart, bool)> {
        text(request_id, "a start request ID")?;
        text(purpose, "a job purpose")?;
        let args = json!({"role_id":role_id,"purpose":purpose});
        if let Some(start) = prior(&self.db, task_id, request_id, &args)? {
            return Ok((start, false));
        }
        let workspace = self.work_task(task_id)?.workspace;
        ensure!(
            self.conversation_workspace(&workspace)? == workspace,
            "The task workspace moved. Check its location before starting a job."
        );
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(start) = prior(&tx, task_id, request_id, &args)? {
            return Ok((start, false));
        }
        let task: WorkTask = read(&tx, "work_tasks", task_id)?;
        let role = task.team.definition.role(role_id)?;
        let conversation = insert_conversation(&tx, task.workspace, role.settings.clone())?;
        let job = super::job::insert(&tx, task_id, conversation.id, role, purpose.into())?;
        let message = insert_message(
            &tx,
            conversation.id,
            Some(request_id),
            MessageKind::User,
            purpose,
            Some(job.address.clone()),
            None,
        )?;
        let start = JobStart {
            request_id: request_id.into(),
            task_id,
            job_id: job.id,
            conversation_id: conversation.id,
            team_revision: task.team_revision,
            input_seq: message.seq,
            dispatch_error: None,
        };
        tx.execute(
            "INSERT INTO work_job_starts VALUES(?1,?2,?3,?4)",
            params![task_id, request_id, encode(&args)?, encode(&start)?],
        )?;
        tx.commit()?;
        Ok((start, true))
    }

    pub fn fail_work_job_dispatch(&mut self, start: &mut JobStart, error: String) -> Result<()> {
        start.dispatch_error = Some(error);
        ensure!(
            self.db.execute(
                "UPDATE work_job_starts SET data=?3 WHERE task_id=?1 AND request_id=?2",
                params![start.task_id, start.request_id, encode(start)?]
            )? == 1,
            "The start request no longer exists"
        );
        Ok(())
    }

    pub fn work_job_starts(&self, job_id: i64) -> Result<Vec<JobStart>> {
        let job: Job = self.work_job(job_id)?;
        let mut query = self.db.prepare("SELECT data FROM work_job_starts WHERE task_id=?1 AND json_extract(data,'$.job_id')=?2 ORDER BY request_id")?;
        let rows = query.query_map(params![job.task_id, job_id], |row| row.get::<_, String>(0))?;
        rows.map(|row| decode(row?)).collect()
    }
}
