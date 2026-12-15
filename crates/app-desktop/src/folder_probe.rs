//! Finds saved project folders that are gone, off the host's request queue.
//! A stat on a network volume that dropped waits until the volume times out,
//! so Home reads only the last pass's results and asks for a new pass without
//! waiting for it. A folder not looked at yet is not called gone. One pass
//! runs at a time; a request during a pass runs one more pass over the latest
//! folders after it. Home is told to refresh when the gone folders change.
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;

type IsGone = dyn Fn(&Path) -> bool + Send + Sync;
type Changed = dyn Fn() + Send + Sync;

#[derive(Default)]
struct State {
    // The folders for the next pass; None when no pass waits.
    next: Option<Vec<PathBuf>>,
    running: bool,
    gone: BTreeSet<PathBuf>,
}

pub(crate) struct FolderProbe {
    state: Arc<(Mutex<State>, Condvar)>,
    is_gone: Arc<IsGone>,
    changed: Arc<Changed>,
}

impl Default for FolderProbe {
    fn default() -> Self {
        Self::new(folder_gone, crate::bridge::changed)
    }
}

impl FolderProbe {
    pub(crate) fn new(
        is_gone: impl Fn(&Path) -> bool + Send + Sync + 'static,
        changed: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        Self {
            state: Arc::default(),
            is_gone: Arc::new(is_gone),
            changed: Arc::new(changed),
        }
    }

    /// The folders among `folders` that the last pass found gone, leaving out
    /// any macOS refused or still asks about. Never waits for a pass.
    pub(crate) fn gone<'a>(
        &self,
        folders: impl IntoIterator<Item = &'a PathBuf>,
    ) -> Vec<&'a PathBuf> {
        let state = lock(&self.state);
        folders
            .into_iter()
            .filter(|folder| {
                state.gone.contains(*folder) && !app_core::folder_access::refused_or_pending(folder)
            })
            .collect()
    }

    /// Asks for a pass over `folders` and returns at once.
    pub(crate) fn probe(&self, folders: Vec<PathBuf>) {
        let mut state = lock(&self.state);
        state.next = Some(folders);
        if state.running {
            return;
        }
        state.running = true;
        drop(state);
        let (shared, is_gone, changed) = (
            self.state.clone(),
            self.is_gone.clone(),
            self.changed.clone(),
        );
        thread::spawn(move || loop {
            let folders = {
                let mut state = lock(&shared);
                match state.next.take() {
                    Some(folders) => folders,
                    None => {
                        state.running = false;
                        shared.1.notify_all();
                        return;
                    }
                }
            };
            let gone: BTreeSet<_> = folders.into_iter().filter(|f| is_gone(f)).collect();
            let differs = {
                let mut state = lock(&shared);
                let differs = state.gone != gone;
                state.gone = gone;
                differs
            };
            if differs {
                changed();
            }
        });
    }

    /// Waits until no pass runs or waits.
    #[cfg(test)]
    pub(crate) fn wait(&self) {
        let mut state = lock(&self.state);
        while state.running {
            state = self
                .state
                .1
                .wait(state)
                .expect("Folder probe state must not be poisoned");
        }
    }
}

fn lock(state: &(Mutex<State>, Condvar)) -> std::sync::MutexGuard<'_, State> {
    state
        .0
        .lock()
        .expect("Folder probe state must not be poisoned")
}

// A saved project folder that is gone: deleted, moved, or on a volume that is
// not mounted. Follow a replacement link without listing the folder. A
// folder macOS refused or still asks about is skipped. Any other error, such
// as a denied lookup, is not called missing.
fn folder_gone(path: &Path) -> bool {
    if app_core::folder_access::refused_or_pending(path) {
        return false;
    }
    match std::fs::metadata(path) {
        Ok(metadata) => !metadata.is_dir(),
        Err(e) => matches!(
            e.kind(),
            std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::folder_gone;
    use std::fs;

    #[test]
    fn saved_paths_follow_replacement_links_and_recover() -> std::io::Result<()> {
        let root = tempfile::tempdir()?;
        let link = root.path().join("project");
        let target = root.path().join("moved");
        std::os::unix::fs::symlink(&target, &link)?;
        assert!(folder_gone(&link));
        fs::create_dir(&target)?;
        assert!(!folder_gone(&link));
        fs::remove_dir(&target)?;
        fs::write(&target, "")?;
        assert!(folder_gone(&link));
        assert!(folder_gone(&target.join("project")));
        Ok(())
    }
}
