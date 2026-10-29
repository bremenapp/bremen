use crate::store::{decode, encode};
use anyhow::{ensure, Result};
use rusqlite::{params, Connection};
use serde::de::DeserializeOwned;
use serde::Serialize;

pub(crate) fn install(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS work_teams(id INTEGER PRIMARY KEY AUTOINCREMENT, data TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS work_tasks(id INTEGER PRIMARY KEY AUTOINCREMENT, data TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS work_task_teams(task_id INTEGER NOT NULL REFERENCES work_tasks(id), revision INTEGER NOT NULL, data TEXT NOT NULL, PRIMARY KEY(task_id,revision));
        INSERT OR IGNORE INTO work_task_teams(task_id,revision,data)
            SELECT id,COALESCE(json_extract(data,'$.team_revision'),0),
                json_object('task_id',id,'revision',COALESCE(json_extract(data,'$.team_revision'),0),'team',json_extract(data,'$.team'))
            FROM work_tasks t WHERE NOT EXISTS (
                SELECT 1 FROM work_task_teams h WHERE h.task_id=t.id
                    AND h.revision=COALESCE(json_extract(t.data,'$.team_revision'),0));
        CREATE TABLE IF NOT EXISTS work_jobs(id INTEGER PRIMARY KEY AUTOINCREMENT, task_id INTEGER NOT NULL REFERENCES work_tasks(id), conversation_id INTEGER NOT NULL UNIQUE REFERENCES conversations(id), data TEXT NOT NULL);
        CREATE INDEX IF NOT EXISTS work_jobs_task ON work_jobs(task_id,id);
        CREATE TABLE IF NOT EXISTS work_sources(id INTEGER PRIMARY KEY AUTOINCREMENT, task_id INTEGER NOT NULL REFERENCES work_tasks(id));
        CREATE TABLE IF NOT EXISTS work_source_versions(source_id INTEGER NOT NULL REFERENCES work_sources(id), revision INTEGER NOT NULL, data TEXT NOT NULL, PRIMARY KEY(source_id,revision));
        CREATE INDEX IF NOT EXISTS work_sources_task ON work_sources(task_id,id);
        CREATE TABLE IF NOT EXISTS work_decisions(id INTEGER PRIMARY KEY AUTOINCREMENT, task_id INTEGER NOT NULL REFERENCES work_tasks(id), seq INTEGER NOT NULL, target_id INTEGER UNIQUE REFERENCES work_decisions(id), source_id INTEGER, source_revision INTEGER, data TEXT NOT NULL, UNIQUE(task_id,seq), FOREIGN KEY(source_id,source_revision) REFERENCES work_source_versions(source_id,revision));
        CREATE TABLE IF NOT EXISTS work_task_lists(task_id INTEGER NOT NULL REFERENCES work_tasks(id), revision INTEGER NOT NULL, data TEXT NOT NULL, PRIMARY KEY(task_id,revision));
        CREATE TABLE IF NOT EXISTS work_artifacts(id INTEGER PRIMARY KEY AUTOINCREMENT, task_id INTEGER NOT NULL REFERENCES work_tasks(id), job_id INTEGER REFERENCES work_jobs(id), data TEXT NOT NULL);
        CREATE INDEX IF NOT EXISTS work_artifacts_task ON work_artifacts(task_id,id);
        CREATE TABLE IF NOT EXISTS work_artifact_versions(artifact_id INTEGER NOT NULL REFERENCES work_artifacts(id), version INTEGER NOT NULL, data TEXT NOT NULL, PRIMARY KEY(artifact_id,version));",
    )?;
    Ok(())
}

// Table names come only from this module's callers, never from a wire request.
pub(super) fn read<T: DeserializeOwned>(db: &Connection, table: &str, id: i64) -> Result<T> {
    decode(db.query_row(
        &format!("SELECT data FROM {table} WHERE id=?1"),
        [id],
        |r| r.get(0),
    )?)
}

pub(super) fn save(db: &Connection, table: &str, id: i64, value: &impl Serialize) -> Result<()> {
    ensure!(
        db.execute(
            &format!("UPDATE {table} SET data=?2 WHERE id=?1"),
            params![id, encode(value)?]
        )? == 1,
        "The record no longer exists"
    );
    Ok(())
}

pub(super) fn list<T: DeserializeOwned>(db: &Connection, table: &str, task: i64) -> Result<Vec<T>> {
    let mut query = db.prepare(&format!(
        "SELECT data FROM {table} WHERE task_id=?1 ORDER BY id"
    ))?;
    let rows = query.query_map([task], |r| r.get::<_, String>(0))?;
    rows.map(|r| decode(r?)).collect()
}

pub(super) fn text(value: &str, field: &str) -> Result<()> {
    ensure!(!value.trim().is_empty(), "Enter {field}");
    Ok(())
}

pub(super) fn revision(actual: i64, expected: i64) -> Result<()> {
    ensure!(
        actual == expected,
        "The record changed. Reload before editing."
    );
    Ok(())
}
