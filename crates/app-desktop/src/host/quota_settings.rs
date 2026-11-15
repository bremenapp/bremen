//! Saves what usage reads and connection checks find into the settings file.
//! Only the app's own session and week windows become limits, at the saved or
//! default ceiling; other Claude meters and Codex periods never add a limit.
use super::app_host::{AppHost, Settings};
use anyhow::{ensure, Result};
use app_core::{Policy, QuotaLimit, QuotaObservation};
use std::fs;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

impl Settings {
    /// Add app-supported windows from metadata, preserving saved ceilings.
    /// Additional Claude meters and Codex periods never create limits.
    pub(super) fn add_quota_limits(&mut self, observations: &[QuotaObservation], default: f64) {
        for rule in &mut self.runtime.policy.models {
            let overrides = self
                .quota_overrides
                .get(&rule.model.provider)
                .and_then(|accounts| accounts.get(&rule.model.account));
            for observation in observations {
                let bucket = &observation.bucket;
                if bucket.provider != rule.model.provider
                    || bucket.account != rule.model.account
                    || bucket.product != rule.model.product
                    || !bucket.allows_metadata_limit()
                    || rule
                        .limits
                        .iter()
                        .any(|limit| limit.window == bucket.window)
                {
                    continue;
                }
                rule.limits.push(QuotaLimit {
                    continue_until_reset: None,
                    window: bucket.window.clone(),
                    max_percent: overrides
                        .and_then(|limits| limits.get(&bucket.window))
                        .copied()
                        .unwrap_or(default),
                    max_age_ms: 60_000,
                });
            }
        }
    }
}

/// Called with the runtime's policy write lock held, including across the
/// atomic settings-file replacement. Normal settings edits use that same lock.
pub(super) fn observe(
    directory: &Path,
    current: &mut Policy,
    observations: &[QuotaObservation],
) -> Result<()> {
    if !current.has_unconfigured_quota(observations) {
        return Ok(());
    }
    let path = directory.join("settings.json");
    ensure!(
        fs::metadata(&path)?.len() <= 1024 * 1024,
        "The app settings file is too large"
    );
    let mut settings: Settings = serde_json::from_slice(&fs::read(path)?)?;
    settings.runtime.policy = current.clone();
    settings.add_quota_limits(observations, 100.0);
    settings.runtime.policy.revision = format!(
        "desktop-{}",
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos()
    );
    AppHost::write_settings(directory, &settings)?;
    *current = settings.runtime.policy;
    Ok(())
}

/// Save a full connection check, retaining the last catalog when the check failed.
pub(super) fn save_connection(
    directory: &Path,
    policy: &mut Policy,
    client: &app_core::providers::Client,
    catalog: Option<&[app_core::ModelCapabilities]>,
) -> Result<()> {
    let path = directory.join("settings.json");
    ensure!(
        fs::metadata(&path)?.len() <= 1024 * 1024,
        "The app settings file is too large"
    );
    let mut settings: Settings = serde_json::from_slice(&fs::read(path)?)?;
    let saved = settings
        .runtime
        .clients
        .iter_mut()
        .find(|saved| {
            saved.provider == client.provider
                && saved.account == client.account
                && saved.profile == client.profile
                && saved.executable == client.executable
        })
        .ok_or_else(|| {
            anyhow::anyhow!("The account connection changed before its evidence could be saved")
        })?;
    let mut updated = client.clone();
    updated.retain_display_metadata(saved);
    *saved = updated;
    if let Some(catalog) = catalog {
        settings.runtime.catalog.retain(|entry| {
            !(entry.model.provider == client.provider.identity().0
                && Some(&entry.model.account) == client.account.as_ref())
        });
        settings.runtime.catalog.extend_from_slice(catalog);
    }
    settings.runtime.policy = policy.clone();
    AppHost::write_settings(directory, &settings)
}
