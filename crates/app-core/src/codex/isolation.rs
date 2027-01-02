//! Enforce filesystem and registry access while retaining platform rules.
//! A run that does not write the task extends `:read-only`, a writing run
//! `:workspace`, and every run denies Bremen's control database. The profile
//! and the switch from inline extra permissions to `request_permissions` are
//! checked before the model runs.
use super::{ensure, json, Context, Path, PathBuf, ProcessCommand, Result, Store, Value};
use std::collections::BTreeSet;
use std::os::unix::fs::MetadataExt;

// Codex 0.159.2 sandbox_permissions_preserving_denied_reads normalizes
// require_escalated to default permissions when denied reads are active:
// https://github.com/openai/codex/blob/rust-v0.159.2/codex-rs/core/src/tools/sandboxing.rs
// Keep the official approval request consistent with the enforced profile.
pub(super) const PERMISSION_INSTRUCTIONS: &str = "Filesystem approvals in Bremen use request_permissions. Before a role-permitted write outside writable roots, call request_permissions with only the needed absolute paths in permissions.file_system.write and a reason. Wait for the grant, then run the command with default sandbox permissions. If denied, do not attempt the write. exec_command with sandbox_permissions=require_escalated stays sandboxed in this profile and does not request approval. Denied reads and role restrictions remain in force.";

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
        let name = format!("app-{}", crate::identity::fresh()?);
        let parent = if writes { ":workspace" } else { ":read-only" };
        let database = store.path.canonicalize()?;
        let mut filesystem = serde_json::Map::new();
        // A saved execpolicy allow can otherwise bypass workspace-write.
        // Official denied-read restrictions retain the filesystem sandbox even
        // for those rules. Role tools access this control DB through the host.
        for suffix in ["", "-wal", "-shm"] {
            filesystem.insert(format!("{}{suffix}", database.display()), json!("deny"));
        }
        if let Some(git) = git.filter(|_| writes) {
            for (path, access) in git.filesystem() {
                filesystem.insert(path.to_string_lossy().into_owned(), json!(access));
            }
        }
        let domains = crate::providers::network::REGISTRIES.map(|host| (host, "allow"));
        let mut profile = json!({"extends":parent, "network":{"enabled":true,
            "allow_upstream_proxy":false,"domains":std::collections::BTreeMap::from(domains)}});
        let entries = domains
            .map(|(host, access)| format!(r#""{host}"="{access}""#))
            .join(",");
        if !filesystem.is_empty() {
            profile["filesystem"] = json!(filesystem);
        }
        spec.args.extend([
            "-c".into(),
            format!("default_permissions={}", serde_json::to_string(&name)?).into(),
        ]);
        // Inline extra permissions can inherit a saved command allow. Separate
        // permission requests have their own official user approval boundary.
        spec.args.extend([
            "--disable".into(),
            "exec_permission_approvals".into(),
            "--enable".into(),
            "request_permissions_tool".into(),
        ]);
        spec.args.extend([
            "-c".into(),
            format!(
                "permissions.{name}.extends={}",
                serde_json::to_string(parent)?
            )
            .into(),
        ]);
        spec.args.extend([
            "--enable".into(),
            "network_proxy".into(),
            "-c".into(),
            format!("permissions.{name}.network.enabled=true").into(),
            "-c".into(),
            format!("permissions.{name}.network.allow_upstream_proxy=false").into(),
            "-c".into(),
            format!("permissions.{name}.network.domains={{{entries}}}").into(),
        ]);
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
        ensure!(
            config
                .pointer("/features/exec_permission_approvals")
                .and_then(Value::as_bool)
                == Some(false)
                && config
                    .pointer("/features/request_permissions_tool")
                    .and_then(Value::as_bool)
                    == Some(true),
            "Codex filesystem permission approvals were not applied"
        );
        ensure!(
            config.pointer("/features/network_proxy") == Some(&Value::Bool(true)),
            "Codex network proxy is unavailable"
        );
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
    use crate::providers::ApprovalDecision;
    use std::collections::BTreeMap;
    use std::fs;
    use std::io::{BufRead, BufReader, Write};
    use std::process::Command;
    use std::process::Stdio;

    #[test]
    #[ignore = "offline CLI compatibility; run scripts/check-cli.sh"]
    fn saved_command_allows_cannot_bypass_role_write_boundaries() -> Result<()> {
        for writes in [true, false] {
            check_native_write_boundary(writes)?;
        }
        Ok(())
    }

    fn check_native_write_boundary(writes: bool) -> Result<()> {
        let directory = tempfile::tempdir()?;
        let root = directory.path().canonicalize()?;
        let workspace = root.join("workspace");
        let home = root.join("codex-home");
        fs::create_dir(&workspace)?;
        fs::create_dir(&home)?;
        // The app may inherit a TMPDIR that passes through a link.
        let temporary = root.join("temporary");
        fs::create_dir(&temporary)?;
        std::os::unix::fs::symlink(&temporary, root.join("linked-temporary"))?;
        let store = Store::open(&root.join("control.db"))?;
        let mut spec = crate::providers::launcher::command(Path::new("/usr/bin/false"))?;
        let policy = NativePolicy::apply(&mut spec, &store, &workspace, &home, writes, None)?;
        let mut child = Command::new("/usr/bin/python3")
            .args([
                "-B",
                "-c",
                include_str!("../../tests/support/codex_permissions.py"),
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let arguments: Vec<_> = spec
            .args
            .iter()
            .map(|arg| arg.to_str().context("fixture arguments must be UTF-8"))
            .collect::<Result<_>>()?;
        fn text(v: &std::ffi::OsStr) -> Result<&str> {
            v.to_str().context("fixture environment must be UTF-8")
        }
        let environment = spec
            .env
            .iter()
            .map(|(key, value)| Ok((text(key)?, text(value)?)))
            .collect::<Result<BTreeMap<_, _>>>()?;
        let input = json!({"root":root,"database":store.path,"args":arguments,"env":environment,"inherited_tmpdir":root.join("linked-temporary"),"name":policy.name,"instructions":PERMISSION_INSTRUCTIONS,"readonly":!writes});
        let mut stdin = child.stdin.take().context("missing fixture input")?;
        let stdout = child.stdout.take().context("missing fixture output")?;
        let replies = (|| -> Result<()> {
            writeln!(stdin, "{input}")?;
            for line in BufReader::new(stdout).lines() {
                let request: Value = serde_json::from_str(&line?)?;
                if request["method"] == "item/permissions/requestApproval" {
                    let decision = if request["accept"] == true {
                        ApprovalDecision::Approve
                    } else {
                        ApprovalDecision::Decline
                    };
                    // Use the same choices and validation as respond_native,
                    // preserving the installed CLI's proposed permission data.
                    let response = super::super::approval_choice::choices(
                        "item/permissions/requestApproval",
                        &request["params"],
                    )
                    .iter()
                    .find_map(|choice| {
                        super::super::approval_choice::response(
                            "item/permissions/requestApproval",
                            &request["params"],
                            &choice.response,
                        )
                        .ok()
                        .filter(|response| response.decision == decision)
                    })
                    .context("missing native permission choice")?;
                    let content = response.content.context("missing native response")?;
                    writeln!(stdin, "{content}")?;
                } else {
                    ensure!(request["status"].is_string(), "invalid fixture output");
                }
            }
            Ok(())
        })();
        drop(stdin);
        if replies.is_err() {
            let _ = child.kill();
        }
        let output = child.wait_with_output()?;
        replies?;
        ensure!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(())
    }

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
        let mut config = json!({"permissions":{&policy.name:policy.profile},"features":{"network_proxy":true,"exec_permission_approvals":false,"request_permissions_tool":true}});
        policy.verify(&config)?;
        config["features"]["network_proxy"] = json!(false);
        assert!(policy.verify(&config).is_err());
        config["features"]["network_proxy"] = json!(true);
        let mut wider = config.clone();
        wider["permissions"][&policy.name]["network"]["domains"]["example.org"] = json!("allow");
        assert!(policy.verify(&wider).is_err());
        config["features"]["exec_permission_approvals"] = json!(true);
        assert!(policy.verify(&config).is_err());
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
