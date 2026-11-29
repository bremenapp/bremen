//! One maintenance worker per app; no work is tied to an open view. Every five
//! minutes, or at once after a Trash delete, the store's cleanup pass removes
//! tasks whose time in Trash ran out and the files they left, and this worker
//! reports what it could not remove. The same pass removes the clean checkouts
//! of archived tasks that Archive could not remove; those failures go to the
//! diagnostics log, since Archive itself succeeded.
use anyhow::Result;
use app_core::Store;
use serde::Serialize;
use std::collections::HashSet;
use std::path::PathBuf;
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
                while running() {
                    let result = (|| -> Result<Vec<String>> {
                        let mut store = Store::open(&directory.join("tasks.sqlite"))?;
                        let clients = crate::host::cleanup_clients(&directory)?;
                        let errors = store.purge_expired_tasks_while(&clients, running)?;
                        retirements.retry(&mut store, running);
                        Ok(errors)
                    })();
                    let error = match result {
                        Ok(errors) => (!errors.is_empty()).then(|| errors.join("\n")),
                        Err(e) => Some(format!("Storage cleanup: {e:#}")),
                    };
                    shared
                        .lock()
                        .expect("Storage worker state must not be poisoned")
                        .error = error;
                    // Every pass, as the page refreshes Trash rows still being removed then.
                    changed();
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

/// Archived checkouts this launch already tried. A kept checkout holds work
/// and is not checked again until the next launch. A failed one is retried in
/// later passes after the untried ones, and its failure is logged once. This
/// stays in memory rather than in a column like purge's `last_cleanup_ms`, so
/// each launch checks a kept checkout once more.
#[derive(Default)]
pub(super) struct Retirements {
    kept: HashSet<i64>,
    failed: HashSet<i64>,
}
impl Retirements {
    pub(super) fn retry(&mut self, store: &mut Store, running: impl Fn() -> bool) {
        let mut ids = match store.archived_git_checkouts() {
            Ok(ids) => ids,
            Err(error) => {
                app_core::diagnostic!("git", "could not list archived worktrees: {error:#}");
                return;
            }
        };
        ids.retain(|id| !self.kept.contains(id));
        ids.sort_by_key(|id| self.failed.contains(id));
        for id in ids.into_iter().take(RETIREMENTS_PER_PASS) {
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
                    if self.failed.insert(id) {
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
