//! The temporary directory a Claude run gets as `CLAUDE_CODE_TMPDIR`. Claude
//! Code lists it in the sandbox notice it adds to the conversation and adds
//! the whole notice again when a resumed session's directory differs, so the
//! name comes from the session. A process a run leaves behind, such as a
//! user's detached hook that starts another Claude Code, inherits the
//! directory and can create it again after the run removed it. The next run
//! of the session replaces that leftover with a fresh private directory; it
//! never uses a link, another user's directory or another session's.
use anyhow::Result;
use sha2::{Digest, Sha256};
use std::fs;
use std::io::ErrorKind;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};

/// Names the session that owns the directory, for a later run of it.
const OWNER: &str = ".bremen-session";

pub(super) struct RuntimeDirectory {
    path: PathBuf,
    /// Device and inode of the directory this run created.
    identity: (u64, u64),
}

impl RuntimeDirectory {
    pub(super) fn claim(session: &str) -> Result<Self> {
        let owner = format!("{:x}", Sha256::digest(session));
        // A short path keeps Claude's socket below macOS's length limit.
        let path = PathBuf::from(format!("/tmp/sc-{}", &owner[..6]));
        if let Some(directory) = Self::create(&path, &owner)? {
            return Ok(directory);
        }
        if Self::left_over(&path, &owner) {
            match fs::remove_dir_all(&path) {
                Err(error) if error.kind() != ErrorKind::NotFound => return Err(error.into()),
                _ => {}
            }
            if let Some(directory) = Self::create(&path, &owner)? {
                return Ok(directory);
            }
        }
        let random = tempfile::Builder::new()
            .prefix("sc-")
            .tempdir_in("/tmp")?
            .keep();
        Self::owned(random, &owner)
    }

    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    fn create(path: &Path, owner: &str) -> Result<Option<Self>> {
        match fs::DirBuilder::new().mode(0o700).create(path) {
            Ok(()) => Self::owned(path.to_owned(), owner).map(Some),
            Err(error) if error.kind() == ErrorKind::AlreadyExists => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    fn owned(path: PathBuf, owner: &str) -> Result<Self> {
        fs::write(path.join(OWNER), owner)?;
        let metadata = fs::symlink_metadata(&path)?;
        Ok(Self {
            path,
            identity: (metadata.dev(), metadata.ino()),
        })
    }

    /// This user's directory, not a link, that names this session or, when
    /// another process created it again, no session.
    fn left_over(path: &Path, owner: &str) -> bool {
        // SAFETY: geteuid has no preconditions and cannot fail.
        let user = unsafe { libc::geteuid() };
        if !fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_dir() && m.uid() == user) {
            return false;
        }
        match fs::symlink_metadata(path.join(OWNER)) {
            Err(error) => error.kind() == ErrorKind::NotFound,
            Ok(metadata) => {
                metadata.file_type().is_file()
                    && fs::read_to_string(path.join(OWNER)).is_ok_and(|named| named == owner)
            }
        }
    }
}

impl Drop for RuntimeDirectory {
    fn drop(&mut self) {
        // A later run of the session may have replaced it with its own.
        let current = fs::symlink_metadata(&self.path).map(|m| (m.dev(), m.ino()));
        if current.is_ok_and(|identity| identity == self.identity) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}
