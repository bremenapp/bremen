//! One maintenance worker per app; no work is tied to an open view.
use anyhow::Result;
use app_core::Store;
use serde::Serialize;
use std::collections::HashSet;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const MANAGED_PATHS: [&str; 14] = [
    "settings.json",
    "diagnostics.log",
    "diagnostics.log.1",
    "desktop.lock",
    "tasks.sqlite",
    "tasks.sqlite-wal",
    "tasks.sqlite-shm",
    "tasks.sqlite.gemini",
    "tasks.workspaces",
    "tasks.snapshot-indexes",
    "tasks.git-lock",
    "tasks.process-locks",
    "chats",
    "conversations",
];

#[derive(Clone, Default, Serialize)]
pub(super) struct Status {
    bytes: Option<u64>,
    measured_ms: Option<u128>,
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
                let result = (|| -> Result<(u64, Vec<String>)> {
                    let mut store = Store::open(&directory.join("tasks.sqlite"))?;
                    let clients = crate::host::cleanup_clients(&directory)?;
                    let errors = store.purge_expired_tasks_while(&clients, || {
                        !*signal
                            .0
                            .lock()
                            .expect("Storage worker state must not be poisoned")
                    })?;
                    let roots = MANAGED_PATHS.map(|name| directory.join(name));
                    let bytes = measure(&roots, &signal)?;
                    Ok((bytes, errors))
                })();
                let mut value = shared
                    .lock()
                    .expect("Storage worker state must not be poisoned");
                match result {
                    Ok((bytes, errors)) => {
                        value.bytes = Some(bytes);
                        value.measured_ms = SystemTime::now()
                            .duration_since(UNIX_EPOCH)
                            .ok()
                            .map(|d| d.as_millis());
                        value.error = (!errors.is_empty()).then(|| errors.join("\n"));
                    }
                    Err(e) => value.error = Some(format!("Storage inspection: {e:#}")),
                }
                drop(value);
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

fn measure(roots: &[PathBuf], stop: &(Mutex<bool>, Condvar)) -> Result<u64> {
    let mut paths = roots.to_vec();
    let mut seen = HashSet::new();
    let mut total = 0u64;
    while let Some(path) = paths.pop() {
        anyhow::ensure!(
            !*stop
                .0
                .lock()
                .expect("Storage stop state must not be poisoned"),
            "Storage measurement stopped"
        );
        let metadata = match fs::symlink_metadata(&path) {
            Ok(value) => value,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e.into()),
        };
        if !seen.insert((metadata.dev(), metadata.ino())) {
            continue;
        }
        total = total
            .checked_add(metadata.blocks().saturating_mul(512))
            .ok_or_else(|| anyhow::anyhow!("The storage total is too large"))?;
        // Links account for their own bytes, never for external project contents.
        if metadata.is_dir() && !metadata.file_type().is_symlink() {
            for entry in fs::read_dir(&path)? {
                paths.push(entry?.path());
            }
        }
    }
    Ok(total)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn managed_measurement_includes_chat_files() -> Result<()> {
        let root = tempfile::tempdir()?;
        let mut expected = 0;
        for directory in ["chats/task-one", "conversations/chat-one"] {
            let workspace = root.path().join(directory);
            fs::create_dir_all(&workspace)?;
            let file = workspace.join("artifact");
            fs::write(&file, vec![1; 64 * 1024])?;
            expected += fs::metadata(file)?.blocks() * 512;
        }
        let roots = MANAGED_PATHS.map(|name| root.path().join(name));
        let bytes = super::measure(&roots, &(Mutex::new(false), Condvar::new()))?;
        assert!(bytes >= expected);
        assert!(bytes > 0);
        Ok(())
    }
    #[test]
    fn measurement_does_not_follow_links_or_double_count_hardlinks() -> Result<()> {
        let root = tempfile::tempdir()?;
        let external = tempfile::tempdir()?;
        fs::write(root.path().join("file"), vec![1; 8192])?;
        fs::write(external.path().join("external"), vec![1; 1024 * 1024])?;
        std::os::unix::fs::symlink(external.path(), root.path().join("link"))?;
        fs::hard_link(root.path().join("file"), root.path().join("duplicate"))?;
        let expected = [
            root.path().to_path_buf(),
            root.path().join("file"),
            root.path().join("link"),
        ]
        .iter()
        .map(|p| fs::symlink_metadata(p).unwrap().blocks() * 512)
        .sum::<u64>();
        assert_eq!(
            super::measure(
                &[root.path().to_path_buf()],
                &(Mutex::new(false), Condvar::new())
            )?,
            expected
        );
        Ok(())
    }
}
