//! The sizes of managed CLIs, the task copies folder and of the copies Clean up may remove,
//! measured on a thread of its own so a large folder never holds the host.
//! A copy counts only while Git finds no uncommitted change in it; removal
//! itself checks again (`Store::retire_git_workspace`).
use app_core::providers::Provider;
use serde::Serialize;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;

/// What the last measurement found. `total_bytes` is none until the first one
/// ends; `idle` lists the tasks whose copies Clean up removes.
#[derive(Clone, Debug, Default, Serialize)]
pub(super) struct Snapshot {
    pub measuring: bool,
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
    state: Arc<Mutex<Snapshot>>,
}

impl TaskCopies {
    pub fn snapshot(&self) -> Snapshot {
        self.state
            .lock()
            .expect("Task copy sizes must not be poisoned")
            .clone()
    }

    /// Measure `root` and each candidate's copy. A measurement under way
    /// carries on; its result stands.
    pub fn measure(&self, root: PathBuf, candidates: Vec<(i64, PathBuf)>, changed: fn()) {
        {
            let mut state = self
                .state
                .lock()
                .expect("Task copy sizes must not be poisoned");
            if state.measuring {
                return;
            }
            state.measuring = true;
        }
        let state = self.state.clone();
        let spawned = thread::Builder::new()
            .name("app-task-copies".into())
            .spawn(move || {
                let total = size(&root);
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
                                    && crate::cli_release::newer(
                                        &e.file_name().to_string_lossy(),
                                        "0",
                                    )
                            })
                            .map(|e| size(&e.path()))
                            .sum::<u64>();
                        (bytes > 0).then_some(CliSize { provider, bytes })
                    })
                    .collect();
                let mut idle = Vec::new();
                let mut idle_bytes = 0;
                for (id, copy) in candidates {
                    if clean(&copy) {
                        idle.push(id);
                        idle_bytes += size(&copy);
                    }
                }
                *state.lock().expect("Task copy sizes must not be poisoned") = Snapshot {
                    measuring: false,
                    total_bytes: Some(total),
                    idle,
                    idle_bytes,
                    cli_bytes,
                };
                changed();
            });
        if let Err(error) = spawned {
            app_core::diagnostic!("host", "could not measure task copies: {error}");
            self.state
                .lock()
                .expect("Task copy sizes must not be poisoned")
                .measuring = false;
        }
    }
}

/// Bytes the files under `path` take on disk, without following links. An
/// unreadable entry counts as nothing.
fn size(path: &Path) -> u64 {
    use std::os::unix::fs::MetadataExt;
    let Ok(metadata) = fs::symlink_metadata(path) else {
        return 0;
    };
    let own = metadata.blocks() * 512;
    if !metadata.is_dir() {
        return own;
    }
    let Ok(entries) = fs::read_dir(path) else {
        return own;
    };
    own + entries
        .filter_map(|entry| entry.ok())
        .map(|entry| size(&entry.path()))
        .sum::<u64>()
}

/// Git finds no uncommitted change, untracked files included. Git takes no
/// optional lock, so a task's own Git use is never held up.
fn clean(copy: &Path) -> bool {
    // A missing worktree pointer must not let Git report a clean parent.
    if !copy.join(".git").is_file() || copy.is_symlink() {
        return false;
    }
    Command::new("git")
        .args([
            "--no-optional-locks",
            "status",
            "--porcelain",
            "--untracked-files=normal",
            "--ignore-submodules=none",
        ])
        .current_dir(copy)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .is_ok_and(|out| out.status.success() && out.stdout.is_empty())
}

#[cfg(test)]
mod tests {
    use super::clean;
    use std::fs;
    use std::process::Command;

    #[test]
    fn hidden_untracked_files_and_missing_worktree_pointers_keep_the_copy() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let copy = root.path().join("copy");
        let git = |args: &[&str]| -> anyhow::Result<()> {
            let result = Command::new("git")
                .current_dir(root.path())
                .args(args)
                .output()?;
            anyhow::ensure!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stderr)
            );
            Ok(())
        };
        git(&["init", "-q"])?;
        git(&[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=test@example.org",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "--allow-empty",
            "-m",
            "fixture",
        ])?;
        git(&["worktree", "add", "--detach", "copy"])?;
        git(&["config", "status.showUntrackedFiles", "no"])?;
        assert!(clean(&copy));
        fs::write(copy.join("notes.txt"), b"local changes")?;
        assert!(!clean(&copy));
        fs::create_dir(copy.join("nested"))?;
        assert!(!clean(&copy.join("nested")));
        Ok(())
    }
}
