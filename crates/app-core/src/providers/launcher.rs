use crate::login_shell::login_shell;
use crate::supervisor::ProcessCommand;
use anyhow::{Context, Result};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::Read;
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
/// Read as bytes: a startup banner that is not UTF-8 must not hide the line.
fn parsed(out: &[u8]) -> Option<OsString> {
    use std::os::unix::ffi::OsStrExt;
    let marker = MARKER.as_bytes();
    let start = out.windows(marker.len()).position(|w| w == marker)? + marker.len();
    let rest = out[start..].strip_prefix(b"\n")?;
    // Only a whole line: more of the PATH may still be on its way.
    let path = rest[..rest.iter().position(|&b| b == b'\n')?].trim_ascii();
    (!path.is_empty()
        && path
            .split(|&b| b == b':')
            .all(|entry| entry.starts_with(b"/")))
    .then(|| OsStr::from_bytes(path).to_owned())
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

/// The temporary folder every CLI gets, with no symbolic link left in it.
/// Codex 0.169.0 makes `$TMPDIR` a writable root of a writing role and
/// refuses to start a thread when that root passes through a link. An
/// inherited value that is not an existing absolute folder falls back to the
/// user's macOS temporary folder, resolved the same way, then to `/tmp`.
fn temporary_directory(inherited: Option<&OsStr>) -> PathBuf {
    let resolved = |path: PathBuf| {
        Some(path)
            .filter(|path| path.is_absolute())
            .and_then(|path| path.canonicalize().ok())
            .filter(|path| path.is_dir())
    };
    inherited
        .map(PathBuf::from)
        .and_then(resolved)
        .or_else(|| user_temporary_directory().and_then(resolved))
        .unwrap_or_else(|| "/private/tmp".into())
}

/// The per-user folder macOS gives a process without `TMPDIR`.
fn user_temporary_directory() -> Option<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    let mut buffer = vec![0u8; libc::PATH_MAX as usize];
    // SAFETY: the buffer is live and its length is passed with it.
    let length = unsafe {
        libc::confstr(
            libc::_CS_DARWIN_USER_TEMP_DIR,
            buffer.as_mut_ptr().cast(),
            buffer.len(),
        )
    };
    // The length counts the terminating NUL; 0 means no value.
    if length == 0 || length > buffer.len() {
        return None;
    }
    buffer.truncate(length - 1);
    Some(OsString::from_vec(buffer).into())
}

/// GUI launches may omit the selected Node installation from PATH. Keep the
/// launcher's own runtime available to both metadata and execution
/// subprocesses. Every CLI also gets the resolved [`temporary_directory`] and,
/// when the app has none, a UTF-8 character locale.
pub(crate) fn command(executable: &Path) -> Result<ProcessCommand> {
    let mut command = ProcessCommand::new(executable.into());
    if let Some((name, value)) = crate::login_shell::character_locale() {
        command.env.insert(name.into(), value.into());
    }
    command.env.insert(
        "TMPDIR".into(),
        temporary_directory(std::env::var_os("TMPDIR").as_deref()).into(),
    );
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
    fn a_banner_that_is_not_utf8_does_not_hide_the_shell_path() {
        assert_eq!(
            super::parsed(b"caf\xe9\n__APP_SHELL_PATH__\n/opt/tools/bin:/usr/bin\n"),
            Some("/opt/tools/bin:/usr/bin".into())
        );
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
    fn the_temporary_folder_has_no_link_left_in_it() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().canonicalize().unwrap().join("target");
        std::fs::create_dir(&target).unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert_eq!(super::temporary_directory(Some(link.as_os_str())), target);
        // The macOS default passes through the /var link.
        let user = super::user_temporary_directory().unwrap();
        assert!(user.starts_with("/var/folders"));
        let resolved = super::temporary_directory(Some(user.as_os_str()));
        assert!(resolved.starts_with("/private/var/folders"));
        // A value that is not an existing absolute folder falls back to it.
        let file = target.join("file");
        std::fs::write(&file, "").unwrap();
        let missing = dir.path().join("missing");
        for unusable in [
            None,
            Some(OsStr::new("")),
            Some(OsStr::new("relative")),
            Some(missing.as_os_str()),
            Some(file.as_os_str()),
        ] {
            assert_eq!(super::temporary_directory(unusable), resolved);
        }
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
