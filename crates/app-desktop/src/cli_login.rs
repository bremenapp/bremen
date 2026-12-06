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

/// Product decision: a status command that has not answered in 10 seconds
/// is stopped, and the line stays as it was.
const STATUS_WAIT: Duration = Duration::from_secs(10);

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
            if entries
                .get(&provider)
                .is_some_and(|e| e.executable == executable)
            {
                return;
            }
            entries.insert(
                provider,
                Entry {
                    executable: executable.to_path_buf(),
                    login: None,
                },
            );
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
                entry.login = login;
            }
            crate::bridge::changed();
        });
    }

    /// Read `provider` again at the next `read`, as after a sign-in.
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
        .stderr(Stdio::null())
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
    let mut stdout = String::new();
    std::io::Read::read_to_string(&mut child.stdout.take()?, &mut stdout).ok()?;
    let login = parse(provider, exit.success(), &stdout);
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

    #[test]
    fn each_clis_status_reads_as_a_sign_in_line() {
        let claude = r#"{"loggedIn":true,"authMethod":"claude.ai","email":"a@b.c","subscriptionType":"max"}"#;
        assert_eq!(
            parse(Provider::Claude, true, claude),
            Some(Login {
                signed_in: true,
                account: Some("a@b.c".into()),
                plan: Some("max".into()),
            })
        );
        assert_eq!(
            parse(Provider::Claude, false, r#"{"loggedIn":false}"#).map(|l| l.signed_in),
            Some(false)
        );
        assert_eq!(parse(Provider::Claude, true, "not json"), None);
        assert_eq!(
            parse(Provider::Codex, true, "Logged in using ChatGPT\n").map(|l| l.signed_in),
            Some(true)
        );
        assert_eq!(
            parse(Provider::Codex, false, "Not logged in\n").map(|l| l.signed_in),
            Some(false)
        );
    }
}
