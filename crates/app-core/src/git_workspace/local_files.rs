//! Copy ignored files into a task checkout and detect edits before retirement.
use super::workspace::{admin_file, entry, metadata, open_regular, relative, Lock, METADATA_LIMIT};
use crate::GitWorkspace;
use anyhow::{ensure, Context, Result};
use std::collections::BTreeSet;
use std::fs::{self, OpenOptions};
use std::io::Read;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;
/// Copy ignored local files into a new worktree. A `.worktreeinclude` failure
/// is recorded rather than failing the task; cancellation still stops it.
pub(super) fn copy_local_files(lock: &Lock, value: &mut GitWorkspace) -> Result<()> {
    let mut copied = Vec::new();
    copy_environment_files(lock, &value.source, &value.directory, &mut copied)?;
    value.include_error = copy_included_files(lock, &value.source, &value.directory, &mut copied)
        .err()
        .map(|error| format!("{error:#}"));
    if let Some(worktree) = &value.worktree {
        // Without this list retirement compares the files with the source's.
        let _ = fs::write(
            worktree.git_directory.join(COPIED_FILES),
            serde_json::to_vec(&copied).unwrap_or_default(),
        );
    }
    if let Some(control) = &lock.creation {
        control.check()?;
    }
    Ok(())
}

/// A copied file as it was right after the copy: its size and its inode with
/// the change time, which a later write moves and no tool can set back. These
/// tell that the file was not written again and keep nothing of what it holds.
#[derive(PartialEq, serde::Serialize, serde::Deserialize)]
pub(super) struct CopiedFile {
    path: String,
    size: u64,
    identity: crate::workspace::FileIdentity,
}
impl CopiedFile {
    fn try_new(path: &Path, info: &fs::Metadata) -> Option<Self> {
        Some(Self {
            path: path.to_str()?.to_owned(),
            size: info.len(),
            identity: crate::workspace::FileIdentity::from_metadata(info),
        })
    }
}

/// The list of copied files, kept in the worktree's Git directory beside the
/// ownership record. It leaves with the worktree.
const COPIED_FILES: &str = "app-local-files";

/// Copy ignored .env files only. Ordinary dirty or untracked source files never
/// enter the task, and a link cannot turn this into an arbitrary directory copy.
/// `holds_local_files` keeps a checkout whose copies have since changed.
fn copy_environment_files(
    lock: &Lock,
    source: &Path,
    destination: &Path,
    copied: &mut Vec<CopiedFile>,
) -> Result<()> {
    let output = metadata(
        lock,
        source,
        false,
        &[
            "--no-literal-pathspecs",
            "ls-files",
            "--others",
            "--ignored",
            "--exclude-standard",
            "-z",
            "--",
            ":(glob)**/.env",
            ":(glob)**/.env.*",
        ],
    )?;
    for raw in output.split(|b| *b == 0).filter(|p| !p.is_empty()) {
        if let Some(control) = &lock.creation {
            control.check()?;
        }
        copy_ignored_file(source, destination, &relative(raw)?, Some(0o600), copied)?;
    }
    Ok(())
}

const WORKTREE_INCLUDE: &str = ".worktreeinclude";

/// Copy the untracked files that match the source root's `.worktreeinclude`
/// (gitignore syntax) and that Git also ignores. Tracked files and files Git
/// would show as untracked never enter the task. One failed file does not stop
/// the others; the error names every failure.
pub(super) fn copy_included_files(
    lock: &Lock,
    source: &Path,
    destination: &Path,
    copied: &mut Vec<CopiedFile>,
) -> Result<()> {
    let mut failures = Vec::new();
    for raw in included_files(lock, source, false, &[&source.join(WORKTREE_INCLUDE)], None)? {
        if let Some(control) = &lock.creation {
            control.check()?;
        }
        let result = relative(&raw)
            .and_then(|path| copy_ignored_file(source, destination, &path, None, copied));
        if let Err(error) = result {
            failures.push(format!("{}: {error:#}", String::from_utf8_lossy(&raw)));
        }
    }
    ensure!(
        failures.is_empty(),
        "Could not copy {}",
        failures.join("; ")
    );
    Ok(())
}

/// The ignored paths under `root`, NUL-separated. `--directory` lists a wholly
/// ignored folder as one `dir/` entry, so the listing stays short even when a
/// large build folder is ignored.
fn ignored_entries(lock: &Lock, root: &Path, own: bool) -> Result<Vec<u8>> {
    metadata(
        lock,
        root,
        own,
        &[
            "ls-files",
            "--others",
            "--ignored",
            "--exclude-standard",
            "--directory",
            "-z",
        ],
    )
}

/// The paths under `root` that match a `.worktreeinclude` in `lists` and that
/// Git also ignores. A missing list matches nothing. `ignored` is the result
/// of `ignored_entries` when the caller already has it.
fn included_files(
    lock: &Lock,
    root: &Path,
    own: bool,
    lists: &[&Path],
    ignored: Option<&[u8]>,
) -> Result<Vec<Vec<u8>>> {
    let mut values = vec!["ls-files".to_owned(), "--others".into(), "--ignored".into()];
    for list in lists {
        match fs::symlink_metadata(list) {
            Ok(info) => ensure!(
                info.is_file() && !info.file_type().is_symlink(),
                "{WORKTREE_INCLUDE} is not a regular file"
            ),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error.into()),
        }
        values.push(format!(
            "--exclude-from={}",
            list.to_str().context("The project path must be UTF-8")?
        ));
    }
    if values.len() == 3 {
        return Ok(Vec::new());
    }
    values.push("-z".into());
    let values: Vec<&str> = values.iter().map(String::as_str).collect();
    let matched = metadata(lock, root, own, &values)?;
    let listed;
    let ignored = match ignored {
        Some(ignored) => ignored,
        None => {
            listed = ignored_entries(lock, root, own)?;
            &listed
        }
    };
    let ignored: BTreeSet<&[u8]> = ignored.split(|b| *b == 0).collect();
    let is_ignored = |path: &[u8]| {
        ignored.contains(path)
            || (0..path.len()).any(|end| path[end] == b'/' && ignored.contains(&path[..=end]))
    };
    Ok(matched
        .split(|b| *b == 0)
        .filter(|path| !path.is_empty() && is_ignored(path))
        .map(<[u8]>::to_vec)
        .collect())
}

/// Whether the checkout holds ignored local files that would be lost with it.
/// Git removes ignored files with a worktree, and these are the files a new
/// worktree is given: `.env` files and `.worktreeinclude` matches. One that
/// has not been written since it was copied in, or that equals the source
/// project's file at the same path, is copied again when the worktree is
/// recreated; any other was changed or made here. A `.env` file inside a
/// wholly ignored folder, such as an installed dependency, counts only when
/// `.worktreeinclude` names it.
pub(super) fn holds_local_files(lock: &Lock, value: &GitWorkspace) -> Result<bool> {
    let root = &value.directory;
    let copied = copied_files(value);
    let only_here = |raw: &[u8]| -> Result<bool> {
        let path = relative(raw)?;
        let as_copied = entry(root, &path)?.is_some_and(|(_, info)| {
            info.is_file()
                && CopiedFile::try_new(&path, &info).is_some_and(|now| copied.contains(&now))
        });
        Ok(!as_copied && !same_file(root, &value.source, &path)?)
    };
    let ignored = ignored_entries(lock, root, true)?;
    for raw in ignored.split(|b| *b == 0) {
        let name = raw.rsplit(|b| *b == b'/').next().unwrap_or(raw);
        if (name == b".env" || name.starts_with(b".env.")) && only_here(raw)? {
            return Ok(true);
        }
    }
    // The task branch may have changed the list the source project started with.
    let lists = [value.source.as_path(), root].map(|folder| folder.join(WORKTREE_INCLUDE));
    let lists = [lists[0].as_path(), lists[1].as_path()];
    for raw in included_files(lock, root, true, &lists, Some(&ignored))? {
        if only_here(&raw)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// What `copy_local_files` recorded for this checkout. A worktree made by an
/// earlier version has no list, and an unreadable one counts as empty.
fn copied_files(value: &GitWorkspace) -> Vec<CopiedFile> {
    value
        .worktree
        .as_ref()
        .and_then(|worktree| {
            admin_file(&worktree.git_directory.join(COPIED_FILES), METADATA_LIMIT).ok()
        })
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// Whether `path` is the same regular file or the same link under both roots.
/// Nothing is read through a link, and a path the source cannot offer is not
/// the same.
fn same_file(root: &Path, source: &Path, path: &Path) -> Result<bool> {
    // Also for a path beyond a link: removing the worktree removes the link,
    // never what it points to.
    let Some((ours, info)) = entry(root, path)? else {
        return Ok(true); // Nothing here to lose.
    };
    let Ok(Some((theirs, other))) = entry(source, path) else {
        return Ok(false);
    };
    if info.file_type().is_symlink() {
        return Ok(other.file_type().is_symlink() && fs::read_link(ours)? == fs::read_link(theirs)?);
    }
    if !info.is_file() || !other.is_file() || info.len() != other.len() {
        return Ok(false);
    }
    let mut ours = open_regular(&ours)?;
    let Ok(mut theirs) = open_regular(&theirs) else {
        return Ok(false);
    };
    let (mut left, mut right) = ([0; 16384], [0; 16384]);
    loop {
        let count = ours.read(&mut left)?;
        if count == 0 {
            return Ok(theirs.read(&mut right)? == 0);
        }
        if theirs.read_exact(&mut right[..count]).is_err() || left[..count] != right[..count] {
            return Ok(false);
        }
    }
}

/// Copy one ignored regular file without following links or replacing a file
/// the worktree already has. `mode` defaults to the source file's permissions.
/// A file that was copied is added to `copied`.
fn copy_ignored_file(
    source: &Path,
    destination: &Path,
    relative: &Path,
    mode: Option<u32>,
    copied: &mut Vec<CopiedFile>,
) -> Result<()> {
    let Some((path, info)) = entry(source, relative)? else {
        return Ok(());
    };
    if !info.is_file() || info.file_type().is_symlink() {
        return Ok(());
    }
    let mut parent = destination.to_path_buf();
    for part in relative.parent().unwrap_or(Path::new("")).components() {
        parent.push(part);
        match fs::symlink_metadata(&parent) {
            Ok(info) => ensure!(
                info.is_dir() && !info.file_type().is_symlink(),
                "The copied file destination crosses a link"
            ),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => fs::create_dir(&parent)?,
            Err(error) => return Err(error.into()),
        }
    }
    let target = destination.join(relative);
    if fs::symlink_metadata(&target).is_ok() {
        return Ok(());
    }
    let mut input = open_regular(&path)?;
    let mut output = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode.unwrap_or(info.mode() & 0o777))
        .custom_flags(libc::O_NOFOLLOW)
        .open(target)?;
    std::io::copy(&mut input, &mut output)?;
    output.sync_all()?;
    copied.extend(CopiedFile::try_new(relative, &output.metadata()?));
    Ok(())
}
