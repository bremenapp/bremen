//! Blocks two Codex tools in every Bremen execution except the Task Lead,
//! and lets those executions ask the user with the blocking question tool.
//!
//! - Multi-agent v1 `resume_agent` has no ownership check. It reopens any
//!   stored conversation in the same Codex home by thread ID, attaches it to
//!   the caller's spawn tree, and lets `send_input` drive it. Deleting the
//!   task later removes that spawn subtree, so another conversation could be
//!   deleted with it. Disabling `multi_agent` would remove the role subagents
//!   the product keeps.
//! - `request_user_input_async` only shows its question as an agent message
//!   and returns at once; the answer has to arrive as new user input while
//!   the model waits in `clock.sleep`. Bremen answers questions through the
//!   blocking `request_user_input` request, so the refusal sends the model
//!   there.
//!
//! Codex 0.169.0 refuses `request_user_input` outside Plan mode unless
//! `default_mode_request_user_input` is on. Turning it on changes nothing
//! else the model receives but that tool's description, so these executions
//! turn it on and check it before any input. A CLI without the feature
//! refuses to start.
//!
//! Codex has no setting that removes only one of these tools. Each block is
//! an official session-flag `PreToolUse` hook that exits with status 2.
//! Codex runs session-flag hooks only when their declaration hash is
//! trusted, so Bremen also passes the trust state for these hooks. It never
//! sets `bypass_hook_trust`, which would also run the user's untrusted hooks.
//! The hooks do not run when the user has turned off `features.hooks`.
use super::{ensure, Context, ProcessCommand, Result, Value};

struct Guard {
    /// The blocked tool, as error messages name it.
    tool: &'static str,
    matcher: &'static str,
    command: &'static str,
    /// The declaration hash the locked Codex reports for this hook in
    /// `hooks/list`. A changed matcher, command or timeout changes it; the
    /// offline CLI test reads it back from the locked CLI.
    hash: &'static str,
}

/// In session-flag group order. Codex keys a hook by its source, event,
/// group index and handler index; only Bremen sets this layer.
const GUARDS: [Guard; 2] = [
    Guard {
        tool: "resume_agent",
        // Both spellings that Codex matches: the flat namespaced tool name and
        // the default-namespace name.
        matcher: "resume_agent|multi_agent_v1resume_agent",
        command: "echo 'Bremen does not allow resume_agent: it reopens conversations outside this task.' >&2; exit 2",
        hash: "sha256:4bf26cbe96c4232d230ed934119ed2ba1db0ef7da5bc78762c8d1ae74504a5fc",
    },
    Guard {
        tool: "request_user_input_async",
        // Code mode does not offer this tool, so its plain name is the only one.
        matcher: "request_user_input_async",
        // Codex ends the reason with a period itself.
        command: "echo 'Bremen shows the user questions from request_user_input only. Ask with request_user_input instead' >&2; exit 2",
        hash: "sha256:f9091862c597c51d699d82af797582e7367b45e558b27dc9da4bc34cf6df701c",
    },
];
const TIMEOUT_SECONDS: u64 = 10;

fn key(group: usize) -> String {
    format!("/<session-flags>/config.toml:pre_tool_use:{group}:0")
}

/// Adds the hooks, their trust state and the question feature. `hooks.state` is an inline table
/// because Codex splits a dotted `-c` key at every dot, including the dots in
/// the keys. Codex merges hook state per key across layers, so the user's own
/// entries remain.
pub(super) fn apply(spec: &mut ProcessCommand) {
    let mut groups = Vec::new();
    let mut state = Vec::new();
    for (group, g) in GUARDS.iter().enumerate() {
        groups.push(format!(
            "{{matcher=\"{}\",hooks=[{{type=\"command\",command=\"{}\",timeout={TIMEOUT_SECONDS}}}]}}",
            g.matcher, g.command
        ));
        state.push(format!(
            "\"{}\"={{enabled=true,trusted_hash=\"{}\"}}",
            key(group),
            g.hash
        ));
    }
    spec.args.extend([
        "--enable".into(),
        QUESTION_FEATURE.into(),
        "-c".into(),
        format!("hooks.PreToolUse=[{}]", groups.join(",")).into(),
        "-c".into(),
        format!("hooks.state={{{}}}", state.join(",")).into(),
    ]);
}

const QUESTION_FEATURE: &str = "default_mode_request_user_input";

/// The effective configuration must keep hooks on, carry the declared hooks,
/// and offer the blocking question tool the refusal points to.
pub(super) fn verify_config(config: &Value) -> Result<()> {
    ensure!(
        config
            .pointer(&format!("/features/{QUESTION_FEATURE}"))
            .and_then(Value::as_bool)
            == Some(true),
        "Codex did not turn on {QUESTION_FEATURE}, so a role's questions could not reach the user"
    );
    ensure!(
        config.pointer("/features/hooks").and_then(Value::as_bool) != Some(false),
        "Codex hooks are off (features.hooks = false). Bremen needs hooks to block resume_agent, which can open and delete conversations outside this task, and request_user_input_async, whose questions Bremen cannot show. Turn Codex hooks on, then try again."
    );
    for (group, g) in GUARDS.iter().enumerate() {
        let declared = config
            .pointer(&format!("/hooks/PreToolUse/{group}"))
            .with_context(|| format!("Codex did not load the hook that blocks {}", g.tool))?;
        ensure!(
            declared.get("matcher").and_then(Value::as_str) == Some(g.matcher)
                && declared.pointer("/hooks/0/command").and_then(Value::as_str) == Some(g.command),
            "Codex changed the hook that blocks {}",
            g.tool
        );
    }
    Ok(())
}

/// `hooks/list` is the only place that reports trust, so each hook must be
/// listed for the task workspace as enabled and trusted at the expected hash.
pub(super) fn verify_list(list: &Value) -> Result<()> {
    let hooks: Vec<_> = list
        .get("data")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .flat_map(|entry| {
            entry
                .get("hooks")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
        })
        .collect();
    for (group, g) in GUARDS.iter().enumerate() {
        let key = key(group);
        let hook = hooks
            .iter()
            .find(|hook| hook.get("key").and_then(Value::as_str) == Some(&key))
            .with_context(|| format!("Codex did not load the hook that blocks {}. Turn Codex hooks on for this project and allow non-managed hooks, then try again.", g.tool))?;
        ensure!(
            hook.get("enabled").and_then(Value::as_bool) == Some(true)
                && hook.get("trustStatus").and_then(Value::as_str) == Some("trusted")
                && hook.get("currentHash").and_then(Value::as_str) == Some(g.hash)
                && hook.get("matcher").and_then(Value::as_str) == Some(g.matcher)
                && hook.get("command").and_then(Value::as_str) == Some(g.command),
            "Codex does not trust the hook that blocks {}",
            g.tool
        );
    }
    Ok(())
}
