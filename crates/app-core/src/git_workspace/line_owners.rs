//! Which role call wrote each line of a task file. The task's starting commit,
//! each ended writing call's start and end snapshots, and the file as it is now
//! are compared in order; a line keeps its owner while later states leave it as
//! it was. A line a call added between its start and end belongs to that call;
//! a line added between calls (by the Lead's tools or the user) has no owner.
use super::workspace::{load, metadata, METADATA_LIMIT};
use super::workspace_snapshot::{commits, repository, snapshot_commit};
use super::Lock;
use crate::Store;
use anyhow::{ensure, Context, Result};
use rusqlite::params;
use std::fs;
use std::path::{Component, Path};

impl Store {
    /// The call that wrote each line of `path` as the task has it now, first
    /// line first; None for a line no call wrote. Empty for a task without a
    /// managed worktree.
    pub fn line_owners(&self, task_id: i64, path: &str) -> Result<Vec<Option<i64>>> {
        self.task(task_id)?;
        ensure!(
            !path.is_empty()
                && Path::new(path)
                    .components()
                    .all(|part| matches!(part, Component::Normal(_))),
            "The path must stay inside the task's folder"
        );
        let Some(workspace) = load(&self.db, task_id)? else {
            return Ok(vec![]);
        };
        if workspace.worktree.is_none() {
            return Ok(vec![]);
        }
        let lock = Lock::acquire(self)?;
        let git_directory = repository(&workspace)?;
        let read = |commit: &str| blob(&lock, git_directory, commit, path);
        let mut text = read(&workspace.source_head)?;
        let mut owners = vec![None; lines(&text).len()];
        let calls = self
            .db
            .prepare(
                "SELECT id FROM attempts WHERE task_id=?1 AND json_extract(data,'$.assignment.writes_workspace')=1 ORDER BY id",
            )?
            .query_map(params![task_id], |r| r.get::<_, i64>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for id in calls {
            let snapshots = commits(&self.db, task_id, id)?;
            let (Some(start), Some(end)) = (&snapshots.start, &snapshots.end) else {
                continue;
            };
            let (Ok(start), Ok(end)) = (snapshot_commit(start), snapshot_commit(end)) else {
                continue;
            };
            let before = read(start)?;
            owners = carry(&owners, &text, &before, None);
            let after = read(end)?;
            owners = carry(&owners, &before, &after, Some(id));
            text = after;
        }
        let now = if workspace.retired {
            let tree = workspace
                .worktree
                .as_ref()
                .context("The saved task branch is unavailable")?;
            read(&format!("refs/heads/{}", tree.branch))?
        } else {
            match fs::read(workspace.directory.join(path)) {
                Ok(bytes) => bytes,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => vec![],
                Err(error) => return Err(error.into()),
            }
        };
        Ok(carry(&owners, &text, &now, None))
    }
}

/// The file at `commit`, or nothing when the commit has no such file.
fn blob(lock: &Lock, git_directory: &Path, commit: &str, path: &str) -> Result<Vec<u8>> {
    let directory = git_directory
        .to_str()
        .context("The Git directory path is invalid")?;
    let listed = metadata(
        lock,
        git_directory,
        false,
        &["--git-dir", directory, "ls-tree", "-z", commit, "--", path],
    )?;
    // Only a file has a blob; a folder or a link at the path reads as empty.
    if !listed.windows(6).any(|w| w == b" blob ") {
        return Ok(vec![]);
    }
    let bytes = metadata(
        lock,
        git_directory,
        false,
        &[
            "--git-dir",
            directory,
            "cat-file",
            "blob",
            &format!("{commit}:{path}"),
        ],
    )?;
    ensure!(
        bytes.len() < METADATA_LIMIT,
        "The file is too large to trace"
    );
    Ok(bytes)
}

fn lines(bytes: &[u8]) -> Vec<&[u8]> {
    bytes.split_inclusive(|b| *b == b'\n').collect()
}

/// The owners of `after`'s lines: a line `before` had keeps its owner, and a
/// new line belongs to `writer`.
fn carry(
    owners: &[Option<i64>],
    before: &[u8],
    after: &[u8],
    writer: Option<i64>,
) -> Vec<Option<i64>> {
    let (old, new) = (lines(before), lines(after));
    let diff = similar::capture_diff_slices(similar::Algorithm::Myers, &old, &new);
    let mut out = vec![writer; new.len()];
    for op in diff {
        if let similar::DiffOp::Equal {
            old_index,
            new_index,
            len,
        } = op
        {
            for at in 0..len {
                out[new_index + at] = owners.get(old_index + at).copied().flatten();
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::carry;

    #[test]
    fn a_line_keeps_its_owner_until_a_later_writer_changes_it() {
        let first = carry(&[], b"", b"one\ntwo\n", Some(1));
        assert_eq!(first, [Some(1), Some(1)]);
        let user = carry(&first, b"one\ntwo\n", b"one\ntwo\nmine\n", None);
        assert_eq!(user, [Some(1), Some(1), None]);
        let second = carry(
            &user,
            b"one\ntwo\nmine\n",
            b"one\nTWO\nmine\nthree\n",
            Some(2),
        );
        assert_eq!(second, [Some(1), Some(2), None, Some(2)]);
    }
}
