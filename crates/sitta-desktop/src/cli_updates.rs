//! Release checks and staged, app-private CLI installations. Feeds only announce
//! releases: the core adapter's allowlist remains the authority for execution.
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use sitta_core::providers::{Client, Provider};
use std::{
    fs::{self, File},
    io::Read,
    os::unix::{
        fs::{DirBuilderExt, PermissionsExt},
        process::CommandExt,
    },
    path::{Component, Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const PROVIDERS: [Provider; 3] = [Provider::Codex, Provider::Claude, Provider::Gemini];
const DAY_MS: u64 = 24 * 60 * 60 * 1000;
const META_LIMIT: u64 = 2 * 1024 * 1024;
const PACKAGE_LIMIT: u64 = 1024 * 1024 * 1024;
const OWNERSHIP: &[u8] = b"Sitta CLI installation v1\n";
const CLAUDE_RELEASES: &str = "https://downloads.claude.ai/claude-code-releases";

pub(super) fn name(provider: Provider) -> &'static str {
    match provider {
        Provider::Codex => "Codex",
        Provider::Claude => "Claude Code",
        Provider::Gemini => "Antigravity",
    }
}
fn key(provider: Provider) -> &'static str {
    match provider {
        Provider::Codex => "codex",
        Provider::Claude => "claude",
        Provider::Gemini => "antigravity",
    }
}
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}
fn version(value: &str) -> Result<[u64; 3]> {
    let parts: Vec<_> = value.split('.').collect();
    ensure!(
        parts.len() == 3
            && parts
                .iter()
                .all(|s| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit())),
        "CLI 버전 형식을 확인하지 못했습니다"
    );
    Ok([parts[0].parse()?, parts[1].parse()?, parts[2].parse()?])
}
fn latest_supported(provider: Provider) -> &'static str {
    provider
        .supported_cli_versions()
        .iter()
        .max_by_key(|v| version(v).unwrap())
        .unwrap()
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Prepared {
    pub version: String,
    pub executable: PathBuf,
    pub source: Option<PathBuf>,
    pub auto_apply: bool,
}
#[derive(Clone, Serialize, Deserialize)]
struct Observation {
    provider: Provider,
    latest: Option<String>,
    checked_ms: Option<u64>,
    #[serde(default)]
    attempted_ms: Option<u64>,
    check_error: Option<String>,
    executable: Option<PathBuf>,
    installed: Option<String>,
    installed_error: Option<String>,
    prepared: Option<Prepared>,
    install_error: Option<String>,
}
impl Observation {
    fn check_due(&self) -> bool {
        let interval = if self.check_error.is_some() {
            15 * 60 * 1000
        } else {
            DAY_MS
        };
        self.attempted_ms
            .is_none_or(|at| now().saturating_sub(at) >= interval)
    }
    fn new(provider: Provider) -> Self {
        Self {
            provider,
            latest: None,
            checked_ms: None,
            attempted_ms: None,
            check_error: None,
            executable: None,
            installed: None,
            installed_error: None,
            prepared: None,
            install_error: None,
        }
    }
}
#[derive(Default, Serialize)]
struct State {
    rows: Vec<Observation>,
    busy: Option<String>,
    checking: bool,
    connections_revision: u64,
}
#[derive(Serialize)]
pub(super) struct Snapshot {
    pub rows: Vec<Value>,
    pub busy: Option<String>,
    pub checking: bool,
    pub active_work: bool,
}

pub(super) struct Manager {
    root: PathBuf,
    state: Arc<Mutex<State>>,
    cancel: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}
impl Manager {
    pub fn login_launcher(&self, provider: Provider, current: Option<&Client>) -> Result<PathBuf> {
        let executable = self
            .prepared(provider)
            .ok()
            .map(|p| p.executable)
            .or_else(|| current.map(|c| c.executable.clone()))
            .context("먼저 연결에 필요한 설치를 완료하세요")?;
        let executable = executable.canonicalize()?;
        ensure!(
            executable.starts_with(self.root.canonicalize()?),
            "Sitta에서 설치한 연결만 로그인할 수 있습니다"
        );
        let actual = inspect(&executable, provider, &AtomicBool::new(false))?;
        ensure!(
            provider.supported_cli_versions().contains(&actual.as_str()),
            "연결을 복구한 뒤 다시 로그인하세요"
        );
        login::launcher(&self.root, provider, &executable)
    }
    pub fn new(directory: &Path) -> Self {
        // macOS exposes the same temporary directory through /var and
        // /private/var. Compare retained binaries and owned folders in one form.
        let root = directory
            .canonicalize()
            .unwrap_or_else(|_| directory.to_path_buf())
            .join("cli");
        let cached: Vec<Observation> = fs::metadata(root.join("releases.json"))
            .ok()
            .filter(|m| m.len() <= META_LIMIT)
            .and_then(|_| fs::read(root.join("releases.json")).ok())
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        let mut rows: Vec<Observation> = PROVIDERS
            .into_iter()
            .map(|p| {
                cached
                    .iter()
                    .find(|r| r.provider == p)
                    .cloned()
                    .unwrap_or_else(|| Observation::new(p))
            })
            .collect();
        // A saved download survives restart, but applying it requires a fresh
        // click. This also prevents a stale cache from undoing a cancellation.
        for row in &mut rows {
            if let Some(prepared) = &mut row.prepared {
                prepared.auto_apply = false;
            }
        }
        Self {
            root,
            state: Arc::new(Mutex::new(State {
                rows,
                checking: false,
                busy: None,
                connections_revision: 0,
            })),
            cancel: Arc::new(AtomicBool::new(false)),
            worker: None,
        }
    }
    pub fn snapshot(&self, clients: &[Client], previous: &[Client], active_work: bool) -> Snapshot {
        let state = self.state.lock().unwrap();
        Snapshot { busy: state.busy.clone(), checking: state.checking, active_work, rows: state.rows.iter().map(|r| {
            let client = clients.iter().find(|c| c.provider == r.provider);
            let same = r.executable.as_ref() == client.map(|c| &c.executable);
            let installed = same.then_some(r.installed.as_ref()).flatten();
            let recommended = latest_supported(r.provider);
            let update_available = installed.and_then(|v| version(v).ok()).is_some_and(|v| version(recommended).unwrap() > v);
            serde_json::json!({"provider": r.provider, "name": name(r.provider),
                "supported": r.provider.supported_cli_versions(), "recommended": recommended,
                "executable": client.map(|c| &c.executable), "installed": installed,
                "installed_error": if same { r.installed_error.as_deref() } else { None },
                "managed": client.is_some_and(|c| c.executable.canonicalize().is_ok_and(|p| p.starts_with(&self.root))),
                "latest": r.latest, "latest_supported": r.latest.as_ref().is_some_and(|v| r.provider.supported_cli_versions().contains(&v.as_str())),
                "update_available": update_available,
                "new_release_available": installed.and_then(|v| version(v).ok()).zip(r.latest.as_deref().and_then(|v| version(v).ok())).is_some_and(|(old, new)| new > old),
                "checked_ms": r.checked_ms, "check_error": r.check_error,
                "prepared": r.prepared, "install_error": r.install_error,
                "can_rollback": previous.iter().any(|c| c.provider == r.provider),
                "release_url": match r.provider { Provider::Codex => "https://github.com/openai/codex/releases", Provider::Claude => "https://github.com/anthropics/claude-code/releases", Provider::Gemini => "https://github.com/google-antigravity/antigravity-cli/releases" }
            })
        }).collect() }
    }
    fn start(
        &mut self,
        label: String,
        job: impl FnOnce(PathBuf, Arc<Mutex<State>>, Arc<AtomicBool>) + Send + 'static,
    ) -> Result<()> {
        ensure!(
            self.state.lock().unwrap().busy.is_none(),
            "CLI 확인 또는 다운로드가 진행 중입니다"
        );
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        self.cancel.store(false, Ordering::Relaxed);
        self.state.lock().unwrap().busy = Some(label);
        let root = self.root.clone();
        let state = self.state.clone();
        let cancel = self.cancel.clone();
        self.worker = Some(thread::spawn(move || {
            job(root.clone(), state.clone(), cancel);
            let mut locked = state.lock().unwrap();
            locked.busy = None;
            locked.checking = false;
            let _ = save(&root, &locked.rows);
            drop(locked);
            crate::bridge::changed();
        }));
        Ok(())
    }
    pub fn check(&mut self, clients: Vec<Client>, force: bool) -> Result<()> {
        if self.state.lock().unwrap().busy.is_some() {
            return Ok(());
        }
        let due = self.state.lock().unwrap().rows.iter().any(|r| {
            force
                || r.check_due()
                || r.executable.as_ref()
                    != clients
                        .iter()
                        .find(|c| c.provider == r.provider)
                        .map(|c| &c.executable)
        });
        if !due {
            return Ok(());
        }
        let connections_revision = self.state.lock().unwrap().connections_revision;
        self.state.lock().unwrap().checking = true;
        self.start(
            "새 CLI 버전 확인 중".into(),
            move |root, state, cancel| {
                for provider in PROVIDERS {
                    if cancel.load(Ordering::Relaxed) {
                        break;
                    }
                    let client = clients.iter().find(|c| c.provider == provider);
                    let prior = state
                        .lock()
                        .unwrap()
                        .rows
                        .iter()
                        .find(|r| r.provider == provider)
                        .unwrap()
                        .clone();
                    let remote_due = force || prior.check_due();
                    if !remote_due && prior.executable.as_ref() == client.map(|c| &c.executable) {
                        continue;
                    }
                    let installed = client.map(|c| inspect(&c.executable, provider, &cancel));
                    let release = remote_due.then(|| latest(provider, &root, &cancel));
                    let mut state = state.lock().unwrap();
                    let same_connections = state.connections_revision == connections_revision;
                    let row = state
                        .rows
                        .iter_mut()
                        .find(|r| r.provider == provider)
                        .unwrap();
                    if same_connections {
                        row.executable = client.map(|c| c.executable.clone());
                        row.installed = installed.as_ref().and_then(|r| r.as_ref().ok()).cloned();
                        row.installed_error =
                            installed.and_then(Result::err).map(|e| format!("{e:#}"));
                    }
                    if let Some(release) = release {
                        row.attempted_ms = Some(now());
                        match release {
                            Ok(v) => {
                                row.latest = Some(v);
                                row.checked_ms = Some(now());
                                row.check_error = None;
                            }
                            Err(e) => row.check_error = Some(format!("{e:#}")),
                        }
                    }
                }
            },
        )
    }
    pub fn install(
        &mut self,
        provider: Provider,
        requested: &str,
        source: Option<PathBuf>,
    ) -> Result<()> {
        ensure!(
            requested == latest_supported(provider),
            "Sitta가 지원하는 권장 버전만 설치할 수 있습니다"
        );
        // A connection click takes priority over optional release news. The
        // supported release is known locally, even when a feed is unavailable.
        self.interrupt_release_check();
        let requested = requested.to_owned();
        self.start(
            format!("{} 준비 중", name(provider)),
            move |root, state, cancel| {
                let result = install(provider, &requested, &root, &cancel);
                let mut state = state.lock().unwrap();
                let row = state
                    .rows
                    .iter_mut()
                    .find(|r| r.provider == provider)
                    .unwrap();
                match result {
                    Ok(executable) => {
                        row.prepared = Some(Prepared {
                            version: requested,
                            executable,
                            source,
                            auto_apply: true,
                        });
                        row.install_error = None;
                    }
                    Err(e) => {
                        row.install_error = Some(format!("{e:#}"));
                    }
                }
            },
        )
    }
    pub fn prepared(&self, provider: Provider) -> Result<Prepared> {
        let prepared = self
            .state
            .lock()
            .unwrap()
            .rows
            .iter()
            .find(|r| r.provider == provider)
            .and_then(|r| r.prepared.clone())
            .context("먼저 지원 버전을 다운로드하세요")?;
        ensure!(
            provider
                .supported_cli_versions()
                .contains(&prepared.version.as_str()),
            "다운로드한 버전은 현재 Sitta에서 지원하지 않습니다"
        );
        let path = prepared.executable.canonicalize()?;
        ensure!(
            path.starts_with(self.root.canonicalize()?),
            "Sitta 관리 폴더 밖의 CLI입니다"
        );
        Ok(prepared)
    }
    pub fn observed(&self, client: &Client, version: &str) {
        let mut state = self.state.lock().unwrap();
        state.connections_revision += 1;
        let row = state
            .rows
            .iter_mut()
            .find(|r| r.provider == client.provider)
            .unwrap();
        row.executable = Some(client.executable.clone());
        row.installed = Some(version.into());
        row.installed_error = None;
    }
    pub fn applied(&self, provider: Provider, result: &Result<()>) {
        let mut state = self.state.lock().unwrap();
        let row = state
            .rows
            .iter_mut()
            .find(|r| r.provider == provider)
            .unwrap();
        match result {
            Ok(()) => {
                if let Some(p) = row.prepared.take() {
                    row.executable = Some(p.executable);
                    row.installed = Some(p.version);
                }
                row.install_error = None;
                row.installed_error = None;
            }
            Err(e) => {
                if let Some(p) = &mut row.prepared {
                    p.auto_apply = false;
                }
                row.install_error = Some(format!("연결을 바꾸지 않았습니다: {e:#}"));
            }
        }
        let _ = save(&self.root, &state.rows);
    }
    pub fn discard(&self, provider: Provider) -> Result<()> {
        let mut state = self.state.lock().unwrap();
        ensure!(state.busy.is_none(), "진행 중인 다운로드를 먼저 취소하세요");
        let row = state
            .rows
            .iter_mut()
            .find(|r| r.provider == provider)
            .unwrap();
        row.prepared = None;
        row.install_error = None;
        save(&self.root, &state.rows)
    }
    pub fn prune(&self, clients: &[Client], previous: &[Client]) {
        let state = self.state.lock().unwrap();
        if state.busy.is_some() {
            return;
        }
        let retained: Vec<_> = clients
            .iter()
            .chain(previous)
            .map(|c| c.executable.as_path())
            .chain(
                state
                    .rows
                    .iter()
                    .filter_map(|r| r.prepared.as_ref().map(|p| p.executable.as_path())),
            )
            .map(|path| path.canonicalize().unwrap_or_else(|_| path.to_path_buf()))
            .collect();
        let Ok(entries) = fs::read_dir(&self.root) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let owned = entry.file_name().to_str().is_some_and(|s| {
                ["codex-", "claude-", "antigravity-", ".download-"]
                    .iter()
                    .any(|p| s.starts_with(p))
            });
            if owned
                && entry.file_type().is_ok_and(|t| t.is_dir())
                && fs::metadata(path.join(".sitta-cli-owned"))
                    .is_ok_and(|m| m.len() == OWNERSHIP.len() as u64)
                && fs::read(path.join(".sitta-cli-owned")).is_ok_and(|bytes| bytes == OWNERSHIP)
                && !retained.iter().any(|p| p.starts_with(&path))
            {
                let _ = fs::remove_dir_all(path);
            }
        }
    }
    pub fn cancel(&mut self) {
        self.stop();
        // A completed download may have raced with the Cancel click. Joining
        // first and revoking auto-apply also covers that completion boundary.
        let mut state = self.state.lock().unwrap();
        for row in &mut state.rows {
            if let Some(prepared) = &mut row.prepared {
                prepared.auto_apply = false;
            }
        }
        let _ = save(&self.root, &state.rows);
    }
    pub fn stop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
    fn interrupt_release_check(&mut self) {
        let checking = self.state.lock().unwrap().checking;
        if checking {
            self.stop();
        }
    }
}
impl Drop for Manager {
    fn drop(&mut self) {
        self.stop();
    }
}

fn save(root: &Path, rows: &[Observation]) -> Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(root)?;
    let file = tempfile::NamedTempFile::new_in(root)?;
    serde_json::to_writer(file.as_file(), rows)?;
    file.as_file().sync_all()?;
    file.persist(root.join("releases.json"))?;
    Ok(())
}

/// No shell or installer scripts. Bound output, elapsed time and cancellation
/// apply to utility subprocesses only, never to the user's development tasks.
struct UtilityChild(Option<Child>);
impl Drop for UtilityChild {
    fn drop(&mut self) {
        if let Some(child) = &mut self.0 {
            unsafe {
                libc::kill(-(child.id() as i32), libc::SIGKILL);
            }
            let _ = child.wait();
        }
    }
}
fn run(
    mut command: Command,
    directory: &Path,
    cancel: &AtomicBool,
    seconds: u64,
    limit: u64,
) -> Result<Vec<u8>> {
    let out = tempfile::NamedTempFile::new()?;
    let err = tempfile::NamedTempFile::new()?;
    command
        .current_dir(directory)
        .stdin(Stdio::null())
        .stdout(out.reopen()?)
        .stderr(err.reopen()?)
        .process_group(0);
    let mut guard = UtilityChild(Some(
        command
            .spawn()
            .context("CLI 업데이트 도구를 실행하지 못했습니다")?,
    ));
    let child = guard.0.as_mut().unwrap();
    let deadline = Instant::now() + Duration::from_secs(seconds);
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if cancel.load(Ordering::Relaxed)
            || Instant::now() >= deadline
            || out.as_file().metadata()?.len() > limit
            || err.as_file().metadata()?.len() > META_LIMIT
        {
            bail!("CLI 업데이트 작업이 취소되었거나 응답 제한을 넘었습니다");
        }
        thread::sleep(Duration::from_millis(50));
    };
    guard.0.take();
    ensure!(
        status.success(),
        "CLI 업데이트 도구가 실패했습니다 ({status})"
    );
    ensure!(
        out.as_file().metadata()?.len() <= limit,
        "CLI 업데이트 응답이 너무 큽니다"
    );
    Ok(fs::read(out.path())?)
}
fn fetch(url: &str, target: &Path, cancel: &AtomicBool, max: u64) -> Result<()> {
    ensure!(trusted_url(url), "공식 배포 주소를 확인하지 못했습니다");
    let mut command = Command::new("/usr/bin/curl");
    command
        .args([
            "-q",
            "--fail",
            "--silent",
            "--show-error",
            "--location",
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--connect-timeout",
            "10",
            "--max-time",
            if max <= META_LIMIT { "25" } else { "300" },
            "--max-filesize",
            &max.to_string(),
            "--user-agent",
            "Sitta-CLI-Updates",
        ])
        .arg("--output")
        .arg(target)
        .arg(url);
    run(
        command,
        target.parent().unwrap(),
        cancel,
        if max <= META_LIMIT { 30 } else { 310 },
        META_LIMIT,
    )?;
    ensure!(
        fs::metadata(target)?.len() <= max,
        "배포 파일이 크기 제한을 넘었습니다"
    );
    Ok(())
}
fn trusted_url(url: &str) -> bool {
    [
        "https://api.github.com/repos/openai/codex/",
        "https://api.github.com/repos/google-antigravity/antigravity-cli/",
        "https://releases.openai.com/codex/",
        "https://github.com/openai/codex/releases/download/",
        "https://github.com/google-antigravity/antigravity-cli/releases/download/",
        "https://downloads.claude.ai/claude-code-releases/",
    ]
    .iter()
    .any(|prefix| url.starts_with(prefix))
        && !url.contains(['\n', '\r', '?', '#'])
}
fn metadata(url: &str, root: &Path, cancel: &AtomicBool) -> Result<Vec<u8>> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(root)?;
    let temp = tempfile::NamedTempFile::new_in(root)?;
    fetch(url, temp.path(), cancel, META_LIMIT)?;
    Ok(fs::read(temp.path())?)
}
fn json(url: &str, root: &Path, cancel: &AtomicBool) -> Result<Value> {
    Ok(serde_json::from_slice(&metadata(url, root, cancel)?)?)
}
fn latest(provider: Provider, root: &Path, cancel: &AtomicBool) -> Result<String> {
    let v = match provider {
        Provider::Codex => json(
            "https://releases.openai.com/codex/channels/latest",
            root,
            cancel,
        )?["tag_name"]
            .as_str()
            .context("Codex 출시 버전이 없습니다")?
            .trim_start_matches("rust-v")
            .to_owned(),
        Provider::Claude => String::from_utf8(metadata(
            &format!("{CLAUDE_RELEASES}/latest"),
            root,
            cancel,
        )?)?
        .trim()
        .to_owned(),
        Provider::Gemini => json(
            "https://api.github.com/repos/google-antigravity/antigravity-cli/releases/latest",
            root,
            cancel,
        )?["tag_name"]
            .as_str()
            .context("Antigravity 출시 버전이 없습니다")?
            .to_owned(),
    };
    version(&v)?;
    Ok(v)
}
pub(super) fn inspect(path: &Path, provider: Provider, cancel: &AtomicBool) -> Result<String> {
    ensure!(
        path.is_absolute() && path.is_file(),
        "CLI 실행 파일을 찾지 못했습니다"
    );
    let mut command = Command::new(path);
    command
        .arg("--version")
        .env("DISABLE_AUTOUPDATER", "1")
        .env("AGY_CLI_DISABLE_AUTO_UPDATE", "true");
    let bytes = run(command, &std::env::temp_dir(), cancel, 10, 64 * 1024)?;
    parse_version(provider, std::str::from_utf8(&bytes)?)
}
fn parse_version(provider: Provider, text: &str) -> Result<String> {
    let text = text.trim();
    let value = match provider {
        Provider::Codex => text
            .strip_prefix("codex-cli ")
            .or_else(|| text.strip_prefix("codex "))
            .unwrap_or(text),
        Provider::Claude => text.strip_suffix(" (Claude Code)").unwrap_or(text),
        Provider::Gemini => text,
    };
    version(value)?;
    Ok(value.into())
}

struct Asset {
    url: String,
    checksum: String,
    archive: bool,
}
fn release_asset(release: &Value, tag: &str, asset: &str) -> Result<Asset> {
    ensure!(
        release["tag_name"] == tag && release["prerelease"] != true && release["draft"] != true,
        "배포 버전이 요청과 다릅니다"
    );
    let value = release["assets"]
        .as_array()
        .context("배포 파일 목록이 없습니다")?
        .iter()
        .find(|v| v["name"] == asset)
        .context("이 Mac에 맞는 배포 파일이 없습니다")?;
    let checksum = value["digest"]
        .as_str()
        .and_then(|s| s.strip_prefix("sha256:"))
        .context("배포 파일의 검증 값이 없습니다")?
        .to_owned();
    Ok(Asset {
        url: value["browser_download_url"]
            .as_str()
            .context("다운로드 주소가 없습니다")?
            .into(),
        checksum,
        archive: true,
    })
}
fn asset(provider: Provider, requested: &str, root: &Path, cancel: &AtomicBool) -> Result<Asset> {
    version(requested)?;
    let arm = cfg!(target_arch = "aarch64");
    match provider {
        Provider::Codex => {
            let release = json(
                &format!("https://releases.openai.com/codex/releases/{requested}/release.json"),
                root,
                cancel,
            )?;
            release_asset(
                &release,
                &format!("rust-v{requested}"),
                &format!(
                    "codex-package-{}-apple-darwin.tar.gz",
                    if arm { "aarch64" } else { "x86_64" }
                ),
            )
        }
        Provider::Claude => {
            let platform = if arm { "darwin-arm64" } else { "darwin-x64" };
            let manifest = json(
                &format!("{CLAUDE_RELEASES}/{requested}/manifest.json"),
                root,
                cancel,
            )?;
            ensure!(
                manifest["version"] == requested,
                "Claude 배포 버전이 요청과 다릅니다"
            );
            Ok(Asset {
                url: format!("{CLAUDE_RELEASES}/{requested}/{platform}/claude"),
                checksum: manifest["platforms"][platform]["checksum"]
                    .as_str()
                    .context("Claude 검증 값이 없습니다")?
                    .into(),
                archive: false,
            })
        }
        Provider::Gemini => {
            let release = json(&format!("https://api.github.com/repos/google-antigravity/antigravity-cli/releases/tags/{requested}"), root, cancel)?;
            release_asset(
                &release,
                requested,
                &format!("agy_cli_mac_{}.tar.gz", if arm { "arm64" } else { "x64" }),
            )
        }
    }
}
fn verify(path: &Path, expected: &str) -> Result<()> {
    ensure!(
        expected.len() == 64 && expected.bytes().all(|b| b.is_ascii_hexdigit()),
        "배포 검증 값의 형식이 올바르지 않습니다"
    );
    let mut file = File::open(path)?;
    let mut hash = Sha256::new();
    let mut buffer = [0u8; 65536];
    loop {
        let n = file.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        hash.update(&buffer[..n]);
    }
    ensure!(
        format!("{:x}", hash.finalize()) == expected.to_ascii_lowercase(),
        "다운로드한 파일의 검증 값이 다릅니다. 기존 CLI는 유지됩니다"
    );
    Ok(())
}
fn safe_members(list: &str) -> Result<()> {
    ensure!(!list.is_empty(), "빈 배포 파일입니다");
    for name in list.lines() {
        ensure!(
            !name.is_empty()
                && !Path::new(name).is_absolute()
                && Path::new(name)
                    .components()
                    .all(|p| matches!(p, Component::Normal(_) | Component::CurDir)),
            "배포 파일에 허용하지 않는 경로가 있습니다"
        );
    }
    Ok(())
}
fn find_executable(provider: Provider, root: &Path) -> Result<PathBuf> {
    let names: &[&str] = match provider {
        Provider::Codex => &["bin/codex", "codex/bin/codex", "codex-package/bin/codex"],
        Provider::Claude => &["claude"],
        Provider::Gemini => &["antigravity", "agy"],
    };
    names
        .iter()
        .map(|n| root.join(n))
        .find(|p| p.is_file())
        .context("배포본에서 CLI 실행 파일을 찾지 못했습니다")
}
fn validate_contents(root: &Path) -> Result<()> {
    let root = root.canonicalize()?;
    let mut directories = vec![root.clone()];
    while let Some(directory) = directories.pop() {
        for entry in fs::read_dir(directory)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            if kind.is_symlink() {
                ensure!(
                    entry.path().canonicalize()?.starts_with(&root),
                    "배포 파일의 링크가 설치 폴더 밖을 가리킵니다"
                );
            } else if kind.is_dir() {
                directories.push(entry.path());
            } else {
                ensure!(
                    kind.is_file(),
                    "배포 파일에 지원하지 않는 파일 형식이 있습니다"
                );
            }
        }
    }
    Ok(())
}
fn install(
    provider: Provider,
    requested: &str,
    root: &Path,
    cancel: &AtomicBool,
) -> Result<PathBuf> {
    ensure!(
        provider.supported_cli_versions().contains(&requested),
        "검증하지 않은 CLI 버전입니다"
    );
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(root)?;
    let staging = tempfile::Builder::new()
        .prefix(".download-")
        .tempdir_in(root)?;
    fs::write(staging.path().join(".sitta-cli-owned"), OWNERSHIP)?;
    let package = staging.path().join("package");
    let payload = asset(provider, requested, root, cancel)?;
    fetch(&payload.url, &package, cancel, PACKAGE_LIMIT)?;
    verify(&package, &payload.checksum)?;
    let contents = staging.path().join("contents");
    fs::create_dir(&contents)?;
    if payload.archive {
        let mut list = Command::new("/usr/bin/tar");
        list.arg("-tzf").arg(&package);
        safe_members(std::str::from_utf8(&run(
            list,
            staging.path(),
            cancel,
            30,
            8 * META_LIMIT,
        )?)?)?;
        // bsdtar's default security checks reject symlink traversal. Do not use
        // -P, --insecure or --unlink-first, which would disable those checks.
        let mut extract = Command::new("/usr/bin/tar");
        extract
            .arg("-xzf")
            .arg(&package)
            .arg("--no-same-owner")
            .arg("-C")
            .arg(&contents);
        run(extract, staging.path(), cancel, 120, META_LIMIT)?;
    } else {
        fs::rename(&package, contents.join("claude"))?;
    }
    validate_contents(&contents)?;
    let executable = find_executable(provider, &contents)?;
    ensure!(
        executable
            .canonicalize()?
            .starts_with(contents.canonicalize()?),
        "배포 실행 파일이 설치 폴더 밖을 가리킵니다"
    );
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o700))?;
    ensure!(
        inspect(&executable, provider, cancel)? == requested,
        "다운로드한 CLI의 실제 버전이 다릅니다"
    );
    ensure!(!cancel.load(Ordering::Relaxed), "다운로드가 취소되었습니다");
    let destination = tempfile::Builder::new()
        .prefix(&format!("{}-{requested}-", key(provider)))
        .tempdir_in(root)?;
    fs::write(destination.path().join(".sitta-cli-owned"), OWNERSHIP)?;
    // The target is a fresh directory, so no existing runtime can be overwritten.
    fs::rename(&contents, destination.path().join("release"))?;
    let relative = executable.strip_prefix(&contents)?;
    Ok(destination.keep().join("release").join(relative))
}

mod login;
#[cfg(test)]
mod tests;
