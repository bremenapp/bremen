use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

/// Successful executable-only rehearsal, separate from current account/configuration checks.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rehearsal {
    revision: u32,
    version: String,
    files: Vec<ExecutableIdentity>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ExecutableIdentity {
    path: PathBuf,
    resolved: PathBuf,
    size: u64,
    modified_ns: u128,
}
impl Rehearsal {
    /// Checks saved executable identities without launching a CLI.
    #[must_use]
    pub fn is_current(&self, version: &str) -> bool {
        if self.version != version {
            return false;
        }
        let paths: Vec<_> = self.files.iter().map(|file| file.path.as_path()).collect();
        Self::read(version, &paths).is_ok_and(|current| current == *self)
    }

    pub(crate) fn matches_executable(&self, executable: &Path, version: &str) -> bool {
        self.files
            .first()
            .is_some_and(|file| file.path == executable)
            && self.is_current(version)
    }

    pub(crate) fn read(version: &str, paths: &[&Path]) -> Result<Self> {
        let mut files = Vec::new();
        for path in paths {
            let resolved = path.canonicalize()?;
            let metadata = resolved.metadata()?;
            files.push(ExecutableIdentity {
                path: path.to_path_buf(),
                resolved,
                size: metadata.len(),
                modified_ns: metadata.modified()?.duration_since(UNIX_EPOCH)?.as_nanos(),
            });
        }
        Ok(Self {
            // Bump when the executable-only rehearsal contract changes.
            revision: 1,
            version: version.to_owned(),
            files,
        })
    }
}
