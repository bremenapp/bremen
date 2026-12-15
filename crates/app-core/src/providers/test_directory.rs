//! Temporary directories for adapter tests. Only opt-in live fixtures retire
//! the conversations they recorded, including when a test unwinds.
use crate::Store;
use anyhow::{ensure, Result};
use std::path::{Path, PathBuf};

pub struct TestDirectory {
    root: tempfile::TempDir,
    live: bool,
}

impl TestDirectory {
    pub fn try_new() -> Result<Self> {
        Ok(Self {
            root: tempfile::tempdir()?,
            live: false,
        })
    }

    pub fn live() -> Result<Self> {
        let mut directory = Self::try_new()?;
        directory.live = true;
        Ok(directory)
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
        if self.live {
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
