use super::work_store::{list, read, save, text};
use super::{DecisionChange, Job, RecordAuthor};
use crate::Store;
use anyhow::{ensure, Result};
use rusqlite::{params, Connection, TransactionBehavior};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QuestionAnswer {
    pub text: String,
    pub decision_id: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Question {
    pub id: i64,
    pub address: String,
    pub task_id: i64,
    pub job_id: i64,
    pub author: RecordAuthor,
    pub text: String,
    /// None means open. Answering closes the question without changing execution state.
    pub answer: Option<QuestionAnswer>,
}

pub(super) fn insert(
    db: &Connection,
    job: &Job,
    author: RecordAuthor,
    body: String,
) -> Result<Question> {
    text(&body, "a question")?;
    db.execute(
        "INSERT INTO work_questions(task_id,job_id,data) VALUES(?1,?2,'{}')",
        params![job.task_id, job.id],
    )?;
    let id = db.last_insert_rowid();
    let value = Question {
        id,
        address: format!("bremen://questions/{id}"),
        task_id: job.task_id,
        job_id: job.id,
        author,
        text: body,
        answer: None,
    };
    save(db, "work_questions", id, &value)?;
    Ok(value)
}

impl Store {
    pub fn work_job_questions(&self, job: &Job) -> Result<Vec<Question>> {
        let mut query = self.db.prepare(
            "SELECT data FROM work_questions WHERE task_id=?1 AND job_id=?2 ORDER BY id",
        )?;
        let rows = query.query_map(params![job.task_id, job.id], |row| row.get::<_, String>(0))?;
        rows.map(|row| crate::store::decode(row?)).collect()
    }

    pub fn work_question(&self, id: i64) -> Result<Question> {
        read(&self.db, "work_questions", id)
    }

    pub fn work_questions(&self, task: i64) -> Result<Vec<Question>> {
        self.work_task(task)?;
        list(&self.db, "work_questions", task)
    }

    pub fn open_work_questions(&self) -> Result<Vec<Question>> {
        let mut query = self.db.prepare(
            "SELECT data FROM work_questions WHERE json_extract(data,'$.answer') IS NULL ORDER BY id",
        )?;
        let rows = query.query_map([], |row| row.get::<_, String>(0))?;
        rows.map(|row| crate::store::decode(row?)).collect()
    }

    /// A user answer is an explicit task decision. Both records commit together;
    /// retries return the original decision even if it has since been corrected.
    pub fn answer_work_question(&mut self, id: i64, body: &str) -> Result<Question> {
        text(body, "an answer")?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut question: Question = read(&tx, "work_questions", id)?;
        if let Some(previous) = &question.answer {
            ensure!(
                previous.text == body,
                "This question is already answered. Reload its answer."
            );
            return Ok(question);
        }
        let decision = super::decision::insert(
            &tx,
            question.task_id,
            DecisionChange::Add {
                text: body.to_owned(),
            },
            None,
        )?;
        question.answer = Some(QuestionAnswer {
            text: body.to_owned(),
            decision_id: decision.id,
        });
        save(&tx, "work_questions", id, &question)?;
        tx.commit()?;
        Ok(question)
    }
}

// Upgrade previously answered questions that had no decision. The original
// answer text becomes the decision verbatim, without interpreting its meaning.
pub(super) fn migrate_answers(db: &Connection) -> Result<()> {
    if !db.query_row("SELECT EXISTS(SELECT 1 FROM work_questions WHERE json_type(data,'$.answer')='object' AND json_extract(data,'$.answer.decision_id') IS NULL)", [], |row| row.get::<_,bool>(0))? {
        return Ok(());
    }
    let tx = rusqlite::Transaction::new_unchecked(db, TransactionBehavior::Immediate)?;
    let rows: Vec<(i64, i64, String)> = {
        let mut query = tx.prepare("SELECT id,task_id,json_extract(data,'$.answer.text') FROM work_questions WHERE json_type(data,'$.answer')='object' AND json_extract(data,'$.answer.decision_id') IS NULL ORDER BY id")?;
        let rows = query.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    for (id, task, body) in rows {
        let decision =
            super::decision::insert(&tx, task, DecisionChange::Add { text: body }, None)?;
        tx.execute(
            "UPDATE work_questions SET data=json_set(data,'$.answer.decision_id',?2) WHERE id=?1",
            params![id, decision.id],
        )?;
    }
    tx.commit()?;
    Ok(())
}
