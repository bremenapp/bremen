//! Recoverable task deletion. Records and the task branch stay until expiry; the
//! host removes a clean managed worktree at once, and continuing a restored task
//! recreates it. Other files remain at their original paths.
//! Expiry, or deleting from Trash, purges a task. Provider conversations,
//! snapshots and removable worktrees go before the records. The record book
//! keeps the task's call numbers. Purge reports the worktrees left behind.
use crate::store;
use crate::store::Store;
use crate::Task;
use anyhow::{ensure, Context, Result};
use rusqlite::{params, Connection, TransactionBehavior};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
#[cfg(target_os = "macos")]
use std::time::{Duration, Instant};

pub const RETENTION_MS: i64 = 30 * 24 * 60 * 60 * 1000;
// Product decision: return freed pages for at most 100 ms per maintenance
// pass, in 128-page (512 KiB) steps. One step per pass took hours to return a
// large purge; this budget returns tens of megabytes per pass on an SSD and
// still bounds how long a slow disk keeps the pass busy. Each step writes its
// moved pages to the write-ahead log, which a reader can keep from being
// checkpointed, so during reclamation this budget, not JOURNAL_SIZE_LIMIT,
// bounds the log's peak size; the limit applies once the log resets.
#[cfg(target_os = "macos")]
const RECLAIM_BUDGET: Duration = Duration::from_millis(100);

/// What one maintenance pass did.
#[cfg(target_os = "macos")]
#[derive(Debug, Default)]
pub struct Purge {
    /// What the pass could not remove, one entry each; the rest still ran.
    pub errors: Vec<String>,
    /// Whether the pass removed any trashed task. A pass that returns an
    /// error removed none.
    pub purged: bool,
    /// Checkouts left behind by tasks whose records were permanently deleted.
    pub kept_worktrees: Vec<PathBuf>,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
pub struct TrashCursor {
    pub deleted_ms: i64,
    pub task_id: i64,
}

#[derive(Serialize)]
pub struct TrashedTask {
    pub task: Task,
    pub title: Option<String>,
    /// The folder the user picked, shown on the row like the sidebar's group.
    pub project: PathBuf,
    /// The task ran in a folder Bremen made for it, not the user's.
    pub no_folder: bool,
    pub deleted_ms: i64,
    pub expires_ms: i64,
    pub purging: bool,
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

const OTHER_TASK_RUNS: &str =
    "Another task is running in this folder. Move this task to Trash after it finishes.";

fn stopped(db: &Connection, id: i64, workspace: &Path) -> Result<()> {
    let leased: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM leases WHERE task_id=?1)",
        [id],
        |r| r.get(0),
    )?;
    ensure!(
        !leased,
        "Confirm execution has stopped before moving the task to Trash"
    );
    #[cfg(target_os = "macos")]
    crate::terminal::ensure_workspace_idle(workspace)?;
    store::workspace_writers_free(db, workspace)
}

impl Store {
    /// Refuse Trash while another task runs in the folder or a restore there
    /// is unfinished. The host checks this before it stops the task, so a
    /// refusal leaves the task's own run and terminal alone; `trash_task`
    /// checks again once they have stopped.
    pub fn ensure_trash_allowed(&self, id: i64) -> Result<()> {
        let task = store::task(&self.db, id)?;
        store::other_executions_free(&self.db, &task.workspace, Some(id)).map_err(|error| {
            if error.is::<store::WorkspaceBusy>() {
                anyhow::anyhow!(OTHER_TASK_RUNS)
            } else {
                error
            }
        })?;
        #[cfg(target_os = "macos")]
        crate::git_workspace::ensure_no_workspace_restore(&self.db, &task.workspace, None)?;
        Ok(())
    }

    pub fn trash_task(&mut self, id: i64) -> Result<()> {
        self.move_to_trash(id, false)
    }

    /// Only for a new task cancelled before its first run.
    pub fn cancel_new_task(&mut self, id: i64) -> Result<()> {
        self.move_to_trash(id, true)
    }

    fn move_to_trash(&mut self, id: i64, cancelled: bool) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let task = store::task(&tx, id)?;
        stopped(&tx, id, &task.workspace)?;
        if cancelled {
            crate::attachment::return_initial(&tx, id)?;
        }
        let deleted = store::now()?;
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

    pub fn trashed_tasks(
        &self,
        before: Option<TrashCursor>,
        limit: usize,
    ) -> Result<Vec<TrashedTask>> {
        ensure!((1..=100).contains(&limit), "Invalid Trash page size");
        let tx = self.db.unchecked_transaction()?;
        let before = before.unwrap_or(TrashCursor {
            deleted_ms: i64::MAX,
            task_id: i64::MAX,
        });
        let mut q = tx.prepare("SELECT d.task_id,d.deleted_ms,d.expires_ms,d.purging,coalesce(t.title,f.title) FROM task_trash d LEFT JOIN task_details t ON t.task_id=d.task_id LEFT JOIN orchestration_facts f ON f.task_id=d.task_id WHERE (d.deleted_ms,d.task_id)<(?1,?2) ORDER BY d.deleted_ms DESC,d.task_id DESC LIMIT ?3")?;
        let result = q
            .query_map(
                params![before.deleted_ms, before.task_id, limit as i64],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                    ))
                },
            )?
            .map(|row| {
                let (id, deleted_ms, expires_ms, purging, title) = row?;
                let task = store::task_including_trash(&tx, id)?;
                Ok(TrashedTask {
                    project: crate::git_workspace::project(&tx, &task)?,
                    no_folder: tx.query_row(
                        "SELECT EXISTS(SELECT 1 FROM chat_workspaces WHERE task_id=?1)",
                        [id],
                        |r| r.get(0),
                    )?,
                    task,
                    title,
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
            params![id, store::now()?],
        )?;
        ensure!(
            changed == 1,
            "The recovery period has expired or cleanup has already started"
        );
        tx.commit()?;
        Ok(())
    }

    /// Only forget read marks after purge. Archived and recoverable tasks
    /// still have rows even though Home does not list them.
    pub fn missing_task_ids(&self, ids: &[i64]) -> Result<Vec<i64>> {
        let mut query = self.db.prepare(
            "SELECT value FROM json_each(?1) WHERE NOT EXISTS (SELECT 1 FROM tasks WHERE id=value)",
        )?;
        let rows = query.query_map([serde_json::to_string(ids)?], |row| row.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Delete now instead of after the recovery period: bring the expiry
    /// forward so the next maintenance pass purges it. `None` empties Trash.
    /// An expired task can no longer be restored.
    pub fn expire_trashed(&mut self, task_id: Option<i64>) -> Result<()> {
        let changed = self.db.execute(
            "UPDATE task_trash SET expires_ms=min(expires_ms,?2) WHERE (?1 IS NULL OR task_id=?1) AND purging=0",
            params![task_id, store::now()?],
        )?;
        ensure!(
            task_id.is_none() || changed == 1,
            "This task is not in Trash or is already being removed"
        );
        Ok(())
    }

    #[cfg(any(test, feature = "test-support"))]
    /// Retry incomplete purges after a crash. Mark before filesystem work so
    /// restore can never race deletion. A failed cleanup keeps all database data.
    #[cfg(target_os = "macos")]
    pub fn purge_expired_tasks(&mut self) -> Result<Vec<String>> {
        Ok(self.purge_expired_tasks_while(&[], || true)?.errors)
    }

    /// Stop between tasks when the app closes; finish an in-flight Git removal.
    #[cfg(target_os = "macos")]
    pub fn purge_expired_tasks_while(
        &mut self,
        clients: &[crate::providers::Client],
        keep_running: impl Fn() -> bool,
    ) -> Result<Purge> {
        let mut purge = Purge::default();
        if let Err(e) = self.purge_abandoned_attachments(&mut purge.errors) {
            purge.errors.push(format!("Attachment cleanup: {e:#}"));
        }
        let ids = {
            let mut q = self.db.prepare("SELECT task_id FROM task_trash WHERE expires_ms<=?1 ORDER BY last_cleanup_ms,task_id LIMIT 50")?;
            let ids = q
                .query_map([store::now()?], |r| r.get::<_, i64>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            ids
        };
        for id in ids {
            if !keep_running() {
                return Ok(purge);
            }
            match self.purge_task_with_clients(id, clients) {
                Ok(Some(kept)) => {
                    purge.purged = true;
                    purge.kept_worktrees.extend(kept);
                }
                Ok(None) => {}
                Err(e) => purge.errors.push(format!("Task {id} cleanup: {e:#}")),
            }
        }
        // Report this as a pass problem, as below, so the caller still learns
        // whether the pass removed a task.
        let reclaim: i64 =
            match self
                .db
                .query_row("SELECT reclaim_pending FROM task_sequence", [], |r| {
                    r.get(0)
                }) {
                Ok(reclaim) => reclaim,
                Err(e) => {
                    purge.errors.push(format!("Storage reclamation: {e:#}"));
                    return Ok(purge);
                }
            };
        if reclaim > 0 && keep_running() {
            // Bound each maintenance pass without rewriting retained history.
            // Unfinished batches and busy readers retain the durable retry flag.
            let result = (|| -> Result<()> {
                let free = |db: &Connection| -> Result<i64> {
                    Ok(db.pragma_query_value(None, "freelist_count", |r| r.get(0))?)
                };
                let started = Instant::now();
                let mut remaining = free(&self.db)?;
                {
                    let mut step = self.db.prepare("PRAGMA incremental_vacuum(128)")?;
                    // Each step commits alone, so other writers run between steps.
                    // A file without incremental auto-vacuum frees nothing; stop then.
                    while remaining > 0 && started.elapsed() < RECLAIM_BUDGET && keep_running() {
                        // SQLite emits a row for each reclaimed page; consume the
                        // statement to completion so this step reaches its limit.
                        let mut rows = step.query([])?;
                        while rows.next()?.is_some() {}
                        #[cfg(test)]
                        tests::RECLAIM_STEPPED.set(true);
                        let next = free(&self.db)?;
                        if next >= remaining {
                            break;
                        }
                        remaining = next;
                    }
                }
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
                purge.errors.push(format!("Storage reclamation: {e:#}"));
            }
        }
        Ok(purge)
    }

    #[cfg(target_os = "macos")]
    fn purge_task_with_clients(
        &mut self,
        id: i64,
        clients: &[crate::providers::Client],
    ) -> Result<Option<Vec<PathBuf>>> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let task = store::task_including_trash(&tx, id)?;
        tx.execute(
            "UPDATE task_trash SET last_cleanup_ms=?2 WHERE task_id=?1",
            params![id, store::now()?],
        )?;
        let ready = stopped(&tx, id, &task.workspace)
            .and_then(|()| crate::git_workspace::ensure_removable(&tx, id));
        if let Err(error) = ready {
            // Keep this retry behind unvisited tasks even when a writer still
            // owns the folder. A blocked batch must not starve later expiry.
            // A workspace the purge could never remove is refused before
            // the provider conversations and files are deleted.
            tx.commit()?;
            return Err(error);
        }
        let changed = tx.execute(
            "UPDATE task_trash SET purging=1 WHERE task_id=?1 AND expires_ms<=?2",
            params![id, store::now()?],
        )?;
        // A concurrent restore won before we acquired the write transaction.
        if changed == 0 {
            return Ok(None);
        }
        tx.commit()?;
        // Keep connection records and the workspace until the official
        // provider cleanup succeeds. A retry can safely repeat partial work.
        crate::providers::conversations::purge(self, id, &task.workspace, clients)?;
        self.purge_task_attachments(id)?;
        self.remove_workspace_snapshots(id)?;
        let kept = self.remove_trashed_git_workspace(id)?;
        self.remove_trashed_chat_workspace(id)?;
        crate::providers::conversations::remove_profiles(self, id)?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let composition = task.crew;
        // Numbers stay in the record book; the task's text and files go.
        crate::record_book::keep(&tx, id)?;
        let attempts = {
            let mut query = tx.prepare("SELECT id FROM attempts WHERE task_id=?1")?;
            let rows = query
                .query_map([id], |r| r.get::<_, i64>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            rows
        };
        for table in [
            "usage",
            "speed_observations",
            "prompt_inputs",
            "processes",
            "provider_states",
        ] {
            tx.execute(&format!("DELETE FROM {table} WHERE attempt_id IN (SELECT id FROM attempts WHERE task_id=?1)"), [id])?;
        }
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
        // Old development databases may still contain retired orchestration
        // tables. Delete only this trashed task's rows before their FK targets.
        for table in ["shared_notes", "task_plans"] {
            let exists: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name=?1)",
                [table],
                |row| row.get(0),
            )?;
            if exists {
                tx.execute(&format!("DELETE FROM {table} WHERE task_id=?1"), [id])?;
            }
        }
        // Order follows foreign keys; shared crews and provider observations stay.
        for table in [
            "agent_tools",
            "blocking_problems",
            "events",
            "verifications",
            "checkpoints",
            "attempts",
            "orchestrations",
            "user_messages",
            "timeline_entries",
            "timeline_heads",
            "thread_items",
            "thread_rows",
            "thread_facts",
            "thread_heads",
            "git_workspaces",
            "chat_workspaces",
            "task_limits",
            "task_model_changes",
            "task_quota_grants",
            "task_saved_teams",
            "task_teams",
            "task_account_labels",
            "task_trash",
        ] {
            tx.execute(&format!("DELETE FROM {table} WHERE task_id=?1"), [id])?;
        }
        // Save team clears private_task, so shared roles and their history stay.
        tx.execute("DELETE FROM role_revisions WHERE role_id IN (SELECT id FROM roles WHERE private_task=?1)", [id])?;
        tx.execute("DELETE FROM roles WHERE private_task=?1", [id])?;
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
        crate::supervisor::Claim::forget(self, &attempts);
        Ok(Some(kept))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CrewSelection;
    use crate::TaskState;
    use std::fs;
    thread_local! {
        /// Set after each reclamation step, so a test can stop the pass there.
        pub(super) static RECLAIM_STEPPED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }
    fn fixture() -> (tempfile::TempDir, Store, Task) {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("project");
        fs::create_dir(&workspace).unwrap();
        fs::write(workspace.join("user.txt"), "keep this").unwrap();
        let mut store = Store::open(&root.path().join("tasks.sqlite")).unwrap();
        let task = store.create_task("user task", &workspace).unwrap();
        (root, store, task)
    }
    #[test]
    fn trash_pages_follow_deletion_time_even_after_restoring_the_boundary() {
        let (_root, mut store, first) = fixture();
        let second = store.create_task("second", &first.workspace).unwrap();
        let third = store.create_task("third", &first.workspace).unwrap();
        for id in [second.id, third.id, first.id] {
            store.trash_task(id).unwrap();
        }
        store
            .db
            .execute(
                "UPDATE task_trash SET deleted_ms=CASE WHEN task_id=?1 THEN 200 ELSE 100 END",
                [first.id],
            )
            .unwrap();
        let rows = store.trashed_tasks(None, 2).unwrap();
        assert_eq!(
            rows.iter().map(|row| row.task.id).collect::<Vec<_>>(),
            [first.id, third.id]
        );
        let cursor = TrashCursor {
            deleted_ms: rows[1].deleted_ms,
            task_id: rows[1].task.id,
        };
        store.restore_task(third.id).unwrap();
        let rest = store.trashed_tasks(Some(cursor), 2).unwrap();
        assert_eq!(rest.len(), 1);
        assert_eq!(rest[0].task.id, second.id);
    }

    fn expire(store: &Store, id: i64) {
        store
            .db
            .execute("UPDATE task_trash SET expires_ms=0 WHERE task_id=?1", [id])
            .unwrap();
    }
    #[cfg(target_os = "macos")]
    fn chat(store: &mut Store) -> Task {
        let crew = CrewSelection::Saved {
            crew: store.default_crew().unwrap().reference,
        };
        store
            .create_chat_task_notified("chat", &crew, &crate::TaskSettings::default(), |_| {})
            .unwrap()
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn purging_a_task_removes_only_its_private_roles() {
        let (_root, mut store, task) = fixture();
        let before = store.roles().unwrap();
        let mut definition = before[0].definition.clone();
        definition.name = "Temporary".into();
        definition.model = None;
        let private = store.create_role(definition, &[]).unwrap();
        store
            .db
            .execute(
                "UPDATE roles SET private_task=?1 WHERE id=?2",
                rusqlite::params![task.id, private.reference.id],
            )
            .unwrap();
        assert_eq!(store.roles().unwrap(), before);
        store.trash_task(task.id).unwrap();
        expire(&store, task.id);
        store.purge_task_with_clients(task.id, &[]).unwrap();
        assert!(store.role_revision(private.reference).is_err());
        assert_eq!(store.roles().unwrap(), before);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn expired_task_removes_legacy_note_and_plan_rows() {
        let (_root, mut store, task) = fixture();
        store.db.execute_batch("CREATE TABLE shared_notes(task_id INTEGER REFERENCES tasks(id),data TEXT); CREATE TABLE task_plans(task_id INTEGER REFERENCES tasks(id),data TEXT);").unwrap();
        for table in ["shared_notes", "task_plans"] {
            store
                .db
                .execute(
                    &format!("INSERT INTO {table}(task_id,data) VALUES(?1,'old record')"),
                    [task.id],
                )
                .unwrap();
        }
        store.trash_task(task.id).unwrap();
        expire(&store, task.id);
        store.purge_task_with_clients(task.id, &[]).unwrap();
        assert!(store.trashed_tasks(None, 50).unwrap().is_empty());
        assert!(task.workspace.join("user.txt").exists());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn trash_lists_the_title_the_user_gave() {
        let (_root, mut store, task) = fixture();
        store.rename_task(task.id, "Renamed").unwrap();
        store.trash_task(task.id).unwrap();
        let rows = store.trashed_tasks(None, 50).unwrap();
        assert_eq!(rows[0].title.as_deref(), Some("Renamed"));
    }

    #[test]
    fn deleting_from_trash_expires_now_and_cannot_be_restored() {
        let (_root, mut store, task) = fixture();
        let other = store.create_task("other", &task.workspace).unwrap();
        let active = store.create_task("active", &task.workspace).unwrap();
        assert!(
            store.expire_trashed(Some(active.id)).is_err(),
            "Only a trashed task"
        );
        store.trash_task(task.id).unwrap();
        store.trash_task(other.id).unwrap();
        store.expire_trashed(Some(task.id)).unwrap();
        assert!(store.restore_task(task.id).is_err());
        assert_eq!(store.purge_expired_tasks().unwrap(), Vec::<String>::new());
        let left: Vec<_> = store
            .trashed_tasks(None, 50)
            .unwrap()
            .into_iter()
            .map(|t| t.task.id)
            .collect();
        store.set_task_archived(active.id, true).unwrap();
        assert_eq!(
            store
                .missing_task_ids(&[task.id, other.id, active.id])
                .unwrap(),
            [task.id]
        );
        assert_eq!(left, [other.id], "Only the deleted task is purged");
        assert!(store.expire_trashed(Some(task.id)).is_err());
        store.expire_trashed(None).unwrap();
        store.purge_expired_tasks().unwrap();
        assert!(store.trashed_tasks(None, 50).unwrap().is_empty());
        assert!(store.task(active.id).is_ok());
        assert!(task.workspace.join("user.txt").exists());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn chat_expiry_removes_only_owned_workspace_and_restoration_preserves_files() {
        let (root, mut store, external) = fixture();
        let task = chat(&mut store);
        fs::write(task.workspace.join("artifact"), "keep until expiry").unwrap();
        store.trash_task(task.id).unwrap();
        assert!(store.create_task("reuse", &task.workspace).is_err());
        store.purge_task_with_clients(task.id, &[]).unwrap();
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
        store.purge_task_with_clients(task.id, &[]).unwrap();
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
        store.purge_task_with_clients(legacy.id, &[]).unwrap();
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
        assert!(store.purge_task_with_clients(task.id, &[]).is_err());
        assert!(task.workspace.exists());
        drop(lock);
        // Simulate a crash after file cleanup but before deleting database records.
        store.remove_trashed_chat_workspace(task.id).unwrap();
        assert!(!task.workspace.exists());
        assert!(external.workspace.join("user.txt").exists());
        store.purge_task_with_clients(task.id, &[]).unwrap();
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
            assert!(
                store.purge_task_with_clients(task.id, &[]).is_err(),
                "{case}"
            );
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
    #[cfg(target_os = "macos")]
    #[test]
    fn unconfirmed_writer_blocks_trash() {
        let (_root, mut store, task) = fixture();
        crate::supervisor::tests::try_admit(&mut store, task.id).unwrap();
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
    fn expiry_removes_the_purged_calls_free_process_locks() {
        use std::os::fd::AsRawFd;
        let (_root, mut store, task) = fixture();
        let mut ids = Vec::new();
        for _ in 0..2 {
            store
                .db
                .execute(
                    "INSERT INTO attempts(task_id,data) VALUES(?1,?2)",
                    params![
                        task.id,
                        r#"{"assignment":{"model":{"provider":"google","account":"fixture"}}}"#
                    ],
                )
                .unwrap();
            ids.push(store.db.last_insert_rowid());
        }
        let locks = store.path.with_extension("process-locks");
        fs::create_dir_all(&locks).unwrap();
        let lock = |id: i64| locks.join(format!("{id}.lock"));
        for id in &ids {
            fs::write(lock(*id), "").unwrap();
        }
        let held = fs::File::open(lock(ids[1])).unwrap();
        // SAFETY: the File owns a live descriptor for this call.
        let locked = unsafe { libc::flock(held.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        assert_eq!(locked, 0);
        store.trash_task(task.id).unwrap();
        expire(&store, task.id);
        assert!(store.purge_expired_tasks().unwrap().is_empty());
        assert!(store.task(task.id).is_err());
        assert!(!lock(ids[0]).exists(), "A free lock goes with its call");
        assert!(lock(ids[1]).exists(), "A lock someone holds stays");
    }
    #[cfg(target_os = "macos")]
    #[test]
    fn worktree_expiry_keeps_dirty_checkout_source_and_shared_git_history() {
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
        assert_eq!(
            fs::read_to_string(managed.workspace.join("user.txt")).unwrap(),
            "changed"
        );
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
    fn antigravity_legacy_snapshot_cleanup_keeps_shared_sessions() {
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
                    params![
                        id,
                        r#"{"assignment":{"model":{"provider":"google","account":"fixture"}}}"#
                    ],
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
    fn antigravity_cleanup_removes_only_the_expired_tasks_profiles() {
        use sha2::{Digest, Sha256};
        let (_root, mut store, first) = fixture();
        let second = store.create_task("second", &first.workspace).unwrap();
        let storage = std::path::PathBuf::from(format!("{}.gemini", store.path.display()));
        let account = storage.join(format!("{:x}", Sha256::digest(b"fixture")));
        for task in [&first, &second] {
            store
                .db
                .execute(
                    "INSERT INTO attempts(task_id,data) VALUES(?1,?2)",
                    params![
                        task.id,
                        r#"{"assignment":{"model":{"provider":"google","account":"fixture"}}}"#
                    ],
                )
                .unwrap();
            let profile = account.join(task.id.to_string()).join("profile");
            fs::create_dir_all(profile.join("arbitrary-provider-layout/child")).unwrap();
            fs::write(
                profile.join("arbitrary-provider-layout/child/data"),
                "conversation",
            )
            .unwrap();
            std::os::unix::fs::symlink(&first.workspace, profile.join("user-config")).unwrap();
        }
        // An interrupted setup may have no provider state; its data still expires.
        store.trash_task(first.id).unwrap();
        assert!(store.purge_expired_tasks().unwrap().is_empty());
        assert!(account.join(first.id.to_string()).exists());
        store.restore_task(first.id).unwrap();
        assert!(account.join(first.id.to_string()).exists());
        store.trash_task(first.id).unwrap();
        expire(&store, first.id);
        // A replaced task root must not redirect cleanup to personal storage.
        let task_root = account.join(first.id.to_string());
        let original = account.join("held-original");
        fs::rename(&task_root, &original).unwrap();
        std::os::unix::fs::symlink(&first.workspace, &task_root).unwrap();
        assert_eq!(store.purge_expired_tasks().unwrap().len(), 1);
        assert!(first.workspace.join("user.txt").exists());
        assert!(store.trashed_tasks(None, 50).unwrap()[0].purging);
        fs::remove_file(&task_root).unwrap();
        fs::rename(&original, &task_root).unwrap();
        assert!(store.purge_expired_tasks().unwrap().is_empty());
        assert!(!account.join(first.id.to_string()).exists());
        assert!(account.join(second.id.to_string()).exists());
        assert!(first.workspace.join("user.txt").exists());
        store.trash_task(second.id).unwrap();
        expire(&store, second.id);
        assert!(store.purge_expired_tasks().unwrap().is_empty());
        assert!(!account.join(second.id.to_string()).exists());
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
        store.purge_task_with_clients(borrower.id, &[]).unwrap();
        // Simulate a crash after checkout removal, before Git removed registration.
        fs::remove_dir_all(&owned.workspace).unwrap();
        assert!(store.purge_expired_tasks().unwrap().is_empty());
        assert!(store.trashed_tasks(None, 50).unwrap().is_empty());
        assert!(task.workspace.join("user.txt").exists());
    }

    #[test]
    fn database_opens_keep_incremental_vacuum() {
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
        // VACUUM increments schema_version; unchanged means no rewrite on reopen.
        assert_eq!(pragma(&store, "schema_version"), schema);
        assert_eq!(pragma(&store, "auto_vacuum"), 2);
        assert_eq!(store.task(task.id).unwrap().request, task.request);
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
    fn trash_waits_for_another_task_running_in_the_folder() {
        let (_root, mut store, task) = fixture();
        // Its own run does not block the check; the host stops it first.
        crate::supervisor::tests::try_admit(&mut store, task.id).unwrap();
        store.ensure_trash_allowed(task.id).unwrap();
        let idle = store.create_task("idle", &task.workspace).unwrap();
        assert_eq!(
            store.ensure_trash_allowed(idle.id).unwrap_err().to_string(),
            OTHER_TASK_RUNS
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
        crate::supervisor::tests::try_admit(&mut store, active.id).unwrap();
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

    #[test]
    fn a_log_that_a_long_reader_grew_shrinks_once_it_resets() {
        let (_root, store, task) = fixture();
        let wal = || {
            fs::metadata(store.path.with_extension("sqlite-wal"))
                .unwrap()
                .len()
        };
        let reader = Connection::open(&store.path).unwrap();
        reader
            .execute_batch("BEGIN; SELECT count(*) FROM tasks;")
            .unwrap();
        for _ in 0..800 {
            store.db.execute("INSERT INTO user_messages(task_id,client_id,at_ms,text,context_bytes,status) VALUES(?1,lower(hex(randomblob(16))),0,?2,0,'applied')",params![task.id,"x".repeat(16000)]).unwrap();
        }
        let grown = wal();
        assert!(grown > 3 * store::JOURNAL_SIZE_LIMIT as u64);
        drop(reader);
        // The next commit checkpoints the log; the one after resets it.
        for _ in 0..2 {
            store
                .db
                .execute("UPDATE task_sequence SET value=value+1", [])
                .unwrap();
        }
        assert!(wal() <= store::JOURNAL_SIZE_LIMIT as u64);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn reclamation_runs_in_steps_until_done_and_resumes_after_reopen() {
        let (root, mut store, task) = fixture();
        for _ in 0..256 {
            store.db.execute("INSERT INTO user_messages(task_id,client_id,at_ms,text,context_bytes,status) VALUES(?1,lower(hex(randomblob(16))),0,?2,0,'applied')",params![task.id,"x".repeat(16000)]).unwrap();
        }
        store.trash_task(task.id).unwrap();
        expire(&store, task.id);
        store.purge_task_with_clients(task.id, &[]).unwrap();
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
        let previous = free(&store);
        assert!(previous > 128);
        // Closing the app after the first step leaves the rest for later.
        RECLAIM_STEPPED.set(false);
        let purge = store
            .purge_expired_tasks_while(&[], || !RECLAIM_STEPPED.get())
            .unwrap();
        assert!(purge.errors.is_empty());
        let remaining = free(&store);
        assert_eq!(previous - remaining, 128);
        assert!(pending(&store) > 0);
        drop(store);
        store = Store::open(&root.path().join("tasks.sqlite")).unwrap();
        assert_eq!(free(&store), remaining);
        assert!(pending(&store) > 0);
        // Slow disks can exhaust the budget before the last step.
        let mut before = remaining;
        loop {
            let started = Instant::now();
            assert!(store.purge_expired_tasks().unwrap().is_empty());
            let elapsed = started.elapsed();
            let after = free(&store);
            if after == 0 {
                break;
            }
            assert!(after < before);
            assert!(elapsed >= RECLAIM_BUDGET);
            assert!(pending(&store) > 0);
            before = after;
        }
        assert_eq!(pending(&store), 0);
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
        store.purge_task_with_clients(task.id, &[]).unwrap();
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
    fn purging_a_task_whose_team_was_saved_keeps_the_saved_team() {
        let (_root, mut store, task) = fixture();
        let saved = store.save_task_team(task.id, "Kept".into()).unwrap();
        store.trash_task(task.id).unwrap();
        expire(&store, task.id);
        store.purge_task_with_clients(task.id, &[]).unwrap();
        assert!(store.task(task.id).is_err());
        assert!(store
            .saved_crews()
            .unwrap()
            .iter()
            .any(|c| c.reference.id == saved.reference.id));
    }

    #[test]
    fn purging_an_ad_hoc_task_removes_its_private_snapshot_but_keeps_roles() {
        let (_root, mut store, task) = fixture();
        let teams = store.saved_crews().unwrap().len();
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
        let snapshot = ad_hoc.crew.unwrap();
        store.trash_task(ad_hoc.id).unwrap();
        expire(&store, ad_hoc.id);
        store.purge_task_with_clients(ad_hoc.id, &[]).unwrap();
        assert!(store.crew_revision(snapshot).is_err());
        assert!(store.role_revision(role).is_ok());
        assert_eq!(store.saved_crews().unwrap().len(), teams);
        assert!(task.workspace.join("user.txt").exists());
    }
}
