use super::*;
use crate::git_workspace::creation::{capture_checkout, checkout_progress};
use crate::git_workspace::local_files::copy_included_files;
use crate::git_workspace::{GitCommandError, GitCreationStage, GitFailure};
use crate::TaskState;
use std::fs;
use std::os::unix::fs::PermissionsExt;

fn control() -> GitCreationControl {
    GitCreationControl::new(|| {})
}
fn start(p: &Project, base: &str) -> GitStart {
    p.store
        .git_task_start(&p.source, base, &control())
        .unwrap()
        .unwrap()
}
fn create(p: &mut Project, start: &GitStart, control: &GitCreationControl) -> Result<Task> {
    let crew = CrewSelection::Saved {
        crew: p.store.default_crew()?.reference,
    };
    p.store.create_git_task_controlled(
        "separate work",
        &p.source,
        start,
        &crew,
        &crate::TaskSettings::default(),
        control,
    )
}

#[test]
fn default_and_chosen_branches_ignore_current_checkout_and_keep_dirty_files() {
    let mut p = Project::new();
    let main = p.git(&["rev-parse", "HEAD"]);
    p.git(&["tag", "main"]);
    p.git(&["checkout", "-qb", "feature"]);
    fs::write(p.source.join("tracked.txt"), "feature\n").unwrap();
    p.git(&["commit", "-qam", "feature"]);
    let feature = p.git(&["rev-parse", "HEAD"]);
    fs::write(p.source.join("tracked.txt"), "uncommitted\n").unwrap();
    fs::write(p.source.join("untracked"), "new\n").unwrap();
    let before = p.git(&["status", "--porcelain=v1", "-z"]);
    let default = start(&p, "");
    assert_eq!(default.base_branch, "main");
    assert_eq!(default.base_reference, "refs/heads/main");
    assert_eq!(default.commit, String::from_utf8(main).unwrap().trim());
    assert_eq!(default.uncommitted, 2);
    assert_eq!(default.source, "local_only");
    let selected = start(&p, "feature");
    assert_eq!(selected.commit, String::from_utf8(feature).unwrap().trim());
    let progress = control();
    assert_eq!(progress.snapshot().phase, GitCreationPhase::Preparing);
    let a = create(&mut p, &default, &progress).unwrap();
    assert_eq!(progress.snapshot().phase, GitCreationPhase::Ready);
    let b = create(&mut p, &selected, &control()).unwrap();
    assert_ne!(a.workspace, b.workspace);
    assert_eq!(
        fs::read_to_string(a.workspace.join("tracked.txt")).unwrap(),
        "base\n"
    );
    assert_eq!(
        fs::read_to_string(b.workspace.join("tracked.txt")).unwrap(),
        "feature\n"
    );
    assert!(!a.workspace.join("untracked").exists());
    assert_eq!(p.git(&["status", "--porcelain=v1", "-z"]), before);
    assert_eq!(
        p.store
            .workspace_location(a.id)
            .unwrap()
            .base_branch
            .as_deref(),
        Some("main")
    );
    assert_eq!(
        p.store
            .workspace_location(a.id)
            .unwrap()
            .base_reference
            .as_deref(),
        Some("refs/heads/main")
    );
    fs::write(a.workspace.join("tracked.txt"), "only a").unwrap();
    assert_eq!(
        fs::read_to_string(b.workspace.join("tracked.txt")).unwrap(),
        "feature\n"
    );
}

#[test]
fn source_notice_counts_changes_hidden_by_index_flags_without_changing_index() {
    let mut p = Project::new();
    fs::write(p.source.join("skipped.txt"), "original\n").unwrap();
    fs::write(p.source.join("rename.txt"), "rename\n").unwrap();
    fs::write(p.source.join(".gitignore"), "ignored\n").unwrap();
    p.git(&["add", "."]);
    p.git(&["commit", "-qm", "additional source files"]);
    p.git(&["update-index", "--assume-unchanged", "tracked.txt"]);
    p.git(&["update-index", "--skip-worktree", "skipped.txt"]);
    fs::write(p.source.join("tracked.txt"), "hidden edit\n").unwrap();
    fs::write(p.source.join("skipped.txt"), "skipped edit\n").unwrap();
    p.git(&["mv", "rename.txt", "renamed.txt"]);
    fs::write(p.source.join("untracked"), "new\n").unwrap();
    fs::write(p.source.join("ignored"), "ignored\n").unwrap();
    let index_before = fs::read(p.source.join(".git/index")).unwrap();
    let summary = p.store.git_source_summary(&p.source).unwrap().unwrap();
    assert_eq!(summary.uncommitted, 4);
    let start = start(&p, "");
    assert_eq!(start.uncommitted, 4);
    let task = create(&mut p, &start, &control()).unwrap();
    assert_eq!(
        fs::read_to_string(task.workspace.join("tracked.txt")).unwrap(),
        "base\n"
    );
    assert_eq!(
        fs::read_to_string(task.workspace.join("skipped.txt")).unwrap(),
        "original\n"
    );
    assert!(task.workspace.join("rename.txt").exists());
    assert!(!task.workspace.join("untracked").exists());
    assert_eq!(fs::read(p.source.join(".git/index")).unwrap(), index_before);
}

#[test]
fn source_notice_preserves_sparse_omissions_and_counts_empty_intent_to_add() {
    let p = Project::new();
    fs::create_dir(p.source.join("visible")).unwrap();
    fs::create_dir(p.source.join("hidden")).unwrap();
    fs::write(p.source.join("visible/file"), "visible\n").unwrap();
    fs::write(p.source.join("hidden/file"), "hidden\n").unwrap();
    p.git(&["add", "."]);
    p.git(&["commit", "-qm", "sparse source files"]);
    p.git(&["sparse-checkout", "init", "--cone"]);
    p.git(&["sparse-checkout", "set", "visible"]);
    assert!(!p.source.join("hidden/file").exists());
    let index = p.source.join(".git/index");
    let before = fs::read(&index).unwrap();
    assert_eq!(start(&p, "").uncommitted, 0);
    assert_eq!(fs::read(&index).unwrap(), before);
    fs::write(p.source.join("hidden"), "untracked replacement\n").unwrap();
    assert_eq!(start(&p, "").uncommitted, 1);
    assert_eq!(fs::read(&index).unwrap(), before);
    fs::remove_file(p.source.join("hidden")).unwrap();
    fs::write(p.source.join("empty"), "").unwrap();
    p.git(&["add", "-N", "empty"]);
    let before = fs::read(&index).unwrap();
    assert_eq!(start(&p, "").uncommitted, 1);
    assert_eq!(fs::read(&index).unwrap(), before);
    fs::create_dir_all(p.source.join("hidden")).unwrap();
    fs::write(p.source.join("hidden/file"), "real edit\n").unwrap();
    assert_eq!(start(&p, "").uncommitted, 2);
    assert_eq!(fs::read(&index).unwrap(), before);
}

#[test]
fn fetch_succeeds_while_another_task_has_unimported_commits() {
    let mut p = Project::new();
    let remote = p.root.path().join("remote.git");
    let remote = remote.to_str().unwrap();
    p.git(&["clone", "-q", "--bare", p.source.to_str().unwrap(), remote]);
    p.git(&["remote", "add", "origin", remote]);
    p.git(&["fetch", "-q", "origin"]);
    let task = p.create();
    let unimported = super::objects::role_commit(&p, &task, "unimported");
    let other = p.root.path().join("other");
    p.git(&["clone", "-q", remote, other.to_str().unwrap()]);
    let other = other.to_str().unwrap();
    p.git(&[
        "-C",
        other,
        "commit",
        "-q",
        "--allow-empty",
        "-m",
        "remote update",
    ]);
    p.git(&["-C", other, "push", "-q", "origin", "HEAD:main"]);
    let latest = String::from_utf8(p.git(&["-C", other, "rev-parse", "HEAD"])).unwrap();
    let refreshed = start(&p, "main");
    assert_eq!(refreshed.source, "refreshed", "{:?}", refreshed.fetch_error);
    assert_eq!(refreshed.commit, latest.trim());
    p.git(&["cat-file", "-e", &unimported]);
}

#[test]
fn a_branch_with_unpushed_commits_starts_from_its_own_commit() {
    let p = Project::new();
    let remote = p.root.path().join("remote.git");
    p.git(&[
        "clone",
        "--bare",
        p.source.to_str().unwrap(),
        remote.to_str().unwrap(),
    ]);
    p.git(&["remote", "add", "origin", remote.to_str().unwrap()]);
    p.git(&["fetch", "origin"]);
    fs::write(p.source.join("tracked.txt"), "unpushed\n").unwrap();
    p.git(&["commit", "-qam", "unpushed"]);
    let head = |name: &str| String::from_utf8(p.git(&["rev-parse", name])).unwrap();
    let main = start(&p, "main");
    assert_eq!(main.commit, head("main").trim());
    // A branch made from the remote tracks it, as `git switch -c` sets up.
    p.git(&["checkout", "-qb", "feature", "--track", "origin/main"]);
    fs::write(p.source.join("tracked.txt"), "feature\n").unwrap();
    p.git(&["commit", "-qam", "feature"]);
    let feature = start(&p, "feature");
    assert_eq!(feature.commit, head("feature").trim());
}

#[test]
fn fetch_refreshes_selected_branch_without_moving_local_refs_and_offline_keeps_same_base() {
    let mut p = Project::new();
    let remote = p.root.path().join("remote.git");
    p.git(&[
        "clone",
        "--bare",
        p.source.to_str().unwrap(),
        remote.to_str().unwrap(),
    ]);
    p.git(&["remote", "add", "origin", remote.to_str().unwrap()]);
    p.git(&["fetch", "origin"]);
    p.git(&[
        "symbolic-ref",
        "refs/remotes/origin/HEAD",
        "refs/remotes/origin/main",
    ]);
    let local = p.git(&["rev-parse", "main"]);
    p.git(&["checkout", "-qb", "updater"]);
    fs::write(p.source.join("tracked.txt"), "remote update\n").unwrap();
    p.git(&["commit", "-qam", "remote update"]);
    let latest = p.git(&["rev-parse", "HEAD"]);
    p.git(&["push", "origin", "HEAD:main"]);
    p.git(&["checkout", "-q", "main"]);
    let refreshed = start(&p, "main");
    assert_eq!(refreshed.source, "refreshed", "{:?}", refreshed.fetch_error);
    assert_eq!(
        refreshed.commit,
        String::from_utf8(latest.clone()).unwrap().trim()
    );
    assert_eq!(p.git(&["rev-parse", "main"]), local);
    // The refresh moves only the remote-tracking ref, as `git fetch` would.
    assert_eq!(p.git(&["rev-parse", "origin/main"]), latest);
    let task = create(&mut p, &refreshed, &control()).unwrap();
    assert!(p
        .store
        .git_workspace(task.id)
        .unwrap()
        .unwrap()
        .fetch_error
        .is_none());
    assert_eq!(
        fs::read_to_string(task.workspace.join("tracked.txt")).unwrap(),
        "remote update\n"
    );
    p.git(&[
        "remote",
        "set-url",
        "origin",
        p.root.path().join("offline.git").to_str().unwrap(),
    ]);
    let fallback = start(&p, "main");
    assert_eq!(fallback.source, "local_fallback");
    assert!(fallback.fetch_error.is_some());
    assert_eq!(fallback.commit, String::from_utf8(local).unwrap().trim());
    assert_eq!(fallback.base_branch, "main");
    // Omitting the choice uses the same preselected local branch when offline,
    // not an older or different cached origin/HEAD commit.
    assert_eq!(start(&p, "").commit, fallback.commit);
    let offline_task = create(&mut p, &fallback, &control()).unwrap();
    // Lead hears about a stale start through the saved workspace record.
    assert_eq!(
        p.store
            .git_workspace(offline_task.id)
            .unwrap()
            .unwrap()
            .fetch_error,
        fallback.fetch_error
    );
    assert_eq!(
        fs::read_to_string(offline_task.workspace.join("tracked.txt")).unwrap(),
        "base\n"
    );
}

#[test]
fn origin_head_can_select_a_remote_only_default_and_configured_local_default_wins() {
    let p = Project::new();
    p.git(&["branch", "trunk"]);
    p.git(&["config", "init.defaultBranch", "trunk"]);
    assert_eq!(start(&p, "").base_branch, "trunk");
    assert!(
        p.store
            .git_source_summary(&p.source)
            .unwrap()
            .unwrap()
            .branches[0]
            .default
    );
    p.git(&["update-ref", "refs/remotes/origin/release", "HEAD"]);
    p.git(&[
        "symbolic-ref",
        "refs/remotes/origin/HEAD",
        "refs/remotes/origin/release",
    ]);
    let summary = p.store.git_source_summary(&p.source).unwrap().unwrap();
    assert_eq!(summary.branches[0].name, "origin/release");
    assert!(summary.branches[0].default);
    assert_eq!(start(&p, "").base_branch, "origin/release");
    assert_eq!(start(&p, "").base_reference, "refs/remotes/origin/release");
    p.git(&["branch", "origin/release"]);
    let branches = p
        .store
        .git_source_summary(&p.source)
        .unwrap()
        .unwrap()
        .branches;
    assert_eq!(
        branches
            .iter()
            .filter(|b| b.name == "origin/release")
            .count(),
        2
    );
    assert!(branches
        .iter()
        .any(|b| b.reference == "refs/remotes/origin/release" && b.default));
    assert_eq!(
        start(&p, "refs/heads/origin/release").base_branch,
        "origin/release"
    );
    assert!(p
        .store
        .git_task_start(&p.source, "missing", &control())
        .is_err());
}

thread_local! {
    static CANCEL_CHECKOUT: std::cell::RefCell<Option<GitCreationControl>> = const { std::cell::RefCell::new(None) };
}
#[test]
fn cancellation_before_creation_and_during_checkout_never_activates_or_touches_source() {
    let mut p = Project::new();
    let start = start(&p, "");
    let cancelled = control();
    cancelled.cancel();
    assert!(p.store.git_task_start(&p.source, "", &cancelled).is_err());
    // Cancel calls notify too; remove the observer before it re-enters.
    fn notify() {
        let value = CANCEL_CHECKOUT.with_borrow(|c| c.clone());
        if let Some(value) = value {
            if value.snapshot().phase == GitCreationPhase::CheckingOut {
                CANCEL_CHECKOUT.with_borrow_mut(|c| *c = None);
                value.cancel();
            }
        }
    }
    let control = GitCreationControl::new(notify);
    CANCEL_CHECKOUT.with_borrow_mut(|c| *c = Some(control.clone()));
    let crew = CrewSelection::Saved {
        crew: p.store.default_crew().unwrap().reference,
    };
    let settings = crate::TaskSettings {
        inherit_cli_extensions: false,
    };
    assert!(p
        .store
        .create_git_task_controlled("interrupted", &p.source, &start, &crew, &settings, &control)
        .is_err());
    CANCEL_CHECKOUT.with_borrow_mut(|c| *c = None);
    let snapshot = control.snapshot();
    assert_eq!(snapshot.phase, GitCreationPhase::CheckingOut);
    let id = snapshot.task_id.unwrap();
    assert_eq!(p.store.task(id).unwrap().state, TaskState::Blocked);
    assert!(!p.store.task_settings(id).unwrap().inherit_cli_extensions);
    assert!(p
        .store
        .pin_task_settings(id, &crate::TaskSettings::default())
        .is_err());
    assert!(p.store.workflow(id).unwrap().is_none());
    assert_eq!(
        fs::read_to_string(p.source.join("tracked.txt")).unwrap(),
        "base\n"
    );
    p.store.trash_task(id).unwrap();
    assert!(p
        .store
        .trashed_tasks(None, 10)
        .unwrap()
        .iter()
        .any(|t| t.task.id == id));
    p.store
        .db
        .execute("UPDATE task_trash SET expires_ms=0 WHERE task_id=?1", [id])
        .unwrap();
    assert!(p.store.purge_expired_tasks().unwrap().is_empty());
    assert_eq!(
        p.git(&["worktree", "list", "--porcelain"])
            .split(|b| *b == b'\n')
            .filter(|line| line.starts_with(b"worktree "))
            .count(),
        1
    );
}

#[test]
fn cancel_hanging_fetch_stops_the_transfer_and_does_not_start_locally() {
    use std::net::TcpListener;
    use std::sync::mpsc;
    let p = Project::new();
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    // A local SSH peer accepts a connection but never completes the handshake.
    p.git(&[
        "remote",
        "add",
        "origin",
        &format!(
            "ssh://git@127.0.0.1:{}/repo",
            server.local_addr().unwrap().port()
        ),
    ]);
    let (connected_tx, connected_rx) = mpsc::channel();
    let (stop_tx, stop_rx) = mpsc::channel();
    let server_worker = thread::spawn(move || {
        let (_stream, _) = server.accept().unwrap();
        connected_tx.send(()).unwrap();
        let _ = stop_rx.recv_timeout(Duration::from_secs(10));
    });
    let control = control();
    let cancel = control.clone();
    let database = p.store.path.clone();
    let source = p.source.clone();
    let worker = thread::spawn(move || {
        Store::open(&database)
            .unwrap()
            .git_task_start(&source, "main", &cancel)
    });
    connected_rx.recv_timeout(Duration::from_secs(10)).unwrap();
    // Existing workspaces can inspect Git while this transfer is waiting.
    assert!(p.store.git_source_summary(&p.source).unwrap().is_some());
    control.cancel();
    assert!(worker.join().unwrap().is_err());
    stop_tx.send(()).unwrap();
    server_worker.join().unwrap();
    assert_eq!(
        p.git(&["worktree", "list", "--porcelain"])
            .split(|b| *b == b'\n')
            .filter(|l| l.starts_with(b"worktree "))
            .count(),
        1
    );
}

#[test]
fn a_remote_merge_fetch_timeout_blocks_continuation() {
    use std::net::TcpListener;
    let p = Project::new();
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    // A local SSH peer accepts a connection but never completes the handshake.
    p.git(&[
        "remote",
        "add",
        "origin",
        &format!(
            "ssh://git@127.0.0.1:{}/repo",
            server.local_addr().unwrap().port()
        ),
    ]);
    let error = p
        .store
        .refresh_git_start(
            &p.source,
            "refs/heads/main".into(),
            &control(),
            crate::git_workspace::creation::StartFrom::RemoteMerge(Duration::from_millis(500)),
        )
        .unwrap_err();
    assert!(format!("{error:#}").contains("did not finish"));
}

#[test]
fn ignored_environment_files_are_copied_without_importing_dirty_source_files() {
    let mut p = Project::new();
    fs::write(p.source.join(".gitignore"), ".env\n.env.*\nignored-cache\n").unwrap();
    fs::create_dir(p.source.join("nested")).unwrap();
    fs::write(p.source.join("nested/keep"), "tracked").unwrap();
    p.git(&["add", "."]);
    p.git(&["commit", "-qm", "ignore environment files"]);
    fs::write(p.source.join(".env"), "PRIVATE=local\n").unwrap();
    fs::write(p.source.join("nested/.env.local"), "NESTED=yes\n").unwrap();
    fs::write(p.source.join("ignored-cache"), "cache").unwrap();
    fs::write(p.source.join("tracked.txt"), "uncommitted\n").unwrap();
    fs::write(p.source.join("untracked"), "untracked").unwrap();
    let selected = start(&p, "");
    let task = create(&mut p, &selected, &control()).unwrap();
    assert_eq!(
        fs::read_to_string(task.workspace.join(".env")).unwrap(),
        "PRIVATE=local\n"
    );
    assert_eq!(
        fs::read_to_string(task.workspace.join("nested/.env.local")).unwrap(),
        "NESTED=yes\n"
    );
    assert_eq!(
        fs::read_to_string(task.workspace.join("tracked.txt")).unwrap(),
        "base\n"
    );
    assert!(!task.workspace.join("ignored-cache").exists());
    assert!(!task.workspace.join("untracked").exists());
}

fn include_error(p: &Project, task: i64) -> Option<String> {
    p.store.git_workspace(task).unwrap().unwrap().include_error
}

#[test]
fn worktree_include_copies_only_matching_ignored_files() {
    let mut p = Project::new();
    fs::write(
        p.source.join(".gitignore"),
        "local.json\nsecrets/\nbuild/\n",
    )
    .unwrap();
    fs::write(
        p.source.join(".worktreeinclude"),
        "local.json\nsecrets/\ntracked.txt\nloose.txt\n",
    )
    .unwrap();
    p.git(&["add", "."]);
    p.git(&["commit", "-qm", "include local files"]);
    fs::write(p.source.join("local.json"), "{}\n").unwrap();
    fs::create_dir_all(p.source.join("secrets/deep")).unwrap();
    fs::write(p.source.join("secrets/deep/key"), "nested\n").unwrap();
    fs::set_permissions(
        p.source.join("secrets/deep/key"),
        fs::Permissions::from_mode(0o750),
    )
    .unwrap();
    fs::create_dir(p.source.join("build")).unwrap();
    fs::write(p.source.join("build/out"), "not listed\n").unwrap();
    fs::write(p.source.join("tracked.txt"), "uncommitted\n").unwrap();
    fs::write(p.source.join("loose.txt"), "untracked, not ignored\n").unwrap();
    let selected = start(&p, "");
    let task = create(&mut p, &selected, &control()).unwrap();
    assert_eq!(
        fs::read_to_string(task.workspace.join("local.json")).unwrap(),
        "{}\n"
    );
    let key = task.workspace.join("secrets/deep/key");
    assert_eq!(fs::read_to_string(&key).unwrap(), "nested\n");
    assert_eq!(
        fs::metadata(&key).unwrap().permissions().mode() & 0o777,
        0o750
    );
    assert_eq!(
        fs::read_to_string(task.workspace.join("tracked.txt")).unwrap(),
        "base\n"
    );
    assert!(!task.workspace.join("build").exists());
    assert!(!task.workspace.join("loose.txt").exists());
    assert_eq!(include_error(&p, task.id), None);

    assert!(p.store.retire_git_workspace(task.id).unwrap());
    let restored = p.store.continue_git_workspace(task.id).unwrap().unwrap();
    assert_eq!(restored.include_error, None);
    assert_eq!(fs::read_to_string(&key).unwrap(), "nested\n");
}

#[test]
fn worktree_include_absent_copies_nothing_extra() {
    let mut p = Project::new();
    fs::write(p.source.join(".gitignore"), "local.json\n").unwrap();
    p.git(&["add", "."]);
    p.git(&["commit", "-qm", "ignore local file"]);
    fs::write(p.source.join("local.json"), "{}\n").unwrap();
    let selected = start(&p, "");
    let task = create(&mut p, &selected, &control()).unwrap();
    assert!(!task.workspace.join("local.json").exists());
    assert_eq!(include_error(&p, task.id), None);
}

#[test]
fn worktree_include_never_overwrites_and_records_failures() {
    let mut p = Project::new();
    fs::write(p.source.join(".gitignore"), "*.local\n").unwrap();
    fs::write(p.source.join(".worktreeinclude"), "*.local\n").unwrap();
    p.git(&["add", "."]);
    p.git(&["commit", "-qm", "include local files"]);
    fs::write(p.source.join("kept.local"), "source\n").unwrap();
    fs::write(p.source.join("locked.local"), "private\n").unwrap();
    fs::set_permissions(
        p.source.join("locked.local"),
        fs::Permissions::from_mode(0o000),
    )
    .unwrap();
    let destination = tempfile::tempdir().unwrap();
    fs::write(destination.path().join("kept.local"), "worktree\n").unwrap();
    let lock = Lock::acquire(&p.store).unwrap();
    let error =
        copy_included_files(&lock, &p.source, destination.path(), &mut Vec::new()).unwrap_err();
    assert!(format!("{error:#}").contains("locked.local"), "{error:#}");
    assert_eq!(
        fs::read_to_string(destination.path().join("kept.local")).unwrap(),
        "worktree\n"
    );
    drop(lock);
    let selected = start(&p, "");
    let task = create(&mut p, &selected, &control()).unwrap();
    assert_eq!(
        fs::read_to_string(task.workspace.join("kept.local")).unwrap(),
        "source\n"
    );
    assert!(!task.workspace.join("locked.local").exists());
    let error = include_error(&p, task.id).unwrap();
    assert!(error.contains("locked.local"), "{error}");
}

#[test]
fn clean_worktree_can_retire_and_restore_on_the_same_saved_branch() {
    let mut p = Project::new();
    let selected = start(&p, "");
    let task = create(&mut p, &selected, &control()).unwrap();
    let original = p.store.git_workspace(task.id).unwrap().unwrap();
    let branch = original.worktree.unwrap().branch;
    assert!(p.store.retire_git_workspace(task.id).unwrap());
    assert!(!task.workspace.exists());
    p.git(&["show-ref", "--verify", &format!("refs/heads/{branch}")]);
    let restored = p.store.continue_git_workspace(task.id).unwrap().unwrap();
    assert_eq!(restored.worktree.unwrap().branch, branch);
    assert!(!restored.retired);
    assert_eq!(
        fs::read_to_string(task.workspace.join("tracked.txt")).unwrap(),
        "base\n"
    );
}

#[test]
fn cleanup_retains_uncommitted_worktrees_even_when_records_are_trashed() {
    let mut p = Project::new();
    let selected = start(&p, "");
    let task = create(&mut p, &selected, &control()).unwrap();
    fs::write(task.workspace.join("tracked.txt"), "keep this edit\n").unwrap();
    assert!(!p.store.retire_git_workspace(task.id).unwrap());
    p.store.trash_task(task.id).unwrap();
    assert!(!p.store.retire_git_workspace(task.id).unwrap());
    assert_eq!(
        fs::read_to_string(task.workspace.join("tracked.txt")).unwrap(),
        "keep this edit\n"
    );
    p.store.restore_task(task.id).unwrap();
    assert!(
        !p.store
            .continue_git_workspace(task.id)
            .unwrap()
            .unwrap()
            .retired
    );
}

/// A task with a saved workflow, which is where an observed pull request lives.
pub(super) fn task_with_workflow(
    p: &mut Project,
) -> Result<(Task, crate::orchestration::Workflow)> {
    fixed_models(p)?;
    let selected = start(p, "main");
    let task = create(p, &selected, &control())?;
    let crew = p.store.task_crew_revision(task.id)?;
    let flow = start_flow(p, task.id, crew.config.orchestrator.as_deref().unwrap())?;
    Ok((task, flow))
}
/// Start the task's workflow with `role` taking the first turn.
fn start_flow(p: &mut Project, id: i64, role: &str) -> Result<crate::orchestration::Workflow> {
    let crew = p.store.task_crew_revision(id)?;
    let request = crate::orchestration::ModelRequest::configured(
        &crew,
        role,
        None,
        "Continue".into(),
        "Fixture".into(),
    )?;
    p.store.start_workflow(id, request)
}
/// Give the default team's roles a fixed model, so they can take a turn.
fn fixed_models(p: &mut Project) -> Result<()> {
    let saved = p.store.default_crew()?;
    let mut config = saved.config;
    config.preferences = crate::ExecutionPreferences {
        model: crate::Preference::Fixed(crate::ModelId {
            provider: "openai".into(),
            product: "codex".into(),
            account: "fixture".into(),
            model: "fixture".into(),
        }),
        effort: crate::Preference::Fixed(crate::Effort::ModelDefined),
        speed: crate::Speed::Standard,
    };
    for role in &mut config.roles {
        role.definition = None;
        role.execution = crate::ExecutionOverrides::default();
    }
    p.store.update_crew(saved.reference, config)?;
    Ok(())
}
fn observe_merged_pull_request(
    p: &mut Project,
    flow: &mut crate::orchestration::Workflow,
) -> Result<()> {
    flow.pull_requests.push(serde_json::from_value(serde_json::json!({"tool_id":7,"attempt_id":1,"observed_ms":1,"number":1,"url":"https://example.test/pr/1","state":"merged","head_commit":"0000000000000000000000000000000000000000","base":"main"}))?);
    p.store.save_workflow(flow)
}

#[test]
fn post_merge_continuation_starts_from_the_remote_and_lists_the_checkout_it_left() -> Result<()> {
    let mut p = Project::new();
    let remote = p.root.path().join("remote.git");
    let source = p.source.to_str().unwrap().to_owned();
    p.git(&["clone", "-q", "--bare", &source, remote.to_str().unwrap()]);
    p.git(&["remote", "add", "origin", remote.to_str().unwrap()]);
    p.git(&["fetch", "-q", "origin"]);
    let (task, mut flow) = task_with_workflow(&mut p)?;
    // The pull request merges on the remote. The local starting branch and
    // its remote-tracking ref stay where they were.
    let local = p.git(&["rev-parse", "main"]);
    p.git(&["checkout", "-qb", "merged"]);
    fs::write(p.source.join("tracked.txt"), "merged on the remote\n")?;
    p.git(&["commit", "-qam", "merge the pull request"]);
    let merged = String::from_utf8(p.git(&["rev-parse", "HEAD"]))?;
    p.git(&["push", "-q", "origin", "HEAD:main"]);
    p.git(&["checkout", "-q", "main"]);
    observe_merged_pull_request(&mut p, &mut flow)?;
    // An uncommitted change keeps the old checkout in place.
    fs::write(task.workspace.join("tracked.txt"), "uncommitted\n")?;
    assert!(p
        .store
        .workspace_retry_info(task.id)?
        .preserved_paths
        .is_empty());

    let offline = remote.with_extension("offline");
    fs::rename(&remote, &offline)?;
    assert!(p.store.continue_git_workspace(task.id).is_err());
    assert_eq!(
        p.store.git_workspace(task.id)?.unwrap().directory,
        task.workspace
    );
    fs::rename(&offline, &remote)?;
    let next = p.store.continue_git_workspace(task.id)?.unwrap();
    assert_eq!(next.source_head, merged.trim());
    assert_eq!(
        fs::read_to_string(next.directory.join("tracked.txt"))?,
        "merged on the remote\n"
    );
    assert_eq!(p.git(&["rev-parse", "main"]), local);
    assert_eq!(
        fs::read_to_string(task.workspace.join("tracked.txt"))?,
        "uncommitted\n"
    );
    assert_eq!(
        p.store.workspace_retry_info(task.id)?.preserved_paths,
        std::slice::from_ref(&task.workspace)
    );
    // Only the earlier checkout holds work. The new, clean one is removed.
    p.store.trash_task(task.id)?;
    p.store.expire_trashed(Some(task.id))?;
    let purge = p.store.purge_expired_tasks_while(&[], || true)?;
    assert!(purge.errors.is_empty(), "{:?}", purge.errors);
    assert_eq!(purge.kept_worktrees, [task.workspace]);
    assert!(!next.directory.exists());
    Ok(())
}

#[test]
fn retired_branch_diff_and_post_merge_continuation_keep_history_and_advance_the_base() -> Result<()>
{
    let mut p = Project::new();
    let (task, mut flow) = task_with_workflow(&mut p)?;
    let old = p.store.git_workspace(task.id)?.unwrap();
    let old_branch = old.worktree.as_ref().unwrap().branch.clone();
    crate::git_protection::GitProtection::prepare(&p.store, task.id)?;
    fs::write(task.workspace.join("tracked.txt"), "task change\n")?;
    p.git(&[
        "-C",
        task.workspace.to_str().unwrap(),
        "commit",
        "-qam",
        "task change",
    ]);
    observe_merged_pull_request(&mut p, &mut flow)?;
    assert!(p.store.retire_git_workspace(task.id)?);
    let diff = p.store.git_diff(task.id)?;
    assert_eq!(diff.files.len(), 1);
    assert!(diff.files[0]
        .patch
        .as_ref()
        .unwrap()
        .contains("task change"));
    fs::write(p.source.join("tracked.txt"), "new base\n")?;
    p.git(&["commit", "-qam", "new starting branch"]);
    let current = String::from_utf8(p.git(&["rev-parse", "HEAD"]))?
        .trim()
        .to_owned();
    // A missing remote blocks continuation until it is restored.
    assert!(p.store.continue_git_workspace(task.id).is_err());
    let remote = p.root.path().join("remote.git");
    p.git(&[
        "clone",
        "-q",
        "--bare",
        p.source.to_str().unwrap(),
        remote.to_str().unwrap(),
    ]);
    p.git(&["remote", "add", "origin", remote.to_str().unwrap()]);
    let next = p.store.continue_git_workspace(task.id)?.unwrap();
    assert_ne!(next.worktree.as_ref().unwrap().branch, old_branch);
    assert_eq!(next.source_head, current);
    assert_eq!(
        fs::read_to_string(next.directory.join("tracked.txt"))?,
        "new base\n"
    );
    p.git(&["show-ref", "--verify", &format!("refs/heads/{old_branch}")]);
    crate::git_protection::GitProtection::prepare(&p.store, task.id)?;
    assert_eq!(
        p.store.continue_git_workspace(task.id)?.unwrap().directory,
        next.directory
    );
    assert_eq!(p.store.workflow(task.id)?.unwrap().pull_requests.len(), 1);
    Ok(())
}

#[test]
fn a_continuation_whose_starting_branch_is_gone_keeps_the_old_checkout() -> Result<()> {
    let mut p = Project::new();
    let (task, mut flow) = task_with_workflow(&mut p)?;
    observe_merged_pull_request(&mut p, &mut flow)?;
    // The user renamed the saved starting branch after the merge.
    p.git(&["branch", "-m", "main", "trunk"]);
    assert!(p.store.continue_git_workspace(task.id).is_err());
    let kept = p.store.git_workspace(task.id)?.unwrap();
    assert!(!kept.retired);
    assert!(task.workspace.join("tracked.txt").exists());
    Ok(())
}

#[test]
fn checkout_progress_reads_only_git_percentages() {
    assert_eq!(
        checkout_progress(b"Updating files:  42% (42/100)\r"),
        Some(42)
    );
    assert_eq!(
        checkout_progress(b"Updating files: 100% (9/9), done.\n"),
        Some(100)
    );
    assert_eq!(checkout_progress(b"Updating files:   0% (0/9)"), Some(0));
    assert_eq!(checkout_progress(b"Updating files: 250% (1/1)"), Some(100));
    for line in [
        &b"Updating files: 1000% (1/1)"[..],
        b"Updating files: %",
        b"Updating files: 42 (42/100)",
        b"error: unable to read 42%",
        b"",
        b"\xff\xfe",
    ] {
        assert_eq!(checkout_progress(line), None, "{line:?}");
    }
}

static CHECKOUT_PERCENTS: std::sync::Mutex<Vec<u8>> = std::sync::Mutex::new(Vec::new());
static CHECKOUT_PERCENT_CONTROL: std::sync::Mutex<Option<GitCreationControl>> =
    std::sync::Mutex::new(None);
#[test]
fn checkout_capture_reports_percentages_and_keeps_only_git_text() {
    fn notify() {
        let control = CHECKOUT_PERCENT_CONTROL.lock().unwrap().clone();
        if let Some(percent) = control.and_then(|c| c.snapshot().percent) {
            CHECKOUT_PERCENTS.lock().unwrap().push(percent);
        }
    }
    let control = GitCreationControl::new(notify);
    *CHECKOUT_PERCENT_CONTROL.lock().unwrap() = Some(control.clone());
    // Only a checkout reports a percentage.
    let early = capture_checkout(&b"Updating files:  5% (1/20)\r"[..], 1024, &control).unwrap();
    assert!(early.bytes.is_empty());
    assert_eq!(control.snapshot().percent, None);
    control.phase(GitCreationPhase::CheckingOut).unwrap();
    let stream = [
        &b"Updating files:  1"[..],
        b"0% (1/10)\rUpdating files:  20% (2/10)\rUpdating files:  10% (1/10)\r",
        b"error: unable to read 0123 (tracked.txt)\r\n",
        &[b'x'; 300],
        b"\nUpdating files: 100% (10/10), done.\nfatal: stop\n",
    ];
    // A reader that hands out one fragment per read, splitting lines.
    struct Fragments<'a>(std::slice::Iter<'a, &'a [u8]>);
    impl std::io::Read for Fragments<'_> {
        fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
            let Some(next) = self.0.next() else {
                return Ok(0);
            };
            buffer[..next.len()].copy_from_slice(next);
            Ok(next.len())
        }
    }
    let captured = capture_checkout(Fragments(stream.iter()), 64, &control).unwrap();
    assert_eq!(*CHECKOUT_PERCENTS.lock().unwrap(), [10, 20, 100]);
    assert_eq!(control.snapshot().percent, Some(100));
    assert_eq!(
        captured.total,
        stream.iter().map(|s| s.len() as u64).sum::<u64>()
    );
    // Bounded, and without progress lines.
    assert_eq!(captured.bytes.len(), 64);
    assert!(captured
        .bytes
        .starts_with(b"error: unable to read 0123 (tracked.txt)\r\n"));
    assert!(!String::from_utf8_lossy(&captured.bytes).contains("Updating"));
    // A new phase starts without a percentage.
    control.phase(GitCreationPhase::Ready).unwrap();
    assert_eq!(control.snapshot().percent, None);
    assert_eq!(control.snapshot().stage, GitCreationStage::StartLead);
    *CHECKOUT_PERCENT_CONTROL.lock().unwrap() = None;
}

type Observed = (GitCreationStage, Option<u8>);
static STAGES: std::sync::Mutex<(Option<GitCreationControl>, Vec<Observed>)> =
    std::sync::Mutex::new((None, Vec::new()));
#[test]
fn creation_reports_each_stage_and_a_rising_checkout_percent() {
    let mut p = Project::new();
    for i in 0..200 {
        fs::write(p.source.join(format!("file-{i}.txt")), format!("{i}\n")).unwrap();
    }
    p.git(&["add", "."]);
    p.git(&["commit", "--quiet", "-m", "many"]);
    let start = start(&p, "");
    fn notify() {
        let mut stages = STAGES.lock().unwrap();
        if let Some(control) = stages.0.clone() {
            let snapshot = control.snapshot();
            let observed = (snapshot.stage, snapshot.percent);
            if stages.1.last() != Some(&observed) {
                stages.1.push(observed);
            }
        }
    }
    let control = GitCreationControl::new(notify);
    STAGES.lock().unwrap().0 = Some(control.clone());
    let initial = control.snapshot();
    assert_eq!(
        (initial.stage, initial.percent),
        (GitCreationStage::Prepare, None)
    );
    create(&mut p, &start, &control).unwrap();
    let observed = std::mem::take(&mut *STAGES.lock().unwrap()).1;
    let stages: Vec<_> =
        observed
            .iter()
            .map(|(stage, _)| *stage)
            .fold(Vec::new(), |mut stages, stage| {
                if stages.last() != Some(&stage) {
                    stages.push(stage);
                }
                stages
            });
    assert_eq!(
        stages,
        [
            GitCreationStage::Prepare,
            GitCreationStage::Checkout,
            GitCreationStage::StartLead
        ],
        "{observed:?}"
    );
    let percents: Vec<u8> = observed
        .iter()
        .filter(|(stage, _)| *stage == GitCreationStage::Checkout)
        .filter_map(|(_, percent)| *percent)
        .collect();
    assert!(percents.windows(2).all(|w| w[0] < w[1]), "{percents:?}");
    assert_eq!(percents.last(), Some(&100), "{observed:?}");
    assert_eq!(control.snapshot().percent, None);
}

#[test]
fn a_failed_checkout_keeps_its_stage_and_git_text() {
    let mut p = Project::new();
    let blob = String::from_utf8(p.git(&["rev-parse", "HEAD:tracked.txt"])).unwrap();
    let blob = blob.trim();
    fs::remove_file(
        p.source
            .join(".git/objects")
            .join(&blob[..2])
            .join(&blob[2..]),
    )
    .unwrap();
    let start = start(&p, "");
    let control = control();
    let error = create(&mut p, &start, &control).unwrap_err();
    assert_eq!(control.snapshot().stage, GitCreationStage::Checkout);
    let text = GitCommandError::text(&error).expect("Git's error text");
    assert!(text.contains(blob), "{text}");
    assert!(!text.contains("Updating files"), "{text}");
    assert!(format!("{error:#}").contains(text));
    let task = control.snapshot().task_id.unwrap();
    p.store.trash_task(task).unwrap();
}

/// Delete Trash's copy of `id` now. Returns the errors of one maintenance pass.
fn purge(p: &mut Project, id: i64) -> Vec<String> {
    p.store.trash_task(id).unwrap();
    p.store.expire_trashed(Some(id)).unwrap();
    p.store.purge_expired_tasks().unwrap()
}
fn task_branches(p: &Project) -> String {
    String::from_utf8(p.git(&["branch", "--list", "task/*"])).unwrap()
}
fn registrations(p: &Project) -> usize {
    String::from_utf8(p.git(&["worktree", "list", "--porcelain"]))
        .unwrap()
        .lines()
        .filter(|line| line.starts_with("worktree "))
        .count()
}
fn managed_folders(p: &Project) -> usize {
    fs::read_dir(p.store.path.with_extension("workspaces"))
        .map(|entries| entries.count())
        .unwrap_or(0)
}
/// Create a task whose `git worktree add` fails, because a file stands where
/// Git keeps worktrees, then remove the cause. Returns the task.
fn failed_add(p: &mut Project) -> i64 {
    let start = start(p, "");
    let blocker = p.source.join(".git/worktrees");
    fs::write(&blocker, "x").unwrap();
    let control = control();
    create(p, &start, &control).unwrap_err();
    fs::remove_file(blocker).unwrap();
    control.snapshot().task_id.unwrap()
}
/// Create a task whose checkout fails partway, because the object of
/// tracked.txt is missing, then put the object back. Returns the task.
fn failed_checkout(p: &mut Project) -> i64 {
    let start = start(p, "");
    let blob = String::from_utf8(p.git(&["rev-parse", "HEAD:tracked.txt"])).unwrap();
    let blob = blob.trim();
    let content = p.git(&["cat-file", "blob", blob]);
    let object = p
        .source
        .join(".git/objects")
        .join(&blob[..2])
        .join(&blob[2..]);
    fs::remove_file(&object).unwrap();
    let control = control();
    create(p, &start, &control).unwrap_err();
    let file = p.root.path().join("restored");
    fs::write(&file, &content).unwrap();
    p.git(&["hash-object", "-w", file.to_str().unwrap()]);
    control.snapshot().task_id.unwrap()
}
/// Try again, and return the branch of the checkout it finished.
fn try_again(p: &mut Project, id: i64) -> String {
    let retry = p.store.workspace_retry_info(id).unwrap().retry.unwrap();
    p.store
        .retry_git_workspace(id, &retry.token, &control())
        .unwrap();
    p.worktree(id).branch
}

#[test]
fn a_purge_forgets_the_checkout_git_folder_access() {
    let mut p = Project::new();
    let start = start(&p, "");
    let task = create(&mut p, &start, &control()).unwrap();
    let git_directory = p.worktree(task.id).git_directory;
    // A managed Git call probed the Git folder the checkout's `.git` names.
    assert!(crate::folder_access::seen(&git_directory));
    assert_eq!(purge(&mut p, task.id), Vec::<String>::new());
    assert!(!crate::folder_access::seen(&git_directory));
}

#[test]
fn a_task_whose_worktree_add_failed_is_purged_from_trash() {
    let mut p = Project::new();
    let id = failed_add(&mut p);
    assert_ne!(task_branches(&p), "", "Git made the branch before failing");
    assert_eq!(purge(&mut p, id), Vec::<String>::new());
    assert!(crate::store::task_including_trash(&p.store.db, id).is_err());
    assert_eq!(managed_folders(&p), 0);
    assert_eq!(task_branches(&p), "");
}

#[test]
fn a_purge_removes_a_worktree_that_was_added_but_never_recorded() {
    let mut p = Project::new();
    let id = failed_add(&mut p);
    // As if `worktree add` succeeded and saving its registration failed.
    let value = p.store.git_workspace(id).unwrap().unwrap();
    let branch = value.planned_branch.clone().unwrap();
    p.git(&["branch", "-D", &branch]);
    let directory = value.directory.to_str().unwrap();
    p.git(&[
        "worktree",
        "add",
        "--lock",
        "--no-checkout",
        "-b",
        &branch,
        directory,
    ]);
    assert_eq!(registrations(&p), 2);
    assert_eq!(purge(&mut p, id), Vec::<String>::new());
    assert_eq!(managed_folders(&p), 0);
    assert_eq!(registrations(&p), 1);
    assert_eq!(task_branches(&p), "");
}

#[test]
fn a_purge_keeps_a_start_branch_that_moved() {
    let mut p = Project::new();
    let id = failed_add(&mut p);
    let branch = task_branches(&p).trim().to_owned();
    p.git(&["checkout", "-q", &branch]);
    p.git(&["commit", "-q", "--allow-empty", "-m", "user work"]);
    p.git(&["checkout", "-q", "main"]);
    assert_eq!(purge(&mut p, id), Vec::<String>::new());
    assert_eq!(task_branches(&p).trim(), branch);
}

#[test]
fn a_task_whose_worktree_add_failed_can_be_tried_again_and_purged() {
    let mut p = Project::new();
    let id = failed_add(&mut p);
    let kept = format!("  {}\n", try_again(&mut p, id));
    assert_eq!(managed_folders(&p), 1);
    assert_eq!(task_branches(&p), kept.replacen("  ", "+ ", 1));
    assert!(p
        .store
        .workspace_retry_info(id)
        .unwrap()
        .preserved_paths
        .is_empty());
    assert_eq!(purge(&mut p, id), Vec::<String>::new());
    assert_eq!(managed_folders(&p), 0);
    assert_eq!(task_branches(&p), kept);
    assert_eq!(registrations(&p), 1);
}

#[test]
fn retry_keeps_a_file_added_after_the_preview() {
    let mut p = Project::new();
    let id = failed_add(&mut p);
    let retry = p.store.workspace_retry_info(id).unwrap().retry.unwrap();
    assert!(retry.preserved_path.is_none());
    let old = p.store.task(id).unwrap().workspace;
    fs::write(old.join(".notes"), "draft").unwrap();
    p.store
        .retry_git_workspace(id, &retry.token, &control())
        .unwrap();
    assert_eq!(fs::read_to_string(old.join(".notes")).unwrap(), "draft");
    assert_eq!(
        p.store.workspace_retry_info(id).unwrap().preserved_paths,
        [old]
    );
}

#[test]
fn try_again_accepts_a_missing_folder_that_git_never_registered() {
    let mut p = Project::new();
    let id = failed_add(&mut p);
    // Git deletes the folder it made when `worktree add` dies.
    fs::remove_dir(p.store.task(id).unwrap().workspace).unwrap();
    let retry = p.store.workspace_retry_info(id).unwrap().retry.unwrap();
    assert_eq!(retry.preserved_path, None);
    try_again(&mut p, id);
    assert_eq!(p.store.task(id).unwrap().state, TaskState::Ready);
}

#[test]
fn a_partial_checkout_is_reclaimed_on_purge() {
    let mut p = Project::new();
    let id = failed_checkout(&mut p);
    assert_eq!(purge(&mut p, id), Vec::<String>::new());
    assert_eq!(managed_folders(&p), 0);
    assert_eq!(task_branches(&p), "");
    assert_eq!(registrations(&p), 1);
}

#[test]
fn a_partial_checkout_left_by_try_again_is_reclaimed_on_purge() {
    let mut p = Project::new();
    let id = failed_checkout(&mut p);
    let kept = format!("  {}\n", try_again(&mut p, id));
    assert_eq!(managed_folders(&p), 2);
    assert_eq!(purge(&mut p, id), Vec::<String>::new());
    assert_eq!(managed_folders(&p), 0);
    assert_eq!(task_branches(&p), kept);
    assert_eq!(registrations(&p), 1);
}

#[test]
fn a_checkout_on_a_full_disk_is_marked_and_keeps_only_the_first_git_lines() {
    use crate::git_workspace::workspace::full_disk_error;
    let stderr = (0..500)
        .map(|i| format!("error: unable to write file blob{i}.bin"))
        .collect::<Vec<_>>()
        .join("\n");
    let git = || {
        anyhow::Error::from(GitCommandError {
            stderr: stderr.clone(),
            failure: GitFailure::Other,
        })
    };
    let full = full_disk_error(git(), Some(0));
    assert_eq!(GitCommandError::failure(&full), Some(GitFailure::DiskFull));
    let first = (0..5)
        .map(|i| format!("error: unable to write file blob{i}.bin"))
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(GitCommandError::text(&full), Some(first.as_str()));
    // With room left, Git's own text stands.
    let roomy = full_disk_error(git(), Some(1 << 40));
    assert_eq!(GitCommandError::failure(&roomy), Some(GitFailure::Other));
    assert_eq!(GitCommandError::text(&roomy), Some(stderr.as_str()));
    // The system's own report is enough, whatever the free space.
    let system = anyhow::Error::from(std::io::Error::from(std::io::ErrorKind::StorageFull));
    let full = full_disk_error(system, None);
    assert_eq!(GitCommandError::failure(&full), Some(GitFailure::DiskFull));
    assert_eq!(GitCommandError::text(&full), None);
    // Other failures are left alone.
    let other = full_disk_error(anyhow::anyhow!("cancelled"), Some(0));
    assert_eq!(GitCommandError::failure(&other), None);
    assert_eq!(other.to_string(), "cancelled");
}

#[test]
fn a_purge_that_cannot_remove_the_workspace_deletes_nothing() {
    let mut p = Project::new();
    let task = p.create();
    p.store
        .db
        .execute(
            "UPDATE git_workspaces SET data=json_set(data,'$.worktree',json('null')) WHERE task_id=?1",
            [task.id],
        )
        .unwrap();
    assert_eq!(purge(&mut p, task.id).len(), 1);
    assert!(!p.store.trashed_tasks(None, 50).unwrap()[0].purging);
    assert!(crate::store::task_including_trash(&p.store.db, task.id).is_ok());
}

#[test]
fn a_chat_whose_promotion_failed_still_hands_over_to_the_lead() {
    let mut p = Project::new();
    fixed_models(&mut p).unwrap();
    let crew = CrewSelection::Saved {
        crew: p.store.default_crew().unwrap().reference,
    };
    let chat = p
        .store
        .create_chat_task_notified("chat", &crew, &crate::TaskSettings::default(), |_| {})
        .unwrap();
    // As if one role worked alone; the team's models let it take a turn.
    crate::task_plan::mark_alone(&p.store.db, chat.id).unwrap();
    let revision = p.store.task_crew_revision(chat.id).unwrap();
    start_flow(&mut p, chat.id, &revision.config.roles[0].id).unwrap();
    let start = start(&p, "main");
    let blocker = p.source.join(".git/worktrees");
    fs::write(&blocker, "x").unwrap();
    p.store
        .promote_chat_to_git_task(chat.id, &p.source, &start, &crew, &control())
        .unwrap_err();
    fs::remove_file(blocker).unwrap();
    try_again(&mut p, chat.id);
    let flow = p.store.workflow(chat.id).unwrap().unwrap();
    assert_eq!(Some(flow.crew), p.store.task(chat.id).unwrap().crew);
    assert!(
        flow.feedback.contains("as the Lead's task"),
        "{}",
        flow.feedback
    );
    let git = p.store.git_workspace(chat.id).unwrap().unwrap();
    assert_eq!(git.base_branch.as_deref(), Some("main"));
}

#[test]
fn only_git_writers_can_publish_and_all_roles_leave_merging_to_the_user() -> Result<()> {
    let mut p = Project::new();
    let (task, _) = task_with_workflow(&mut p)?;
    let crew = p.store.task_crew_revision(task.id)?;
    let role = crew.config.orchestrator.as_deref().unwrap();
    let mut assignment: crate::Assignment = serde_json::from_value(serde_json::json!({
        "model": {"provider":"fixture","account":"a","product":"p","model":"m"},
        "role": role, "billing": "Subscription", "writes_workspace": true,
    }))?;
    let instructions = |assignment: &crate::Assignment| {
        crate::orchestration::session_instructions_in(&p.store, task.id, assignment, &crew.config)
    };
    let writer = instructions(&assignment)?;
    assert!(writer.contains("You may push the task branch"));
    assert!(writer.contains("Do not merge a PR"));
    assignment.writes_workspace = false;
    let reader = instructions(&assignment)?;
    assert!(!reader.contains("You may push"));
    assert!(reader.contains("Do not merge a PR"));
    Ok(())
}
