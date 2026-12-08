//! A task's managed worktree: creation, retirement, recreation and the live
//! diff. A new checkout also gets the source's ignored local files
//! (`copy_local_files`), and a checkout whose copies have changed is not
//! retired (`holds_local_files`).
use super::creation;
use super::creation::{GitCreationControl, GitCreationPhase};
#[cfg(test)]
use super::tests;
use crate::store;
use crate::store::{Store, WorkspaceRead};
use crate::{
    CrewRef, FileChange, FileChangeStatus, FileIdentity, GitBranch, GitDiff, GitSourceSummary,
    GitWorkspace, GitWorkspacePhase, GitWorktree, Progress, Task, TaskState,
};
use anyhow::{bail, ensure, Context, Result};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Condvar, LazyLock, Mutex};
use std::time::{Duration, Instant};
use tempfile::NamedTempFile;

pub(super) const METADATA_LIMIT: usize = 16 * 1024 * 1024;
pub(super) const DIFF_LIMIT: usize = 1024 * 1024;

// --raw --numstat -z gives byte-exact paths and counts without parsing patch
// headers (which quote tabs, newlines and non-UTF-8 names).
pub(super) fn diff_files(bytes: &[u8]) -> Result<Vec<FileChange>> {
    let mut fields = bytes.split(|b| *b == 0).filter(|b| !b.is_empty());
    let mut files = Vec::new();
    let mut counts = std::collections::BTreeMap::new();
    while let Some(field) = fields.next() {
        if field.first() == Some(&b':') {
            let metadata = std::str::from_utf8(field)?
                .split_ascii_whitespace()
                .collect::<Vec<_>>();
            ensure!(metadata.len() == 5, "invalid Git raw change metadata");
            let status = metadata[4];
            let mode_only =
                metadata[0].strip_prefix(':') != Some(metadata[1]) && metadata[2] == metadata[3];
            let path = fields.next().context("missing Git change path")?.to_vec();
            let status = match status {
                "A" => FileChangeStatus::Added,
                "D" => FileChangeStatus::Deleted,
                "T" => FileChangeStatus::TypeChanged,
                "M" if mode_only => FileChangeStatus::ModeChanged,
                "M" => FileChangeStatus::Modified,
                _ => anyhow::bail!("unsupported Git change status"),
            };
            files.push(FileChange {
                display_path: String::from_utf8_lossy(&path).into_owned(),
                path,
                status,
                additions: None,
                deletions: None,
                patch: None,
                patch_omitted: true,
            });
        } else {
            let mut parts = field.splitn(3, |b| *b == b'\t');
            let parse = |v: &[u8]| -> Result<Option<u64>> {
                if v == b"-" {
                    Ok(None)
                } else {
                    Ok(Some(std::str::from_utf8(v)?.parse()?))
                }
            };
            let added = parse(parts.next().context("missing Git added count")?)?;
            let deleted = parse(parts.next().context("missing Git deleted count")?)?;
            let path = parts.next().context("missing Git numstat path")?.to_vec();
            ensure!(
                counts.insert(path, (added, deleted)).is_none(),
                "duplicate Git numstat path"
            );
        }
    }
    for file in &mut files {
        let (added, deleted) = counts
            .remove(&file.path)
            .context("missing Git numstat entry")?;
        file.additions = added;
        file.deletions = deleted;
    }
    ensure!(counts.is_empty(), "unexpected Git numstat entry");
    Ok(files)
}

pub(super) fn attach_patches(files: &mut [FileChange], bytes: &[u8], truncated: bool) {
    let mut starts = Vec::new();
    let mut offset = 0;
    for line in bytes.split_inclusive(|b| *b == b'\n') {
        if line.starts_with(b"diff --git ") {
            starts.push(offset);
        }
        offset += line.len();
    }
    // Both invocations use the same immutable trees and ordering. A type
    // change is rendered by Git as deletion and addition in two patch blocks.
    let expected: usize = files
        .iter()
        .map(|f| {
            if f.status == FileChangeStatus::TypeChanged {
                2
            } else {
                1
            }
        })
        .sum();
    if starts.len() > expected || (!truncated && starts.len() != expected) {
        return;
    }
    let mut block = 0;
    for file in files {
        let count = if file.status == FileChangeStatus::TypeChanged {
            2
        } else {
            1
        };
        let end = block + count;
        if end > starts.len() || (end == starts.len() && truncated) {
            break;
        }
        if file.additions.is_some() {
            if let Ok(patch) = std::str::from_utf8(
                &bytes[starts[block]..starts.get(end).copied().unwrap_or(bytes.len())],
            ) {
                file.patch = Some(patch.into());
                file.patch_omitted = false;
            }
        }
        block = end;
    }
}

/// Global options for comparing trees from the Git directory. No checkout
/// supplies `.gitattributes` there, so Git reads the newer tree's and marks
/// the same files binary as the live diff does.
pub(super) fn outside_checkout(git_directory: &str, newer: &str) -> Vec<OsString> {
    args(&[
        "--git-dir",
        git_directory,
        &format!("--attr-source={newer}"),
    ])
}

/// Both task previews and saved call comparisons use these exact flags and
/// limits. The optional index/object storage belongs only to live previews.
pub(super) fn diff_trees(
    lock: &Lock,
    root: &Path,
    own: bool,
    commits: (&str, &str),
    storage: Option<GitFiles<'_>>,
    overrides: &[OsString],
) -> Result<(Vec<FileChange>, Capture)> {
    let mut flags = overrides.to_vec();
    flags.extend(args(&[
        "diff",
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
        "--no-renames",
    ]));
    let mut summary = flags.clone();
    summary.extend(args(&[
        "--raw",
        "--no-abbrev",
        "--numstat",
        "-z",
        commits.0,
        commits.1,
        "--",
    ]));
    let summary = git(lock, root, own, &summary, None, storage, METADATA_LIMIT)?;
    ensure!(
        summary.total == summary.bytes.len() as u64,
        "The change list exceeds the display limit"
    );
    let mut files = diff_files(&summary.bytes)?;
    flags.extend(args(&["--binary", commits.0, commits.1, "--"]));
    let patch = git(lock, root, own, &flags, None, storage, DIFF_LIMIT)?;
    attach_patches(
        &mut files,
        &patch.bytes,
        patch.total > patch.bytes.len() as u64,
    );
    Ok((files, patch))
}

pub(crate) struct Lock {
    pub(super) file: File,
    pub(super) child_running: Cell<bool>,
    pub(super) creation: Option<GitCreationControl>,
    claim: (u64, u64),
    /// The user's ignore file for the last managed directory, read once per
    /// operation so every command in it applies the same rules.
    excludes: RefCell<Option<(PathBuf, Option<OsString>)>>,
}

/// Lock files that a thread of this host holds, by device and inode. An
/// advisory lock belongs to each open file, so without this two threads of one
/// host would refuse each other as if they were separate processes.
static CLAIMED: Mutex<BTreeSet<(u64, u64)>> = Mutex::new(BTreeSet::new());
static RELEASED: Condvar = Condvar::new();

/// Product decision: execution and task creation wait up to this long for
/// another thread of this host, such as the screen reading a new task's first
/// diff while its first run starts. A process outside this host, such as a Git
/// child left by a killed host, still refuses at once.
const THREAD_WAIT: Duration = Duration::from_secs(30);

#[derive(Debug)]
pub(crate) struct GitWorkspaceBusy;

impl std::fmt::Display for GitWorkspaceBusy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Git workspace operation is still owned by another process")
    }
}
impl std::error::Error for GitWorkspaceBusy {}
impl Drop for Lock {
    fn drop(&mut self) {
        // Unrelated children can inherit this descriptor before their exec.
        // Release it explicitly on normal completion, but retain it if an
        // owned Git child has not been confirmed stopped. Host death skips Drop.
        if !self.child_running.get() {
            // SAFETY: the File owns a live descriptor for this call. flock has no
            // pointer arguments; std does not expose the required nonblocking advisory lock.
            unsafe { libc::flock(self.file.as_raw_fd(), libc::LOCK_UN) };
        }
        // A Git child that still holds the file lock refuses the next thread
        // as another process.
        CLAIMED
            .lock()
            .expect("Git lock claims are only inserted and removed")
            .remove(&self.claim);
        RELEASED.notify_all();
    }
}
impl Lock {
    /// For reads that report a busy workspace instead of waiting.
    pub(super) fn acquire(store: &Store) -> Result<Self> {
        Self::at(&store.path.with_extension("git-lock"))
    }
    /// For execution and task creation, which wait for this host's other threads.
    pub(super) fn acquire_waiting(store: &Store) -> Result<Self> {
        Self::at_waiting(&store.path.with_extension("git-lock"))
    }
    pub(crate) fn at(path: &Path) -> Result<Self> {
        Self::open(path, Instant::now())
    }
    pub(crate) fn at_waiting(path: &Path) -> Result<Self> {
        Self::open(path, Instant::now() + THREAD_WAIT)
    }
    fn open(path: &Path, deadline: Instant) -> Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(path)?;
        let info = file.metadata()?;
        let claim = (info.dev(), info.ino());
        let mut claimed = CLAIMED
            .lock()
            .expect("Git lock claims are only inserted and removed");
        while claimed.contains(&claim) {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(GitWorkspaceBusy.into());
            }
            claimed = RELEASED
                .wait_timeout(claimed, left)
                .expect("Git lock claims are only inserted and removed")
                .0;
        }
        claimed.insert(claim);
        drop(claimed);
        // Dropping this value on failure releases the claim.
        let lock = Self {
            file,
            child_running: Cell::new(false),
            creation: None,
            claim,
            excludes: RefCell::new(None),
        };
        // SAFETY: the File owns a live descriptor for this call. flock has no
        // pointer arguments; std does not expose the required nonblocking advisory lock.
        if unsafe { libc::flock(lock.file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            let error = std::io::Error::last_os_error();
            if error.kind() == std::io::ErrorKind::WouldBlock {
                return Err(GitWorkspaceBusy.into());
            }
            return Err(error.into());
        }
        Ok(lock)
    }
}

pub(super) struct Capture {
    pub(super) bytes: Vec<u8>,
    pub(super) total: u64,
}
#[derive(Clone, Copy)]
pub(super) struct GitFiles<'a> {
    pub(super) index: Option<&'a Path>,
    pub(super) objects: Option<(&'a Path, &'a Path)>,
}
pub(crate) fn alternate_path(path: &Path) -> Result<String> {
    use std::fmt::Write as _;

    let mut quoted = String::from("\"");
    for c in path
        .to_str()
        .context("Git storage path must be UTF-8")?
        .chars()
    {
        match c {
            '\\' | '"' => {
                quoted.push('\\');
                quoted.push(c);
            }
            c if c.is_ascii_control() => {
                write!(quoted, "\\{:03o}", c as u8).expect("Writing to a String cannot fail")
            }
            c => quoted.push(c),
        }
    }
    quoted.push('"');
    Ok(quoted)
}
pub(super) fn capture(mut reader: impl Read, limit: usize) -> std::io::Result<Capture> {
    let mut result = Capture {
        bytes: Vec::new(),
        total: 0,
    };
    let mut buffer = [0; 16384];
    loop {
        let count = reader.read(&mut buffer)?;
        if count == 0 {
            return Ok(result);
        }
        result.total += count as u64;
        let keep = count.min(limit.saturating_sub(result.bytes.len()));
        result.bytes.extend_from_slice(&buffer[..keep]);
    }
}
pub(super) fn args(values: &[&str]) -> Vec<OsString> {
    values.iter().map(OsString::from).collect()
}

// These operations never execute a project hook, filter, pager or diff driver.
// Source queries and worktree registration retain standard ignore configuration.
// Managed operations override unsafe settings and discard Git environment
// overrides; of the user's configuration they apply only the ignore file.
pub(super) fn git(
    lock: &Lock,
    directory: &Path,
    own_repo: bool,
    values: &[OsString],
    input: Option<&[u8]>,
    files: Option<GitFiles<'_>>,
    limit: usize,
) -> Result<Capture> {
    git_in(
        lock,
        directory,
        if own_repo {
            GitContext::Managed
        } else {
            GitContext::Source
        },
        values,
        input,
        files,
        limit,
    )
}

pub(super) enum GitContext {
    Managed,
    /// A managed `read-tree -v` whose progress lines go to the lock's creation
    /// control instead of its diagnostics.
    Checkout,
    Source,
    CurrentFolder,
    /// A fetch is stopped at `deadline`, for a caller that cannot cancel it.
    Fetch {
        deadline: Option<Instant>,
    },
}
pub(super) fn git_in(
    lock: &Lock,
    directory: &Path,
    context: GitContext,
    values: &[OsString],
    input: Option<&[u8]>,
    files: Option<GitFiles<'_>>,
    limit: usize,
) -> Result<Capture> {
    let stdin = match input {
        Some(input) => Stdio::from(input_file(input)?),
        None => Stdio::null(),
    };
    git_io(lock, directory, context, values, stdin, None, files, limit)
}

/// File-backed input avoids pipe deadlocks without keeping an extra copy.
pub(super) fn input_file(input: &[u8]) -> Result<File> {
    use std::io::{Seek, SeekFrom};
    let mut file = tempfile::tempfile()?;
    file.write_all(input)?;
    file.seek(SeekFrom::Start(0))?;
    Ok(file)
}

/// `git_in` with any input, and with the output written to `stdout` instead
/// of captured when it is given.
#[allow(
    clippy::too_many_arguments,
    reason = "git_in's arguments with both streams"
)]
pub(super) fn git_io(
    lock: &Lock,
    directory: &Path,
    context: GitContext,
    values: &[OsString],
    stdin: Stdio,
    stdout: Option<File>,
    files: Option<GitFiles<'_>>,
    limit: usize,
) -> Result<Capture> {
    // The user's folders may wait on macOS consent. An app worktree's Git
    // data lives in the user's repository, so its link target is checked.
    let managed = matches!(context, GitContext::Managed | GitContext::Checkout);
    if managed {
        // A role can replace `.git`; a FIFO there must not block this read.
        if let Ok(link) = admin_file(&directory.join(".git"), 16384) {
            if let Some(data) = link.strip_prefix(b"gitdir: ") {
                crate::folder_access::ensure(Path::new(std::str::from_utf8(data)?.trim()))?;
            }
        }
    } else {
        crate::folder_access::ensure(directory)?;
    }
    let mut command = Command::new("/usr/bin/git");
    command
        .env_clear()
        .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
        .env("LC_ALL", "C")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_ATTR_NOSYSTEM", "1")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        // Missing promisor objects must not launch repository-configured helpers.
        .env("GIT_NO_LAZY_FETCH", "1")
        // Older system Git may ignore GIT_NO_LAZY_FETCH. No transport is
        // authorized by a metadata, checkout, recovery or preview operation.
        .env("GIT_ALLOW_PROTOCOL", "")
        .env("GIT_LITERAL_PATHSPECS", "1")
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.untrackedCache=false",
            "-c",
            "core.splitIndex=false",
            "-c",
            "core.sparseCheckout=false",
            "-c",
            "core.sparseCheckoutCone=false",
            "-c",
            "gc.auto=0",
            "-c",
            "maintenance.auto=false",
            "-c",
            "commit.gpgSign=false",
            "-c",
            "core.quotePath=true",
        ])
        .current_dir(directory)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if matches!(context, GitContext::Fetch { .. }) {
        command
            .env("GIT_ALLOW_PROTOCOL", "https:http:ssh:git:file")
            // No total time limit: a slow but moving transfer continues until
            // the user cancels. SSH keepalive and the HTTP low-speed limit fail
            // a transfer that stops moving for about 15 seconds.
            .env(
                "GIT_SSH_COMMAND",
                "ssh -oBatchMode=yes -oConnectTimeout=10 -oServerAliveInterval=5 -oServerAliveCountMax=3",
            )
            .args([
                "-c",
                "credential.interactive=false",
                "-c",
                "http.lowSpeedLimit=1",
                "-c",
                "http.lowSpeedTime=15",
            ]);
        if let Some(agent) = std::env::var_os("SSH_AUTH_SOCK") {
            command.env("SSH_AUTH_SOCK", agent);
        }
    }
    // Fixtures check out too quickly to pass Git's progress delay.
    #[cfg(test)]
    if matches!(context, GitContext::Checkout) {
        command.env("GIT_PROGRESS_DELAY", "0");
    }
    if matches!(context, GitContext::CurrentFolder) {
        // Report Git's interpretation of pre-existing changes. Raw task file
        // comparisons separately retain the actual bytes and permission bits.
        // The caller disables all configured external filters before status.
        command.env_remove("GIT_ATTR_NOSYSTEM");
    } else {
        command.args([
            "-c",
            "core.autocrlf=false",
            "-c",
            "core.filemode=true",
            "-c",
            "core.attributesFile=/dev/null",
        ]);
    }
    // Linked worktrees read repository-local includes such as ~/shared.config.
    // HOME enables path expansion without enabling global/system configuration.
    if let Some(home_directory) = std::env::var_os("HOME") {
        command.env("HOME", home_directory);
    }
    if managed {
        let mut cached = lock.excludes.borrow_mut();
        if cached.as_ref().is_none_or(|(path, _)| path != directory) {
            let excludes = crate::workspace::user_excludes(directory);
            *cached = Some((directory.to_path_buf(), excludes));
        }
        if let Some((_, Some(excludes))) = &*cached {
            command.arg("-c").arg(excludes);
        }
    }
    if !matches!(context, GitContext::Source | GitContext::Fetch { .. }) {
        command
            .arg("--git-dir")
            .arg(directory.join(".git"))
            .arg("--work-tree")
            .arg(directory);
    }
    if !managed {
        // Standard global/system ignore rules are part of the source file list.
        // These operations do not run filters; hooks/fsmonitor are disabled.
        command
            .env_remove("GIT_CONFIG_GLOBAL")
            .env_remove("GIT_CONFIG_NOSYSTEM");
    }
    // Git's default ignore file lives here when no setting names one.
    if let Some(config_directory) = std::env::var_os("XDG_CONFIG_HOME") {
        command.env("XDG_CONFIG_HOME", config_directory);
    }
    if let Some(files) = files {
        if let Some(index) = files.index {
            command.env("GIT_INDEX_FILE", index);
        }
        if let Some((objects, repository_objects)) = files.objects {
            command.env("GIT_OBJECT_DIRECTORY", objects).env(
                "GIT_ALTERNATE_OBJECT_DIRECTORIES",
                alternate_path(repository_objects)?,
            );
        }
    }
    command.stdin(stdin);
    if let Some(stdout) = stdout {
        command.stdout(stdout);
    }
    command.args(values).process_group(0);
    let held = lock.file.try_clone()?;
    let fd: RawFd = held.as_raw_fd();
    // Git retains the operation lock if this host is killed mid-command. Only
    // async-signal-safe syscalls run after fork, before exec.
    // SAFETY: the closure only changes flags on the inherited lock descriptor,
    // which remains owned through spawn. fcntl is async-signal-safe and the
    // closure does not allocate or lock between fork and exec.
    unsafe {
        command.pre_exec(move || {
            let flags = libc::fcntl(fd, libc::F_GETFD);
            if flags < 0 || libc::fcntl(fd, libc::F_SETFD, flags & !libc::FD_CLOEXEC) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let fetch = if let GitContext::Fetch { deadline } = context {
        let out = NamedTempFile::new()?;
        let err = NamedTempFile::new()?;
        command.stdout(out.reopen()?).stderr(err.reopen()?);
        Some((out, err, deadline))
    } else {
        None
    };
    let mut child = command.spawn().context("cannot launch system Git")?;
    lock.child_running.set(true);
    let (out, err, status) = if let Some((out, err, deadline)) = fetch {
        let status = creation::wait_git(&mut child, lock, deadline);
        (
            capture(out.reopen()?, limit),
            capture(err.reopen()?, 64 * 1024),
            status,
        )
    } else {
        let stdout = child.stdout.take();
        let stderr = child.stderr.take().context("missing Git stderr")?;
        std::thread::scope(|scope| {
            let out = scope.spawn(|| match stdout {
                Some(stdout) => capture(stdout, limit),
                None => Ok(Capture {
                    bytes: Vec::new(),
                    total: 0,
                }),
            });
            let progress = match (&context, &lock.creation) {
                (GitContext::Checkout, Some(control)) => Some(control),
                _ => None,
            };
            let err = scope.spawn(move || match progress {
                Some(control) => creation::capture_checkout(stderr, 64 * 1024, control),
                None => capture(stderr, 64 * 1024),
            });
            let status = child.wait();
            (
                out.join()
                    .unwrap_or_else(|_| Err(std::io::Error::other("Git output reader failed"))),
                err.join()
                    .unwrap_or_else(|_| Err(std::io::Error::other("Git diagnostic reader failed"))),
                status,
            )
        })
    };
    let status = status.context("Could not wait for Git")?;
    lock.child_running.set(false);
    let out = out?;
    let err = err?;
    if !status.success() {
        return Err(creation::GitCommandError {
            stderr: String::from_utf8_lossy(&err.bytes).into_owned(),
            failure: creation::GitFailure::Other,
        }
        .into());
    }
    Ok(out)
}
pub(super) fn metadata(lock: &Lock, root: &Path, own: bool, values: &[&str]) -> Result<Vec<u8>> {
    metadata_in(
        lock,
        root,
        if own {
            GitContext::Managed
        } else {
            GitContext::Source
        },
        values,
    )
}
pub(super) fn metadata_in(
    lock: &Lock,
    root: &Path,
    context: GitContext,
    values: &[&str],
) -> Result<Vec<u8>> {
    let out = git_in(
        lock,
        root,
        context,
        &args(values),
        None,
        None,
        METADATA_LIMIT,
    )?;
    ensure!(
        out.total <= METADATA_LIMIT as u64,
        "Git metadata exceeds the supported size"
    );
    Ok(out.bytes)
}
pub(super) fn output_path(root: &Path, bytes: &[u8]) -> Result<PathBuf> {
    let path = std::str::from_utf8(bytes)?
        .strip_suffix('\n')
        .context("invalid Git path response")?;
    Ok(root.join(path).canonicalize()?)
}
pub(super) fn git_path(lock: &Lock, root: &Path, own: bool, name: &str) -> Result<PathBuf> {
    output_path(
        root,
        &metadata(lock, root, own, &["rev-parse", "--git-path", name])?,
    )
}
pub(super) fn regular_identity(path: &Path) -> Result<FileIdentity> {
    let meta = fs::symlink_metadata(path)?;
    ensure!(meta.is_file(), "Git connection is not a regular file");
    Ok(FileIdentity {
        device: meta.dev(),
        inode: meta.ino(),
    })
}
/// Open a regular file for reading without following a final link or waiting
/// on a FIFO that replaced it.
pub(crate) fn open_regular(path: &Path) -> Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    ensure!(file.metadata()?.is_file(), "not a regular file");
    Ok(file)
}
pub(super) fn admin_file(path: &Path, limit: usize) -> Result<Vec<u8>> {
    let file = open_regular(path)?;
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() <= limit,
        "Git administrative file exceeds its size limit"
    );
    Ok(bytes)
}
pub(super) fn connection(path: &Path, base: &Path, prefix: &str) -> Result<PathBuf> {
    let text = String::from_utf8(admin_file(path, 16384)?)?;
    let text = text.strip_suffix('\n').unwrap_or(&text);
    Ok(base
        .join(
            text.strip_prefix(prefix)
                .context("invalid Git worktree connection")?,
        )
        .canonicalize()?)
}
pub(super) fn oid(bytes: &[u8]) -> Result<String> {
    let value = std::str::from_utf8(bytes)?.trim();
    ensure!(
        [40, 64].contains(&value.len()) && value.bytes().all(|b| b.is_ascii_hexdigit()),
        "invalid Git object identity"
    );
    Ok(value.into())
}
pub(super) fn identity(path: &Path) -> Result<FileIdentity> {
    let meta = fs::symlink_metadata(path)?;
    ensure!(
        meta.is_dir() && !meta.file_type().is_symlink(),
        "workspace identity is not a directory"
    );
    Ok(FileIdentity {
        device: meta.dev(),
        inode: meta.ino(),
    })
}
pub(super) fn load(db: &Connection, id: i64) -> Result<Option<GitWorkspace>> {
    let raw: Option<String> = db
        .query_row(
            "SELECT data FROM git_workspaces WHERE task_id=?1",
            [id],
            |r| r.get(0),
        )
        .optional()?;
    raw.map(store::decode).transpose()
}
/// The folder the user picked for the task: the source of its managed
/// worktree, else its own folder. Reads Trash rows too.
pub(crate) fn project(db: &Connection, task: &Task) -> Result<PathBuf> {
    Ok(load(db, task.id)?.map_or_else(|| task.workspace.clone(), |git| git.source))
}
pub(crate) fn for_workspace(db: &Connection, workspace: &Path) -> Result<Option<GitWorkspace>> {
    let raw: Option<String> = db.query_row(
        "SELECT g.data FROM git_workspaces g JOIN tasks t ON t.id=g.task_id WHERE t.workspace=?1",
        [workspace.to_str()], |r| r.get(0),
    ).optional()?;
    raw.map(store::decode).transpose()
}
pub(crate) fn revision(db: &Connection, workspace: &Path) -> Result<String> {
    let managed = for_workspace(db, workspace)?;
    crate::workspace::revision_with_baseline(
        workspace,
        managed.as_ref().map(|v| v.source_head.as_str()),
    )
}

pub(super) fn save(db: &Connection, value: &GitWorkspace) -> Result<()> {
    db.execute(
        "UPDATE git_workspaces SET data=?2 WHERE task_id=?1",
        params![value.task_id, store::encode(value)?],
    )?;
    Ok(())
}
pub(super) fn validate(value: &GitWorkspace) -> Result<()> {
    ensure!(
        identity(&value.directory)? == value.directory_identity,
        "managed workspace directory was replaced"
    );
    let worktree = value.worktree.as_ref().context(
        "legacy snapshot is retained for manual export; create a new Git task to continue",
    )?;
    ensure!(
        !worktree.branch.is_empty(),
        "legacy snapshot worktree is retained for manual export; create a new Git task to continue"
    );
    let git_file = value.directory.join(".git");
    ensure!(
        regular_identity(&git_file)? == worktree.git_file_identity
            && Some(identity(&worktree.git_directory)?) == value.git_identity
            && identity(&worktree.common_directory)? == worktree.common_identity
            && connection(&git_file, &value.directory, "gitdir: ")? == worktree.git_directory
            && connection(
                &worktree.git_directory.join("gitdir"),
                &worktree.git_directory,
                ""
            )? == git_file
            && connection(
                &worktree.git_directory.join("commondir"),
                &worktree.git_directory,
                ""
            )? == worktree.common_directory,
        "managed Git worktree connection was replaced"
    );
    ensure!(
        admin_file(&worktree.git_directory.join("app-owner"), 128)? == value.owner_token.as_bytes(),
        "managed Git workspace ownership changed"
    );
    Ok(())
}
/// Checkouts that passed their removal checks and that Git may delete next.
/// Removal commits its database transaction before the slow scan, so a task
/// restored from Archive meanwhile is kept out through `validate_managed`,
/// which opening a terminal and every run check under the database writer.
static RETIRING: LazyLock<Mutex<BTreeSet<PathBuf>>> = LazyLock::new(Mutex::default);

/// Holds a checkout in `RETIRING` until removal ends, however it ends. Removal
/// itself must not call `validate_managed`, which would refuse its own checkout.
struct Retiring(PathBuf);
impl Retiring {
    fn hold(directory: &Path) -> Self {
        RETIRING
            .lock()
            .expect("Checkout removal holds must not be poisoned")
            .insert(directory.to_owned());
        Self(directory.to_owned())
    }
}
impl Drop for Retiring {
    fn drop(&mut self) {
        RETIRING
            .lock()
            .expect("Checkout removal holds must not be poisoned")
            .remove(&self.0);
    }
}

pub(crate) fn validate_managed(db: &Connection, workspace: &Path) -> Result<()> {
    let retiring = RETIRING
        .lock()
        .expect("Checkout removal holds must not be poisoned")
        .iter()
        .any(|path| path.starts_with(workspace) || workspace.starts_with(path));
    ensure!(
        !retiring,
        anyhow::Error::new(store::WorkspaceBusy)
            .context("The task's checkout is being cleaned up; try again shortly")
    );
    let mut query = db.prepare(
        "SELECT g.data FROM git_workspaces g JOIN tasks t ON t.id=g.task_id WHERE t.workspace=?1 OR substr(t.workspace,1,length(?1)+1)=?1||'/' OR substr(?1,1,length(t.workspace)+1)=t.workspace||'/'",
    )?;
    let rows = query.query_map([workspace.to_str()], |r| r.get::<_, String>(0))?;
    for row in rows {
        let value: GitWorkspace = store::decode(row?)?;
        ensure!(
            value.phase == GitWorkspacePhase::Ready,
            "Git workspace preparation is not complete"
        );
        validate(&value)?;
    }
    Ok(())
}

pub(super) fn relative(bytes: &[u8]) -> Result<PathBuf> {
    let path = PathBuf::from(std::str::from_utf8(bytes).context("Git file paths must be UTF-8")?);
    ensure!(
        !path.as_os_str().is_empty()
            && path
                .components()
                .all(|c| matches!(c, Component::Normal(s) if !s.eq_ignore_ascii_case(".git"))),
        "unsupported Git file path"
    );
    Ok(path)
}
// Include tracked files even when ignored, plus ordinary untracked files. Read
// actual paths rather than relying on the index stat cache.
pub(super) struct PreviewPaths {
    pub(super) selected: BTreeSet<PathBuf>,
    pub(super) index_entries: Vec<u8>,
}
pub(super) fn paths(lock: &Lock, root: &Path, own: bool) -> Result<PreviewPaths> {
    let entries = metadata(lock, root, own, &["ls-files", "--stage", "-z"])?;
    let mut paths = BTreeSet::new();
    let nonempty_entries = entries.split(|b| *b == 0).filter(|e| !e.is_empty());
    for entry in nonempty_entries {
        let split = entry
            .iter()
            .position(|b| *b == b'\t')
            .context("invalid Git index entry")?;
        let header = std::str::from_utf8(&entry[..split])?;
        let fields: Vec<_> = header.split(' ').collect();
        ensure!(
            fields.len() == 3 && fields[2] == "0",
            "resolve task index conflicts before reading a diff"
        );
        ensure!(
            fields[0] != "160000",
            "submodule workspaces are not supported yet"
        );
        paths.insert(relative(&entry[split + 1..])?);
    }
    let untracked = metadata(
        lock,
        root,
        own,
        &["ls-files", "--others", "--exclude-standard", "-z"],
    )?;
    let untracked_entries = untracked.split(|b| *b == 0).filter(|e| !e.is_empty());
    for entry in untracked_entries {
        ensure!(
            !entry.ends_with(b"/"),
            "nested Git repositories are not supported in task diffs"
        );
        paths.insert(relative(entry)?);
    }
    ensure!(
        paths.len() <= 100_000,
        "workspace contains too many Git paths"
    );
    Ok(PreviewPaths {
        selected: paths,
        index_entries: entries,
    })
}
// Index/baseline paths may now name directories or have a file or a link in
// place of an old parent directory. Those old files are deleted, as Git reports
// them; current descendants, replacement files and the link itself are selected
// separately. Never traverse a symlink parent.
pub(super) fn entry(root: &Path, relative: &Path) -> Result<Option<(PathBuf, fs::Metadata)>> {
    let mut parent = root.to_path_buf();
    for part in relative.parent().unwrap_or(Path::new("")).components() {
        parent.push(part);
        match fs::symlink_metadata(&parent) {
            Ok(info) if info.is_dir() => {}
            Ok(_) => return Ok(None),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        }
    }
    let path = root.join(relative);
    match fs::symlink_metadata(&path) {
        Ok(info) if info.is_dir() => Ok(None),
        Ok(info) => Ok(Some((path, info))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}
pub(super) fn validate_link(root: &Path, relative: &Path, path: &Path) -> Result<PathBuf> {
    let target = fs::read_link(path)?;
    resolve_link(
        root,
        relative.parent().unwrap_or(Path::new("")),
        &target,
        &mut 0,
    )?;
    Ok(target)
}
// Resolve existing links before processing subsequent `..` components. A
// missing suffix is allowed only after proving its existing prefix stays inside
// the project; lexical normalization alone cannot establish that containment.
pub(super) fn resolve_link(
    root: &Path,
    base: &Path,
    target: &Path,
    links: &mut usize,
) -> Result<PathBuf> {
    ensure!(
        !target.is_absolute(),
        "absolute symlinks are not supported in task worktrees"
    );
    let mut normalized = base.to_path_buf();
    for component in target.components() {
        match component {
            Component::CurDir => {}
            Component::Normal(name) => {
                ensure!(
                    !name.eq_ignore_ascii_case(".git"),
                    "worktree symlink points into Git metadata"
                );
                normalized.push(name);
                match fs::symlink_metadata(root.join(&normalized)) {
                    Ok(info) if info.file_type().is_symlink() => {
                        *links += 1;
                        ensure!(*links <= 40, "too many worktree symlink traversals");
                        normalized = resolve_link(
                            root,
                            normalized.parent().unwrap_or(Path::new("")),
                            &fs::read_link(root.join(&normalized))?,
                            links,
                        )?;
                    }
                    Ok(_) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error.into()),
                }
            }
            Component::ParentDir => {
                ensure!(normalized.pop(), "worktree symlink escapes the project")
            }
            _ => bail!("unsupported worktree symlink"),
        }
    }
    Ok(normalized)
}
// Product decision: a checkout that writes the working tree uses four
// workers unless the repository chose its own count. More workers gained
// little on a large repository.
const CHECKOUT_WORKERS: &str = "checkout.workers=4";
/// Parallel checkout for a command that writes many working-tree files. A
/// repository without the setting, or one Git cannot read, gets the default.
pub(super) fn parallel_checkout(lock: &Lock, root: &Path) -> Vec<OsString> {
    let chosen = metadata(
        lock,
        root,
        true,
        &["config", "--get-all", "checkout.workers"],
    )
    .is_ok_and(|value| !value.is_empty());
    if chosen {
        Vec::new()
    } else {
        args(&["-c", CHECKOUT_WORKERS])
    }
}
// Disable every configured filter, including process and required filters. Git
// still handles built-in attributes (EOL/encoding) consistently on checkout/add.
pub(super) fn without_filters(lock: &Lock, root: &Path, own: bool) -> Result<Vec<OsString>> {
    let keys = metadata(lock, root, own, &["config", "--name-only", "--list", "-z"])?;
    let mut values = Vec::new();
    let config_keys = keys.split(|b| *b == 0).filter(|k| !k.is_empty());
    for key in config_keys {
        let key = std::str::from_utf8(key)?;
        if key.starts_with("filter.") {
            if let Some((_, property)) = key.rsplit_once('.') {
                if ["clean", "smudge", "process", "required"].contains(&property) {
                    values.push("-c".into());
                    values.push(
                        format!(
                            "{key}={}",
                            if property == "required" { "false" } else { "" }
                        )
                        .into(),
                    );
                }
            }
        }
    }
    Ok(values)
}

/// Stages the listed paths, ignored ones included, hashing only those whose
/// stat data differs from their entry. `git add` with the same list as a
/// pathspec matches every entry against every path, which grows with the
/// square of the file count.
pub(super) const STAGE_PATHS: [&str; 5] = ["update-index", "--add", "--replace", "-z", "--stdin"];

// Native staging replaces repeated hash-object calls. Neither the real
// index nor the shared object database receives preview state.
pub(super) fn tree(
    lock: &Lock,
    workspace: &GitWorkspace,
    paths: PreviewPaths,
    index: &Path,
    objects: Option<(&Path, &Path)>,
    overrides: &[OsString],
) -> Result<String> {
    let root = &workspace.directory;
    let files = Some(GitFiles {
        index: Some(index),
        objects,
    });
    let with_overrides = |command: &[&str]| {
        let mut values = overrides.to_vec();
        values.extend(args(command));
        values
    };
    git(
        lock,
        root,
        true,
        &with_overrides(&["read-tree", &workspace.source_head]),
        None,
        files,
        1024,
    )?;
    // Keep conversion and mode metadata without trusting the real index's stat
    // cache or assume-unchanged flags. Baseline entries also cover untracked or
    // ignored files removed from the task index; current entries take precedence.
    let mut index_entries = paths.index_entries;
    let mut records = Vec::new();
    for relative in &paths.selected {
        let Some((path, meta)) = entry(root, relative)? else {
            // A zero mode removes the old entry without recursively adding a
            // directory that replaced it (which could contain ignored files).
            index_entries.extend_from_slice(
                format!("0 {}\t", "0".repeat(workspace.source_head.len())).as_bytes(),
            );
            index_entries.extend_from_slice(relative.as_os_str().as_encoded_bytes());
            index_entries.push(0);
            continue;
        };
        ensure!(
            meta.is_file() || meta.file_type().is_symlink(),
            "unsupported Git workspace entry: {}",
            relative.display()
        );
        if meta.file_type().is_symlink() {
            validate_link(root, relative, &path)?;
        }
        records.extend_from_slice(relative.as_os_str().as_encoded_bytes());
        records.push(0);
    }
    if !index_entries.is_empty() {
        git(
            lock,
            root,
            true,
            &with_overrides(&["update-index", "--add", "--replace", "-z", "--index-info"]),
            Some(&index_entries),
            files,
            1024,
        )?;
    }
    if !records.is_empty() {
        git(
            lock,
            root,
            true,
            &with_overrides(&STAGE_PATHS),
            Some(&records),
            files,
            1024,
        )?;
    }
    oid(&git(
        lock,
        root,
        true,
        &with_overrides(&["write-tree"]),
        None,
        files,
        1024,
    )?
    .bytes)
}

pub(super) const BRANCH_LIMIT: usize = 200;

/// Product decision: continuing after a merge has no screen to cancel from,
/// so its fetch gets this long. After it the new branch starts from the local
/// commit, as when a fetch fails.
const CONTINUATION_FETCH_LIMIT: Duration = Duration::from_secs(60);

impl Store {
    /// Read the branches and uncommitted paths of a Git project root. Returns
    /// None for a folder that is not a repository root, which can only be used
    /// as the current folder. Nothing in the project is changed.
    pub fn git_source_summary(&self, source: &Path) -> Result<Option<GitSourceSummary>> {
        self.source_summary(source, false)
    }

    /// `wait` is for task creation; a screen read reports a busy workspace.
    pub(super) fn source_summary(
        &self,
        source: &Path,
        wait: bool,
    ) -> Result<Option<GitSourceSummary>> {
        crate::folder_access::ensure(source)?;
        let source = source.canonicalize()?;
        ensure!(source.is_dir(), "project folder is missing");
        if !source.join(".git").try_exists()? {
            return Ok(None);
        }
        let lock = if wait {
            Lock::acquire_waiting(self)?
        } else {
            Lock::acquire(self)?
        };
        let top = metadata(&lock, &source, false, &["rev-parse", "--show-toplevel"])?;
        let top = std::str::from_utf8(&top)?
            .strip_suffix('\n')
            .context("invalid Git root response")?;
        if PathBuf::from(top).canonicalize()? != source {
            return Ok(None);
        }
        let default = metadata(
            &lock,
            &source,
            false,
            &["symbolic-ref", "--quiet", "refs/remotes/origin/HEAD"],
        )
        .ok()
        .and_then(|value| String::from_utf8(value).ok())
        .and_then(|value| {
            value
                .trim()
                .strip_prefix("refs/remotes/origin/")
                .map(str::to_owned)
        });
        let refs = metadata(
            &lock,
            &source,
            false,
            &[
                "for-each-ref",
                "--format=%(refname)%00%(objectname)%00%(HEAD)%00%(symref)",
                "refs/heads",
                "refs/remotes",
            ],
        )?;
        let mut branches = Vec::new();
        for line in std::str::from_utf8(&refs)?.lines() {
            let mut fields = line.split('\0');
            let (Some(name), Some(commit), Some(head)) =
                (fields.next(), fields.next(), fields.next())
            else {
                bail!("invalid Git branch response");
            };
            if fields.next().is_some_and(|v| !v.is_empty()) {
                continue;
            }
            let reference = name;
            let name = reference
                .strip_prefix("refs/heads/")
                .or_else(|| reference.strip_prefix("refs/remotes/"))
                .context("invalid branch reference")?;
            branches.push(GitBranch {
                reference: reference.into(),
                default: reference.starts_with("refs/heads/") && default.as_deref() == Some(name),
                current: head == "*",
                name: name.into(),
                commit: commit.into(),
            });
        }
        if let Some(default) = &default {
            if !branches.iter().any(|b| b.default) {
                if let Some(branch) = branches
                    .iter_mut()
                    .find(|b| b.reference == format!("refs/remotes/origin/{default}"))
                {
                    branch.default = true;
                }
            }
        }
        if !branches.iter().any(|b| b.default) {
            let configured = metadata(
                &lock,
                &source,
                false,
                &["config", "--get", "init.defaultBranch"],
            )
            .ok()
            .and_then(|v| String::from_utf8(v).ok())
            .map(|v| v.trim().to_owned());
            let name = configured
                .as_deref()
                .filter(|n| {
                    branches
                        .iter()
                        .any(|b| b.name == *n && b.reference.starts_with("refs/heads/"))
                })
                .or_else(|| {
                    ["main", "master"].into_iter().find(|n| {
                        branches
                            .iter()
                            .any(|b| b.name == *n && b.reference.starts_with("refs/heads/"))
                    })
                })
                .or_else(|| branches.iter().find(|b| b.current).map(|b| b.name.as_str()))
                .map(str::to_owned);
            for branch in &mut branches {
                branch.default = branch.reference.starts_with("refs/heads/")
                    && Some(&branch.name) == name.as_ref();
            }
        }
        // Default first, then the checked-out branch, then by name.
        branches.sort_by(|a, b| {
            (!a.default, !a.current, &a.name).cmp(&(!b.default, !b.current, &b.name))
        });
        let truncated = branches.len() > BRANCH_LIMIT;
        branches.truncate(BRANCH_LIMIT);
        let mut status_args = without_filters(&lock, &source, false)?;
        status_args.extend(args(&[
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
            "--ignore-submodules=dirty",
        ]));
        let status = refreshed_status(&lock, &self.path, &source, &status_args)?;
        let mut uncommitted = 0;
        let mut records = status.split(|b| *b == 0).filter(|r| !r.is_empty());
        while let Some(record) = records.next() {
            uncommitted += 1;
            // Renames and copies carry their original path as a second record.
            if record.iter().take(2).any(|b| matches!(b, b'R' | b'C')) {
                records.next();
            }
        }
        Ok(Some(GitSourceSummary {
            branches,
            truncated,
            uncommitted,
        }))
    }

    pub fn git_workspace(&self, task_id: i64) -> Result<Option<GitWorkspace>> {
        self.task(task_id)?;
        load(&self.db, task_id)
    }

    /// The task's Git indexes, refs and objects may live outside its working files.
    pub(crate) fn git_write_directories(&self, task_id: i64) -> Result<Vec<PathBuf>> {
        if let Some(worktree) = self.git_workspace(task_id)?.and_then(|g| g.worktree) {
            return Ok(vec![worktree.git_directory, worktree.common_directory]);
        }
        let workspace = self.task(task_id)?.workspace;
        let mut repository = None;
        for parent in workspace.ancestors() {
            if parent.join(".git").try_exists()? {
                repository = Some(parent);
                break;
            }
        }
        let Some(repository) = repository else {
            return Ok(Vec::new());
        };
        let lock = Lock::acquire_waiting(self)?;
        ["--absolute-git-dir", "--git-common-dir"]
            .into_iter()
            .map(|flag| {
                output_path(
                    repository,
                    &metadata_in(
                        &lock,
                        repository,
                        GitContext::CurrentFolder,
                        &["rev-parse", flag],
                    )?,
                )
            })
            .collect()
    }

    #[cfg(any(test, feature = "test-support"))]
    /// Start a task branch at source HEAD, leaving all source working files alone.
    /// Reuse the returned task when continuing work; creation is an explicit choice.
    pub fn create_git_task(&mut self, request: &str, source: &Path) -> Result<Task> {
        self.create_git_task_from(request, source, "HEAD")
    }

    #[cfg(any(test, feature = "test-support"))]
    /// Start at a chosen local revision. Resolve it once before creating the branch.
    pub fn create_git_task_from(
        &mut self,
        request: &str,
        source: &Path,
        base: &str,
    ) -> Result<Task> {
        self.create_git_task_with_saved_crew(request, source, base, None)
    }

    #[cfg(any(test, feature = "test-support"))]
    /// Start from a chosen commit with an explicit crew, or the tests' default.
    pub fn create_git_task_with_saved_crew(
        &mut self,
        request: &str,
        source: &Path,
        base: &str,
        crew: Option<i64>,
    ) -> Result<Task> {
        self.create_git_task_with_configuration(request, source, base, None, None, |db| {
            Ok((
                match crew {
                    Some(id) => crate::crews::choose(db, id)?,
                    None => crate::crews::fixture(db)?,
                },
                crate::TaskSettings::default(),
                false,
            ))
        })
    }

    #[cfg(any(test, feature = "test-support"))]
    /// Pin ad-hoc roles while creating the same managed Git worktree as a crew task.
    pub fn create_git_task_with_roles(
        &mut self,
        request: &str,
        source: &Path,
        base: &str,
        roles: &[crate::RoleRef],
        planner: Option<i64>,
    ) -> Result<Task> {
        self.create_git_task_with_configuration(request, source, base, None, None, |db| {
            Ok((
                crate::roles::snapshot(db, roles, planner)?,
                crate::TaskSettings::default(),
                false,
            ))
        })
    }

    pub(super) fn create_git_task_with_configuration(
        &mut self,
        request: &str,
        source: &Path,
        base: &str,
        controlled: Option<(&GitCreationControl, &super::GitStart)>,
        existing_task: Option<i64>,
        select: impl FnOnce(&Connection) -> Result<(CrewRef, crate::TaskSettings, bool)>,
    ) -> Result<Task> {
        let (control, start) = controlled.unzip();
        ensure!(!request.trim().is_empty(), "request is required");
        if let Some(control) = control {
            control.check()?;
        }
        let source = source.canonicalize()?;
        ensure!(
            source.is_dir() && !self.path.starts_with(&source),
            "task storage must be outside the source project"
        );
        let mut lock = Lock::acquire_waiting(self)?;
        lock.creation = control.cloned();
        let top = metadata(&lock, &source, false, &["rev-parse", "--show-toplevel"])?;
        ensure!(
            PathBuf::from(
                std::str::from_utf8(&top)?
                    .strip_suffix('\n')
                    .context("invalid Git root response")?
            )
            .canonicalize()?
                == source,
            "open the Git repository root to create a task"
        );
        let source_head = oid(&metadata(
            &lock,
            &source,
            false,
            &[
                "rev-parse",
                "--verify",
                "--end-of-options",
                &format!("{base}^{{commit}}"),
            ],
        )?)?;
        // A chosen start already names its branch; `base` is then its commit.
        let (base_branch, base_reference) = match start {
            Some(start) => (
                Some(start.base_branch.clone()),
                Some(start.base_reference.clone()),
            ),
            None => {
                let name = metadata(
                    &lock,
                    &source,
                    false,
                    &[
                        "rev-parse",
                        "--symbolic-full-name",
                        "--verify",
                        "--end-of-options",
                        base,
                    ],
                )?;
                let name = std::str::from_utf8(&name)?.trim_end_matches('\n');
                let branch = name
                    .strip_prefix("refs/heads/")
                    .or_else(|| name.strip_prefix("refs/remotes/"))
                    .map(str::to_owned);
                let reference = branch.as_ref().map(|_| name.to_owned());
                (branch, reference)
            }
        };
        // Validate committed paths, not the unrelated source index or dirty files.
        let entries = metadata(
            &lock,
            &source,
            false,
            &["ls-tree", "-r", "-z", &source_head],
        )?;
        let mut selected = Vec::new();
        let nonempty_entries = entries.split(|b| *b == 0).filter(|e| !e.is_empty());
        for entry in nonempty_entries {
            let split = entry
                .iter()
                .position(|b| *b == b'\t')
                .context("invalid Git tree entry")?;
            ensure!(
                !entry.starts_with(b"160000 "),
                "submodule workspaces are not supported yet"
            );
            selected.push(relative(&entry[split + 1..])?);
        }
        ensure!(
            selected.len() <= 100_000,
            "workspace contains too many Git paths"
        );
        let manager = self.path.with_extension("workspaces");
        fs::create_dir_all(&manager)?;
        let manager = manager.canonicalize()?;
        ensure!(
            !manager.starts_with(&source),
            "managed workspaces must be outside the source project"
        );
        if let Some(control) = control {
            control.check()?;
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        crate::trash::ensure_workspace_available(&tx, &source)?;
        let (reference, settings, alone) = select(&tx)?;
        let pending_directory = tempfile::Builder::new()
            .prefix("task-")
            .tempdir_in(&manager)?;
        let directory = pending_directory.path().to_path_buf();
        let token = directory
            .file_name()
            .context("missing workspace name")?
            .to_str()
            .context("invalid workspace name")?
            .to_owned();
        let (id, promoted) = if let Some(id) = existing_task {
            let original = store::task(&tx, id)?;
            ensure!(
                crate::task_plan::is_chat(&tx, id)?,
                "This chat was already promoted"
            );
            store::workspace_free(&tx, &original.workspace)?;
            let flow = crate::orchestration::storage::read_state(&tx, id)?
                .context("The chat is not prepared")?;
            ensure!(
                flow.active.is_none(),
                "Finish or stop the chat turn before making it a task"
            );
            crate::quit_stop::forget(&tx, id)?;
            tx.execute(
                "UPDATE tasks SET workspace=?2,state=?3 WHERE id=?1",
                params![id, directory.to_str(), store::encode(&TaskState::Blocked)?],
            )?;
            crate::task_plan::mark_team(&tx, id)?;
            (id, Some(flow))
        } else {
            tx.execute(
                "INSERT INTO tasks(id,request,workspace,state,initial_delivery) VALUES((SELECT value+1 FROM task_sequence),?1,?2,?3,'{\"state\":\"pending\"}')",
                params![request, directory.to_str(), store::encode(&TaskState::Blocked)?],
            )?;
            let id = tx.last_insert_rowid();
            crate::task_settings::pin(&tx, id, &settings)?;
            (id, None)
        };
        crate::crews::attach(&tx, id, reference)?;
        if alone {
            crate::task_plan::mark_alone(&tx, id)?;
        }
        let crew = crate::crews::revision(&tx, reference)?;
        crate::accounts::capture_labels(&tx, id, &crew.config)?;
        // The Lead takes over with the promotion, so a worktree that fails
        // below and is tried again still continues as the team's task.
        if let Some(mut flow) = promoted {
            crate::task_chat::seat_lead(
                &mut flow,
                &crew,
                "Continue the saved conversation as the Lead's task in this Git workspace. Choose the needed roles from the saved team.",
                "The user made this chat a task",
            )?;
            crate::orchestration::storage::update(&tx, &mut flow)?;
        }
        let mut value = GitWorkspace {
            checkout_commit: None,
            retired: false,
            continued_after_merge: 0,
            session_boundary: if existing_task.is_some() {
                tx.query_row(
                    "SELECT coalesce(max(id),0) FROM attempts WHERE task_id=?1",
                    [id],
                    |r| r.get(0),
                )?
            } else {
                0
            },
            task_id: id,
            source,
            directory: directory.clone(),
            source_head,
            base_reference,
            base_branch,
            fetch_error: start.and_then(|start| start.fetch_error.clone()),
            include_error: None,
            initial_revision: None,
            phase: GitWorkspacePhase::Preparing,
            directory_identity: identity(&directory)?,
            git_identity: None,
            worktree: None,
            planned_branch: None,
            owner_token: token,
        };
        tx.execute(
            "INSERT INTO git_workspaces(task_id,data) VALUES(?1,?2)",
            params![id, store::encode(&value)?],
        )?;
        store::audit(&tx, id, None, "git_workspace_preparing", &value)?;
        if let Some(control) = control {
            control.record_task(Some(id));
        }
        if let Err(error) = tx.commit() {
            if let Some(control) = control {
                control.record_task(None);
            }
            return Err(error.into());
        }
        // Failed configuration validation must not leave an untracked workspace.
        let _ = pending_directory.keep();
        self.prepare_git(&lock, &mut value, &selected)
            .with_context(|| {
                format!("Git task {id} remains recorded; inspect its workspace before recovery")
            })?;
        self.task(id)
    }
    pub(super) fn prepare_git(
        &mut self,
        lock: &Lock,
        value: &mut GitWorkspace,
        selected: &[PathBuf],
    ) -> Result<()> {
        let commit = value
            .checkout_commit
            .clone()
            .unwrap_or_else(|| value.source_head.clone());
        let exists = |branch: &str| {
            metadata(
                lock,
                &value.source,
                false,
                &[
                    "show-ref",
                    "--verify",
                    "--quiet",
                    &format!("refs/heads/{branch}"),
                ],
            )
            .is_ok()
        };
        // A user's branch named `task` leaves no room for `task/...` refs.
        let prefix = if exists("task") {
            value.owner_token.clone()
        } else {
            format!("task/{}", value.owner_token)
        };
        let mut branch = prefix.clone();
        let mut suffix = 2;
        while exists(&branch) {
            branch = format!("{prefix}-{suffix}");
            suffix += 1;
        }
        let mut add = args(&[
            "worktree",
            "add",
            "-b",
            &branch,
            "--no-checkout",
            "--lock",
            "--reason",
            "App task",
        ]);
        add.push(value.directory.as_os_str().to_owned());
        add.push(commit.clone().into());
        value.planned_branch = Some(branch.clone());
        save(&self.db, value)?;
        git(lock, &value.source, false, &add, None, None, 1024)
            .map_err(|error| full_disk_error(error, free_bytes(&value.directory)))?;
        let git_directory = output_path(
            &value.directory,
            &metadata(
                lock,
                &value.directory,
                true,
                &["rev-parse", "--absolute-git-dir"],
            )?,
        )?;
        let common_directory = output_path(
            &value.directory,
            &metadata(
                lock,
                &value.directory,
                true,
                &["rev-parse", "--git-common-dir"],
            )?,
        )?;
        value.git_identity = Some(identity(&git_directory)?);
        value.worktree = Some(GitWorktree {
            common_identity: identity(&common_directory)?,
            git_file_identity: regular_identity(&value.directory.join(".git"))?,
            branch,
            git_directory: git_directory.clone(),
            common_directory,
            retired_commit: None,
        });
        value.planned_branch = None;
        fs::write(git_directory.join("app-owner"), &value.owner_token)?;
        save(&self.db, value)?;
        if let Some(control) = &lock.creation {
            control.phase(GitCreationPhase::CheckingOut)?;
        }
        let mut checkout = without_filters(lock, &value.directory, true)?;
        checkout.extend(parallel_checkout(lock, &value.directory));
        // Product decision: Git prints a percentage only once a checkout
        // outlasts its default delay, so a quick checkout shows none.
        checkout.push("read-tree".into());
        let context = if lock.creation.is_some() {
            checkout.push("-v".into());
            GitContext::Checkout
        } else {
            GitContext::Managed
        };
        checkout.extend(args(&["--reset", "-u", &commit]));
        git_in(lock, &value.directory, context, &checkout, None, None, 1024)
            .map_err(|error| full_disk_error(error, free_bytes(&value.directory)))?;
        if let Some(control) = &lock.creation {
            control.check()?;
        }
        for relative in selected {
            if let Some((path, meta)) = entry(&value.directory, relative)? {
                if meta.file_type().is_symlink() {
                    validate_link(&value.directory, relative, &path)?;
                }
            }
        }
        copy_local_files(lock, value)?;
        #[cfg(test)]
        tests::after_checkout(value);
        value.initial_revision = Some(crate::workspace::revision_with_baseline(
            &value.directory,
            Some(&value.source_head),
        )?);
        value.phase = GitWorkspacePhase::Prepared;
        save(&self.db, value)?;
        if let Some(control) = &lock.creation {
            control.check()?;
        }
        self.finalize_git(value)
    }
    pub(super) fn finalize_git(&mut self, value: &mut GitWorkspace) -> Result<()> {
        validate(value)?;
        ensure!(
            value.initial_revision.as_ref()
                == Some(&crate::workspace::revision_with_baseline(
                    &value.directory,
                    Some(&value.source_head)
                )?),
            "prepared workspace changed before activation"
        );
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        ensure!(
            store::task(&tx, value.task_id)?.state == TaskState::Blocked,
            "prepared task state changed"
        );
        value.phase = GitWorkspacePhase::Ready;
        save(&tx, value)?;
        store::workspace_free(&tx, &value.directory)?;
        store::state(&tx, value.task_id, TaskState::Ready)?;
        store::checkpoint(
            &tx,
            &store::task(&tx, value.task_id)?,
            None,
            Progress::default(),
        )?;
        store::audit(&tx, value.task_id, None, "git_workspace_ready", value)?;
        tx.commit()?;
        Ok(())
    }
    /// Reattach a validated workspace, or finish an already sealed preparation.
    /// Incomplete checkout stays blocked; it is never replayed on reopen.
    pub fn recover_git_workspace(&mut self, task_id: i64) -> Result<GitWorkspace> {
        let lock = Lock::acquire_waiting(self)?;
        let mut value = load(&self.db, task_id)?.context("task has no managed Git workspace")?;
        ensure!(
            matches!(
                value.phase,
                GitWorkspacePhase::Ready | GitWorkspacePhase::Prepared
            ),
            "workspace checkout was interrupted before sealing; partial files remain blocked"
        );
        validate(&value)?;
        let commit = &value.source_head;
        metadata(
            &lock,
            &value.directory,
            true,
            &["cat-file", "-e", &format!("{commit}^{{commit}}")],
        )?;
        if value.phase == GitWorkspacePhase::Prepared {
            self.finalize_git(&mut value)?;
        }
        Ok(value)
    }
    /// Recreate a removed checkout on the saved task branch, recreating the
    /// branch at its saved commit if the user deleted it. A newly observed
    /// merged PR instead starts a fresh branch at the saved starting branch,
    /// refreshed from its remote like a new task's.
    /// This runs only at explicit execution admission, never while listing.
    pub fn continue_git_workspace(&mut self, task_id: i64) -> Result<Option<GitWorkspace>> {
        let Some(mut value) = load(&self.db, task_id)? else {
            return Ok(None);
        };
        store::workspace_writers_free(&self.db, &value.directory)?;
        if value.phase == GitWorkspacePhase::Restoring {
            let lock = Lock::acquire_waiting(self)?;
            self.reset_unregistered_restore(&lock, &mut value)?;
        }
        ensure!(
            value.phase != GitWorkspacePhase::Restoring,
            "Worktree restoration was interrupted; inspect the partial files before recovery"
        );
        let flow = self.workflow(task_id)?;
        let merged = flow
            .iter()
            .flat_map(|flow| &flow.pull_requests)
            .filter(|pr| pr.pr.state == "merged")
            .map(|pr| pr.tool_id)
            .max()
            .unwrap_or(0);
        // Merge into main brought the branch into the local starting branch.
        let merged_locally = flow
            .as_ref()
            .and_then(|flow| flow.local_merge.as_ref())
            .is_some_and(|m| !m.continued);
        if merged > value.continued_after_merge || merged_locally {
            let base = value
                .base_reference
                .as_deref()
                .context("This task has no saved starting branch")?;
            // The merge happened on the remote, so refresh the starting branch
            // the way a new task does. This takes the Git lock itself. It runs
            // first: a starting branch that is gone leaves the old checkout.
            let start = self
                .refresh_git_start(
                    &value.source,
                    base.to_owned(),
                    &GitCreationControl::new(|| {}),
                    Some(CONTINUATION_FETCH_LIMIT),
                    false,
                )
                .with_context(|| {
                    format!(
                        "The starting branch {base} could not be read to continue after the merge"
                    )
                })?;
            // A dirty old checkout remains on its old branch. It never becomes
            // the input for the new continuation branch.
            let kept = !self.retire_git_workspace(task_id)?;
            let lock = Lock::acquire_waiting(self)?;
            let commit = start.commit;
            value.fetch_error = start.fetch_error;
            let manager = self.path.with_extension("workspaces");
            let directory = tempfile::Builder::new()
                .prefix("task-")
                .tempdir_in(&manager)?;
            let old = value.clone();
            value.directory = directory.path().to_path_buf();
            value.owner_token = value
                .directory
                .file_name()
                .context("Missing worktree name")?
                .to_str()
                .context("Invalid worktree name")?
                .to_owned();
            value.directory_identity = identity(&value.directory)?;
            value.git_identity = None;
            value.worktree = None;
            value.retired = false;
            value.continued_after_merge = merged.max(value.continued_after_merge);
            value.session_boundary = self.db.query_row(
                "SELECT coalesce(max(id),0) FROM attempts WHERE task_id=?1",
                [task_id],
                |r| r.get(0),
            )?;
            value.source_head = commit;
            value.checkout_commit = None;
            value.initial_revision = None;
            value.phase = GitWorkspacePhase::Preparing;
            let tx = self
                .db
                .transaction_with_behavior(TransactionBehavior::Immediate)?;
            tx.execute(
                "UPDATE tasks SET workspace=?2 WHERE id=?1",
                params![task_id, value.directory.to_str()],
            )?;
            store::state(&tx, task_id, TaskState::Blocked)?;
            save(&tx, &value)?;
            if kept {
                super::workspace_retry::keep_previous(&tx, &old)?;
            }
            if merged_locally {
                if let Some(mut flow) = crate::orchestration::storage::read(&tx, task_id)? {
                    if let Some(local) = flow.local_merge.as_mut() {
                        local.continued = true;
                    }
                    crate::orchestration::storage::update(&tx, &mut flow)?;
                }
            }
            store::audit(
                &tx,
                task_id,
                None,
                "git_continuation_started",
                &serde_json::json!({"previous":old,"next":value}),
            )?;
            tx.commit()?;
            let _ = directory.keep();
            let selected = metadata(
                &lock,
                &value.source,
                false,
                &["ls-tree", "-r", "--name-only", "-z", &value.source_head],
            )?
            .split(|b| *b == 0)
            .filter(|path| !path.is_empty())
            .map(relative)
            .collect::<Result<Vec<_>>>()?;
            self.prepare_git(&lock, &mut value, &selected)?;
            return Ok(Some(value));
        }
        if !value.retired {
            return Ok(Some(self.recover_git_workspace(task_id)?));
        }
        let lock = Lock::acquire_waiting(self)?;
        let worktree = value
            .worktree
            .clone()
            .context("The saved task branch is unavailable")?;
        ensure!(
            identity(&worktree.common_directory)? == worktree.common_identity,
            "The source Git repository changed"
        );
        ensure!(
            !value.directory.try_exists()?,
            "The previous worktree path is occupied"
        );
        // Resolve what can be refused before the record changes, so a failed
        // restore leaves the task retired and able to try again.
        let (commit, branch_exists) = retired_commit(&lock, &value)?;
        let mut add = args(&[
            "worktree",
            "add",
            "--no-checkout",
            "--lock",
            "--reason",
            "App task",
        ]);
        if !branch_exists {
            add.extend(args(&["-b", &worktree.branch]));
        }
        add.push(value.directory.as_os_str().to_owned());
        add.push(
            if branch_exists {
                &worktree.branch
            } else {
                &commit
            }
            .into(),
        );
        // Saved first: a host killed during the next command leaves a
        // registered worktree that only an explicit retry may replace.
        value.phase = GitWorkspacePhase::Restoring;
        save(&self.db, &value)?;
        if let Err(error) = git(&lock, &value.source, false, &add, None, None, 1024) {
            self.reset_unregistered_restore(&lock, &mut value)?;
            return Err(error.context(format!(
                "Could not check out the task branch {} again",
                worktree.branch
            )));
        }
        value.directory_identity = identity(&value.directory)?;
        let git_directory = output_path(
            &value.directory,
            &metadata(
                &lock,
                &value.directory,
                true,
                &["rev-parse", "--absolute-git-dir"],
            )?,
        )?;
        value.git_identity = Some(identity(&git_directory)?);
        value.worktree = Some(GitWorktree {
            git_file_identity: regular_identity(&value.directory.join(".git"))?,
            git_directory: git_directory.clone(),
            retired_commit: None,
            ..worktree
        });
        fs::write(git_directory.join("app-owner"), &value.owner_token)?;
        // Seal ownership before checkout so recovery can always find this worktree.
        value.checkout_commit = Some(commit.clone());
        value.retired = false;
        save(&self.db, &value)?;
        let mut checkout = without_filters(&lock, &value.directory, true)?;
        checkout.extend(parallel_checkout(&lock, &value.directory));
        checkout.extend(args(&["read-tree", "--reset", "-u", &commit]));
        git(&lock, &value.directory, true, &checkout, None, None, 1024)?;
        let paths = paths(&lock, &value.directory, true)?;
        for relative in paths.selected {
            if let Some((path, info)) = entry(&value.directory, &relative)? {
                if info.file_type().is_symlink() {
                    validate_link(&value.directory, &relative, &path)?;
                }
            }
        }
        copy_local_files(&lock, &mut value)?;
        value.phase = GitWorkspacePhase::Ready;
        save(&self.db, &value)?;
        store::audit(&self.db, task_id, None, "git_workspace_restored", &value)?;
        Ok(Some(value))
    }

    /// Return a restore that stopped before Git registered the worktree to its
    /// retired record, so it runs again. Git registers nothing when it refuses,
    /// such as while the branch is checked out elsewhere, and an earlier
    /// version left an empty folder. A registered worktree, or a folder with
    /// files, needs an explicit retry.
    fn reset_unregistered_restore(&self, lock: &Lock, value: &mut GitWorkspace) -> Result<()> {
        if value.phase == GitWorkspacePhase::Restoring
            && value.retired
            && !registered(lock, value)?
            && remove_if_empty(&value.directory)?
        {
            value.phase = GitWorkspacePhase::Ready;
            save(&self.db, value)?;
        }
        Ok(())
    }

    pub fn merged_workspace_can_retire(&self, task_id: i64) -> Result<bool> {
        let Some(value) = load(&self.db, task_id)? else {
            return Ok(false);
        };
        Ok(!value.retired
            && self.workflow(task_id)?.is_some_and(|flow| {
                flow.pull_requests
                    .iter()
                    .any(|pr| pr.pr.state == "merged" && pr.tool_id > value.continued_after_merge)
            }))
    }

    /// Compare current task files to the selected starting commit. Never stages the
    /// task's index or applies changes to the original project.
    pub fn git_diff(&mut self, task_id: i64) -> Result<GitDiff> {
        let lock = Lock::acquire(self)?;
        let tx = self.db.unchecked_transaction()?;
        let value = load(&tx, task_id)?.context("task has no managed Git workspace")?;
        if value.retired {
            let tree = value
                .worktree
                .as_ref()
                .context("The saved task branch is unavailable")?;
            ensure!(
                identity(&tree.common_directory)? == tree.common_identity,
                "The source Git repository changed"
            );
            let directory = tree
                .common_directory
                .to_str()
                .context("The Git directory path is invalid")?;
            let current = branch_commit(&lock, tree)?;
            let (files, patch) = diff_trees(
                &lock,
                &tree.common_directory,
                false,
                (&value.source_head, &current),
                None,
                &outside_checkout(directory, &current),
            )?;
            return Ok(GitDiff {
                files,
                baseline_commit: value.source_head,
                workspace_revision: current,
                truncated: patch.total > patch.bytes.len() as u64,
                total_bytes: patch.total,
                patch: patch.bytes,
            });
        }
        let observed = WorkspaceRead::observe(&tx, task_id)?;
        #[cfg(test)]
        tests::after_check();
        let revision =
            crate::workspace::revision_with_baseline(&value.directory, Some(&value.source_head))?;
        let baseline = &value.source_head;
        let mut selected = paths(&lock, &value.directory, true)?;
        // A command may unstage a baseline file or change ignore rules. Its
        // actual contents still belong to the task's comparison boundary.
        let baseline_entries = metadata(
            &lock,
            &value.directory,
            true,
            &["ls-tree", "-r", "--name-only", "-z", baseline],
        )?;
        let baseline_paths = baseline_entries
            .split(|byte| *byte == 0)
            .filter(|path| !path.is_empty());
        for path in baseline_paths {
            selected.selected.insert(relative(path)?);
        }
        let temporary =
            NamedTempFile::new_in(self.path.parent().context("missing store directory")?)?;
        let index = temporary.path().to_path_buf();
        fs::remove_file(&index)?;
        let objects = tempfile::tempdir_in(self.path.parent().context("missing store directory")?)?;
        let repository_objects = git_path(&lock, &value.directory, true, "objects")?;
        let overrides = without_filters(&lock, &value.directory, true)?;
        let current = tree(
            &lock,
            &value,
            selected,
            &index,
            Some((objects.path(), &repository_objects)),
            &overrides,
        )?;
        let baseline = value.source_head.clone();
        let (files, out) = diff_trees(
            &lock,
            &value.directory,
            true,
            (&baseline, &current),
            Some(GitFiles {
                index: Some(&index),
                objects: Some((objects.path(), &repository_objects)),
            }),
            &overrides,
        )?;
        ensure!(
            crate::workspace::revision_with_baseline(&value.directory, Some(&value.source_head))?
                == revision,
            anyhow::Error::new(store::WorkspaceReadChanged)
                .context("workspace changed while reading its diff")
        );
        tx.commit()?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        observed.validate(&tx)?;
        tx.commit()?;
        Ok(GitDiff {
            files,
            baseline_commit: baseline,
            workspace_revision: revision,
            truncated: out.total > out.bytes.len() as u64,
            total_bytes: out.total,
            patch: out.bytes,
        })
    }
}

// A nested repository can own history used by checkouts outside this store.
// Walk one directory at a time, without following links or retaining all paths.
pub(crate) fn ensure_no_nested_git(root: &Path) -> Result<()> {
    fn ensure_not_bare(path: &Path) -> Result<()> {
        let metadata = |name: &str| -> Result<Option<fs::Metadata>> {
            match fs::symlink_metadata(path.join(name)) {
                Ok(value) => Ok(Some(value)),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
                Err(e) => Err(e.into()),
            }
        };
        // Bare repositories have no .git marker. Also retain stores whose HEAD
        // or object directory is a link; inspection must never follow it.
        let bare = metadata("HEAD")?.is_some_and(|m| m.is_file() || m.is_symlink())
            && metadata("objects")?.is_some_and(|m| m.is_dir() || m.is_symlink());
        ensure!(
            !bare,
            "The workspace contains a separate Git repository and cannot be cleaned up automatically"
        );
        Ok(())
    }
    // The original directory can itself become a bare repository after its
    // checkout pointer is removed, without changing its directory identity.
    ensure_not_bare(root)?;
    let mut directories = vec![fs::read_dir(root)?];
    while let Some(directory) = directories.last_mut() {
        let Some(entry) = directory.next() else {
            directories.pop();
            continue;
        };
        let entry = entry?;
        if entry.file_name().eq_ignore_ascii_case(".git") {
            ensure!(
                directories.len() == 1 && entry.file_name() == ".git",
                "The workspace contains a separate Git repository and cannot be cleaned up automatically"
            );
            continue; // The managed checkout's own .git pointer was validated.
        }
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let path = entry.path();
        ensure_not_bare(&path)?;
        ensure!(
            directories.len() < 128,
            "The workspace is too deeply nested to inspect Git repositories safely"
        );
        directories.push(fs::read_dir(path)?);
    }
    Ok(())
}

/// Remove `directory` when it is empty. Returns whether nothing is there now;
/// a folder with anything in it is left alone.
fn remove_if_empty(directory: &Path) -> Result<bool> {
    match fs::remove_dir(directory) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::DirectoryNotEmpty => Ok(false),
        Err(error) => match fs::symlink_metadata(directory) {
            Ok(_) => Ok(false),
            Err(_) => Err(error.into()),
        },
    }
}

/// The local branch a checkout's HEAD is on, if it is on one.
fn current_branch(lock: &Lock, directory: &Path) -> Option<String> {
    let head = metadata(lock, directory, true, &["symbolic-ref", "--quiet", "HEAD"]).ok()?;
    let branch = std::str::from_utf8(&head)
        .ok()?
        .strip_suffix('\n')?
        .strip_prefix("refs/heads/")?;
    Some(branch.to_owned())
}

/// Run a query in the repository the worktree belongs to, which needs no
/// checkout to exist.
fn repository_metadata(lock: &Lock, worktree: &GitWorktree, values: &[&str]) -> Result<Vec<u8>> {
    let directory = worktree
        .common_directory
        .to_str()
        .context("The Git directory path is invalid")?;
    let mut arguments = vec!["--git-dir", directory];
    arguments.extend(values);
    metadata(lock, &worktree.common_directory, false, &arguments)
}

fn branch_commit(lock: &Lock, worktree: &GitWorktree) -> Result<String> {
    let branch = format!("refs/heads/{}^{{commit}}", worktree.branch);
    oid(&repository_metadata(
        lock,
        worktree,
        &["rev-parse", "--verify", "--end-of-options", &branch],
    )?)
}

/// Whether the repository still registers a worktree at the record's folder,
/// including one whose folder is gone.
fn registered(lock: &Lock, value: &GitWorkspace) -> Result<bool> {
    let worktree = value
        .worktree
        .as_ref()
        .context("The saved task branch is missing")?;
    let listed = repository_metadata(lock, worktree, &["worktree", "list", "--porcelain"])?;
    Ok(lists(
        &listed,
        "worktree",
        value.directory.as_os_str().as_encoded_bytes(),
    ))
}

/// Whether `git worktree list --porcelain` output has the line `key value`.
fn lists(listed: &[u8], key: &str, value: &[u8]) -> bool {
    listed.split(|b| *b == b'\n').any(|line| {
        line.strip_prefix(key.as_bytes())
            .and_then(|rest| rest.strip_prefix(b" "))
            .is_some_and(|rest| rest == value)
    })
}

/// The commit a retired checkout returns to, and whether its branch still
/// exists. When the user deleted the branch, this is the commit saved at
/// retirement, as long as the repository still has it.
pub(super) fn retired_commit(lock: &Lock, value: &GitWorkspace) -> Result<(String, bool)> {
    let worktree = value
        .worktree
        .as_ref()
        .context("The saved task branch is missing")?;
    if let Ok(commit) = branch_commit(lock, worktree) {
        return Ok((commit, true));
    }
    let deleted = || format!("The task branch {} was deleted", worktree.branch);
    let commit = worktree.retired_commit.clone().with_context(deleted)?;
    metadata(
        lock,
        &value.source,
        false,
        &["cat-file", "-e", &format!("{commit}^{{commit}}")],
    )
    .with_context(|| format!("{} and the repository no longer has its commits", deleted()))?;
    Ok((commit, false))
}

/// Whether the repository the worktree belongs to is still at its recorded
/// path. Once the user has moved, deleted or replaced it, its refs and its
/// registration of the worktree are out of reach.
pub(super) fn source_repository_present(worktree: &GitWorktree) -> Result<bool> {
    match fs::symlink_metadata(&worktree.common_directory) {
        Ok(info) => Ok(info.is_dir()
            && (info.dev(), info.ino())
                == (
                    worktree.common_identity.device,
                    worktree.common_identity.inode,
                )),
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) =>
        {
            Ok(false)
        }
        Err(error) => Err(error.into()),
    }
}

/// Release the lock creation put on the registration. A failure is ignored:
/// it may already be unlocked after an interrupted cleanup.
fn unlock_worktree(lock: &Lock, directory: &Path, worktree: &GitWorktree) {
    let mut unlock = args(&["--git-dir"]);
    unlock.push(worktree.common_directory.as_os_str().to_owned());
    unlock.extend(args(&["worktree", "unlock", "--"]));
    unlock.push(directory.as_os_str().to_owned());
    let _ = git(
        lock,
        &worktree.common_directory,
        false,
        &unlock,
        None,
        None,
        1024,
    );
}

pub(super) fn validate_removal_registration(value: &GitWorkspace) -> Result<()> {
    let worktree = value.worktree.as_ref().context("missing Git worktree")?;
    ensure!(
        Some(identity(&worktree.git_directory)?) == value.git_identity
            && identity(&worktree.common_directory)? == worktree.common_identity
            && Path::new(
                String::from_utf8(admin_file(&worktree.git_directory.join("gitdir"), 16384)?)?
                    .trim_end_matches('\n')
            ) == value.directory.join(".git")
            && connection(
                &worktree.git_directory.join("commondir"),
                &worktree.git_directory,
                ""
            )? == worktree.common_directory
            && admin_file(&worktree.git_directory.join("app-owner"), 128)?
                == value.owner_token.as_bytes(),
        "Ownership of the Git workspace changed during cleanup"
    );
    Ok(())
}

/// Whether a purge can finish the task's checkout. A record without its Git
/// registration is removable only while it was still being prepared, so the
/// purge refuses the others before it deletes anything.
pub(crate) fn ensure_removable(db: &Connection, id: i64) -> Result<()> {
    match load(db, id)? {
        Some(value) => ensure_record_removable(&value, true),
        None => Ok(()),
    }
}

fn ensure_record_removable(value: &GitWorkspace, purging: bool) -> Result<()> {
    ensure!(
        value.retired
            || value.worktree.is_some()
            || (purging && value.phase == GitWorkspacePhase::Preparing),
        "Workspaces in the legacy format cannot be cleaned up automatically"
    );
    Ok(())
}

fn ensure_same_folder(value: &GitWorkspace) -> Result<()> {
    ensure!(
        identity(&value.directory)? == value.directory_identity,
        "The workspace was replaced with a different folder during cleanup"
    );
    Ok(())
}

fn audit_kept(db: &Connection, id: i64, error: &anyhow::Error) -> Result<()> {
    store::audit(db, id, None, "git_workspace_kept", &format!("{error:#}"))
}

/// Why a checkout is being removed. A purge also removes a checkout that never
/// finished preparing; Archive's retry first confirms the task is still
/// archived, under the same transaction.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Removal {
    Retire,
    RetireArchived,
    Purge,
}

/// Where a checkout's record is kept: the task's own record, or a row of
/// `git_workspace_retries` for a checkout the task moved away from.
#[derive(Clone, Copy)]
enum CheckoutRecord {
    Current,
    Previous(i64),
}

/// Whether the task is archived and outside Trash, as Archive's retry needs.
fn archived_outside_trash(db: &Connection, id: i64) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM task_details WHERE task_id=?1 AND archived=1) AND NOT EXISTS(SELECT 1 FROM task_trash WHERE task_id=?1)",
        [id],
        |r| r.get(0),
    )?)
}

/// Delete a branch that a preparation made, while it still holds the task's
/// starting commit and no checkout has it. A branch at any other commit, such
/// as one a retry of a restore made at the task's last work, stays. A failure
/// leaves the branch, like any other branch the purge keeps.
fn delete_start_branch(
    value: &GitWorkspace,
    branch: &str,
    run: impl Fn(&[&str]) -> Result<Vec<u8>>,
) {
    let commit = &value.source_head;
    let reference = format!("refs/heads/{branch}");
    let Ok(listed) = run(&["worktree", "list", "--porcelain"]) else {
        return;
    };
    if lists(&listed, "branch", reference.as_bytes()) {
        return;
    }
    // update-ref deletes only while the branch still holds `commit`.
    let _ = run(&["update-ref", "-d", &reference, commit]);
}

impl Store {
    /// Remove the task's checkouts for a purge: the current one and those that
    /// Try again or a continuation left behind. An earlier checkout that cannot
    /// be verified stays, like any unverified folder, and does not stop the
    /// purge.
    pub(crate) fn remove_trashed_git_workspace(&mut self, id: i64) -> Result<()> {
        for (row, value) in super::workspace_retry::previous(&self.db, id)? {
            if let Err(error) =
                self.remove_owned_checkout(value, Removal::Purge, CheckoutRecord::Previous(row))
            {
                audit_kept(&self.db, id, &error)?;
            }
        }
        self.remove_owned_git_workspace(id, Removal::Purge)
            .map(|_| ())
    }

    /// Remove a stopped, clean managed checkout. Branches and records survive.
    /// A checkout that is not on its task branch, has uncommitted changes or
    /// holds local files of its own (`holds_local_files`) stays in place,
    /// including on permanent record deletion, and so does one whose local
    /// files cannot be checked. Permanent deletion also removes a checkout
    /// that never finished preparing, with the branch it started.
    pub fn retire_git_workspace(&mut self, id: i64) -> Result<bool> {
        self.remove_owned_git_workspace(id, Removal::Retire)
    }

    /// Archived tasks outside Trash whose checkout is still on disk, because
    /// Archive could not remove it or kept it. Purge handles Trash, and a
    /// checkout that is preparing or restoring is not removable.
    pub fn archived_git_checkouts(&self) -> Result<Vec<i64>> {
        let mut query = self.db.prepare("SELECT g.task_id FROM git_workspaces g JOIN task_details d ON d.task_id=g.task_id WHERE d.archived=1 AND NOT EXISTS(SELECT 1 FROM task_trash WHERE task_id=g.task_id) ORDER BY g.task_id")?;
        let ids = query
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<i64>>>()?;
        let mut checkouts = Vec::new();
        for id in ids {
            if load(&self.db, id)?.is_some_and(|value| {
                !value.retired
                    && value.worktree.is_some()
                    && matches!(
                        value.phase,
                        GitWorkspacePhase::Prepared | GitWorkspacePhase::Ready
                    )
            }) {
                checkouts.push(id);
            }
        }
        Ok(checkouts)
    }

    /// The task's managed checkout while it is on disk and ready, which
    /// `retire_git_workspace` may remove; none for a task without one.
    pub fn task_checkout(&self, id: i64) -> Result<Option<PathBuf>> {
        Ok(load(&self.db, id)?
            .filter(|value| {
                !value.retired
                    && value.worktree.is_some()
                    && matches!(
                        value.phase,
                        GitWorkspacePhase::Prepared | GitWorkspacePhase::Ready
                    )
            })
            .map(|value| value.directory))
    }

    /// `retire_git_workspace` for a task that is still archived and outside
    /// Trash. A task restored from Archive meanwhile keeps its checkout, which
    /// returns `false` like a checkout that holds work.
    pub fn retire_archived_git_workspace(&mut self, id: i64) -> Result<bool> {
        self.remove_owned_git_workspace(id, Removal::RetireArchived)
    }

    fn remove_owned_git_workspace(&mut self, id: i64, removal: Removal) -> Result<bool> {
        let Some(value) = load(&self.db, id)? else {
            return Ok(false);
        };
        self.remove_owned_checkout(value, removal, CheckoutRecord::Current)
    }

    fn remove_owned_checkout(
        &mut self,
        value: GitWorkspace,
        removal: Removal,
        record: CheckoutRecord,
    ) -> Result<bool> {
        let id = value.task_id;
        let purging = removal == Removal::Purge;
        if value.retired {
            return Ok(true);
        }
        let lock = Lock::acquire(self)?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        match removal {
            Removal::Purge => {
                let marked: bool = tx.query_row(
                    "SELECT purging FROM task_trash WHERE task_id=?1",
                    [id],
                    |r| r.get(0),
                )?;
                ensure!(marked, "The task is not marked for permanent deletion");
            }
            Removal::RetireArchived => {
                if !archived_outside_trash(&tx, id)? {
                    return Ok(false);
                }
            }
            Removal::Retire => {}
        }
        store::workspace_writers_free(&tx, &value.directory)?;
        crate::terminal::ensure_workspace_idle(&value.directory)?;
        let manager = self.path.with_extension("workspaces");
        ensure!(
            manager.canonicalize()? == manager
                && value.directory.parent() == Some(manager.as_path()),
            "This is not an app-managed workspace"
        );
        let shared: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM tasks WHERE id<>?1 AND (workspace=?2 OR substr(workspace,1,length(?2)+1)=?2||'/' OR substr(?2,1,length(workspace)+1)=workspace||'/'))", params![id,value.directory.to_str()], |r| r.get(0))?;
        ensure!(!shared, "Another task is using this folder");
        let shared_git: bool = tx.query_row("WITH paths(path) AS (SELECT json_extract(data,'$.worktree.common_directory') FROM git_workspaces WHERE task_id<>?1 UNION ALL SELECT json_extract(data,'$.worktree.git_directory') FROM git_workspaces WHERE task_id<>?1) SELECT EXISTS(SELECT 1 FROM paths WHERE path=?2 OR substr(path,1,length(?2)+1)=?2||'/')", params![id,value.directory.to_str()], |r| r.get(0))?;
        ensure!(
            !shared_git,
            "The workspace contains another task's Git repository and cannot be cleaned up automatically"
        );
        // The durable purging marker blocks restore and direct workspace reuse;
        // the Git lock also excludes creating another managed reference. The
        // hold keeps terminals and runs out of a checkout that Archive or a
        // merge retires. Release the database writer before scanning or
        // removing a large checkout.
        let _retiring = Retiring::hold(&value.directory);
        tx.commit()?;
        #[cfg(test)]
        tests::after_check();
        // A checkout that never finished preparing ran no attempt, so it holds
        // no user work: only what checkout and the local file copy wrote. A
        // purge removes it whatever its status, after the checks of identity
        // and ownership below.
        let unfinished = purging && value.phase == GitWorkspacePhase::Preparing;
        ensure_record_removable(&value, purging)?;
        let Some(worktree) = value.worktree.clone() else {
            return self.remove_unregistered(&lock, value, record);
        };
        // A checkout that stays after permanent deletion becomes the user's,
        // so its registration is unlocked for plain `git worktree` commands.
        let keep = || {
            if purging {
                unlock_worktree(&lock, &value.directory, &worktree);
            }
            Ok(false)
        };
        // The checkout's Git folder holds the task's own object store, which
        // removal deletes. Its commits must reach the repository first.
        if let Err(error) = super::task_objects::import(&lock, &value) {
            audit_kept(&self.db, id, &error)?;
            return keep();
        }
        // Restoring recreates the branch at this commit if the user deletes
        // it meanwhile. An unreadable commit is not replaced by an older one.
        let tip = branch_commit(&lock, &worktree).ok();
        let start_branch = |value: &GitWorkspace, worktree: &GitWorktree| {
            if unfinished {
                delete_start_branch(value, &worktree.branch, |values| {
                    repository_metadata(&lock, worktree, values)
                });
            }
        };
        if !value.directory.try_exists()? && !worktree.git_directory.try_exists()? {
            // Git removal succeeded before a database/crash failure.
            start_branch(&value, &worktree);
            return self.save_retired(value, Some(worktree), tip, record);
        }
        // Without its repository the checkout can be neither verified nor
        // checked for changes, and its registration is out of reach.
        if !source_repository_present(&worktree)? {
            return Ok(false);
        }
        match fs::symlink_metadata(&value.directory) {
            Ok(_) => {
                ensure_same_folder(&value)?;
                let partial = match fs::symlink_metadata(value.directory.join(".git")) {
                    Ok(_) => {
                        validate(&value)?;
                        false
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                        validate_removal_registration(&value)?;
                        true
                    }
                    Err(e) => return Err(e.into()),
                };
                ensure_no_nested_git(&value.directory)?;
                if partial {
                    // A nonempty checkout without its pointer is retained.
                    if !remove_if_empty(&value.directory)? {
                        return keep();
                    }
                } else if !unfinished {
                    // Only the saved branch survives removal, and a restore
                    // returns to it. A detached HEAD, a stopped rebase, another
                    // branch or a branch without a commit stands elsewhere.
                    let head = current_branch(&lock, &value.directory);
                    if head.as_ref() != Some(&worktree.branch) || tip.is_none() {
                        return keep();
                    }
                    let mut status = without_filters(&lock, &value.directory, true)?;
                    // Only emptiness matters. Rename detection would read
                    // staged contents that only the task's store holds.
                    status.extend(args(&[
                        "status",
                        "--porcelain=v1",
                        "-z",
                        "--no-renames",
                        "--untracked-files=all",
                    ]));
                    if !refreshed_status(&lock, &self.path, &value.directory, &status)?.is_empty() {
                        return keep();
                    }
                    // A check for local files that cannot finish keeps the
                    // folder, like anything else that cannot be verified, and
                    // leaves its reason in the task's record.
                    match holds_local_files(&lock, &value) {
                        Ok(false) => {}
                        Ok(true) => return keep(),
                        Err(error) => {
                            audit_kept(&self.db, id, &error)?;
                            return keep();
                        }
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                validate_removal_registration(&value)?;
            }
            Err(e) => return Err(e.into()),
        }
        // A task restored from Archive during the scan keeps its checkout.
        if removal == Removal::RetireArchived && !archived_outside_trash(&self.db, id)? {
            return keep();
        }
        // Git removes the linked checkout and its own registration. Keep the
        // branch/objects in the user's shared repository; never prune globally.
        unlock_worktree(&lock, &value.directory, &worktree);
        let mut arguments = args(&["--git-dir"]);
        arguments.push(worktree.common_directory.as_os_str().to_owned());
        arguments.extend(args(&["worktree", "remove"]));
        if unfinished {
            // Git refuses a checkout that stopped partway without --force.
            arguments.push("--force".into());
        }
        arguments.push("--".into());
        arguments.push(value.directory.as_os_str().to_owned());
        git(
            &lock,
            &worktree.common_directory,
            false,
            &arguments,
            None,
            None,
            1024,
        )?;
        start_branch(&value, &worktree);
        self.save_retired(value, Some(worktree), tip, record)
    }

    /// Purge a preparation whose registration was never saved: `git worktree
    /// add` failed, or saving what it made did. With `--no-checkout` Git puts
    /// only `.git` in the folder, so a folder holding just that is removed
    /// through Git with its registration. Anything else in it stays.
    fn remove_unregistered(
        &self,
        lock: &Lock,
        value: GitWorkspace,
        record: CheckoutRecord,
    ) -> Result<bool> {
        match fs::symlink_metadata(&value.directory) {
            Ok(_) => ensure_same_folder(&value)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        if !remove_if_empty(&value.directory)? {
            let mut names = fs::read_dir(&value.directory)?;
            let only_pointer = names
                .next()
                .transpose()?
                .is_some_and(|entry| entry.file_name() == ".git")
                && names.next().is_none();
            // The registration is locked, which takes a second --force.
            let mut remove = args(&["worktree", "remove", "--force", "--force", "--"]);
            remove.push(value.directory.as_os_str().to_owned());
            if !only_pointer || git(lock, &value.source, false, &remove, None, None, 1024).is_err()
            {
                return Ok(false);
            }
        }
        if let Some(branch) = &value.planned_branch {
            delete_start_branch(&value, branch, |values| {
                metadata(lock, &value.source, false, values)
            });
        }
        self.save_retired(value, None, None, record)
    }

    /// Record that the checkout is gone, with the commit its branch held.
    fn save_retired(
        &self,
        mut value: GitWorkspace,
        mut worktree: Option<GitWorktree>,
        tip: Option<String>,
        record: CheckoutRecord,
    ) -> Result<bool> {
        // The kept snapshot index belonged to the checkout that is gone.
        super::workspace_snapshot::remove_kept_index(&super::workspace_snapshot::snapshot_index(
            &self.path,
            &value.directory,
        )?)?;
        if let Some(worktree) = &mut worktree {
            // Git removed this folder; a restore makes a new one.
            crate::folder_access::forget(&worktree.git_directory);
            worktree.retired_commit = tip;
        }
        value.worktree = worktree;
        value.retired = true;
        match record {
            CheckoutRecord::Current => save(&self.db, &value)?,
            CheckoutRecord::Previous(row) => {
                super::workspace_retry::save_previous(&self.db, row, &value)?;
            }
        }
        Ok(true)
    }
}

/// Product decision: a failed checkout with less free space than this on the
/// workspace's volume is reported as a full disk.
const FULL_DISK_BYTES: u64 = 64 * 1024 * 1024;
/// Product decision: a full disk's message keeps this many of Git's lines.
/// Git prints one line for each file it could not write.
const FULL_DISK_LINES: usize = 5;

/// Free bytes on the volume that holds `path`, if the system can say.
fn free_bytes(path: &Path) -> Option<u64> {
    let path = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).ok()?;
    // SAFETY: statvfs is plain data, for which all zero bytes are valid.
    let mut stats: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: `path` is a valid C string and `stats` is a writable statvfs.
    if unsafe { libc::statvfs(path.as_ptr(), &mut stats) } != 0 {
        return None;
    }
    Some(u64::from(stats.f_bavail).saturating_mul(stats.f_frsize))
}

/// Git's checkout prints only the files it could not write, never why. When
/// the system reports a full disk, or Git failed with `free` bytes nearly
/// gone, mark the failure as a full disk and keep only Git's first lines.
pub(super) fn full_disk_error(error: anyhow::Error, free: Option<u64>) -> anyhow::Error {
    let storage_full = error.chain().any(|e| {
        e.downcast_ref::<std::io::Error>()
            .is_some_and(|e| e.kind() == std::io::ErrorKind::StorageFull)
    });
    let git = creation::GitCommandError::text(&error);
    let low = free.is_some_and(|free| free < FULL_DISK_BYTES);
    if !storage_full && !(git.is_some() && low) {
        return error;
    }
    let mut stderr = String::new();
    for line in git.unwrap_or_default().lines().take(FULL_DISK_LINES) {
        stderr.push_str(line);
        stderr.push('\n');
    }
    creation::GitCommandError {
        stderr,
        failure: creation::GitFailure::DiskFull,
    }
    .into()
}

/// Copy ignored local files into a new worktree. A `.worktreeinclude` failure
/// is recorded rather than failing the task; cancellation still stops it.
fn copy_local_files(lock: &Lock, value: &mut GitWorkspace) -> Result<()> {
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
fn holds_local_files(lock: &Lock, value: &GitWorkspace) -> Result<bool> {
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

// Capture source files using their ordinary ignore rules, pinned to the selected
// folder even when repository configuration names another worktree. Verification
// fingerprints deliberately retain their separate, broader artifact scope.
pub(crate) fn current_paths(database: &Path, root: &Path) -> Result<BTreeSet<PathBuf>> {
    let lock = Lock::at(&database.with_extension("git-lock"))?;
    let head = metadata_in(
        &lock,
        root,
        GitContext::CurrentFolder,
        &["rev-parse", "--revs-only", "HEAD"],
    )?;
    let mut values = vec![
        "ls-files",
        "--cached",
        "--others",
        "--exclude-standard",
        "-z",
    ];
    if !head.is_empty() {
        values.push("--with-tree=HEAD");
    }
    crate::workspace::artifact_paths(&metadata_in(
        &lock,
        root,
        GitContext::CurrentFolder,
        &values,
    )?)
}

// Rebuild a disposable index from object entries so assume-unchanged and stale
// stat caches cannot hide pre-task edits. Keep conflict stages and never stage
// source content or run its filters. Callers retain their own status options.
pub(super) fn refreshed_status(
    lock: &Lock,
    database: &Path,
    root: &Path,
    values: &[OsString],
) -> Result<Vec<u8>> {
    let listed = metadata(lock, root, true, &["ls-files", "--stage", "-v", "-z"])?;
    let mut entries = Vec::with_capacity(listed.len());
    let mut omitted = Vec::new();
    let records = listed.split(|b| *b == 0).filter(|r| !r.is_empty());
    for record in records {
        ensure!(
            record.len() > 2 && record[1] == b' ',
            "invalid Git index entry"
        );
        let entry = &record[2..];
        if matches!(record[0], b'S' | b's') {
            let tab = entry
                .iter()
                .position(|b| *b == b'\t')
                .context("missing Git index path")?;
            let path = &entry[tab + 1..];
            match fs::symlink_metadata(root.join(relative(path)?)) {
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                    ) =>
                {
                    omitted.extend_from_slice(path);
                    omitted.push(0);
                }
                Err(error) => return Err(error.into()),
                Ok(_) => {}
            }
        }
        entries.extend_from_slice(entry);
        entries.push(0);
    }
    drop(listed);
    let temporary = NamedTempFile::new_in(database.parent().context("missing store directory")?)?;
    fs::remove_file(temporary.path())?;
    let files = Some(GitFiles {
        index: Some(temporary.path()),
        objects: None,
    });
    git(
        lock,
        root,
        true,
        &args(&["read-tree", "--empty"]),
        None,
        files,
        METADATA_LIMIT,
    )?;
    git(
        lock,
        root,
        true,
        &args(&["update-index", "-z", "--index-info"]),
        Some(&entries),
        files,
        METADATA_LIMIT,
    )?;
    // Sparse checkouts intentionally omit these paths. Preserve only absent
    // skip-worktree entries; files present on disk still need a fresh comparison.
    if !omitted.is_empty() {
        git(
            lock,
            root,
            true,
            &args(&["update-index", "--skip-worktree", "-z", "--stdin"]),
            Some(&omitted),
            files,
            METADATA_LIMIT,
        )?;
    }
    let out = git_in(
        lock,
        root,
        GitContext::CurrentFolder,
        values,
        None,
        files,
        METADATA_LIMIT,
    )?;
    ensure!(
        out.total <= METADATA_LIMIT as u64,
        "Git status exceeds the supported size"
    );
    Ok(out.bytes)
}

pub(crate) fn current_status(database: &Path, root: &Path) -> Result<Vec<u8>> {
    let lock = Lock::at(&database.with_extension("git-lock"))?;
    let mut values = without_filters(&lock, root, false)?;
    values.extend(args(&[
        "status",
        "--porcelain=v1",
        "-z",
        "--no-renames",
        "--untracked-files=all",
        "--ignore-submodules=all",
    ]));
    let original = git_in(
        &lock,
        root,
        GitContext::CurrentFolder,
        &values,
        None,
        None,
        METADATA_LIMIT,
    )?;
    ensure!(
        original.total <= METADATA_LIMIT as u64,
        "Git status exceeds the supported size"
    );
    let mut out = refreshed_status(&lock, database, root, &values)?;
    // Object entries do not carry intent-to-add. Keep the real index column;
    // the fresh index still supplies worktree changes hidden by stat/skip flags.
    let original: std::collections::BTreeMap<_, _> = original
        .bytes
        .split(|b| *b == 0)
        .filter(|row| row.len() >= 4)
        .map(|row| (&row[3..], [row[0], row[1]]))
        .collect();
    let status_rows = out.split_mut(|b| *b == 0).filter(|row| row.len() >= 4);
    for row in status_rows {
        if let Some(status) = original.get(&row[3..]) {
            row[0] = status[0];
            if status[1] == b'A' {
                row[1] = b'A';
            }
        }
    }
    Ok(out)
}
