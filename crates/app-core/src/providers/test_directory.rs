//! Live tests keep the Codex thread index in their temporary directory.
//! They retire recorded conversations even when a test unwinds.
use crate::Store;
use anyhow::{ensure, Result};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

const LIVE_PREFIX: &str = "bremen-live-";

pub struct TestDirectory {
    root: tempfile::TempDir,
}

impl TestDirectory {
    pub fn try_new() -> Result<Self> {
        Ok(Self {
            root: tempfile::tempdir()?,
        })
    }

    pub fn live() -> Result<Self> {
        Ok(Self {
            root: tempfile::Builder::new()
                .prefix(LIVE_PREFIX)
                .permissions(std::fs::Permissions::from_mode(0o700))
                .tempdir_in(
                    std::env::var_os("BREMEN_LIVE_ROOT")
                        .map_or_else(std::env::temp_dir, PathBuf::from),
                )?,
        })
    }

    fn is_live(root: &Path) -> bool {
        root.file_name()
            .is_some_and(|name| name.as_encoded_bytes().starts_with(LIVE_PREFIX.as_bytes()))
    }

    // Reopening the same task must also reopen its isolated index. Keep the
    // CLI's own login in place and never copy credentials into a fixture.
    pub(crate) fn codex_index(store: &Store) -> Result<Option<PathBuf>> {
        let Some(root) = store.path.parent().filter(|root| Self::is_live(root)) else {
            return Ok(None);
        };
        let path = root.canonicalize()?.join("codex-index");
        std::fs::create_dir_all(&path)?;
        ensure!(path.canonicalize()? == path, "Test index path changed");
        Ok(Some(path))
    }

    /// Offline app previews explicitly keep their generated data.
    #[must_use]
    pub fn keep(mut self) -> PathBuf {
        self.root.disable_cleanup(true);
        self.path().to_path_buf()
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        self.root.path()
    }

    fn cleanup(&self) -> Result<()> {
        let root = self.path().canonicalize()?;
        let database = root.join("tasks.sqlite");
        if !database.try_exists()? {
            return Ok(());
        }
        ensure!(database.canonicalize()? == database, "test database moved");
        let mut store = Store::open(&database)?;
        let mut errors = Vec::new();
        let ids = store
            .db
            .prepare("SELECT DISTINCT task_id FROM attempts")?
            .query_map([], |r| r.get::<_, i64>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for id in ids {
            let task = store.task(id)?;
            let workspace = task.workspace.canonicalize()?;
            ensure!(workspace.starts_with(&root), "unexpected test workspace");
            if let Err(error) =
                crate::codex::cleanup::retire_fixture(&mut store, task.id, &workspace)
            {
                errors.push(error.to_string());
            }
            if let Err(error) =
                crate::claude::fixture_cleanup::retire_fixture(&store, task.id, &workspace)
            {
                errors.push(error.to_string());
            }
        }
        ensure!(errors.is_empty(), "{}", errors.join("\n"));
        Ok(())
    }
}

impl Drop for TestDirectory {
    fn drop(&mut self) {
        if Self::is_live(self.path()) {
            if let Err(error) = self.cleanup() {
                if std::thread::panicking() {
                    eprintln!("Live test cleanup failed: {error:#}");
                } else {
                    panic!("Live test cleanup failed: {error:#}");
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::TestDirectory;
    use crate::Store;
    use anyhow::Result;

    #[test]
    fn only_live_fixtures_reopen_a_private_codex_index() -> Result<()> {
        let offline = TestDirectory::try_new()?;
        let ordinary = Store::open(&offline.path().join("tasks.sqlite"))?;
        assert!(TestDirectory::codex_index(&ordinary)?.is_none());

        let live = TestDirectory::live()?;
        let db = live.path().join("tasks.sqlite");
        let index = TestDirectory::codex_index(&Store::open(&db)?)?
            .expect("Live runs need an isolated index");
        assert!(index.starts_with(live.path().canonicalize()?));
        assert_eq!(
            TestDirectory::codex_index(&Store::open(&db)?)?,
            Some(index.clone())
        );
        std::fs::remove_dir(&index)?;
        std::os::unix::fs::symlink(offline.path(), &index)?;
        assert!(TestDirectory::codex_index(&Store::open(&db)?).is_err());
        Ok(())
    }
}
