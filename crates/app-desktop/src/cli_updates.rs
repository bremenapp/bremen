//! Metadata checks and explicitly confirmed CLI self-updates. Home only reads
//! snapshots; the app schedules one check at launch and once per day.
use anyhow::{ensure, Context, Result};
use app_core::providers::{Client, Provider};
use app_core::supervisor;
use app_core::Store;
use serde::Serialize;
use std::fs;
use std::io::Read;
use std::os::unix::fs::MetadataExt;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex, PoisonError};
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

#[derive(Clone, Debug, PartialEq, Eq)]
struct Fingerprint {
    resolved: PathBuf,
    device: u64,
    inode: u64,
    size: u64,
    modified: i64,
    nanos: i64,
}
impl Fingerprint {
    fn read(path: &Path) -> Result<Self> {
        let resolved = path.canonicalize()?;
        let m = fs::metadata(path)?;
        Ok(Self {
            resolved,
            device: m.dev(),
            inode: m.ino(),
            size: m.len(),
            modified: m.mtime(),
            nanos: m.mtime_nsec(),
        })
    }
}
#[derive(Clone, Serialize)]
pub(super) struct Plan {
    pub confirmation: String,
    pub recovery: Recovery,
    pub blocked_reason: Option<String>,
    #[serde(skip)]
    fingerprint: Option<Fingerprint>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum UpdateStage {
    Updating,
    Reconnecting,
    Connected,
    Failed,
    Cancelled,
}
#[derive(Clone, Serialize)]
pub(super) struct Progress {
    pub recovery: Recovery,
    pub stage: UpdateStage,
    pub output: String,
    pub output_truncated: bool,
    pub exit_code: Option<i32>,
    pub termination_signal: Option<i32>,
    pub error: Option<String>,
}
#[derive(Default)]
pub(super) struct Update {
    plan: Option<Plan>,
    state: Arc<Mutex<Option<Progress>>>,
    worker: Option<JoinHandle<()>>,
    result: Option<mpsc::Receiver<Result<()>>>,
    cancelled: Arc<AtomicBool>,
    cleanup_pending: Arc<Mutex<Option<Child>>>,
}
impl Update {
    pub fn snapshot(&self) -> Option<Progress> {
        self.state
            .lock()
            .expect("Shared state must not be used after a panicking update")
            .clone()
    }
    #[expect(
        clippy::disallowed_methods,
        reason = "A pending owned CLI child must keep new work blocked until shutdown retries cleanup."
    )]
    pub fn busy(&self) -> bool {
        self.worker.is_some()
            || self
                .cleanup_pending
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .is_some()
            // A damaged display snapshot must not prevent Stop and Quit.
            || self.state.lock().map_or(true, |state| {
                state.as_ref().is_some_and(|s| s.stage == UpdateStage::Reconnecting)
            })
    }
    pub fn blocks(&self, provider: Provider) -> bool {
        self.busy()
            && self
                .plan
                .as_ref()
                .is_none_or(|p| p.recovery.provider == provider)
    }
    pub fn prepare(&mut self, recovery: Recovery, blocked_reason: Option<String>) -> Result<Plan> {
        ensure!(!self.busy(), "Wait for the current CLI update to finish.");
        let fingerprint = recovery
            .executable
            .as_ref()
            .and_then(|path| Fingerprint::read(path).ok());
        let blocked_reason = blocked_reason.or_else(|| {
            fingerprint
                .is_none()
                .then(|| "Install the CLI, then reconnect.".into())
        });
        let plan = Plan {
            confirmation: format!(
                "{}-{}",
                std::process::id(),
                SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos()
            ),
            recovery,
            blocked_reason,
            fingerprint,
        };
        self.plan = Some(plan.clone());
        Ok(plan)
    }
    pub fn confirmed(&self, confirmation: &str) -> Result<Recovery> {
        let plan = self
            .plan
            .as_ref()
            .context("Review the update command first.")?;
        ensure!(
            plan.confirmation == confirmation,
            "The update confirmation changed. Review it again."
        );
        ensure!(
            plan.blocked_reason.is_none(),
            "The CLI update is unavailable. Review it again."
        );
        let path = plan
            .recovery
            .executable
            .as_ref()
            .context("Install the CLI, then reconnect.")?;
        crate::connections::find_executable(plan.recovery.provider, Some(path))?;
        ensure!(
            Some(Fingerprint::read(path)?) == plan.fingerprint,
            "The CLI changed after confirmation. Review the command again."
        );
        Ok(plan.recovery.clone())
    }
    pub fn start(&mut self, confirmation: &str, workspace: PathBuf) -> Result<()> {
        ensure!(!self.busy(), "Wait for the current CLI update to finish.");
        let recovery = self.confirmed(confirmation)?;
        let client = Client::new(
            recovery.provider,
            recovery
                .executable
                .clone()
                .context("The confirmed CLI executable is missing")?,
        );
        let spec = client.update_command()?;
        self.plan = None;
        self.cancelled.store(false, Ordering::Release);
        *self
            .state
            .lock()
            .expect("Shared state must not be used after a panicking update") = Some(Progress {
            recovery,
            stage: UpdateStage::Updating,
            output: String::new(),
            output_truncated: false,
            exit_code: None,
            termination_signal: None,
            error: None,
        });
        let state = self.state.clone();
        let cancelled = self.cancelled.clone();
        let cleanup = self.cleanup_pending.clone();
        let (sender, receiver) = mpsc::channel();
        self.result = Some(receiver);
        self.worker = Some(thread::spawn(move || {
            let result = run_update(spec, &workspace, &state, &cancelled, &cleanup);
            let _ = sender.send(result);
            crate::bridge::changed();
        }));
        crate::bridge::changed();
        Ok(())
    }
    pub fn take_finished(&mut self) -> Option<Result<Recovery>> {
        let result = match self.result.as_ref()?.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return None,
            Err(mpsc::TryRecvError::Disconnected) => {
                Err(anyhow::anyhow!("The CLI update stopped unexpectedly."))
            }
        };
        self.result = None;
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        let mut guard = self
            .state
            .lock()
            .expect("Shared state must not be used after a panicking update");
        let state = guard.as_mut()?;
        if self.cancelled.load(Ordering::Acquire) {
            state.stage = UpdateStage::Cancelled;
            state.error = Some("The CLI update was cancelled.".into());
            return Some(Err(anyhow::anyhow!("The CLI update was cancelled.")));
        }
        match result {
            Ok(()) => {
                state.stage = UpdateStage::Reconnecting;
                Some(Ok(state.recovery.clone()))
            }
            Err(error) => {
                state.error = Some(error.to_string());
                #[expect(
                    clippy::disallowed_methods,
                    reason = "Retained child ownership prevents reconnecting before cleanup succeeds."
                )]
                if self
                    .cleanup_pending
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .is_some()
                {
                    state.stage = UpdateStage::Failed;
                    Some(Err(error))
                } else {
                    // A failed updater may still have changed the installation.
                    state.stage = UpdateStage::Reconnecting;
                    Some(Ok(state.recovery.clone()))
                }
            }
        }
    }
    pub fn connected_account(&mut self, account: &str) {
        if let Some(state) = self
            .state
            .lock()
            .expect("Shared state must not be used after a panicking update")
            .as_mut()
            .filter(|s| s.stage == UpdateStage::Reconnecting)
        {
            state.recovery.account = Some(account.into());
        }
    }
    pub fn reconnected(&mut self, result: &Result<()>) {
        let mut guard = self
            .state
            .lock()
            .expect("Shared state must not be used after a panicking update");
        if let Some(state) = guard
            .as_mut()
            .filter(|s| s.stage == UpdateStage::Reconnecting)
        {
            if self.cancelled.load(Ordering::Acquire) {
                state.stage = UpdateStage::Cancelled;
                state.error = None;
                return;
            }
            state.stage = if result.is_ok() && state.error.is_none() {
                UpdateStage::Connected
            } else {
                UpdateStage::Failed
            };
            if let Err(error) = result {
                state.error = Some(match state.error.take() {
                    Some(update) => format!("{update} {error}"),
                    None => error.to_string(),
                });
            }
        }
    }
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }
    pub fn stop(&mut self) -> Result<()> {
        self.cancel();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        self.result = None;
        #[expect(
            clippy::disallowed_methods,
            reason = "Shutdown must retain access to the owned CLI child after a panic."
        )]
        let mut pending = self
            .cleanup_pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(child) = pending.as_mut() {
            supervisor::stop_utility_child(child)?;
            *pending = None;
        }
        Ok(())
    }
}
impl Drop for Update {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

const OUTPUT_LIMIT: usize = 64 * 1024;
fn read_output(mut pipe: impl Read, state: Arc<Mutex<Option<Progress>>>) {
    let mut buffer = [0; 4096];
    let mut notice = Instant::now();
    while let Ok(count) = pipe.read(&mut buffer) {
        if count == 0 {
            break;
        }
        {
            let Ok(mut guard) = state.lock() else {
                break;
            };
            let Some(progress) = guard.as_mut() else {
                break;
            };
            progress
                .output
                .push_str(&String::from_utf8_lossy(&buffer[..count]));
            if progress.output.len() > OUTPUT_LIMIT {
                let mut cut = progress.output.len() - OUTPUT_LIMIT;
                while !progress.output.is_char_boundary(cut) {
                    cut += 1;
                }
                progress.output.drain(..cut);
                progress.output_truncated = true;
            }
        }
        if notice.elapsed() >= Duration::from_millis(100) {
            crate::bridge::changed();
            notice = Instant::now();
        }
    }
    crate::bridge::changed();
}
fn run_update(
    spec: app_core::supervisor::ProcessCommand,
    workspace: &Path,
    state: &Arc<Mutex<Option<Progress>>>,
    cancelled: &AtomicBool,
    cleanup: &Arc<Mutex<Option<Child>>>,
) -> Result<()> {
    let mut command = Command::new(&spec.program);
    command
        .args(&spec.args)
        .envs(spec.env)
        .current_dir(workspace)
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for name in spec.env_remove {
        command.env_remove(name);
    }
    let mut child = command.spawn().context("Could not start the CLI update.")?;
    let stdout = child
        .stdout
        .take()
        .expect("The child was spawned with piped stdout");
    let stderr = child
        .stderr
        .take()
        .expect("The child was spawned with piped stderr");
    let out_state = state.clone();
    let err_state = state.clone();
    let out = thread::spawn(move || read_output(stdout, out_state));
    let err = thread::spawn(move || read_output(stderr, err_state));
    let result = (|| -> Result<()> {
        loop {
            if cancelled.load(Ordering::Acquire) {
                break Err(anyhow::anyhow!("The CLI update was cancelled."));
            }
            match supervisor::peek_exit(&child) {
                Ok(Some(status)) => {
                    let code = status.code();
                    let signal = status.signal();
                    let mut guard = state.lock().map_err(|_| {
                        anyhow::anyhow!("CLI update progress is unavailable after a failed update")
                    })?;
                    let progress = guard.as_mut().context("CLI update progress is missing")?;
                    progress.exit_code = code;
                    progress.termination_signal = signal;
                    break if code == Some(0) {
                        Ok(())
                    } else {
                        Err(anyhow::anyhow!(
                            "The CLI update failed. Use the official installation instructions."
                        ))
                    };
                }
                Ok(None) => thread::sleep(Duration::from_millis(50)),
                Err(error) => break Err(error),
            }
        }
    })();
    #[expect(
        clippy::disallowed_methods,
        reason = "Retain the unreaped child for a later explicit shutdown retry."
    )]
    if let Err(error) = supervisor::stop_utility_child(&mut child) {
        *cleanup.lock().unwrap_or_else(PoisonError::into_inner) = Some(child);
        return Err(error);
    }
    let _ = out.join();
    let _ = err.join();
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn poisoned_progress_still_allows_stop_and_quit() -> Result<()> {
        let mut update = Update::default();
        let state = update.state.clone();
        assert!(thread::spawn(move || {
            let _guard = state.lock().unwrap();
            panic!("progress update failed");
        })
        .join()
        .is_err());
        assert!(update.busy());
        update.stop()?;
        Ok(())
    }

    #[test]
    fn poisoned_progress_does_not_skip_update_process_cleanup() -> Result<()> {
        // Keep cleanup available even when the assertion fails against a regression.
        struct ProcessGroup(PathBuf);
        impl Drop for ProcessGroup {
            fn drop(&mut self) {
                if let Ok(pid) = fs::read_to_string(&self.0) {
                    let _ = Command::new("/bin/kill")
                        .args(["-KILL", "--", &format!("-{}", pid.trim())])
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .status();
                }
            }
        }
        let root = tempfile::tempdir()?;
        let group = ProcessGroup(root.path().join("leader"));
        let descendant = root.path().join("descendant");
        let mut spec = supervisor::ProcessCommand::new("/usr/bin/python3".into());
        spec.args = vec![
            "-c".into(),
            "import os,subprocess,sys; from pathlib import Path; Path(sys.argv[1]).write_text(str(os.getpid())); p=subprocess.Popen(['/bin/sleep','60']); Path(sys.argv[2]).write_text(str(p.pid))".into(),
            group.0.clone().into(),
            descendant.clone().into(),
        ];
        let mut update = Update::default();
        let state = update.state.clone();
        assert!(thread::spawn(move || {
            let _guard = state.lock().unwrap();
            panic!("progress update failed");
        })
        .join()
        .is_err());
        let result = run_update(
            spec,
            root.path(),
            &update.state,
            &update.cancelled,
            &update.cleanup_pending,
        );
        assert!(result.unwrap_err().to_string().contains("progress"));
        assert!(update.cleanup_pending.lock().unwrap().is_none());
        let pid = fs::read_to_string(descendant)?;
        let output = Command::new("/bin/ps")
            .args(["-p", pid.trim(), "-o", "stat="])
            .output()?;
        let status = String::from_utf8_lossy(&output.stdout);
        assert!(status.trim().is_empty() || status.trim().starts_with('Z'));
        update.stop()?;
        Ok(())
    }
}
