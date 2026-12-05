//! Discover existing executables and report metadata-only connection progress.
//! A connection uses the account the CLI is already signed in to; the app does
//! not sign in itself.
use anyhow::{ensure, Result};
use app_core::providers::{
    CliCompatibility, CliMissing, Client, CompatibilityError, ConnectionFailure, ConnectionStage,
    Discovery, InheritanceItem, ModelCatalogDiagnostics, Provider,
};
use app_core::Store;
use serde::Serialize;
use std::collections::{BTreeMap, VecDeque};
use std::ffi::OsStr;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::{self, JoinHandle};

#[derive(Clone, Serialize)]
pub(super) struct Snapshot {
    pub provider: Provider,
    pub account: Option<String>,
    pub profile: Option<PathBuf>,
    pub label: Option<String>,
    pub stage: ConnectionStage,
    pub stages: Vec<ConnectionStage>,
    pub failed_stage: Option<ConnectionStage>,
    pub executable: Option<PathBuf>,
    pub cli_version: Option<String>,
    pub compatibility: Option<CliCompatibility>,
    #[serde(skip)]
    pub model_catalog: Option<ModelCatalogDiagnostics>,
    pub error: Option<String>,
    /// The kind of `error`, set and cleared with it.
    pub failure: Option<ConnectionFailure>,
    pub inheritance: Vec<InheritanceItem>,
}
impl Snapshot {
    fn pending(pending: &Pending) -> Self {
        Self {
            account: pending.account.clone(),
            profile: pending.profile.clone(),
            label: pending.label.clone(),
            executable: pending.executable.clone(),
            ..Self::new(pending.provider)
        }
    }
    fn new(provider: Provider) -> Self {
        Self {
            provider,
            account: None,
            profile: None,
            label: None,
            stage: ConnectionStage::FindingExecutable,
            stages: vec![ConnectionStage::FindingExecutable],
            failed_stage: None,
            executable: None,
            cli_version: None,
            compatibility: None,
            model_catalog: None,
            error: None,
            failure: None,
            inheritance: provider.inheritance(true),
        }
    }
}

pub(super) struct Pending {
    pub provider: Provider,
    pub account: Option<String>,
    pub profile: Option<PathBuf>,
    pub label: Option<String>,
    pub executable: Option<PathBuf>,
    pub workspace: PathBuf,
    pub max_percent: f64,
    pub limits: BTreeMap<String, f64>,
    pub policy_revision: String,
    pub preserve_policy: bool,
    pub rehearsal: Option<app_core::providers::Rehearsal>,
}
pub(super) struct Connected {
    pub pending: Pending,
    pub client: Client,
    pub discovery: Discovery,
}
struct QueuedConnection {
    pending: Pending,
    database: PathBuf,
}
/// Snapshots: each provider's latest check, so one provider's failure stays
/// while another provider connects. Checks still run one at a time.
#[derive(Default)]
pub(super) struct Connection {
    queued: VecDeque<QueuedConnection>,
    state: Arc<Mutex<BTreeMap<Provider, Snapshot>>>,
    // The provider of the running or most recently finished check.
    current: Option<Provider>,
    worker: Option<JoinHandle<()>>,
    result: Option<mpsc::Receiver<Result<Connected>>>,
    cancelled: Arc<AtomicBool>,
}
impl Connection {
    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<Provider, Snapshot>> {
        self.state
            .lock()
            .expect("Shared state must not be used after a panicking update")
    }
    pub fn connected_account(&mut self, account: &str) {
        let Some(provider) = self.current else { return };
        if let Some(snapshot) = self.lock().get_mut(&provider) {
            snapshot.account = Some(account.into());
        }
    }
    /// The running or most recently finished check.
    pub fn snapshot(&self) -> Option<Snapshot> {
        self.lock().get(&self.current?).cloned()
    }
    /// Each provider's latest check, in provider order.
    pub fn snapshots(&self) -> Vec<Snapshot> {
        self.lock().values().cloned().collect()
    }
    /// Completed connection progress must not advertise a removed registration.
    pub fn account_changed(&mut self, client: &Client, removed: bool) {
        let mut state = self.lock();
        // A new login's progress may still lack the discovered account ID.
        // Profiles (including the one default login) identify this progress.
        let Some(snapshot) = state
            .get_mut(&client.provider)
            .filter(|s| s.profile == client.profile)
        else {
            return;
        };
        if removed {
            state.remove(&client.provider);
        } else {
            snapshot.label = client.label.clone();
        }
    }
    pub fn busy(&self) -> bool {
        !self.queued.is_empty() || self.worker.is_some()
    }
    pub fn start(&mut self, pending: Pending, database: PathBuf) -> Result<()> {
        if self.worker.is_some() || !self.queued.is_empty() {
            if self.queued.iter().any(|queued| {
                queued.pending.provider == pending.provider
                    && queued.pending.account == pending.account
                    && queued.pending.profile == pending.profile
            }) {
                return Ok(());
            }
            // A queued check already replaces the provider's last result,
            // unless that provider's running check still owns the entry.
            if !(self.worker.is_some() && self.current == Some(pending.provider)) {
                self.lock()
                    .insert(pending.provider, Snapshot::pending(&pending));
            }
            self.queued
                .push_back(QueuedConnection { pending, database });
            return Ok(());
        }
        self.start_now(pending, database)
    }

    pub fn accepted_policy(&mut self, previous: &str, current: &str) {
        for queued in &mut self.queued {
            // Only accepting a preceding connection may advance a queued request's policy.
            if queued.pending.policy_revision == previous {
                queued.pending.policy_revision = current.to_owned();
            }
        }
    }

    pub fn start_next(&mut self) -> Result<()> {
        if self.worker.is_none() {
            if let Some(queued) = self.queued.pop_front() {
                self.start_now(queued.pending, queued.database)?;
            }
        }
        Ok(())
    }

    fn start_now(&mut self, pending: Pending, database: PathBuf) -> Result<()> {
        self.cancelled.store(false, Ordering::Release);
        let provider = pending.provider;
        self.current = Some(provider);
        self.lock().insert(provider, Snapshot::pending(&pending));
        crate::bridge::changed();
        let state = self.state.clone();
        let cancelled = self.cancelled.clone();
        let (sender, receiver) = mpsc::channel();
        self.result = Some(receiver);
        self.worker = Some(thread::spawn(move || {
            #[expect(
                clippy::disallowed_methods,
                reason = "The connection worker must return its failure to the host."
            )]
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let client = Client {
                    provider: pending.provider,
                    executable: find_executable(pending.provider, pending.executable.as_deref())?,
                    account: pending.account.clone(),
                    account_email: None,
                    profile: pending.profile.clone(),
                    label: pending.label.clone(),
                    cli_version: None,
                    compatibility: None,
                    rehearsal: pending.rehearsal.clone(),
                    connection_evidence: None,
                    connection_error: None,
                    connection_failure: None,
                    connection_checked_at_ns: 0,
                    model_catalog: None,
                };
                state
                    .lock()
                    .expect("Shared state must not be used after a panicking update")
                    .get_mut(&provider)
                    .expect("The connection snapshot exists until its worker is joined")
                    .executable = Some(client.executable.clone());
                ensure!(
                    !cancelled.load(Ordering::Acquire),
                    "Account connection cancelled"
                );
                let mut store = Store::open(&database)?;
                let mut progress = |stage| {
                    let mut guard = state
                        .lock()
                        .expect("Shared state must not be used after a panicking update");
                    let snapshot = guard
                        .get_mut(&provider)
                        .expect("The connection snapshot exists until its worker is joined");
                    snapshot.stage = stage;
                    snapshot.stages.push(stage);
                    drop(guard);
                    crate::bridge::changed();
                };
                let mut discovery =
                    client.discover_with_progress(&mut store, &pending.workspace, &mut progress);
                // A CLI that stalls once usually answers the next time; try
                // once more before showing the user a failure.
                if discovery
                    .as_ref()
                    .is_err_and(app_core::providers::connection_stalled)
                    && !cancelled.load(Ordering::Acquire)
                {
                    discovery = client.discover_with_progress(
                        &mut store,
                        &pending.workspace,
                        &mut progress,
                    );
                }
                ensure!(
                    !cancelled.load(Ordering::Acquire),
                    "Account connection cancelled"
                );
                discovery.map(|discovery| Connected {
                    pending,
                    client,
                    discovery,
                })
            }))
            .unwrap_or_else(|_| Err(anyhow::anyhow!("The connection check stopped. Try again.")));
            let _ = sender.send(result);
            crate::bridge::changed();
        }));
        Ok(())
    }
    pub fn take_finished(&mut self) -> Option<Result<Connected>> {
        let result = match self.result.as_ref()?.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return None,
            Err(mpsc::TryRecvError::Disconnected) => {
                Err(anyhow::anyhow!("The connection check stopped. Try again."))
            }
        };
        self.result = None;
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        Some(result)
    }
    pub fn finish(
        &mut self,
        result: &Result<()>,
        version: Option<String>,
        compatibility: Option<CliCompatibility>,
        model_catalog: Option<ModelCatalogDiagnostics>,
    ) {
        let cancelled = self.cancelled();
        let mut guard = self.lock();
        if let Some(snapshot) = self.current.and_then(|provider| guard.get_mut(&provider)) {
            snapshot.cli_version = version.or_else(|| {
                result
                    .as_ref()
                    .err()
                    .and_then(|e| e.downcast_ref::<CompatibilityError>())
                    .map(|e| e.version.clone())
            });
            snapshot.compatibility = if result.is_ok() && !cancelled {
                compatibility
            } else {
                None
            };
            snapshot.model_catalog = if cancelled {
                None
            } else {
                model_catalog.or_else(|| {
                    result
                        .as_ref()
                        .err()
                        .and_then(|e| e.downcast_ref::<CompatibilityError>())
                        .map(|e| e.model_catalog.clone())
                })
            };
            match result {
                // Cancellation owns the outcome even if the worker reports a
                // process/pipe error. Cleanup ownership is tracked separately.
                _ if cancelled => {
                    app_core::diagnostic!(
                        "connection",
                        "{:?} check cancelled at {:?}",
                        snapshot.provider,
                        snapshot.stage
                    );
                    snapshot.stage = ConnectionStage::Cancelled;
                    snapshot.failed_stage = None;
                    snapshot.error = None;
                    snapshot.failure = None;
                }
                Ok(()) => snapshot.stage = ConnectionStage::Connected,
                Err(error) => {
                    app_core::diagnostic!(
                        "connection",
                        "{:?} check failed at {:?}: {error:#}",
                        snapshot.provider,
                        snapshot.stage
                    );
                    snapshot.failed_stage = Some(snapshot.stage);
                    snapshot.stage = ConnectionStage::Failed;
                    snapshot.error = Some(format!("{error:#}"));
                    snapshot.failure = Some(ConnectionFailure::of(snapshot.provider, error));
                }
            }
            snapshot.stages.push(snapshot.stage);
        }
        drop(guard);
        crate::bridge::changed();
    }
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }
    /// Drop the provider's queued checks and stop its running one. A running
    /// check ends once its current CLI read returns, saves nothing and ends
    /// Cancelled; the next queued check then starts.
    pub fn cancel_provider(&mut self, provider: Provider) {
        let queued = self.queued.len();
        self.queued
            .retain(|queued| queued.pending.provider != provider);
        if self.worker.is_some() && self.current == Some(provider) {
            self.cancel();
        } else if self.queued.len() != queued {
            // The dropped request owned the provider's entry.
            if let Some(snapshot) = self.lock().get_mut(&provider) {
                snapshot.stage = ConnectionStage::Cancelled;
                snapshot.stages.push(ConnectionStage::Cancelled);
            }
            crate::bridge::changed();
        }
    }
    pub fn cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }
    pub fn stop(&mut self) -> Result<()> {
        self.queued.clear();
        self.cancel();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        self.result = None;
        Ok(())
    }
}
impl Drop for Connection {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

fn executable(path: &Path) -> bool {
    path.is_absolute()
        && fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}
/// The executable a connection check starts from. A path the user chose is
/// kept even when it is wrong, so the check says so. A saved launcher that
/// moved (a reinstall, a version manager) is found again by the ordinary
/// search, as on the first connect.
pub(super) fn launcher(chosen: Option<PathBuf>, saved: Option<PathBuf>) -> Option<PathBuf> {
    chosen.or_else(|| saved.filter(|path| executable(path)))
}
fn resolve(
    provider: Provider,
    explicit: Option<&Path>,
    path: Option<&OsStr>,
    home: Option<&Path>,
) -> Result<PathBuf> {
    if let Some(path) = explicit {
        ensure!(
            executable(path),
            CliMissing {
                provider,
                chosen: Some(path.to_path_buf()),
            }
        );
        // Keep launcher symlinks: Node and native distributions may resolve
        // companion resources relative to the launcher or its installation.
        return Ok(path.to_path_buf());
    }
    let name = provider.properties().executable;
    let mut candidates: Vec<PathBuf> = path
        .map(std::env::split_paths)
        .into_iter()
        .flatten()
        .filter(|p| p.is_absolute())
        .map(|p| p.join(name))
        .collect();
    if let Some(home) = home {
        for directory in [".local/bin", ".npm-global/bin", ".volta/bin", ".bun/bin"] {
            candidates.push(home.join(directory).join(name));
        }
        // GUI launches may omit version-manager bins from PATH. Inspect only
        // the known immediate installation directory, never scan the home tree.
        if let Ok(entries) = fs::read_dir(home.join(".nvm/versions/node")) {
            let mut versions: Vec<_> = entries
                .flatten()
                .map(|e| e.path().join("bin").join(name))
                .collect();
            versions.sort();
            candidates.extend(versions.into_iter().rev());
        }
    }
    for directory in ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"] {
        candidates.push(Path::new(directory).join(name));
    }
    candidates
        .into_iter()
        .find(|p| executable(p))
        .ok_or_else(|| {
            CliMissing {
                provider,
                chosen: None,
            }
            .into()
        })
}
pub(super) fn find_executable(provider: Provider, explicit: Option<&Path>) -> Result<PathBuf> {
    // Tests never search this machine, so a check whose fixture CLI is gone
    // finds it missing whether or not the developer has that CLI installed.
    if cfg!(test) && explicit.is_none() {
        return Err(CliMissing {
            provider,
            chosen: None,
        }
        .into());
    }
    resolve(
        provider,
        explicit,
        Some(app_core::providers::user_path()),
        std::env::var_os("HOME").as_deref().map(Path::new),
    )
}

/// One-time removal of retired installer data. Saved executables (including
/// symlink targets) retain their complete distribution and companion binaries.
pub(super) fn retire_legacy_data(directory: &Path, clients: &[Client]) -> Result<()> {
    let root = directory.join("cli");
    if !root.try_exists()? {
        return Ok(());
    }
    // A relocated cache may still contain an active installation. Do not
    // traverse or delete an external location merely to retire local data.
    if fs::symlink_metadata(&root)?.file_type().is_symlink() {
        return Ok(());
    }
    let retained: Vec<_> = clients
        .iter()
        .flat_map(|client| {
            [
                Some(client.executable.clone()),
                client.executable.canonicalize().ok(),
            ]
            .into_iter()
            .flatten()
        })
        .collect();
    for entry in fs::read_dir(&root)? {
        let entry = entry?;
        let path = entry.path();
        if !entry.file_type()?.is_dir() || retained.iter().any(|p| p.starts_with(&path)) {
            continue;
        }
        let name = entry.file_name();
        let known = name.to_str().is_some_and(|name| {
            ["codex-", "claude-", "antigravity-", ".download-"]
                .iter()
                .any(|prefix| name.starts_with(prefix))
        });
        let marker = path.join(".app-cli-owned");
        if known
            && fs::symlink_metadata(&marker)
                .is_ok_and(|m| m.is_file() && m.len() == b"App CLI installation v1\n".len() as u64)
            && fs::read(&marker).is_ok_and(|bytes| bytes == b"App CLI installation v1\n")
        {
            fs::remove_dir_all(path)?;
        }
    }
    let login = root.join("login");
    if fs::symlink_metadata(&login).is_ok_and(|m| m.is_dir())
        && !retained.iter().any(|p| p.starts_with(&login))
    {
        fs::remove_dir_all(login)?;
    }
    let releases = root.join("releases.json");
    if releases.try_exists()? {
        fs::remove_file(releases)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cancellation_wins_over_worker_success_or_error() {
        for result in [Ok(()), Err(anyhow::anyhow!("provider event stream closed"))] {
            let mut connection = Connection::default();
            connection.current = Some(Provider::Codex);
            connection
                .lock()
                .insert(Provider::Codex, Snapshot::new(Provider::Codex));
            connection.cancel();
            connection.finish(&result, None, None, None);
            let snapshot = connection.snapshot().unwrap();
            assert_eq!(snapshot.stage, ConnectionStage::Cancelled);
            assert!(snapshot.failed_stage.is_none());
            assert!(snapshot.error.is_none());
        }
    }

    #[test]
    fn a_moved_saved_launcher_falls_back_to_the_search() -> Result<()> {
        let root = tempfile::tempdir()?;
        let present = root.path().canonicalize()?.join("claude");
        fs::write(&present, "#!/bin/sh\nexit 0\n")?;
        fs::set_permissions(&present, fs::Permissions::from_mode(0o700))?;
        let gone = present.with_file_name("gone");
        assert_eq!(launcher(None, Some(present.clone())), Some(present.clone()));
        assert_eq!(launcher(None, Some(gone.clone())), None);
        // A path the user chose is never replaced.
        assert_eq!(launcher(Some(gone.clone()), Some(present)), Some(gone));
        Ok(())
    }

    #[test]
    fn explicit_path_path_and_known_locations_are_ordered_and_never_install() -> Result<()> {
        let root = tempfile::tempdir()?;
        let home = root.path().canonicalize()?;
        let bin = home.join("bin");
        let known = home.join(".local/bin");
        fs::create_dir(&bin)?;
        fs::create_dir_all(&known)?;
        for (provider, name) in [(Provider::Codex, "codex"), (Provider::Claude, "claude")] {
            for directory in [&bin, &known] {
                fs::write(directory.join(name), "#!/bin/sh\nexit 0\n")?;
                fs::set_permissions(directory.join(name), fs::Permissions::from_mode(0o700))?;
            }
            assert_eq!(
                super::resolve(provider, None, Some(bin.as_os_str()), Some(&home))?,
                bin.join(name)
            );
            assert_eq!(
                super::resolve(
                    provider,
                    Some(&known.join(name)),
                    Some(bin.as_os_str()),
                    Some(&home)
                )?,
                known.join(name)
            );
            assert_eq!(
                super::resolve(provider, None, None, Some(&home))?,
                known.join(name)
            );
            assert!(super::resolve(
                provider,
                Some(&home.join("missing")),
                Some(bin.as_os_str()),
                Some(&home)
            )
            .is_err());
            fs::set_permissions(known.join(name), fs::Permissions::from_mode(0o600))?;
            assert!(super::resolve(provider, Some(&known.join(name)), None, Some(&home)).is_err());
            assert!(super::resolve(provider, Some(Path::new(name)), None, Some(&home)).is_err());
        }
        Ok(())
    }
    #[test]
    fn retiring_installer_data_preserves_active_distribution_and_external_paths() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let directory = temp.path().canonicalize()?;
        let root = directory.join("cli");
        for name in ["codex-active", "codex-unused", "unrelated", "login"] {
            let path = root.join(name);
            fs::create_dir_all(&path)?;
            fs::write(path.join(".app-cli-owned"), b"App CLI installation v1\n")?;
            fs::write(path.join("codex"), "binary")?;
        }
        let alias = directory.join("codex");
        std::os::unix::fs::symlink(root.join("codex-active/codex"), &alias)?;
        fs::write(root.join("releases.json"), "[]")?;
        super::retire_legacy_data(&directory, &[Client::new(Provider::Codex, alias.clone())])?;
        assert!(alias.is_file());
        assert!(root.join("codex-active/codex").is_file());
        assert!(root.join("unrelated/codex").is_file());
        assert!(!root.join("codex-unused").exists());
        assert!(!root.join("releases.json").exists());
        assert!(!root.join("login").exists());
        Ok(())
    }
}
