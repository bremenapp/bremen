//! The temporary directory a Claude run gets as `CLAUDE_CODE_TMPDIR`. Claude
//! Code lists it in the sandbox notice it adds to the conversation and adds
//! the whole notice again when a resumed session's directory differs, so the
//! name comes from the session. A process a run leaves behind, such as a
//! user's detached hook that starts another Claude Code, inherits the
//! directory and can create it again after the run removed it; the next run
//! of the session takes that directory over without touching what is in it.
//! A directory this session's earlier run left is replaced, so a late drop of
//! that run cannot remove the new one. A link, another user's directory, one
//! others can write to, and another session's are never used.
use anyhow::Result;
use sha2::{Digest, Sha256};
use std::fs;
use std::io::ErrorKind;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// Names the session that owns the directory, for a later run of it.
const OWNER: &str = ".bremen-session";

pub(super) struct RuntimeDirectory {
    path: PathBuf,
    /// Device and inode of the directory this run holds.
    identity: (u64, u64),
}

/// Who holds an existing directory with the session's name.
enum Holder {
    /// An earlier run of this session.
    Session,
    /// A process that created it again without naming a session.
    Nobody,
}

impl RuntimeDirectory {
    pub(super) fn claim(session: &str) -> Result<Self> {
        let owner = format!("{:x}", Sha256::digest(session));
        // A short path keeps Claude's socket below macOS's length limit.
        let path = PathBuf::from(format!("/tmp/sc-{}", &owner[..6]));
        if let Some(directory) = Self::create(&path, &owner)? {
            return Ok(directory);
        }
        match Self::holder(&path, &owner) {
            Some(Holder::Nobody) => {
                fs::set_permissions(&path, fs::Permissions::from_mode(0o700))?;
                return Self::owned(path, &owner);
            }
            Some(Holder::Session) => {
                match fs::remove_dir_all(&path) {
                    Err(error) if error.kind() != ErrorKind::NotFound => return Err(error.into()),
                    _ => {}
                }
                if let Some(directory) = Self::create(&path, &owner)? {
                    return Ok(directory);
                }
            }
            None => {}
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

    /// Only for this user's directory, not a link and not writable by
    /// others, that names this session or no session.
    fn holder(path: &Path, owner: &str) -> Option<Holder> {
        // SAFETY: geteuid has no preconditions and cannot fail.
        let user = unsafe { libc::geteuid() };
        let private = fs::symlink_metadata(path)
            .is_ok_and(|m| m.file_type().is_dir() && m.uid() == user && m.mode() & 0o022 == 0);
        if !private {
            return None;
        }
        match fs::symlink_metadata(path.join(OWNER)) {
            Err(error) if error.kind() == ErrorKind::NotFound => Some(Holder::Nobody),
            Ok(metadata)
                if metadata.file_type().is_file()
                    && fs::read_to_string(path.join(OWNER)).is_ok_and(|named| named == owner) =>
            {
                Some(Holder::Session)
            }
            _ => None,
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
