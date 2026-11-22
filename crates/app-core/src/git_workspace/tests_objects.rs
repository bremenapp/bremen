use super::*;

/// Git in the task's worktree with a role's environment: new objects go to the
/// task's own store, the repository's shared one is only read.
pub(super) fn role(p: &Project, task: &Task, values: &[&str]) -> std::process::Output {
    let guard = crate::git_protection::GitProtection::prepare(&p.store, task.id)
        .unwrap()
        .unwrap();
    let mut spec = crate::supervisor::ProcessCommand::new("/usr/bin/git".into());
    guard.environment(&mut spec).unwrap();
    Command::new("/usr/bin/git")
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_AUTHOR_NAME", "Role")
        .env("GIT_AUTHOR_EMAIL", "role@example.test")
        .env("GIT_COMMITTER_NAME", "Role")
        .env("GIT_COMMITTER_EMAIL", "role@example.test")
        .envs(&spec.env)
        .args(["-c", "commit.gpgSign=false"])
        .args(values)
        .current_dir(&task.workspace)
        .output()
        .unwrap()
}

pub(super) fn role_ok(p: &Project, task: &Task, values: &[&str]) -> String {
    let out = role(p, task, values);
    assert!(
        out.status.success(),
        "{values:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

/// A role's commit of a changed and a new file, returning the new tip.
pub(super) fn role_commit(p: &Project, task: &Task, text: &str) -> String {
    fs::write(task.workspace.join("tracked.txt"), text).unwrap();
    fs::write(task.workspace.join(format!("{text}.txt")), text).unwrap();
    role_ok(p, task, &["add", "-A"]);
    role_ok(p, task, &["commit", "-qm", text]);
    role_ok(p, task, &["rev-parse", "HEAD"])
}

/// Whether the repository's own Git, with no task store, has the object.
fn shared_has(p: &Project, name: &str) -> bool {
    p.try_git(&["cat-file", "-e", name]).status.success()
}

fn packs(p: &Project) -> usize {
    fs::read_dir(p.source.join(".git/objects/pack"))
        .unwrap()
        .count()
}

fn store(p: &Project, task: &Task) -> PathBuf {
    p.worktree(task.id).git_directory.join("objects")
}

#[test]
fn role_commits_enter_the_repository_only_through_a_verified_import() -> Result<()> {
    let mut p = Project::new();
    let task = p.create();
    let first = role_commit(&p, &task, "first");
    // A reset leaves the first commit only in the branch's reflog.
    role_ok(&p, &task, &["reset", "-q", "--hard", "HEAD^"]);
    let tip = role_commit(&p, &task, "second");
    assert!(!shared_has(&p, &tip));
    assert!(!shared_has(&p, &first));
    assert!(!p.try_git(&["fsck", "--no-dangling"]).status.success());
    p.store.import_task_objects(task.id)?;
    assert!(shared_has(&p, &tip));
    assert!(shared_has(&p, &first));
    p.git(&["fsck", "--no-dangling"]);
    // The role's store keeps working after the import.
    role_ok(&p, &task, &["gc", "-q", "--prune=now"]);
    role_ok(&p, &task, &["fsck", "--no-dangling"]);
    let after = role_commit(&p, &task, "third");
    p.store.import_task_objects(task.id)?;
    assert!(shared_has(&p, &after));
    p.git(&["fsck", "--no-dangling"]);
    Ok(())
}

#[test]
fn an_import_with_nothing_new_writes_nothing() -> Result<()> {
    let mut p = Project::new();
    let task = p.create();
    // A task whose role never ran has no store.
    assert!(!store(&p, &task).exists());
    p.store.import_task_objects(task.id)?;
    role_commit(&p, &task, "change");
    p.store.import_task_objects(task.id)?;
    let before = packs(&p);
    p.store.import_task_objects(task.id)?;
    assert_eq!(packs(&p), before);
    Ok(())
}

#[test]
fn an_object_stored_under_another_name_never_enters_the_repository() -> Result<()> {
    let mut p = Project::new();
    let task = p.create();
    let tip = role_commit(&p, &task, "change");
    // A commit with the same tree and parent but another message, stored in
    // the role's store in place of the branch tip.
    let other = role_ok(
        &p,
        &task,
        &["commit-tree", "HEAD^{tree}", "-p", "HEAD^", "-m", "planted"],
    );
    let path = |name: &str| store(&p, &task).join(&name[..2]).join(&name[2..]);
    fs::remove_file(path(&tip))?;
    fs::copy(path(&other), path(&tip))?;
    assert!(p.store.import_task_objects(task.id).is_err());
    assert!(!shared_has(&p, &tip));
    Ok(())
}

#[test]
fn an_alternates_file_in_the_task_store_refuses_the_import() -> Result<()> {
    let mut p = Project::new();
    let task = p.create();
    let tip = role_commit(&p, &task, "change");
    let alternates = store(&p, &task).join("info/alternates");
    fs::write(
        &alternates,
        p.root.path().join("elsewhere").to_str().unwrap(),
    )?;
    assert!(p.store.import_task_objects(task.id).is_err());
    // A removal that cannot import keeps the checkout and its store.
    assert!(!p.store.retire_git_workspace(task.id)?);
    assert!(task.workspace.exists());
    fs::remove_file(alternates)?;
    assert!(p.store.retire_git_workspace(task.id)?);
    assert!(shared_has(&p, &tip));
    Ok(())
}

#[test]
fn removal_imports_the_task_commits_before_deleting_their_store() -> Result<()> {
    let mut p = Project::new();
    let task = p.create();
    let tip = role_commit(&p, &task, "change");
    assert!(p.store.retire_git_workspace(task.id)?);
    assert!(!task.workspace.exists());
    assert!(shared_has(&p, &tip));
    p.git(&["fsck", "--no-dangling"]);
    assert_eq!(
        p.store
            .git_workspace(task.id)?
            .unwrap()
            .worktree
            .unwrap()
            .retired_commit
            .as_deref(),
        Some(tip.as_str())
    );
    // The restored checkout returns to the imported commit.
    p.store.continue_git_workspace(task.id)?;
    assert_eq!(role_ok(&p, &task, &["rev-parse", "HEAD"]), tip);
    Ok(())
}

#[test]
fn the_live_diff_reads_role_commits_and_staged_files_without_an_import() -> Result<()> {
    let mut p = Project::new();
    let task = p.create();
    let tip = role_commit(&p, &task, "committed");
    fs::write(task.workspace.join("staged.txt"), "staged\n")?;
    role_ok(&p, &task, &["add", "staged.txt"]);
    let diff = p.store.git_diff(task.id)?;
    let mut paths: Vec<_> = diff.files.iter().map(|f| f.display_path.clone()).collect();
    paths.sort();
    assert_eq!(paths, ["committed.txt", "staged.txt", "tracked.txt"]);
    assert!(!shared_has(&p, &tip));
    Ok(())
}
