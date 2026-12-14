//! Metadata checks for saved CLI connections. Home only reads
//! snapshots; the app schedules one check at launch.
use app_core::providers::{Client, Provider};
use app_core::Store;
use std::fs;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::thread::{self, JoinHandle};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Debug)]
pub(super) struct Recovery {
    pub provider: Provider,
    pub account: Option<String>,
    pub profile: Option<PathBuf>,
    pub executable: Option<PathBuf>,
}
impl Recovery {
    pub fn new(
        provider: Provider,
        account: Option<String>,
        profile: Option<PathBuf>,
        executable: Option<PathBuf>,
    ) -> Self {
        Self {
            provider,
            account,
            profile,
            executable,
        }
    }
    pub fn client(client: &Client) -> Self {
        Self::new(
            client.provider,
            client.account.clone(),
            client.profile.clone(),
            Some(client.executable.clone()),
        )
    }
}

// Retained only for connection evidence, retry eligibility and result ordering.
// No update-availability classification or installation guidance is published.
#[derive(Clone, Debug)]
pub(super) struct Observation {
    pub recovery: Recovery,
    pub required_error: Option<String>,
    pub copy_failed: bool,
    pub checked_at: u64,
    pub connection: Option<Client>,
    pub catalog: Vec<app_core::ModelCapabilities>,
}
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}
impl Observation {
    pub fn new(recovery: Recovery, required_error: Option<String>) -> Self {
        Self {
            recovery,
            required_error,
            copy_failed: false,
            checked_at: now(),
            connection: None,
            catalog: Vec::new(),
        }
    }
    fn same_target(&self, other: &Recovery) -> bool {
        self.recovery.provider == other.provider
            && self.recovery.account == other.account
            && self.recovery.profile == other.profile
            && self.recovery.executable == other.executable
    }
}

#[derive(Default)]
pub(super) struct Checks {
    pub rows: Vec<Observation>,
    started: bool,
    checking: std::collections::BTreeSet<Provider>,
    result: Option<mpsc::Receiver<Vec<Observation>>>,
    worker: Option<JoinHandle<()>>,
    cancelled: Arc<AtomicBool>,
}
impl Checks {
    #[cfg(test)]
    pub fn worker_lifetime(&self) -> std::sync::Weak<AtomicBool> {
        Arc::downgrade(&self.cancelled)
    }

    /// Allow another check, after a CLI copy changed.
    pub fn reset_started(&mut self) {
        self.started = false;
    }
    pub fn busy_for(&self, provider: Provider) -> bool {
        self.busy() && self.checking.contains(&provider)
    }
    pub fn busy(&self) -> bool {
        self.worker.is_some()
    }
    pub fn record(&mut self, row: Observation) {
        if let Some(old) = self
            .rows
            .iter_mut()
            .find(|old| old.same_target(&row.recovery))
        {
            if row.checked_at >= old.checked_at {
                *old = row;
            }
        } else {
            self.rows.push(row);
        }
    }
    pub fn finish(&mut self) {
        let Some(receiver) = &self.result else {
            return;
        };
        let rows = match receiver.try_recv() {
            Ok(rows) => rows,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => vec![],
        };
        self.result = None;
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        for row in rows {
            self.record(row);
        }
    }
    pub fn start(
        &mut self,
        clients: Vec<Client>,
        directory: PathBuf,
        policy: Option<app_core::MetadataPolicy>,
    ) {
        self.finish();
        if self.busy() || self.started {
            return;
        }
        self.started = true;
        self.checking = clients.iter().map(|client| client.provider).collect();
        self.cancelled = Arc::new(AtomicBool::new(false));
        let cancelled = self.cancelled.clone();
        let checked_at = now();
        let previous = self.rows.clone();
        let (sender, receiver) = mpsc::channel();
        self.result = Some(receiver);
        self.worker = Some(thread::spawn(move || {
            let workspace = directory.join("discovery");
            let mut rows = vec![];
            let mut versions = std::collections::BTreeMap::new();
            if fs::create_dir_all(&workspace).is_ok() {
                for client in clients {
                    if cancelled.load(Ordering::Acquire) {
                        break;
                    }
                    let recovery = Recovery::client(&client);
                    // A launcher that moved since the last session is found
                    // again, as Reconnect does; the check then saves its path.
                    // One found nowhere is a missing CLI, not a broken one.
                    let mut client = client;
                    let found =
                        match crate::connections::launcher(None, Some(client.executable.clone())) {
                            Some(_) => Ok(()),
                            None => crate::connections::find_executable(client.provider, None)
                                .map(|found| client.executable = found),
                        };
                    let version = found.map_err(Rc::new).and_then(|()| {
                        versions
                            .entry(client.executable.clone())
                            .or_insert_with(|| {
                                client.installed_version(&workspace).map_err(Rc::new)
                            })
                            .clone()
                    });
                    // A CLI that does not run is a failed check, not a skipped one,
                    // so Settings says so before a task finds out.
                    let version = match version {
                        Ok(version) => Some(version),
                        Err(error) => {
                            let mut updated = client.clone();
                            let connection =
                                updated.reject_connection(&error).is_ok().then_some(updated);
                            let mut row = Observation::new(recovery, Some(error.to_string()));
                            row.copy_failed = true;
                            row.checked_at = checked_at;
                            row.connection = connection;
                            rows.push(row);
                            continue;
                        }
                    };
                    if cancelled.load(Ordering::Acquire) {
                        break;
                    }
                    let mut connection = None;
                    let mut catalog = Vec::new();
                    let mut copy_failed = false;
                    let required_error = if version.is_some()
                        && (version != client.cli_version
                            || client.compatibility.is_none()
                            || !client.has_current_evidence()
                            || previous.iter().any(|row| {
                                row.same_target(&recovery) && row.required_error.is_some()
                            })) {
                        let mut store = match Store::open(&directory.join("tasks.sqlite")) {
                            Ok(store) => store,
                            Err(error) => {
                                // No connection check ran. Keep the previous
                                // observation rather than publishing new evidence.
                                app_core::diagnostic!(
                                    "connection",
                                    "Could not open local data for the CLI check: {error:#}"
                                );
                                continue;
                            }
                        };
                        if let Some(policy) = &policy {
                            store.set_metadata_policy(policy.clone());
                        }
                        // One more try for a CLI that stalled, as a user check does.
                        let discovery = match client.discover(&mut store, &workspace) {
                            Err(error)
                                if app_core::providers::connection_stalled(&error)
                                    && !cancelled.load(Ordering::Acquire) =>
                            {
                                client.discover(&mut store, &workspace)
                            }
                            result => result,
                        };
                        let mut updated = client.clone();
                        // Another account answering fails the check like
                        // any other refusal, so Settings shows it.
                        match discovery.and_then(|discovery| {
                            updated.accept_discovery(&discovery)?;
                            Ok(discovery)
                        }) {
                            Ok(discovery) => {
                                catalog = discovery.capabilities();
                                connection = Some(updated);
                                None
                            }
                            Err(error) => {
                                copy_failed = error
                                    .downcast_ref::<app_core::providers::CompatibilityError>()
                                    .is_some_and(|e| e.version_gap() == Some(true));
                                let mut rejected = client.clone();
                                if rejected.reject_connection(&error).is_ok() {
                                    connection = Some(rejected);
                                }
                                Some(error.to_string())
                            }
                        }
                    } else {
                        None
                    };
                    let mut row = Observation::new(recovery, required_error);
                    row.checked_at = checked_at;
                    row.connection = connection;
                    row.copy_failed = copy_failed;
                    row.catalog = catalog;
                    rows.push(row);
                }
            }
            let _ = sender.send(rows);
            crate::bridge::changed();
        }));
    }
    pub fn stop(&mut self) {
        // The host revokes metadata settings writes before stopping checks.
        // Discard late results and prevent another account check; an in-flight
        // CLI read must not hold shutdown until its timeout.
        self.cancelled.store(true, Ordering::Release);
        self.worker.take();
        self.result = None;
    }
}
impl Drop for Checks {
    fn drop(&mut self) {
        self.stop();
    }
}
