//! Preserve the platform's user configuration without recursively copying it.
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};

/// The name of Sitta's rule file among the user's global rules. A user rule
/// of the same name would be shadowed, so the connection refuses it instead.
const RULE_FILE: &str = "sitta-task-rules.md";

/// The connection check reports this capability when the user enabled the
/// CLI's own terminal sandbox, which Bremen's profile turns off.
pub(super) const TERMINAL_SANDBOX: &str = "Antigravity terminal sandbox";

fn gemini_home() -> Result<PathBuf> {
    Ok(
        PathBuf::from(std::env::var_os("HOME").context("The user home directory is unavailable")?)
            .join(".gemini"),
    )
}

pub(super) fn inherit(root: &Path, allow_credits: bool, rules: Option<&str>) -> Result<Value> {
    inherit_from(root, &gemini_home()?, allow_credits, rules)
}

/// Whether the user's own settings turn on the CLI's terminal sandbox.
pub(super) fn user_terminal_sandbox() -> Result<bool> {
    terminal_sandbox_in(&gemini_home()?)
}

fn terminal_sandbox_in(home: &Path) -> Result<bool> {
    let settings: Value = match fs::read(home.join("antigravity-cli/settings.json")) {
        Ok(bytes) => serde_json::from_slice(&bytes)?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e.into()),
    };
    Ok(settings["enableTerminalSandbox"].as_bool() == Some(true))
}

fn inherit_from(
    root: &Path,
    home: &Path,
    allow_credits: bool,
    rules: Option<&str>,
) -> Result<Value> {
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
            if target.exists() {
                continue;
            }
            if rules.is_some() && entry.file_name() == "rules" && entry.path().is_dir() {
                // The CLI loads only the files directly inside the global
                // rules folder, so each entry of the user's folder is linked
                // into Sitta's own folder, which also carries the task rules.
                fs::create_dir(&target)?;
                for rule in fs::read_dir(entry.path())? {
                    let rule = rule?;
                    ensure!(
                        rule.file_name() != RULE_FILE,
                        "A user rule file conflicts with Bremen's task rule name"
                    );
                    std::os::unix::fs::symlink(rule.path(), target.join(rule.file_name()))?;
                }
                continue;
            }
            std::os::unix::fs::symlink(entry.path(), target)?;
        }
    }
    if let Some(rules) = rules {
        let folder = root.join("config/rules");
        if !folder.exists() {
            fs::create_dir(&folder)?;
        }
        fs::write(folder.join(RULE_FILE), rules)?;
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
    // Bremen already contains the whole process, and macOS cannot apply the
    // CLI's own sandbox inside another one: every command would fail.
    object.insert("enableTerminalSandbox".into(), json!(false));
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
        fs::create_dir_all(home.join("config/rules/nested"))?;
        fs::write(home.join("config/rules/style.md"), "user rule")?;
        fs::write(home.join("config/rules/nested/deep.md"), "nested rule")?;
        let original = json!({"useG1Credits":true,"modelProvider":"external","gcp":{"project":"user"},"permissions":{"allow":["mcp(custom)"]},"toolPermission":"strict","enableTerminalSandbox":true});
        fs::write(
            home.join("antigravity-cli/settings.json"),
            original.to_string(),
        )?;
        let hooks = super::inherit_from(&root, &home, false, Some("task rules"))?;
        assert!(hooks.get("user-hook").is_some());
        // The global rules folder is Sitta's own: the user's top-level rules
        // are linked into it next to the task rules, nested files stay out.
        let rules = root.join("config/rules");
        assert!(!fs::symlink_metadata(&rules)?.file_type().is_symlink());
        assert!(fs::symlink_metadata(rules.join("style.md"))?
            .file_type()
            .is_symlink());
        assert_eq!(fs::read_to_string(rules.join("style.md"))?, "user rule");
        // A nested entry is linked as is for `rules.json` references; the CLI
        // itself loads only the files directly inside the folder.
        assert!(fs::symlink_metadata(rules.join("nested"))?
            .file_type()
            .is_symlink());
        assert_eq!(fs::read_to_string(rules.join(RULE_FILE))?, "task rules");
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
        assert_eq!(settings["enableTerminalSandbox"], false);
        assert!(terminal_sandbox_in(&home)?);
        assert_eq!(
            serde_json::from_slice::<Value>(&fs::read(
                home.join("antigravity-cli/settings.json")
            )?)?,
            original
        );
        Ok(())
    }

    #[test]
    fn rules_folder_is_created_without_user_rules_and_refuses_a_name_clash() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let home = dir.path().join("home");
        fs::create_dir_all(home.join("config"))?;
        let fresh = || -> Result<PathBuf> {
            let root = dir
                .path()
                .join(format!("private-{}", fs::read_dir(dir.path())?.count()));
            fs::create_dir_all(root.join("config/agents"))?;
            fs::create_dir_all(root.join("config/projects"))?;
            fs::create_dir_all(root.join("antigravity-cli"))?;
            fs::write(root.join("config/agents/sitta.md"), "legacy")?;
            fs::write(root.join("config/mcp_config.json"), "{}")?;
            fs::write(root.join("config/projects/default-cli-project.json"), "{}")?;
            Ok(root)
        };
        let root = fresh()?;
        super::inherit_from(&root, &home, false, Some("task rules"))?;
        assert_eq!(
            fs::read_to_string(root.join("config/rules").join(RULE_FILE))?,
            "task rules"
        );
        // The connection check carries no task rules and links nothing extra.
        let root = fresh()?;
        super::inherit_from(&root, &home, false, None)?;
        assert!(!root.join("config/rules").exists());
        fs::create_dir_all(home.join("config/rules"))?;
        fs::write(home.join("config/rules").join(RULE_FILE), "user rule")?;
        let root = fresh()?;
        assert!(super::inherit_from(&root, &home, false, Some("task rules"))
            .unwrap_err()
            .to_string()
            .contains("conflicts with Bremen's task rule name"));
        Ok(())
    }
}

#[cfg(test)]
mod persistent_tests {
    use super::*;
    use crate::antigravity::isolation::Profile;

    #[test]
    fn reopening_refreshes_inheritance_without_touching_provider_data() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let dir = dir.path().canonicalize()?;
        let root = dir.join("profile");
        let home = dir.join("home");
        fs::create_dir_all(home.join("config/rules"))?;
        fs::create_dir_all(home.join("antigravity-cli"))?;
        fs::write(home.join("config/rules/removed.md"), "old rule")?;
        fs::write(home.join("AGENTS.md"), "old instructions")?;
        fs::write(home.join("config/hooks.json"), r#"{"old-hook":{}}"#)?;
        let first = Profile::persistent(Path::new("/bin/sh"), false, root.clone(), false)?;
        super::inherit_from(&root, &home, false, Some("first role"))?;
        // Any future CLI layout survives, including unknown companions/artifacts.
        fs::create_dir_all(root.join("future-cli-format/child"))?;
        let data = root.join("future-cli-format/child/data");
        fs::write(&data, "opaque state")?;
        drop(first);
        fs::remove_file(home.join("config/rules/removed.md"))?;
        fs::remove_file(home.join("AGENTS.md"))?;
        fs::write(home.join("config/rules/added.md"), "new rule")?;
        fs::write(home.join("config/hooks.json"), r#"{"new-hook":{}}"#)?;
        let settings = json!({"permissions":{"allow":["read_file(*)"]},"useG1Credits":false});
        fs::write(
            home.join("antigravity-cli/settings.json"),
            settings.to_string(),
        )?;
        let _second = Profile::persistent(Path::new("/bin/sh"), true, root.clone(), true)?;
        let hooks = super::inherit_from(&root, &home, true, Some("second role"))?;
        assert!(hooks.get("new-hook").is_some() && hooks.get("old-hook").is_none());
        assert!(!root.join("AGENTS.md").try_exists()?);
        assert!(fs::symlink_metadata(root.join("config/rules/removed.md")).is_err());
        assert_eq!(
            fs::read_to_string(root.join("config/rules/added.md"))?,
            "new rule"
        );
        assert_eq!(
            fs::read_to_string(root.join("config/rules").join(RULE_FILE))?,
            "second role"
        );
        let inherited: Value =
            serde_json::from_slice(&fs::read(root.join("antigravity-cli/settings.json"))?)?;
        assert_eq!(inherited["useG1Credits"], true);
        assert_eq!(inherited["permissions"], settings["permissions"]);
        assert_eq!(fs::read_to_string(data)?, "opaque state");
        assert_eq!(
            serde_json::from_slice::<Value>(&fs::read(
                home.join("antigravity-cli/settings.json")
            )?)?,
            settings
        );
        Ok(())
    }
}
