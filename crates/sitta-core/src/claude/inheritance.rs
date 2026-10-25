//! Process containment for every Claude run; platform settings and
//! customizations remain visible.
use super::*;

use crate::supervisor::SIGNALS;

// Codex applies the same signal rule in its own sandbox; sandboxes cannot
// nest, so Claude's whole run is wrapped instead.

fn contain(spec: &mut ProcessCommand, profile: String) {
    let program = std::mem::replace(&mut spec.program, crate::supervisor::sandbox_exec());
    let args = std::mem::take(&mut spec.args);
    spec.args = vec!["-p".into(), profile.into(), program.into_os_string()];
    spec.args.extend(args);
}

// Resolve absent paths through their parents and symlinks without creating them.
fn resolved(path: &Path) -> Result<PathBuf> {
    match path.canonicalize() {
        Ok(path) => Ok(path),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let parent = path
                .parent()
                .context("Claude configuration has no existing parent")?;
            if let Ok(target) = std::fs::read_link(path) {
                return resolved(&parent.join(target));
            }
            Ok(resolved(parent)?.join(
                path.file_name()
                    .context("Invalid Claude configuration path")?,
            ))
        }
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
    literal(&path)
}

fn literal(path: &Path) -> Result<String> {
    let path = path.to_str().context("Invalid Claude sandbox path")?;
    ensure!(
        !path.chars().any(char::is_control),
        "Invalid Claude sandbox path"
    );
    Ok(serde_json::to_string(path)?)
}

// A run must not replace an allowed root (or one of its aliases) with a link
// that a later run would resolve into a broader write grant. Ancestors must
// also stay in place, including when a prepared directory is renamed over one.
fn protect_roots(profile: &mut String, roots: &[PathBuf]) -> Result<()> {
    let mut pending = roots.to_vec();
    let mut seen = std::collections::BTreeSet::new();
    let mut protected = std::collections::BTreeMap::<PathBuf, bool>::new();
    while let Some(path) = pending.pop() {
        if !seen.insert(path.clone()) {
            continue;
        }
        for (index, ancestor) in path.ancestors().enumerate() {
            protected
                .entry(ancestor.to_path_buf())
                .and_modify(|parent| *parent |= index > 0)
                .or_insert(index > 0);
            match std::fs::read_link(ancestor) {
                Ok(target) => {
                    let target = if target.is_absolute() {
                        target
                    } else {
                        ancestor
                            .parent()
                            .context("Invalid sandbox alias")?
                            .join(target)
                    };
                    let suffix = path.strip_prefix(ancestor)?;
                    pending.push(if suffix.as_os_str().is_empty() {
                        target
                    } else {
                        target.join(suffix)
                    });
                }
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::NotFound | std::io::ErrorKind::InvalidInput
                    ) => {}
                Err(error) => return Err(error.into()),
            }
        }
        let canonical = resolved(&path)?;
        if canonical != path {
            pending.push(canonical);
        }
    }
    for (path, parent) in protected {
        let path = literal(&path)?;
        profile.push_str(&format!(
            "(deny file-write* (require-all (literal {path}) (vnode-type SYMLINK)))"
        ));
        if parent {
            profile.push_str(&format!("(deny file-write-unlink (literal {path}))"));
        }
    }
    Ok(())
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
    // Keep the protected settings' parent in place even on the profile's first run.
    std::fs::create_dir_all(&config)?;
    let mut roots = vec![workspace.to_path_buf(), config.clone(), path.clone()];
    roots.extend_from_slice(git_metadata);
    for directory in &roots {
        profile.push_str(&format!(
            "(allow file-write* (subpath {}))",
            quoted(directory)?
        ));
    }
    let home = home(spec)?;
    // Claude 2.1.305 atomically updates ~/.claude.json using a sibling lock directory and temporary file.
    let global_path = home.join(".claude.json");
    let global = resolved(&global_path)?;
    // Lock ownership uses the logical HOME filename even when the settings file is a symlink.
    let global_lock = home.join(".claude.json.lock");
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
        quoted(&global)?, quoted(&global_lock)?,
    ));
    roots.extend([global_path, global_lock]);
    // Claude 2.1.305 records native-install version locks here even with its updater disabled.
    let state = spec
        .env
        .get(std::ffi::OsStr::new("XDG_STATE_HOME"))
        .cloned()
        .or_else(|| std::env::var_os("XDG_STATE_HOME"))
        .map(PathBuf::from)
        .unwrap_or(home.join(".local/state"));
    let locks = workspace.join(state).join("claude/locks");
    profile.push_str(&format!(
        "(allow file-write* (subpath {}))",
        quoted(&locks)?
    ));
    // Claude 2.1.305 writes per-project MCP and error logs in this macOS CLI cache.
    let cache = home.join("Library/Caches/claude-cli-nodejs");
    profile.push_str(&format!(
        "(allow file-write* (subpath {}))",
        quoted(&cache)?
    ));
    roots.extend([locks, cache]);
    // Existing ancestors cannot be swapped for a prepared directory containing new aliases.
    for root in &roots {
        std::fs::create_dir_all(root.parent().context("Invalid Claude sandbox root")?)?;
    }
    // User settings, hooks and skills are inputs; Claude's writable session state stays separate.
    let config_root = resolved(&config)?;
    for (name, filter) in [
        ("settings.json", "literal"),
        ("settings.local.json", "literal"),
        ("hooks", "subpath"),
        ("skills", "subpath"),
    ] {
        let setting = config.join(name);
        profile.push_str(&format!(
            "(deny file-write* ({filter} {}) ({filter} {}))",
            literal(&config_root.join(name))?,
            quoted(&setting)?,
        ));
        roots.push(setting);
    }
    // Git's location files determine future metadata grants; normal index, ref,
    // object and configuration writes do not need to change these pointers.
    let marker = workspace.join(".git");
    if marker.try_exists()? {
        profile.push_str(&format!(
            "(deny file-write* (literal {}))",
            quoted(&marker)?
        ));
        roots.push(marker);
    }
    for directory in git_metadata {
        profile.push_str(&format!(
            "(deny file-write* (literal {}))",
            quoted(directory)?
        ));
        let common = directory.join("commondir");
        profile.push_str(&format!(
            "(deny file-write* (literal {}))",
            quoted(&common)?
        ));
        roots.push(common);
    }
    protect_roots(&mut profile, &roots)?;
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
        if !crate::supervisor::seatbelt_applies() {
            return;
        }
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
        if !crate::supervisor::seatbelt_applies() {
            return Ok(());
        }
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
    fn user_settings_stay_read_only_through_links_and_atomic_replacement() -> Result<()> {
        if !crate::supervisor::seatbelt_applies() {
            return Ok(());
        }
        use std::{fs, os::unix::fs::symlink};
        let root = tempfile::tempdir()?;
        let workspace = root.path().join("workspace");
        let home = root.path().join("home");
        let config = workspace.join("profile");
        fs::create_dir_all(&config)?;
        fs::create_dir_all(&home)?;
        let source = workspace.join("user-settings");
        fs::create_dir(&source)?;
        for name in ["settings.json", "settings.local.json"] {
            // A configured link can precede creation of its target file.
            if name == "settings.json" {
                fs::write(source.join(name), "{}")?;
            }
            symlink(source.join(name), config.join(name))?;
        }
        for name in ["hooks", "skills"] {
            fs::create_dir(source.join(name))?;
            fs::write(source.join(name).join("original"), "original")?;
            symlink(source.join(name), config.join(name))?;
        }
        let mut spec = ProcessCommand::new("/bin/sh");
        spec.env
            .insert("HOME".into(), home.clone().into_os_string());
        spec.env
            .insert("CLAUDE_CONFIG_DIR".into(), config.clone().into_os_string());
        let _runtime = writer(&mut spec, &workspace, &[])?;
        for base in [&config, &source] {
            for name in [
                "settings.json",
                "settings.local.json",
                "hooks/original",
                "skills/original",
                "hooks/new",
                "skills/new",
            ] {
                let target = base.join(name);
                for script in [
                    "printf changed > \"$1\"",
                    "rm -f \"$1\"",
                    "printf replacement > \"$2/replacement\" && mv -f \"$2/replacement\" \"$1\"",
                ] {
                    // Removing an absent file is harmless; creation and replacement must still fail.
                    if script.starts_with("rm") && fs::symlink_metadata(&target).is_err() {
                        continue;
                    }
                    spec.args.truncate(3);
                    spec.args.extend([
                        "-c".into(),
                        script.into(),
                        "probe".into(),
                        target.clone().into_os_string(),
                        workspace.clone().into_os_string(),
                    ]);
                    assert!(
                        !output(&spec).status.success(),
                        "{script}: {}",
                        target.display()
                    );
                }
            }
        }
        spec.args.truncate(3);
        spec.args.extend(["-c".into(), "cat \"$CLAUDE_CONFIG_DIR/settings.json\" >/dev/null && printf state > \"$HOME/.claude.json\" && printf session > \"$CLAUDE_CONFIG_DIR/session\"".into()]);
        assert!(output(&spec).status.success());
        assert_eq!(fs::read_to_string(home.join(".claude.json"))?, "state");
        for name in ["settings.json", "settings.local.json"] {
            assert_eq!(
                fs::read_to_string(config.join(name)).ok().as_deref(),
                (name == "settings.json").then_some("{}")
            );
            assert!(fs::symlink_metadata(config.join(name))?
                .file_type()
                .is_symlink());
        }
        Ok(())
    }

    #[test]
    fn linked_worktree_can_commit_without_writing_source_files() -> Result<()> {
        if !crate::supervisor::seatbelt_applies() {
            return Ok(());
        }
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
        spec.args
            .extend(["-C".into(), workspace.clone().into_os_string()]);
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
        for pointer in [workspace.join(".git"), metadata[0].join("commondir")] {
            spec.args.truncate(2);
            spec.args.extend([
                "/bin/sh".into(),
                "-c".into(),
                "printf changed > \"$1\"".into(),
                "probe".into(),
                pointer.into_os_string(),
            ]);
            assert!(!output(&spec).status.success());
        }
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
    fn persistent_roots_cannot_be_retargeted_between_runs() -> Result<()> {
        if !crate::supervisor::seatbelt_applies() {
            return Ok(());
        }
        use std::{fs, os::unix::fs::symlink};
        let root = tempfile::tempdir()?;
        let workspace = root.path().join("workspace");
        let home = root.path().join("home");
        let parent = workspace.join("profiles");
        let config = parent.join("selected");
        fs::create_dir_all(&config)?;
        fs::create_dir_all(&home)?;
        let alias = workspace.join("alias");
        let middle = workspace.join("middle");
        symlink(&middle, &alias)?;
        symlink(&config, &middle)?;
        let mut spec = ProcessCommand::new("/bin/sh");
        spec.env
            .insert("HOME".into(), home.clone().into_os_string());
        spec.env
            .insert("CLAUDE_CONFIG_DIR".into(), alias.into_os_string());
        let _runtime = writer(&mut spec, &workspace, &[])?;
        let scripts = [
            "mv \"$1/profiles/selected\" \"$1/saved\" && ln -s \"$2\" \"$1/profiles/selected\"",
            "mv \"$1/profiles\" \"$1/old-profiles\"",
            "mkdir \"$1/prepared\" && ln -s \"$2\" \"$1/prepared/selected\" && mv \"$1/profiles\" \"$1/old-profiles\" && mv \"$1/prepared\" \"$1/profiles\"",
            "rm \"$1/middle\" && ln -s \"$2\" \"$1/middle\"",
            "ln -s \"$2/outside\" \"$2/.claude.json\"",
        ];
        for script in scripts {
            spec.args.truncate(3);
            spec.args.extend([
                "-c".into(),
                script.into(),
                "probe".into(),
                workspace.clone().into_os_string(),
                home.clone().into_os_string(),
            ]);
            assert!(!output(&spec).status.success(), "{script}");
            assert!(
                config.is_dir(),
                "the profile containing protected settings stays in place"
            );
        }
        let mut next = ProcessCommand::new("/bin/sh");
        next.env = spec.env.clone();
        let _next_runtime = writer(&mut next, &workspace, &[])?;
        next.args.extend([
            "-c".into(),
            "printf forbidden > \"$1/outside\"".into(),
            "probe".into(),
            home.into_os_string(),
        ]);
        assert!(!output(&next).status.success());
        Ok(())
    }

    #[test]
    fn linked_global_settings_keep_their_logical_lock_and_atomic_save() -> Result<()> {
        use std::{fs, os::unix::fs::symlink};
        let root = tempfile::tempdir()?;
        let home = root.path().join("home");
        let workspace = root.path().join("workspace");
        fs::create_dir_all(&home)?;
        fs::create_dir_all(&workspace)?;
        let target = root.path().join("settings.json");
        fs::write(&target, "original")?;
        symlink(&target, home.join(".claude.json"))?;
        let mut spec = ProcessCommand::new("/bin/sh");
        spec.env
            .insert("HOME".into(), home.clone().into_os_string());
        let _runtime = writer(&mut spec, &workspace, &[])?;
        spec.args.extend([
            "-c".into(),
            "mkdir \"$HOME/.claude.json.lock\" && printf saved > \"$1.tmp.123.abcd\" && mv \"$1.tmp.123.abcd\" \"$1\" && rmdir \"$HOME/.claude.json.lock\"".into(),
            "probe".into(), target.clone().into_os_string(),
        ]);
        let result = output(&spec);
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert_eq!(fs::read_to_string(home.join(".claude.json"))?, "saved");
        assert_eq!(fs::read_link(home.join(".claude.json"))?, target);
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
