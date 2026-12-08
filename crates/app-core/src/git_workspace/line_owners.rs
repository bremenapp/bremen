//! Which role call wrote each line of a task file. The task's starting commit,
//! each ended writing call's start and end snapshots, and the file as it is now
//! are compared in order; a line keeps its owner while later states leave it as
//! it was. A line a call added between its start and end belongs to that call;
//! a line added between calls (by the Lead's tools or the user) has no owner.
use super::workspace::{args, git, load, METADATA_LIMIT};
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
    /// managed worktree. One Git process reads every saved state of the file.
    pub fn line_owners(&self, task_id: i64, path: &str) -> Result<Vec<Option<i64>>> {
        self.task(task_id)?;
        ensure!(
            !path.is_empty()
                && !path.contains('\n')
                && Path::new(path)
                    .components()
                    .all(|part| matches!(part, Component::Normal(_))),
            "The path must stay inside the task's folder"
        );
        let Some(workspace) = load(&self.db, task_id)? else {
            return Ok(vec![]);
        };
        let Some(tree) = workspace.worktree.as_ref() else {
            return Ok(vec![]);
        };
        let calls = self
            .db
            .prepare(
                "SELECT id FROM attempts WHERE task_id=?1 AND json_extract(data,'$.assignment.writes_workspace')=1 ORDER BY id",
            )?
            .query_map(params![task_id], |r| r.get::<_, i64>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        // The commits to read, in order: the start, each call's two ends,
        // and the saved branch when the checkout is gone.
        let mut revisions = vec![workspace.source_head.clone()];
        let mut writers = Vec::new();
        for id in calls {
            let snapshots = commits(&self.db, task_id, id)?;
            let (Some(start), Some(end)) = (&snapshots.start, &snapshots.end) else {
                continue;
            };
            let (Ok(start), Ok(end)) = (snapshot_commit(start), snapshot_commit(end)) else {
                continue;
            };
            revisions.extend([start.to_owned(), end.to_owned()]);
            writers.push(id);
        }
        if workspace.retired {
            revisions.push(format!("refs/heads/{}", tree.branch));
        }
        let mut texts = {
            let lock = Lock::acquire(self)?;
            blobs(&lock, repository(&workspace)?, &revisions, path)?
        }
        .into_iter();
        let mut text = texts.next().context("Git read no starting file")?;
        let mut owners = vec![None; lines(&text).len()];
        for id in writers {
            let (Some(before), Some(after)) = (texts.next(), texts.next()) else {
                anyhow::bail!("Git read fewer files than asked");
            };
            owners = carry(&owners, &text, &before, None);
            owners = carry(&owners, &before, &after, Some(id));
            text = after;
        }
        let now = if workspace.retired {
            texts.next().context("Git read no branch file")?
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

/// The file at each of `revisions`, read by one `git cat-file --batch`;
/// nothing where a revision has no file there.
fn blobs(
    lock: &Lock,
    git_directory: &Path,
    revisions: &[String],
    path: &str,
) -> Result<Vec<Vec<u8>>> {
    let directory = git_directory
        .to_str()
        .context("The Git directory path is invalid")?;
    let mut input = String::new();
    for revision in revisions {
        input.push_str(revision);
        input.push(':');
        input.push_str(path);
        input.push('\n');
    }
    let out = git(
        lock,
        git_directory,
        false,
        &args(&["--git-dir", directory, "cat-file", "--batch"]),
        Some(input.as_bytes()),
        None,
        METADATA_LIMIT,
    )?;
    ensure!(
        out.total == out.bytes.len() as u64,
        "The file is too large to trace"
    );
    parse_batch(&out.bytes, revisions.len())
}

/// `cat-file --batch` output: per object a header `<oid> <type> <size>` and
/// its bytes, or `<name> missing`. Only a blob is a file; a folder at the
/// path reads as empty.
fn parse_batch(mut out: &[u8], count: usize) -> Result<Vec<Vec<u8>>> {
    let mut files = Vec::with_capacity(count);
    for _ in 0..count {
        let end = out
            .iter()
            .position(|b| *b == b'\n')
            .context("Git's file list ended early")?;
        let header = std::str::from_utf8(&out[..end])?;
        out = &out[end + 1..];
        // A name Git could not read ends in "missing" (or "ambiguous") and
        // may hold spaces; an object's header is a hex id, a type and a size.
        let parts: Vec<&str> = header.split(' ').collect();
        let (kind, size) = match parts.as_slice() {
            [id, kind, size] if id.chars().all(|c| c.is_ascii_hexdigit()) && !id.is_empty() => {
                (*kind, size.parse::<usize>()?)
            }
            _ => {
                files.push(vec![]);
                continue;
            }
        };
        ensure!(out.len() > size, "Git's file list ended early");
        files.push(if kind == "blob" {
            out[..size].to_vec()
        } else {
            vec![]
        });
        out = &out[size + 1..];
    }
    Ok(files)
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
    use super::{carry, parse_batch};

    #[test]
    fn a_batch_reads_files_and_empties_missing_names_and_folders() {
        let out = b"aa11 blob 4\none\n\nbase:a b missing\nbb22 tree 3\nxyz\ncc33 blob 0\n\n";
        assert_eq!(
            parse_batch(out, 4).unwrap(),
            [b"one\n".to_vec(), vec![], vec![], vec![]]
        );
        assert!(parse_batch(b"aa11 blob 9\nshort\n", 1).is_err());
    }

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
