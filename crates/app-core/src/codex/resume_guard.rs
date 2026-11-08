//! Blocks Codex multi-agent v1 `resume_agent` in every Bremen execution that
//! keeps subagents. The Task Lead runs without them.
//!
//! `resume_agent` has no ownership check. It reopens any stored conversation
//! in the same Codex home by thread ID, attaches it to the caller's spawn
//! tree, and lets `send_input` drive it. Deleting the task later removes that
//! spawn subtree, so another conversation could be deleted with it. Codex has
//! no setting that removes only this tool, and disabling `multi_agent` would
//! remove the role subagents the product keeps.
//!
//! The block is an official session-flag `PreToolUse` hook that exits with
//! status 2. Codex runs session-flag hooks only when their declaration hash is
//! trusted, so Bremen also passes the trust state for this one hook. It never
//! sets `bypass_hook_trust`, which would also run the user's untrusted hooks.
//! The hook does not run when the user has turned off `features.hooks`.
use super::{ensure, Context, ProcessCommand, Result, Value};

/// Both spellings that Codex matches: the flat namespaced tool name and the
/// default-namespace name.
const MATCHER: &str = "resume_agent|multi_agent_v1resume_agent";
const COMMAND: &str = "echo 'Bremen does not allow resume_agent: it reopens conversations outside this task.' >&2; exit 2";
const TIMEOUT_SECONDS: u64 = 10;
/// Codex keys a hook by its source, event, group index and handler index.
/// This is the first group of the session-flag layer, which only Bremen sets.
const KEY: &str = "/<session-flags>/config.toml:pre_tool_use:0:0";
/// The declaration hash the locked Codex reports for this hook in
/// `hooks/list`. A changed matcher, command or timeout changes it; the
/// offline CLI test reads it back from the locked CLI.
pub(super) const HASH: &str =
    "sha256:4bf26cbe96c4232d230ed934119ed2ba1db0ef7da5bc78762c8d1ae74504a5fc";

/// Adds the hook and its trust state. `hooks.state` is an inline table because
/// Codex splits a dotted `-c` key at every dot, including the dot in the key.
/// Codex merges hook state per key across layers, so the user's own entries
/// remain.
pub(super) fn apply(spec: &mut ProcessCommand) {
    spec.args.extend([
        "-c".into(),
        format!(
            "hooks.PreToolUse=[{{matcher=\"{MATCHER}\",hooks=[{{type=\"command\",command=\"{COMMAND}\",timeout={TIMEOUT_SECONDS}}}]}}]"
        )
        .into(),
        "-c".into(),
        format!("hooks.state={{\"{KEY}\"={{enabled=true,trusted_hash=\"{HASH}\"}}}}").into(),
    ]);
}

/// The effective configuration must keep hooks on and carry the declared hook.
pub(super) fn verify_config(config: &Value) -> Result<()> {
    ensure!(
        config.pointer("/features/hooks").and_then(Value::as_bool) != Some(false),
        "Codex hooks are off (features.hooks = false). Bremen needs hooks to block resume_agent, which can open and delete conversations outside this task. Turn Codex hooks on, then try again."
    );
    let declared = config
        .pointer("/hooks/PreToolUse/0")
        .context("Codex did not load the hook that blocks resume_agent")?;
    ensure!(
        declared.get("matcher").and_then(Value::as_str) == Some(MATCHER)
            && declared.pointer("/hooks/0/command").and_then(Value::as_str) == Some(COMMAND),
        "Codex changed the hook that blocks resume_agent"
    );
    Ok(())
}

/// `hooks/list` is the only place that reports trust, so the hook must be
/// listed for the task workspace as enabled and trusted at the expected hash.
pub(super) fn verify_list(list: &Value) -> Result<()> {
    let hook = list
        .get("data")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .flat_map(|entry| entry.get("hooks").and_then(Value::as_array).into_iter().flatten())
        .find(|hook| hook.get("key").and_then(Value::as_str) == Some(KEY))
        .context("Codex did not load the hook that blocks resume_agent. Turn Codex hooks on for this project and allow non-managed hooks, then try again.")?;
    ensure!(
        hook.get("enabled").and_then(Value::as_bool) == Some(true)
            && hook.get("trustStatus").and_then(Value::as_str) == Some("trusted")
            && hook.get("currentHash").and_then(Value::as_str) == Some(HASH)
            && hook.get("matcher").and_then(Value::as_str) == Some(MATCHER)
            && hook.get("command").and_then(Value::as_str) == Some(COMMAND),
        "Codex does not trust the hook that blocks resume_agent"
    );
    Ok(())
}
