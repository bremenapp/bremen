use super::*;
use std::process::Output;

fn git(workspace: &Path, args: &[&str]) -> Result<String> {
    let output = Command::new("/usr/bin/git")
        .current_dir(workspace)
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()?;
    ensure!(
        output.status.success(),
        "Git fixture {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}

struct Fixture {
    _root: tempfile::TempDir,
    store: Store,
    source: PathBuf,
    workspace: PathBuf,
    home: PathBuf,
    task: i64,
    guard: GitProtection,
}
impl Fixture {
    fn try_new(managed: bool, extension: bool) -> Result<Self> {
        Self::with_worktree_config(managed, extension, None)
    }
    fn with_worktree_config(managed: bool, extension: bool, config: Option<&str>) -> Result<Self> {
        let root = tempfile::tempdir()?;
        let base = root.path().canonicalize()?;
        let source = base.join("source");
        let home = base.join("home");
        fs::create_dir(&source)?;
        fs::create_dir(&home)?;
        git(&source, &["init", "-b", "main"])?;
        git(&source, &["config", "user.name", "Fixture"])?;
        git(&source, &["config", "user.email", "fixture@example.test"])?;
        git(
            &source,
            &[
                "config",
                "extensions.worktreeConfig",
                if extension { "true" } else { "false" },
            ],
        )?;
        git(
            &source,
            &[
                "config",
                "core.hooksPath",
                source.join(".git/hooks").to_str().unwrap(),
            ],
        )?;
        git(&source, &["config", "commit.gpgSign", "false"])?;
        fs::write(source.join("file"), "initial")?;
        git(&source, &["add", "."])?;
        git(&source, &["commit", "-m", "initial"])?;
        git(&source, &["branch", "other"])?;
        git(&source, &["tag", "user-tag"])?;
        git(&source, &["pack-refs", "--all"])?;
        fs::write(source.join("file"), "saved user change")?;
        git(&source, &["stash", "push", "-m", "user stash"])?;
        for (name, script) in [
            (
                "pre-commit",
                "#!/bin/sh\necho inherited > .user-commit-hook\n",
            ),
            (
                "pre-push",
                "#!/bin/sh\ncat > .user-push-input\nprintf '%s\\n' \"$@\" > .user-push-args\n",
            ),
        ] {
            let path = source.join(".git/hooks").join(name);
            fs::write(&path, script)?;
            fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
        }
        let mut store = Store::open(&base.join("tasks.sqlite"))?;
        let task = if managed {
            store.create_git_task("guard fixture", &source)?
        } else {
            store.create_task("current fixture", &source)?
        };
        // A local bare remote is inside the writable test workspace. No network
        // service or subscription model is needed to run actual send-pack/hooks.
        git(&task.workspace, &["init", "--bare", "remote.git"])?;
        git(
            &task.workspace.join("remote.git"),
            &["config", "receive.denyDeleteCurrent", "ignore"],
        )?;
        git(
            &source,
            &[
                "remote",
                "add",
                "origin",
                task.workspace.join("remote.git").to_str().unwrap(),
            ],
        )?;
        git(&source, &["push", "origin", "main", "other"])?;
        let another = base.join("another");
        git(
            &source,
            &[
                "worktree",
                "add",
                "-b",
                "other-checkout",
                another.to_str().unwrap(),
                "other",
            ],
        )?;
        let worktree_config = source.join(".git/config.worktree");
        if let Some(config) = config {
            fs::write(&worktree_config, config)?;
        }
        let before_worktree = fs::read(&worktree_config).ok();
        let before = fs::read(source.join(".git/config"))?;
        let guard = GitProtection::prepare(&store, task.id)?.unwrap();
        assert_eq!(fs::read(source.join(".git/config"))?, before);
        if !managed {
            assert_eq!(fs::read(worktree_config).ok(), before_worktree);
        }
        Ok(Self {
            _root: root,
            store,
            source,
            workspace: task.workspace,
            home,
            task: task.id,
            guard,
        })
    }
    fn run(&self, provider: &str, args: &[&str]) -> Result<Output> {
        let mut spec = ProcessCommand::new("/usr/bin/git".into());
        spec.args = args.iter().map(Into::into).collect();
        spec.env.insert("HOME".into(), self.home.as_os_str().into());
        spec.env
            .insert("GIT_CONFIG_GLOBAL".into(), "/dev/null".into());
        spec.env.insert("GIT_CONFIG_NOSYSTEM".into(), "1".into());
        self.guard.environment(&mut spec)?;
        match provider {
            // Claude Code's own sandbox bounds local files; only the remote
            // hook and gc settings travel with the child environment.
            "claude" => {}
            "antigravity" => {
                let profile = self.home.join("agy");
                fs::create_dir_all(&profile)?;
                let sandbox = format!(
                    "{}{}",
                    crate::providers::fixtures::antigravity_git_sandbox(
                        &profile,
                        &self.workspace,
                        &self.guard.metadata
                    )?,
                    self.guard.seatbelt()?
                );
                spec.program = "/usr/bin/sandbox-exec".into();
                spec.args
                    .splice(0..0, ["-p".into(), sandbox.into(), "/usr/bin/git".into()]);
                spec.env.insert("TMPDIR".into(), profile.into_os_string());
            }
            "codex" => {
                let command = std::mem::take(&mut spec.args);
                spec.program = "codex".into();
                spec.args = vec![
                    "sandbox".into(),
                    "-C".into(),
                    self.workspace.as_os_str().into(),
                ];
                let name = crate::providers::fixtures::codex_git_policy(
                    &mut spec,
                    &self.store,
                    &self.workspace,
                    &self.home,
                    &self.guard,
                )?;
                spec.args
                    .extend(["-P".into(), name.into(), "--".into(), "/usr/bin/git".into()]);
                spec.args.extend(command);
                spec.env
                    .insert("CODEX_HOME".into(), self.home.as_os_str().into());
            }
            _ => unreachable!(),
        }
        let output = Command::new(&spec.program)
            .args(&spec.args)
            .envs(&spec.env)
            .current_dir(&self.workspace)
            .output()?;
        Ok(output)
    }
    fn succeeds(&self, provider: &str, args: &[&str]) -> Result<()> {
        let output = self.run(provider, args)?;
        ensure!(
            output.status.success(),
            "{provider} {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(())
    }
    fn denies(&self, provider: &str, args: &[&str]) -> Result<()> {
        let output = self.run(provider, args)?;
        ensure!(
            !output.status.success(),
            "{provider} unexpectedly allowed {args:?}"
        );
        Ok(())
    }
}

fn managed(provider: &str) -> Result<()> {
    let f = Fixture::try_new(true, true)?;
    let branch = f
        .store
        .git_workspace(f.task)?
        .unwrap()
        .worktree
        .unwrap()
        .branch;
    fs::write(f.workspace.join("file"), "task")?;
    f.succeeds(provider, &["add", "file"])?;
    f.succeeds(provider, &["commit", "-m", "task"])?;
    assert_eq!(
        fs::read_to_string(f.workspace.join(".user-commit-hook"))?,
        "inherited\n"
    );
    f.succeeds(
        provider,
        &["push", "-u", "origin", &format!("HEAD:{branch}")],
    )?;
    assert!(fs::read_to_string(f.workspace.join(".user-push-input"))?
        .contains(&format!("refs/heads/{branch}")));
    f.succeeds(provider, &["reset", "--hard", "HEAD^"])?;
    f.succeeds(
        provider,
        &["push", "--force", "origin", &format!("HEAD:{branch}")],
    )?;
    let protected_branch = git(&f.source, &["rev-parse", "other"])?;
    f.denies(provider, &["branch", "-D", "other"])?;
    assert_eq!(git(&f.source, &["rev-parse", "other"])?, protected_branch);
    let stash = git(&f.source, &["rev-parse", "refs/stash"])?;
    f.denies(provider, &["stash", "drop"])?;
    assert_eq!(git(&f.source, &["rev-parse", "refs/stash"])?, stash);
    f.denies(provider, &["push", "--delete", "origin", "other"])?;
    // Diverge from the remote's main so --force really attempts non-FF.
    git(&f.source, &["commit", "--allow-empty", "-m", "user"])?;
    git(&f.source, &["push", "origin", "main"])?;
    f.denies(provider, &["push", "--force", "origin", "HEAD:main"])?;
    let another = f.source.parent().unwrap().join("another");
    f.denies(
        provider,
        &["worktree", "remove", "--force", another.to_str().unwrap()],
    )?;
    assert!(f.source.join(".git/worktrees/another").is_dir());
    assert!(another.join("file").exists());
    f.denies(provider, &["update-ref", "-d", "refs/heads/main"])?;
    f.denies(provider, &["tag", "-d", "user-tag"])?;
    let log = f.source.join(".git/logs/refs/heads/main");
    let before = fs::read(&log)?;
    f.denies(provider, &["reflog", "expire", "--expire=now", "--all"])?;
    assert_eq!(fs::read(log)?, before);
    let object_file = f.workspace.join("unreachable");
    fs::write(&object_file, "unreachable fixture object")?;
    let oid = git(&f.workspace, &["hash-object", "-w", "unreachable"])?;
    let object = f
        .source
        .join(".git/objects")
        .join(&oid[..2])
        .join(&oid[2..]);
    let _ = f.run(provider, &["prune", "--expire=now"])?;
    assert_eq!(
        object.exists(),
        provider != "codex",
        "{provider} object cleanup boundary"
    );
    // Manual gc may fail, but must leave the shared refs/objects usable.
    let _ = f.run(provider, &["gc", "--prune=now"])?;
    git(&f.source, &["fsck", "--no-dangling"])?;
    f.succeeds(provider, &["commit", "--allow-empty", "-m", "after gc"])?;
    f.succeeds(provider, &["push", "--delete", "origin", &branch])?;
    f.succeeds(provider, &["checkout", "--detach"])?;
    f.succeeds(provider, &["branch", "-D", &branch])?;
    Ok(())
}
#[test]
fn claude_managed_worktree_keeps_the_remote_guard_and_gc_settings() -> Result<()> {
    let f = Fixture::try_new(true, false)?;
    let branch = f
        .store
        .git_workspace(f.task)?
        .unwrap()
        .worktree
        .unwrap()
        .branch;
    f.succeeds("claude", &["commit", "--allow-empty", "-m", "task"])?;
    f.succeeds("claude", &["push", "origin", &format!("HEAD:{branch}")])?;
    f.denies("claude", &["push", "--delete", "origin", "other"])?;
    git(&f.source, &["commit", "--allow-empty", "-m", "user"])?;
    git(&f.source, &["push", "origin", "main"])?;
    f.denies("claude", &["push", "--force", "origin", "HEAD:main"])?;
    let gc = f.run("claude", &["config", "gc.auto"])?;
    assert_eq!(String::from_utf8_lossy(&gc.stdout).trim(), "0");
    f.succeeds("claude", &["push", "--delete", "origin", &branch])?;
    Ok(())
}
#[test]
fn antigravity_preserves_other_git_state() -> Result<()> {
    managed("antigravity")
}
// Codex itself is exercised when installed; CI keeps the configuration contract
// tests and runs this CLI check only on hosts that have the supported executable.
#[test]
fn codex_preserves_other_git_state() -> Result<()> {
    if Command::new("codex").arg("--version").output().is_err() {
        return Ok(());
    }
    managed("codex")
}

#[test]
fn current_folder_keeps_local_git_writable_and_remote_hook() -> Result<()> {
    for provider in ["claude", "antigravity", "codex"] {
        if provider == "codex" && Command::new("codex").arg("--version").output().is_err() {
            continue;
        }
        let f = Fixture::try_new(false, false)?;
        git(&f.source, &["branch", "current-folder-local"])?;
        f.succeeds(provider, &["branch", "-D", "current-folder-local"])?;
        f.denies(provider, &["push", "--delete", "origin", "other"])?;
        f.succeeds(provider, &["push", "--delete", "origin", "main"])?;
    }
    Ok(())
}

#[test]
fn hook_bypass_and_packed_task_ref_have_explicit_limits() -> Result<()> {
    // The supported Claude/Codex command sandboxes do not bind remote Git
    // updates to a commit receipt. Exercise real Git against disposable remotes.
    for provider in ["claude", "codex"] {
        if provider == "codex" && Command::new("codex").arg("--version").output().is_err() {
            continue;
        }
        let remote = Fixture::try_new(true, true)?;
        remote.succeeds(
            provider,
            &["push", "--no-verify", "--delete", "origin", "other"],
        )?;
    }

    let f = Fixture::try_new(true, true)?;
    let branch = f
        .store
        .git_workspace(f.task)?
        .unwrap()
        .worktree
        .unwrap()
        .branch;
    // Hooks are auxiliary: an explicit --no-verify skips the remote guard.
    f.succeeds(
        "antigravity",
        &["push", "--no-verify", "--delete", "origin", "other"],
    )?;
    // Shared packed-refs cannot be edited safely with path-level permissions,
    // even when an external Git process has packed this task's own branch.
    git(&f.source, &["pack-refs", "--all"])?;
    let packed = fs::read(f.source.join(".git/packed-refs"))?;
    f.succeeds("antigravity", &["checkout", "--detach"])?;
    f.denies("antigravity", &["branch", "-D", &branch])?;
    assert_eq!(fs::read(f.source.join(".git/packed-refs"))?, packed);
    Ok(())
}

#[test]
fn current_folder_hooks_do_not_persist_into_terminal_git() -> Result<()> {
    for provider in ["claude", "antigravity", "codex"] {
        if provider == "codex" && Command::new("codex").arg("--version").output().is_err() {
            continue;
        }
        for config in [None, Some("[gc]\n\tauto = 17\n")] {
            let f = Fixture::with_worktree_config(false, true, config)?;
            let common = f.source.join(".git/config");
            let worktree = f.source.join(".git/config.worktree");
            let before_common = fs::read(&common)?;
            let before_worktree = fs::read(&worktree).ok();
            f.denies(provider, &["push", "--delete", "origin", "other"])?;
            // The role's environment ends with its process. A later terminal
            // push still uses the user's original hook and can force/delete.
            git(&f.source, &["commit", "--allow-empty", "-m", "terminal"])?;
            git(&f.source, &["push", "origin", "HEAD:other"])?;
            git(&f.source, &["push", "--force", "origin", "HEAD^:other"])?;
            git(&f.source, &["push", "--delete", "origin", "other"])?;
            assert!(
                fs::read_to_string(f.source.join(".user-push-input"))?.contains("refs/heads/other")
            );
            assert_eq!(fs::read(common)?, before_common);
            assert_eq!(fs::read(worktree).ok(), before_worktree);
        }
    }
    Ok(())
}
