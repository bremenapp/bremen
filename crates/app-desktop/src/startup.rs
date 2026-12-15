//! Opening the app's data, and why it failed in a form the startup screen can
//! act on. After a task store failure the page may ask to start with an empty
//! task list; the store moves aside, never deleted, and the page opens again.
use crate::host::{AppHost, NewerSettings, Request, SETTINGS_VERSION};
use anyhow::{ensure, Context, Result};
use serde::Serialize;
use serde_json::Value;
use std::fs;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// The task database and the files SQLite keeps beside it.
const STORE_FILES: [&str; 4] = [
    "tasks.sqlite",
    "tasks.sqlite-wal",
    "tasks.sqlite-shm",
    "tasks.sqlite-journal",
];

/// What the startup screen offers. Neither the task store nor the settings
/// record which app version saved them, so the newer kinds carry only the
/// schema or settings numbers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum StartupKind {
    /// `files` names which of the store's files exist in the folder.
    DamagedStore {
        path: PathBuf,
        files: Vec<String>,
    },
    NewerStore {
        path: PathBuf,
        saved_schema: i64,
        supported_schema: i64,
    },
    /// A saved version equal to the supported one means a newer build added
    /// settings without raising the version; None means the file has none.
    NewerSettings {
        path: PathBuf,
        saved_version: Option<u64>,
        supported_version: u32,
    },
    Other,
}

/// A failed Open. The reply text stays the underlying error's.
#[derive(Debug)]
pub(crate) struct StartupFailure {
    pub(crate) kind: StartupKind,
    message: String,
}

impl std::fmt::Display for StartupFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for StartupFailure {}

impl StartupFailure {
    pub(crate) fn new(error: anyhow::Error, directory: &Path) -> Self {
        let database = directory.join("tasks.sqlite");
        if let Some(cause) = app_core::Store::damage(&error) {
            let files = STORE_FILES
                .iter()
                .filter(|name| fs::symlink_metadata(directory.join(name)).is_ok())
                .map(|name| (*name).to_owned())
                .collect();
            // A damaged database fails the same way on every retry, so name
            // the files to move aside instead of showing SQLite's error alone.
            let message = format!(
                "The task database at {} is damaged, so Bremen can't open it. To start with an empty task list, quit Bremen, then move whichever of these are present from that folder to another folder: tasks.sqlite, tasks.sqlite-wal, tasks.sqlite-shm, tasks.git-hooks, tasks.sqlite.gemini and attachments. Your tasks' worktrees and Git branches stay on disk. SQLite reported: {cause}.",
                database.display()
            );
            return Self {
                kind: StartupKind::DamagedStore {
                    path: database,
                    files,
                },
                message,
            };
        }
        let kind = if let Some(newer) = find::<app_core::NewerStore>(&error) {
            StartupKind::NewerStore {
                path: database,
                saved_schema: newer.saved_schema,
                supported_schema: newer.supported_schema,
            }
        } else if let Some(newer) = find::<NewerSettings>(&error) {
            StartupKind::NewerSettings {
                path: directory.join("settings.json"),
                saved_version: newer.saved_version,
                supported_version: SETTINGS_VERSION,
            }
        } else {
            StartupKind::Other
        };
        Self {
            kind,
            message: format!("{error:#}"),
        }
    }
}

fn find<T: std::error::Error + Send + Sync + 'static>(error: &anyhow::Error) -> Option<&T> {
    error.chain().find_map(|cause| cause.downcast_ref::<T>())
}

/// The data files that failed to open. SQLite's shared-memory index can be
/// rebuilt and changes on reads, so only the database and journals count.
#[derive(Clone, Debug, PartialEq, Eq)]
struct FileStamp {
    device: u64,
    inode: u64,
    size: u64,
    changed: (i64, i64),
}

fn store_stamp(directory: &Path) -> Result<Vec<Option<FileStamp>>> {
    STORE_FILES
        .iter()
        .filter(|name| !name.ends_with("-shm"))
        .map(|name| match fs::symlink_metadata(directory.join(name)) {
            Ok(m) => {
                ensure!(m.is_file(), "Expected a regular task file at {name}");
                Ok(Some(FileStamp {
                    device: m.dev(),
                    inode: m.ino(),
                    size: m.len(),
                    changed: (m.ctime(), m.ctime_nsec()),
                }))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && *name != STORE_FILES[0] => {
                Ok(None)
            }
            Err(e) => Err(e.into()),
        })
        .collect()
}

#[derive(Clone)]
struct FailedStore {
    directory: PathBuf,
    stamp: Vec<Option<FileStamp>>,
}

static MOVABLE: Mutex<Option<FailedStore>> = Mutex::new(None);

/// Opens the host and reads Home. Damage that opening misses fails the first
/// Home read with the same codes.
pub(crate) fn try_open(directory: &Path) -> Result<(AppHost, Value), StartupFailure> {
    (|| {
        let mut opened = AppHost::open(directory)?;
        let home = opened
            .dispatch(Request::Home { before: None })
            .with_context(|| {
                format!(
                    "Could not read saved tasks from {}",
                    directory.join("tasks.sqlite").display()
                )
            })?;
        anyhow::Ok((opened, home))
    })()
    .map_err(|error| StartupFailure::new(error, directory))
}

/// `try_open`, remembering whether the failed store may move aside.
pub(crate) fn open(directory: &Path) -> Result<(AppHost, Value)> {
    let opened = try_open(directory);
    let movable = opened.as_ref().is_err_and(|failure| {
        matches!(
            failure.kind,
            StartupKind::DamagedStore { .. } | StartupKind::NewerStore { .. }
        )
    });
    if let Ok(mut slot) = MOVABLE.lock() {
        if movable {
            *slot = store_stamp(directory).ok().map(|stamp| FailedStore {
                directory: directory.to_owned(),
                stamp,
            });
        } else if slot
            .as_ref()
            .is_some_and(|store| store.directory == directory)
        {
            *slot = None;
        }
    }
    opened.map_err(Into::into)
}

/// Moves the task store that the last Open could not use aside, so the next
/// Open starts with an empty task list. Returns the folder it moved to.
pub(crate) fn start_empty(directory: &Path) -> Result<PathBuf> {
    let movable = MOVABLE.lock().ok().and_then(|slot| slot.clone());
    let failed = movable
        .filter(|store| store.directory == directory)
        .context("Try opening the task store again before moving it.")?;
    let moved = move_aside(&failed)?;
    if let Ok(mut slot) = MOVABLE.lock() {
        *slot = None;
    }
    Ok(moved)
}

const PENDING: &str = ".moving-tasks";

/// The relative link publishes the destination atomically before any rename.
fn move_aside(failed: &FailedStore) -> Result<PathBuf> {
    let directory = failed.directory.canonicalize()?;
    // Refuse while another app instance uses the store.
    let _claim = AppHost::claim(&directory)?;
    if let Some(path) = resume_move(&directory)? {
        return Ok(path);
    }
    ensure!(store_stamp(&directory)? == failed.stamp,
        "Task data changed since Bremen tried to open it. Choose Try again to check the current data.");
    let stamp = app_core::diagnostics::timestamp(std::time::SystemTime::now()).replace(':', ".");
    let aside = directory.join(format!("Tasks moved {stamp}"));
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&aside)
        .with_context(|| format!("Could not create {}", aside.display()))?;
    std::os::unix::fs::symlink(aside.strip_prefix(&directory)?, directory.join(PENDING))?;
    fs::File::open(&directory)?.sync_all()?;
    resume_move(&directory)?.context("The task backup folder disappeared")
}

/// Called under the app claim, before SQLite or cleanup can touch either set.
pub(crate) fn resume_move(directory: &Path) -> Result<Option<PathBuf>> {
    let marker = directory.join(PENDING);
    let target = match fs::read_link(&marker) {
        Ok(path) => path,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).context("Could not read the pending task backup"),
    };
    ensure!(
        target.as_os_str() == target.file_name().unwrap_or_default()
            && target.to_string_lossy().starts_with("Tasks moved "),
        "Invalid task backup location"
    );
    let aside = directory.join(target);
    ensure!(
        fs::symlink_metadata(&aside)?.is_dir(),
        "Expected a backup folder at {}",
        aside.display()
    );
    // Folders the store's tasks own go first. With an empty store, cleanup
    // removes untracked attachment files after 30 days, and new tasks reuse
    // the moved tasks' numbers, which name their Git hook state and Antigravity
    // conversations. The database goes last, so its WAL never sits beside the
    // empty store the next Open creates.
    let names = ["attachments", "tasks.git-hooks", "tasks.sqlite.gemini"]
        .into_iter()
        .chain(STORE_FILES.into_iter().rev());
    for name in names.clone() {
        ensure!(!(present(&directory.join(name))? && present(&aside.join(name))?),
            "Both {} and {} contain {name}. Keep both copies and move one elsewhere before retrying.", directory.display(), aside.display());
    }
    for name in names {
        match fs::rename(directory.join(name), aside.join(name)) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(error)
                    .with_context(|| format!("Could not move {name} to {}", aside.display()))
            }
        }
    }
    fs::File::open(&aside)?.sync_all()?;
    fs::File::open(directory)?.sync_all()?;
    fs::remove_file(marker)?;
    fs::File::open(directory)?.sync_all()?;
    app_core::diagnostic!("host", "moved the task store aside");
    Ok(Some(aside))
}

fn present(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::{fs, AppHost, PENDING};
    use anyhow::Result;

    #[test]
    fn an_invalid_backup_destination_never_moves_task_data() -> Result<()> {
        let root = tempfile::tempdir()?;
        let other = tempfile::tempdir()?;
        let path = root.path();
        fs::write(path.join("tasks.sqlite"), b"original")?;
        std::os::unix::fs::symlink(other.path(), path.join("Tasks moved test"))?;
        std::os::unix::fs::symlink("Tasks moved test", path.join(PENDING))?;
        assert!(AppHost::open(path).is_err());
        assert_eq!(fs::read(path.join("tasks.sqlite"))?, b"original");
        assert!(!other.path().join("tasks.sqlite").try_exists()?);
        Ok(())
    }

    #[test]
    fn resume_move_before_sqlite_opens() -> Result<()> {
        let root = tempfile::tempdir()?;
        let path = root.path();
        let aside = path.join("Tasks moved test");
        fs::create_dir(&aside)?;
        fs::write(path.join("tasks.sqlite"), b"damaged")?;
        fs::write(aside.join("tasks.sqlite-wal"), b"original")?;
        fs::write(path.join("tasks.sqlite-journal"), b"rollback journal")?;
        fs::write(path.join("tasks.sqlite-wal"), b"collision")?;
        std::os::unix::fs::symlink("Tasks moved test", path.join(PENDING))?;
        assert!(AppHost::open(path).is_err());
        assert_eq!(fs::read(path.join("tasks.sqlite-wal"))?, b"collision");
        fs::remove_file(path.join("tasks.sqlite-wal"))?;
        drop(AppHost::open(path)?);
        assert_eq!(fs::read(aside.join("tasks.sqlite-wal"))?, b"original");
        assert_eq!(
            fs::read(aside.join("tasks.sqlite-journal"))?,
            b"rollback journal"
        );
        assert_eq!(fs::read(aside.join("tasks.sqlite"))?, b"damaged");
        assert!(fs::symlink_metadata(path.join(PENDING)).is_err());
        Ok(())
    }
}
