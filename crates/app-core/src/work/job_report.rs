use super::work_store::{list, read, save, text};
use super::{Artifact, ArtifactVersion, Job, SourceVersion};
use crate::Store;
use anyhow::{ensure, Result};
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};

/// Old user-entered progress is retained without claiming it came from a model.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RecordAuthor {
    Model { run_id: i64 },
    LegacyUser,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReportKind {
    Result,
    Problem,
    Progress,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArtifactReference {
    pub id: i64,
    pub version: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReportInput {
    pub kind: ReportKind,
    pub text: String,
    #[serde(default)]
    pub sources: Vec<SourceVersion>,
    #[serde(default)]
    pub artifacts: Vec<ArtifactReference>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct JobReport {
    pub id: i64,
    pub address: String,
    pub task_id: i64,
    pub job_id: i64,
    pub author: RecordAuthor,
    pub report: ReportInput,
}

pub(super) fn insert(
    db: &Connection,
    job: &Job,
    author: RecordAuthor,
    report: ReportInput,
) -> Result<JobReport> {
    text(&report.text, "a report")?;
    for reference in &report.sources {
        let source = super::source::load(db, reference.id, Some(reference.revision))?;
        ensure!(
            source.task_id == job.task_id,
            "The report source belongs to another task"
        );
    }
    for reference in &report.artifacts {
        let artifact: Artifact = read(db, "work_artifacts", reference.id)?;
        ensure!(
            artifact.task_id == job.task_id,
            "The report artifact belongs to another task"
        );
        let _: ArtifactVersion = crate::store::decode(db.query_row(
            "SELECT data FROM work_artifact_versions WHERE artifact_id=?1 AND version=?2",
            params![reference.id, reference.version],
            |r| r.get(0),
        )?)?;
    }
    db.execute(
        "INSERT INTO work_reports(task_id,job_id,data) VALUES(?1,?2,'{}')",
        params![job.task_id, job.id],
    )?;
    let id = db.last_insert_rowid();
    let value = JobReport {
        id,
        address: format!("bremen://reports/{id}"),
        task_id: job.task_id,
        job_id: job.id,
        author,
        report,
    };
    save(db, "work_reports", id, &value)?;
    Ok(value)
}

impl Store {
    pub fn work_job_reports(&self, job: &Job) -> Result<Vec<JobReport>> {
        let mut query = self
            .db
            .prepare("SELECT data FROM work_reports WHERE task_id=?1 AND job_id=?2 ORDER BY id")?;
        let rows = query.query_map(params![job.task_id, job.id], |row| row.get::<_, String>(0))?;
        rows.map(|row| crate::store::decode(row?)).collect()
    }

    pub fn work_report(&self, id: i64) -> Result<JobReport> {
        read(&self.db, "work_reports", id)
    }
    pub fn work_reports(&self, task: i64) -> Result<Vec<JobReport>> {
        self.work_task(task)?;
        list(&self.db, "work_reports", task)
    }
}
