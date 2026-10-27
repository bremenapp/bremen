//! Adapter pieces that tests outside providers need, reached without naming
//! an adapter. Test builds only.
use super::State;
use crate::git_protection::GitProtection;
use crate::supervisor::ProcessCommand;
use crate::Store;
use anyhow::Result;
use serde_json::json;
use std::path::{Path, PathBuf};

/// The Codex permission profile that bounds a fixture's Git command; returns
/// the profile name to pass to `codex sandbox -P`.
pub(crate) fn codex_git_policy(
    spec: &mut ProcessCommand,
    store: &Store,
    workspace: &Path,
    home: &Path,
    git: &GitProtection,
) -> Result<String> {
    crate::codex::git_fixture_policy(spec, store, workspace, home, git)
}

/// The sandbox profile that the app's fence puts around an Antigravity
/// fixture's Git command.
pub(crate) fn antigravity_git_sandbox(
    root: &Path,
    workspace: &Path,
    metadata: &[PathBuf],
) -> Result<String> {
    crate::antigravity::git_fixture_sandbox(root, workspace, metadata)
}

/// A provider state for an attempt whose turn finished with nothing left
/// running: cleaned up, isolated and with no outside writers.
pub(crate) fn idle_state(attempt_id: i64) -> impl State {
    let state: crate::codex::CodexState = serde_json::from_value(json!({
        "attempt_id": attempt_id,
        "cli_version": "fixture",
        "account": "fixture",
        "plan": [],
        "quota": {"observations": [], "blocked_products": []},
        "protocol_failed": false,
        "external_writers_possible": false,
        "background_cleaned": true,
        "turns_started": 1,
        "isolation_verified": true
    }))
    .expect("The fixture matches the saved Codex state");
    state
}
