use anyhow::{bail, ensure, Context, Result};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Read,
    os::unix::{ffi::OsStrExt, fs::PermissionsExt},
    path::Path,
};

fn field(hasher: &mut Sha256, value: &[u8]) {
    hasher.update((value.len() as u64).to_le_bytes());
    hasher.update(value);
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
        field(
            hash,
            &(fs::symlink_metadata(entry.path())?.permissions().mode() & 0o777).to_le_bytes(),
        );
        if kind.is_symlink() {
            field(hash, b"symlink");
            field(hash, fs::read_link(entry.path())?.as_os_str().as_bytes());
        } else if kind.is_dir() {
            field(hash, b"directory");
            walk(root, &path, hash)?;
        } else if kind.is_file() {
            field(hash, b"file");
            let mut file_hash = Sha256::new();
            let mut file = fs::File::open(entry.path())?;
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
    }
    Ok(())
}
/// Content fingerprint for checkpoint/assignment boundaries, not a watcher or sandbox.
/// Includes untracked files, deletions, permission modes, and symlink targets.
/// Symlink entries record their targets rather than hashing the target contents.
/// External symlink target contents and `.git` metadata are outside this revision.
pub fn workspace_revision(workspace: &Path) -> Result<String> {
    ensure!(workspace.is_dir(), "workspace is not a directory");
    let mut hash = Sha256::new();
    walk(workspace, Path::new(""), &mut hash).context("cannot fingerprint workspace")?;
    Ok(format!("{:x}", hash.finalize()))
}
