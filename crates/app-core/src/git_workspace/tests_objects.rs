use super::*;

/// Git in the task's worktree as a role runs it: `git` on its PATH sends new
/// objects to the task's own store, the repository's shared one is only read.
pub(super) fn role(p: &Project, task: &Task, values: &[&str]) -> std::process::Output {
    role_in(p, task, &task.workspace, "git", values)
}

/// `program` run in `directory` with a role's environment.
fn role_in(
    p: &Project,
    task: &Task,
    directory: &Path,
    program: &str,
    values: &[&str],
) -> std::process::Output {
    let guard = crate::git_protection::GitProtection::prepare(&p.store, task.id)
        .unwrap()
        .unwrap();
    let mut spec = crate::supervisor::ProcessCommand::new(program.into());
    spec.env.insert("PATH".into(), "/usr/bin:/bin".into());
    guard.environment(&mut spec).unwrap();
    Command::new(program)
        .env_clear()
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_AUTHOR_NAME", "Role")
        .env("GIT_AUTHOR_EMAIL", "role@example.test")
        .env("GIT_COMMITTER_NAME", "Role")
        .env("GIT_COMMITTER_EMAIL", "role@example.test")
        .envs(&spec.env)
        .args(["-c", "commit.gpgSign=false"])
        .args(values)
        .current_dir(directory)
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
fn an_import_sends_only_commits_no_earlier_import_brought() -> Result<()> {
    let mut p = Project::new();
    let task = p.create();
    let first = role_commit(&p, &task, "first");
    p.store.import_task_objects(task.id)?;
    let before: std::collections::BTreeSet<_> = fs::read_dir(p.source.join(".git/objects/pack"))?
        .map(|entry| entry.unwrap().path())
        .collect();
    let second = role_commit(&p, &task, "second");
    p.store.import_task_objects(task.id)?;
    let added: Vec<_> = fs::read_dir(p.source.join(".git/objects/pack"))?
        .map(|entry| entry.unwrap().path())
        .filter(|path| !before.contains(path) && path.extension() == Some("idx".as_ref()))
        .collect();
    let [index] = &added[..] else {
        panic!("{added:?}");
    };
    let listed = String::from_utf8(p.git(&["verify-pack", "-v", index.to_str().unwrap()]))?;
    let first_blob = String::from_utf8(p.git(&["rev-parse", &format!("{first}:first.txt")]))?;
    assert!(listed.contains(&second), "{listed}");
    assert!(!listed.contains(&first), "{listed}");
    assert!(!listed.contains(first_blob.trim()), "{listed}");
    Ok(())
}

#[test]
fn an_import_skipped_for_a_busy_lock_runs_once_it_frees() -> Result<()> {
    let mut p = Project::new();
    let task = p.create();
    let tip = role_commit(&p, &task, "change");
    let held = foreign_lock(&p.store);
    p.store.try_import_task_objects(task.id);
    // A second finished command shares the waiting import.
    p.store.try_import_task_objects(task.id);
    assert!(!shared_has(&p, &tip));
    drop(held);
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    while !shared_has(&p, &tip) {
        assert!(
            std::time::Instant::now() < deadline,
            "no import after the lock freed"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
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
    let tools = crate::PullRequestTools::user();
    // Older tasks may have no merge target. Their objects still need sync.
    p.store.db.execute(
        "UPDATE git_workspaces SET data=json_remove(data,'$.base_branch') WHERE task_id=?1",
        [task.id],
    )?;
    let error = p.store.merge_plan(task.id, &tools).unwrap_err();
    assert!(error.is::<crate::GitSyncFailure>());
    let problem = error.to_string();
    assert!(
        problem.contains(&format!("task {}", task.id)) && problem.contains("other object stores"),
        "{problem}"
    );
    // A removal that cannot import keeps the checkout and its store.
    assert!(!p.store.retire_git_workspace(task.id)?);
    assert!(task.workspace.exists());
    fs::remove_file(alternates)?;
    assert!(p.store.merge_plan(task.id, &tools)?.is_none());
    assert!(shared_has(&p, &tip));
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

fn ok(out: std::process::Output) -> String {
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

/// Whether the system Git, run plainly in `directory`, reads `name` there.
fn plain_has(directory: &Path, name: &str) -> bool {
    Command::new("/usr/bin/git")
        .env_clear()
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .args(["cat-file", "-e", name])
        .current_dir(directory)
        .status()
        .unwrap()
        .success()
}

#[test]
fn the_role_git_uses_the_task_store_only_for_the_task_worktree() -> Result<()> {
    let mut p = Project::new();
    let task = p.create();
    let outside = p.root.path().canonicalize()?;
    let workspace = task.workspace.to_str().unwrap().to_owned();
    // Pointed at the worktree from elsewhere with -C or --git-dir.
    fs::write(task.workspace.join("tracked.txt"), "by -C\n")?;
    ok(role_in(
        &p,
        &task,
        &outside,
        "git",
        &["-C", &workspace, "commit", "-qam", "-C"],
    ));
    let by_directory = ok(role_in(
        &p,
        &task,
        &outside,
        "git",
        &["-C", &workspace, "rev-parse", "HEAD"],
    ));
    assert!(!shared_has(&p, &by_directory));
    fs::write(task.workspace.join("tracked.txt"), "by --git-dir\n")?;
    let git_dir = format!("--git-dir={workspace}/.git");
    let work_tree = format!("--work-tree={workspace}");
    ok(role_in(
        &p,
        &task,
        &outside,
        "git",
        &[&git_dir, &work_tree, "commit", "-qam", "--git-dir"],
    ));
    let by_git_dir = ok(role_in(
        &p,
        &task,
        &outside,
        "git",
        &[&git_dir, "rev-parse", "HEAD"],
    ));
    assert!(!shared_has(&p, &by_git_dir));
    assert!(store(&p, &task)
        .join(&by_git_dir[..2])
        .join(&by_git_dir[2..])
        .exists());
    // Another repository, including one created from inside the worktree,
    // keeps its own objects.
    let other = outside.join("other");
    ok(role_in(
        &p,
        &task,
        &task.workspace,
        "git",
        &["init", "-q", other.to_str().unwrap()],
    ));
    fs::write(other.join("file"), "other\n")?;
    ok(role_in(&p, &task, &other, "git", &["add", "file"]));
    ok(role_in(
        &p,
        &task,
        &other,
        "git",
        &["commit", "-qm", "other"],
    ));
    let commit = ok(role_in(&p, &task, &other, "git", &["rev-parse", "HEAD"]));
    assert!(plain_has(&other, &commit));
    assert!(!store(&p, &task)
        .join(&commit[..2])
        .join(&commit[2..])
        .exists());
    // Outside any repository Git runs as usual.
    let plain = outside.join("plain");
    fs::create_dir(&plain)?;
    assert!(ok(role_in(&p, &task, &plain, "git", &["version"])).starts_with("git version"));
    assert!(!role_in(&p, &task, &plain, "git", &["status"])
        .status
        .success());
    p.store.import_task_objects(task.id)?;
    assert!(shared_has(&p, &by_directory));
    assert!(shared_has(&p, &by_git_dir));
    Ok(())
}

#[test]
fn the_system_git_called_by_path_writes_the_shared_store() -> Result<()> {
    // Without the sandbox the role's environment alone does not redirect a
    // direct call; the Codex sandbox test shows that write is denied.
    let mut p = Project::new();
    let task = p.create();
    fs::write(task.workspace.join("tracked.txt"), "direct\n")?;
    ok(role_in(
        &p,
        &task,
        &task.workspace,
        "/usr/bin/git",
        &["commit", "-qam", "direct"],
    ));
    let commit = ok(role(&p, &task, &["rev-parse", "HEAD"]));
    assert!(shared_has(&p, &commit));
    Ok(())
}

#[test]
fn the_import_keeps_shared_references_the_role_moved() -> Result<()> {
    let mut p = Project::new();
    let upstream = p.root.path().join("upstream");
    let upstream = upstream.to_str().unwrap();
    p.git(&["init", "-q", "-b", "main", upstream]);
    p.git(&[
        "-C",
        upstream,
        "commit",
        "-q",
        "--allow-empty",
        "-m",
        "upstream",
    ]);
    p.git(&["remote", "add", "origin", upstream]);
    let task = p.create();
    let other = p.create();
    // Two stashes, a tag object and a fetch, all written to the task's store
    // while they move references the whole repository shares.
    for text in ["first", "second"] {
        fs::write(task.workspace.join("tracked.txt"), text)?;
        role_ok(&p, &task, &["stash", "push", "-q", "-m", text]);
    }
    role_ok(&p, &task, &["tag", "-a", "v1", "-m", "tagged"]);
    role_ok(&p, &task, &["fetch", "-q", "origin"]);
    // Another task's branch, not yet imported, names an object only its own
    // store has. It comes after the fetch, whose connectivity check reads
    // every reference.
    let other_tip = role_commit(&p, &other, "other");
    let names: Vec<_> = ["refs/stash", "stash@{1}", "v1", "origin/main"]
        .iter()
        .map(|name| role_ok(&p, &task, &["rev-parse", name]))
        .collect();
    assert!(names.iter().all(|name| !shared_has(&p, name)));
    p.store.import_task_objects(task.id)?;
    assert!(names.iter().all(|name| shared_has(&p, name)));
    assert!(!shared_has(&p, &other_tip));
    // The repository keeps them after the task's store is gone.
    assert!(p.store.retire_git_workspace(task.id)?);
    assert!(!store(&p, &task).exists());
    let stashes = String::from_utf8(p.git(&["stash", "list"]))?;
    assert!(
        stashes.contains("first") && stashes.contains("second"),
        "{stashes}"
    );
    p.git(&["stash", "show", "-p", "stash@{1}"]);
    p.git(&["cat-file", "-e", "v1^{tag}"]);
    p.git(&["log", "-1", "origin/main"]);
    Ok(())
}

/// `values` run by the plain Git in `directory`, trimmed.
fn git_at(p: &Project, directory: &Path, values: &[&str]) -> String {
    let mut all = vec!["-C", directory.to_str().unwrap()];
    all.extend(values);
    String::from_utf8(p.git(&all)).unwrap().trim().to_owned()
}

#[test]
fn legacy_history_imports_and_a_checkout_hazard_does_not() -> Result<()> {
    let mut p = Project::new();
    let upstream = p.root.path().join("upstream");
    let up = upstream.to_str().unwrap();
    p.git(&["init", "-q", "-b", "main", up]);
    fs::create_dir(upstream.join("sub"))?;
    fs::write(upstream.join("sub/x"), "legacy\n")?;
    git_at(&p, &upstream, &["add", "."]);
    git_at(&p, &upstream, &["commit", "-qm", "plain"]);
    let sub = git_at(&p, &upstream, &["rev-parse", "HEAD:sub"]);
    // A tree with a zero-padded mode and a commit with a bad time zone, as
    // old or converted history has them. Git writes neither by itself.
    let mut tree = b"040000 sub\0".to_vec();
    tree.extend(
        (0..sub.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&sub[i..i + 2], 16).unwrap()),
    );
    let object = p.root.path().join("object");
    let path = object.to_str().unwrap();
    let literally = ["hash-object", "-w", "--literally", "-t"];
    fs::write(&object, tree)?;
    let tree = git_at(&p, &upstream, &[&literally[..], &["tree", path]].concat());
    fs::write(
        &object,
        format!(
            "tree {tree}\nauthor u <e> 1600000000 +99999\n\
             committer u <e> 1600000000 +0000\n\nlegacy\n"
        ),
    )?;
    let legacy = git_at(&p, &upstream, &[&literally[..], &["commit", path]].concat());
    git_at(&p, &upstream, &["update-ref", "refs/heads/main", &legacy]);
    let task = p.create();
    role_ok(&p, &task, &["fetch", "-q", up, "main"]);
    role_ok(
        &p,
        &task,
        &[
            "merge",
            "-q",
            "--allow-unrelated-histories",
            "-m",
            "merge",
            "FETCH_HEAD",
        ],
    );
    let tip = role_ok(&p, &task, &["rev-parse", "HEAD"]);
    p.store.import_task_objects(task.id)?;
    assert!(shared_has(&p, &tip));
    assert!(shared_has(&p, &legacy));
    // A `.gitmodules` that is a folder could still break a checkout.
    fs::create_dir(task.workspace.join(".gitmodules"))?;
    fs::write(task.workspace.join(".gitmodules/x"), "x\n")?;
    role_ok(&p, &task, &["add", ".gitmodules/x"]);
    role_ok(&p, &task, &["commit", "-qm", "hazard"]);
    let hazard = role_ok(&p, &task, &["rev-parse", "HEAD"]);
    let before = shared_files(&p);
    let error = p.store.import_task_objects(task.id).unwrap_err();
    assert!(format!("{error:#}").contains("gitmodulesBlob"), "{error:#}");
    // index-pack checks `.gitmodules` after writing the pack, which stayed
    // in the quarantine, so the next import is refused again.
    assert_eq!(shared_files(&p), before);
    assert!(!shared_has(&p, &hazard));
    assert!(p.store.import_task_objects(task.id).is_err());
    assert_eq!(shared_files(&p), before);
    Ok(())
}

/// The shared store's top-level entries and pack files, which an import
/// changes only by adding a checked pack.
fn shared_files(p: &Project) -> Vec<String> {
    let objects = p.source.join(".git/objects");
    let mut names = Vec::new();
    for directory in [objects.clone(), objects.join("pack")] {
        for entry in fs::read_dir(directory).unwrap() {
            names.push(entry.unwrap().file_name().into_string().unwrap());
        }
    }
    names.sort();
    names
}

#[test]
fn an_import_removes_a_quarantine_a_stopped_import_left() -> Result<()> {
    let mut p = Project::new();
    let task = p.create();
    let stale = p.source.join(".git/objects/bremen-incoming-stale");
    fs::create_dir_all(stale.join("pack"))?;
    fs::write(stale.join("pack/tmp_pack_x"), "partial")?;
    // Git's own quarantine may belong to a push in progress.
    let pushing = p.source.join(".git/objects/tmp_objdir-incoming-push");
    fs::create_dir(&pushing)?;
    let tip = role_commit(&p, &task, "change");
    p.store.import_task_objects(task.id)?;
    assert!(shared_has(&p, &tip));
    assert!(!stale.exists());
    assert!(pushing.exists());
    assert!(!shared_files(&p)
        .iter()
        .any(|name| name.starts_with("bremen-incoming-") || name.starts_with("tmp_pack_")));
    p.git(&["fsck", "--no-dangling"]);
    Ok(())
}
