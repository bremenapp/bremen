//! Discover existing executables and report metadata-only connection progress.
use anyhow::{ensure, Context, Result};
use serde::Serialize;
use sitta_core::providers::{
    CliCompatibility, Client, CompatibilityError, ConnectionStage, Discovery, InheritanceItem,
    ModelCatalogDiagnostics, Provider,
};
use sitta_core::supervisor;
use sitta_core::Store;
use std::collections::{BTreeMap, VecDeque};
use std::ffi::OsStr;
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// Discovery succeeded, but accepting the connection failed. Keep its display
/// evidence alongside the original error without changing the rejection.
#[derive(Debug)]
pub(crate) struct CatalogFailure {
    pub error: anyhow::Error,
    pub model_catalog: ModelCatalogDiagnostics,
}
impl std::fmt::Display for CatalogFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(&self.error, f)
    }
}
impl std::error::Error for CatalogFailure {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(self.error.as_ref())
    }
}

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
    pub model_catalog: Option<ModelCatalogDiagnostics>,
    pub error: Option<String>,
    pub inheritance: Vec<InheritanceItem>,
    pub cli_recovery: Option<crate::cli_updates::Recovery>,
}
impl Snapshot {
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
            inheritance: provider.inheritance(),
            cli_recovery: None,
        }
    }
}

pub(super) struct Pending {
    pub provider: Provider,
    pub account: Option<String>,
    pub profile: Option<PathBuf>,
    pub label: Option<String>,
    pub login: bool,
    pub executable: Option<PathBuf>,
    pub workspace: PathBuf,
    pub max_percent: f64,
    pub limits: BTreeMap<String, f64>,
    pub policy_revision: String,
    pub preserve_policy: bool,
    pub rehearsal: Option<sitta_core::providers::Rehearsal>,
}
pub(super) struct Connected {
    pub pending: Pending,
    pub client: Client,
    pub discovery: Discovery,
}
struct QueuedConnection {
    pending: Pending,
    database: PathBuf,
    allow_credits: bool,
}
#[derive(Default)]
pub(super) struct Connection {
    queued: VecDeque<QueuedConnection>,
    completed: Vec<Snapshot>,
    state: Arc<Mutex<Option<Snapshot>>>,
    worker: Option<JoinHandle<()>>,
    result: Option<mpsc::Receiver<Result<Connected>>>,
    cancelled: Arc<AtomicBool>,
    login_active: bool,
    cleanup_pending: Arc<Mutex<Option<Child>>>,
}
impl Connection {
    pub fn completed(&self) -> &[Snapshot] {
        &self.completed
    }
    pub fn connected_account(&mut self, account: &str) {
        if let Some(snapshot) = self
            .state
            .lock()
            .expect("Shared state must not be used after a panicking update")
            .as_mut()
        {
            snapshot.account = Some(account.into());
        }
    }
    pub fn snapshot(&self) -> Option<Snapshot> {
        self.state
            .lock()
            .expect("Shared state must not be used after a panicking update")
            .clone()
    }
    /// Completed connection progress must not advertise a removed registration.
    pub fn account_changed(&mut self, client: &Client, removed: bool) {
        self.completed.retain_mut(|snapshot| {
            if snapshot.provider != client.provider || snapshot.profile != client.profile {
                return true;
            }
            snapshot.label = client.label.clone();
            !removed
        });
        let mut state = self
            .state
            .lock()
            .expect("Shared state must not be used after a panicking update");
        if let Some(snapshot) = state.as_mut().filter(|s| {
            // A new login's progress may still lack the discovered account ID.
            // Profiles (including the one default login) identify this progress.
            s.provider == client.provider && s.profile == client.profile
        }) {
            if removed {
                *state = None;
            } else {
                snapshot.label = client.label.clone();
            }
        }
    }
    #[expect(
        clippy::disallowed_methods,
        reason = "A pending owned CLI child must keep new work blocked until shutdown retries cleanup."
    )]
    pub fn busy(&self) -> bool {
        !self.queued.is_empty()
            || self.worker.is_some()
            || self
                .cleanup_pending
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .is_some()
    }
    pub fn start(
        &mut self,
        pending: Pending,
        database: PathBuf,
        allow_credits: bool,
    ) -> Result<()> {
        if self.worker.is_some() || !self.queued.is_empty() {
            if self.queued.iter().any(|queued| {
                queued.pending.provider == pending.provider
                    && queued.pending.account == pending.account
                    && queued.pending.profile == pending.profile
            }) {
                return Ok(());
            }
            self.queued.push_back(QueuedConnection {
                pending,
                database,
                allow_credits,
            });
            return Ok(());
        }
        self.start_now(pending, database, allow_credits)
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
                self.start_now(queued.pending, queued.database, queued.allow_credits)?;
            }
        }
        Ok(())
    }

    fn start_now(
        &mut self,
        pending: Pending,
        database: PathBuf,
        allow_credits: bool,
    ) -> Result<()> {
        ensure!(
            self.cleanup_pending
                .lock()
                .expect("Connection cleanup must remain owned")
                .is_none(),
            "Wait for the previous CLI process to stop."
        );
        self.cancelled.store(false, Ordering::Release);
        self.login_active = pending.login;
        let mut snapshot = Snapshot::new(pending.provider);
        snapshot.account = pending.account.clone();
        snapshot.profile = pending.profile.clone();
        snapshot.label = pending.label.clone();
        snapshot.executable = pending.executable.clone();
        *self
            .state
            .lock()
            .expect("Shared state must not be used after a panicking update") = Some(snapshot);
        crate::bridge::changed();
        let state = self.state.clone();
        let cancelled = self.cancelled.clone();
        let cleanup_pending = self.cleanup_pending.clone();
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
                    profile: pending.profile.clone(),
                    label: pending.label.clone(),
                    cli_version: None,
                    compatibility: None,
                    rehearsal: pending.rehearsal.clone(),
                    connection_evidence: None,
                    connection_error: None,
                    connection_checked_at_ns: 0,
                    model_catalog: None,
                };
                state
                    .lock()
                    .expect("Shared state must not be used after a panicking update")
                    .as_mut()
                    .expect("The connection snapshot exists until its worker is joined")
                    .executable = Some(client.executable.clone());
                if pending.login {
                    {
                        let mut guard = state
                            .lock()
                            .expect("Shared state must not be used after a panicking update");
                        let snapshot = guard
                            .as_mut()
                            .expect("The connection snapshot exists until its worker is joined");
                        snapshot.stage = ConnectionStage::SigningIn;
                        snapshot.stages.push(ConnectionStage::SigningIn);
                    }
                    crate::bridge::changed();
                    login(&client, &pending.workspace, &cancelled, &cleanup_pending)?;
                }
                ensure!(
                    !cancelled.load(Ordering::Acquire),
                    "Account connection cancelled"
                );
                let mut store = Store::open(&database)?;
                let discovery = client.discover_with_progress(
                    &mut store,
                    &pending.workspace,
                    allow_credits,
                    &mut |stage| {
                        let mut guard = state
                            .lock()
                            .expect("Shared state must not be used after a panicking update");
                        let snapshot = guard
                            .as_mut()
                            .expect("The connection snapshot exists until its worker is joined");
                        snapshot.stage = stage;
                        snapshot.stages.push(stage);
                        drop(guard);
                        crate::bridge::changed();
                    },
                );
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
            .unwrap_or_else(|_| Err(anyhow::anyhow!("CLI connection verification stopped")));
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
                Err(anyhow::anyhow!("CLI connection verification stopped"))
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
        let mut guard = self
            .state
            .lock()
            .expect("Shared state must not be used after a panicking update");
        if let Some(snapshot) = guard.as_mut() {
            snapshot.cli_version = version.or_else(|| {
                result
                    .as_ref()
                    .err()
                    .and_then(|e| e.downcast_ref::<CompatibilityError>())
                    .map(|e| e.version.clone())
            });
            snapshot.compatibility = if result.is_ok() && !self.cancelled() {
                compatibility
            } else {
                None
            };
            snapshot.model_catalog = if self.cancelled() {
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
                _ if self.cancelled() => {
                    sitta_core::diagnostic!(
                        "connection",
                        "{:?} check cancelled at {:?}",
                        snapshot.provider,
                        snapshot.stage
                    );
                    snapshot.stage = ConnectionStage::Cancelled;
                    snapshot.failed_stage = None;
                    snapshot.error = None;
                }
                Ok(()) => snapshot.stage = ConnectionStage::Connected,
                Err(error) => {
                    sitta_core::diagnostic!(
                        "connection",
                        "{:?} check failed at {:?}: {error:#}",
                        snapshot.provider,
                        snapshot.stage
                    );
                    snapshot.failed_stage = Some(snapshot.stage);
                    snapshot.stage = ConnectionStage::Failed;
                    snapshot.error = Some(format!("{error:#}"));
                    snapshot.cli_recovery = Some(crate::cli_updates::Recovery::new(
                        snapshot.provider,
                        snapshot.account.clone(),
                        snapshot.profile.clone(),
                        snapshot.executable.clone(),
                    ));
                }
            }
            snapshot.stages.push(snapshot.stage);
            self.completed
                .retain(|previous| previous.provider != snapshot.provider);
            self.completed.push(snapshot.clone());
        }
        drop(guard);
        crate::bridge::changed();
    }
    pub fn login_active(&self) -> bool {
        self.busy() && self.login_active
    }
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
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
impl Drop for Connection {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

/// Login output may contain OAuth URLs or codes. Never expose or persist it.
/// The unreaped child anchors group cancellation; no shell or model is started.
struct LoginChild {
    child: Option<Child>,
    cleanup_pending: Arc<Mutex<Option<Child>>>,
}
impl LoginChild {
    fn stop(&mut self) -> Result<()> {
        if let Some(child) = &mut self.child {
            supervisor::stop_utility_child(child)?;
            self.child = None;
        }
        Ok(())
    }
}
impl Drop for LoginChild {
    fn drop(&mut self) {
        #[expect(
            clippy::disallowed_methods,
            reason = "Retain the unreaped child for a later explicit shutdown retry."
        )]
        if self.stop().is_err() {
            // Keep the unreaped leader and block another login or model run.
            // Explicit host shutdown retries cleanup and reports uncertainty.
            *self
                .cleanup_pending
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = self.child.take();
        }
    }
}
fn login_process(
    spec: sitta_core::supervisor::ProcessCommand,
    workspace: &Path,
    cancelled: &AtomicBool,
    output_limit: Option<u64>,
    cleanup_pending: &Arc<Mutex<Option<Child>>>,
) -> Result<Option<String>> {
    let mut output = tempfile::tempfile()?;
    let mut command = Command::new(&spec.program);
    command
        .args(&spec.args)
        .envs(spec.env)
        .current_dir(workspace)
        .process_group(0)
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    for name in spec.env_remove {
        command.env_remove(name);
    }
    command.stdout(if output_limit.is_some() {
        Stdio::from(output.try_clone()?)
    } else {
        Stdio::null()
    });
    let mut child = LoginChild {
        child: Some(command.spawn().context("Could not start the sign-in CLI")?),
        cleanup_pending: cleanup_pending.clone(),
    };
    let result = (|| {
        let deadline =
            Instant::now() + Duration::from_secs(if output_limit.is_some() { 20 } else { 600 });
        loop {
            ensure!(
                !cancelled.load(Ordering::Acquire),
                "Account connection cancelled"
            );
            ensure!(
                Instant::now() < deadline,
                "Sign-in timed out. Sign in again."
            );
            if let Some(limit) = output_limit {
                ensure!(
                    output.metadata()?.len() <= limit,
                    "The CLI metadata response is too large"
                );
            }
            // waitid WNOWAIT keeps the process ID owned until the group is cleaned up.
            // SAFETY: Darwin siginfo_t has integer and pointer fields for which
            // zero is valid. waitid's no-event case can leave this buffer unchanged.
            let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
            // SAFETY: info is a live writable buffer and the unreaped child owns
            // this PID. WNOWAIT preserves that ownership anchor for group cleanup.
            let result = unsafe {
                libc::waitid(
                    libc::P_PID,
                    child
                        .child
                        .as_ref()
                        .expect("The login child remains owned until cleanup completes")
                        .id(),
                    &mut info,
                    libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
                )
            };
            ensure!(result == 0, "Could not confirm sign-in process termination");
            if info.si_pid != 0 {
                let status = info.si_status;
                ensure!(
                    info.si_code == libc::CLD_EXITED && status == 0,
                    "Sign-in is incomplete. Finish signing in through the browser, then try again."
                );
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        if let Some(limit) = output_limit {
            ensure!(
                output.metadata()?.len() <= limit,
                "The CLI metadata response is too large"
            );
            output.seek(SeekFrom::Start(0))?;
            let mut text = String::new();
            output.read_to_string(&mut text)?;
            Ok(Some(text))
        } else {
            Ok(None)
        }
    })();
    child.stop()?;
    result
}

fn login(
    client: &Client,
    workspace: &Path,
    cancelled: &AtomicBool,
    cleanup_pending: &Arc<Mutex<Option<Child>>>,
) -> Result<()> {
    let mut version_command = client.login_command()?;
    version_command.args = vec!["--version".into()];
    let version = login_process(
        version_command,
        workspace,
        cancelled,
        Some(4096),
        cleanup_pending,
    )?
    .context("Could not verify the CLI version")?;
    let mut help_command = client.login_command()?;
    help_command.args.push("--help".into());
    let help = login_process(
        help_command,
        workspace,
        cancelled,
        Some(64 * 1024),
        cleanup_pending,
    )
    .and_then(|text| text.context("Could not read sign-in options"));
    client.validate_login_support(&version, help)?;
    ensure!(
        !cancelled.load(Ordering::Acquire),
        "Account connection cancelled"
    );
    login_process(
        client.login_command()?,
        workspace,
        cancelled,
        None,
        cleanup_pending,
    )?;
    Ok(())
}

fn executable(path: &Path) -> bool {
    path.is_absolute()
        && fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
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
            "The selected CLI path is missing or not executable: {}",
            path.display()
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
    candidates.into_iter().find(|p| executable(p)).with_context(|| format!("Could not find the {name} CLI. Check installation and sign-in, or specify the executable path."))
}
pub(super) fn find_executable(provider: Provider, explicit: Option<&Path>) -> Result<PathBuf> {
    resolve(
        provider,
        explicit,
        Some(sitta_core::providers::user_path()),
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
        let marker = path.join(".sitta-cli-owned");
        if known
            && fs::symlink_metadata(&marker).is_ok_and(|m| {
                m.is_file() && m.len() == b"Sitta CLI installation v1\n".len() as u64
            })
            && fs::read(&marker).is_ok_and(|bytes| bytes == b"Sitta CLI installation v1\n")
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
            *connection.state.lock().unwrap() = Some(Snapshot::new(Provider::Codex));
            connection.cancel();
            connection.finish(&result, None, None, None);
            let snapshot = connection.snapshot().unwrap();
            assert_eq!(snapshot.stage, ConnectionStage::Cancelled);
            assert!(snapshot.failed_stage.is_none());
            assert!(snapshot.error.is_none());
        }
    }

    #[test]
    fn cancelling_login_help_stops_its_writers_without_starting_signin() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let workspace = directory.path().canonicalize()?;
        let executable = workspace.join("cli.py");
        fs::write(
            &executable,
            r#"#!/usr/bin/python3
import os, pathlib, subprocess, sys, time
if '--version' in sys.argv:
    print('codex-cli 0.159.2')
    sys.exit(0)
if '--help' in sys.argv:
    subprocess.Popen([sys.executable, '-c', "import pathlib,time;\nwhile True:pathlib.Path('help-writes').write_text(str(time.time_ns()));time.sleep(.002)"])
    pathlib.Path('help-ready').write_text(str(os.getpid()))
    while True: time.sleep(.01)
pathlib.Path('signin-started').touch()
"#,
        )?;
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700))?;
        let mut client = Client::new(Provider::Codex, executable);
        let profile = workspace.join("profile");
        fs::create_dir(&profile)?;
        client.profile = Some(profile);
        let cancelled = Arc::new(AtomicBool::new(false));
        let cleanup_pending = Arc::new(Mutex::new(None));
        let worker_cancelled = cancelled.clone();
        let worker_pending = cleanup_pending.clone();
        let worker_workspace = workspace.clone();
        let worker = thread::spawn(move || {
            super::login(
                &client,
                &worker_workspace,
                &worker_cancelled,
                &worker_pending,
            )
        });
        // Wait for the fixture, not a startup performance target. Cancellation
        // still has its separate three-second bound below.
        let until = Instant::now() + Duration::from_secs(60);
        while (!workspace.join("help-ready").exists() || !workspace.join("help-writes").exists())
            && !worker.is_finished()
            && Instant::now() < until
        {
            thread::sleep(Duration::from_millis(10));
        }
        let started = workspace.join("help-writes").exists();
        cancelled.store(true, Ordering::Release);
        let cancelled_at = Instant::now();
        let result = worker.join().expect("login worker panicked");
        assert!(started, "help never started: {result:?}");
        assert!(result.is_err());
        assert!(cancelled_at.elapsed() < Duration::from_secs(3));
        assert!(cleanup_pending.lock().unwrap().is_none());
        let pid: i32 = fs::read_to_string(workspace.join("help-ready"))?.parse()?;
        // SAFETY: signal zero only probes the fixture PID; it sends no signal.
        assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
        let last_write = fs::read(workspace.join("help-writes"))?;
        thread::sleep(Duration::from_millis(100));
        assert_eq!(fs::read(workspace.join("help-writes"))?, last_write);
        assert!(!workspace.join("signin-started").exists());
        Ok(())
    }

    #[test]
    fn uncertain_login_cleanup_keeps_ownership_and_blocks_reuse() -> Result<()> {
        // A child outside its promised group must not be mistaken for a stop.
        let child = Command::new("/bin/sleep").arg("30").spawn()?;
        let mut connection = Connection::default();
        let owned = LoginChild {
            child: Some(child),
            cleanup_pending: connection.cleanup_pending.clone(),
        };
        drop(owned);
        let pending = connection.cleanup_pending.clone();
        let failed_reader = thread::spawn(move || {
            let _child = pending.lock().unwrap();
            panic!("cleanup inspection failed while holding the child handle");
        });
        assert!(failed_reader.join().is_err());
        assert!(connection.cleanup_pending.is_poisoned());
        connection.login_active = true;
        assert!(connection.busy());
        assert!(connection.login_active());
        assert!(connection.stop().is_err());
        *connection.state.lock().unwrap() = Some(Snapshot::new(Provider::Codex));
        connection.finish(
            &Err(anyhow::anyhow!("Could not stop the sign-in process")),
            None,
            None,
            None,
        );
        let snapshot = connection.snapshot().unwrap();
        assert_eq!(snapshot.stage, ConnectionStage::Cancelled);
        assert!(snapshot.failed_stage.is_none());
        assert!(snapshot.error.is_none());
        assert!(connection.busy());
        assert!(connection.login_active());
        #[expect(
            clippy::disallowed_methods,
            reason = "The test retrieves its deliberately poisoned owned child to guarantee cleanup."
        )]
        let mut pending = connection
            .cleanup_pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let mut child = pending.take().unwrap();
        let stopped = child.kill();
        child.wait()?;
        stopped?;
        drop(pending);
        connection.stop()?;
        assert!(!connection.busy());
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
        for (provider, name) in [
            (Provider::Codex, "codex"),
            (Provider::Claude, "claude"),
            (Provider::Antigravity, "agy"),
        ] {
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
            fs::write(
                path.join(".sitta-cli-owned"),
                b"Sitta CLI installation v1\n",
            )?;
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
