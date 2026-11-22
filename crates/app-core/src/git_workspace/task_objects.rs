//! A managed task's own Git object store, `objects` in its worktree's Git
//! folder. A writing role's Git commands add objects there and only read the
//! repository's shared store, so a role cannot delete or replace the user's
//! history. Bremen imports the task's commits into the shared store with
//! `index-pack --strict`, which names every object by its content and refuses
//! a pack that links to an object neither it nor the repository has. No object
//! file is copied by name. Until the import, the repository's own Git sees the
//! task branch as a missing object.
use super::workspace::{
    admin_file, alternate_path, args, connection, git_in, git_io, input_file, load, oid,
    GitContext, GitFiles, GitWorkspaceBusy, Lock, METADATA_LIMIT,
};
use crate::{GitWorkspace, Store};
use anyhow::{bail, ensure, Result};
use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fs;
use std::io::{ErrorKind, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::Stdio;

/// The store inside a linked worktree's Git folder. Git reads that path only
/// for a repository's main worktree, so it is free for the task.
pub(crate) fn store_path(git_directory: &Path) -> PathBuf {
    git_directory.join("objects")
}

/// Create the store before a role runs. The role may write the Git folder, so
/// a store or `info` folder that became a link or a file is refused.
pub(crate) fn prepare_store(git_directory: &Path) -> Result<PathBuf> {
    let store = store_path(git_directory);
    for directory in [store.clone(), store.join("pack"), store.join("info")] {
        match fs::create_dir(&directory) {
            Err(error) if error.kind() != ErrorKind::AlreadyExists => return Err(error.into()),
            _ => {}
        }
        ensure!(
            fs::symlink_metadata(&directory)?.is_dir(),
            "The task's Git object store is not a folder"
        );
    }
    Ok(store)
}

/// The store of the app-managed worktree at `workspace`, quoted for
/// `GIT_ALTERNATE_OBJECT_DIRECTORIES`, for Git commands that only read.
pub(crate) fn store_alternate(workspace: &Path) -> Option<String> {
    let git_directory = connection(&workspace.join(".git"), workspace, "gitdir: ").ok()?;
    let store = store_path(&git_directory);
    if !fs::symlink_metadata(&store).ok()?.is_dir() {
        return None;
    }
    alternate_path(&store).ok()
}

/// `values` run against the Git folder `git_directory`.
fn at(git_directory: &Path, values: &[&str]) -> Vec<OsString> {
    let mut command = args(&["--git-dir"]);
    command.push(git_directory.into());
    command.extend(args(values));
    command
}

fn query(
    lock: &Lock,
    git_directory: &Path,
    objects: Option<GitFiles<'_>>,
    values: &[&str],
    input: Option<&[u8]>,
) -> Result<Vec<u8>> {
    let out = git_in(
        lock,
        git_directory,
        GitContext::Source,
        &at(git_directory, values),
        input,
        objects,
        METADATA_LIMIT,
    )?;
    ensure!(
        out.total <= METADATA_LIMIT as u64,
        "Git metadata exceeds the supported size"
    );
    Ok(out.bytes)
}

/// The names in `names` that the objects Git sees from `git_directory` lack.
fn missing(
    lock: &Lock,
    git_directory: &Path,
    objects: Option<GitFiles<'_>>,
    names: &BTreeSet<String>,
) -> Result<BTreeSet<String>> {
    if names.is_empty() {
        return Ok(BTreeSet::new());
    }
    let out = query(
        lock,
        git_directory,
        objects,
        &["cat-file", "--batch-check=%(objectname)"],
        Some(lines(names).as_bytes()),
    )?;
    Ok(String::from_utf8_lossy(&out)
        .lines()
        .filter_map(|line| line.strip_suffix(" missing"))
        .map(str::to_owned)
        .collect())
}

fn lines<'a>(names: impl IntoIterator<Item = &'a String>) -> String {
    let mut text = String::new();
    for name in names {
        text.push_str(name);
        text.push('\n');
    }
    text
}

fn names(bytes: &[u8]) -> BTreeSet<String> {
    bytes
        .split(|b| *b == b'\n')
        .filter_map(|line| oid(line).ok())
        .collect()
}

/// Import the commits the task's branch, its remote-tracking branches, a
/// detached HEAD and their reflogs name into the repository's shared store.
/// Nothing is written when the repository already has them all.
pub(super) fn import(lock: &Lock, workspace: &GitWorkspace) -> Result<()> {
    let Some(worktree) = workspace.worktree.as_ref().filter(|_| !workspace.retired) else {
        return Ok(());
    };
    let store = store_path(&worktree.git_directory);
    match fs::symlink_metadata(&store) {
        Ok(info) => ensure!(info.is_dir(), "The task's Git object store is not a folder"),
        // No role has run since the store was introduced.
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    }
    // Git follows an alternates file even beside explicit settings, so the
    // store could lend Bremen objects from any folder.
    match fs::symlink_metadata(store.join("info/alternates")) {
        Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {}
        Ok(_) => bail!("The task's Git object store names other object stores"),
        Err(error) => return Err(error.into()),
    }
    let common = &worktree.common_directory;
    let shared = common.join("objects");
    let task_view = Some(GitFiles {
        index: None,
        objects: Some((&store, &shared)),
    });
    let branch = format!("refs/heads/{}", worktree.branch);
    let suffix = format!("/{}", worktree.branch);
    let listed = query(
        lock,
        &worktree.git_directory,
        task_view,
        &[
            "for-each-ref",
            "--format=%(objectname) %(refname)",
            &branch,
            "refs/remotes/",
        ],
        None,
    )?;
    let mut tips = BTreeSet::new();
    let mut logs = vec![worktree.git_directory.join("logs/HEAD")];
    for line in String::from_utf8_lossy(&listed).lines() {
        let Some((name, reference)) = line.split_once(' ') else {
            continue;
        };
        if reference == branch
            || (reference.starts_with("refs/remotes/") && reference.ends_with(&suffix))
        {
            tips.insert(oid(name.as_bytes())?);
            logs.push(common.join("logs").join(reference));
        }
    }
    // A symbolic HEAD names the task branch; a detached one may hold commits
    // that no reference names.
    if let Ok(head) = admin_file(&worktree.git_directory.join("HEAD"), 1024) {
        if let Ok(head) = oid(&head) {
            tips.insert(head);
        }
    }
    // Commits a reset or rebase left behind stay in these reflogs, which the
    // repository's own Git checks. The role writes them, so a name in them
    // counts only when the task's store has it.
    let mut wanted = tips.clone();
    for log in &logs {
        let Ok(bytes) = admin_file(log, METADATA_LIMIT) else {
            continue;
        };
        for line in bytes.split(|b| *b == b'\n') {
            for field in line.split(|b| *b == b' ').take(2) {
                if let Ok(name) = oid(field) {
                    if name.bytes().any(|b| b != b'0') {
                        wanted.insert(name);
                    }
                }
            }
        }
    }
    let wanted = missing(lock, common, None, &wanted)?;
    if wanted.is_empty() {
        return Ok(());
    }
    let unknown = missing(lock, &worktree.git_directory, task_view, &wanted)?;
    ensure!(
        unknown.is_disjoint(&tips),
        "The task branch names a commit that no Git object store has"
    );
    let wanted: BTreeSet<_> = wanted.difference(&unknown).cloned().collect();
    if wanted.is_empty() {
        return Ok(());
    }
    // Everything reachable from the repository's intact references is already
    // shared. Another task's unimported branch is not intact here.
    let others = names(&query(
        lock,
        common,
        None,
        &["for-each-ref", "--format=%(objectname)"],
        None,
    )?);
    let broken = missing(lock, common, None, &others)?;
    let revisions = format!(
        "{}--not\n{}",
        lines(&wanted),
        lines(others.difference(&broken))
    );
    // An unnamed file: the role may still write the store folder by path.
    let mut pack = tempfile::tempfile_in(&store)?;
    git_io(
        lock,
        &worktree.git_directory,
        GitContext::Source,
        &at(
            &worktree.git_directory,
            &[
                "pack-objects",
                "--stdout",
                "--revs",
                "--thin",
                "--delta-base-offset",
                "-q",
            ],
        ),
        Stdio::from(input_file(revisions.as_bytes())?),
        Some(pack.try_clone()?),
        task_view,
        0,
    )?;
    pack.seek(SeekFrom::Start(0))?;
    git_io(
        lock,
        common,
        GitContext::Source,
        &at(common, &["index-pack", "--stdin", "--strict", "--fix-thin"]),
        Stdio::from(pack),
        None,
        None,
        1024,
    )?;
    // index-pack names each object by its content, so an object stored under
    // another name arrives only under its true name.
    ensure!(
        missing(lock, common, None, &wanted)?.is_empty(),
        "The task's commits could not be imported into the repository"
    );
    Ok(())
}

impl Store {
    /// Import a managed task's new commits, unless another thread of this
    /// host holds the Git lock.
    pub(crate) fn import_task_objects(&self, task_id: i64) -> Result<()> {
        match load(&self.db, task_id)? {
            Some(workspace) => import(&Lock::acquire(self)?, &workspace),
            None => Ok(()),
        }
    }

    /// `import_task_objects` where a later import can catch up: a busy lock
    /// is skipped and a failure is only recorded.
    pub(crate) fn try_import_task_objects(&self, task_id: i64) {
        if let Err(error) = self.import_task_objects(task_id) {
            if error.downcast_ref::<GitWorkspaceBusy>().is_none() {
                crate::diagnostic!(
                    "git",
                    "task {task_id}: could not import the task's Git objects: {error:#}"
                );
            }
        }
    }
}
