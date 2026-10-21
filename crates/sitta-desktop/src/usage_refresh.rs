//! Reads an account's usage in the background for the screen. The CLI's own
//! metadata path runs without a model call; the result lands in the saved
//! provider snapshot and Home is told to refresh. One read per account at a
//! time, and a request never waits for it, so the screen stays responsive.
use sitta_core::{providers::Client, Store};
use std::{
    collections::BTreeSet,
    path::PathBuf,
    sync::{Arc, Mutex},
    thread,
};

#[derive(Default)]
pub(crate) struct UsageRefresh {
    running: Arc<Mutex<BTreeSet<(String, String)>>>,
}

impl UsageRefresh {
    /// Accounts being read now, as (usage provider, account).
    pub(crate) fn running(&self) -> Vec<(String, String)> {
        self.running
            .lock()
            .unwrap_or_else(|e| e.into_inner())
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
    ) {
        if !self
            .running
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key.clone())
        {
            return;
        }
        crate::bridge::changed();
        let running = self.running.clone();
        thread::spawn(move || {
            // A failed read keeps the last value; the screen shows its age, and
            // the reason goes to the diagnostics log.
            let read = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                Store::open(&database).and_then(|mut store| {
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
                .unwrap_or_else(|e| e.into_inner())
                .remove(&key);
            crate::bridge::changed();
        });
    }
}
