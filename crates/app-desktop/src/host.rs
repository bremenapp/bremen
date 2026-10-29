use anyhow::{bail, ensure, Context, Result};
use app_core::orchestration::{Client, Provider};
use app_core::{AccountLabel, AccountUse};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
mod accounts;
mod app_host;
mod cli_updates;
pub(crate) mod conversation_api;
mod notifications;
mod quota_settings;
#[cfg(test)]
#[path = "tests.rs"]
mod tests;
pub(crate) mod waiting_item;
mod work_api;
use app_host::Settings;
pub(super) use app_host::{AppHost, Request};

/// Maintenance needs current launchers for CLI updates and legacy conversations.
/// The conversation's saved storage location remains authoritative.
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
