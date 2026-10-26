use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sitta_core::orchestration::{Client, Provider};
use sitta_core::{AccountLabel, AccountUse};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
mod accounts;
mod app_host;
mod cli_updates;
mod notifications;
#[cfg(test)]
#[path = "tests.rs"]
mod tests;
use app_host::Settings;
pub(super) use app_host::{AppHost, Request};
