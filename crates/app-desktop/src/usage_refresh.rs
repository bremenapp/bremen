//! Reads an account's usage in the background for the screen. The CLI's own
//! metadata path runs without a model call; the result lands in the saved
//! provider snapshot and Home is told to refresh. One read per account at a
//! time, and a refresh request never waits for it, so the screen stays responsive.
//! The account's email from the same read reaches the host on its own as soon
//! as the CLI reports it. A failed read keeps the last usage, and quitting
//! does not wait for a read.
use app_core::providers::Client;
use app_core::Store;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::thread;

#[derive(Clone, Serialize)]
pub(crate) struct UsageReadFailure {
    provider: String,
    account: String,
    reason: String,
    failed_ms: i64,
}

#[derive(Default)]
#[cfg_attr(test, derive(Clone))]
pub(crate) struct UsageRefresh {
    running: Arc<Mutex<BTreeSet<(String, String)>>>,
    failures: Arc<Mutex<BTreeMap<(String, String), UsageReadFailure>>>,
    accounts: Arc<Mutex<Vec<(Client, String)>>>,
}

impl UsageRefresh {
    pub(crate) fn take_accounts(&self) -> Vec<(Client, String)> {
        std::mem::take(
            &mut *self
                .accounts
                .lock()
                .expect("Account metadata must not be poisoned"),
        )
    }
    pub(crate) fn failures(&self) -> Vec<UsageReadFailure> {
        self.failures
            .lock()
            .expect("Usage failures must not be poisoned")
            .values()
            .cloned()
            .collect()
    }

    /// Accounts being read now, as (usage provider, account).
    pub(crate) fn running(&self) -> Vec<(String, String)> {
        self.running
            .lock()
            .expect("Shared state must not be used after a panicking update")
            .iter()
            .cloned()
            .collect()
    }

    pub(crate) fn start(
        &self,
        key: (String, String),
        client: Client,
        database: PathBuf,
        workspace: PathBuf,
        policy: Option<app_core::MetadataPolicy>,
    ) {
        if !self
            .running
            .lock()
            .expect("Shared state must not be used after a panicking update")
            .insert(key.clone())
        {
            return;
        }
        crate::bridge::changed();
        let running = self.running.clone();
        let failures = self.failures.clone();
        let accounts = self.accounts.clone();
        // The host revokes metadata settings writes before closing; a slow
        // CLI read need not delay shutdown or retain the instance lock.
        thread::spawn(move || {
            // A failed read keeps the last value; the screen shows its age, and
            // the reason goes to the diagnostics log.
            #[expect(
                clippy::disallowed_methods,
                reason = "Refresh workers must clear their running marker after a panic."
            )]
            let read = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                Store::open(&database).and_then(|mut store| {
                    if let Some(policy) = policy {
                        store.set_metadata_policy(policy);
                    }
                    client.read_usage(&mut store, &workspace, |email| {
                        accounts
                            .lock()
                            .expect("Account metadata must not be poisoned")
                            .push((client.clone(), email));
                        crate::bridge::changed();
                    })
                })
            }));
            let reason = match read {
                Ok(Ok(())) => None,
                Ok(Err(error)) => {
                    app_core::diagnostic!("usage", "{} usage read failed: {error:#}", key.0);
                    Some(failure_reason(&error))
                }
                Err(_) => {
                    app_core::diagnostic!("usage", "{} usage read panicked", key.0);
                    Some("The usage read stopped unexpectedly.".into())
                }
            };
            {
                let mut failures = failures
                    .lock()
                    .expect("Usage failures must not be poisoned");
                if let Some(reason) = reason {
                    failures.insert(
                        key.clone(),
                        UsageReadFailure {
                            provider: key.0.clone(),
                            account: key.1.clone(),
                            reason,
                            failed_ms: std::time::SystemTime::now()
                                .duration_since(std::time::UNIX_EPOCH)
                                .map_or(0, |duration| duration.as_millis() as i64),
                        },
                    );
                } else {
                    failures.remove(&key);
                }
            }
            running
                .lock()
                .expect("Shared state must not be used after a panicking update")
                .remove(&key);
            crate::bridge::changed();
        });
    }
}

// Keep CLI output and credentials out of the tooltip; diagnostics retain the error chain.
fn failure_reason(error: &anyhow::Error) -> String {
    let chain = format!("{error:#}").to_ascii_lowercase();
    if chain.contains("could not save usage limits") {
        "The new usage limits could not be saved."
    } else if chain.contains("timed out") || chain.contains("timeout") {
        "The CLI did not respond before the usage read timed out."
    } else if chain.contains("account changed") || chain.contains("another account") {
        "The CLI is signed in to a different account."
    } else if chain.contains("no such file") || chain.contains("executable") {
        "The CLI could not be started to read usage."
    } else {
        "The CLI did not return valid usage for this account."
    }
    .into()
}
