//! Git grants belong to one task branch. Remote hooks are an additional guard,
//! not a boundary against commands that explicitly bypass Git hooks.
use crate::supervisor::ProcessCommand;
use crate::Store;
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

pub(crate) struct GitProtection {
    pub metadata: Vec<PathBuf>,
    managed: bool,
    allowed: Vec<(PathBuf, bool)>,
    protected: Vec<PathBuf>,
    hooks: PathBuf,
    other_workspaces: Vec<PathBuf>,
    workspace: PathBuf,
}

#[derive(Serialize, Deserialize)]
struct HookState {
    branch: String,
    original: PathBuf,
}

fn git(workspace: &Path, args: &[&str]) -> Result<String> {
    let mut command = Command::new("/usr/bin/git");
    command.current_dir(workspace).args(args);
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("GIT_") {
            command.env_remove(key);
        }
    }
    let output = command.output()?;
    ensure!(
        output.status.success(),
        "Git: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}
fn shell(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}
fn quoted(path: &Path) -> Result<String> {
    let value = path.to_str().context("Git permission path must be UTF-8")?;
    ensure!(
        !value.chars().any(char::is_control),
        "Invalid Git permission path"
    );
    Ok(serde_json::to_string(value)?)
}

impl GitProtection {
    pub fn prepare(store: &Store, task_id: i64) -> Result<Option<Self>> {
        let metadata = store.git_write_directories(task_id)?;
        if metadata.is_empty() {
            return Ok(None);
        }
        let workspace = store.task(task_id)?.workspace;
        crate::git_workspace::validate_managed(&store.db, &workspace)?;
        let managed = store.git_workspace(task_id)?.and_then(|g| g.worktree);
        let gitdir = metadata[0].canonicalize()?;
        let common = metadata[1].canonicalize()?;
        let hooks = store
            .path
            .with_extension("git-hooks")
            .join(task_id.to_string());
        fs::create_dir_all(&hooks)?;
        let hooks = hooks.canonicalize()?;
        let state_path = hooks.join("state.json");
        let mut state: HookState = if state_path.exists() {
            serde_json::from_slice(&fs::read(&state_path)?)?
        } else {
            let branch = match &managed {
                Some(w) => format!("refs/heads/{}", w.branch),
                None => git(&workspace, &["symbolic-ref", "--quiet", "HEAD"]).unwrap_or_default(),
            };
            let original = git(
                &workspace,
                &["rev-parse", "--path-format=absolute", "--git-path", "hooks"],
            )?;
            let mut original = PathBuf::from(original);
            // Another current-folder task may already have installed its guard.
            // Chain the original user hook, not that task's branch restriction.
            if original.starts_with(store.path.with_extension("git-hooks")) {
                let previous: HookState =
                    serde_json::from_slice(&fs::read(original.join("state.json"))?)?;
                original = previous.original;
            }
            let state = HookState { branch, original };
            fs::write(&state_path, serde_json::to_vec(&state)?)?;
            state
        };
        if let Some(managed) = &managed {
            // The validated workspace record is authoritative after a merged
            // task continues on a new branch; preserve the user's original hooks.
            let branch = format!("refs/heads/{}", managed.branch);
            if state.branch != branch {
                state.branch = branch;
                fs::write(&state_path, serde_json::to_vec(&state)?)?;
            }
        }
        // Preserve the user's other hooks. The pre-push hook receives the same
        // arguments and input only after the task's remote guard succeeds.
        if state.original.is_dir() {
            for entry in fs::read_dir(&state.original)? {
                let entry = entry?;
                if entry.file_name() == "pre-push" {
                    continue;
                }
                let target = hooks.join(entry.file_name());
                if fs::symlink_metadata(&target).is_err() {
                    std::os::unix::fs::symlink(entry.path(), target)?;
                }
            }
        }
        let script = format!(
            r#"#!/bin/sh
set -eu
input=$(mktemp "${{TMPDIR:-/tmp}}/app-push.XXXXXX")
trap 'rm -f "$input"' EXIT HUP INT TERM
cat > "$input"
while read -r local_ref local_oid remote_ref remote_oid; do
    [ "$remote_ref" = {branch} ] && continue
    case "$local_oid" in
        *[!0]*) ;;
        *) echo "App: cannot delete another Git reference: $remote_ref" >&2; exit 1 ;;
    esac
    case "$remote_oid" in
        *[!0]*)
            if ! git merge-base --is-ancestor "$remote_oid" "$local_oid"; then
                echo "App: cannot replace another Git reference: $remote_ref" >&2
                exit 1
            fi ;;
    esac
done < "$input"
if [ -x {original} ]; then
    {original} "$@" < "$input"
fi
"#,
            branch = shell(&state.branch),
            original = shell(
                state
                    .original
                    .join("pre-push")
                    .to_str()
                    .context("Invalid Git hook path")?
            )
        );
        if fs::read(hooks.join("pre-push")).ok().as_deref() != Some(script.as_bytes()) {
            fs::write(hooks.join("pre-push"), script)?;
        }
        fs::set_permissions(hooks.join("pre-push"), fs::Permissions::from_mode(0o755))?;
        // Persist settings only in the app's managed worktree. Current-folder
        // tasks use the child environment so the user's later Git commands keep
        // their own hooks. Never enable the extension in the shared config.
        if managed.is_some()
            && git(
                &workspace,
                &["config", "--bool", "extensions.worktreeConfig"],
            )
            .ok()
            .as_deref()
                == Some("true")
        {
            ensure!(
                !fs::symlink_metadata(gitdir.join("config.worktree"))
                    .is_ok_and(|m| m.file_type().is_symlink()),
                "Git worktree configuration is a symbolic link"
            );
            let configured = git(
                &workspace,
                &[
                    "config",
                    "--worktree",
                    "--null",
                    "--get-regexp",
                    "^(core.hookspath|gc.auto|maintenance.auto)$",
                ],
            )
            .unwrap_or_default();
            let configured = configured
                .split('\0')
                .filter_map(|entry| entry.split_once('\n'))
                .collect::<BTreeMap<_, _>>();
            for (key, value) in [
                (
                    "core.hooksPath",
                    hooks.to_str().context("Invalid hook directory")?,
                ),
                ("gc.auto", "0"),
                ("maintenance.auto", "false"),
            ] {
                if configured.get(key.to_ascii_lowercase().as_str()).copied() != Some(value) {
                    git(&workspace, &["config", "--worktree", key, value])?;
                }
            }
        }
        let mut allowed = vec![
            (common.join("packed-refs.lock"), false),
            (gitdir.clone(), true),
            (common.join("objects"), true),
        ];
        if managed.is_some() {
            for path in [
                common.join(&state.branch),
                common.join("logs").join(&state.branch),
            ] {
                fs::create_dir_all(
                    path.parent()
                        .expect("Git metadata paths include a parent directory"),
                )?;
                allowed.push((PathBuf::from(format!("{}.lock", path.display())), false));
                allowed.push((path, false));
            }
            let branch = state
                .branch
                .strip_prefix("refs/heads/")
                .context("Invalid task branch")?;
            for remote in git(&workspace, &["remote"])?.lines() {
                for prefix in ["refs/remotes", "logs/refs/remotes"] {
                    let path = common.join(prefix).join(remote).join(branch);
                    fs::create_dir_all(
                        path.parent()
                            .expect("Git metadata paths include a parent directory"),
                    )?;
                    allowed.push((PathBuf::from(format!("{}.lock", path.display())), false));
                    allowed.push((path, false));
                }
            }
        }
        if managed.is_some() {
            for (path, subtree) in &allowed {
                if *subtree {
                    continue;
                }
                for path in path.ancestors().take_while(|path| *path != common) {
                    ensure!(
                        !fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink()),
                        "Git reference path is a symbolic link"
                    );
                }
            }
        }
        let other_workspaces = if managed.is_some() {
            git(&workspace, &["worktree", "list", "--porcelain", "-z"])?
                .split('\0')
                .filter_map(|field| field.strip_prefix("worktree "))
                .map(PathBuf::from)
                .filter(|path| path != &workspace)
                .collect()
        } else {
            Vec::new()
        };
        let protected = vec![
            common.join("objects/info"),
            gitdir.join("commondir"),
            gitdir.join("gitdir"),
            gitdir.join("config.worktree"),
            gitdir.join("config.worktree.lock"),
            gitdir.join("app-owner"),
        ];
        Ok(Some(Self {
            metadata,
            managed: managed.is_some(),
            allowed,
            protected,
            hooks,
            other_workspaces,
            workspace,
        }))
    }

    pub fn environment(&self, spec: &mut ProcessCommand) -> Result<()> {
        let inherited = spec
            .env
            .get(std::ffi::OsStr::new("GIT_CONFIG_COUNT"))
            .cloned()
            .or_else(|| std::env::var_os("GIT_CONFIG_COUNT"));
        let count: usize = inherited
            .map(|s| {
                s.to_str()
                    .context("Invalid Git config count")?
                    .parse()
                    .context("Invalid Git config count")
            })
            .transpose()?
            .unwrap_or(0);
        let overrides = [
            (
                "core.hooksPath",
                self.hooks.to_str().context("Invalid hook directory")?,
            ),
            ("gc.auto", "0"),
            ("maintenance.auto", "false"),
        ]
        .into_iter()
        .take(if self.managed { 3 } else { 1 })
        .enumerate();
        for (index, (key, value)) in overrides {
            spec.env.insert(
                format!("GIT_CONFIG_KEY_{}", count + index).into(),
                key.into(),
            );
            spec.env.insert(
                format!("GIT_CONFIG_VALUE_{}", count + index).into(),
                value.into(),
            );
        }
        spec.env.insert(
            "GIT_CONFIG_COUNT".into(),
            (count + if self.managed { 3 } else { 1 })
                .to_string()
                .into(),
        );
        Ok(())
    }

    pub fn seatbelt(&self) -> Result<String> {
        use std::fmt::Write as _;

        let mut rules = format!("(deny file-write* (subpath {}))", quoted(&self.hooks)?);
        if !self.managed {
            return Ok(rules);
        }
        let common = &self.metadata[1];
        for workspace in &self.other_workspaces {
            write!(rules, "(deny file-write* (require-all (subpath {}) (require-not (subpath {})) (require-not (subpath {}))))",
                quoted(workspace)?,
                quoted(common)?,
                quoted(&self.workspace)?).expect("Writing to a String cannot fail");
        }
        write!(
            rules,
            "(deny file-write* (require-all (subpath {})",
            quoted(common)?
        )
        .expect("Writing to a String cannot fail");
        for (path, subtree) in &self.allowed {
            write!(
                rules,
                " (require-not ({} {}))",
                if *subtree { "subpath" } else { "literal" },
                quoted(path)?
            )
            .expect("Writing to a String cannot fail");
        }
        rules.push_str("))");
        for path in &self.protected {
            write!(rules, "(deny file-write* (subpath {}))", quoted(path)?)
                .expect("Writing to a String cannot fail");
        }
        // Object content is immutable: Git writes tmp_obj_* then links/renames
        // it to its hash. Keep that path, but deny overwrites and cleanup.
        let objects = common.join("objects");
        let mut escaped = String::new();
        for c in objects
            .to_str()
            .context("Invalid object directory")?
            .chars()
        {
            if r#"\.^$|?*+()[]{}""#.contains(c) {
                escaped.push('\\');
            }
            escaped.push(c);
        }
        write!(rules, r#"(deny file-write-data file-write-unlink (regex #"^{escaped}/[0-9a-f][0-9a-f]/[0-9a-f]+$") (regex #"^{escaped}/pack/pack-[0-9a-f]+[.](pack|idx|rev|bitmap|promisor)$"))"#).expect("Writing to a String cannot fail");
        write!(rules, r#"(deny file-write-unlink (literal {}) (literal {}) (regex #"^{escaped}/[0-9a-f][0-9a-f]$"))
(deny file-write* (require-all (vnode-type SYMLINK) (subpath {})))"#, quoted(&objects)?, quoted(&objects.join("pack"))?, quoted(&objects)?).expect("Writing to a String cannot fail");
        // A writable alias must not turn a later task's grant into another ref.
        for (path, _) in &self.allowed {
            for parent in path.ancestors().take_while(|p| *p != common.as_path()) {
                write!(
                    rules,
                    "(deny file-write* (require-all (literal {}) (vnode-type SYMLINK)))",
                    quoted(parent)?
                )
                .expect("Writing to a String cannot fail");
                if parent != path {
                    write!(
                        rules,
                        "(deny file-write-unlink (literal {}))",
                        quoted(parent)?
                    )
                    .expect("Writing to a String cannot fail");
                }
            }
        }
        Ok(rules)
    }

    pub fn filesystem(&self) -> BTreeMap<PathBuf, &'static str> {
        let mut paths = BTreeMap::from([(self.hooks.clone(), "read")]);
        if self.managed {
            for path in &self.other_workspaces {
                paths.insert(path.clone(), "read");
            }
            paths.insert(self.workspace.clone(), "write");
            paths.insert(self.metadata[1].clone(), "read");
            for (path, _) in &self.allowed {
                paths.insert(path.clone(), "write");
            }
            for path in &self.protected {
                paths.insert(path.clone(), "read");
            }
        }
        paths
    }
}

#[cfg(test)]
mod tests;
