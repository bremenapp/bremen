//! Read file contents without holding SQLite's writer, while an execution keeps
//! its durable workspace lease. The caller rechecks ownership, cancellation and
//! permission immediately before committing or releasing the launch gate.
use crate::store;
use crate::store::WorkspaceRead;
use crate::{Attempt, CrewRef, FileIdentity, GitWorkspace, Task, TaskState};
use anyhow::{ensure, Context, Result};
use rusqlite::Connection;
use std::path::{Path, PathBuf};

pub(crate) struct WorkspaceObservation {
    task_id: i64,
    workspace: PathBuf,
    crew: Option<CrewRef>,
    checkpoint: i64,
    managed: Option<GitWorkspace>,
    identity: FileIdentity,
    pub(crate) revision: String,
}
fn directory_identity(path: &Path) -> Result<FileIdentity> {
    use std::os::unix::fs::MetadataExt;
    let metadata = std::fs::symlink_metadata(path)?;
    ensure!(metadata.is_dir(), "workspace identity changed");
    Ok(FileIdentity {
        device: metadata.dev(),
        inode: metadata.ino(),
    })
}
impl WorkspaceObservation {
    fn checkpoint(db: &Connection, task_id: i64) -> Result<i64> {
        db.query_row(
            "SELECT id FROM checkpoints WHERE task_id=?1 ORDER BY id DESC LIMIT 1",
            [task_id],
            |row| row.get(0),
        )
        .context("missing task checkpoint")
    }
    /// The caller holds a read transaction and has checked its execution lease.
    pub(crate) fn read(db: &Connection, task: &Task) -> Result<Self> {
        crate::git_workspace::validate_managed(db, &task.workspace)?;
        ensure!(
            task.workspace.canonicalize()? == task.workspace,
            "workspace identity changed"
        );
        let identity = directory_identity(&task.workspace)?;
        let checkpoint = Self::checkpoint(db, task.id)?;
        let managed = crate::git_workspace::for_workspace(db, &task.workspace)?;
        #[cfg(test)]
        tests::during_scan(task.id);
        let revision = store::task_workspace_revision(db, &task.workspace)?;
        Ok(Self {
            task_id: task.id,
            workspace: task.workspace.clone(),
            crew: task.crew,
            checkpoint,
            managed,
            identity,
            revision,
        })
    }
    pub(crate) fn attempt(
        db: &Connection,
        id: i64,
        ready: impl FnOnce(&Connection, &Attempt) -> Result<()>,
    ) -> Result<Self> {
        Self::attempt_if(db, id, |db, value| {
            ready(db, value)?;
            Ok(true)
        })?
        .context("attempt observation was skipped")
    }
    pub(crate) fn attempt_if(
        db: &Connection,
        id: i64,
        ready: impl FnOnce(&Connection, &Attempt) -> Result<bool>,
    ) -> Result<Option<Self>> {
        let tx = db.unchecked_transaction()?;
        let value = store::attempt(&tx, id)?;
        if !ready(&tx, &value)? {
            return Ok(None);
        }
        store::owns_lease(&tx, &value)?;
        let task = store::task(&tx, value.task_id)?;
        let observed = Self::read(&tx, &task)?;
        tx.commit()?;
        #[cfg(test)]
        tests::after_scan(task.id);
        Ok(Some(observed))
    }
    /// Call under the writer lock, after reloading the execution and its lease.
    pub(crate) fn validate(&self, db: &Connection, task: &Task) -> Result<()> {
        ensure!(
            task.id == self.task_id
                && task.workspace == self.workspace
                && task.crew == self.crew
                && Self::checkpoint(db, task.id)? == self.checkpoint
                && crate::git_workspace::for_workspace(db, &task.workspace)? == self.managed,
            "workspace context changed during inspection"
        );
        crate::git_workspace::validate_managed(db, &task.workspace)?;
        ensure!(
            task.workspace.canonicalize()? == task.workspace
                && directory_identity(&task.workspace)? == self.identity,
            "workspace identity changed during inspection"
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests;

/// A scan before a lease exists also detects an overlapping the app execution
/// that starts and finishes during the read, even if it restores the files.
pub(crate) struct FreeWorkspaceObservation {
    guard: WorkspaceRead,
    pub(crate) revision: String,
    pub(crate) initial_revision: Option<String>,
}
impl FreeWorkspaceObservation {
    pub(crate) fn read(
        db: &Connection,
        id: i64,
        initial_checkpoint: bool,
        ready: impl FnOnce(&Task) -> Result<()>,
    ) -> Result<Self> {
        let tx = db.unchecked_transaction()?;
        let task = store::task(&tx, id)?;
        ready(&task)?;
        let guard = WorkspaceRead::observe(&tx, id)?;
        #[cfg(test)]
        tests::during_scan(id);
        // Preserve both observations on first admission: the initial checkpoint
        // and its content comparison. Neither holds the database writer.
        let initial_revision = if initial_checkpoint && store::latest_checkpoint(&tx, id)?.is_none()
        {
            Some(store::task_workspace_revision(&tx, &task.workspace)?)
        } else {
            None
        };
        let revision = store::task_workspace_revision(&tx, &task.workspace)?;
        tx.commit()?;
        #[cfg(test)]
        tests::after_scan(id);
        Ok(Self {
            guard,
            revision,
            initial_revision,
        })
    }
    pub(crate) fn validate(&self, db: &Connection) -> Result<()> {
        self.guard.validate(db)
    }
}

/// Nested role admission retains the lead's exclusive lease during its scan.
/// The lease moves atomically to the role and returns after confirmed cleanup.
pub(crate) enum AdmissionObservation {
    Free(FreeWorkspaceObservation),
    Delegated(WorkspaceObservation),
}
impl AdmissionObservation {
    pub fn read(db: &Connection, task_id: i64, parent: Option<i64>) -> Result<Self> {
        match parent {
            Some(parent) => Ok(Self::Delegated(WorkspaceObservation::attempt(
                db,
                parent,
                |db, _| store::delegated_admission(db, task_id, parent),
            )?)),
            None => Ok(Self::Free(FreeWorkspaceObservation::read(
                db,
                task_id,
                true,
                |task| {
                    ensure!(
                        matches!(task.state, TaskState::Ready | TaskState::Waiting),
                        "task cannot be assigned in this state"
                    );
                    Ok(())
                },
            )?)),
        }
    }
    pub fn validate(&self, db: &Connection) -> Result<()> {
        match self {
            Self::Free(o) => o.validate(db),
            Self::Delegated(o) => o.validate(db, &store::task(db, o.task_id)?),
        }
    }
    pub fn revision(&self) -> &str {
        match self {
            Self::Free(o) => &o.revision,
            Self::Delegated(o) => &o.revision,
        }
    }
    pub fn initial_revision(&self) -> Option<String> {
        match self {
            Self::Free(o) => o.initial_revision.clone(),
            Self::Delegated(_) => None,
        }
    }
}
