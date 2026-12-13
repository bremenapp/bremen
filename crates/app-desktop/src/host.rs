use anyhow::{ensure, Context, Result};
use app_core::orchestration::{Client, Provider};
use app_core::{AccountLabel, AccountUse};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fs::{self, File};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};
mod accounts;
mod app_host;
mod cli_checks;
mod cli_copies;
mod connection;
mod diagnostics_report;
mod notifications;
mod quota_settings;
mod request;
mod task_creation;
#[cfg(test)]
#[path = "tests.rs"]
mod tests;
use app_host::Settings;
#[cfg(test)]
pub(super) use app_host::Who;
pub(super) use app_host::{AppHost, NewerSettings, SETTINGS_VERSION};
pub(super) use request::Request;

/// Maintenance needs current launchers for saved provider sessions.
/// The provider session's saved storage location remains authoritative.
pub(super) fn cleanup_clients(directory: &Path) -> Result<Vec<Client>> {
    let path = directory.join("settings.json");
    if !path.try_exists()? {
        return Ok(Vec::new());
    }
    ensure!(
        fs::metadata(&path)?.len() <= 1024 * 1024,
        "The app settings file is too large"
    );
    let settings: Settings = serde_json::from_slice(&fs::read(path)?)?;
    Ok(settings.runtime.clients)
}
