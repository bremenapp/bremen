//! One maintenance worker per app; no work is tied to an open view. Every five
//! minutes, or at once after a Trash delete, the store's cleanup pass removes
//! tasks whose time in Trash ran out and the files they left, and this worker
//! reports what it could not remove. The same pass removes the clean checkouts
//! of archived tasks that Archive could not remove; those failures go to the
//! diagnostics log, since Archive itself succeeded.
use anyhow::Result;
use app_core::Store;
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

/// Product decision: a pass retries at most three archived checkouts, so a
/// backlog of large folders spreads over passes instead of one long pass.
const RETIREMENTS_PER_PASS: usize = 3;

#[derive(Clone, Default, Serialize)]
pub(super) struct Status {
    error: Option<String>,
}

pub(super) struct Maintenance {
    status: Arc<Mutex<Status>>,
    stop: Arc<(Mutex<bool>, Condvar)>,
    // Run the next pass now, as after deleting from Trash.
    wake: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}
impl Maintenance {
    pub fn start(directory: PathBuf, changed: fn()) -> Result<Self> {
        let status = Arc::new(Mutex::new(Status::default()));
        let stop = Arc::new((Mutex::new(false), Condvar::new()));
        let shared = status.clone();
        let signal = stop.clone();
        let wake = Arc::new(AtomicBool::new(false));
        let woken = wake.clone();
        let worker = thread::Builder::new()
            .name("app-storage".into())
            .spawn(move || {
                let running = || {
                    !*signal
                        .0
                        .lock()
                        .expect("Storage worker state must not be poisoned")
                };
                let mut retirements = Retirements::default();
                let mut error = None;
                while running() {
                    if run_pass(&directory, &mut retirements, &mut error, &running) {
                        shared
                            .lock()
                            .expect("Storage worker state must not be poisoned")
                            .error = error.clone();
                        changed();
                    }
                    // The loop condition reads the stop flag after the wait.
                    let _ = signal
                        .1
                        .wait_timeout_while(
                            signal
                                .0
                                .lock()
                                .expect("Storage worker state must not be poisoned"),
                            Duration::from_secs(300),
                            |stop| !*stop && !woken.swap(false, Ordering::Relaxed),
                        )
                        .expect("Storage worker state must not be poisoned");
                }
            })?;
        Ok(Self {
            status,
            stop,
            wake,
            worker: Some(worker),
        })
    }
    pub fn wake(&self) {
        // Set under the lock so a worker about to wait cannot miss it.
        let _guard = self
            .stop
            .0
            .lock()
            .expect("Storage worker state must not be poisoned");
        self.wake.store(true, Ordering::Relaxed);
        self.stop.1.notify_all();
    }
    pub fn request_stop(&self) {
        *self
            .stop
            .0
            .lock()
            .expect("Storage worker state must not be poisoned") = true;
        self.stop.1.notify_all();
    }
    pub fn status(&self) -> Status {
        self.status
            .lock()
            .expect("Storage worker state must not be poisoned")
            .clone()
    }
}
impl Drop for Maintenance {
    fn drop(&mut self) {
        self.request_stop();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

/// Run one cleanup pass and replace `error` with what it could not do.
/// Returns whether the page must read storage again: the error changed, or the
/// pass removed tasks the page may still show in Trash as being removed.
pub(super) fn run_pass(
    directory: &Path,
    retirements: &mut Retirements,
    error: &mut Option<String>,
    running: &dyn Fn() -> bool,
) -> bool {
    let result = (|| -> Result<app_core::trash::Purge> {
        let mut store = Store::open(&directory.join("tasks.sqlite"))?;
        let clients = crate::host::cleanup_clients(directory)?;
        let purge = store.purge_expired_tasks_while(&clients, running)?;
        retirements.retry(&mut store, running);
        Ok(purge)
    })();
    let (next, purged) = match result {
        Ok(purge) => (
            (!purge.errors.is_empty()).then(|| purge.errors.join("\n")),
            purge.purged,
        ),
        Err(e) => (Some(format!("Storage cleanup: {e:#}")), false),
    };
    let changed = purged || *error != next;
    *error = next;
    changed
}

/// Archived checkouts this launch already tried. A kept checkout holds work
/// and is not checked again until the next launch. A failed one is retried in
/// later passes after the untried ones, the longest waiting first, so ones that
/// keep failing do not hold back the rest. Its failure is logged once. This
/// stays in memory rather than in a column like purge's `last_cleanup_ms`, so
/// each launch checks a kept checkout once more.
#[derive(Default)]
pub(super) struct Retirements {
    kept: HashSet<i64>,
    /// The pass in which each checkout last failed.
    failed: HashMap<i64, u64>,
    pass: u64,
}
impl Retirements {
    /// The checkouts to try in this pass, in order.
    fn order(&self, mut ids: Vec<i64>) -> Vec<i64> {
        ids.retain(|id| !self.kept.contains(id));
        ids.sort_by_key(|id| self.failed.get(id).copied());
        ids.truncate(RETIREMENTS_PER_PASS);
        ids
    }

    pub(super) fn retry(&mut self, store: &mut Store, running: impl Fn() -> bool) {
        let ids = match store.archived_git_checkouts() {
            Ok(ids) => ids,
            Err(error) => {
                app_core::diagnostic!("git", "could not list archived worktrees: {error:#}");
                return;
            }
        };
        self.pass += 1;
        for id in self.order(ids) {
            if !running() {
                break;
            }
            match store.retire_archived_git_workspace(id) {
                Ok(true) => {
                    self.failed.remove(&id);
                }
                Ok(false) => {
                    self.kept.insert(id);
                }
                Err(error) => {
                    if self.failed.insert(id, self.pass).is_none() {
                        app_core::diagnostic!(
                            "git",
                            "task {id}: could not remove the archived task's worktree: {error:#}"
                        );
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_retirements_take_turns_after_untried_ones() {
        let mut retirements = Retirements::default();
        retirements.kept.insert(6);
        // 1, 2 and 3 failed in the last pass; 4 failed long ago.
        retirements.failed.extend([(1, 5), (2, 5), (3, 5), (4, 2)]);
        assert_eq!(retirements.order(vec![1, 2, 3, 4, 5, 6]), vec![5, 4, 1]);
    }
}
