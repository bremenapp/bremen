//! Run a CLI's own sign-in for one account and say when it ends. The CLI
//! opens the browser and keeps the credentials; Bremen reads none of its
//! output, so no URL, code or password passes through the app. One sign-in
//! runs at a time, and the host checks the account again once it succeeds.
use anyhow::{ensure, Context, Result};
use app_core::providers::{Client, Provider};
use app_core::supervisor;
use serde::Serialize;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

// Product decision: a sign-in left open in the browser ends after 10 minutes,
// so a forgotten one does not keep the CLI waiting for a callback.
const SIGN_IN_WAIT: Duration = Duration::from_secs(600);

/// The sign-in under way, or the last one that failed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(super) struct Progress {
    pub provider: Provider,
    /// The saved account signing in again; none for a CLI not yet connected.
    pub account: Option<String>,
    /// A new account signing in to its own profile (Add account).
    pub adding: bool,
    pub running: bool,
    /// Why the last sign-in ended without signing in.
    pub error: Option<String>,
}

/// A sign-in the CLI finished; the host checks this account next.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct SignedIn {
    pub provider: Provider,
    pub account: Option<String>,
    /// The new profile an added account signed in to; none for a saved
    /// account or the CLI's default login.
    pub profile: Option<PathBuf>,
}

struct Running {
    child: Child,
    provider: Provider,
    account: Option<String>,
    profile: Option<PathBuf>,
    deadline: Instant,
}

#[derive(Default)]
pub(super) struct SignIn {
    running: Option<Running>,
    failed: Option<Progress>,
}

impl SignIn {
    pub fn busy_for(&self, provider: Provider) -> bool {
        self.running
            .as_ref()
            .is_some_and(|run| run.provider == provider)
    }
    pub fn busy(&self) -> bool {
        self.running.is_some()
    }

    /// The profile of the provider's Add account sign-in under way.
    pub fn adding(&self, provider: Provider) -> Option<PathBuf> {
        self.running
            .as_ref()
            .filter(|r| r.provider == provider && r.account.is_none())
            .and_then(|r| r.profile.clone())
    }

    pub fn progress(&self) -> Option<Progress> {
        match &self.running {
            Some(running) => Some(Progress {
                provider: running.provider,
                account: running.account.clone(),
                adding: running.account.is_none() && running.profile.is_some(),
                running: true,
                error: None,
            }),
            None => self.failed.clone(),
        }
    }

    /// Start `client`'s CLI sign-in in its own process group, with no input
    /// and its output discarded. The same account's sign-in asked again
    /// starts over, so the CLI opens the browser again (Open again).
    pub fn start(&mut self, client: &Client, workspace: &Path) -> Result<()> {
        if let Some(running) = &self.running {
            ensure!(
                running.provider == client.provider
                    && running.account == client.account
                    && running.profile == client.profile,
                "Finish the sign-in in your browser first"
            );
            self.stop()?;
            self.running = None;
        }
        let spec = client.sign_in_command()?;
        let mut command = Command::new(&spec.program);
        command
            .args(&spec.args)
            .envs(&spec.env)
            .current_dir(workspace)
            .process_group(0)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        for name in &spec.env_remove {
            command.env_remove(name);
        }
        let child = command
            .spawn()
            .context("Could not start the CLI's sign-in")?;
        self.failed = None;
        self.running = Some(Running {
            child,
            provider: client.provider,
            account: client.account.clone(),
            profile: client.profile.clone(),
            deadline: Instant::now() + SIGN_IN_WAIT,
        });
        Ok(())
    }

    /// The finished sign-in, once its CLI exits successfully. A failed or
    /// timed-out one is kept as the provider's failure instead.
    pub fn poll(&mut self) -> Option<SignedIn> {
        let running = self.running.as_ref()?;
        let error = match supervisor::peek_exit(&running.child) {
            Ok(Some(status)) if status.success() => None,
            Ok(Some(_)) => Some(format!(
                "{} didn't finish signing in.",
                running.provider.properties().cli_name
            )),
            Ok(None) if Instant::now() >= running.deadline => Some("Sign-in timed out.".to_owned()),
            Ok(None) => return None,
            Err(error) => Some(format!("{error:#}")),
        };
        // The CLI's leftover children (a callback server) go with it.
        if let Err(stopped) = self.stop() {
            self.failed = self.progress().map(|progress| Progress {
                running: false,
                error: Some(format!("{stopped:#}")),
                ..progress
            });
            return None;
        }
        let running = self.running.take()?;
        match error {
            None => Some(SignedIn {
                provider: running.provider,
                account: running.account,
                profile: running.profile,
            }),
            Some(error) => {
                self.failed = Some(Progress {
                    provider: running.provider,
                    adding: running.account.is_none() && running.profile.is_some(),
                    account: running.account,
                    running: false,
                    error: Some(error),
                });
                None
            }
        }
    }

    /// Stop the provider's sign-in. Its failure line goes too.
    pub fn cancel(&mut self, provider: Provider) -> Result<()> {
        if self.failed.as_ref().is_some_and(|f| f.provider == provider) {
            self.failed = None;
        }
        if self
            .running
            .as_ref()
            .is_some_and(|r| r.provider == provider)
        {
            self.stop()?;
            self.running = None;
        }
        Ok(())
    }

    /// The host failed a sign-in after the CLI finished it.
    pub fn fail(&mut self, signed_in: SignedIn, error: &anyhow::Error) {
        self.failed = Some(Progress {
            provider: signed_in.provider,
            adding: signed_in.account.is_none() && signed_in.profile.is_some(),
            account: signed_in.account,
            running: false,
            error: Some(format!("{error:#}")),
        });
    }

    /// Stop the running sign-in's process group and reap it. On failure the
    /// child stays owned, so shutdown can try again.
    pub fn stop(&mut self) -> Result<()> {
        if let Some(running) = &mut self.running {
            supervisor::stop_utility_child(&mut running.child)?;
        }
        Ok(())
    }
}

impl Drop for SignIn {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    fn cli(dir: &Path, body: &str) -> Result<Client> {
        let path = dir.join("codex");
        fs::write(&path, format!("#!/bin/sh\n{body}\n"))?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755))?;
        let mut client = Client::new(Provider::Codex, path);
        client.profile = Some(dir.join("profile"));
        client.account = Some("saved".into());
        Ok(client)
    }

    fn finish(sign_in: &mut SignIn) -> Option<SignedIn> {
        let deadline = Instant::now() + Duration::from_secs(10);
        while sign_in.busy() && Instant::now() < deadline {
            if let Some(done) = sign_in.poll() {
                return Some(done);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        None
    }

    #[test]
    fn a_sign_in_runs_the_accounts_profile_and_ends_signed_in() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let record = dir.path().join("args");
        let client = cli(
            dir.path(),
            &format!(
                "printf '%s|%s\\n' \"$*\" \"$CODEX_HOME\" > '{}'",
                record.display()
            ),
        )?;
        let mut sign_in = SignIn::default();
        sign_in.start(&client, dir.path())?;
        assert_eq!(
            sign_in.progress(),
            Some(Progress {
                provider: Provider::Codex,
                account: Some("saved".into()),
                adding: false,
                running: true,
                error: None,
            })
        );
        // Asked again, the same account's sign-in starts over.
        sign_in.start(&client, dir.path())?;
        let mut other = client.clone();
        other.account = Some("other".into());
        assert!(sign_in.start(&other, dir.path()).is_err());
        assert_eq!(
            finish(&mut sign_in),
            Some(SignedIn {
                provider: Provider::Codex,
                account: Some("saved".into()),
                profile: client.profile.clone(),
            })
        );
        assert_eq!(sign_in.progress(), None);
        let args = fs::read_to_string(record)?;
        assert!(
            args.starts_with("login -c forced_login_method=\"chatgpt\""),
            "{args}"
        );
        assert!(
            args.trim_end()
                .ends_with(&format!("|{}", dir.path().join("profile").display())),
            "{args}"
        );
        Ok(())
    }

    #[test]
    fn a_failed_sign_in_says_so_until_the_next_one() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let client = cli(dir.path(), "exit 1")?;
        let mut sign_in = SignIn::default();
        sign_in.start(&client, dir.path())?;
        assert_eq!(finish(&mut sign_in), None);
        let failed = sign_in.progress().expect("the failure stays");
        assert!(!failed.running);
        assert_eq!(
            failed.error.as_deref(),
            Some("Codex didn't finish signing in.")
        );
        sign_in.cancel(Provider::Codex)?;
        assert_eq!(sign_in.progress(), None);
        Ok(())
    }

    #[test]
    fn cancel_stops_the_cli_and_its_children() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let pid = dir.path().join("pid");
        let client = cli(
            dir.path(),
            &format!("sleep 30 & echo $! > '{}'; wait", pid.display()),
        )?;
        let mut sign_in = SignIn::default();
        sign_in.start(&client, dir.path())?;
        let deadline = Instant::now() + Duration::from_secs(5);
        while !pid.exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        let child: i32 = fs::read_to_string(&pid)?.trim().parse()?;
        sign_in.cancel(Provider::Codex)?;
        assert!(!sign_in.busy());
        assert_eq!(sign_in.progress(), None);
        // SAFETY: signal 0 only asks whether the PID exists.
        assert_ne!(unsafe { libc::kill(child, 0) }, 0);
        Ok(())
    }
}
