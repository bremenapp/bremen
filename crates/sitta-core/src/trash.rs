//! Recoverable task deletion. Files remain at their original paths until expiry.
use crate::{store::*, *};
use anyhow::{ensure, Context, Result};
use rusqlite::{params, Connection, TransactionBehavior};
use serde::Serialize;
use std::path::Path;

pub const RETENTION_MS: i64 = 30 * 24 * 60 * 60 * 1000;

#[derive(Serialize)]
pub struct TrashedTask {
    pub task: Task,
    pub deleted_ms: i64,
    pub expires_ms: i64,
    pub purging: bool,
}

pub(crate) fn migrate(db: &Connection) -> Result<()> {
    db.execute_batch("CREATE TABLE task_trash(task_id INTEGER PRIMARY KEY REFERENCES tasks(id),deleted_ms INTEGER NOT NULL,expires_ms INTEGER NOT NULL,purging INTEGER NOT NULL DEFAULT 0,last_cleanup_ms INTEGER NOT NULL DEFAULT 0);
        CREATE INDEX task_trash_expiry ON task_trash(expires_ms);
        CREATE TABLE task_sequence(value INTEGER NOT NULL,reclaim_pending INTEGER NOT NULL DEFAULT 0);
        INSERT INTO task_sequence(value) SELECT coalesce(max(id),0) FROM tasks;
        CREATE TRIGGER task_sequence_insert AFTER INSERT ON tasks BEGIN UPDATE task_sequence SET value=max(value,NEW.id); END;
        ALTER TABLE timeline_heads ADD COLUMN capture_start_seq INTEGER NOT NULL DEFAULT 0;
        PRAGMA user_version=18;")?;
    Ok(())
}

pub(crate) fn ensure_active(db: &Connection, id: i64) -> Result<()> {
    let trashed: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM task_trash WHERE task_id=?1)",
        [id],
        |r| r.get(0),
    )?;
    ensure!(
        !trashed,
        "This task is in Trash. Restore it before opening it."
    );
    Ok(())
}

pub(crate) fn ensure_workspace_available(db: &Connection, workspace: &Path) -> Result<()> {
    // Only managed folders are retired. A current-folder task must never prevent
    // unrelated work in the user's original project after its history is trashed.
    let conflict: bool = db.query_row("SELECT EXISTS(SELECT 1 FROM tasks t JOIN task_trash d ON d.task_id=t.id JOIN (SELECT task_id FROM git_workspaces UNION SELECT task_id FROM chat_workspaces) g ON g.task_id=t.id WHERE t.workspace=?1 OR substr(t.workspace,1,length(?1)+1)=?1||'/' OR substr(?1,1,length(t.workspace)+1)=t.workspace||'/')", [workspace.to_str()], |r| r.get(0))?;
    ensure!(
        !conflict,
        "This workspace belongs to a trashed task. Restore the task first."
    );
    Ok(())
}

fn stopped(db: &Connection, id: i64, workspace: &Path) -> Result<()> {
    let leased: bool = db.query_row("SELECT EXISTS(SELECT 1 FROM leases WHERE task_id=?1 UNION ALL SELECT 1 FROM command_leases WHERE task_id=?1)", [id], |r| r.get(0))?;
    ensure!(
        !leased,
        "Confirm execution has stopped before moving the task to Trash"
    );
    let mut q =
        db.prepare("SELECT workspace FROM leases UNION ALL SELECT workspace FROM command_leases")?;
    for path in q.query_map([], |r| r.get::<_, String>(0))? {
        let path = std::path::PathBuf::from(path?);
        ensure!(
            !path.starts_with(workspace) && !workspace.starts_with(path),
            "An execution can still write to this workspace"
        );
    }
    Ok(())
}

impl Store {
    pub fn trash_task(&mut self, id: i64) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let task = task(&tx, id)?;
        stopped(&tx, id, &task.workspace)?;
        let deleted = now()?;
        tx.execute(
            "INSERT INTO task_trash(task_id,deleted_ms,expires_ms) VALUES(?1,?2,?3)",
            params![
                id,
                deleted,
                deleted
                    .checked_add(RETENTION_MS)
                    .context("trash expiry overflow")?
            ],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn trashed_tasks(&self, before: Option<i64>, limit: usize) -> Result<Vec<TrashedTask>> {
        ensure!((1..=100).contains(&limit), "Invalid Trash page size");
        let tx = self.db.unchecked_transaction()?;
        let mut q = tx.prepare("SELECT task_id,deleted_ms,expires_ms,purging FROM task_trash WHERE task_id<?1 ORDER BY task_id DESC LIMIT ?2")?;
        let result = q
            .query_map(params![before.unwrap_or(i64::MAX), limit as i64], |r| {
                Ok((r.get::<_, i64>(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })?
            .map(|row| {
                let (id, deleted_ms, expires_ms, purging) = row?;
                Ok(TrashedTask {
                    task: task_including_trash(&tx, id)?,
                    deleted_ms,
                    expires_ms,
                    purging,
                })
            })
            .collect();
        result
    }

    pub fn restore_task(&mut self, id: i64) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let changed = tx.execute(
            "DELETE FROM task_trash WHERE task_id=?1 AND purging=0 AND expires_ms>?2",
            params![id, now()?],
        )?;
        ensure!(
            changed == 1,
            "The recovery period has expired or cleanup has already started"
        );
        tx.commit()?;
        Ok(())
    }

    /// Retry incomplete purges after a crash. Mark before filesystem work so
    /// restore can never race deletion. A failed cleanup keeps all database data.
    #[cfg(target_os = "macos")]
    pub fn purge_expired_tasks(&mut self) -> Result<Vec<String>> {
        self.purge_expired_tasks_while(|| true)
    }

    /// Stop between tasks when the app closes; finish an in-flight Git removal.
    #[cfg(target_os = "macos")]
    pub fn purge_expired_tasks_while(
        &mut self,
        keep_running: impl Fn() -> bool,
    ) -> Result<Vec<String>> {
        let ids = {
            let mut q = self.db.prepare("SELECT task_id FROM task_trash WHERE expires_ms<=?1 ORDER BY last_cleanup_ms,task_id LIMIT 50")?;
            let ids = q
                .query_map([now()?], |r| r.get::<_, i64>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            ids
        };
        let mut errors = Vec::new();
        for id in ids {
            if !keep_running() {
                return Ok(errors);
            }
            match self.purge_task(id) {
                Ok(()) => {}
                Err(e) => errors.push(format!("Task {id} cleanup: {e:#}")),
            }
        }
        let reclaim: i64 =
            self.db
                .query_row("SELECT reclaim_pending FROM task_sequence", [], |r| {
                    r.get(0)
                })?;
        if reclaim > 0 && keep_running() {
            // Bound each maintenance pass without rewriting retained history.
            // Unfinished batches and busy readers retain the durable retry flag.
            let result = (|| -> Result<()> {
                {
                    // SQLite emits a row for each reclaimed page; consume the
                    // statement to completion so this pass reaches its limit.
                    let mut reclaim = self.db.prepare("PRAGMA incremental_vacuum(128)")?;
                    let mut rows = reclaim.query([])?;
                    while rows.next()?.is_some() {}
                }
                let remaining: i64 = self
                    .db
                    .pragma_query_value(None, "freelist_count", |r| r.get(0))?;
                // A truncating checkpoint can otherwise hold the writer lock
                // while waiting for readers. Retry on the next pass instead.
                self.db.busy_timeout(std::time::Duration::ZERO)?;
                let checkpoint = self
                    .db
                    .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| {
                        r.get::<_, i64>(0)
                    });
                self.db.busy_timeout(std::time::Duration::from_secs(3))?;
                let busy = checkpoint?;
                ensure!(
                    busy == 0,
                    "Storage will be reclaimed after other readers finish"
                );
                if remaining == 0 {
                    // Preserve any purge committed since this pass began.
                    self.db.execute(
                        "UPDATE task_sequence SET reclaim_pending=max(0,reclaim_pending-?1)",
                        [reclaim],
                    )?;
                }
                Ok(())
            })();
            if let Err(e) = result {
                errors.push(format!("Storage reclamation: {e:#}"));
            }
        }
        Ok(errors)
    }

    #[cfg(target_os = "macos")]
    fn purge_task(&mut self, id: i64) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let task = task_including_trash(&tx, id)?;
        tx.execute(
            "UPDATE task_trash SET last_cleanup_ms=?2 WHERE task_id=?1",
            params![id, now()?],
        )?;
        if let Err(error) = stopped(&tx, id, &task.workspace) {
            // Keep this retry behind unvisited tasks even when a writer still
            // owns the folder. A blocked batch must not starve later expiry.
            tx.commit()?;
            return Err(error);
        }
        let changed = tx.execute(
            "UPDATE task_trash SET purging=1 WHERE task_id=?1 AND expires_ms<=?2",
            params![id, now()?],
        )?;
        // A concurrent restore won before we acquired the write transaction.
        if changed == 0 {
            return Ok(());
        }
        tx.commit()?;
        self.remove_trashed_git_workspace(id)?;
        self.remove_trashed_chat_workspace(id)?;
        self.remove_trashed_gemini_sessions(id)?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let composition = task.team;
        for table in [
            "usage",
            "speed_observations",
            "processes",
            "provider_states",
        ] {
            tx.execute(&format!("DELETE FROM {table} WHERE attempt_id IN (SELECT id FROM attempts WHERE task_id=?1)"), [id])?;
        }
        tx.execute("DELETE FROM command_output WHERE command_id IN (SELECT id FROM commands WHERE task_id=?1)", [id])?;
        let hashes = {
            let mut query = tx.prepare("SELECT DISTINCT text_hash FROM workspace_files WHERE task_id=?1 AND text_hash IS NOT NULL")?;
            let rows = query
                .query_map([id], |r| r.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            rows
        };
        tx.execute("DELETE FROM workspace_files WHERE task_id=?1", [id])?;
        for hash in hashes {
            tx.execute("DELETE FROM workspace_texts WHERE hash=?1 AND NOT EXISTS(SELECT 1 FROM workspace_files WHERE text_hash=?1)", [hash])?;
        }
        tx.execute("DELETE FROM workspace_baselines WHERE task_id=?1", [id])?;
        // Order follows foreign keys; shared teams and provider observations stay.
        for table in [
            "publications",
            "agent_tools",
            "events",
            "commands",
            "verifications",
            "checkpoints",
            "shared_notes",
            "attempts",
            "orchestrations",
            "task_plans",
            "user_messages",
            "timeline_entries",
            "timeline_heads",
            "git_workspaces",
            "chat_workspaces",
            "task_limits",
            "task_model_changes",
            "task_quota_grants",
            "task_teams",
            "task_account_labels",
            "task_trash",
        ] {
            tx.execute(&format!("DELETE FROM {table} WHERE task_id=?1"), [id])?;
        }
        tx.execute("DELETE FROM tasks WHERE id=?1", [id])?;
        if let Some(reference) = composition {
            let disposable: bool = tx.query_row("SELECT ad_hoc=1 AND NOT EXISTS(SELECT 1 FROM task_teams WHERE team_id=?1) FROM teams WHERE id=?1", [reference.id], |r| r.get(0))?;
            if disposable {
                tx.execute(
                    "DELETE FROM team_revisions WHERE team_id=?1",
                    [reference.id],
                )?;
                tx.execute("DELETE FROM teams WHERE id=?1", [reference.id])?;
            }
        }
        tx.execute(
            "UPDATE task_sequence SET reclaim_pending=reclaim_pending+1",
            [],
        )?;
        tx.commit()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    fn fixture() -> (tempfile::TempDir, Store, Task) {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("project");
        fs::create_dir(&workspace).unwrap();
        fs::write(workspace.join("user.txt"), "keep this").unwrap();
        let mut store = Store::open(&root.path().join("tasks.sqlite")).unwrap();
        let task = store.create_task("user task", &workspace).unwrap();
        (root, store, task)
    }
    fn expire(store: &Store, id: i64) {
        store
            .db
            .execute("UPDATE task_trash SET expires_ms=0 WHERE task_id=?1", [id])
            .unwrap();
    }
    #[cfg(target_os = "macos")]
    fn chat(store: &mut Store) -> Task {
        let crew = CrewSelection::Team {
            team: store.default_team().unwrap().reference,
        };
        store
            .create_chat_task_notified("chat", &crew, |_| {})
            .unwrap()
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn chat_expiry_removes_only_owned_workspace_and_restoration_preserves_files() {
        let (root, mut store, external) = fixture();
        let task = chat(&mut store);
        fs::write(task.workspace.join("artifact"), "keep until expiry").unwrap();
        store.trash_task(task.id).unwrap();
        assert!(store.create_task("reuse", &task.workspace).is_err());
        store.purge_task(task.id).unwrap();
        assert!(task.workspace.exists());
        store.restore_task(task.id).unwrap();
        assert_eq!(
            fs::read_to_string(task.workspace.join("artifact")).unwrap(),
            "keep until expiry"
        );
        store.trash_task(task.id).unwrap();
        expire(&store, task.id);
        drop(store);
        let mut store = Store::open(&root.path().join("tasks.sqlite")).unwrap();
        store.purge_task(task.id).unwrap();
        assert!(!task.workspace.exists());
        assert!(store.trashed_tasks(None, 50).unwrap().is_empty());
        assert!(external.workspace.join("user.txt").exists());
        // A legacy/internal task has no ownership grant, even under chats/.
        let legacy_dir = root.path().join("chats/legacy");
        fs::create_dir(&legacy_dir).unwrap();
        fs::write(legacy_dir.join("keep"), "history").unwrap();
        let legacy = store.create_task("legacy", &legacy_dir).unwrap();
        store.trash_task(legacy.id).unwrap();
        expire(&store, legacy.id);
        store.purge_task(legacy.id).unwrap();
        assert!(legacy_dir.join("keep").exists());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn chat_expiry_retries_after_git_lock_and_partial_cleanup_without_following_links() {
        let (_root, mut store, external) = fixture();
        let task = chat(&mut store);
        std::os::unix::fs::symlink(&external.workspace, task.workspace.join("outside")).unwrap();
        store.trash_task(task.id).unwrap();
        expire(&store, task.id);
        let lock = crate::git_workspace::Lock::at(&store.path.with_extension("git-lock")).unwrap();
        assert!(store.purge_task(task.id).is_err());
        assert!(task.workspace.exists());
        drop(lock);
        // Simulate a crash after file cleanup but before deleting database records.
        store.remove_trashed_chat_workspace(task.id).unwrap();
        assert!(!task.workspace.exists());
        assert!(external.workspace.join("user.txt").exists());
        store.purge_task(task.id).unwrap();
        assert!(store.trashed_tasks(None, 50).unwrap().is_empty());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn chat_expiry_refuses_replaced_linked_shared_and_git_workspaces() {
        for case in [
            "replaced",
            "symlink",
            "parent_link",
            "shared",
            "git",
            "nested_git",
            "bare",
        ] {
            let (root, mut store, external) = fixture();
            let task = chat(&mut store);
            fs::write(task.workspace.join("artifact"), "preserve").unwrap();
            if case == "shared" {
                store.create_task("borrower", &task.workspace).unwrap();
            }
            store.trash_task(task.id).unwrap();
            expire(&store, task.id);
            match case {
                "replaced" | "symlink" => {
                    fs::rename(&task.workspace, root.path().join("original")).unwrap();
                    if case == "replaced" {
                        fs::create_dir(&task.workspace).unwrap();
                    } else {
                        std::os::unix::fs::symlink(&external.workspace, &task.workspace).unwrap();
                    }
                }
                "parent_link" => {
                    fs::rename(root.path().join("chats"), root.path().join("moved")).unwrap();
                    std::os::unix::fs::symlink(
                        root.path().join("moved"),
                        root.path().join("chats"),
                    )
                    .unwrap();
                }
                "git" => {
                    fs::create_dir(task.workspace.join(".git")).unwrap();
                }
                "nested_git" => {
                    fs::create_dir_all(task.workspace.join("nested/.git")).unwrap();
                }
                "bare" => {
                    fs::write(task.workspace.join("HEAD"), "ref: refs/heads/main").unwrap();
                    fs::create_dir(task.workspace.join("objects")).unwrap();
                }
                _ => {}
            }
            assert!(store.purge_task(task.id).is_err(), "{case}");
            assert!(task.workspace.exists(), "{case}");
            assert_eq!(store.trashed_tasks(None, 50).unwrap().len(), 1, "{case}");
            assert!(external.workspace.join("user.txt").exists(), "{case}");
        }
    }

    #[test]
    fn trash_and_restore_preserve_history_and_never_resume() {
        let (root, mut store, task) = fixture();
        let before = store.timeline(task.id, None, 100).unwrap();
        store.trash_task(task.id).unwrap();
        assert!(store.task(task.id).is_err());
        assert!(store.tasks(None, 50).unwrap().is_empty());
        assert!(store.timeline(task.id, None, 100).is_err());
        let rows = store.trashed_tasks(None, 50).unwrap();
        assert_eq!(rows[0].expires_ms - rows[0].deleted_ms, RETENTION_MS);
        drop(store);
        let mut store = Store::open(&root.path().join("tasks.sqlite")).unwrap();
        store.restore_task(task.id).unwrap();
        assert_eq!(store.task(task.id).unwrap().state, TaskState::Ready);
        assert_eq!(
            store.timeline(task.id, None, 100).unwrap().cursor,
            before.cursor
        );
        assert_eq!(
            fs::read_to_string(task.workspace.join("user.txt")).unwrap(),
            "keep this"
        );
        store.trash_task(task.id).unwrap();
        expire(&store, task.id);
        assert!(store.restore_task(task.id).is_err());
    }
    #[test]
    fn unconfirmed_writer_blocks_trash() {
        let (_root, mut store, task) = fixture();
        store
            .db
            .execute(
                "INSERT INTO commands(task_id,data) VALUES(?1,'{}')",
                [task.id],
            )
            .unwrap();
        let command = store.db.last_insert_rowid();
        store
            .db
            .execute(
                "INSERT INTO command_leases(workspace,task_id,command_id) VALUES(?1,?2,?3)",
                params![task.workspace.to_str(), task.id, command],
            )
            .unwrap();
        assert!(store.trash_task(task.id).is_err());
        assert!(store.trashed_tasks(None, 50).unwrap().is_empty());
    }
    #[cfg(target_os = "macos")]
    #[test]
    fn expiry_removes_owned_records_reclaims_pages_and_preserves_user_project() {
        let (_root, mut store, task) = fixture();
        // Large saved history makes physical reclamation observable.
        for _ in 0..50 {
            store.db.execute("INSERT INTO user_messages(task_id,client_id,at_ms,text,context_bytes,status) VALUES(?1,lower(hex(randomblob(16))),0,?2,0,'applied')",params![task.id,"x".repeat(16000)]).unwrap();
        }
        store
            .db
            .execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")
            .unwrap();
        let before = fs::metadata(&store.path).unwrap().len();
        store.trash_task(task.id).unwrap();
        assert!(store.purge_expired_tasks().unwrap().is_empty());
        assert_eq!(store.trashed_tasks(None, 50).unwrap().len(), 1);
        expire(&store, task.id);
        assert!(store.purge_expired_tasks().unwrap().is_empty());
        assert!(store.trashed_tasks(None, 50).unwrap().is_empty());
        assert!(store.task(task.id).is_err());
        assert!(fs::metadata(&store.path).unwrap().len() < before);
        assert_eq!(
            fs::read_to_string(task.workspace.join("user.txt")).unwrap(),
            "keep this"
        );
        let next = store.create_task("new", &task.workspace).unwrap();
        assert!(next.id > task.id);
        let violations: i64 = store
            .db
            .query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(violations, 0);
    }
    #[cfg(target_os = "macos")]
    #[test]
    fn worktree_expiry_keeps_source_and_shared_git_history() {
        use std::process::Command;
        let (_root, mut store, task) = fixture();
        let git = |args: &[&str]| {
            assert!(Command::new("git")
                .arg("-C")
                .arg(&task.workspace)
                .args(args)
                .status()
                .unwrap()
                .success());
        };
        git(&["init", "-q"]);
        git(&["add", "user.txt"]);
        git(&[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.test",
            "commit",
            "-qm",
            "initial",
        ]);
        let managed = store.create_git_task("isolated", &task.workspace).unwrap();
        let git_info = store.git_workspace(managed.id).unwrap().unwrap();
        fs::create_dir(managed.workspace.join("node_modules")).unwrap();
        fs::write(managed.workspace.join("node_modules/ignored"), "cache").unwrap();
        fs::write(managed.workspace.join("user.txt"), "changed").unwrap();
        store.trash_task(managed.id).unwrap();
        assert!(store
            .create_task("cannot reuse trash", &managed.workspace)
            .is_err());
        store.restore_task(managed.id).unwrap();
        assert_eq!(
            fs::read_to_string(managed.workspace.join("user.txt")).unwrap(),
            "changed"
        );
        store.trash_task(managed.id).unwrap();
        expire(&store, managed.id);
        assert_eq!(store.purge_expired_tasks().unwrap(), Vec::<String>::new());
        assert!(!managed.workspace.exists());
        assert_eq!(
            fs::read_to_string(task.workspace.join("user.txt")).unwrap(),
            "keep this"
        );
        git(&["rev-parse", "--verify", &git_info.worktree.unwrap().branch]);
        assert!(store.purge_expired_tasks().unwrap().is_empty());
    }
    #[cfg(target_os = "macos")]
    #[test]
    fn replaced_worktree_is_not_deleted() {
        use std::process::Command;
        let (_root, mut store, task) = fixture();
        for args in [
            vec!["init", "-q"],
            vec!["add", "user.txt"],
            vec![
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.test",
                "commit",
                "-qm",
                "initial",
            ],
        ] {
            assert!(Command::new("git")
                .arg("-C")
                .arg(&task.workspace)
                .args(args)
                .status()
                .unwrap()
                .success());
        }
        let managed = store.create_git_task("isolated", &task.workspace).unwrap();
        store.trash_task(managed.id).unwrap();
        expire(&store, managed.id);
        let saved = managed.workspace.with_extension("saved");
        fs::rename(&managed.workspace, &saved).unwrap();
        std::os::unix::fs::symlink(&task.workspace, &managed.workspace).unwrap();
        assert!(!store.purge_expired_tasks().unwrap().is_empty());
        assert!(saved.exists());
        assert!(task.workspace.join("user.txt").exists());
        assert_eq!(store.trashed_tasks(None, 50).unwrap().len(), 1);
    }
    #[cfg(target_os = "macos")]
    #[test]
    fn gemini_cleanup_keeps_sessions_referenced_by_another_task() {
        let (_root, mut store, first) = fixture();
        let second = store.create_task("second", &first.workspace).unwrap();
        let sessions = std::path::PathBuf::from(format!("{}.gemini", store.path.display()));
        fs::create_dir(&sessions).unwrap();
        for (id, session) in [
            (first.id, "shared"),
            (first.id, "only-first"),
            (second.id, "shared"),
        ] {
            store
                .db
                .execute(
                    "INSERT INTO attempts(task_id,data) VALUES(?1,?2)",
                    params![id, r#"{"assignment":{"model":{"provider":"google"}}}"#],
                )
                .unwrap();
            let attempt = store.db.last_insert_rowid();
            store
                .db
                .execute(
                    "INSERT INTO provider_states(attempt_id,data) VALUES(?1,?2)",
                    params![
                        attempt,
                        serde_json::json!({"session_id":session}).to_string()
                    ],
                )
                .unwrap();
            fs::write(sessions.join(format!("{session}.db")), "conversation").unwrap();
        }
        store.trash_task(first.id).unwrap();
        expire(&store, first.id);
        assert!(store.purge_expired_tasks().unwrap().is_empty());
        assert!(sessions.join("shared.db").exists());
        assert!(!sessions.join("only-first.db").exists());
        store.trash_task(second.id).unwrap();
        expire(&store, second.id);
        assert!(store.purge_expired_tasks().unwrap().is_empty());
        assert!(!sessions.join("shared.db").exists());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn shared_worktree_references_block_purge_and_partial_removal_can_resume() {
        use std::process::Command;
        let (_root, mut store, task) = fixture();
        for args in [
            vec!["init", "-q"],
            vec!["add", "user.txt"],
            vec![
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.test",
                "commit",
                "-qm",
                "initial",
            ],
        ] {
            assert!(Command::new("git")
                .arg("-C")
                .arg(&task.workspace)
                .args(args)
                .status()
                .unwrap()
                .success());
        }
        let owned = store.create_git_task("owned", &task.workspace).unwrap();
        let borrower = store.create_task("borrower", &owned.workspace).unwrap();
        store.trash_task(owned.id).unwrap();
        expire(&store, owned.id);
        assert!(!store.purge_expired_tasks().unwrap().is_empty());
        assert!(owned.workspace.exists());
        store.trash_task(borrower.id).unwrap();
        expire(&store, borrower.id);
        store.purge_task(borrower.id).unwrap();
        // Simulate a crash after checkout removal, before Git removed registration.
        fs::remove_dir_all(&owned.workspace).unwrap();
        assert!(store.purge_expired_tasks().unwrap().is_empty());
        assert!(store.trashed_tasks(None, 50).unwrap().is_empty());
        assert!(task.workspace.join("user.txt").exists());
    }

    #[test]
    fn migration_preserves_legacy_omissions_and_allocates_fresh_task_ids() {
        let (root, store, task) = fixture();
        store
            .db
            .execute(
                "UPDATE timeline_heads SET omitted=1 WHERE task_id=?1",
                [task.id],
            )
            .unwrap();
        store
            .db
            .execute("DELETE FROM timeline_entries WHERE task_id=?1", [task.id])
            .unwrap();
        crate::teams::materialize_legacy_fixture(&store.db).unwrap();
        store.db.execute_batch("ALTER TABLE tasks DROP COLUMN observed_cleanup; ALTER TABLE tasks DROP COLUMN initial_delivery; DROP INDEX IF EXISTS timeline_chapters; ALTER TABLE user_messages DROP COLUMN delivery; ALTER TABLE user_messages DROP COLUMN delivered_ms; ALTER TABLE user_messages DROP COLUMN delivered_attempt_id; DROP TABLE task_model_changes; DROP TABLE task_limits; DROP TABLE team_roles; DROP TABLE role_revisions; DROP TABLE roles; DROP TABLE task_trash; DROP TRIGGER task_sequence_insert; DROP TABLE task_sequence; ALTER TABLE timeline_heads DROP COLUMN capture_start_seq; DROP TABLE workspace_files; DROP TABLE workspace_texts; DROP TABLE workspace_baselines; PRAGMA user_version=17;").unwrap();
        drop(store);
        let mut store = Store::open(&root.path().join("tasks.sqlite")).unwrap();
        let page = store.timeline(task.id, None, 100).unwrap();
        assert_eq!(page.omitted_through, Some(1));
        assert!(page.entries.is_empty());
        assert!(store.create_task("new", &task.workspace).unwrap().id > task.id);
    }

    #[test]
    fn database_opens_enable_incremental_vacuum_once() {
        let (root, store, task) = fixture();
        let pragma = |store: &Store, name| {
            store
                .db
                .pragma_query_value(None, name, |r| r.get::<_, i64>(0))
                .unwrap()
        };
        assert_eq!(pragma(&store, "auto_vacuum"), 2);
        let schema = pragma(&store, "schema_version");
        drop(store);
        let store = Store::open(&root.path().join("tasks.sqlite")).unwrap();
        assert_eq!(pragma(&store, "schema_version"), schema);
        // Recreate the pre-incremental on-disk format while preserving records.
        store
            .db
            .execute_batch("PRAGMA auto_vacuum=NONE; VACUUM;")
            .unwrap();
        assert_eq!(pragma(&store, "auto_vacuum"), 0);
        drop(store);
        let store = Store::open(&root.path().join("tasks.sqlite")).unwrap();
        assert_eq!(pragma(&store, "auto_vacuum"), 2);
        assert_eq!(store.task(task.id).unwrap().request, task.request);
        let converted = pragma(&store, "schema_version");
        drop(store);
        let store = Store::open(&root.path().join("tasks.sqlite")).unwrap();
        // VACUUM increments schema_version; unchanged means no repeated rewrite.
        assert_eq!(pragma(&store, "schema_version"), converted);
    }

    #[test]
    fn opening_foreign_database_does_not_convert_its_storage() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("foreign.sqlite");
        let db = Connection::open(&path).unwrap();
        db.execute_batch(
            "CREATE TABLE foreign_records(value TEXT); INSERT INTO foreign_records VALUES('keep');",
        )
        .unwrap();
        assert!(Store::open(&path).is_err());
        assert_eq!(
            db.pragma_query_value(None, "auto_vacuum", |r| r.get::<_, i64>(0))
                .unwrap(),
            0
        );
        assert_eq!(
            db.query_row("SELECT value FROM foreign_records", [], |r| r
                .get::<_, String>(0))
                .unwrap(),
            "keep"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn blocked_expiry_batch_does_not_starve_other_tasks() {
        let (root, mut store, first) = fixture();
        let mut blocked = vec![first.id];
        for _ in 1..50 {
            blocked.push(store.create_task("old task", &first.workspace).unwrap().id);
        }
        for id in &blocked {
            store.trash_task(*id).unwrap();
            expire(&store, *id);
        }
        let other = root.path().join("other");
        fs::create_dir(&other).unwrap();
        let unrelated = store.create_task("can expire", &other).unwrap();
        store.trash_task(unrelated.id).unwrap();
        expire(&store, unrelated.id);
        // New work in the original project blocks all fifty old tasks.
        let active = store.create_task("active", &first.workspace).unwrap();
        store
            .db
            .execute(
                "INSERT INTO commands(task_id,data) VALUES(?1,'{}')",
                [active.id],
            )
            .unwrap();
        let command = store.db.last_insert_rowid();
        store
            .db
            .execute(
                "INSERT INTO command_leases(workspace,task_id,command_id) VALUES(?1,?2,?3)",
                params![first.workspace.to_str(), active.id, command],
            )
            .unwrap();
        assert_eq!(store.purge_expired_tasks().unwrap().len(), 50);
        assert!(store
            .trashed_tasks(None, 100)
            .unwrap()
            .iter()
            .any(|t| t.task.id == unrelated.id));
        store.purge_expired_tasks().unwrap();
        let remaining = store.trashed_tasks(None, 100).unwrap();
        assert_eq!(remaining.len(), 50);
        assert!(!remaining.iter().any(|t| t.task.id == unrelated.id));
        assert!(first.workspace.join("user.txt").exists());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn incremental_reclamation_finishes_across_reopens() {
        let (root, mut store, task) = fixture();
        for _ in 0..256 {
            store.db.execute("INSERT INTO user_messages(task_id,client_id,at_ms,text,context_bytes,status) VALUES(?1,lower(hex(randomblob(16))),0,?2,0,'applied')",params![task.id,"x".repeat(16000)]).unwrap();
        }
        store.trash_task(task.id).unwrap();
        expire(&store, task.id);
        store.purge_task(task.id).unwrap();
        let free = |store: &Store| {
            store
                .db
                .pragma_query_value(None, "freelist_count", |r| r.get::<_, i64>(0))
                .unwrap()
        };
        let pending = |store: &Store| {
            store
                .db
                .query_row("SELECT reclaim_pending FROM task_sequence", [], |r| {
                    r.get::<_, i64>(0)
                })
                .unwrap()
        };
        let schema: i64 = store
            .db
            .pragma_query_value(None, "schema_version", |r| r.get(0))
            .unwrap();
        let mut previous = free(&store);
        assert!(previous > 128);
        for pass in 0..32 {
            assert!(store.purge_expired_tasks().unwrap().is_empty());
            let remaining = free(&store);
            assert!((1..=128).contains(&(previous - remaining)));
            if remaining == 0 {
                assert_eq!(pending(&store), 0);
                break;
            }
            assert!(pending(&store) > 0);
            previous = remaining;
            if pass == 0 {
                drop(store);
                store = Store::open(&root.path().join("tasks.sqlite")).unwrap();
                assert_eq!(free(&store), remaining);
                assert!(pending(&store) > 0);
            }
        }
        assert_eq!(free(&store), 0);
        assert_eq!(
            store
                .db
                .pragma_query_value(None, "schema_version", |r| r.get::<_, i64>(0))
                .unwrap(),
            schema
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn busy_checkpoint_retains_reclamation_without_waiting_for_reader() {
        let (_root, mut store, task) = fixture();
        store.trash_task(task.id).unwrap();
        expire(&store, task.id);
        store.purge_task(task.id).unwrap();
        let mut reader = Connection::open(&store.path).unwrap();
        let read = reader.transaction().unwrap();
        read.query_row("SELECT reclaim_pending FROM task_sequence", [], |r| {
            r.get::<_, i64>(0)
        })
        .unwrap();
        // Put newer content in the WAL after establishing the reader snapshot.
        store
            .db
            .execute("UPDATE task_sequence SET value=value+1", [])
            .unwrap();
        let started = std::time::Instant::now();
        assert!(!store.purge_expired_tasks().unwrap().is_empty());
        assert!(started.elapsed() < std::time::Duration::from_secs(1));
        assert!(
            store
                .db
                .query_row("SELECT reclaim_pending FROM task_sequence", [], |r| r
                    .get::<_, i64>(0))
                .unwrap()
                > 0
        );
        assert_eq!(
            store
                .db
                .pragma_query_value(None, "busy_timeout", |r| r.get::<_, i64>(0))
                .unwrap(),
            3000
        );
        store
            .db
            .execute("UPDATE task_sequence SET value=value+1", [])
            .unwrap();
        read.rollback().unwrap();
        assert!(store.purge_expired_tasks().unwrap().is_empty());
        assert_eq!(
            store
                .db
                .query_row("SELECT reclaim_pending FROM task_sequence", [], |r| r
                    .get::<_, i64>(0))
                .unwrap(),
            0
        );
    }
    #[test]
    fn purging_an_ad_hoc_task_removes_its_private_snapshot_but_keeps_roles() {
        let (_root, mut store, task) = fixture();
        let role = store
            .roles()
            .unwrap()
            .into_iter()
            .find(|r| r.definition.name == "Lead")
            .unwrap();
        let model = crate::ModelId {
            provider: "fixture".into(),
            account: "fixture".into(),
            product: "subscription".into(),
            model: "role-model".into(),
        };
        let catalog = [crate::ModelCapabilities {
            default_effort: None,
            speeds: Default::default(),
            unavailable_speeds: Default::default(),
            unavailable_efforts: Vec::new(),
            model: model.clone(),
            effort: crate::EffortSupport::ModelDefined,
        }];
        let mut definition = role.definition;
        definition.model = Some(model);
        definition.effort = Some(crate::Effort::ModelDefined);
        let role = store
            .update_role(role.reference, definition, &catalog)
            .unwrap()
            .reference;
        let ad_hoc = store
            .create_task_with_roles("ad hoc", &task.workspace, &[role], Some(role.id))
            .unwrap();
        let snapshot = ad_hoc.team.unwrap();
        store.trash_task(ad_hoc.id).unwrap();
        expire(&store, ad_hoc.id);
        store.purge_task(ad_hoc.id).unwrap();
        assert!(store.execution_snapshot(snapshot).is_err());
        assert!(store.role_revision(role).is_ok());
        assert_eq!(store.teams().unwrap().len(), 1);
        assert!(task.workspace.join("user.txt").exists());
    }
}
