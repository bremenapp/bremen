//! Discover existing executables and report metadata-only connection progress.
use anyhow::{ensure, Context, Result};
use serde::Serialize;
use sitta_core::{
    providers::{Client, ConnectionStage, Discovery, InheritanceItem, Provider},
    Store,
};
use std::{
    collections::BTreeMap,
    ffi::OsStr,
    fs,
    io::{Read, Seek, SeekFrom},
    os::unix::{fs::PermissionsExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Mutex,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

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
    pub error: Option<String>,
    pub inheritance: Vec<InheritanceItem>,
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
            error: None,
            inheritance: provider.inheritance(),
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
}
pub(super) struct Connected {
    pub pending: Pending,
    pub client: Client,
    pub discovery: Discovery,
}
#[derive(Default)]
pub(super) struct Connection {
    state: Arc<Mutex<Option<Snapshot>>>,
    worker: Option<JoinHandle<()>>,
    result: Option<mpsc::Receiver<Result<Connected>>>,
    cancelled: Arc<AtomicBool>,
    login_active: bool,
    cleanup_pending: Arc<Mutex<Option<Child>>>,
}
impl Connection {
    pub fn snapshot(&self) -> Option<Snapshot> {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
    /// Completed connection progress must not advertise a removed registration.
    pub fn account_changed(&mut self, client: &Client, removed: bool) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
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
    pub fn busy(&self) -> bool {
        self.worker.is_some()
            || self
                .cleanup_pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_some()
    }
    pub fn start(
        &mut self,
        pending: Pending,
        database: PathBuf,
        allow_credits: bool,
    ) -> Result<()> {
        ensure!(!self.busy(), "Another CLI connection is being verified");
        self.cancelled.store(false, Ordering::Release);
        self.login_active = pending.login;
        let mut snapshot = Snapshot::new(pending.provider);
        snapshot.account = pending.account.clone();
        snapshot.profile = pending.profile.clone();
        snapshot.label = pending.label.clone();
        *self.state.lock().unwrap_or_else(|e| e.into_inner()) = Some(snapshot);
        crate::bridge::changed();
        let state = self.state.clone();
        let cancelled = self.cancelled.clone();
        let cleanup_pending = self.cleanup_pending.clone();
        let (sender, receiver) = mpsc::channel();
        self.result = Some(receiver);
        self.worker = Some(thread::spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let client = Client {
                    provider: pending.provider,
                    executable: find_executable(pending.provider, pending.executable.as_deref())?,
                    account: pending.account.clone(),
                    profile: pending.profile.clone(),
                    label: pending.label.clone(),
                };
                state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .as_mut()
                    .unwrap()
                    .executable = Some(client.executable.clone());
                if pending.login {
                    {
                        let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
                        let snapshot = guard.as_mut().unwrap();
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
                        let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
                        let snapshot = guard.as_mut().unwrap();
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
    pub fn finish(&mut self, result: &Result<()>, version: Option<String>) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(snapshot) = guard.as_mut() {
            snapshot.cli_version = version;
            match result {
                // Cancellation owns the outcome even if the worker reports a
                // process/pipe error. Cleanup ownership is tracked separately.
                _ if self.cancelled() => {
                    snapshot.stage = ConnectionStage::Cancelled;
                    snapshot.failed_stage = None;
                    snapshot.error = None;
                }
                Ok(()) => snapshot.stage = ConnectionStage::Connected,
                Err(error) => {
                    snapshot.failed_stage = Some(snapshot.stage);
                    snapshot.stage = ConnectionStage::Failed;
                    snapshot.error = Some(format!("{error:#}"));
                }
            }
            snapshot.stages.push(snapshot.stage);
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
        self.cancel();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        self.result = None;
        let mut pending = self
            .cleanup_pending
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(child) = pending.as_mut() {
            stop_login_child(child)?;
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
            stop_login_child(child)?;
            self.child = None;
        }
        Ok(())
    }
}
impl Drop for LoginChild {
    fn drop(&mut self) {
        if self.stop().is_err() {
            // Keep the unreaped leader and block another login or model run.
            // Explicit host shutdown retries cleanup and reports uncertainty.
            *self
                .cleanup_pending
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = self.child.take();
        }
    }
}
fn stop_login_child(child: &mut Child) -> Result<()> {
    if !sitta_core::supervisor::utility_group_stopped(child)? {
        let result = unsafe { libc::kill(-(child.id() as i32), libc::SIGKILL) };
        if result != 0 {
            let error = std::io::Error::last_os_error();
            // XNU may return EPERM when the last live group member just exited.
            // Only a fresh stopped observation can make that error harmless.
            if error.raw_os_error() != Some(libc::ESRCH)
                && !sitta_core::supervisor::utility_group_stopped(child)?
            {
                return Err(error).context("Could not stop the sign-in process");
            }
        }
        let deadline = Instant::now() + Duration::from_secs(2);
        while !sitta_core::supervisor::utility_group_stopped(child)? {
            ensure!(
                Instant::now() < deadline,
                "Could not confirm sign-in process group termination"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    child.wait().context("Could not reap the sign-in process")?;
    Ok(())
}
fn login_process(
    mut spec: sitta_core::supervisor::ProcessCommand,
    workspace: &Path,
    cancelled: &AtomicBool,
    version: bool,
    cleanup_pending: &Arc<Mutex<Option<Child>>>,
) -> Result<Option<String>> {
    if version {
        spec.args = vec!["--version".into()];
    }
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
    command.stdout(if version {
        Stdio::from(output.try_clone()?)
    } else {
        Stdio::null()
    });
    let mut child = LoginChild {
        child: Some(command.spawn().context("Could not start the sign-in CLI")?),
        cleanup_pending: cleanup_pending.clone(),
    };
    let result = (|| {
        let deadline = Instant::now() + Duration::from_secs(if version { 20 } else { 600 });
        loop {
            ensure!(
                !cancelled.load(Ordering::Acquire),
                "Account connection cancelled"
            );
            ensure!(
                Instant::now() < deadline,
                "Sign-in timed out. Sign in again."
            );
            // waitid WNOWAIT keeps the process ID owned until the group is cleaned up.
            let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
            let result = unsafe {
                libc::waitid(
                    libc::P_PID,
                    child.child.as_ref().unwrap().id(),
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
        if version {
            ensure!(
                output.metadata()?.len() <= 4096,
                "The CLI version response is too large"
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
    let version = login_process(
        client.login_command()?,
        workspace,
        cancelled,
        true,
        cleanup_pending,
    )?
    .context("Could not verify the CLI version")?;
    client.validate_login_version(&version)?;
    login_process(
        client.login_command()?,
        workspace,
        cancelled,
        false,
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
    let name = match provider {
        Provider::Codex => "codex",
        Provider::Claude => "claude",
        Provider::Gemini => "agy",
    };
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
        std::env::var_os("PATH").as_deref(),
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
            connection.finish(&result, None);
            let snapshot = connection.snapshot().unwrap();
            assert_eq!(snapshot.stage, ConnectionStage::Cancelled);
            assert!(snapshot.failed_stage.is_none());
            assert!(snapshot.error.is_none());
        }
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
        connection.login_active = true;
        assert!(connection.busy());
        assert!(connection.login_active());
        assert!(connection.stop().is_err());
        *connection.state.lock().unwrap() = Some(Snapshot::new(Provider::Codex));
        connection.finish(
            &Err(anyhow::anyhow!("Could not stop the sign-in process")),
            None,
        );
        let snapshot = connection.snapshot().unwrap();
        assert_eq!(snapshot.stage, ConnectionStage::Cancelled);
        assert!(snapshot.failed_stage.is_none());
        assert!(snapshot.error.is_none());
        assert!(connection.busy());
        assert!(connection.login_active());
        let mut pending = connection.cleanup_pending.lock().unwrap();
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
        for directory in [&bin, &known] {
            fs::write(directory.join("codex"), "#!/bin/sh\nexit 0\n")?;
            fs::set_permissions(directory.join("codex"), fs::Permissions::from_mode(0o700))?;
        }
        assert_eq!(
            resolve(Provider::Codex, None, Some(bin.as_os_str()), Some(&home))?,
            bin.join("codex")
        );
        assert_eq!(
            resolve(
                Provider::Codex,
                Some(&known.join("codex")),
                Some(bin.as_os_str()),
                Some(&home)
            )?,
            known.join("codex")
        );
        assert_eq!(
            resolve(Provider::Codex, None, None, Some(&home))?,
            known.join("codex")
        );
        assert!(resolve(
            Provider::Codex,
            Some(&home.join("missing")),
            Some(bin.as_os_str()),
            Some(&home)
        )
        .is_err());
        fs::set_permissions(known.join("codex"), fs::Permissions::from_mode(0o600))?;
        assert!(resolve(
            Provider::Codex,
            Some(&known.join("codex")),
            None,
            Some(&home)
        )
        .is_err());
        assert!(resolve(Provider::Codex, Some(Path::new("codex")), None, Some(&home)).is_err());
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
        retire_legacy_data(&directory, &[Client::new(Provider::Codex, alias.clone())])?;
        assert!(alias.is_file());
        assert!(root.join("codex-active/codex").is_file());
        assert!(root.join("unrelated/codex").is_file());
        assert!(!root.join("codex-unused").exists());
        assert!(!root.join("releases.json").exists());
        assert!(!root.join("login").exists());
        Ok(())
    }
}
