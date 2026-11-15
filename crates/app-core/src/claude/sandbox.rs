//! Claude Code's own command sandbox bounds every Claude run. Flag settings
//! outrank user and project settings for its switches; path lists from every
//! source are merged, and a write denial always wins over a grant. A run that
//! does not write the task keeps Read, search and Bash but loses the edit
//! tools, apart from the Task Lead's built-in tool exclusion in `native`.
use crate::supervisor::ProcessCommand;
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

fn config_directory(spec: &ProcessCommand, workspace: &Path) -> Result<PathBuf> {
    let path = spec
        .env
        .get(std::ffi::OsStr::new("CLAUDE_CONFIG_DIR"))
        .cloned()
        .or_else(|| {
            (!spec.env_remove.iter().any(|key| key == "CLAUDE_CONFIG_DIR"))
                .then(|| std::env::var_os("CLAUDE_CONFIG_DIR"))
                .flatten()
        })
        .map(PathBuf::from)
        .or_else(|| {
            spec.env
                .get(std::ffi::OsStr::new("HOME"))
                .cloned()
                .or_else(|| std::env::var_os("HOME"))
                .map(|home| PathBuf::from(home).join(".claude"))
        })
        .context("The home directory is unavailable")?;
    Ok(workspace.join(path))
}

// Permission rules take `//` for an absolute path. The path is a glob, so its
// own glob characters are escaped to match only it; the rule syntax then
// escapes backslashes and parentheses, which is also how the CLI reports it.
fn rule(path: &Path, suffix: &str) -> Result<String> {
    let path = path.to_str().context("Invalid Claude path")?;
    ensure!(
        !path.chars().any(char::is_control),
        "Unsupported Claude path"
    );
    let mut glob = String::from("/");
    for c in path.chars() {
        if "*?[]{}\\".contains(c) {
            glob.push('\\');
        }
        glob.push(c);
    }
    glob.push_str(suffix);
    let mut content = String::new();
    for c in glob.chars() {
        if "\\()".contains(c) {
            content.push('\\');
        }
        content.push(c);
    }
    Ok(format!("Edit({content})"))
}

// A rule for a path and, when it differs, for the path its links resolve to.
fn rules(path: &Path, suffix: &str, into: &mut std::collections::BTreeSet<String>) -> Result<()> {
    into.insert(rule(path, suffix)?);
    if let Ok(target) = path.canonicalize() {
        into.insert(rule(&target, suffix)?);
    }
    Ok(())
}

/// Work inside the task, reads and network run without asking; edits outside
/// the task come to the host as approval requests, since the app fixes the
/// permission mode to `auto`. A `work` run also asks before leaving the
/// command sandbox. Any other purpose keeps the task and its Git metadata
/// unwritten. `runtime` is this run's temporary directory. Returns the forced
/// permission rules for [`verify`].
pub(super) fn apply(
    spec: &mut ProcessCommand,
    workspace: &Path,
    git_metadata: &[PathBuf],
    runtime: &Path,
    writes: bool,
) -> Result<Value> {
    let index = spec
        .args
        .iter()
        .position(|v| v == "--settings")
        .context("missing Claude settings")?
        + 1;
    let mut settings: Value =
        serde_json::from_str(spec.args[index].to_str().context("invalid settings")?)?;
    // Network stays as open as before the sandbox: an empty allowlist would
    // ask per host (a classifier call in auto mode), and Go clients such as
    // gh need the system trust service to verify TLS. A sandboxed command runs
    // without a permission check (a classifier call in auto mode); Claude Code
    // 2.1.325 turned that default off.
    let mut sandbox = json!({
        "enabled": true,
        "failIfUnavailable": true,
        "autoAllowBashIfSandboxed": true,
        "allowUnsandboxedCommands": writes,
        "network": {"allowedDomains": ["*"]},
        "enableWeakerNetworkIsolation": true,
    });
    let mut allow: std::collections::BTreeSet<String> =
        ["Read", "Glob", "Grep", "WebFetch", "WebSearch"]
            .map(String::from)
            .into();
    let permissions = if writes {
        // User settings, hooks, skills and the mods Claude writes are inputs to
        // every later run, so editing them always asks, even over a user's own
        // allow rule. In auto mode Claude Code turns a written mod on without
        // asking, and a mod's own file and process access bypasses this
        // sandbox and these rules.
        let config = config_directory(spec, workspace)?;
        // An allow rule from any settings source would otherwise approve the
        // unsandboxed retry without a host decision.
        let mut ask =
            std::collections::BTreeSet::from(["Bash(dangerouslyDisableSandbox:true)".to_owned()]);
        // A linked profile or file is also covered at its target.
        for base in [Some(config.clone()), config.canonicalize().ok()]
            .into_iter()
            .flatten()
        {
            for (name, suffix) in [
                ("settings.json", ""),
                ("settings.local.json", ""),
                ("hooks", "/**"),
                ("skills", "/**"),
                ("dev-mods", "/**"),
            ] {
                rules(&base.join(name), suffix, &mut ask)?;
            }
        }
        rules(workspace, "/**", &mut allow)?;
        rules(runtime, "/**", &mut allow)?;
        json!({"ask": ask, "allow": allow})
    } else {
        let mut unwritten = vec![workspace.to_path_buf()];
        unwritten.extend_from_slice(git_metadata);
        sandbox["filesystem"] = json!({"denyWrite": unwritten});
        json!({"deny": ["Edit", "Write", "NotebookEdit"], "allow": allow})
    };
    settings["sandbox"] = sandbox;
    settings["permissions"] = permissions.clone();
    spec.args[index] = serde_json::to_string(&settings)?.into();
    // Product decision: use the platform's auto mode. Its classifier decides
    // routine permissions; explicit ask rules and platform prompts stay live.
    spec.args
        .extend(["--permission-mode".into(), "auto".into()]);
    // Commands get this run's own temporary directory instead of the shared one.
    spec.env
        .insert("CLAUDE_CODE_TMPDIR".into(), runtime.as_os_str().into());
    spec.env_remove.retain(|key| key != "CLAUDE_CODE_TMPDIR");
    Ok(permissions)
}

/// The CLI's own report of the sandbox and permission rules it will apply.
/// Managed settings can still outrank the flag settings, so the run starts
/// only when they agree.
pub(super) fn verify(
    dialog: &Value,
    rules: &Value,
    forced: &Value,
    workspace: &Path,
    writes: bool,
) -> Result<()> {
    let flag = |key: &str| dialog.get(key).and_then(Value::as_bool);
    ensure!(
        flag("supported") == Some(true) && flag("enabled") == Some(true),
        "Claude Code's sandbox is not enabled for this run"
    );
    ensure!(
        flag("unsandboxed_fallback") == Some(writes),
        "Claude Code's sandbox fallback does not match this run"
    );
    let denied = dialog
        .pointer("/restrictions/fs_deny_write")
        .and_then(Value::as_array)
        .context("Claude Code's sandbox restrictions are unavailable")?;
    ensure!(
        writes
            || denied
                .iter()
                .any(|path| path.as_str() == workspace.to_str()),
        "Claude Code's sandbox would allow writes in a read-only run"
    );
    let state = rules
        .get("state")
        .context("Claude Code's permission rules are unavailable")?;
    let active = state
        .get("rules")
        .and_then(Value::as_array)
        .context("Claude Code's permission rules are unavailable")?;
    ensure!(
        state.get("managedOnly").and_then(Value::as_bool) != Some(true),
        "Managed settings ignore the app's permission rules for Claude"
    );
    for (behavior, list) in forced.as_object().into_iter().flatten() {
        for rule in list.as_array().into_iter().flatten() {
            ensure!(
                active.iter().any(|r| r["behavior"] == behavior.as_str()
                    && r["source"] == "flagSettings"
                    && r["rule"] == *rule
                    && r.get("notInEffect").and_then(Value::as_bool) != Some(true)),
                "Claude Code does not apply the permission rule {rule}"
            );
        }
    }
    Ok(())
}
