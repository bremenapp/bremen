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
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::{mpsc, Arc, Mutex},
    thread::{self, JoinHandle},
};

#[derive(Clone, Serialize)]
pub(super) struct Snapshot {
    pub provider: Provider,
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
}
impl Connection {
    pub fn snapshot(&self) -> Option<Snapshot> {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
    pub fn busy(&self) -> bool {
        self.worker.is_some()
    }
    pub fn start(
        &mut self,
        pending: Pending,
        database: PathBuf,
        allow_credits: bool,
    ) -> Result<()> {
        ensure!(!self.busy(), "다른 CLI 연결을 확인하고 있습니다");
        *self.state.lock().unwrap_or_else(|e| e.into_inner()) =
            Some(Snapshot::new(pending.provider));
        crate::bridge::changed();
        let state = self.state.clone();
        let (sender, receiver) = mpsc::channel();
        self.result = Some(receiver);
        self.worker = Some(thread::spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let client = Client {
                    provider: pending.provider,
                    executable: find_executable(pending.provider, pending.executable.as_deref())?,
                };
                state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .as_mut()
                    .unwrap()
                    .executable = Some(client.executable.clone());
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
                discovery.map(|discovery| Connected {
                    pending,
                    client,
                    discovery,
                })
            }))
            .unwrap_or_else(|_| Err(anyhow::anyhow!("CLI 연결 확인이 중단됐습니다")));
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
                Err(anyhow::anyhow!("CLI 연결 확인이 중단됐습니다"))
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
    pub fn stop(&mut self) {
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        self.result = None;
    }
}
impl Drop for Connection {
    fn drop(&mut self) {
        self.stop();
    }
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
            "선택한 CLI 경로가 없거나 실행할 수 없습니다: {}",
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
    candidates.into_iter().find(|p| executable(p)).with_context(|| format!("{name} CLI를 찾지 못했습니다. 설치·로그인을 확인하거나 실행 파일 경로를 지정하세요"))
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
        retire_legacy_data(
            &directory,
            &[Client {
                provider: Provider::Codex,
                executable: alias.clone(),
            }],
        )?;
        assert!(alias.is_file());
        assert!(root.join("codex-active/codex").is_file());
        assert!(root.join("unrelated/codex").is_file());
        assert!(!root.join("codex-unused").exists());
        assert!(!root.join("releases.json").exists());
        assert!(!root.join("login").exists());
        Ok(())
    }
}
