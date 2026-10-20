//! Preserve the platform's user configuration without recursively copying it.
use anyhow::{Context, Result};
use serde_json::{json, Value};
use std::{
    fs,
    path::{Path, PathBuf},
};

pub(super) fn inherit(root: &Path, allow_credits: bool) -> Result<Value> {
    let home =
        PathBuf::from(std::env::var_os("HOME").context("The user home directory is unavailable")?)
            .join(".gemini");
    inherit_from(root, &home, allow_credits)
}

fn inherit_from(root: &Path, home: &Path, allow_credits: bool) -> Result<Value> {
    let config = home.join("config");
    fs::remove_file(root.join("config/agents/sitta.md"))?;
    fs::remove_dir(root.join("config/agents"))?;
    fs::remove_file(root.join("config/mcp_config.json"))?;
    fs::remove_file(root.join("config/projects/default-cli-project.json"))?;
    fs::remove_dir(root.join("config/projects"))?;
    if config.is_dir() {
        for entry in fs::read_dir(&config)? {
            let entry = entry?;
            if entry.file_name() == "hooks.json" {
                continue;
            }
            let target = root.join("config").join(entry.file_name());
            if !target.exists() {
                std::os::unix::fs::symlink(entry.path(), target)?;
            }
        }
    }
    for name in ["AGENTS.md", "GEMINI.md"] {
        if home.join(name).exists() {
            std::os::unix::fs::symlink(home.join(name), root.join(name))?;
        }
    }
    let read = |path: &Path| -> Result<Value> {
        match fs::read(path) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(json!({})),
            Err(e) => Err(e.into()),
        }
    };
    let mut settings = read(&home.join("antigravity-cli/settings.json"))?;
    let object = settings
        .as_object_mut()
        .context("Invalid Antigravity settings")?;
    object.insert("useG1Credits".into(), json!(allow_credits));
    object.insert("modelProvider".into(), json!(""));
    object.insert("gcp".into(), Value::Null);
    fs::write(
        root.join("antigravity-cli/settings.json"),
        serde_json::to_vec(&settings)?,
    )?;
    read(&config.join("hooks.json"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn user_tools_hooks_permissions_and_billing_are_preserved_in_private_profile() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let home = dir.path().join("home");
        let root = dir.path().join("private");
        for base in [&home, &root] {
            fs::create_dir_all(base.join("config/agents"))?;
            fs::create_dir_all(base.join("config/projects"))?;
            fs::create_dir_all(base.join("antigravity-cli"))?;
        }
        fs::write(root.join("config/agents/sitta.md"), "legacy")?;
        fs::write(root.join("config/mcp_config.json"), "{}")?;
        fs::write(root.join("config/projects/default-cli-project.json"), "{}")?;
        fs::write(home.join("config/agents/custom.md"), "platform helper")?;
        fs::write(
            home.join("config/mcp_config.json"),
            r#"{"mcpServers":{"custom":{}}}"#,
        )?;
        fs::write(home.join("config/projects/user.json"), "{}")?;
        fs::write(home.join("config/hooks.json"), r#"{"user-hook":{}}"#)?;
        let original = json!({"useG1Credits":true,"modelProvider":"external","gcp":{"project":"user"},"permissions":{"allow":["mcp(custom)"]},"toolPermission":"strict"});
        fs::write(
            home.join("antigravity-cli/settings.json"),
            original.to_string(),
        )?;
        let hooks = inherit_from(&root, &home, false)?;
        assert!(hooks.get("user-hook").is_some());
        assert_eq!(
            fs::read_to_string(root.join("config/agents/custom.md"))?,
            "platform helper"
        );
        assert!(root.join("config/projects/user.json").is_file());
        assert!(!root.join("config/agents/sitta.md").exists());
        assert!(fs::symlink_metadata(root.join("config/mcp_config.json"))?
            .file_type()
            .is_symlink());
        let settings: Value =
            serde_json::from_slice(&fs::read(root.join("antigravity-cli/settings.json"))?)?;
        assert_eq!(settings["permissions"], original["permissions"]);
        assert_eq!(settings["useG1Credits"], false);
        assert_eq!(settings["modelProvider"], "");
        assert!(settings["gcp"].is_null());
        assert_eq!(
            serde_json::from_slice::<Value>(&fs::read(
                home.join("antigravity-cli/settings.json")
            )?)?,
            original
        );
        Ok(())
    }
}
