use crate::supervisor::ProcessCommand;
use anyhow::{Context, Result};
use std::{
    ffi::{CStr, OsStr, OsString},
    fs,
    io::Read,
    os::unix::{ffi::OsStrExt, fs::PermissionsExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::OnceLock,
    time::{Duration, Instant},
};

const MARKER: &str = "__BREMEN_PATH__";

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
    let entry = unsafe { libc::getpwuid(libc::getuid()) };
    if !entry.is_null() {
        let shell = unsafe { CStr::from_ptr((*entry).pw_shell) };
        let shell = Path::new(OsStr::from_bytes(shell.to_bytes()));
        if shell.is_absolute() && shell.exists() {
            return shell.to_path_buf();
        }
    }
    std::env::var_os("SHELL")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| "/bin/zsh".into())
}

fn shell_path(shell: &Path, limit: Duration) -> Option<OsString> {
    let mut command = Command::new(shell);
    command
        .args(["-i", "-l", "-c"])
        .arg(format!("echo {MARKER}; /usr/bin/printenv PATH"));
    probe_path(&mut command, limit)
}

fn probe_path(command: &mut Command, limit: Duration) -> Option<OsString> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    // A startup file may leave a helper holding the pipe after the shell
    // exits, so the answer is taken as soon as its line arrives.
    let (sent, received) = std::sync::mpsc::channel();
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
    let found = loop {
        if let Some(path) = parsed(&out) {
            break Some(path);
        }
        let left = deadline.saturating_duration_since(Instant::now());
        match received.recv_timeout(left.min(Duration::from_millis(50))) {
            Ok(chunk) => out.extend(chunk),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) if !left.is_zero() => {
                if matches!(child.try_wait(), Ok(Some(_))) && received.try_recv().is_err() {
                    // Exited without the line, and nothing more is coming soon.
                    std::thread::sleep(Duration::from_millis(50));
                    match received.try_recv() {
                        Ok(chunk) => out.extend(chunk),
                        Err(_) => break parsed(&out),
                    }
                }
            }
            _ => break None,
        }
    };
    // Only the shell: a new process group would escape the supervision of a
    // check that runs this code, and helpers can't hold the answer back.
    let _ = child.kill();
    let _ = child.wait();
    found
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
    let mut command = ProcessCommand::new(executable);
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
        fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[test]
    fn the_shell_path_comes_after_startup_noise_and_leads_the_inherited_one() {
        let dir = tempfile::tempdir().unwrap();
        let shell = script(
            dir.path(),
            "shell",
            "echo welcome; echo __BREMEN_PATH__; echo /opt/tools/bin:/usr/bin",
        );
        let resolved =
            probe_path(Command::new("/bin/sh").arg(&shell), Duration::from_secs(5)).unwrap();
        assert_eq!(resolved, "/opt/tools/bin:/usr/bin");
        assert_eq!(
            merged(&resolved, OsStr::new("/usr/bin:/bin")),
            "/opt/tools/bin:/usr/bin:/bin"
        );
        assert_eq!(parsed(b"__BREMEN_PATH__\nnot a path\n"), None);
        assert_eq!(parsed(b"no marker\n"), None);
    }

    #[test]
    fn a_helper_holding_the_pipe_does_not_delay_the_answer() {
        let dir = tempfile::tempdir().unwrap();
        let shell = script(
            dir.path(),
            "shell",
            r#"(
                : > "$0.ready"
                while [ ! -f "$0.release" ]; do /bin/sleep 0.01; done
                : > "$0.ended"
            ) &
            while [ ! -f "$0.ready" ]; do /bin/sleep 0.01; done
            echo __BREMEN_PATH__; echo /opt/tools/bin"#,
        );
        let resolved = probe_path(Command::new("/bin/sh").arg(&shell), Duration::from_secs(5));
        // The helper still holds stdout open. Waiting for EOF would return no
        // path at the deadline, irrespective of how busy the machine is.
        let held_open =
            shell.with_extension("ready").exists() && !shell.with_extension("ended").exists();
        // Release the fixture before asserting, including a failed observation.
        fs::write(shell.with_extension("release"), "").unwrap();
        let cleanup = Instant::now() + Duration::from_secs(60);
        while !shell.with_extension("ended").exists() && Instant::now() < cleanup {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            shell.with_extension("ended").exists(),
            "helper did not exit"
        );
        assert!(
            held_open,
            "helper must hold the pipe until after the answer"
        );
        assert_eq!(resolved.as_deref(), Some(OsStr::new("/opt/tools/bin")));
    }

    #[test]
    fn a_shell_that_hangs_or_fails_leaves_the_inherited_path() {
        let dir = tempfile::tempdir().unwrap();
        let hang = script(dir.path(), "hang", "sleep 30");
        let started = Instant::now();
        assert_eq!(
            probe_path(
                Command::new("/bin/sh").arg(&hang),
                Duration::from_millis(300)
            ),
            None
        );
        assert!(started.elapsed() < Duration::from_secs(5));
        let fail = script(dir.path(), "fail", "echo nothing; exit 1");
        assert_eq!(
            probe_path(Command::new("/bin/sh").arg(&fail), Duration::from_secs(5)),
            None
        );
    }
}
