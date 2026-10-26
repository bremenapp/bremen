//! Claude Code's own command sandbox bounds every Claude run. Flag settings
//! outrank user and project settings for its switches; path lists from every
//! source are merged, and a write denial always wins over a grant.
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

// Permission rules take `//` for an absolute path and treat glob characters as patterns.
fn rule(path: &Path, suffix: &str) -> Result<String> {
    let path = path.to_str().context("Invalid Claude configuration path")?;
    ensure!(
        !path
            .chars()
            .any(|c| c.is_control() || "*?[]{}()".contains(c)),
        "Unsupported Claude configuration path"
    );
    Ok(format!("Edit(/{path}{suffix})"))
}

/// A `work` run writes inside the platform sandbox and asks before leaving it;
/// any other purpose cannot write through Bash or the file tools. Returns the
/// forced permission rules for [`verify`].
pub(super) fn apply(spec: &mut ProcessCommand, workspace: &Path, writes: bool) -> Result<Value> {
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
    // gh need the system trust service to verify TLS.
    let mut sandbox = json!({
        "enabled": true,
        "failIfUnavailable": true,
        "allowUnsandboxedCommands": writes,
        "network": {"allowedDomains": ["*"]},
        "enableWeakerNetworkIsolation": true,
    });
    let permissions = if writes {
        // User settings, hooks and skills are inputs to every later run.
        let config = config_directory(spec, workspace)?;
        let mut deny = std::collections::BTreeSet::new();
        // A linked profile or file is also denied at its target.
        for base in [Some(config.clone()), config.canonicalize().ok()]
            .into_iter()
            .flatten()
        {
            for (name, suffix) in [
                ("settings.json", ""),
                ("settings.local.json", ""),
                ("hooks", "/**"),
                ("skills", "/**"),
            ] {
                let path = base.join(name);
                deny.insert(rule(&path, suffix)?);
                if let Ok(target) = path.canonicalize() {
                    deny.insert(rule(&target, suffix)?);
                }
            }
        }
        // An allow rule from any settings source would otherwise approve the
        // unsandboxed retry without a host decision.
        json!({"ask": ["Bash(dangerouslyDisableSandbox:true)"], "deny": deny})
    } else {
        sandbox["filesystem"] = json!({"denyWrite": ["/"]});
        json!({"deny": ["Edit", "Write", "NotebookEdit"]})
    };
    settings["sandbox"] = sandbox;
    settings["permissions"] = permissions.clone();
    spec.args[index] = serde_json::to_string(&settings)?.into();
    Ok(permissions)
}

/// The CLI's own report of the sandbox and permission rules it will apply.
/// Managed settings can still outrank the flag settings, so the run starts
/// only when they agree.
pub(super) fn verify(dialog: &Value, rules: &Value, forced: &Value, writes: bool) -> Result<()> {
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
        writes || denied.iter().any(|path| path == "/"),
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
        "Managed settings ignore Bremen's permission rules for Claude"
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
