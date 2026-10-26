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

// A rule for a path and, when it differs, for the path its links resolve to.
fn rules(path: &Path, suffix: &str, into: &mut std::collections::BTreeSet<String>) -> Result<()> {
    into.insert(rule(path, suffix)?);
    if let Ok(target) = path.canonicalize() {
        into.insert(rule(&target, suffix)?);
    }
    Ok(())
}

/// Work inside the task, reads and network run without asking; edits outside
/// the task come to the host as approval requests, since Bremen fixes the
/// permission mode to `default`. A `work` run also asks before leaving the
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
    // gh need the system trust service to verify TLS.
    let mut sandbox = json!({
        "enabled": true,
        "failIfUnavailable": true,
        "allowUnsandboxedCommands": writes,
        "network": {"allowedDomains": ["*"]},
        "enableWeakerNetworkIsolation": true,
    });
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
            rules(&base.join(name), suffix, &mut deny)?;
        }
    }
    let mut allow: std::collections::BTreeSet<String> =
        ["Read", "Glob", "Grep", "WebFetch", "WebSearch"]
            .map(String::from)
            .into();
    let permissions = if writes {
        rules(workspace, "/**", &mut allow)?;
        rules(runtime, "/**", &mut allow)?;
        // An allow rule from any settings source would otherwise approve the
        // unsandboxed retry without a host decision.
        json!({"ask": ["Bash(dangerouslyDisableSandbox:true)"], "deny": deny, "allow": allow})
    } else {
        let mut unwritten = vec![workspace.to_path_buf()];
        unwritten.extend_from_slice(git_metadata);
        sandbox["filesystem"] = json!({"denyWrite": unwritten});
        deny.extend(["Edit", "Write", "NotebookEdit"].map(String::from));
        json!({"deny": deny, "allow": allow})
    };
    settings["sandbox"] = sandbox;
    settings["permissions"] = permissions.clone();
    spec.args[index] = serde_json::to_string(&settings)?.into();
    // The user's own mode could otherwise pass edits outside the task
    // without a request (bypass) or through a classifier (auto).
    spec.args
        .extend(["--permission-mode".into(), "default".into()]);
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
