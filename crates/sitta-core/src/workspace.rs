use anyhow::{bail, ensure, Context, Result};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    fs,
    io::Read,
    os::unix::{ffi::OsStrExt, fs::PermissionsExt},
    path::{Component, Path, PathBuf},
    process::{Command, Output},
};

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
        .args(args);
    // Repository-local ~/includes still need the existing home directory for
    // expansion; that does not opt into global configuration.
    if let Some(home_directory) = std::env::var_os("HOME") {
        command.env("HOME", home_directory);
    }
    Ok(command.output()?)
}

fn git_revision(workspace: &Path, baseline: Option<&str>, hash: &mut Sha256) -> Result<()> {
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
    let mut paths = BTreeSet::new();
    for raw in entries.split(|b| *b == 0).filter(|b| !b.is_empty()) {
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
        if absent {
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
            }
            Ok(_) => hash_file(&workspace.join(path), hash)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => field(hash, b"missing"),
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

fn hash_file(path: &Path, hash: &mut Sha256) -> Result<()> {
    let meta = fs::symlink_metadata(path)?;
    field(hash, &(meta.permissions().mode() & 0o777).to_le_bytes());
    if meta.file_type().is_symlink() {
        field(hash, b"symlink");
        field(hash, fs::read_link(path)?.as_os_str().as_bytes());
    } else if meta.is_file() {
        field(hash, b"file");
        let mut file_hash = Sha256::new();
        let mut file = fs::File::open(path)?;
        let mut buffer = [0_u8; 16384];
        loop {
            let count = file.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            file_hash.update(&buffer[..count]);
        }
        field(hash, &file_hash.finalize());
    } else {
        bail!("unsupported workspace entry: {}", path.display());
    }
    Ok(())
}
fn walk(root: &Path, relative: &Path, hash: &mut Sha256) -> Result<()> {
    let mut entries = fs::read_dir(root.join(relative))?.collect::<std::io::Result<Vec<_>>>()?;
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        // Git's administrative changes are not task artifacts.
        if relative.as_os_str().is_empty() && entry.file_name() == ".git" {
            continue;
        }
        let path = relative.join(entry.file_name());
        let kind = entry.file_type()?;
        field(hash, path.as_os_str().as_bytes());
        if kind.is_dir() {
            field(
                hash,
                &(fs::symlink_metadata(entry.path())?.permissions().mode() & 0o777).to_le_bytes(),
            );
            field(hash, b"directory");
            walk(root, &path, hash)?;
        } else {
            hash_file(&entry.path(), hash)?;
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
    ensure!(workspace.is_dir(), "workspace is not a directory");
    let mut hash = Sha256::new();
    if workspace.join(".git").try_exists()? {
        git_revision(workspace, baseline, &mut hash).context("cannot fingerprint Git artifacts")?;
    } else {
        walk(workspace, Path::new(""), &mut hash).context("cannot fingerprint workspace")?;
    }
    Ok(format!("{:x}", hash.finalize()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn git_cache_exclusion_keeps_tracked_ignored_and_untracked_source_changes() -> Result<()> {
        let root = tempfile::tempdir()?;
        let dir = root.path();
        for args in [
            vec!["init", "-q"],
            vec!["config", "user.name", "Fixture"],
            vec!["config", "user.email", "fixture@example.test"],
        ] {
            ensure!(git(dir, &args)?.status.success(), "fixture setup failed");
        }
        fs::write(dir.join("tracked.txt"), "original")?;
        ensure!(
            git(dir, &["add", "."])?.status.success(),
            "fixture add failed"
        );
        ensure!(
            git(dir, &["commit", "-qm", "fixture"])?.status.success(),
            "fixture commit failed"
        );
        fs::write(dir.join(".gitignore"), "cache/\ntracked.txt\n")?;
        let initial = workspace_revision(dir)?;
        fs::create_dir(dir.join("cache"))?;
        fs::write(dir.join("cache/result"), "generated")?;
        assert_eq!(workspace_revision(dir)?, initial);
        fs::write(dir.join("tracked.txt"), "changed")?;
        let changed = workspace_revision(dir)?;
        assert_ne!(changed, initial);
        ensure!(
            git(dir, &["rm", "--cached", "-f", "tracked.txt"])?
                .status
                .success(),
            "fixture unstage failed"
        );
        assert_eq!(workspace_revision(dir)?, changed);
        fs::remove_file(dir.join("tracked.txt"))?;
        assert_ne!(workspace_revision(dir)?, changed);
        let deleted = workspace_revision(dir)?;
        fs::write(dir.join("new-source.txt"), "new source")?;
        assert_ne!(workspace_revision(dir)?, deleted);
        fs::create_dir(dir.join("nested"))?;
        ensure!(
            git(&dir.join("nested"), &["init", "-q"])?.status.success(),
            "nested fixture setup failed"
        );
        fs::write(dir.join("nested/file"), "nested source")?;
        assert!(workspace_revision(dir).is_err());
        Ok(())
    }

    #[test]
    fn nongit_workspaces_keep_all_outputs_in_their_fingerprint() -> Result<()> {
        let root = tempfile::tempdir()?;
        let initial = workspace_revision(root.path())?;
        fs::create_dir(root.path().join("cache"))?;
        fs::write(root.path().join("cache/output"), "generated")?;
        assert_ne!(workspace_revision(root.path())?, initial);
        Ok(())
    }
}
