//! Metadata checks for saved CLI connections. Home only reads
//! snapshots; the app schedules one check at launch and once per day.
use app_core::providers::{Client, Provider};
use app_core::Store;
use serde::Serialize;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub(super) const DAY: Duration = Duration::from_secs(24 * 60 * 60);

#[derive(Clone, Debug, Serialize)]
pub(super) struct Recovery {
    pub provider: Provider,
    pub account: Option<String>,
    pub profile: Option<PathBuf>,
    pub executable: Option<PathBuf>,
    pub command: String,
    pub installation_url: &'static str,
    pub manual_install_command: &'static str,
}
impl Recovery {
    pub fn new(
        provider: Provider,
        account: Option<String>,
        profile: Option<PathBuf>,
        executable: Option<PathBuf>,
    ) -> Self {
        let properties = provider.properties();
        Self {
            provider,
            account,
            profile,
            executable,
            command: provider.update_command_text(),
            installation_url: properties.installation_url,
            manual_install_command: properties.manual_install_command,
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

#[derive(Debug)]
pub(super) struct Failure {
    pub error: anyhow::Error,
    pub recovery: Recovery,
}
impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(&self.error, f)
    }
}
impl std::error::Error for Failure {}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum HealthStatus {
    Tested,
    UpdateAvailable,
    RequiredCheckFailed,
    UnverifiedVersion,
    Missing,
    VersionUnavailable,
}

#[derive(Clone, Serialize)]
pub(super) struct Health {
    pub recovery: Recovery,
    pub cli_version: Option<String>,
    pub tested_versions: Vec<String>,
    pub status: HealthStatus,
    pub required_error: Option<String>,
    pub checked_at: u64,
    #[serde(skip)]
    pub connection: Option<app_core::providers::Client>,
    #[serde(skip)]
    pub catalog: Vec<app_core::ModelCapabilities>,
}
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}
fn release(version: &str) -> Option<(u64, u64, u64)> {
    // Pre-releases and unknown formats are unverified, never guessed as old.
    let parts: Vec<_> = version.split('.').collect();
    if parts.len() != 3 {
        return None;
    }
    Some((
        parts[0].parse().ok()?,
        parts[1].parse().ok()?,
        parts[2].parse().ok()?,
    ))
}
impl Health {
    pub fn new(
        recovery: Recovery,
        version: Option<String>,
        required_error: Option<String>,
    ) -> Self {
        let tested_versions: Vec<String> = recovery
            .provider
            .tested_versions()
            .iter()
            .map(|v| (*v).into())
            .collect();
        let status = if recovery.executable.as_ref().is_none_or(|p| !p.is_file()) {
            HealthStatus::Missing
        } else if required_error.is_some() {
            HealthStatus::RequiredCheckFailed
        } else if let Some(version) = &version {
            if release(version).is_some_and(|current| {
                tested_versions
                    .iter()
                    .filter_map(|v| release(v))
                    .any(|v| current < v)
            }) {
                HealthStatus::UpdateAvailable
            } else if tested_versions.contains(version) {
                HealthStatus::Tested
            } else {
                HealthStatus::UnverifiedVersion
            }
        } else {
            HealthStatus::VersionUnavailable
        };
        Self {
            recovery,
            cli_version: version,
            tested_versions,
            status,
            required_error,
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
    pub rows: Vec<Health>,
    last_started: Option<Instant>,
    result: Option<mpsc::Receiver<Vec<Health>>>,
    worker: Option<JoinHandle<()>>,
    cancelled: Arc<AtomicBool>,
}
impl Checks {
    #[cfg(test)]
    pub fn worker_lifetime(&self) -> std::sync::Weak<AtomicBool> {
        Arc::downgrade(&self.cancelled)
    }

    #[cfg(test)]
    pub fn expire(&mut self) {
        self.last_started = Some(Instant::now() - DAY);
    }
    pub fn busy(&self) -> bool {
        self.worker.is_some()
    }
    pub fn record(&mut self, row: Health) {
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
        clients: Vec<(Client, bool)>,
        directory: PathBuf,
        policy: Option<app_core::MetadataPolicy>,
    ) {
        self.finish();
        if self.busy() || self.last_started.is_some_and(|last| last.elapsed() < DAY) {
            return;
        }
        self.last_started = Some(Instant::now());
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
                for (client, credits) in clients {
                    if cancelled.load(Ordering::Acquire) {
                        break;
                    }
                    let recovery = Recovery::client(&client);
                    let version = versions
                        .entry(client.executable.clone())
                        .or_insert_with(|| client.installed_version(&workspace).ok())
                        .clone();
                    if cancelled.load(Ordering::Acquire) {
                        break;
                    }
                    let mut connection = None;
                    let mut catalog = Vec::new();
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
                        match client.discover_with_credits(&mut store, &workspace, credits) {
                            Ok(discovery) => {
                                let mut updated = client.clone();
                                match updated.accept_discovery(&discovery) {
                                    Ok(()) => {
                                        catalog = discovery.capabilities();
                                        connection = Some(updated);
                                        None
                                    }
                                    Err(error) => Some(error.to_string()),
                                }
                            }
                            Err(error) => {
                                let reason = error.to_string();
                                let mut updated = client.clone();
                                if updated.reject_connection(reason.clone()).is_ok() {
                                    connection = Some(updated);
                                }
                                Some(reason)
                            }
                        }
                    } else {
                        None
                    };
                    let mut row = Health::new(recovery, version, required_error);
                    row.checked_at = checked_at;
                    row.connection = connection;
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
