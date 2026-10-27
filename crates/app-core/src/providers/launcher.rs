use crate::supervisor::ProcessCommand;
use anyhow::{Context, Result};
use std::ffi::{CStr, OsStr, OsString};
use std::fs;
use std::io::Read;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

const MARKER: &str = "__APP_SHELL_PATH__";

/// An app opened from Finder or the Dock starts with launchd's minimal PATH,
/// not the one the user's terminal builds from shell startup files, so the
/// CLIs and the commands their roles run would find other tools than the
/// terminal does. The user's interactive login shell is read once; the
/// inherited PATH follows it. Launched from a shell, the app already has that
/// shell's PATH. A shell that does not answer in time leaves the inherited one.
pub fn user_path() -> &'static OsStr {
    static PATH: OnceLock<OsString> = OnceLock::new();
    PATH.get_or_init(|| {
        let inherited = std::env::var_os("PATH").unwrap_or_default();
        if std::env::var_os("SHLVL").is_some() {
            return inherited;
        }
        match shell_path(&login_shell(), Duration::from_secs(5)) {
            Some(resolved) => merged(&resolved, &inherited),
            None => inherited,
        }
    })
}

fn login_shell() -> PathBuf {
    // The account's shell, as Terminal opens it; $SHELL is often unset for apps.
    if let Some(shell) = account_shell() {
        if shell.is_absolute() && shell.exists() {
            return shell;
        }
    }
    std::env::var_os("SHELL")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| "/bin/zsh".into())
}

fn account_shell() -> Option<PathBuf> {
    // The reentrant API keeps account data in this call's buffer; getpwuid's
    // shared buffer can be overwritten by another thread. std has no equivalent.
    let mut buffer = vec![0u8; 1024];
    loop {
        let mut entry = std::mem::MaybeUninit::<libc::passwd>::uninit();
        let mut result = std::ptr::null_mut();
        // SAFETY: entry, result and buffer are live writable allocations. The
        // buffer size matches its allocation and getuid has no preconditions.
        let error = unsafe {
            libc::getpwuid_r(
                libc::getuid(),
                entry.as_mut_ptr(),
                buffer.as_mut_ptr().cast(),
                buffer.len(),
                &mut result,
            )
        };
        if error == libc::ERANGE {
            buffer.resize(buffer.len().checked_mul(2)?, 0);
            continue;
        }
        if error != 0 || result.is_null() {
            return None;
        }
        // SAFETY: success with a non-null result initializes entry; pw_shell
        // points into buffer, which remains alive until the path is copied.
        let shell = unsafe { CStr::from_ptr((*result).pw_shell) };
        return Some(PathBuf::from(OsStr::from_bytes(shell.to_bytes())));
    }
}

fn shell_path(shell: &Path, limit: Duration) -> Option<OsString> {
    let mut child = Command::new(shell)
        .args(["-i", "-l", "-c"])
        .arg(format!("echo {MARKER}; /usr/bin/printenv PATH"))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let found = path_from_output(child.stdout.take()?, limit);
    // Only the shell: a new process group would escape the supervision of a
    // check that runs this code, and helpers can't hold the answer back.
    let _ = child.kill();
    let _ = child.wait();
    found
}

fn path_from_output(mut stdout: impl Read + Send + 'static, limit: Duration) -> Option<OsString> {
    // A startup file may leave a helper holding the pipe after the shell
    // exits, so the answer is taken as soon as its line arrives.
    let (sent, received) = std::sync::mpsc::sync_channel(1);
    std::thread::spawn(move || {
        let mut chunk = [0; 8192];
        while let Ok(n) = stdout.read(&mut chunk) {
            if n == 0 || sent.send(chunk[..n].to_vec()).is_err() {
                break;
            }
        }
    });
    let deadline = Instant::now() + limit;
    let mut out = Vec::new();
    loop {
        if let Some(path) = parsed(&out) {
            break Some(path);
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break None;
        }
        // EOF closes the channel after queued bytes have been read. Checking
        // child exit with try_recv here could consume and discard the answer.
        match received.recv_timeout(left) {
            Ok(chunk) => out.extend(chunk),
            Err(_) => break None,
        }
    }
}

/// The line after the marker, when every entry in it is an absolute path.
fn parsed(out: &[u8]) -> Option<OsString> {
    let text = std::str::from_utf8(out).ok()?;
    let start = text.find(MARKER)? + MARKER.len();
    let rest = text[start..].strip_prefix('\n')?;
    // Only a whole line: more of the PATH may still be on its way.
    let path = rest.split_once('\n')?.0.trim();
    (!path.is_empty() && path.split(':').all(|entry| entry.starts_with('/'))).then(|| path.into())
}

/// The shell's PATH first, then inherited entries it does not already hold.
fn merged(resolved: &OsStr, inherited: &OsStr) -> OsString {
    let mut seen = std::collections::HashSet::new();
    let entries: Vec<_> = std::env::split_paths(resolved)
        .chain(std::env::split_paths(inherited))
        .filter(|p| !p.as_os_str().is_empty() && seen.insert(p.clone()))
        .collect();
    std::env::join_paths(entries).unwrap_or_else(|_| resolved.to_owned())
}

fn node_directory(executable: &Path) -> Option<PathBuf> {
    let mut launcher = executable.to_path_buf();
    // Check each launcher location before following it: npm's final script is
    // inside node_modules, while its executable Node companion is in bin.
    for _ in 0..40 {
        let directory = launcher.parent()?;
        if fs::metadata(directory.join("node"))
            .is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
        {
            return Some(directory.to_path_buf());
        }
        let target = fs::read_link(&launcher).ok()?;
        launcher = if target.is_absolute() {
            target
        } else {
            directory.join(target)
        };
    }
    None
}

/// GUI launches may omit the selected Node installation from PATH. Keep the
/// launcher's own runtime available to both metadata and execution subprocesses.
pub(crate) fn command(executable: &Path) -> Result<ProcessCommand> {
    let mut command = ProcessCommand::new(executable.into());
    let user = user_path();
    let paths: Vec<PathBuf> = node_directory(executable)
        .into_iter()
        .chain(std::env::split_paths(user))
        .collect();
    let mut seen = std::collections::HashSet::new();
    command.env.insert(
        "PATH".into(),
        std::env::join_paths(paths.into_iter().filter(|p| seen.insert(p.clone())))
            .context("Could not create the CLI runtime search path")?,
    );
    Ok(command)
}

#[cfg(test)]
mod path_tests {
    use super::*;

    fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
        let path = dir.join(name);
        crate::test_support::fixture_cache::script(&path, &format!("#!/bin/sh\n{body}\n")).unwrap();
        path
    }

    #[test]
    fn the_shell_path_comes_after_startup_noise_and_leads_the_inherited_one() {
        let dir = tempfile::tempdir().unwrap();
        let shell = script(
            dir.path(),
            "shell",
            "echo welcome; echo __APP_SHELL_PATH__; echo /opt/tools/bin:/usr/bin",
        );
        // This checks the reply, not process scheduling latency under a loaded suite.
        let resolved = super::shell_path(&shell, Duration::from_secs(30)).unwrap();
        assert_eq!(resolved, "/opt/tools/bin:/usr/bin");
        assert_eq!(
            super::merged(&resolved, OsStr::new("/usr/bin:/bin")),
            "/opt/tools/bin:/usr/bin:/bin"
        );
        assert_eq!(super::parsed(b"__APP_SHELL_PATH__\nnot a path\n"), None);
        assert_eq!(super::parsed(b"no marker\n"), None);
    }

    #[test]
    fn an_open_output_pipe_does_not_delay_the_answer() {
        use std::io::Write;
        use std::os::unix::net::UnixStream;

        let (mut writer, reader) = UnixStream::pair().unwrap();
        writer
            .write_all(b"__APP_SHELL_PATH__\n/opt/tools/bin\n")
            .unwrap();
        // Keeping the writer open withholds EOF, as a startup helper would.
        let resolved = super::path_from_output(reader, Duration::from_secs(30));
        drop(writer);
        assert_eq!(resolved, Some("/opt/tools/bin".into()));
    }

    #[test]
    fn a_shell_that_hangs_or_fails_leaves_the_inherited_path() {
        let dir = tempfile::tempdir().unwrap();
        let hang = script(dir.path(), "hang", "sleep 30");
        let started = Instant::now();
        assert_eq!(super::shell_path(&hang, Duration::from_millis(300)), None);
        assert!(started.elapsed() < Duration::from_secs(5));
        let fail = script(dir.path(), "fail", "echo nothing; exit 1");
        assert_eq!(super::shell_path(&fail, Duration::from_secs(5)), None);
    }
}
