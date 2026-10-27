//! Reads an account's usage in the background for the screen. The CLI's own
//! metadata path runs without a model call; the result lands in the saved
//! provider snapshot and Home is told to refresh. One read per account at a
//! time, and a refresh request never waits for it, so the screen stays responsive.
use sitta_core::providers::Client;
use sitta_core::Store;
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::thread;

#[derive(Default)]
#[cfg_attr(test, derive(Clone))]
pub(crate) struct UsageRefresh {
    running: Arc<Mutex<BTreeSet<(String, String)>>>,
}

impl UsageRefresh {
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
        allow_credits: bool,
        policy: Option<sitta_core::MetadataPolicy>,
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
                    client.discover_with_credits(&mut store, &workspace, allow_credits)
                })
            }));
            match read {
                Ok(Ok(_)) => {}
                Ok(Err(error)) => {
                    sitta_core::diagnostic!("usage", "{} usage read failed: {error:#}", key.0)
                }
                Err(_) => sitta_core::diagnostic!("usage", "{} usage read panicked", key.0),
            }
            running
                .lock()
                .expect("Shared state must not be used after a panicking update")
                .remove(&key);
            crate::bridge::changed();
        });
    }
}
