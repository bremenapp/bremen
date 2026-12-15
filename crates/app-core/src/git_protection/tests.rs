use super::*;
use std::io::Write;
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
        // Set the fixture defaults in one write. Let Git quote the hooks path below.
        writeln!(
            fs::OpenOptions::new()
                .append(true)
                .open(source.join(".git/config"))?,
            "[user]\n\tname = Fixture\n\temail = fixture@example.test\n\
             [extensions]\n\tworktreeConfig = {extension}\n\
             [commit]\n\tgpgSign = false"
        )?;
        git(
            &source,
            &[
                "config",
                "core.hooksPath",
                source.join(".git/hooks").to_str().unwrap(),
            ],
        )?;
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
        self.run_program(provider, "git", args)
    }
    /// `program` as a role runs it: with the Git environment and, for Codex,
    /// inside its sandbox.
    fn run_program(&self, provider: &str, program: &str, args: &[&str]) -> Result<Output> {
        Ok(self.command(provider, program, args)?.output()?)
    }
    fn command(&self, provider: &str, program: &str, args: &[&str]) -> Result<Command> {
        let mut spec = ProcessCommand::new(program.into());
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
                    .extend(["-P".into(), name.into(), "--".into(), program.into()]);
                spec.args.extend(command);
                spec.env
                    .insert("CODEX_HOME".into(), self.home.as_os_str().into());
            }
            _ => unreachable!(),
        }
        let mut command = Command::new(&spec.program);
        command
            .args(&spec.args)
            .envs(&spec.env)
            .current_dir(&self.workspace);
        Ok(command)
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
        self.denies_program(provider, "git", args)
    }
    fn denies_program(&self, provider: &str, program: &str, args: &[&str]) -> Result<()> {
        let output = self.run_program(provider, program, args)?;
        ensure!(
            !output.status.success(),
            "{provider} unexpectedly allowed {program} {args:?}"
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
    let snapshot = "refs/bremen/fixture/1/1";
    git(&f.source, &["update-ref", snapshot, "HEAD"])?;
    let snapshot_commit = git(&f.source, &["rev-parse", snapshot])?;
    f.denies(provider, &["update-ref", snapshot, "HEAD^{tree}"])?;
    f.denies(provider, &["update-ref", "-d", snapshot])?;
    f.denies(provider, &["update-ref", "refs/bremen/fixture/1/2", "HEAD"])?;
    assert_eq!(git(&f.source, &["rev-parse", snapshot])?, snapshot_commit);
    let protected_branch = git(&f.source, &["rev-parse", "other"])?;
    f.denies(provider, &["branch", "-D", "other"])?;
    assert_eq!(git(&f.source, &["rev-parse", "other"])?, protected_branch);
    let stash = git(&f.source, &["rev-parse", "refs/stash"])?;
    f.denies(provider, &["stash", "drop"])?;
    assert_eq!(git(&f.source, &["rev-parse", "refs/stash"])?, stash);
    f.denies(provider, &["push", "--delete", "origin", "other"])?;
    // Only the remote knows this commit. The role can read it without
    // acquiring permission to update the shared origin/main or its reflog.
    let remote = f.workspace.join("remote.git");
    let before = git(&f.source, &["rev-parse", "origin/main"])?;
    let upstream = git(
        &remote,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.test",
            "commit-tree",
            "main^{tree}",
            "-p",
            "main",
            "-m",
            "upstream",
        ],
    )?;
    git(&remote, &["update-ref", "refs/heads/main", &upstream])?;
    f.succeeds(provider, &[FETCH_TIP, &["origin", "main"]].concat())?;
    f.succeeds(provider, &["cat-file", "-e", "FETCH_HEAD^{commit}"])?;
    assert_eq!(git(&f.workspace, &["rev-parse", "FETCH_HEAD"])?, upstream);
    assert_eq!(git(&f.source, &["rev-parse", "origin/main"])?, before);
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
    // The role's Git writes only the task's own object store. The shared
    // store's packs and loose objects stay as they were, whatever it runs.
    git(&f.source, &["repack", "-a", "-d", "-q"])?;
    let shared = f.source.join(".git/objects");
    let pack = fs::read_dir(shared.join("pack"))?
        .map(|entry| entry.map(|e| e.path()))
        .collect::<std::io::Result<Vec<_>>>()?
        .into_iter()
        .find(|path| path.extension().is_some_and(|e| e == "pack"))
        .context("The repository has no pack")?;
    let packed = fs::read(&pack)?;
    let pack_path = pack.to_str().unwrap();
    f.denies_program(provider, "/bin/rm", &["-f", pack_path])?;
    f.denies_program(provider, "/bin/cp", &["-f", "/dev/null", pack_path])?;
    assert_eq!(fs::read(&pack)?, packed);
    let planted = shared.join("planted");
    f.denies_program(provider, "/usr/bin/touch", &[planted.to_str().unwrap()])?;
    assert!(!planted.exists());
    fs::write(f.workspace.join("probe"), "only for the shared store")?;
    f.denies_program(
        provider,
        "/usr/bin/env",
        &[
            "-u",
            "GIT_OBJECT_DIRECTORY",
            "-u",
            "GIT_ALTERNATE_OBJECT_DIRECTORIES",
            "/usr/bin/git",
            "hash-object",
            "-w",
            "probe",
        ],
    )?;
    let probe = git(
        &f.source,
        &["hash-object", f.workspace.join("probe").to_str().unwrap()],
    )?;
    ensure!(
        git(&f.source, &["cat-file", "-e", &probe]).is_err(),
        "The role wrote into the shared object store"
    );
    fs::remove_file(f.workspace.join("probe"))?;
    // Shared refs and reachable objects must survive cleanup. Whether a
    // platform also preserves unreachable objects is not an app contract.
    // gc itself needs a lock file in the shared Git folder. The maintenance
    // it runs on objects works in the task's store.
    let _ = f.run(provider, &["gc", "--prune=now"])?;
    f.succeeds(provider, &["repack", "-a", "-d", "-l", "-q"])?;
    f.succeeds(provider, &["prune", "--expire=now"])?;
    f.succeeds(provider, &["fsck", "--no-dangling"])?;
    f.store.import_task_objects(f.task)?;
    git(&f.source, &["fsck", "--no-dangling"])?;
    // The system Git called by path skips Bremen's `git`, so its new objects
    // would go to the shared store, which the role cannot write.
    f.denies_program(
        provider,
        "/usr/bin/git",
        &["commit", "--allow-empty", "-m", "direct"],
    )?;
    let found = f.run_program(provider, "/bin/sh", &["-c", "command -v git"])?;
    assert_eq!(
        String::from_utf8(found.stdout)?.trim(),
        f.store
            .path
            .with_extension("git-hooks")
            .canonicalize()?
            .join(f.task.to_string())
            .join("bin/git")
            .to_str()
            .unwrap()
    );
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
#[ignore = "offline CLI compatibility; run scripts/check-cli.sh"]
fn codex_preserves_other_git_state() -> Result<()> {
    managed("codex")
}

#[test]
fn current_folder_keeps_local_git_writable_and_remote_hook() -> Result<()> {
    check_current_folder_keeps_local_git_writable_and_remote_hook("claude")
}

#[test]
#[ignore = "offline CLI compatibility; run scripts/check-cli.sh"]
fn codex_current_folder_keeps_local_git_writable_and_remote_hook() -> Result<()> {
    check_current_folder_keeps_local_git_writable_and_remote_hook("codex")
}

fn check_current_folder_keeps_local_git_writable_and_remote_hook(provider: &str) -> Result<()> {
    let f = Fixture::try_new(false, false)?;
    git(&f.source, &["branch", "current-folder-local"])?;
    f.succeeds(provider, &["branch", "-D", "current-folder-local"])?;
    f.denies(provider, &["push", "--delete", "origin", "other"])?;
    f.succeeds(provider, &["push", "--delete", "origin", "main"])?;
    Ok(())
}

#[test]
fn hook_bypass_has_explicit_limits() -> Result<()> {
    // The app's pre-push hook is auxiliary. Test Git's bypass directly,
    // without requiring a provider to allow the same bypass in its sandbox.
    let remote = Fixture::try_new(true, true)?;
    remote.succeeds(
        "claude",
        &["push", "--no-verify", "--delete", "origin", "other"],
    )?;

    Ok(())
}

#[test]
fn current_folder_hooks_do_not_persist_into_terminal_git() -> Result<()> {
    check_current_folder_hooks_do_not_persist_into_terminal_git("claude")
}

#[test]
#[ignore = "offline CLI compatibility; run scripts/check-cli.sh"]
fn codex_current_folder_hooks_do_not_persist_into_terminal_git() -> Result<()> {
    check_current_folder_hooks_do_not_persist_into_terminal_git("codex")
}

fn check_current_folder_hooks_do_not_persist_into_terminal_git(provider: &str) -> Result<()> {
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
        assert!(fs::read_to_string(f.source.join(".user-push-input"))?.contains("refs/heads/other"));
        assert_eq!(fs::read(common)?, before_common);
        assert_eq!(fs::read(worktree).ok(), before_worktree);
    }
    Ok(())
}

#[test]
fn push_results_are_recorded() -> Result<()> {
    check_push_results_are_recorded("claude")
}

#[test]
fn a_hook_child_holding_git_errors_does_not_hold_the_push() -> Result<()> {
    let f = Fixture::try_new(true, true)?;
    let worktree = f.store.git_workspace(f.task)?.unwrap().worktree.unwrap();
    let hook = f.source.join(".git/hooks/pre-push");
    // The child outlives the push by far more than a loaded Mac needs to
    // run it, so the bound below separates waiting from not waiting.
    fs::write(&hook, "#!/bin/sh\n(sleep 60) &\n")?;
    let receive = f.workspace.join("remote.git/hooks/pre-receive");
    fs::write(&receive, "#!/bin/sh\necho protected branch >&2\nexit 1\n")?;
    for path in [&hook, &receive] {
        fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
    }
    f.succeeds("claude", &["commit", "--allow-empty", "-m", "task"])?;
    // A pipe would stay open with the child, so the role's error output goes
    // to a file.
    let errors = tempfile::NamedTempFile::new()?;
    let started = std::time::Instant::now();
    let status = f
        .command(
            "claude",
            "git",
            &["push", "origin", &format!("HEAD:{}", worktree.branch)],
        )?
        .stdout(std::process::Stdio::null())
        .stderr(errors.reopen()?)
        .status()?;
    assert!(started.elapsed() < std::time::Duration::from_secs(30));
    assert_eq!(status.code(), Some(1));
    assert!(fs::read_to_string(errors.path())?.contains("remote: protected branch"));
    let result = push_result::read(&worktree.git_directory.join(push_result::RECORD))?;
    assert_eq!(result.outcome, PushOutcome::Rejected, "{result:?}");
    assert!(result.text.unwrap().contains("remote: protected branch"));
    Ok(())
}

#[test]
fn the_workflow_keeps_the_last_push() -> Result<()> {
    let mut f = Fixture::try_new(true, true)?;
    // A task whose Lead has a model, so it can start a workflow.
    let saved = f.store.default_crew()?;
    let mut config = saved.config;
    config.preferences.model = crate::Preference::Fixed(crate::ModelId {
        provider: "fixture".into(),
        account: "local".into(),
        product: "fixture".into(),
        model: "fixture".into(),
    });
    config.preferences.effort = crate::Preference::Fixed(crate::Effort::ModelDefined);
    for role in &mut config.roles {
        role.definition = None;
        role.execution = crate::ExecutionOverrides::default();
    }
    let crew = f.store.update_crew(saved.reference, config)?;
    let task = f.store.create_git_task_with_saved_crew(
        "Push",
        &f.source,
        "HEAD",
        Some(crew.reference.id),
    )?;
    let request = crate::orchestration::ModelRequest::configured(
        &crew,
        crew.config.orchestrator.as_deref().unwrap(),
        None,
        "Push".into(),
        "Fixture".into(),
    )?;
    let mut flow = f.store.start_workflow(task.id, request)?;
    let gitdir = f
        .store
        .git_workspace(task.id)?
        .unwrap()
        .worktree
        .unwrap()
        .git_directory;
    fs::write(
        gitdir.join(push_result::RECORD),
        "bremen-push 1\nexit 0\ndetached 0\nno_remote 0\n\nTo remote.git\n * [new branch] HEAD -> task\n",
    )?;
    refresh_push(&f.store, &mut flow)?;
    let saved = flow.push.clone().context("The push was not saved")?;
    assert_eq!(saved.outcome, PushOutcome::Ok);
    // A record Bremen cannot read leaves the saved result in place.
    fs::write(gitdir.join(push_result::RECORD), "forged")?;
    refresh_push(&f.store, &mut flow)?;
    fs::remove_file(gitdir.join(push_result::RECORD))?;
    refresh_push(&f.store, &mut flow)?;
    assert_eq!(flow.push, Some(saved));
    Ok(())
}

#[test]
#[ignore = "offline CLI compatibility; run scripts/check-cli.sh"]
fn codex_push_results_are_recorded() -> Result<()> {
    check_push_results_are_recorded("codex")
}

fn check_push_results_are_recorded(provider: &str) -> Result<()> {
    use push_result::{read, RECORD};
    let f = Fixture::try_new(true, true)?;
    let worktree = f.store.git_workspace(f.task)?.unwrap().worktree.unwrap();
    let (branch, gitdir) = (worktree.branch, worktree.git_directory);
    let push = |args: &[&str]| -> Result<(PushResult, Output)> {
        let output = f.run(provider, args)?;
        let result = read(&gitdir.join(RECORD))?;
        fs::remove_file(gitdir.join(RECORD))?;
        Ok((result, output))
    };
    let to_branch = format!("HEAD:{branch}");
    f.succeeds(provider, &["commit", "--allow-empty", "-m", "task"])?;
    // A dry run pushes nothing and leaves no result.
    f.succeeds(provider, &["push", "--dry-run", "origin", &to_branch])?;
    assert!(fs::symlink_metadata(gitdir.join(RECORD)).is_err());
    let (ok, output) = push(&["push", "origin", &to_branch])?;
    assert!(output.status.success());
    // The role still sees Git's own report.
    assert!(String::from_utf8(output.stderr)?.contains("[new branch]"));
    assert_eq!(ok.outcome, PushOutcome::Ok);
    assert_eq!(ok.branch.as_deref(), Some(branch.as_str()));
    assert!(ok.remote.unwrap().ends_with("remote.git") && ok.text.is_none());

    // The remote's branch moves on without the task's commit.
    git(&f.source, &["commit", "--allow-empty", "-m", "user"])?;
    git(
        &f.source,
        &["push", "--force", "origin", &format!("main:{branch}")],
    )?;
    let (behind, output) = push(&["push", "origin", &to_branch])?;
    assert!(!output.status.success());
    assert_eq!(behind.outcome, PushOutcome::Behind, "{behind:?}");
    assert!(behind.text.unwrap().contains("[rejected]"));
    let (record, porcelain) = push(&["push", "--porcelain", "origin", &to_branch])?;
    assert!(!porcelain.status.success());
    assert!(String::from_utf8(porcelain.stdout)?.contains("[rejected]"));
    assert_eq!(record.outcome, PushOutcome::Behind);
    assert_eq!(record.branch.as_deref(), Some(branch.as_str()));

    let hook = f.workspace.join("remote.git/hooks/pre-receive");
    fs::write(&hook, "#!/bin/sh\necho protected branch >&2\nexit 1\n")?;
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755))?;
    let (rejected, _) = push(&["push", "--force", "origin", &to_branch])?;
    assert_eq!(rejected.outcome, PushOutcome::Rejected, "{rejected:?}");
    assert!(rejected.text.unwrap().contains("remote: protected branch"));
    fs::remove_file(&hook)?;

    // Bremen's own guard refuses another branch's deletion.
    let (guard, _) = push(&["push", "--delete", "origin", "other"])?;
    assert_eq!(guard.outcome, PushOutcome::Rejected, "{guard:?}");
    // A new task branch has no upstream until the first `push -u`.
    let (upstream, _) = push(&["push"])?;
    assert_eq!(upstream.outcome, PushOutcome::Other, "{upstream:?}");
    assert!(upstream.text.unwrap().contains("no upstream branch"));

    f.succeeds(provider, &["checkout", "--detach"])?;
    let (detached, _) = push(&["push"])?;
    assert_eq!(detached.outcome, PushOutcome::Detached, "{detached:?}");
    assert!(detached.remote.is_none(), "{detached:?}");
    f.succeeds(provider, &["checkout", &branch])?;

    git(&f.source, &["remote", "remove", "origin"])?;
    let (no_remote, _) = push(&["push"])?;
    assert_eq!(no_remote.outcome, PushOutcome::NoRemote, "{no_remote:?}");
    assert!(no_remote.remote.is_none() && no_remote.branch.is_none());

    // Other commands leave no record, and a push leaves no partial files.
    f.succeeds(provider, &["status"])?;
    let left: Vec<_> = fs::read_dir(&gitdir)?
        .map(|entry| entry.map(|e| e.file_name()))
        .collect::<std::io::Result<_>>()?;
    assert!(
        !left
            .iter()
            .any(|name| name.to_string_lossy().starts_with(RECORD)),
        "{left:?}"
    );
    Ok(())
}

/// A `git` that runs the system Git as Git before 2.31 would: it does not read
/// `GIT_CONFIG_COUNT` and its numbered keys.
fn git_before_2_31(root: &Path) -> Result<PathBuf> {
    let directory = root.join("old-git");
    fs::create_dir_all(&directory)?;
    let git = directory.join("git");
    fs::write(
        &git,
        "#!/bin/sh\n\
         for name in $(env | cut -d= -f1 | grep -E '^GIT_CONFIG_(COUNT|KEY_[0-9]+|VALUE_[0-9]+)$'); do\n\
         \tunset \"$name\"\n\
         done\n\
         exec /usr/bin/git \"$@\"\n",
    )?;
    fs::set_permissions(&git, fs::Permissions::from_mode(0o755))?;
    Ok(directory)
}

#[test]
fn git_before_2_31_on_the_path_keeps_the_remote_guard() -> Result<()> {
    let f = Fixture::try_new(false, false)?;
    let old = git_before_2_31(f.home.parent().unwrap())?;
    let path = std::env::join_paths(std::iter::once(old).chain(std::env::split_paths(
        &std::env::var_os("PATH").unwrap_or_default(),
    )))?;
    let run = |args: &[&str]| -> Result<Output> {
        Ok(f.command("claude", "git", args)?
            .env("PATH", &path)
            .output()?)
    };
    let found = f
        .command("claude", "/bin/sh", &["-c", "command -v git"])?
        .env("PATH", &path)
        .output()?;
    assert!(String::from_utf8(found.stdout)?
        .trim()
        .ends_with("old-git/git"));
    let denied = run(&["push", "--delete", "origin", "other"])?;
    ensure!(
        !denied.status.success(),
        "Git before 2.31 deleted another branch"
    );
    git(
        &f.source,
        &["rev-parse", "--verify", "refs/remotes/origin/other"],
    )?;
    // The user's own pre-push hook still runs after the guard.
    git(&f.source, &["commit", "--allow-empty", "-m", "task"])?;
    let pushed = run(&["push", "origin", "main"])?;
    ensure!(
        pushed.status.success(),
        "{}",
        String::from_utf8_lossy(&pushed.stderr)
    );
    assert!(fs::read_to_string(f.source.join(".user-push-input"))?.contains("refs/heads/main"));
    Ok(())
}

#[test]
fn config_parameters_use_the_form_old_git_reads() {
    assert_eq!(
        config_parameters(None, &[("core.hooksPath", "/data/it's hooks")]),
        r"'core.hooksPath=/data/it'\''s hooks'"
    );
    assert_eq!(
        config_parameters(
            Some("'user.name'='Fixture' "),
            &[("core.hooksPath", "/hooks"), ("gc.auto", "0")]
        ),
        "'user.name'='Fixture' 'core.hooksPath=/hooks' 'gc.auto=0'"
    );
}

#[test]
fn git_versions_are_read_from_version_output() {
    assert_eq!(
        super::git_version("git version 2.39.5 (Apple Git-154)\n"),
        Some((2, 39))
    );
    assert_eq!(super::git_version("git version 2.8.6"), Some((2, 8)));
    assert_eq!(
        super::git_version("git version 2.9.0.windows.1"),
        Some((2, 9))
    );
    assert_eq!(super::git_version("hub version 2.14"), None);
}

#[test]
fn a_role_does_not_start_with_git_before_2_9_first_on_the_path() -> Result<()> {
    let f = Fixture::try_new(false, false)?;
    let directory = f.home.parent().unwrap().join("ancient-git");
    fs::create_dir_all(&directory)?;
    let git = directory.join("git");
    fs::write(&git, "#!/bin/sh\necho 'git version 2.8.6'\n")?;
    fs::set_permissions(&git, fs::Permissions::from_mode(0o755))?;
    let path = std::env::join_paths(std::iter::once(directory).chain(std::env::split_paths(
        &std::env::var_os("PATH").unwrap_or_default(),
    )))?;
    let mut spec = ProcessCommand::new("git".into());
    spec.env.insert("PATH".into(), path.clone());
    let refused = f.guard.environment(&mut spec).unwrap_err().to_string();
    assert!(refused.contains("is Git 2.8"), "{refused}");
    assert!(refused.contains("2.9 or later"), "{refused}");
    fs::write(&git, "#!/bin/sh\necho 'git version 2.9.0'\n")?;
    let mut spec = ProcessCommand::new("git".into());
    spec.env.insert("PATH".into(), path);
    f.guard.environment(&mut spec)?;
    Ok(())
}

#[test]
fn an_app_managed_worktree_does_not_read_the_path_git() -> Result<()> {
    let f = Fixture::try_new(true, false)?;
    let directory = f.home.parent().unwrap().join("ancient-git");
    fs::create_dir_all(&directory)?;
    let git = directory.join("git");
    fs::write(&git, "#!/bin/sh\necho 'git version 2.8.6'\n")?;
    fs::set_permissions(&git, fs::Permissions::from_mode(0o755))?;
    let mut spec = ProcessCommand::new("git".into());
    spec.env.insert("PATH".into(), directory.into_os_string());
    f.guard.environment(&mut spec)?;
    Ok(())
}
