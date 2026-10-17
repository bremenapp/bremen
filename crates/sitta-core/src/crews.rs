//! A crew is a role or saved team the user can choose for work. Definitions stay
//! distinct; every selection resolves to the same immutable execution snapshot.
use crate::*;
use anyhow::{ensure, Result};
#[cfg(target_os = "macos")]
use rusqlite::{params, OptionalExtension};
use rusqlite::{Connection, TransactionBehavior};
use serde::{Deserialize, Serialize};
use std::path::Path;
#[cfg(target_os = "macos")]
use std::{os::unix::fs::MetadataExt, path::PathBuf};

/// IDs are scoped by kind: role 1 and team 1 are different crews.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum Crew {
    Role(RoleRevision),
    Team(ExecutionSnapshot),
}

/// Ad-hoc role selections are task-local and never enter the saved crew list.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum CrewSelection {
    Role {
        role: RoleRef,
    },
    Team {
        team: ExecutionRef,
    },
    AdHoc {
        roles: Vec<RoleRef>,
        planner: Option<i64>,
    },
}

pub(crate) fn select(db: &Connection, crew: &CrewSelection) -> Result<ExecutionRef> {
    match crew {
        CrewSelection::Role { role } => crate::roles::snapshot(db, &[*role], None),
        CrewSelection::Team { team } => {
            ensure!(
                crate::teams::choose(db, Some(team.id))? == *team,
                "crew changed; reload before starting work"
            );
            Ok(*team)
        }
        CrewSelection::AdHoc { roles, planner } => crate::roles::snapshot(db, roles, *planner),
    }
}

#[cfg(target_os = "macos")]
#[derive(Serialize, Deserialize)]
struct ChatWorkspace {
    directory: PathBuf,
    identity: (u64, u64),
    parent_identity: (u64, u64),
}

#[cfg(target_os = "macos")]
fn directory_identity(path: &Path) -> Result<(u64, u64)> {
    let metadata = std::fs::symlink_metadata(path)?;
    ensure!(
        metadata.is_dir() && !metadata.is_symlink(),
        "The chat workspace is not an owned directory"
    );
    Ok((metadata.dev(), metadata.ino()))
}

impl Store {
    /// One consistent read of reusable roles and saved teams; no execution or discovery.
    pub fn crews(&self) -> Result<Vec<Crew>> {
        let _snapshot = self.db.unchecked_transaction()?;
        Ok(self
            .roles()?
            .into_iter()
            .map(Crew::Role)
            .chain(self.teams()?.into_iter().map(Crew::Team))
            .collect())
    }

    /// A folderless task runs in its own durable workspace beside the database.
    /// Keep the directory once the task commits; existing workspaces are untouched.
    #[cfg(target_os = "macos")]
    pub fn create_chat_task_notified(
        &mut self,
        request: &str,
        crew: &CrewSelection,
        mut created: impl FnMut(Option<i64>),
    ) -> Result<Task> {
        let parent = self
            .path
            .parent()
            .expect("database has a parent")
            .join("chats");
        std::fs::create_dir_all(&parent)?;
        ensure!(
            parent.canonicalize()? == parent,
            "The chat workspace parent must not be a symbolic link"
        );
        let workspace = tempfile::Builder::new()
            .prefix("task-")
            .tempdir_in(&parent)?;
        let ownership = ChatWorkspace {
            directory: workspace.path().to_path_buf(),
            identity: directory_identity(workspace.path())?,
            parent_identity: directory_identity(&parent)?,
        };
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let reference = select(&tx, crew)?;
        let task =
            crate::store::create_task_in(&tx, &self.path, request, workspace.path(), reference)?;
        tx.execute(
            "INSERT INTO chat_workspaces(task_id,data) VALUES(?1,?2)",
            params![task.id, serde_json::to_string(&ownership)?],
        )?;
        created(Some(task.id));
        if let Err(error) = tx.commit() {
            created(None);
            return Err(error.into());
        }
        let _ = workspace.keep();
        Ok(task)
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn remove_trashed_chat_workspace(&mut self, id: i64) -> Result<()> {
        let ownership: Option<String> = self
            .db
            .query_row(
                "SELECT data FROM chat_workspaces WHERE task_id=?1",
                [id],
                |r| r.get(0),
            )
            .optional()?;
        let Some(ownership) = ownership else {
            return Ok(());
        };
        let ownership: ChatWorkspace = serde_json::from_str(&ownership)?;
        // Share the Git workspace lock so no new managed checkout can acquire
        // a reference to a repository beneath this folder during deletion.
        let _lock = crate::git_workspace::Lock::at(&self.path.with_extension("git-lock"))?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let purging: bool = tx.query_row(
            "SELECT purging FROM task_trash WHERE task_id=?1",
            [id],
            |r| r.get(0),
        )?;
        ensure!(purging, "The task is not marked for permanent deletion");
        let parent = self
            .path
            .parent()
            .expect("database has a parent")
            .join("chats");
        ensure!(
            parent.canonicalize()? == parent
                && ownership.directory.parent() == Some(parent.as_path())
                && directory_identity(&parent)? == ownership.parent_identity,
            "Ownership of the chat workspace parent changed during cleanup"
        );
        let shared: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM tasks WHERE id<>?1 AND (workspace=?2 OR substr(workspace,1,length(?2)+1)=?2||'/' OR substr(?2,1,length(workspace)+1)=workspace||'/'))", params![id,ownership.directory.to_str()], |r| r.get(0))?;
        ensure!(!shared, "Another task is using this chat workspace");
        let shared_git: bool = tx.query_row("WITH paths(path) AS (SELECT json_extract(data,'$.worktree.common_directory') FROM git_workspaces UNION ALL SELECT json_extract(data,'$.worktree.git_directory') FROM git_workspaces) SELECT EXISTS(SELECT 1 FROM paths WHERE path=?1 OR substr(path,1,length(?1)+1)=?1||'/')", [ownership.directory.to_str()], |r| r.get(0))?;
        ensure!(
            !shared_git,
            "The chat workspace contains another task's Git repository"
        );
        // The purging marker excludes restore and workspace reuse during filesystem cleanup.
        tx.commit()?;
        match std::fs::symlink_metadata(&ownership.directory) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            result => {
                result?;
            }
        }
        ensure!(
            directory_identity(&ownership.directory)? == ownership.identity,
            "The chat workspace was replaced with a different folder during cleanup"
        );
        // A repository created inside a chat may own history for an external checkout.
        ensure!(
            std::fs::symlink_metadata(ownership.directory.join(".git"))
                .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound),
            "The chat workspace contains a Git repository and cannot be cleaned up automatically"
        );
        crate::git_workspace::ensure_no_nested_git(&ownership.directory)?;
        ensure!(
            directory_identity(&parent)? == ownership.parent_identity
                && directory_identity(&ownership.directory)? == ownership.identity,
            "Ownership of the chat workspace changed during cleanup"
        );
        std::fs::remove_dir_all(&ownership.directory)?;
        Ok(())
    }

    pub fn create_task_with_crew(
        &mut self,
        request: &str,
        workspace: &Path,
        crew: &CrewSelection,
    ) -> Result<Task> {
        self.create_task_with_crew_notified(request, workspace, crew, |_| {})
    }

    /// Notify the creation owner before the saved task becomes visible to other
    /// connections, or clear its reservation if commit fails. The callback must
    /// not read the still-uncommitted task.
    pub fn create_task_with_crew_notified(
        &mut self,
        request: &str,
        workspace: &Path,
        crew: &CrewSelection,
        mut created: impl FnMut(Option<i64>),
    ) -> Result<Task> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let reference = select(&tx, crew)?;
        let task = crate::store::create_task_in(&tx, &self.path, request, workspace, reference)?;
        created(Some(task.id));
        if let Err(error) = tx.commit() {
            created(None);
            return Err(error.into());
        }
        Ok(task)
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    #[test]
    fn chats_have_distinct_durable_workspaces_without_changing_existing_tasks() -> Result<()> {
        let root = tempfile::tempdir()?;
        let database = root.path().join("tasks.sqlite");
        let external = root.path().join("project");
        std::fs::create_dir(&external)?;
        std::fs::write(external.join("keep.txt"), "untouched")?;
        let mut store = Store::open(&database)?;
        let existing = store.create_task("Existing project", &external)?;
        let crew = CrewSelection::Team {
            team: store.default_team()?.reference,
        };
        let mut receipt = None;
        let one = store.create_chat_task_notified("One", &crew, |id| receipt = id)?;
        let two = store.create_chat_task_notified("Two", &crew, |_| {})?;
        assert_eq!(receipt, Some(one.id));
        assert_ne!(one.workspace, two.workspace);
        assert!(one
            .workspace
            .starts_with(root.path().canonicalize()?.join("chats")));
        std::fs::write(one.workspace.join("keep.txt"), "chat")?;
        drop(store);
        let store = Store::open(&database)?;
        assert_eq!(store.task(one.id)?.workspace, one.workspace);
        assert_eq!(store.task(existing.id)?.workspace, external.canonicalize()?);
        assert_eq!(
            std::fs::read_to_string(external.join("keep.txt"))?,
            "untouched"
        );
        assert_eq!(
            std::fs::read_to_string(one.workspace.join("keep.txt"))?,
            "chat"
        );
        Ok(())
    }
}

#[cfg(test)]
#[test]
fn v33_removes_recommendation_provenance_and_preserves_tasks_and_choices() -> Result<()> {
    let root = tempfile::tempdir()?;
    let database = root.path().join("tasks.sqlite");
    let workspace = root.path().join("role-recommendations");
    std::fs::create_dir(&workspace)?;
    let mut store = Store::open(&database)?;
    let task = store.create_task("역할별 모델 추천\nHistorical request", &workspace)?;
    let snapshot = store.task_execution_snapshot(task.id)?;
    store.db.execute("UPDATE team_revisions SET data=json_set(data,'$.origin',json('{\"set\":\"legacy\",\"version\":\"old\",\"applied\":[]}'))", [])?;
    store
        .db
        .execute_batch("ALTER TABLE user_messages DROP COLUMN deleted; PRAGMA user_version=32;")?;
    drop(store);
    let store = Store::open(&database)?;
    assert_eq!(store.task(task.id)?.request, task.request);
    assert_eq!(store.task(task.id)?.workspace, task.workspace);
    assert_eq!(store.task_execution_snapshot(task.id)?, snapshot);
    let origins: i64 = store.db.query_row(
        "SELECT count(*) FROM team_revisions WHERE json_type(data,'$.origin') IS NOT NULL",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(origins, 0);
    Ok(())
}
