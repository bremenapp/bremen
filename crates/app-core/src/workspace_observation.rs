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
pub(crate) mod tests;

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
        // On first admission one read serves as both the initial checkpoint
        // and its content comparison. It does not hold the database writer.
        let revision = store::task_workspace_revision(&tx, &task.workspace)?;
        let initial_revision = (initial_checkpoint && store::latest_checkpoint(&tx, id)?.is_none())
            .then(|| revision.clone());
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

/// Admission scans the files before taking the writer lock. A task that
/// nothing holds needs a free workspace; one whose roles are running joins
/// their lease, which keeps other tasks out during the scan.
pub(crate) enum AdmissionObservation {
    Free(FreeWorkspaceObservation),
    /// The scan and the attempt that took the lease it joined. A lease that
    /// ended during the scan let other tasks in, so the admission reads again.
    Joined(WorkspaceObservation, i64),
}
impl AdmissionObservation {
    pub fn read(db: &Connection, task_id: i64, parent: Option<i64>) -> Result<Self> {
        let tx = db.unchecked_transaction()?;
        let task = store::task(&tx, task_id)?;
        if let Some(parent) = parent {
            store::delegated_admission(&tx, task_id, parent)?;
        }
        if !store::leased(&tx, task_id)? {
            drop(tx);
            return Ok(Self::Free(FreeWorkspaceObservation::read(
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
            )?));
        }
        let lease = store::lease_attempt(&tx, task_id)?.context("missing workspace lease")?;
        let observed = WorkspaceObservation::read(&tx, &task)?;
        tx.commit()?;
        #[cfg(test)]
        tests::after_scan(task_id);
        Ok(Self::Joined(observed, lease))
    }
    pub fn validate(&self, db: &Connection) -> Result<()> {
        match self {
            Self::Free(o) => o.validate(db),
            Self::Joined(o, lease) => {
                ensure!(
                    store::lease_attempt(db, o.task_id)? == Some(*lease),
                    store::WorkspaceReadChanged
                );
                o.validate(db, &store::task(db, o.task_id)?)
            }
        }
    }
    pub fn revision(&self) -> &str {
        match self {
            Self::Free(o) => &o.revision,
            Self::Joined(o, _) => &o.revision,
        }
    }
    pub fn initial_revision(&self) -> Option<String> {
        match self {
            Self::Free(o) => o.initial_revision.clone(),
            Self::Joined(..) => None,
        }
    }
}
