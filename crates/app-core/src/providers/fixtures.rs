//! Adapter pieces that tests outside providers need, reached without naming
//! an adapter. Test builds only.
use super::State;
use crate::git_protection::GitProtection;
use crate::supervisor::ProcessCommand;
use crate::Store;
use anyhow::Result;
use serde_json::json;
use std::path::Path;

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

/// An MCP elicitation request, which the page answers with a form.
pub(crate) fn elicitation_request(params: serde_json::Value) -> super::NativeApproval {
    super::NativeApproval::Codex(crate::codex::CodexApproval::fixture(
        "mcpServer/elicitation/request",
        params,
    ))
}

/// A Codex question request, which the page answers with a form.
pub(crate) fn codex_question_request(params: serde_json::Value) -> super::NativeApproval {
    super::NativeApproval::Codex(crate::codex::CodexApproval::fixture(
        "item/tool/requestUserInput",
        params,
    ))
}

/// A Claude `AskUserQuestion` request, which the page answers with a form.
pub(crate) fn claude_question_request(input: serde_json::Value) -> super::NativeApproval {
    super::NativeApproval::Claude(crate::claude::ClaudeApproval::fixture(
        json!({"tool_name":"AskUserQuestion","input":input}),
    ))
}
