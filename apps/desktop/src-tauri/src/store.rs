use anyhow::{bail, Result};
use rusqlite::{params, Connection};
use serde::Serialize;
use std::path::Path;

#[derive(Clone, Debug, Serialize)]
pub struct Task {
    pub id: i64,
    pub prompt: String,
    pub workspace: String,
    pub status: String,
    pub provider: String,
    pub reason: String,
    pub unsafe_owner: bool,
    pub run_id: i64,
}
#[derive(Clone, Debug, Serialize)]
pub struct Event {
    pub id: i64,
    pub run_id: i64,
    pub kind: String,
    pub message: String,
}

pub struct Store {
    db: Connection,
}
impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        let db = Connection::open(path)?;
        db.busy_timeout(std::time::Duration::from_secs(3))?;
        let version: u32 = db.pragma_query_value(None, "user_version", |r| r.get(0))?;
        if version > 1 {
            bail!("새 버전에서 만든 작업 데이터입니다. 앱을 업데이트해 주세요.");
        }
        db.execute_batch("PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON;
            BEGIN;
            CREATE TABLE IF NOT EXISTS tasks (
                id INTEGER PRIMARY KEY, prompt TEXT NOT NULL, workspace TEXT NOT NULL,
                status TEXT NOT NULL, provider TEXT NOT NULL DEFAULT '', reason TEXT NOT NULL DEFAULT '',
                unsafe_owner INTEGER NOT NULL DEFAULT 0, run_id INTEGER NOT NULL DEFAULT 0);
            CREATE TABLE IF NOT EXISTS runs (
                id INTEGER PRIMARY KEY, task_id INTEGER NOT NULL REFERENCES tasks(id), last_seq INTEGER NOT NULL DEFAULT 0);
            CREATE TABLE IF NOT EXISTS events (
                id INTEGER PRIMARY KEY, task_id INTEGER NOT NULL REFERENCES tasks(id), run_id INTEGER NOT NULL,
                kind TEXT NOT NULL, message TEXT NOT NULL);
            CREATE INDEX IF NOT EXISTS events_task ON events(task_id, id);
            PRAGMA user_version=1; COMMIT;")?;
        Ok(Self { db })
    }
    pub fn recover(&mut self) -> Result<Vec<String>> {
        let tx = self.db.transaction()?;
        tx.execute("INSERT INTO events (task_id,run_id,kind,message)
            SELECT id,run_id,'recovery','앱이 종료되어 작업을 일시정지했습니다. 이전 실행의 종료 확인이 필요합니다.'
            FROM tasks WHERE status IN ('queued','running','stopping')", [])?;
        tx.execute(
            "UPDATE tasks SET status='paused', unsafe_owner=1,
            reason='이전 실행의 종료 여부가 확인되지 않아 자동 재실행을 막았습니다.'
            WHERE status IN ('queued','running','stopping')",
            [],
        )?;
        tx.commit()?;
        let mut q = self
            .db
            .prepare("SELECT DISTINCT workspace FROM tasks WHERE unsafe_owner=1")?;
        let values = q
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<String>>>()?;
        Ok(values)
    }
    pub fn create(&mut self, prompt: &str, workspace: &str) -> Result<i64> {
        let tx = self.db.transaction()?;
        tx.execute(
            "INSERT INTO tasks (prompt,workspace,status) VALUES (?1,?2,'queued')",
            params![prompt, workspace],
        )?;
        let id = tx.last_insert_rowid();
        tx.execute("INSERT INTO events(task_id,run_id,kind,message) VALUES (?1,0,'queued','작업을 등록했습니다.')", [id])?;
        tx.commit()?;
        Ok(id)
    }
    pub fn begin(&mut self, id: i64, provider: &str) -> Result<i64> {
        let tx = self.db.transaction()?;
        let state: String =
            tx.query_row("SELECT status FROM tasks WHERE id=?1", [id], |r| r.get(0))?;
        if state != "queued" && state != "stopping" {
            bail!("실행할 수 없는 작업 상태입니다.");
        }
        tx.execute("INSERT INTO runs(task_id) VALUES (?1)", [id])?;
        let run = tx.last_insert_rowid();
        tx.execute("UPDATE tasks SET status='running',provider=?2,run_id=?3,unsafe_owner=1,reason='' WHERE id=?1", params![id,provider,run])?;
        tx.execute(
            "INSERT INTO events(task_id,run_id,kind,message) VALUES (?1,?2,'running',?3)",
            params![id, run, format!("{provider} 실행을 시작했습니다.")],
        )?;
        tx.commit()?;
        Ok(run)
    }
    pub fn transition(
        &mut self,
        id: i64,
        state: &str,
        reason: &str,
        unsafe_owner: bool,
    ) -> Result<()> {
        let tx = self.db.transaction()?;
        let (old, run): (String, i64) =
            tx.query_row("SELECT status,run_id FROM tasks WHERE id=?1", [id], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })?;
        let valid = matches!(
            (old.as_str(), state),
            ("queued", "paused" | "failed" | "interrupted")
                | (
                    "running",
                    "stopping" | "completed" | "failed" | "paused" | "interrupted"
                )
                | (
                    "stopping",
                    "paused" | "failed" | "interrupted" | "completed"
                )
        );
        if !valid {
            bail!("작업 상태를 {old}에서 {state}로 변경할 수 없습니다.");
        }
        tx.execute(
            "UPDATE tasks SET status=?2,reason=?3,unsafe_owner=?4 WHERE id=?1",
            params![id, state, reason, unsafe_owner],
        )?;
        tx.execute(
            "INSERT INTO events(task_id,run_id,kind,message) VALUES (?1,?2,?3,?4)",
            params![id, run, state, reason],
        )?;
        tx.commit()?;
        Ok(())
    }
    pub fn notice(&mut self, id: i64, kind: &str, message: &str) -> Result<()> {
        self.db.execute("INSERT INTO events(task_id,run_id,kind,message) SELECT id,run_id,?2,?3 FROM tasks WHERE id=?1", params![id,kind,message])?;
        Ok(())
    }
    pub fn event(&mut self, id: i64, run: i64, seq: u32, message: &str) -> Result<bool> {
        let tx = self.db.transaction()?;
        let accepted = tx.execute(
            "UPDATE runs SET last_seq=?3 WHERE id=?2 AND task_id=?1 AND last_seq<?3
            AND EXISTS(SELECT 1 FROM tasks WHERE id=?1 AND run_id=?2 AND status='running')",
            params![id, run, seq],
        )?;
        if accepted == 0 {
            return Ok(false);
        }
        tx.execute(
            "INSERT INTO events(task_id,run_id,kind,message) VALUES (?1,?2,'progress',?3)",
            params![id, run, message],
        )?;
        tx.commit()?;
        Ok(true)
    }
    pub fn is_safe(&self, id: i64) -> Result<bool> {
        Ok(self
            .db
            .query_row("SELECT unsafe_owner=0 FROM tasks WHERE id=?1", [id], |r| {
                r.get(0)
            })?)
    }
    pub fn tasks(&self) -> Result<Vec<Task>> {
        let mut q = self.db.prepare("SELECT id,prompt,workspace,status,provider,reason,unsafe_owner,run_id FROM tasks ORDER BY id DESC LIMIT 100")?;
        let rows = q
            .query_map([], |r| {
                Ok(Task {
                    id: r.get(0)?,
                    prompt: r.get(1)?,
                    workspace: r.get(2)?,
                    status: r.get(3)?,
                    provider: r.get(4)?,
                    reason: r.get(5)?,
                    unsafe_owner: r.get(6)?,
                    run_id: r.get(7)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }
    pub fn events(&self, id: i64) -> Result<Vec<Event>> {
        let mut q = self.db.prepare("SELECT id,run_id,kind,message FROM (SELECT * FROM events WHERE task_id=?1 ORDER BY id DESC LIMIT 100) ORDER BY id")?;
        let rows = q
            .query_map([id], |r| {
                Ok(Event {
                    id: r.get(0)?,
                    run_id: r.get(1)?,
                    kind: r.get(2)?,
                    message: r.get(3)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn duplicate_and_late_events_cannot_mutate_another_run() -> Result<()> {
        let mut db = Store::open(Path::new(":memory:"))?;
        let id = db.create("test", "shared")?;
        let run = db.begin(id, "primary")?;
        assert!(db.event(id, run, 2, "first")?);
        assert!(!db.event(id, run, 2, "duplicate")?);
        assert!(!db.event(id, run, 1, "late")?);
        db.transition(id, "stopping", "quota", true)?;
        let next = db.begin(id, "fallback")?;
        assert!(!db.event(id, run, 3, "old run")?);
        assert!(db.event(id, next, 1, "new run")?);
        db.transition(id, "completed", "done", false)?;
        assert!(!db.event(id, next, 2, "after complete")?);
        assert_eq!(
            db.events(id)?
                .iter()
                .filter(|e| e.kind == "progress")
                .count(),
            2
        );
        Ok(())
    }
    #[test]
    fn restart_preserves_evidence_and_blocks_uncertain_workspace() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let file = temp.path().join("tasks.sqlite");
        {
            let mut db = Store::open(&file)?;
            let id = db.create("recover me", "project")?;
            db.begin(id, "primary")?;
        }
        let mut db = Store::open(&file)?;
        assert_eq!(db.recover()?, vec!["project"]);
        assert_eq!(db.tasks()?[0].status, "paused");
        assert!(db.tasks()?[0].unsafe_owner);
        let count = db.events(1)?.len();
        db.recover()?;
        assert_eq!(db.events(1)?.len(), count);
        Ok(())
    }
}
