use crate::providers::Client;
use crate::{ModelCapabilities, Policy, QuotaObservation};
use anyhow::{Context, Result};
use std::sync::{Arc, Mutex, RwLock};

/// The host persists settings while holding the same lock used by admission.
/// Only verified CLI metadata reads call this handler, never model output or
/// streamed usage events. The handler must leave policy unchanged on failure.
pub type MetadataPolicyUpdate =
    dyn Fn(&mut Policy, &[QuotaObservation]) -> Result<()> + Send + Sync;

/// A failed check passes no catalog, preserving the last connected model list.
pub type MetadataConnectionUpdate =
    dyn Fn(&mut Policy, &Client, Option<&[ModelCapabilities]>) -> Result<()> + Send + Sync;

struct MetadataWriters {
    quota: Box<MetadataPolicyUpdate>,
    connection: Option<Box<MetadataConnectionUpdate>>,
}

/// Shared by task workers and background metadata readers for one app runtime.
#[derive(Clone)]
pub struct MetadataPolicy {
    pub(crate) policy: Arc<RwLock<Policy>>,
    update: Arc<Mutex<Option<MetadataWriters>>>,
}
impl MetadataPolicy {
    pub(crate) fn new(policy: Arc<RwLock<Policy>>, update: Box<MetadataPolicyUpdate>) -> Self {
        Self {
            policy,
            update: Arc::new(Mutex::new(Some(MetadataWriters {
                quota: update,
                connection: None,
            }))),
        }
    }

    /// Revoke settings writes before releasing the host's instance lock.
    /// In-flight CLI reads may finish, but cannot invoke the writer afterward.
    /// Only a settings write already inside the callback must finish first.
    pub fn close(&self) {
        // A poisoned gate already rejects every observer; no recovery is needed.
        if let Ok(mut update) = self.update.lock() {
            update.take();
        }
    }

    pub(crate) fn set_connection_writer(
        &self,
        writer: Box<MetadataConnectionUpdate>,
    ) -> Result<()> {
        let mut gate = self.update.lock().map_err(|_| {
            anyhow::anyhow!("Metadata settings are unavailable after a failed update")
        })?;
        gate.as_mut()
            .context("The app is closing; connection evidence was not saved")?
            .connection = Some(writer);
        Ok(())
    }

    pub(crate) fn save_connection(
        &self,
        client: &Client,
        catalog: Option<&[ModelCapabilities]>,
    ) -> Result<()> {
        let mut policy = self.policy.write().map_err(|_| {
            anyhow::anyhow!("Execution policy is unavailable after a failed settings update")
        })?;
        let gate = self.update.lock().map_err(|_| {
            anyhow::anyhow!("Metadata settings are unavailable after a failed update")
        })?;
        let writers = gate
            .as_ref()
            .context("The app is closing; connection evidence was not saved")?;
        let writer = writers
            .connection
            .as_ref()
            .context("Connection evidence cannot be saved by this host")?;
        writer(&mut policy, client, catalog)
    }

    pub(crate) fn observe(&self, observations: &[QuotaObservation]) -> Result<()> {
        let mut policy = self.policy.write().map_err(|_| {
            anyhow::anyhow!("Execution policy is unavailable after a failed settings update")
        })?;
        // Acquire the policy before the writer gate: closing never waits for
        // a reader that has not yet entered the settings callback.
        let update = self
            .update
            .lock()
            .map_err(|_| anyhow::anyhow!("Usage settings are unavailable after a failed update"))?;
        let update = update
            .as_ref()
            .context("The app is closing; usage limits were not saved")?;
        (update.quota)(&mut policy, observations).context(LimitsNotSaved)
    }
}

/// Bremen read usage but could not save the limits that came with it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct LimitsNotSaved;
impl std::fmt::Display for LimitsNotSaved {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Could not save usage limits")
    }
}

impl crate::Store {
    /// Attach the host's settings writer to a trusted CLI metadata reader.
    pub fn set_metadata_policy(&mut self, policy: MetadataPolicy) {
        self.live_policy = Some(policy.policy.clone());
        self.metadata_policy = Some(policy);
    }

    /// Reconcile only observations parsed from a CLI metadata response. Model
    /// messages and usage events must not enter this settings-writing boundary.
    pub fn observe_quota_metadata(&self, observations: &[QuotaObservation]) -> Result<()> {
        if let Some(policy) = &self.metadata_policy {
            policy.observe(observations)?;
        }
        Ok(())
    }
}
