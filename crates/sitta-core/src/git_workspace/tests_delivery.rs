use super::*;

#[test]
fn status_preserves_storage_and_reports_native_file_states() {
    let mut p = Project::new();
    fs::write(p.source.join(".gitignore"), "cache/\n").unwrap();
    p.git(&["add", "."]);
    p.git(&["commit", "-qm", "ignore cache"]);
    let source_index = fs::read(p.source.join(".git/index")).unwrap();
    let source_head = p.git(&["rev-parse", "HEAD"]);
    let source = p.source.clone();
    let task = p.create();
    p.source = task.workspace.clone();
    fs::write(p.source.join("tracked.txt"), "staged\n").unwrap();
    p.git(&["add", "tracked.txt"]);
    fs::write(p.source.join("tracked.txt"), "working\n").unwrap();
    fs::write(p.source.join("새 파일\nname.txt"), "new\n").unwrap();
    fs::create_dir(p.source.join("cache")).unwrap();
    fs::write(p.source.join("cache/output"), "ignored\n").unwrap();
    let worktree = p.worktree(task.id);
    let index = fs::read(worktree.git_directory.join("index")).unwrap();
    let objects = workspace_revision(&worktree.common_directory.join("objects")).unwrap();
    let status = p.store.git_delivery_status(task.id).unwrap();
    assert_eq!(status.branch.as_deref(), Some(worktree.branch.as_str()));
    assert_eq!(status.task_branch, worktree.branch);
    assert_eq!(status.head_commit, status.baseline_commit);
    assert_eq!(
        status.changes,
        vec![
            GitFileStatus {
                path: "tracked.txt".into(),
                status: "MM".into(),
                conflicted: false
            },
            GitFileStatus {
                path: "새 파일\nname.txt".into(),
                status: "??".into(),
                conflicted: false
            },
        ]
    );
    assert!(!status.operation_in_progress);
    p.reopen();
    assert_eq!(p.store.git_delivery_status(task.id).unwrap(), status);
    p.store.check_git_delivery_status(&status).unwrap();
    assert_eq!(
        p.store.git_diff(task.id).unwrap().workspace_revision,
        status.workspace_revision
    );
    assert_eq!(
        fs::read(worktree.git_directory.join("index")).unwrap(),
        index
    );
    assert_eq!(
        workspace_revision(&worktree.common_directory.join("objects")).unwrap(),
        objects
    );
    assert_eq!(fs::read(source.join(".git/index")).unwrap(), source_index);
    p.source = source;
    assert_eq!(p.git(&["rev-parse", "HEAD"]), source_head);
}

#[test]
fn rechecks_index_blobs_even_when_files_and_xy_are_unchanged() {
    let mut p = Project::new();
    let task = p.create();
    p.source = task.workspace.clone();
    fs::write(p.source.join("tracked.txt"), "first staged\n").unwrap();
    p.git(&["add", "tracked.txt"]);
    fs::write(p.source.join("tracked.txt"), "working\n").unwrap();
    let before = p.store.git_delivery_status(task.id).unwrap();
    fs::write(p.source.join("tracked.txt"), "second staged\n").unwrap();
    p.git(&["add", "tracked.txt"]);
    fs::write(p.source.join("tracked.txt"), "working\n").unwrap();
    let after = p.store.git_delivery_status(task.id).unwrap();
    assert_eq!(before.workspace_revision, after.workspace_revision);
    assert_eq!(before.changes, after.changes);
    assert_ne!(before.git_revision, after.git_revision);
    assert!(p.store.check_git_delivery_status(&before).is_err());
    p.store.check_git_delivery_status(&after).unwrap();
}

#[test]
fn rechecks_head_branch_and_index_flags_without_file_changes() {
    let mut p = Project::new();
    let task = p.create();
    p.source = task.workspace.clone();
    let initial = p.store.git_delivery_status(task.id).unwrap();
    p.git(&["commit", "--allow-empty", "-qm", "new head"]);
    let committed = p.store.git_delivery_status(task.id).unwrap();
    assert_eq!(initial.workspace_revision, committed.workspace_revision);
    assert_ne!(initial.head_commit, committed.head_commit);
    assert!(p.store.check_git_delivery_status(&initial).is_err());
    p.store.check_git_delivery_status(&committed).unwrap();
    p.git(&["switch", "-c", "other"]);
    let switched = p.store.git_delivery_status(task.id).unwrap();
    assert_eq!(committed.head_commit, switched.head_commit);
    assert_eq!(switched.branch.as_deref(), Some("other"));
    assert!(p.store.check_git_delivery_status(&committed).is_err());
    assert!(p.store.check_git_delivery_status(&switched).is_err());
    p.git(&["checkout", "--detach"]);
    let detached = p.store.git_delivery_status(task.id).unwrap();
    assert!(detached.branch.is_none());
    assert!(p.store.check_git_delivery_status(&detached).is_err());
    p.git(&["switch", &initial.task_branch]);
    p.git(&["update-index", "--assume-unchanged", "tracked.txt"]);
    let flagged = p.store.git_delivery_status(task.id).unwrap();
    assert_eq!(flagged.workspace_revision, committed.workspace_revision);
    assert_ne!(flagged.git_revision, committed.git_revision);
    assert!(p.store.check_git_delivery_status(&committed).is_err());
    fs::write(p.source.join("tracked.txt"), "hidden edit\n").unwrap();
    let hidden = p.store.git_delivery_status(task.id).unwrap();
    assert!(hidden.changes.is_empty());
    assert_ne!(flagged.workspace_revision, hidden.workspace_revision);
    assert!(p.store.check_git_delivery_status(&flagged).is_err());
}

#[test]
fn reports_conflicts_and_blocks_unfinished_operations() {
    let mut p = Project::new();
    let task = p.create();
    p.source = task.workspace.clone();
    p.git(&["switch", "-c", "other"]);
    fs::write(p.source.join("tracked.txt"), "other\n").unwrap();
    p.git(&["commit", "-qam", "other"]);
    p.git(&["switch", &p.worktree(task.id).branch]);
    fs::write(p.source.join("tracked.txt"), "task\n").unwrap();
    p.git(&["commit", "-qam", "task"]);
    // A real merge conflict returns nonzero; consume only the expected code.
    p.git(&["-c", "alias.conflict=!git -c core.hooksPath=/dev/null -c commit.gpgSign=false merge --no-edit other; test $? -eq 1", "conflict"]);
    let conflict = p.store.git_delivery_status(task.id).unwrap();
    assert!(conflict.operation_in_progress);
    assert_eq!(conflict.changes.len(), 1);
    assert_eq!(conflict.changes[0].status, "UU");
    assert!(conflict.changes[0].conflicted);
    assert!(p.store.check_git_delivery_status(&conflict).is_err());
    fs::write(p.source.join("tracked.txt"), "resolved\n").unwrap();
    p.git(&["add", "tracked.txt"]);
    let resolved = p.store.git_delivery_status(task.id).unwrap();
    assert!(resolved.operation_in_progress);
    assert!(!resolved.changes.iter().any(|f| f.conflicted));
    assert!(p.store.check_git_delivery_status(&resolved).is_err());
    p.git(&["commit", "-qm", "resolve"]);
    let done = p.store.git_delivery_status(task.id).unwrap();
    assert!(!done.operation_in_progress);
    p.store.check_git_delivery_status(&done).unwrap();
}

#[test]
fn active_and_unconfirmed_writers_block_delivery_until_cleanup() {
    let mut p = Project::new();
    let task = p.create();
    let before = p.store.git_delivery_status(task.id).unwrap();
    let mut running =
        RunningCommand::start(&mut p.store, task.id, request("pass"), &permission()).unwrap();
    assert!(p.store.git_delivery_status(task.id).is_err());
    assert!(p.store.check_git_delivery_status(&before).is_err());
    let deadline = Instant::now() + Duration::from_secs(10);
    while !running
        .poll(&mut p.store, Duration::from_millis(10))
        .unwrap()
    {
        assert!(Instant::now() < deadline);
    }
    let id = running.id();
    let run = running
        .finish(&mut p.store, CommandStop::default())
        .unwrap();
    assert!(!run.stop.unwrap().confirmed());
    p.reopen();
    assert!(p.store.git_delivery_status(task.id).is_err());
    crate::commands::recover(&mut p.store, id, proof(id)).unwrap();
    p.store.check_git_delivery_status(&before).unwrap();
}

#[test]
fn staged_removal_can_share_a_path_with_an_untracked_file() {
    let mut p = Project::new();
    let task = p.create();
    p.source = task.workspace.clone();
    p.git(&["rm", "--cached", "tracked.txt"]);
    let worktree = p.worktree(task.id);
    let index = fs::read(worktree.git_directory.join("index")).unwrap();
    let status = p.store.git_delivery_status(task.id).unwrap();
    assert_eq!(
        status.changes,
        vec![
            GitFileStatus {
                path: "tracked.txt".into(),
                status: "D.".into(),
                conflicted: false
            },
            GitFileStatus {
                path: "tracked.txt".into(),
                status: "??".into(),
                conflicted: false
            },
        ]
    );
    p.store.check_git_delivery_status(&status).unwrap();
    assert_eq!(
        fs::read(worktree.git_directory.join("index")).unwrap(),
        index
    );
    assert!(p.store.git_diff(task.id).unwrap().patch.is_empty());
    fs::write(p.source.join("tracked.txt"), "replacement\n").unwrap();
    assert!(p.store.check_git_delivery_status(&status).is_err());
    let replacement = p.store.git_delivery_status(task.id).unwrap();
    assert_eq!(replacement.changes, status.changes);
    p.git(&["add", "tracked.txt"]);
    assert!(p.store.check_git_delivery_status(&replacement).is_err());
}
