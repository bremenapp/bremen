use super::app_host::{AppHost, Settings};
use anyhow::{ensure, Result};
use sitta_core::{Policy, QuotaLimit, QuotaObservation};
use std::fs;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

impl Settings {
    /// CLI observations select the windows; saved user settings select their
    /// ceilings. This is not reachable from model messages or usage events.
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
    settings.add_quota_limits(observations, 90.0);
    settings.runtime.policy.revision = format!(
        "desktop-{}",
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos()
    );
    AppHost::write_settings(directory, &settings)?;
    *current = settings.runtime.policy;
    Ok(())
}
