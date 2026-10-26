//! Apply the role's read-only boundary without hiding platform permission rules.
use super::{ensure, json, Context, Path, PathBuf, ProcessCommand, Result, Store, Value};
use std::collections::BTreeSet;
use std::os::unix::fs::MetadataExt;

pub(super) struct NativePolicy {
    pub name: String,
    profile: Value,
    bindings: Vec<(PathBuf, Option<Binding>)>,
}

#[derive(PartialEq)]
struct Binding {
    resolved: PathBuf,
    link_identity: (u64, u64),
    target_identity: (u64, u64),
}

fn binding(path: &Path) -> Result<Option<Binding>> {
    let resolved = match path.canonicalize() {
        Ok(path) => path,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let link = std::fs::symlink_metadata(path)?;
    let target = std::fs::metadata(&resolved)?;
    Ok(Some(Binding {
        resolved,
        link_identity: (link.dev(), link.ino()),
        target_identity: (target.dev(), target.ino()),
    }))
}

fn quoted(path: &Path) -> Result<String> {
    let path = path
        .to_str()
        .context("Codex permission path must be UTF-8")?;
    ensure!(
        !path.chars().any(char::is_control),
        "invalid Codex permission path"
    );
    Ok(serde_json::to_string(path)?)
}

impl NativePolicy {
    pub fn apply(
        spec: &mut ProcessCommand,
        store: &Store,
        workspace: &Path,
        home: &Path,
        writes: bool,
        git: Option<&crate::git_protection::GitProtection>,
    ) -> Result<Self> {
        let name = format!("sitta-{}", crate::identity::fresh()?);
        let parent = if writes { ":workspace" } else { ":read-only" };
        let database = store.path.canonicalize()?;
        let mut filesystem = serde_json::Map::new();
        if !writes {
            for suffix in ["", "-wal", "-shm"] {
                filesystem.insert(format!("{}{suffix}", database.display()), json!("deny"));
            }
        }
        if let Some(git) = git.filter(|_| writes) {
            for (path, access) in git.filesystem() {
                filesystem.insert(path.to_string_lossy().into_owned(), json!(access));
            }
        }
        // A denied read is preserved by Codex even after an approved command
        // fails in its sandbox. Without it, untrusted may retry unsandboxed.
        let mut profile = json!({"extends":parent});
        if !writes {
            profile["network"] = json!({"enabled":false});
        }
        if !filesystem.is_empty() {
            profile["filesystem"] = json!(filesystem);
        }
        spec.args.extend([
            "-c".into(),
            format!("default_permissions={}", serde_json::to_string(&name)?).into(),
        ]);
        spec.args.extend([
            "-c".into(),
            format!(
                "permissions.{name}.extends={}",
                serde_json::to_string(parent)?
            )
            .into(),
        ]);
        if !writes {
            spec.args.extend([
                "-c".into(),
                format!("permissions.{name}.network.enabled=false").into(),
            ]);
        }
        // One inline table: Codex splits a dotted -c key at every dot, so a
        // path such as tasks.sqlite can't be part of the key.
        if !filesystem.is_empty() {
            let mut entries = Vec::new();
            for (path, access) in &filesystem {
                entries.push(format!("{}={access}", quoted(Path::new(path))?));
            }
            spec.args.extend([
                "-c".into(),
                format!("permissions.{name}.filesystem={{{}}}", entries.join(",")).into(),
            ]);
        }
        ensure!(home.is_absolute(), "Codex home must be absolute");
        let mut roots = BTreeSet::from([home.to_owned(), PathBuf::from("/etc/codex")]);
        roots.extend(workspace.ancestors().map(|path| path.join(".codex")));
        let mut bindings = Vec::new();
        for root in roots {
            bindings.push((root.clone(), binding(&root)?));
        }
        Ok(Self {
            name,
            profile,
            bindings,
        })
    }

    // The supported CLI loads execpolicy once while creating the session.
    // Recheck before and after that load, before any model activity, so ordinary
    // concurrent config-root replacements cannot import a new saved grant.
    pub fn verify_bindings(&self) -> Result<()> {
        for (path, expected) in &self.bindings {
            ensure!(
                &binding(path)? == expected,
                "Codex configuration directory changed during startup"
            );
        }
        Ok(())
    }

    pub fn verify(&self, config: &Value) -> Result<()> {
        self.verify_bindings()?;
        fn without_null_fields(value: &Value) -> Value {
            match value {
                Value::Object(fields) => Value::Object(
                    fields
                        .iter()
                        .filter(|(_, value)| !value.is_null())
                        .map(|(key, value)| (key.clone(), without_null_fields(value)))
                        .collect(),
                ),
                _ => value.clone(),
            }
        }
        ensure!(
            config
                .get("permissions")
                .and_then(|p| p.get(&self.name))
                .map(without_null_fields)
                .as_ref()
                == Some(&self.profile),
            "Codex native permission profile changed"
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::process::Command;

    #[test]
    fn changing_configuration_alias_rejects_startup_before_model_activity() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let root = directory.path().canonicalize()?;
        let workspace = root.join("workspace");
        let original = root.join("original");
        let replacement = root.join("replacement");
        for path in [&workspace, &original, &replacement] {
            fs::create_dir(path)?;
        }
        let config = workspace.join(".codex");
        std::os::unix::fs::symlink(&original, &config)?;
        let store = Store::open(&root.join("control.db"))?;
        let mut spec = ProcessCommand::new("codex".into());
        let policy = NativePolicy::apply(&mut spec, &store, &workspace, &root, false, None)?;
        policy.verify_bindings()?;
        fs::remove_file(&config)?;
        std::os::unix::fs::symlink(&replacement, &config)?;
        assert!(policy.verify_bindings().is_err());
        Ok(())
    }

    #[test]
    fn readonly_profile_preserves_saved_rules_and_instructions() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let root = directory.path().canonicalize()?;
        let workspace = root.join("workspace");
        let config = workspace.join(".codex");
        fs::create_dir_all(&config)?;
        let rules = root.join("saved-grants");
        fs::create_dir(&rules)?;
        fs::write(
            rules.join("allow.rules"),
            "prefix_rule(pattern=[\"cat\"], decision=\"allow\")",
        )?;
        std::os::unix::fs::symlink(&rules, config.join("rules"))?;
        fs::write(workspace.join("AGENTS.md"), "inherited instructions")?;
        let store = Store::open(&root.join("control.db"))?;
        let mut spec = ProcessCommand::new("/usr/bin/python3".into());
        let policy = NativePolicy::apply(&mut spec, &store, &workspace, &root, false, None)?;
        policy.verify(&json!({"permissions":{&policy.name:policy.profile}}))?;
        let output = Command::new(&spec.program)
            .args(["-c", r#"
import pathlib, subprocess, sys
workspace, rules = map(pathlib.Path, sys.argv[1:])
for path in (workspace / '.codex/rules', rules):
    assert (path / 'allow.rules').read_text().startswith('prefix_rule')
assert (workspace / 'AGENTS.md').read_text() == 'inherited instructions'
profile = '(version 1)(allow default)(deny file-write*)'
child = subprocess.run(['/usr/bin/sandbox-exec', '-p', profile, '/bin/sh', '-c',
    'echo forbidden > "$1"', 'sh', str(workspace / 'forbidden')], capture_output=True)
assert child.returncode != 0
assert not (workspace / 'forbidden').exists()
read = subprocess.run(['/usr/bin/sandbox-exec', '-p', profile, '/bin/cat', str(workspace / 'AGENTS.md')], capture_output=True)
assert read.returncode == 0, read.stderr
assert read.stdout == b'inherited instructions'
"#])
            .args([&workspace, &rules])
            .output()?;
        ensure!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(())
    }
}
