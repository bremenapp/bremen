use super::*;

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
    p.store
        .create_git_task_controlled("separate work", &p.source, start, &crew, control)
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
fn fetch_refreshes_selected_branch_without_moving_local_refs_and_offline_keeps_same_base() {
    let _observations = crate::supervisor::WriterObservationFixture::install(true);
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
    assert_eq!(refreshed.commit, String::from_utf8(latest).unwrap().trim());
    assert_eq!(p.git(&["rev-parse", "main"]), local);
    assert!(p.git(&["for-each-ref", "refs/sitta/fetch"]).is_empty());
    let task = create(&mut p, &refreshed, &control()).unwrap();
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
    assert_eq!(
        fs::read_to_string(offline_task.workspace.join("tracked.txt")).unwrap(),
        "base\n"
    );
}

#[test]
fn uncertain_fetch_stop_never_selects_a_local_fallback() {
    let _observations = crate::supervisor::WriterObservationFixture::install(false);
    let p = Project::new();
    p.git(&[
        "remote",
        "add",
        "origin",
        p.root.path().join("offline.git").to_str().unwrap(),
    ]);
    let progress = control();
    assert!(p
        .store
        .git_task_start(&p.source, "main", &progress)
        .is_err());
    let state = progress.snapshot();
    assert!(state.termination_uncertain);
    assert!(state.task_id.is_none());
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
    assert!(create(&mut p, &start, &control).is_err());
    CANCEL_CHECKOUT.with_borrow_mut(|c| *c = None);
    let snapshot = control.snapshot();
    assert_eq!(snapshot.phase, GitCreationPhase::CheckingOut);
    assert!(!snapshot.termination_uncertain);
    let id = snapshot.task_id.unwrap();
    assert_eq!(p.store.task(id).unwrap().state, TaskState::Blocked);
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
fn cancel_hanging_fetch_confirms_transport_exit_and_does_not_start_locally() {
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
        let _observations = crate::supervisor::WriterObservationFixture::install(true);
        Store::open(&database)
            .unwrap()
            .git_task_start(&source, "main", &cancel)
    });
    connected_rx.recv_timeout(Duration::from_secs(10)).unwrap();
    // Existing workspaces can inspect Git while this transfer is waiting.
    assert!(p.store.git_source_summary(&p.source).unwrap().is_some());
    control.cancel();
    assert!(worker.join().unwrap().is_err());
    assert!(!control.snapshot().termination_uncertain);
    stop_tx.send(()).unwrap();
    server_worker.join().unwrap();
    assert_eq!(
        p.git(&["worktree", "list", "--porcelain"])
            .split(|b| *b == b'\n')
            .filter(|l| l.starts_with(b"worktree "))
            .count(),
        1
    );
    assert!(p.git(&["for-each-ref", "refs/sitta/fetch"]).is_empty());
}
