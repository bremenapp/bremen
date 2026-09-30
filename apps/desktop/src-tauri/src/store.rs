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

#[derive(Clone, Debug, Serialize)]
pub struct RunReport {
    pub id: i64,
    pub provider: String,
    pub source: String,
    pub started_ms: i64,
    pub input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
    pub cost_usd_micros: Option<i64>,
    pub switch_from: String,
    pub switch_reason: String,
    pub previous_run: i64,
    pub previous_seq: i64,
}

pub struct Store {
    db: Connection,
}
impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        let db = Connection::open(path)?;
        db.busy_timeout(std::time::Duration::from_secs(3))?;
        let version: u32 = db.pragma_query_value(None, "user_version", |r| r.get(0))?;
        if version > 2 {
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
            COMMIT;")?;
        if version < 2 {
            // Historical records remain unknown; never manufacture zero usage or identity.
            db.execute_batch(
                "BEGIN;
                ALTER TABLE runs ADD COLUMN provider TEXT NOT NULL DEFAULT '';
                ALTER TABLE runs ADD COLUMN source TEXT NOT NULL DEFAULT 'unknown';
                ALTER TABLE runs ADD COLUMN started_ms INTEGER NOT NULL DEFAULT 0;
                ALTER TABLE runs ADD COLUMN input_tokens INTEGER;
                ALTER TABLE runs ADD COLUMN output_tokens INTEGER;
                ALTER TABLE runs ADD COLUMN cost_usd_micros INTEGER;
                ALTER TABLE runs ADD COLUMN switch_from TEXT NOT NULL DEFAULT '';
                ALTER TABLE runs ADD COLUMN switch_reason TEXT NOT NULL DEFAULT '';
                ALTER TABLE runs ADD COLUMN previous_run INTEGER NOT NULL DEFAULT 0;
                ALTER TABLE runs ADD COLUMN previous_seq INTEGER NOT NULL DEFAULT 0;
                PRAGMA user_version=2; COMMIT;",
            )?;
        }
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
    pub fn begin_fixture(
        &mut self,
        id: i64,
        provider: &str,
        at: u64,
        fallback: Option<(&str, &str)>,
    ) -> Result<i64> {
        let tx = self.db.transaction()?;
        let state: String =
            tx.query_row("SELECT status FROM tasks WHERE id=?1", [id], |r| r.get(0))?;
        if state != "queued" && state != "stopping" {
            bail!("실행할 수 없는 작업 상태입니다.");
        }
        let (previous_run, previous_seq): (i64, i64) = tx.query_row(
            "SELECT t.run_id,COALESCE(r.last_seq,0) FROM tasks t LEFT JOIN runs r ON r.id=t.run_id WHERE t.id=?1",
            [id], |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let (from, reason) = fallback.unwrap_or(("", ""));
        tx.execute("INSERT INTO runs(task_id,provider,source,started_ms,input_tokens,output_tokens,cost_usd_micros,switch_from,switch_reason,previous_run,previous_seq)
            VALUES (?1,?2,'fixture',?3,0,0,0,?4,?5,?6,?7)", params![id,provider,i64::try_from(at)?,from,reason,previous_run,previous_seq])?;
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
    pub fn report(&self, id: i64) -> Result<Vec<RunReport>> {
        // Reports include all runs, independently of the bounded event log shown in the UI.
        let mut q = self.db.prepare("SELECT id,provider,source,started_ms,input_tokens,output_tokens,cost_usd_micros,switch_from,switch_reason,previous_run,previous_seq FROM runs WHERE task_id=?1 ORDER BY id")?;
        let rows = q
            .query_map([id], |r| {
                Ok(RunReport {
                    id: r.get(0)?,
                    provider: r.get(1)?,
                    source: r.get(2)?,
                    started_ms: r.get(3)?,
                    input_tokens: r.get(4)?,
                    output_tokens: r.get(5)?,
                    cost_usd_micros: r.get(6)?,
                    switch_from: r.get(7)?,
                    switch_reason: r.get(8)?,
                    previous_run: r.get(9)?,
                    previous_seq: r.get(10)?,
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
        let run = db.begin_fixture(id, "primary", 100, None)?;
        assert!(db.event(id, run, 2, "first")?);
        assert!(!db.event(id, run, 2, "duplicate")?);
        assert!(!db.event(id, run, 1, "late")?);
        db.transition(id, "stopping", "quota", true)?;
        let next = db.begin_fixture(id, "fallback", 200, Some(("primary", "quota")))?;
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
    fn report_survives_event_window_and_reopen_without_inventing_legacy_usage() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let file = temp.path().join("report.sqlite");
        {
            let mut db = Store::open(&file)?;
            let id = db.create("report", "project")?;
            db.begin_fixture(id, "primary", 100, None)?;
        }
        // Recreate the v1 shape: historical runs have no identity or usage fields.
        let old = Connection::open(&file)?;
        old.execute_batch("DROP TABLE runs; CREATE TABLE runs (
            id INTEGER PRIMARY KEY, task_id INTEGER NOT NULL REFERENCES tasks(id), last_seq INTEGER NOT NULL DEFAULT 0);
            INSERT INTO runs VALUES (1,1,7); PRAGMA user_version=1;")?;
        drop(old);
        {
            let mut db = Store::open(&file)?;
            let legacy = &db.report(1)?[0];
            assert_eq!(legacy.source, "unknown");
            assert_eq!(legacy.input_tokens, None);
            assert_eq!(legacy.cost_usd_micros, None);
            assert!(legacy.provider.is_empty());
            db.transition(1, "stopping", "quota", true)?;
            let next = db.begin_fixture(1, "fallback", 200, Some(("primary", "weekly: quota")))?;
            for seq in 1..=120 {
                db.event(1, next, seq, "progress")?;
            }
            db.transition(1, "completed", "done", false)?;
        }
        let db = Store::open(&file)?;
        assert_eq!(db.events(1)?.len(), 100);
        let report = db.report(1)?;
        assert_eq!(report.len(), 2);
        let next = &report[1];
        assert_eq!(
            (next.previous_run, next.previous_seq, next.started_ms),
            (1, 7, 200)
        );
        assert_eq!(next.switch_from, "primary");
        assert_eq!(next.switch_reason, "weekly: quota");
        assert_eq!(next.source, "fixture");
        assert_eq!(next.input_tokens, Some(0));
        assert_eq!(next.output_tokens, Some(0));
        assert_eq!(next.cost_usd_micros, Some(0));
        Ok(())
    }
    #[test]
    fn restart_preserves_evidence_and_blocks_uncertain_workspace() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let file = temp.path().join("tasks.sqlite");
        {
            let mut db = Store::open(&file)?;
            let id = db.create("recover me", "project")?;
            db.begin_fixture(id, "primary", 100, None)?;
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
