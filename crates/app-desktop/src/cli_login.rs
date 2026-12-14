//! Whether Bremen's copy of a CLI finds a sign-in on this Mac, before the CLI
//! is connected. It runs the CLI's own status command (`claude auth status`,
//! `codex login status`), which reads the existing login without calling a
//! model; Bremen reads no credentials itself. Each copy is read once on its
//! own thread, and again after a sign-in starts.
use app_core::providers::Provider;
use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

/// Product decision: a status command that has not answered in 30 seconds
/// is stopped. A copy's first launch alone can take several seconds while
/// macOS checks the new file.
const STATUS_WAIT: Duration = Duration::from_secs(30);
/// Product decision: a copy whose status cannot be read is tried three times,
/// then its line keeps the copy's version.
const STATUS_TRIES: u32 = 3;

/// What the copy's status command says.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct Login {
    pub signed_in: bool,
    /// Claude Code's account email; Codex names none.
    pub account: Option<String>,
    /// Claude Code's subscription ("max"); Codex names none.
    pub plan: Option<String>,
}

struct Entry {
    executable: PathBuf,
    login: Option<Login>,
    running: bool,
    failures: u32,
}

#[derive(Default)]
pub(crate) struct CliLogins {
    entries: Arc<Mutex<BTreeMap<Provider, Entry>>>,
}

impl CliLogins {
    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<Provider, Entry>> {
        self.entries
            .lock()
            .expect("Login state must not be used after a panicking read")
    }

    /// The last reading of `provider`'s copy, if one finished.
    pub fn get(&self, provider: Provider) -> Option<Login> {
        self.lock().get(&provider).and_then(|e| e.login.clone())
    }

    /// Read `executable`'s sign-in unless it was read or is being read.
    pub fn read(&self, provider: Provider, executable: &Path) {
        {
            let mut entries = self.lock();
            let entry = entries.entry(provider).or_insert_with(|| Entry {
                executable: executable.to_path_buf(),
                login: None,
                running: false,
                failures: 0,
            });
            if entry.executable != executable {
                *entry = Entry {
                    executable: executable.to_path_buf(),
                    login: None,
                    running: false,
                    failures: 0,
                };
            }
            if entry.running || entry.login.is_some() || entry.failures >= STATUS_TRIES {
                return;
            }
            entry.running = true;
        }
        let entries = self.entries.clone();
        let executable = executable.to_path_buf();
        thread::spawn(move || {
            let login = status(provider, &executable);
            if let Some(entry) = entries
                .lock()
                .expect("Login state must not be used after a panicking read")
                .get_mut(&provider)
                .filter(|e| e.executable == executable)
            {
                entry.running = false;
                match login {
                    Some(login) => entry.login = Some(login),
                    None => entry.failures += 1,
                }
            }
            crate::bridge::changed();
        });
    }

    /// Read `provider` again at the next `read`, as after a sign-in.
    pub fn busy_for(&self, provider: Provider) -> bool {
        self.lock()
            .get(&provider)
            .is_some_and(|entry| entry.running)
    }

    pub fn forget(&self, provider: Provider) {
        self.lock().remove(&provider);
    }
}

fn status(provider: Provider, executable: &Path) -> Option<Login> {
    let args: &[&str] = match provider {
        Provider::Claude => &["auth", "status"],
        Provider::Codex => &["login", "status"],
    };
    let mut child = Command::new(executable)
        .args(args)
        .env(app_core::providers::AUTOUPDATER, "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .ok()?;
    let deadline = Instant::now() + STATUS_WAIT;
    let exit = loop {
        match child.try_wait() {
            Ok(Some(exit)) => break exit,
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(50)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    };
    // Codex writes its status to stderr, Claude Code to stdout.
    let mut output = String::new();
    std::io::Read::read_to_string(&mut child.stdout.take()?, &mut output).ok()?;
    let mut stderr = String::new();
    std::io::Read::read_to_string(&mut child.stderr.take()?, &mut stderr).ok()?;
    let text = match provider {
        Provider::Claude => output,
        Provider::Codex => output + &stderr,
    };
    let login = parse(provider, exit.success(), &text);
    app_core::diagnostic!(
        "cli login",
        "{provider:?} status: signed in {:?}",
        login.as_ref().map(|l| l.signed_in)
    );
    login
}

fn parse(provider: Provider, success: bool, stdout: &str) -> Option<Login> {
    match provider {
        Provider::Claude => {
            let status: Value = serde_json::from_str(stdout).ok()?;
            let text = |key: &str| status[key].as_str().map(str::to_owned);
            Some(Login {
                signed_in: status["loggedIn"].as_bool()?,
                account: text("email"),
                plan: text("subscriptionType"),
            })
        }
        Provider::Codex => Some(Login {
            signed_in: success && stdout.trim_start().starts_with("Logged in"),
            account: None,
            plan: None,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// A CLI whose status command prints `script`'s output.
    fn cli(dir: &Path, script: &str) -> PathBuf {
        let path = dir.join("cli");
        std::fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[test]
    fn each_clis_own_status_command_reads_as_a_sign_in() {
        let dir = tempfile::tempdir().unwrap();
        let claude = cli(
            dir.path(),
            r#"[ "$1 $2" = "auth status" ] && echo '{"loggedIn":true,"email":"a@b.c","subscriptionType":"max"}'"#,
        );
        assert_eq!(
            status(Provider::Claude, &claude),
            Some(Login {
                signed_in: true,
                account: Some("a@b.c".into()),
                plan: Some("max".into()),
            })
        );
        // Codex answers on stderr and names no account.
        let codex = cli(
            dir.path(),
            r#"[ "$1 $2" = "login status" ] && echo 'Logged in using ChatGPT' >&2"#,
        );
        assert_eq!(
            status(Provider::Codex, &codex).map(|l| l.signed_in),
            Some(true)
        );
        let codex = cli(dir.path(), "echo 'Not logged in' >&2; exit 1");
        assert_eq!(
            status(Provider::Codex, &codex).map(|l| l.signed_in),
            Some(false)
        );
        let claude = cli(dir.path(), r#"echo '{"loggedIn":false}'; exit 1"#);
        assert_eq!(
            status(Provider::Claude, &claude).map(|l| l.signed_in),
            Some(false)
        );
        // Output Bremen cannot read leaves the line as it was.
        let claude = cli(dir.path(), "echo oops");
        assert_eq!(status(Provider::Claude, &claude), None);
    }
}
