//! Explicit retry of an interrupted checkout. The user confirms a token over the
//! checked record and commit; the retry then gives the task a new path and
//! branch. An empty, unregistered preparation is discarded. Other records stay
//! in `git_workspace_retries`, which also lists a
//! checkout that a continuation after a merge left in place, until a purge
//! removes those checkouts with the task. The commit to check out is kept apart
//! from `source_head`, the base of the task's whole diff.
use super::workspace::{
    delete_start_branch, ensure_unshared, identity, load, metadata, relative, remove_if_empty,
    retired_commit, save, validate,
};
use super::{GitCreationControl, GitCreationPhase, Lock};
use crate::{store, GitWorkspacePhase, Store, Task};
use anyhow::{ensure, Context, Result};
use rusqlite::{params, Connection, TransactionBehavior};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::path::PathBuf;

#[derive(Clone, Debug, Serialize)]
pub struct WorkspaceRetry {
    pub token: String,
    pub preserved_path: Option<PathBuf>,
    pub checkout_commit: String,
    pub previous_branch: Option<String>,
}
#[derive(Clone, Debug, Serialize)]
pub struct WorkspaceRetryInfo {
    pub retry: Option<WorkspaceRetry>,
    pub preserved_paths: Vec<PathBuf>,
}
pub(crate) fn install(db: &Connection) -> Result<()> {
    db.execute_batch("CREATE TABLE IF NOT EXISTS git_workspace_retries(id INTEGER PRIMARY KEY,task_id INTEGER NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,previous TEXT NOT NULL);")?;
    Ok(())
}
/// Record a checkout whose folder stays on disk after the task moved on, so
/// `preserved_paths` can name it.
pub(super) fn keep_previous(db: &Connection, previous: &crate::GitWorkspace) -> Result<()> {
    db.execute(
        "INSERT INTO git_workspace_retries(task_id,previous) VALUES(?1,?2)",
        params![previous.task_id, store::encode(previous)?],
    )?;
    Ok(())
}
/// The checkouts the task moved away from, oldest first, with their row ids.
pub(super) fn previous(db: &Connection, task_id: i64) -> Result<Vec<(i64, crate::GitWorkspace)>> {
    let mut query =
        db.prepare("SELECT id,previous FROM git_workspace_retries WHERE task_id=?1 ORDER BY id")?;
    let rows = query
        .query_map([task_id], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
        })?
        .map(|row| {
            let (id, data) = row?;
            Ok((id, store::decode(data)?))
        })
        .collect();
    rows
}
pub(super) fn save_previous(db: &Connection, row: i64, value: &crate::GitWorkspace) -> Result<()> {
    db.execute(
        "UPDATE git_workspace_retries SET previous=?2 WHERE id=?1",
        params![row, store::encode(value)?],
    )?;
    Ok(())
}
// Only an empty folder from a failed initial preparation can be discarded.
// A checkout or restore may contain edits, including ignored files.
fn unused(db: &Connection, value: &crate::GitWorkspace, manager: &std::path::Path) -> bool {
    value.phase == GitWorkspacePhase::Preparing
        && !value.retired
        && value.worktree.is_none()
        && value.directory.parent() == Some(manager)
        && value.directory.file_name().and_then(|n| n.to_str()) == Some(value.owner_token.as_str())
        && ensure_unshared(db, value).is_ok()
        && crate::terminal::ensure_workspace_idle(&value.directory).is_ok()
        && match std::fs::read_dir(&value.directory) {
            Ok(mut entries) => {
                entries.next().is_none()
                    && identity(&value.directory).is_ok_and(|id| id == value.directory_identity)
            }
            Err(error) => {
                error.kind() == std::io::ErrorKind::NotFound
                    && std::fs::symlink_metadata(&value.directory)
                        .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
            }
        }
}

impl Store {
    pub fn workspace_retry_info(&self, task_id: i64) -> Result<WorkspaceRetryInfo> {
        self.task(task_id)?;
        crate::trash::ensure_active(&self.db, task_id)?;
        let lock = Lock::acquire(self)?;
        let previous = previous(&self.db, task_id)?
            .into_iter()
            .map(|(_, value)| value.directory)
            .collect();
        let Some(value) = load(&self.db, task_id)? else {
            return Ok(WorkspaceRetryInfo {
                retry: None,
                preserved_paths: previous,
            });
        };
        let retry = if matches!(
            value.phase,
            GitWorkspacePhase::Preparing | GitWorkspacePhase::Restoring
        ) {
            store::workspace_writers_free(&self.db, &value.directory)?;
            let exists = value.directory.try_exists()?;
            // A restore that stopped before it was sealed has not recorded the
            // folder Git made, so there is no identity to compare yet.
            if exists && !value.retired {
                ensure!(
                    identity(&value.directory)? == value.directory_identity,
                    "The partial worktree directory changed. Inspect it before retrying."
                );
                if value.worktree.is_some() {
                    validate(&value)?;
                }
            } else if !exists {
                // Git deletes the folder it made when `worktree add` fails, so
                // a preparation it never registered may have none.
                ensure!(
                    (value.retired && value.phase == GitWorkspacePhase::Restoring)
                        || (value.phase == GitWorkspacePhase::Preparing
                            && value.worktree.is_none()),
                    "The partial worktree directory is missing"
                );
            }
            if let Some(worktree) = &value.worktree {
                ensure!(
                    identity(&worktree.common_directory)? == worktree.common_identity,
                    "The source Git repository changed"
                );
            }
            // Before the seal the branch is the newest record of the task's
            // work; after it `checkout_commit` is what the checkout was given.
            let commit = if value.retired {
                retired_commit(&lock, &value)?.0
            } else {
                let commit = value
                    .checkout_commit
                    .clone()
                    .unwrap_or_else(|| value.source_head.clone());
                metadata(
                    &lock,
                    &value.source,
                    false,
                    &["cat-file", "-e", &format!("{commit}^{{commit}}")],
                )?;
                commit
            };
            let token = format!(
                "{:x}",
                Sha256::digest(serde_json::to_vec(&(&value, &commit))?)
            );
            Some(WorkspaceRetry {
                token,
                preserved_path: (exists
                    && !unused(&self.db, &value, &self.path.with_extension("workspaces")))
                .then_some(value.directory),
                checkout_commit: commit,
                previous_branch: value.worktree.map(|w| w.branch),
            })
        } else {
            None
        };
        Ok(WorkspaceRetryInfo {
            retry,
            preserved_paths: previous,
        })
    }
    /// Explicit retry always allocates a new checkout. No old path, branch,
    /// index, registration or partial file is removed or overwritten.
    pub fn retry_git_workspace(
        &mut self,
        task_id: i64,
        expected: &str,
        control: &GitCreationControl,
    ) -> Result<Task> {
        let preview = self
            .workspace_retry_info(task_id)?
            .retry
            .context("This worktree no longer needs a retry")?;
        ensure!(
            preview.token == expected,
            "The worktree retry changed. Review it again."
        );
        let mut lock = Lock::acquire_waiting(self)?;
        lock.creation = Some(control.clone());
        control.check()?;
        let old = load(&self.db, task_id)?.context("The worktree record is missing")?;
        ensure!(
            format!(
                "{:x}",
                Sha256::digest(serde_json::to_vec(&(&old, &preview.checkout_commit))?)
            ) == expected,
            "The worktree retry changed. Review it again."
        );
        let entries = metadata(
            &lock,
            &old.source,
            false,
            &["ls-tree", "-r", "-z", &preview.checkout_commit],
        )?;
        let selected = entries
            .split(|b| *b == 0)
            .filter(|e| !e.is_empty())
            .map(|e| {
                ensure!(
                    !e.starts_with(b"160000 "),
                    "Submodule workspaces are not supported yet"
                );
                let split = e
                    .iter()
                    .position(|b| *b == b'\t')
                    .context("Invalid Git tree entry")?;
                relative(&e[split + 1..])
            })
            .collect::<Result<Vec<_>>>()?;
        let manager = self.path.with_extension("workspaces").canonicalize()?;
        let directory = tempfile::Builder::new()
            .prefix("task-")
            .tempdir_in(&manager)?;
        let mut next = old.clone();
        next.directory = directory.path().to_owned();
        next.directory_identity = identity(&next.directory)?;
        next.owner_token = next
            .directory
            .file_name()
            .context("Missing workspace name")?
            .to_str()
            .context("Invalid workspace name")?
            .to_owned();
        next.checkout_commit = Some(preview.checkout_commit.clone());
        next.git_identity = None;
        next.worktree = None;
        next.retired = false;
        next.initial_revision = None;
        next.phase = GitWorkspacePhase::Preparing;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        crate::trash::ensure_active(&tx, task_id)?;
        store::workspace_writers_free(&tx, &old.directory)?;
        ensure!(
            load(&tx, task_id)? == Some(old.clone()),
            "The worktree changed before retrying"
        );
        if let Some(flow) = crate::orchestration::storage::read_state(&tx, task_id)? {
            ensure!(
                flow.active.is_none(),
                "Confirm the previous execution stopped before retrying"
            );
        }
        next.session_boundary = tx.query_row(
            "SELECT coalesce(max(id),0) FROM attempts WHERE task_id=?1",
            [task_id],
            |r| r.get(0),
        )?;
        // remove_dir fails if a file appeared since the preview.
        let discarded = preview.preserved_path.is_none()
            && unused(&tx, &old, &manager)
            && remove_if_empty(&old.directory).unwrap_or(false);
        if !discarded {
            keep_previous(&tx, &old)?;
        }
        crate::quit_stop::forget(&tx, task_id)?;
        tx.execute(
            "UPDATE tasks SET workspace=?2,state=?3 WHERE id=?1",
            params![
                task_id,
                next.directory.to_str(),
                store::encode(&crate::TaskState::Blocked)?
            ],
        )?;
        save(&tx, &next)?;
        store::audit(&tx, task_id, None, "git_workspace_retry", &preview)?;
        control.record_task(Some(task_id));
        tx.commit()?;
        let _ = directory.keep();
        if discarded {
            if let Some(branch) = &old.planned_branch {
                delete_start_branch(&old, branch, |args| {
                    metadata(&lock, &old.source, false, args)
                });
            }
        }
        self.prepare_git(&lock, &mut next, &selected)?;
        control.phase(GitCreationPhase::Ready)?;
        self.task(task_id)
    }
}
