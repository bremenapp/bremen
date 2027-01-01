//! The sizes of managed CLIs, the task copies folder and of the copies Clean up may remove,
//! measured on a thread of its own so a large folder never holds the host.
//! Preview and removal share the core's checks for a saved branch and local files.
//! Changes during a scan replace its result with one fresh scan.
use anyhow::Result;
use app_core::providers::Provider;
use app_core::GitWorkspace;
use serde::Serialize;
use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;

/// Incomplete measurements publish neither a total nor cleanup candidates.
/// An absent task folder before the first checkout is empty.
#[derive(Clone, Debug, Default, Serialize)]
pub(super) struct Snapshot {
    pub measuring: bool,
    pub failed: bool,
    pub total_bytes: Option<u64>,
    pub idle: Vec<i64>,
    pub idle_bytes: u64,
    pub cli_bytes: Vec<CliSize>,
}

#[derive(Clone, Debug, Serialize)]
pub(super) struct CliSize {
    provider: Provider,
    bytes: u64,
}

#[derive(Default)]
pub(super) struct TaskCopies {
    state: Arc<Mutex<Measurement>>,
}

type Candidates = Result<Vec<GitWorkspace>>;

#[derive(Default)]
struct Measurement {
    snapshot: Snapshot,
    pending: Option<Candidates>,
}

impl Measurement {
    fn finish(&mut self, result: Snapshot) -> Option<Candidates> {
        if let Some(next) = self.pending.take() {
            return Some(next);
        }
        self.snapshot = result;
        None
    }
}

impl TaskCopies {
    pub fn snapshot(&self) -> Snapshot {
        self.state
            .lock()
            .expect("Task copy sizes must not be poisoned")
            .snapshot
            .clone()
    }

    /// The host requests another scan after a removal, even if one is running.
    pub fn measure(&self, database: PathBuf, candidates: Candidates, changed: fn()) {
        {
            let mut state = self
                .state
                .lock()
                .expect("Task copy sizes must not be poisoned");
            if state.snapshot.measuring {
                state.pending = Some(candidates);
                return;
            }
            state.snapshot.measuring = true;
            state.snapshot.failed = false;
        }
        let state = self.state.clone();
        let spawned = thread::Builder::new()
            .name("app-task-copies".into())
            .spawn(move || {
                let mut current = candidates;
                loop {
                    let result = measure(&database, current);
                    let next = state
                        .lock()
                        .expect("Task copy sizes must not be poisoned")
                        .finish(result);
                    let Some(next) = next else { break };
                    current = next;
                }
                changed();
            });
        if let Err(error) = spawned {
            app_core::diagnostic!("host", "could not measure task copies: {error}");
            *self
                .state
                .lock()
                .expect("Task copy sizes must not be poisoned") = Measurement {
                snapshot: Snapshot {
                    failed: true,
                    ..Snapshot::default()
                },
                pending: None,
            };
            changed();
        }
    }
}

fn measure(database: &Path, candidates: Candidates) -> Snapshot {
    let candidates = match candidates {
        Ok(candidates) => candidates,
        Err(error) => {
            app_core::diagnostic!("host", "could not list task copies: {error:#}");
            return Snapshot {
                failed: true,
                ..Snapshot::default()
            };
        }
    };
    let root = database.with_extension("workspaces");
    let clis = root.with_file_name("clis");
    let cli_bytes = Provider::ALL
        .into_iter()
        .filter_map(|provider| {
            let folder = clis.join(crate::cli_release::key(provider));
            if clis.is_symlink() || folder.is_symlink() {
                return None;
            }
            let bytes = fs::read_dir(folder)
                .ok()?
                .flatten()
                .filter(|e| {
                    e.file_type().is_ok_and(|t| t.is_dir())
                        && crate::cli_release::newer(&e.file_name().to_string_lossy(), "0")
                })
                .filter_map(|e| size(&e.path()).ok())
                .sum::<u64>();
            (bytes > 0).then_some(CliSize { provider, bytes })
        })
        .collect();
    let Ok((total, sizes)) = task_sizes(&root) else {
        return Snapshot {
            failed: true,
            cli_bytes,
            ..Snapshot::default()
        };
    };
    let mut idle = Vec::new();
    let mut idle_bytes = 0;
    for copy in candidates {
        let Some(bytes) = sizes.get(&copy.directory) else {
            continue;
        };
        if copy.cleanup_candidate(database).unwrap_or(false) {
            idle.push(copy.task_id);
            idle_bytes += bytes;
        }
    }
    Snapshot {
        total_bytes: Some(total),
        idle,
        idle_bytes,
        cli_bytes,
        ..Snapshot::default()
    }
}

// Managed checkouts are direct children. Keep one size per child, not per file.
fn task_sizes(root: &Path) -> std::io::Result<(u64, BTreeMap<PathBuf, u64>)> {
    let mut sizes = BTreeMap::new();
    let metadata = match fs::symlink_metadata(root) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok((0, sizes)),
        result => result?,
    };
    if !metadata.is_dir() {
        return Err(std::io::ErrorKind::NotADirectory.into());
    }
    let mut total = metadata.blocks() * 512;
    for entry in fs::read_dir(root)? {
        let path = entry?.path();
        let bytes = size(&path)?;
        total += bytes;
        sizes.insert(path, bytes);
    }
    Ok((total, sizes))
}

/// Bytes on disk, counting each link itself without following it.
fn size(path: &Path) -> std::io::Result<u64> {
    let metadata = fs::symlink_metadata(path)?;
    let mut bytes = metadata.blocks() * 512;
    if metadata.is_dir() {
        for entry in fs::read_dir(path)? {
            bytes += size(&entry?.path())?;
        }
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::{size, task_sizes, Snapshot, TaskCopies};
    use std::fs;

    #[test]
    fn child_totals_include_the_root_but_never_follow_links() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("copies");
        let copy = root.join("one");
        fs::create_dir_all(copy.join("nested"))?;
        fs::write(copy.join("nested/file"), "tracked")?;
        std::os::unix::fs::symlink(&root, root.join("loop"))?;
        let (total, sizes) = task_sizes(&root)?;
        assert_eq!(total, size(&root)?);
        assert_eq!(sizes.len(), 2);
        assert_eq!(sizes[&copy], size(&copy)?);
        Ok(())
    }

    #[test]
    fn an_unavailable_candidate_list_cannot_reuse_old_totals() {
        let result = super::measure(
            std::path::Path::new("tasks.sqlite"),
            Err(anyhow::anyhow!("offline")),
        );
        assert!(result.failed);
        assert_eq!(result.total_bytes, None);
        assert!(result.idle.is_empty());
    }

    #[test]
    fn only_the_last_measurement_is_published_after_removals() {
        let copies = TaskCopies::default();
        copies.state.lock().unwrap().snapshot.measuring = true;
        for _ in 0..2 {
            copies.measure("tasks.sqlite".into(), Ok(vec![]), || unreachable!());
        }
        let mut state = copies.state.lock().unwrap();
        assert!(state
            .finish(Snapshot {
                idle: vec![1],
                ..Snapshot::default()
            })
            .is_some());
        assert!(state.snapshot.measuring);
        assert!(state.snapshot.idle.is_empty());
        assert!(state
            .finish(Snapshot {
                total_bytes: Some(0),
                ..Snapshot::default()
            })
            .is_none());
        assert!(!state.snapshot.measuring);
        assert_eq!(state.snapshot.total_bytes, Some(0));
    }

    #[test]
    fn missing_task_folder_is_empty_but_a_replaced_folder_is_not() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let copies = root.path().join("tasks.workspaces");
        assert_eq!(task_sizes(&copies)?.0, 0);
        fs::write(&copies, "unexpected")?;
        assert!(task_sizes(&copies).is_err());
        Ok(())
    }
}
