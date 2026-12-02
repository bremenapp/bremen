use anyhow::{bail, ensure, Context, Result};
use sha2::{Digest, Sha256};
use std::collections::{BTreeSet, HashMap};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Output};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Host-observed file state retained in tool history, not a filesystem watcher.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct FileState {
    pub kind: String,
    pub mode: u32,
    pub hash: String,
    pub identity: FileIdentity,
}
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct FileIdentity {
    device: u64,
    inode: u64,
    changed_seconds: i64,
    changed_nanos: i64,
}
impl FileIdentity {
    pub(crate) fn from_metadata(meta: &fs::Metadata) -> Self {
        Self {
            device: meta.dev(),
            inode: meta.ino(),
            changed_seconds: meta.ctime(),
            changed_nanos: meta.ctime_nsec(),
        }
    }
}

/// Normalize only unambiguous spelling differences, without filesystem access.
/// Parent traversal may cross a symlink, so it cannot be resolved from records.
pub(crate) fn relative_path(root: &Path, reported: &str) -> Option<Vec<u8>> {
    use std::path::Component;
    if reported.is_empty() || reported.contains('\0') {
        return None;
    }
    let path = Path::new(reported);
    if path
        .components()
        .any(|part| matches!(part, Component::ParentDir))
    {
        return None;
    }
    let path = if path.is_absolute() {
        path.strip_prefix(root).ok()?
    } else {
        path
    };
    let mut normalized = PathBuf::new();
    for part in path.components() {
        match part {
            Component::Normal(name) => normalized.push(name),
            Component::CurDir => (),
            _ => return None,
        }
    }
    (!normalized.as_os_str().is_empty()).then(|| normalized.as_os_str().as_bytes().to_vec())
}

fn field(hasher: &mut Sha256, value: &[u8]) {
    hasher.update((value.len() as u64).to_le_bytes());
    hasher.update(value);
}
/// The `core.excludesFile` setting the user's own Git applies in `directory`,
/// from their configuration. App Git operations pass it back with `-c` so they
/// skip the same files while loading nothing else the user configured.
pub(crate) fn user_excludes(directory: &Path) -> Option<OsString> {
    let mut command = Command::new("/usr/bin/git");
    command
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .current_dir(directory)
        .args(["config", "--type=path", "--get", "core.excludesFile"]);
    for name in ["HOME", "XDG_CONFIG_HOME"] {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    let output = command.output().ok().filter(|o| o.status.success())?;
    let path = output.stdout.strip_suffix(b"\n")?;
    if path.is_empty() {
        return None;
    }
    let mut setting = OsString::from("core.excludesFile=");
    setting.push(OsStr::from_bytes(path));
    Some(setting)
}

pub(crate) fn git(workspace: &Path, args: &[&str]) -> Result<Output> {
    run_git(workspace, false, args)
}

/// For a listing the user sees: leaves out what the user's own Git ignores,
/// by their ignore file. The fingerprint does not use this and keeps its
/// broader scope.
pub(crate) fn git_ignoring(workspace: &Path, args: &[&str]) -> Result<Output> {
    run_git(workspace, true, args)
}

fn run_git(workspace: &Path, user_ignores: bool, args: &[&str]) -> Result<Output> {
    // Metadata only. Do not inherit alternate indexes/worktrees or invoke a
    // configured filesystem monitor. These calls never stage or execute hooks.
    let mut command = Command::new("/usr/bin/git");
    command
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_ALLOW_PROTOCOL", "")
        .args([
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.untrackedCache=false",
            "-c",
            "protocol.allow=never",
            "-C",
        ])
        .arg(workspace)
        // Resolve against -C so relative workspace arguments also stay pinned.
        .arg("--work-tree=.");
    if user_ignores {
        if let Some(excludes) = user_excludes(workspace) {
            command.arg("-c").arg(excludes);
        }
        // Git's default ignore file lives here when no setting names one.
        if let Some(config_directory) = std::env::var_os("XDG_CONFIG_HOME") {
            command.env("XDG_CONFIG_HOME", config_directory);
        }
    }
    command.args(args);
    // Repository-local ~/includes still need the existing home directory for
    // expansion; that does not opt into global configuration.
    if let Some(home_directory) = std::env::var_os("HOME") {
        command.env("HOME", home_directory);
    }
    // A managed task's new commits stay in its own object store until Bremen
    // imports them (`git_workspace::task_objects`). These calls never write an
    // object, so they may read that store too.
    if let Some(store) = crate::git_workspace::store_alternate(workspace) {
        command.env("GIT_ALTERNATE_OBJECT_DIRECTORIES", store);
    }
    Ok(command.output()?)
}

pub(crate) fn git_paths(workspace: &Path, baseline: Option<&str>) -> Result<BTreeSet<PathBuf>> {
    let head = git(workspace, &["rev-parse", "--verify", "--quiet", "HEAD"])?;
    ensure!(
        head.status.success() || head.status.code() == Some(1),
        "cannot resolve Git artifact baseline"
    );
    let mut args = vec![
        "ls-files",
        "--cached",
        "--others",
        "--exclude-standard",
        "-z",
    ];
    if head.status.success() {
        // Keep HEAD paths even after `git rm --cached` or index edits.
        args.push("--with-tree=HEAD");
    }
    let result = git(workspace, &args)?;
    ensure!(
        result.status.success(),
        "cannot enumerate Git task artifacts"
    );
    let mut entries = result.stdout;
    // HEAD is already included above; only enumerate a distinct starting tree.
    if let Some(baseline) =
        baseline.filter(|b| head.stdout.strip_suffix(b"\n") != Some(b.as_bytes()))
    {
        let original = git(workspace, &["ls-tree", "-r", "--name-only", "-z", baseline])?;
        ensure!(
            original.status.success(),
            "cannot enumerate starting Git artifacts"
        );
        entries.extend(original.stdout);
    }
    artifact_paths(&entries)
}

pub(crate) fn artifact_paths(entries: &[u8]) -> Result<BTreeSet<PathBuf>> {
    let mut paths = BTreeSet::new();
    let nonempty_entries = entries.split(|b| *b == 0).filter(|b| !b.is_empty());
    for raw in nonempty_entries {
        ensure!(
            !raw.ends_with(b"/"),
            "nested Git repositories are outside the artifact scope"
        );
        use std::os::unix::ffi::OsStringExt;
        let path = PathBuf::from(std::ffi::OsString::from_vec(raw.to_vec()));
        ensure!(
            path.components()
                .all(|c| matches!(c, Component::Normal(s) if s != ".git")),
            "invalid Git artifact path"
        );
        paths.insert(path);
    }
    Ok(paths)
}

fn git_revision(
    workspace: &Path,
    baseline: Option<&str>,
    hash: &mut Sha256,
    reader: &mut Reader,
) -> Result<()> {
    let paths = git_paths(workspace, baseline)?;
    field(hash, b"git-artifacts-v1");
    for path in paths {
        // Never follow a replaced parent into files outside the task workspace.
        // Like Git, read a path beyond a link or a file as missing; the link
        // is listed as a path of its own.
        let mut parent = workspace.to_path_buf();
        let mut absent = false;
        for part in path.parent().unwrap_or(Path::new("")).components() {
            parent.push(part);
            match fs::symlink_metadata(&parent) {
                Ok(meta) => {
                    if !meta.is_dir() {
                        absent = true;
                        break;
                    }
                    ensure!(
                        !parent.join(".git").try_exists()?,
                        "nested Git repositories are outside the artifact scope"
                    );
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    absent = true;
                    break;
                }
                Err(e) => return Err(e.into()),
            }
        }
        field(hash, path.as_os_str().as_bytes());
        if absent {
            field(hash, b"missing");
            continue;
        }
        let file = workspace.join(&path);
        match fs::symlink_metadata(&file) {
            Ok(meta) if meta.is_dir() => {
                ensure!(
                    !file.join(".git").try_exists()?,
                    "nested Git repositories and submodules are outside the artifact scope"
                );
                field(hash, b"directory-replacement");
            }
            Ok(meta) => hash_file(&path, &file, &meta, hash, reader)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                field(hash, b"missing");
            }
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

/// What a kept digest is checked against. A role cannot set a file's change
/// time, so any rewrite changes the identity; the size is a cheap extra guard.
type Stamp = (FileIdentity, u64);
type Digests = HashMap<PathBuf, (Stamp, [u8; 32])>;
/// Digests of the files fingerprints read, by workspace and path within it,
/// the most recently fingerprinted workspace last. A role cannot reach the
/// app's memory, so a digest is reused while its file keeps its stamp. A file
/// that changed during its read or within the last second is read again next
/// time, since a write in the same clock tick could leave the stamp as it is.
static DIGESTS: Mutex<Vec<(PathBuf, Digests)>> = Mutex::new(Vec::new());
// Product decision: keep the digests of at most 100,000 files, the most Git
// paths a task workspace may hold; the least recently fingerprinted
// workspaces leave first.
const KEPT_FILES: usize = 100_000;
const SETTLED: Duration = Duration::from_secs(1);

/// One fingerprint's file reads: the previous digests of its workspace, and
/// the ones it keeps for the next fingerprint.
struct Reader {
    previous: Digests,
    next: Digests,
    /// Files changed at or after this, in seconds since the epoch, are not kept.
    settled_before: i64,
}
impl Reader {
    fn new(workspace: &Path) -> Self {
        let previous = {
            let mut kept = DIGESTS
                .lock()
                .expect("Fingerprint digests must not be poisoned");
            kept.iter()
                .position(|(path, _)| path == workspace)
                .map(|index| kept.remove(index).1)
                .unwrap_or_default()
        };
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |now| now.as_secs());
        Self {
            next: HashMap::with_capacity(previous.len()),
            previous,
            settled_before: i64::try_from(now.saturating_sub(SETTLED.as_secs()))
                .unwrap_or(i64::MAX),
        }
    }
    /// `relative` names the file within the workspace, `path` on disk.
    fn digest(&mut self, relative: &Path, path: &Path, meta: &fs::Metadata) -> Result<[u8; 32]> {
        let stamp = (FileIdentity::from_metadata(meta), meta.size());
        if let Some((key, (saved, digest))) = self.previous.remove_entry(relative) {
            if saved == stamp {
                self.next.insert(key, (stamp, digest));
                return Ok(digest);
            }
        }
        // The entry may have become a link or a FIFO since it was listed;
        // neither is followed or waited on.
        let mut file = fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)?;
        ensure!(
            file.metadata()?.is_file(),
            "workspace entry changed type while reading"
        );
        let mut file_hash = Sha256::new();
        std::io::copy(&mut file, &mut file_hash)?;
        let digest: [u8; 32] = file_hash.finalize().into();
        if stamp.0.changed_seconds < self.settled_before
            && (FileIdentity::from_metadata(&file.metadata()?), stamp.1) == stamp
        {
            self.next.insert(relative.to_path_buf(), (stamp, digest));
        }
        Ok(digest)
    }
    fn keep(self, workspace: &Path) {
        let mut kept = DIGESTS
            .lock()
            .expect("Fingerprint digests must not be poisoned");
        // Another fingerprint of this workspace may have finished meanwhile.
        kept.retain(|(path, _)| path != workspace);
        kept.push((workspace.to_path_buf(), self.next));
        let mut total: usize = kept.iter().map(|(_, digests)| digests.len()).sum();
        while total > KEPT_FILES && !kept.is_empty() {
            total -= kept.remove(0).1.len();
        }
    }
}

fn hash_file(
    relative: &Path,
    path: &Path,
    meta: &fs::Metadata,
    hash: &mut Sha256,
    reader: &mut Reader,
) -> Result<()> {
    field(hash, &(meta.permissions().mode() & 0o777).to_le_bytes());
    if meta.file_type().is_symlink() {
        field(hash, b"symlink");
        let target = fs::read_link(path)?;
        let bytes = target.as_os_str().as_bytes();
        field(hash, bytes);
    } else if meta.is_file() {
        field(hash, b"file");
        field(hash, &reader.digest(relative, path, meta)?);
    } else {
        bail!("unsupported workspace entry: {}", path.display());
    }
    Ok(())
}
fn walk(root: &Path, relative: &Path, hash: &mut Sha256, reader: &mut Reader) -> Result<()> {
    let mut entries = fs::read_dir(root.join(relative))?.collect::<std::io::Result<Vec<_>>>()?;
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        // Git's administrative changes are not task artifacts.
        if relative.as_os_str().is_empty() && entry.file_name() == ".git" {
            continue;
        }
        let path = relative.join(entry.file_name());
        let meta = fs::symlink_metadata(entry.path())?;
        // Sockets, FIFOs and devices hold no content a task can change.
        if !(meta.is_dir() || meta.is_file() || meta.is_symlink()) {
            continue;
        }
        field(hash, path.as_os_str().as_bytes());
        if meta.is_dir() {
            field(hash, &(meta.permissions().mode() & 0o777).to_le_bytes());
            field(hash, b"directory");
            walk(root, &path, hash, reader)?;
        } else {
            hash_file(&path, &entry.path(), &meta, hash, reader)?;
        }
    }
    Ok(())
}
/// Content fingerprint for checkpoint/assignment boundaries, not a watcher or sandbox.
/// At a Git root, includes HEAD/index paths (even if ignored) and nonignored
/// untracked files. Ignored caches/build output are outside that artifact scope.
/// Other directories include all files but sockets, FIFOs and devices.
/// Deletions, modes and symlinks are covered.
/// Symlink entries record their targets rather than hashing the target contents.
/// External symlink target contents and `.git` metadata are outside this revision.
pub fn workspace_revision(workspace: &Path) -> Result<String> {
    revision_with_baseline(workspace, None)
}

pub(crate) fn revision_with_baseline(workspace: &Path, baseline: Option<&str>) -> Result<String> {
    ensure!(workspace.is_dir(), "workspace is not a directory");
    let mut hash = Sha256::new();
    let mut reader = Reader::new(workspace);
    if workspace.join(".git").try_exists()? {
        git_revision(workspace, baseline, &mut hash, &mut reader)
            .context("cannot fingerprint Git artifacts")?;
    } else {
        walk(workspace, Path::new(""), &mut hash, &mut reader)
            .context("cannot fingerprint workspace")?;
    }
    reader.keep(workspace);
    Ok(format!("{:x}", hash.finalize()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_replaced_by_a_fifo_or_link_is_refused_without_waiting() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("file");
        fs::write(&path, "one").unwrap();
        let listed = fs::symlink_metadata(&path).unwrap();
        fs::remove_file(&path).unwrap();
        let name = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
        // SAFETY: name is a live, NUL-terminated CString for this fixture path.
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        let mut reader = Reader::new(root.path());
        assert!(
            reader.digest(Path::new("file"), &path, &listed).is_err(),
            "fifo"
        );
        fs::remove_file(&path).unwrap();
        fs::write(root.path().join("other"), "two").unwrap();
        std::os::unix::fs::symlink(root.path().join("other"), &path).unwrap();
        assert!(
            reader.digest(Path::new("file"), &path, &listed).is_err(),
            "link"
        );
    }

    #[test]
    fn kept_digests_match_a_fresh_read_and_follow_a_rewrite_that_restores_the_times() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("file");
        fs::write(&path, "one").unwrap();
        fs::write(root.path().join("other"), "two").unwrap();
        // Only files whose change time has settled, in whole seconds, are kept.
        std::thread::sleep(2 * SETTLED + Duration::from_millis(100));
        let first = workspace_revision(root.path()).unwrap();
        assert!(DIGESTS
            .lock()
            .unwrap()
            .iter()
            .any(|(workspace, digests)| workspace == root.path() && digests.len() == 2));
        assert_eq!(workspace_revision(root.path()).unwrap(), first);
        // Same size and modification time: only the content and ctime change.
        let modified = fs::metadata(&path).unwrap().modified().unwrap();
        fs::write(&path, "uno").unwrap();
        fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(modified)
            .unwrap();
        let rewritten = workspace_revision(root.path()).unwrap();
        assert_ne!(rewritten, first);
        DIGESTS.lock().unwrap().clear();
        assert_eq!(workspace_revision(root.path()).unwrap(), rewritten);
    }

    #[test]
    fn git_cache_exclusion_keeps_tracked_ignored_and_untracked_source_changes() -> Result<()> {
        let cwd = std::env::current_dir()?;
        let root = tempfile::tempdir_in(&cwd)?;
        let dir = root.path();
        for args in [
            vec!["--git-dir=.git", "init", "-q"],
            vec!["config", "user.name", "Fixture"],
            vec!["config", "user.email", "fixture@example.test"],
        ] {
            ensure!(
                super::git(dir, &args)?.status.success(),
                "fixture setup failed"
            );
        }
        fs::write(dir.join("tracked.txt"), "original")?;
        ensure!(
            super::git(dir, &["add", "."])?.status.success(),
            "fixture add failed"
        );
        ensure!(
            super::git(dir, &["commit", "-qm", "fixture"])?
                .status
                .success(),
            "fixture commit failed"
        );
        fs::write(dir.join(".gitignore"), "cache/\ntracked.txt\n")?;
        let initial = super::workspace_revision(dir)?;
        assert_eq!(super::workspace_revision(dir.strip_prefix(&cwd)?)?, initial);
        fs::create_dir(dir.join("cache"))?;
        fs::write(dir.join("cache/result"), "generated")?;
        assert_eq!(super::workspace_revision(dir)?, initial);
        fs::write(dir.join("tracked.txt"), "changed")?;
        let changed = super::workspace_revision(dir)?;
        assert_ne!(changed, initial);
        ensure!(
            super::git(dir, &["rm", "--cached", "-f", "tracked.txt"])?
                .status
                .success(),
            "fixture unstage failed"
        );
        assert_eq!(super::workspace_revision(dir)?, changed);
        fs::remove_file(dir.join("tracked.txt"))?;
        assert_ne!(super::workspace_revision(dir)?, changed);
        let deleted = super::workspace_revision(dir)?;
        fs::write(dir.join("new-source.txt"), "new source")?;
        assert_ne!(super::workspace_revision(dir)?, deleted);
        fs::create_dir(dir.join("nested"))?;
        ensure!(
            super::git(&dir.join("nested"), &["--git-dir=.git", "init", "-q"])?
                .status
                .success(),
            "nested fixture setup failed"
        );
        fs::write(dir.join("nested/file"), "nested source")?;
        assert!(super::workspace_revision(dir).is_err());
        Ok(())
    }

    #[test]
    fn nongit_workspaces_keep_all_outputs_in_their_fingerprint() -> Result<()> {
        let root = tempfile::tempdir()?;
        let initial = super::workspace_revision(root.path())?;
        fs::create_dir(root.path().join("cache"))?;
        fs::write(root.path().join("cache/output"), "generated")?;
        assert_ne!(super::workspace_revision(root.path())?, initial);
        Ok(())
    }

    #[test]
    fn content_checks_detect_same_size_same_time_edits_and_preserve_file_kinds() -> Result<()> {
        use std::os::unix::fs::symlink;
        let root = tempfile::tempdir()?;
        let path = root.path().join("file");
        fs::write(&path, b"original")?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644))?;
        let modified = fs::metadata(&path)?.modified()?;
        let original = super::workspace_revision(root.path())?;
        fs::write(&path, b"modified")?;
        fs::File::options()
            .write(true)
            .open(&path)?
            .set_modified(modified)?;
        assert_ne!(super::workspace_revision(root.path())?, original);
        fs::write(&path, b"original")?;
        assert_eq!(super::workspace_revision(root.path())?, original);
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755))?;
        assert_ne!(super::workspace_revision(root.path())?, original);
        fs::remove_file(&path)?;
        symlink("target", &path)?;
        let link = super::workspace_revision(root.path())?;
        fs::remove_file(&path)?;
        symlink("another-target", &path)?;
        assert_ne!(super::workspace_revision(root.path())?, link);
        fs::remove_file(&path)?;
        assert_ne!(super::workspace_revision(root.path())?, original);
        Ok(())
    }

    #[test]
    fn stored_revision_format_survives_large_short_and_empty_files_in_one_scan() -> Result<()> {
        let root = tempfile::tempdir()?;
        fs::write(root.path().join("a-long"), vec![7_u8; 128 * 1024 + 13])?;
        fs::write(root.path().join("b-short"), b"short")?;
        fs::write(root.path().join("c-empty"), b"")?;
        for name in ["a-long", "b-short", "c-empty"] {
            fs::set_permissions(root.path().join(name), fs::Permissions::from_mode(0o644))?;
        }
        let first = super::workspace_revision(root.path())?;
        // Fixed digest from the persisted field/content encoding, independent
        // of scratch-buffer size and the temporary absolute workspace path.
        assert_eq!(
            first,
            "afb31495d3fea156509ce0c21c119ce6a55867186c5faa9e014fad09429c8166"
        );
        // A buffer shared by files must never include a previous read's suffix.
        fs::write(root.path().join("a-long"), vec![8_u8; 128 * 1024 + 13])?;
        assert_ne!(super::workspace_revision(root.path())?, first);
        fs::write(root.path().join("a-long"), vec![7_u8; 128 * 1024 + 13])?;
        assert_eq!(super::workspace_revision(root.path())?, first);
        Ok(())
    }
}
