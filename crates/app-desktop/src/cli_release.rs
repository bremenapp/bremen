//! One official release of a provider CLI: where its file comes from, the
//! SHA-256 its vendor publishes, and how the file becomes a runnable copy in
//! a folder Bremen owns. Downloads and archives go through macOS's own
//! `/usr/bin/curl` and `/usr/bin/tar`; nothing here reads or writes the
//! user's own CLI installation.
use anyhow::{bail, ensure, Context, Result};
use app_core::providers::Provider;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::fs;
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

/// Product decision: release metadata is small; a larger answer is refused.
const METADATA_LIMIT: u64 = 4 * 1024 * 1024;
/// Product decision: a CLI file larger than 1 GB is refused.
const FILE_LIMIT: u64 = 1024 * 1024 * 1024;

/// Where release metadata and files come from. Tests point both at local
/// `file://` folders; the app uses the vendors' HTTPS endpoints only.
#[derive(Clone, Debug)]
pub(crate) struct Sources {
    pub claude: String,
    pub codex: String,
    pub https_only: bool,
}
impl Sources {
    pub fn official() -> Self {
        Self {
            claude: "https://downloads.claude.ai/claude-code-releases".into(),
            codex: "https://releases.openai.com/codex".into(),
            https_only: true,
        }
    }
    fn trusted(&self, url: &str) -> bool {
        [&self.claude, &self.codex]
            .iter()
            .any(|base| url.starts_with(&format!("{base}/")))
            && !url.contains(['\n', '\r', '?', '#', ' '])
    }
}

/// The folder name of a provider's copies under `<app data>/clis`.
pub(crate) fn key(provider: Provider) -> &'static str {
    match provider {
        Provider::Claude => "claude",
        Provider::Codex => "codex",
    }
}

/// The runnable file inside one installed version folder.
pub(crate) fn executable(provider: Provider, version_folder: &Path) -> PathBuf {
    match provider {
        Provider::Claude => version_folder.join("claude"),
        // The Codex package finds `codex-path/rg` and its helpers through the
        // `codex-package.json` beside `bin/`.
        Provider::Codex => version_folder.join("bin/codex"),
    }
}

fn claude_platform() -> &'static str {
    if cfg!(target_arch = "aarch64") {
        "darwin-arm64"
    } else {
        "darwin-x64"
    }
}
fn codex_asset() -> &'static str {
    if cfg!(target_arch = "aarch64") {
        "codex-package-aarch64-apple-darwin.tar.gz"
    } else {
        "codex-package-x86_64-apple-darwin.tar.gz"
    }
}

/// Dotted release numbers; `None` for anything else, which never counts as newer.
pub(crate) fn newer(candidate: &str, current: &str) -> bool {
    let parse = |v: &str| -> Option<Vec<u64>> { v.split('.').map(|p| p.parse().ok()).collect() };
    matches!((parse(candidate), parse(current)), (Some(a), Some(b)) if a > b)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Release {
    pub provider: Provider,
    pub version: String,
    pub url: String,
    pub sha256: String,
}

impl Release {
    /// The vendor's newest release. Claude follows `latest`, because the
    /// `stable` channel can trail the version Bremen pins.
    pub fn latest(provider: Provider, sources: &Sources, cancel: &AtomicBool) -> Result<Self> {
        match provider {
            Provider::Claude => {
                let version = String::from_utf8(fetch_small(
                    &format!("{}/latest", sources.claude),
                    sources,
                    cancel,
                )?)?;
                Self::of(provider, version.trim(), sources, cancel)
            }
            Provider::Codex => {
                let release = json(
                    &format!("{}/channels/latest", sources.codex),
                    sources,
                    cancel,
                )?;
                Self::codex(&release, None, sources)
            }
        }
    }

    /// One exact version.
    pub fn of(
        provider: Provider,
        version: &str,
        sources: &Sources,
        cancel: &AtomicBool,
    ) -> Result<Self> {
        ensure!(
            !version.is_empty() && version.split('.').all(|p| p.parse::<u64>().is_ok()),
            "The {} release number is not a version: {version}",
            provider.properties().cli_name
        );
        match provider {
            Provider::Claude => {
                let manifest = json(
                    &format!("{}/{version}/manifest.json", sources.claude),
                    sources,
                    cancel,
                )?;
                let sha256 = manifest["platforms"][claude_platform()]["checksum"]
                    .as_str()
                    .context("The Claude Code release lists no file for this Mac")?;
                Ok(Self {
                    provider,
                    version: version.into(),
                    url: format!("{}/{version}/{}/claude", sources.claude, claude_platform()),
                    sha256: sha256.into(),
                })
            }
            Provider::Codex => {
                let release = json(
                    &format!("{}/releases/{version}/release.json", sources.codex),
                    sources,
                    cancel,
                )?;
                Self::codex(&release, Some(version), sources)
            }
        }
    }

    fn codex(release: &Value, expected: Option<&str>, sources: &Sources) -> Result<Self> {
        let version = release["tag_name"]
            .as_str()
            .and_then(|tag| tag.strip_prefix("rust-v"))
            .context("The Codex release has no version")?;
        if let Some(expected) = expected {
            ensure!(
                version == expected,
                "The Codex release is {version}, not {expected}"
            );
        }
        let asset = release["assets"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|asset| asset["name"] == codex_asset())
            .context("The Codex release lists no package for this Mac")?;
        let sha256 = asset["digest"]
            .as_str()
            .and_then(|digest| digest.strip_prefix("sha256:"))
            .context("The Codex release lists no SHA-256 for its package")?;
        let url = asset["browser_download_url"]
            .as_str()
            .context("The Codex release lists no download address")?;
        ensure!(
            sources.trusted(url),
            "The Codex package is not on OpenAI's release server"
        );
        Ok(Self {
            provider: Provider::Codex,
            version: version.into(),
            url: url.into(),
            sha256: sha256.into(),
        })
    }

    /// The file's size in bytes, when the server says it.
    pub fn size(&self, sources: &Sources, cancel: &AtomicBool) -> Option<u64> {
        if let Some(path) = self.url.strip_prefix("file://") {
            return fs::metadata(path).ok().map(|m| m.len());
        }
        let headers = curl(sources, &self.url, cancel, |command| {
            command.args(["--head", "--max-time", "20"]);
        })
        .ok()?;
        // Redirects print one header block each; the last one is the file's.
        String::from_utf8_lossy(&headers)
            .lines()
            .filter_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.eq_ignore_ascii_case("content-length")
                    .then(|| value.trim().parse().ok())
                    .flatten()
            })
            .next_back()
    }

    /// Download to `target`, calling `progress` with the bytes received so far.
    /// Cancelling stops curl and deletes the partial file.
    pub fn download(
        &self,
        target: &Path,
        sources: &Sources,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(u64),
    ) -> Result<()> {
        ensure!(
            sources.trusted(&self.url),
            "The download is not on the vendor's release server"
        );
        let _ = fs::remove_file(target);
        let mut command = curl_command(sources);
        command
            .args([
                "--max-time",
                "1800",
                "--max-filesize",
                &FILE_LIMIT.to_string(),
            ])
            .arg("--output")
            .arg(target)
            .arg(&self.url);
        let result = watch(command, cancel, Duration::from_secs(1810), || {
            progress(fs::metadata(target).map(|m| m.len()).unwrap_or(0));
        });
        if result.is_err() {
            let _ = fs::remove_file(target);
        }
        result.map(drop)
    }

    /// Check the downloaded file against the vendor's SHA-256 and unpack it
    /// into `destination`, which must not exist yet. Returns the runnable file.
    pub fn install(&self, file: &Path, destination: &Path, cancel: &AtomicBool) -> Result<PathBuf> {
        verify(file, &self.sha256)?;
        ensure!(
            !destination.exists(),
            "{} already exists",
            destination.display()
        );
        let staging = destination.with_file_name(format!(
            ".staging-{}",
            destination
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("copy")
        ));
        let _ = fs::remove_dir_all(&staging);
        fs::create_dir_all(&staging)?;
        let result = (|| {
            match self.provider {
                Provider::Claude => {
                    fs::copy(file, staging.join("claude"))?;
                }
                Provider::Codex => {
                    let mut list = Command::new("/usr/bin/tar");
                    list.arg("-tzf").arg(file);
                    safe_members(std::str::from_utf8(&watch(
                        list,
                        cancel,
                        Duration::from_secs(60),
                        || {},
                    )?)?)?;
                    // bsdtar's default checks refuse links that climb out of the
                    // folder; never pass -P or --insecure.
                    let mut extract = Command::new("/usr/bin/tar");
                    extract
                        .arg("-xzf")
                        .arg(file)
                        .arg("--no-same-owner")
                        .arg("-C")
                        .arg(&staging);
                    watch(extract, cancel, Duration::from_secs(300), || {})?;
                    let manifest: Value =
                        serde_json::from_slice(&fs::read(staging.join("codex-package.json"))?)?;
                    ensure!(
                        manifest["version"] == self.version.as_str(),
                        "The Codex package says it is {}, not {}",
                        manifest["version"],
                        self.version
                    );
                }
            }
            let runnable = executable(self.provider, &staging);
            ensure!(
                fs::symlink_metadata(&runnable).is_ok_and(|m| m.is_file()),
                "The {} release has no runnable file",
                self.provider.properties().cli_name
            );
            fs::set_permissions(&runnable, fs::Permissions::from_mode(0o755))?;
            ensure!(!cancel.load(Ordering::Acquire), "Cancelled");
            fs::rename(&staging, destination)?;
            Ok(executable(self.provider, destination))
        })();
        if result.is_err() {
            let _ = fs::remove_dir_all(&staging);
        }
        result
    }
}

fn verify(path: &Path, expected: &str) -> Result<()> {
    ensure!(
        expected.len() == 64 && expected.bytes().all(|b| b.is_ascii_hexdigit()),
        "The published SHA-256 is not a SHA-256"
    );
    let mut file = fs::File::open(path)?;
    let mut hash = Sha256::new();
    let mut buffer = vec![0u8; 1 << 16];
    loop {
        let n = file.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        hash.update(&buffer[..n]);
    }
    ensure!(
        format!("{:x}", hash.finalize()) == expected.to_ascii_lowercase(),
        "The downloaded file does not match the vendor's SHA-256"
    );
    Ok(())
}

fn safe_members(list: &str) -> Result<()> {
    ensure!(!list.trim().is_empty(), "The archive is empty");
    for name in list.lines() {
        let path = Path::new(name);
        ensure!(
            !name.is_empty()
                && !path.is_absolute()
                && path
                    .components()
                    .all(|c| matches!(c, Component::Normal(_) | Component::CurDir)),
            "The archive holds a path outside its folder: {name}"
        );
    }
    Ok(())
}

fn curl_command(sources: &Sources) -> Command {
    let mut command = Command::new("/usr/bin/curl");
    command.args([
        "-q",
        "--fail",
        "--silent",
        "--show-error",
        "--location",
        "--connect-timeout",
        "15",
        "--user-agent",
        "Bremen",
    ]);
    if sources.https_only {
        command.args(["--proto", "=https", "--proto-redir", "=https"]);
    }
    command
}

fn curl(
    sources: &Sources,
    url: &str,
    cancel: &AtomicBool,
    configure: impl FnOnce(&mut Command),
) -> Result<Vec<u8>> {
    ensure!(
        sources.trusted(url),
        "The address is not on the vendor's release server"
    );
    let mut command = curl_command(sources);
    configure(&mut command);
    command.arg(url);
    let output = watch(command, cancel, Duration::from_secs(40), || {})?;
    ensure!(
        output.len() as u64 <= METADATA_LIMIT,
        "The release server's answer is too large"
    );
    Ok(output)
}

fn fetch_small(url: &str, sources: &Sources, cancel: &AtomicBool) -> Result<Vec<u8>> {
    // Only here: curl applies --max-filesize to a HEAD answer's
    // Content-Length too, which would hide the size of the file itself.
    curl(sources, url, cancel, |command| {
        command.args([
            "--max-time",
            "30",
            "--max-filesize",
            &METADATA_LIMIT.to_string(),
        ]);
    })
}

fn json(url: &str, sources: &Sources, cancel: &AtomicBool) -> Result<Value> {
    serde_json::from_slice(&fetch_small(url, sources, cancel)?)
        .with_context(|| format!("The release server's answer is not JSON: {url}"))
}

/// Kills the child's process group if the run ends early.
struct Running(Option<Child>);
impl Drop for Running {
    fn drop(&mut self) {
        if let Some(child) = &mut self.0 {
            // SAFETY: kill takes no pointers; the group was created for this child.
            unsafe { libc::kill(-(child.id() as i32), libc::SIGKILL) };
            let _ = child.wait();
        }
    }
}

/// Run a utility to completion, calling `tick` every 200 ms. Returns stdout.
fn watch(
    mut command: Command,
    cancel: &AtomicBool,
    limit: Duration,
    mut tick: impl FnMut(),
) -> Result<Vec<u8>> {
    let mut out = tempfile_in_tmp("out")?;
    let err = tempfile_in_tmp("err")?;
    command
        .stdin(Stdio::null())
        .stdout(out.1.try_clone()?)
        .stderr(err.1.try_clone()?)
        .process_group(0);
    let mut running = Running(Some(
        command.spawn().context("Could not start a macOS utility")?,
    ));
    let child = running.0.as_mut().expect("The child was just stored");
    let deadline = Instant::now() + limit;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        tick();
        if cancel.load(Ordering::Acquire) {
            bail!("Cancelled");
        }
        ensure!(Instant::now() < deadline, "The download took too long");
        thread::sleep(Duration::from_millis(200));
    };
    running.0.take();
    tick();
    let stdout = fs::read(&out.0)?;
    if !status.success() {
        let message = fs::read_to_string(&err.0).unwrap_or_default();
        let message = message.trim().lines().last().unwrap_or("").to_owned();
        let _ = fs::remove_file(&out.0);
        let _ = fs::remove_file(&err.0);
        bail!(
            "{}",
            if message.is_empty() {
                format!("The download stopped ({status})")
            } else {
                message
            }
        );
    }
    out.1 = fs::File::open("/dev/null")?;
    let _ = fs::remove_file(&out.0);
    let _ = fs::remove_file(&err.0);
    Ok(stdout)
}

fn tempfile_in_tmp(kind: &str) -> Result<(PathBuf, fs::File)> {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let path = std::env::temp_dir().join(format!(
        "bremen-cli-{}-{}-{kind}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)?;
    Ok((path, file))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn versions_compare_by_number_and_reject_other_text() {
        assert!(newer("2.1.340", "2.1.335"));
        assert!(newer("0.174.0", "0.173.0"));
        assert!(!newer("2.1.335", "2.1.335"));
        assert!(!newer("2.1.99", "2.1.335"));
        assert!(!newer("latest", "2.1.335"));
    }

    #[test]
    fn archives_with_paths_outside_their_folder_are_refused() {
        assert!(safe_members("bin/codex\ncodex-package.json\n").is_ok());
        assert!(safe_members("../codex").is_err());
        assert!(safe_members("/usr/bin/codex").is_err());
        assert!(safe_members("").is_err());
    }

    #[test]
    fn a_file_whose_hash_differs_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("claude");
        fs::write(&file, b"hello").unwrap();
        let hello = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824";
        assert!(verify(&file, hello).is_ok());
        assert!(verify(&file, &"0".repeat(64)).is_err());
        assert!(verify(&file, "not-a-hash").is_err());
    }
}
