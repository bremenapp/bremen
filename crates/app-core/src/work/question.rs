use super::work_store::{list, read, save, text};
use super::{Decision, Job, RecordAuthor};
use crate::Store;
use anyhow::{ensure, Result};
use rusqlite::{params, Connection, TransactionBehavior};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QuestionAnswer {
    pub text: String,
    pub decision_id: Option<i64>,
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

fn check_decision(db: &Connection, task: i64, decision: Option<i64>) -> Result<()> {
    if let Some(id) = decision {
        let value: Decision = read(db, "work_decisions", id)?;
        ensure!(
            value.task_id == task,
            "The decision belongs to another task"
        );
    }
    Ok(())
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

    /// A local user answers. Models cannot answer questions or create user decisions.
    pub fn answer_work_question(&mut self, id: i64, answer: QuestionAnswer) -> Result<Question> {
        text(&answer.text, "an answer")?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut question: Question = read(&tx, "work_questions", id)?;
        if let Some(previous) = &question.answer {
            ensure!(
                previous.text == answer.text
                    && answer
                        .decision_id
                        .is_none_or(|id| previous.decision_id == Some(id)),
                "This question is already answered. Reload its answer."
            );
            return Ok(question);
        }
        check_decision(&tx, question.task_id, answer.decision_id)?;
        question.answer = Some(answer);
        save(&tx, "work_questions", id, &question)?;
        tx.commit()?;
        Ok(question)
    }

    /// A later explicit user decision can be linked after the answer was saved.
    pub fn link_work_question_decision(&mut self, id: i64, decision_id: i64) -> Result<Question> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut question: Question = read(&tx, "work_questions", id)?;
        check_decision(&tx, question.task_id, Some(decision_id))?;
        let answer = question
            .answer
            .as_mut()
            .ok_or_else(|| anyhow::anyhow!("Answer the question before linking a decision"))?;
        ensure!(
            answer.decision_id.is_none_or(|prior| prior == decision_id),
            "This answer is already linked to a decision"
        );
        answer.decision_id = Some(decision_id);
        save(&tx, "work_questions", id, &question)?;
        tx.commit()?;
        Ok(question)
    }
}
