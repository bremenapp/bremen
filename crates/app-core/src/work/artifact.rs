use super::work_store::{list, read, revision, save, text};
use super::{Job, WorkTask};
use crate::store::{decode, encode};
use crate::Store;
use anyhow::{ensure, Result};
use rusqlite::{params, TransactionBehavior};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Artifact {
    pub id: i64,
    pub address: String,
    pub task_id: i64,
    pub job_id: Option<i64>,
    pub title: String,
    pub latest_version: i64,
}

/// Immutable UTF-8 content. A mutable file path alone is not a content snapshot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactVersion {
    pub artifact_id: i64,
    pub version: i64,
    pub address: String,
    pub media_type: String,
    pub content: String,
}

impl Store {
    pub fn create_work_artifact(
        &mut self,
        task: i64,
        job_id: Option<i64>,
        title: String,
        media_type: String,
        content: String,
    ) -> Result<(Artifact, ArtifactVersion)> {
        text(&title, "an artifact title")?;
        text(&media_type, "a media type")?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let _: WorkTask = read(&tx, "work_tasks", task)?;
        if let Some(job) = job_id {
            let job: Job = read(&tx, "work_jobs", job)?;
            ensure!(
                job.task_id == task,
                "The artifact's job belongs to another task"
            );
        }
        tx.execute(
            "INSERT INTO work_artifacts(task_id,job_id,data) VALUES(?1,?2,'{}')",
            params![task, job_id],
        )?;
        let id = tx.last_insert_rowid();
        let artifact = Artifact {
            id,
            address: format!("bremen://artifacts/{id}"),
            task_id: task,
            job_id,
            title,
            latest_version: 1,
        };
        let version = ArtifactVersion {
            artifact_id: id,
            version: 1,
            address: format!("bremen://artifacts/{id}/versions/1"),
            media_type,
            content,
        };
        save(&tx, "work_artifacts", id, &artifact)?;
        tx.execute(
            "INSERT INTO work_artifact_versions(artifact_id,version,data) VALUES(?1,1,?2)",
            params![id, encode(&version)?],
        )?;
        tx.commit()?;
        Ok((artifact, version))
    }

    pub fn update_work_artifact(
        &mut self,
        id: i64,
        expected_version: i64,
        media_type: String,
        content: String,
    ) -> Result<ArtifactVersion> {
        text(&media_type, "a media type")?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut artifact: Artifact = read(&tx, "work_artifacts", id)?;
        revision(artifact.latest_version, expected_version)?;
        artifact.latest_version += 1;
        let version = ArtifactVersion {
            artifact_id: id,
            version: artifact.latest_version,
            address: format!(
                "bremen://artifacts/{id}/versions/{}",
                artifact.latest_version
            ),
            media_type,
            content,
        };
        tx.execute(
            "INSERT INTO work_artifact_versions(artifact_id,version,data) VALUES(?1,?2,?3)",
            params![id, version.version, encode(&version)?],
        )?;
        save(&tx, "work_artifacts", id, &artifact)?;
        tx.commit()?;
        Ok(version)
    }

    pub fn work_artifact(&self, id: i64) -> Result<Artifact> {
        read(&self.db, "work_artifacts", id)
    }

    pub fn work_artifact_version(&self, id: i64, version: Option<i64>) -> Result<ArtifactVersion> {
        decode(self.db.query_row("SELECT data FROM work_artifact_versions WHERE artifact_id=?1 AND (?2 IS NULL OR version=?2) ORDER BY version DESC LIMIT 1", params![id, version], |r| r.get(0))?)
    }

    pub fn work_artifacts(&self, task: i64) -> Result<Vec<Artifact>> {
        self.work_task(task)?;
        list(&self.db, "work_artifacts", task)
    }
}
