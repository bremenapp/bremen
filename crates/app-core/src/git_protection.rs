//! Git grants belong to one task branch. Remote hooks are an additional guard,
//! not a boundary against commands that explicitly bypass Git hooks. In an
//! app-managed worktree the role's sandbox only reads the repository's shared
//! object store. A `git` placed first on the role's PATH (`git.sh`) points Git
//! at the task's own store when it runs in the task's worktree; Bremen imports
//! the task's commits (`git_workspace::task_objects`). The system Git called
//! by path in the worktree cannot write objects there. That `git` also records
//! how each push ended, which Bremen saves for the page (`push_result`).
//! The remote guard reaches a role's Git through `GIT_CONFIG_PARAMETERS`, which
//! every Git version with `core.hooksPath` (2.9 and later) reads. Outside an
//! app-managed worktree the role runs the first `git` on its PATH, so a role
//! does not start when that Git is older than 2.9.
use crate::supervisor::ProcessCommand;
use crate::Store;
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

mod push_result;
pub(crate) use push_result::refresh as refresh_push;
pub use push_result::{PushOutcome, PushResult};

/// Fetch a single tip into this worktree's `FETCH_HEAD` without moving shared refs.
#[cfg(test)]
pub(crate) const FETCH_TIP: &[&str] = &[
    "fetch",
    "--no-tags",
    "--no-prune",
    "--no-prune-tags",
    "--no-recurse-submodules",
    "--refmap=",
    "--",
];

pub(crate) struct GitProtection {
    pub metadata: Vec<PathBuf>,
    /// The folder holding the role's `git`, for an app-managed worktree.
    shim: Option<PathBuf>,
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
            crate::durable_file::replace(&state_path, &serde_json::to_vec(&state)?)?;
            state
        };
        if let Some(managed) = &managed {
            // The validated workspace record is authoritative after a merged
            // task continues on a new branch; preserve the user's original hooks.
            let branch = format!("refs/heads/{}", managed.branch);
            if state.branch != branch {
                state.branch = branch;
                crate::durable_file::replace(&state_path, &serde_json::to_vec(&state)?)?;
            }
        }
        // Preserve the user's other hooks. The pre-push hook receives the same
        // arguments and input only after the task's remote guard succeeds.
        if state.original.is_dir() {
            for entry in fs::read_dir(&state.original)? {
                let entry = entry?;
                // `bin` holds the role's `git`, not a hook.
                if entry.file_name() == "pre-push" || entry.file_name() == SHIM_DIRECTORY {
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
        // Parallel roles of one task run Git through this hook while another
        // role's start rewrites it.
        if fs::read(hooks.join("pre-push")).ok().as_deref() != Some(script.as_bytes()) {
            crate::durable_file::replace_executable(&hooks.join("pre-push"), script.as_bytes())?;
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
        ];
        let store = managed
            .as_ref()
            .map(|_| crate::git_workspace::prepare_store(&gitdir))
            .transpose()?;
        let shim = store
            .as_ref()
            .map(|store| {
                let reported = git(&workspace, &["rev-parse", "--absolute-git-dir"])?;
                write_shim(
                    &hooks,
                    [&gitdir, Path::new(&reported)],
                    store,
                    &common.join("objects"),
                )
            })
            .transpose()?;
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
        let mut protected = vec![
            common.join("objects/info"),
            gitdir.join("commondir"),
            gitdir.join("gitdir"),
            gitdir.join("config.worktree"),
            gitdir.join("config.worktree.lock"),
            gitdir.join("app-owner"),
        ];
        // An alternates file there would lend the role's Git any store.
        if let Some(store) = &store {
            protected.push(store.join("info"));
        }
        Ok(Some(Self {
            metadata,
            shim,
            allowed,
            protected,
            hooks,
            other_workspaces,
            workspace,
        }))
    }

    /// Whether the task runs in an app-managed worktree, whose role finds
    /// Bremen's `git` first on its PATH.
    pub fn managed(&self) -> bool {
        self.shim.is_some()
    }

    pub fn environment(&self, spec: &mut ProcessCommand) -> Result<()> {
        for key in [
            "GH_TOKEN",
            "GH_ENTERPRISE_TOKEN",
            "GITHUB_TOKEN",
            "GITHUB_ENTERPRISE_TOKEN",
            "GIT_ASKPASS",
            "SSH_ASKPASS",
            "SSH_AUTH_SOCK",
        ] {
            spec.env.remove(std::ffi::OsStr::new(key));
            spec.env_remove.push(key.into());
        }
        if !self.managed() {
            require_hooks_path(
                &spec
                    .env
                    .get(std::ffi::OsStr::new("PATH"))
                    .cloned()
                    .or_else(|| std::env::var_os("PATH"))
                    .unwrap_or_default(),
            )?;
        }
        if let Some(shim) = &self.shim {
            let inherited = spec
                .env
                .get(std::ffi::OsStr::new("PATH"))
                .cloned()
                .or_else(|| std::env::var_os("PATH"))
                .unwrap_or_default();
            let paths = std::iter::once(shim.clone()).chain(std::env::split_paths(&inherited));
            spec.env.insert(
                "PATH".into(),
                std::env::join_paths(paths).context("Invalid command search path")?,
            );
        }
        // gc settings join the hook only in an app-managed worktree.
        let settings = if self.managed() { 3 } else { 1 };
        let overrides = [
            (
                "core.hooksPath",
                self.hooks.to_str().context("Invalid hook directory")?,
            ),
            ("gc.auto", "0"),
            ("maintenance.auto", "false"),
        ];
        let inherited = spec
            .env
            .get(std::ffi::OsStr::new(CONFIG_PARAMETERS))
            .cloned()
            .or_else(|| std::env::var_os(CONFIG_PARAMETERS));
        let inherited = inherited
            .as_deref()
            .map(|value| value.to_str().context("Invalid Git config parameters"))
            .transpose()?;
        spec.env.insert(
            CONFIG_PARAMETERS.into(),
            config_parameters(inherited, &overrides[..settings]).into(),
        );
        Ok(())
    }

    pub fn filesystem(&self) -> BTreeMap<PathBuf, &'static str> {
        let mut paths = BTreeMap::from([(self.hooks.clone(), "read")]);
        if self.managed() {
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

const SHIM_DIRECTORY: &str = "bin";

/// The oldest Git with `core.hooksPath`, which carries the remote guard.
const HOOKS_PATH_GIT: (u32, u32) = (2, 9);

/// Refuse a role whose first `git` on `path` would ignore the remote guard.
/// No `git` on the path means the role cannot push with Git at all.
fn require_hooks_path(path: &std::ffi::OsStr) -> Result<()> {
    let Some(git) = std::env::split_paths(path)
        .map(|directory| directory.join("git"))
        .find(|candidate| {
            fs::metadata(candidate)
                .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
        })
    else {
        return Ok(());
    };
    let output = Command::new(&git)
        .arg("--version")
        .output()
        .with_context(|| format!("Could not run {}", git.display()))?;
    let text = String::from_utf8_lossy(&output.stdout);
    let version = git_version(&text)
        .with_context(|| format!("Could not read the version of {}", git.display()))?;
    ensure!(
        version >= HOOKS_PATH_GIT,
        "{} is Git {}.{}. Bremen needs Git 2.9 or later to stop a role from deleting or overwriting other branches when it pushes. Update Git or put a newer Git first on PATH.",
        git.display(),
        version.0,
        version.1
    );
    Ok(())
}

/// The major and minor version in `git --version` output, such as
/// "git version 2.39.5 (Apple Git-154)".
fn git_version(output: &str) -> Option<(u32, u32)> {
    let version = output.trim().strip_prefix("git version ")?;
    let mut parts = version.split(|c: char| !c.is_ascii_digit());
    Some((parts.next()?.parse().ok()?, parts.next()?.parse().ok()?))
}

/// Every Git version reads settings from this variable, which `git -c` also
/// passes to the Git commands it starts. `GIT_CONFIG_COUNT` would be simpler,
/// but Git before 2.31 ignores it, which would drop the remote guard.
const CONFIG_PARAMETERS: &str = "GIT_CONFIG_PARAMETERS";

/// Append `settings` to `inherited` in the form Git before 2.31 reads: one
/// quoted `key=value` word per setting. Git 2.31 writes `'key'='value'`, which
/// older Git refuses. The last value of a key wins, so Bremen's settings go
/// after the inherited ones.
fn config_parameters(inherited: Option<&str>, settings: &[(&str, &str)]) -> String {
    let mut parameters = inherited.unwrap_or_default().trim().to_owned();
    for (key, value) in settings {
        if !parameters.is_empty() {
            parameters.push(' ');
        }
        parameters.push_str(&shell(&format!("{key}={value}")));
    }
    parameters
}

/// Write the role's `git` into `hooks/bin`, which only Bremen writes, and
/// return that folder. `gitdir` is the task's Git folder, resolved and as Git
/// reports it.
fn write_shim(hooks: &Path, gitdir: [&Path; 2], store: &Path, shared: &Path) -> Result<PathBuf> {
    let directory = hooks.join(SHIM_DIRECTORY);
    // A user hook named `bin` was linked here by an earlier version.
    if fs::symlink_metadata(&directory).is_ok_and(|m| m.file_type().is_symlink()) {
        fs::remove_file(&directory)?;
    }
    fs::create_dir_all(&directory)?;
    let path = |p: &Path| p.to_str().map(shell).context("Invalid Git path");
    // /usr/bin/git looks up the developer folder on every call. A missing or
    // moved binary only makes the shim treat the task's worktree as another
    // repository, whose writes the sandbox denies.
    let probe = Command::new("/usr/bin/xcrun")
        .args(["--find", "git"])
        .output()
        .ok()
        .filter(|out| out.status.success())
        .and_then(|out| String::from_utf8(out.stdout).ok())
        .map(|found| found.trim().to_owned())
        .filter(|found| Path::new(found).is_absolute())
        .unwrap_or_else(|| "/usr/bin/git".into());
    let script = include_str!("git_protection/git.sh")
        .replace("@PROBE@", &shell(&probe))
        .replace("@TASK@", &path(gitdir[0])?)
        .replace("@REPORTED@", &path(gitdir[1])?)
        .replace("@STORE@", &path(store)?)
        .replace(
            "@SHARED@",
            &shell(&crate::git_workspace::alternate_path(shared)?),
        );
    let git = directory.join("git");
    if fs::read(&git).ok().as_deref() != Some(script.as_bytes()) {
        crate::durable_file::replace_executable(&git, script.as_bytes())?;
    }
    fs::set_permissions(&git, fs::Permissions::from_mode(0o755))?;
    Ok(directory)
}

#[cfg(test)]
mod tests;
