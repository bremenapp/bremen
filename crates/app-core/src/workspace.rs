use anyhow::{bail, ensure, Context, Result};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::fs;
use std::io::Read;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Output};

/// Host-observed file state. Stored tool evidence and diff scans use the same
/// content, entry-kind and mode semantics; this is not a filesystem watcher.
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
pub(crate) type FileStates = std::collections::HashMap<Vec<u8>, Option<Option<FileState>>>;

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
fn git(workspace: &Path, args: &[&str]) -> Result<Output> {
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
        .arg("--work-tree=.")
        .args(args);
    // Repository-local ~/includes still need the existing home directory for
    // expansion; that does not opt into global configuration.
    if let Some(home_directory) = std::env::var_os("HOME") {
        command.env("HOME", home_directory);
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
    buffer: &mut [u8],
    states: &mut FileStates,
) -> Result<()> {
    let paths = git_paths(workspace, baseline)?;
    field(hash, b"git-artifacts-v1");
    for path in paths {
        // Never follow a replaced parent into files outside the task workspace.
        let mut parent = workspace.to_path_buf();
        let mut absent = false;
        for part in path.parent().unwrap_or(Path::new("")).components() {
            parent.push(part);
            match fs::symlink_metadata(&parent) {
                Ok(meta) => {
                    ensure!(
                        !meta.file_type().is_symlink(),
                        "Git artifact crosses a symlink"
                    );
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
        let state = states.get_mut(path.as_os_str().as_bytes());
        if absent {
            if let Some(state) = state {
                *state = Some(None);
            }
            field(hash, b"missing");
            continue;
        }
        match fs::symlink_metadata(workspace.join(&path)) {
            Ok(meta) if meta.is_dir() => {
                ensure!(
                    !workspace.join(&path).join(".git").try_exists()?,
                    "nested Git repositories and submodules are outside the artifact scope"
                );
                field(hash, b"directory-replacement");
                if let Some(state) = state {
                    *state = Some(Some(FileState {
                        kind: "directory".into(),
                        identity: FileIdentity::from_metadata(&meta),
                        mode: meta.permissions().mode() & 0o777,
                        hash: format!("{:x}", Sha256::digest([])),
                    }));
                }
            }
            Ok(meta) => hash_file(&workspace.join(path), &meta, hash, buffer, state)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if let Some(state) = state {
                    *state = Some(None);
                }
                field(hash, b"missing");
            }
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

fn hash_file(
    path: &Path,
    meta: &fs::Metadata,
    hash: &mut Sha256,
    buffer: &mut [u8],
    state: Option<&mut Option<Option<FileState>>>,
) -> Result<()> {
    field(hash, &(meta.permissions().mode() & 0o777).to_le_bytes());
    if meta.file_type().is_symlink() {
        field(hash, b"symlink");
        let target = fs::read_link(path)?;
        let bytes = target.as_os_str().as_bytes();
        field(hash, bytes);
        if let Some(state) = state {
            *state = Some(Some(FileState {
                kind: "symlink".into(),
                identity: FileIdentity::from_metadata(meta),
                mode: meta.permissions().mode() & 0o777,
                hash: format!("{:x}", Sha256::digest(bytes)),
            }));
        }
    } else if meta.is_file() {
        field(hash, b"file");
        let mut file_hash = Sha256::new();
        let mut file = fs::File::open(path)?;
        loop {
            let count = file.read(buffer)?;
            if count == 0 {
                break;
            }
            file_hash.update(&buffer[..count]);
        }
        let digest = file_hash.finalize();
        field(hash, &digest);
        if let Some(state) = state {
            *state = Some(Some(FileState {
                kind: "file".into(),
                identity: FileIdentity::from_metadata(meta),
                mode: meta.permissions().mode() & 0o777,
                hash: format!("{digest:x}"),
            }));
        }
    } else {
        bail!("unsupported workspace entry: {}", path.display());
    }
    Ok(())
}
fn walk(root: &Path, relative: &Path, hash: &mut Sha256, buffer: &mut [u8]) -> Result<()> {
    let mut entries = fs::read_dir(root.join(relative))?.collect::<std::io::Result<Vec<_>>>()?;
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        // Git's administrative changes are not task artifacts.
        if relative.as_os_str().is_empty() && entry.file_name() == ".git" {
            continue;
        }
        let path = relative.join(entry.file_name());
        let meta = fs::symlink_metadata(entry.path())?;
        field(hash, path.as_os_str().as_bytes());
        if meta.is_dir() {
            field(hash, &(meta.permissions().mode() & 0o777).to_le_bytes());
            field(hash, b"directory");
            walk(root, &path, hash, buffer)?;
        } else {
            hash_file(&entry.path(), &meta, hash, buffer, None)?;
        }
    }
    Ok(())
}
/// Content fingerprint for checkpoint/assignment boundaries, not a watcher or sandbox.
/// At a Git root, includes HEAD/index paths (even if ignored) and nonignored
/// untracked files. Ignored caches/build output are outside that artifact scope.
/// Other directories include all files. Deletions, modes and symlinks are covered.
/// Symlink entries record their targets rather than hashing the target contents.
/// External symlink target contents and `.git` metadata are outside this revision.
pub fn workspace_revision(workspace: &Path) -> Result<String> {
    revision_with_baseline(workspace, None)
}

pub(crate) fn revision_with_baseline(workspace: &Path, baseline: Option<&str>) -> Result<String> {
    revision_with_states(workspace, baseline, &mut FileStates::new())
}

// Retain only requested file states from the existing revision scan.
pub(crate) fn revision_with_states(
    workspace: &Path,
    baseline: Option<&str>,
    states: &mut FileStates,
) -> Result<String> {
    ensure!(workspace.is_dir(), "workspace is not a directory");
    let mut hash = Sha256::new();
    // Reuse scratch space across files; only bytes actually read enter the hash.
    let mut buffer = [0_u8; 64 * 1024];
    if workspace.join(".git").try_exists()? {
        git_revision(workspace, baseline, &mut hash, &mut buffer, states)
            .context("cannot fingerprint Git artifacts")?;
    } else {
        walk(workspace, Path::new(""), &mut hash, &mut buffer)
            .context("cannot fingerprint workspace")?;
    }
    Ok(format!("{:x}", hash.finalize()))
}

#[cfg(test)]
mod tests {
    use super::*;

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
