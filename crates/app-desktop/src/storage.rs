//! One maintenance worker per app; no work is tied to an open view. Every five
//! minutes, or at once after a Trash delete, the store's cleanup pass removes
//! tasks whose time in Trash ran out and the files they left, and this worker
//! reports what it could not remove.
use anyhow::Result;
use app_core::Store;
use serde::Serialize;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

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
            .spawn(move || loop {
                if *signal
                    .0
                    .lock()
                    .expect("Storage worker state must not be poisoned")
                {
                    break;
                }
                let result = (|| -> Result<Vec<String>> {
                    let mut store = Store::open(&directory.join("tasks.sqlite"))?;
                    let clients = crate::host::cleanup_clients(&directory)?;
                    store.purge_expired_tasks_while(&clients, || {
                        !*signal
                            .0
                            .lock()
                            .expect("Storage worker state must not be poisoned")
                    })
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
                let (stopped, _) = signal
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
                if *stopped {
                    break;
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
