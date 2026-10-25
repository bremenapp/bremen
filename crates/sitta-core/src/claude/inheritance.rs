//! Process containment for every Claude run; platform settings and
//! customizations remain visible.
use super::*;

use crate::supervisor::SIGNALS;

// Codex applies the same signal rule in its own sandbox; sandboxes cannot
// nest, so Claude's whole run is wrapped instead.

fn contain(spec: &mut ProcessCommand, profile: String) {
    let program = std::mem::replace(&mut spec.program, "/usr/bin/sandbox-exec".into());
    let args = std::mem::take(&mut spec.args);
    spec.args = vec!["-p".into(), profile.into(), program.into_os_string()];
    spec.args.extend(args);
}

// Resolve an absent settings file through its existing parent without creating it.
fn resolved(path: &Path) -> Result<PathBuf> {
    match path.canonicalize() {
        Ok(path) => Ok(path),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(resolved(
            path.parent()
                .context("Claude configuration has no existing parent")?,
        )?
        .join(
            path.file_name()
                .context("Invalid Claude configuration path")?,
        )),
        Err(error) => Err(error.into()),
    }
}

fn home(spec: &ProcessCommand) -> Result<PathBuf> {
    spec.env
        .get(std::ffi::OsStr::new("HOME"))
        .cloned()
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .context("The home directory is unavailable")
}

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
        .unwrap_or(home(spec)?.join(".claude"));
    Ok(workspace.join(path))
}

fn quoted(path: &Path) -> Result<String> {
    let path = resolved(path)?;
    let path = path.to_str().context("Invalid Claude sandbox path")?;
    ensure!(
        !path.chars().any(char::is_control),
        "Invalid Claude sandbox path"
    );
    Ok(serde_json::to_string(path)?)
}

pub(super) fn check_nested_sandbox(
    check: &crate::providers::compatibility::Check,
    spec: &ProcessCommand,
    workspace: &Path,
) {
    let setting = (|| -> Result<bool> {
        let path = config_directory(spec, workspace)?.join("settings.json");
        let bytes = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error.into()),
        };
        let settings: Value = serde_json::from_slice(&bytes)?;
        Ok(settings
            .pointer("/sandbox/enabled")
            .and_then(Value::as_bool)
            == Some(true))
    })();
    if let Some(enabled) = check.prefer("Claude Code sandbox setting", setting) {
        check.prefer(
            "Claude Code sandbox enabled",
            if enabled {
                Err(anyhow::anyhow!("Nested command sandbox"))
            } else {
                Ok(())
            },
        );
    }
}

pub(super) fn writer(
    spec: &mut ProcessCommand,
    workspace: &Path,
    git_metadata: &[PathBuf],
) -> Result<tempfile::TempDir> {
    // Keep the Unix socket path below macOS's limit so Claude does not fall back to /tmp/cc-socks-UID.
    let runtime = tempfile::Builder::new().prefix("sc-").tempdir_in("/tmp")?;
    let path = runtime.path().canonicalize()?;
    let mut profile = format!("(version 1)(allow default){SIGNALS}(deny file-write*)");
    // Claude stores sessions, debug logs and profile state in its selected config directory.
    let config = config_directory(spec, workspace)?;
    for directory in [workspace, &config, &path]
        .into_iter()
        .chain(git_metadata.iter().map(PathBuf::as_path))
    {
        profile.push_str(&format!(
            "(allow file-write* (subpath {}))",
            quoted(directory)?
        ));
    }
    let home = home(spec)?;
    // Claude 2.1.305 atomically updates ~/.claude.json using a sibling lock directory and temporary file.
    let global = resolved(&home.join(".claude.json"))?;
    let global_text = global.to_str().context("Invalid Claude settings path")?;
    ensure!(
        !global_text.chars().any(char::is_control),
        "Invalid Claude settings path"
    );
    // SBPL #"regex" literals preserve backslashes; JSON escaping would double them.
    let mut escaped = String::new();
    for c in global_text.chars() {
        if r#"\.^$|?*+()[]{}""#.contains(c) {
            escaped.push('\\');
        }
        escaped.push(c);
    }
    profile.push_str(&format!(
        "(allow file-write* (literal {}) (subpath {}) (regex #\"^{escaped}\\.tmp\\.[0-9]+\\.[0-9a-f]+$\"))",
        quoted(&global)?, quoted(&PathBuf::from(format!("{global_text}.lock")))?,
    ));
    // Claude 2.1.305 records native-install version locks here even with its updater disabled.
    let state = spec
        .env
        .get(std::ffi::OsStr::new("XDG_STATE_HOME"))
        .cloned()
        .or_else(|| std::env::var_os("XDG_STATE_HOME"))
        .map(PathBuf::from)
        .unwrap_or(home.join(".local/state"));
    profile.push_str(&format!(
        "(allow file-write* (subpath {}))",
        quoted(&state.join("claude/locks"))?
    ));
    // Claude 2.1.305 writes per-project MCP and error logs in this macOS CLI cache.
    profile.push_str(&format!(
        "(allow file-write* (subpath {}))",
        quoted(&home.join("Library/Caches/claude-cli-nodejs"))?
    ));
    // Shell streams and pseudoterminals need device writes.
    profile.push_str("(allow file-write* (subpath \"/dev\"))");
    contain(spec, profile);
    // The messaging socket must use this run's temporary directory, including when XDG_RUNTIME_DIR is inherited.
    for key in ["TMPDIR", "CLAUDE_CODE_TMPDIR", "XDG_RUNTIME_DIR"] {
        spec.env.insert(key.into(), path.as_os_str().into());
    }
    spec.env_remove.retain(|key| !spec.env.contains_key(key));
    Ok(runtime)
}

pub(super) fn read_only(spec: &mut ProcessCommand) -> Result<tempfile::TempDir> {
    let runtime = tempfile::Builder::new().prefix("sitta-claude-").tempdir()?;
    let path = runtime.path().canonicalize()?;
    let quoted = serde_json::to_string(path.to_str().context("invalid runtime path")?)?;
    contain(spec, format!("(version 1)(allow default){SIGNALS}(deny file-write*)(allow file-write* (subpath {quoted}) (literal \"/dev/null\") (literal \"/dev/stderr\") (literal \"/dev/ptmx\") (regex #\"^/dev/ttys[0-9]+$\"))"));
    for key in ["TMPDIR", "CLAUDE_CODE_TMPDIR"] {
        spec.env.insert(key.into(), path.as_os_str().into());
    }
    spec.env_remove.retain(|key| !spec.env.contains_key(key));
    Ok(runtime)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Run `script` the way a contained Claude run would start it.
    fn run(
        wrap: impl Fn(&mut ProcessCommand) -> tempfile::TempDir,
        script: &str,
    ) -> std::process::Output {
        let mut spec = ProcessCommand::new("/bin/sh");
        spec.args = vec!["-c".into(), script.into()];
        let _runtime = wrap(&mut spec);
        output(&spec)
    }

    #[test]
    fn runs_signal_only_their_own_processes() {
        for read_only_run in [false, true] {
            let mut outside = std::process::Command::new("/bin/sleep")
                .arg("30")
                .spawn()
                .unwrap();
            let script = format!(
                "kill {} 2>/dev/null && echo outside; sleep 30 & kill $! && echo own",
                outside.id()
            );
            let output = if read_only_run {
                run(|spec| read_only(spec).unwrap(), &script)
            } else {
                run(
                    |spec| writer(spec, &std::env::temp_dir(), &[]).unwrap(),
                    &script,
                )
            };
            assert_eq!(
                String::from_utf8_lossy(&output.stdout),
                "own\n",
                "read_only={read_only_run}"
            );
            assert!(
                outside.try_wait().unwrap().is_none(),
                "the outside process keeps running"
            );
            outside.kill().unwrap();
            outside.wait().unwrap();
        }
    }
    fn output(spec: &ProcessCommand) -> std::process::Output {
        let mut command = Command::new(&spec.program);
        command.args(&spec.args).envs(&spec.env);
        for key in &spec.env_remove {
            command.env_remove(key);
        }
        command.output().unwrap()
    }

    #[test]
    fn file_writes_stay_in_the_workspace_cli_state_and_this_runs_temp_directory() -> Result<()> {
        use std::{fs, os::unix::fs::symlink};
        let root = tempfile::tempdir()?;
        // Exercise JSON and regex quoting, plus a symlinked configuration directory.
        let home = root.path().join("home [a.b]");
        let workspace = root.path().join("workspace");
        let config = root.path().join("profile target");
        let outside = root.path().join("outside");
        for path in [
            &home,
            &workspace,
            &config,
            &outside,
            &home.join(".local/state/claude/locks"),
            &home.join("Library/Caches/claude-cli-nodejs"),
            &home.join(".claude.json.lock"),
        ] {
            fs::create_dir_all(path)?;
        }
        let link = home.join("selected-profile");
        symlink(&config, &link)?;
        fs::write(outside.join("existing"), "original")?;
        symlink(&outside, workspace.join("escape"))?;
        let other_runtime = tempfile::tempdir()?;
        for writes in [true, false] {
            let mut spec = ProcessCommand::new("/bin/sh");
            spec.env
                .insert("HOME".into(), home.clone().into_os_string());
            spec.env
                .insert("CLAUDE_CONFIG_DIR".into(), link.clone().into_os_string());
            spec.env.insert(
                "XDG_STATE_HOME".into(),
                home.join(".local/state").into_os_string(),
            );
            let runtime = if writes {
                writer(&mut spec, &workspace, &[])?
            } else {
                read_only(&mut spec)?
            };
            let allowed = [
                workspace.join("result"),
                config.join("session"),
                home.join(".claude.json"),
                home.join(".claude.json.tmp.123.abcd"),
                home.join(".claude.json.lock/owner"),
                home.join(".local/state/claude/locks/2.1.305.lock.tmp.abcd"),
                home.join("Library/Caches/claude-cli-nodejs/log"),
            ];
            for path in allowed {
                spec.args.truncate(3);
                spec.args.extend([
                    "-c".into(),
                    "printf written > \"$1\"".into(),
                    "probe".into(),
                    path.clone().into_os_string(),
                ]);
                assert_eq!(output(&spec).status.success(), writes, "{}", path.display());
                if writes {
                    fs::remove_file(path)?;
                }
            }
            for path in [
                outside.join("new"),
                outside.join("existing"),
                workspace.join("escape/new"),
                other_runtime.path().join("other-run"),
                home.join(".claude.json.extra"),
                home.join(".claudeXjson.tmp.123.abcd"),
                home.join("Library/Caches/other"),
                home.join(".local/state/claude/other"),
            ] {
                spec.args.truncate(3);
                spec.args.extend([
                    "-c".into(),
                    "printf forbidden > \"$1\"".into(),
                    "probe".into(),
                    path.clone().into_os_string(),
                ]);
                assert!(!output(&spec).status.success(), "{}", path.display());
            }
            assert_eq!(fs::read_to_string(outside.join("existing"))?, "original");
            spec.args.truncate(3);
            spec.args.extend(["-c".into(), "test \"$TMPDIR\" = \"$CLAUDE_CODE_TMPDIR\" && printf temp > \"$TMPDIR/file\" && printf device > /dev/null".into()]);
            assert!(output(&spec).status.success());
            assert_eq!(fs::read_to_string(runtime.path().join("file"))?, "temp");
        }
        Ok(())
    }

    #[test]
    fn linked_worktree_can_commit_without_writing_source_files() -> Result<()> {
        use std::fs;
        let root = tempfile::tempdir()?;
        let source = root.path().join("source");
        let workspace = root.path().join("task");
        fs::create_dir(&source)?;
        let git = |cwd: &Path, args: &[&str]| -> Result<()> {
            let status = Command::new("/usr/bin/git")
                .current_dir(cwd)
                .args([
                    "-c",
                    "user.name=Fixture",
                    "-c",
                    "user.email=fixture@example.test",
                    "-c",
                    "commit.gpgSign=false",
                    "-c",
                    "core.hooksPath=/dev/null",
                ])
                .args(args)
                .output()?;
            ensure!(
                status.status.success(),
                "{}",
                String::from_utf8_lossy(&status.stderr)
            );
            Ok(())
        };
        git(&source, &["init", "-q"])?;
        fs::write(source.join("file"), "source")?;
        git(&source, &["add", "file"])?;
        git(&source, &["commit", "-qm", "initial"])?;
        git(
            &source,
            &[
                "worktree",
                "add",
                "-qb",
                "task",
                workspace.to_str().unwrap(),
            ],
        )?;
        let mut spec = ProcessCommand::new("/usr/bin/git");
        let mut store = Store::open(&root.path().join("tasks.sqlite"))?;
        let task = store.create_task("current linked worktree", &workspace)?;
        let metadata = store.git_write_directories(task.id)?;
        assert!(metadata.contains(&source.join(".git").canonicalize()?));
        let _runtime = writer(&mut spec, &workspace, &metadata)?;
        fs::write(workspace.join("file"), "task")?;
        spec.args.extend([
            "-C".into(),
            workspace.clone().into_os_string(),
            "add".into(),
            "file".into(),
        ]);
        assert!(output(&spec).status.success());
        spec.args.truncate(3);
        spec.args.extend(["-C".into(), workspace.into_os_string()]);
        spec.args.extend(
            [
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.test",
                "-c",
                "commit.gpgSign=false",
                "-c",
                "core.hooksPath=/dev/null",
                "commit",
                "-qm",
                "task",
            ]
            .map(Into::into),
        );
        let committed = output(&spec);
        assert!(
            committed.status.success(),
            "{}",
            String::from_utf8_lossy(&committed.stderr)
        );
        spec.args.truncate(2);
        spec.args.extend([
            "/bin/sh".into(),
            "-c".into(),
            "printf changed > \"$1\"".into(),
            "probe".into(),
            source.join("file").into_os_string(),
        ]);
        assert!(!output(&spec).status.success());
        assert_eq!(fs::read_to_string(source.join("file"))?, "source");
        Ok(())
    }

    #[test]
    fn nested_sandbox_is_an_optional_caveat_and_never_changes_settings() -> Result<()> {
        use std::fs;
        let root = tempfile::tempdir()?;
        let path = root.path().join("settings.json");
        let mut spec = ProcessCommand::new("/bin/true");
        apply_profile(&mut spec, Some(root.path()));
        for (contents, expected) in [
            (None, None),
            (Some("{}"), None),
            (Some(r#"{"sandbox":{"enabled":false}}"#), None),
            (
                Some(r#"{"sandbox":{"enabled":true},"permissions":{"defaultMode":"auto"}}"#),
                Some("Claude Code sandbox enabled"),
            ),
            (Some("invalid"), Some("Claude Code sandbox setting")),
        ] {
            if let Some(contents) = contents {
                fs::write(&path, contents)?;
            }
            let check = crate::providers::compatibility::Check::new(
                crate::providers::Provider::Claude,
                "2.1.305",
            );
            check_nested_sandbox(&check, &spec, root.path());
            assert_eq!(check.unverified(), expected.into_iter().collect::<Vec<_>>());
            assert_eq!(fs::read_to_string(&path).ok().as_deref(), contents);
        }
        Ok(())
    }
}
