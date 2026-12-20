use super::*;
use crate::{
    Assignment, Billing, Bucket, Checkpoint, Effort, ExecutionPreferences, ExecutionSelection,
    ModelPolicy, Policy, Preference, Purpose, QuotaLimit, QuotaObservation, SnapshotPhase,
};

thread_local! {
    static CAPTURE: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = const { std::cell::RefCell::new(None) };
}
pub(in crate::git_workspace) fn during_capture() {
    if let Some(hook) = CAPTURE.with_borrow_mut(Option::take) {
        hook();
    }
}
struct CaptureHook;
impl CaptureHook {
    fn install(hook: impl FnOnce() + 'static) -> Self {
        CAPTURE.with_borrow_mut(|slot| {
            assert!(slot.is_none());
            *slot = Some(Box::new(hook));
        });
        Self
    }
}
impl Drop for CaptureHook {
    fn drop(&mut self) {
        CAPTURE.with_borrow_mut(|slot| *slot = None);
    }
}

fn assignment(writes: bool) -> Assignment {
    Assignment {
        purpose: Some(if writes {
            Purpose::Work
        } else {
            Purpose::ReadOnly
        }),
        model: ModelId {
            provider: "fixture".into(),
            account: "local".into(),
            product: "fixture".into(),
            model: "fixture".into(),
        },
        selection: Some(ExecutionSelection {
            preferences: ExecutionPreferences {
                speed: Default::default(),
                model: Preference::Auto,
                effort: Preference::Auto,
            },
            effort: Effort::ModelDefined,
            reason: "Snapshot fixture".into(),
        }),
        role: if writes {
            "implementation"
        } else {
            "orchestrator"
        }
        .into(),
        crew: None,
        billing: Billing::Subscription,
        writes_workspace: writes,
    }
}
fn start(p: &mut Project, task: &Task, writes: bool) -> crate::Attempt {
    try_start(p, task, writes).unwrap()
}
fn try_start(p: &mut Project, task: &Task, writes: bool) -> Result<crate::Attempt> {
    let assignment = assignment(writes);
    let model = &assignment.model;
    let now = crate::store::now().unwrap();
    let policy = Policy {
        revision: "snapshot-test".into(),
        models: vec![ModelPolicy {
            model: model.clone(),
            allow_workspace_write: true,
            limits: vec![QuotaLimit {
                continue_until_reset: None,
                window: "fixture".into(),
                max_percent: 80.,
                max_age_ms: 60_000,
            }],
        }],
    };
    let quota = [QuotaObservation {
        bucket: Bucket {
            provider: model.provider.clone(),
            account: model.account.clone(),
            product: model.product.clone(),
            window: "fixture".into(),
        },
        used_percent: 1.,
        observed_ms: now,
        resets_ms: now + 60_000,
        window_not_started: false,
    }];
    p.store
        .start_attempt(task.id, assignment, &policy, &quota, "Snapshot fixture")
}
fn evidence() -> StopEvidence {
    StopEvidence {
        scope: crate::StopScope::AllWriters,
        provider_finished: true,
        owned_processes_stopped: true,
        external_writers_stopped: true,
        detail: "Offline fixture has no child process".into(),
        confirmed_by: None,
    }
}
fn finish(p: &mut Project, attempt: &crate::Attempt) {
    p.store
        .finish_attempt(attempt.id, Outcome::Succeeded, evidence())
        .unwrap();
}
fn git(p: &Project, task: &Task, command: &[&str]) -> Vec<u8> {
    let mut values = vec!["-C", task.workspace.to_str().unwrap()];
    values.extend_from_slice(command);
    p.git(&values)
}
fn commit(checkpoint: &Checkpoint) -> &str {
    let snapshot = checkpoint.workspace_snapshot.as_ref().unwrap();
    assert!(snapshot.error.is_none(), "{:?}", snapshot.error);
    snapshot.commit.as_deref().unwrap()
}
fn checkpoint(p: &Project, task: &Task) -> i64 {
    p.store.handoff(task.id).unwrap().checkpoint.unwrap().id
}
fn tree_id(p: &Project, task: &Task, commit: &str) -> Vec<u8> {
    git(p, task, &["rev-parse", &format!("{commit}^{{tree}}")])
}
fn refs(p: &Project) -> Vec<u8> {
    p.git(&[
        "for-each-ref",
        "--format=%(refname) %(objectname)",
        "refs/bremen/",
    ])
}

#[test]
fn boundaries_capture_untracked_skip_ignored_and_leave_user_git_state_unchanged() {
    let mut p = Project::new();
    fs::write(p.source.join("tracked.txt"), "stash me\n").unwrap();
    p.git(&["stash", "push", "-m", "user"]);
    let task = p.create();
    fs::write(task.workspace.join(".gitignore"), "ignored/\n").unwrap();
    fs::create_dir(task.workspace.join("ignored")).unwrap();
    fs::write(task.workspace.join("ignored/secret"), "private").unwrap();
    fs::write(task.workspace.join("tracked.txt"), "staged\n").unwrap();
    git(&p, &task, &["add", "tracked.txt"]);
    fs::write(task.workspace.join("tracked.txt"), "unstaged\n").unwrap();
    fs::write(task.workspace.join("untracked.txt"), "before\n").unwrap();
    p.store
        .reconcile_workspace(task.id, Progress::default())
        .unwrap();
    let head = git(&p, &task, &["rev-parse", "HEAD"]);
    let branch = git(&p, &task, &["symbolic-ref", "HEAD"]);
    let index = fs::read(p.worktree(task.id).git_directory.join("index")).unwrap();
    let source_index = fs::read(p.source.join(".git/index")).unwrap();
    let user_refs = p.git(&["show-ref"]);
    let a = start(&mut p, &task, true);
    let snapshots = p.store.attempt_snapshots(task.id, a.id).unwrap();
    assert!(snapshots.running);
    assert!(snapshots.end.is_none());
    let start = snapshots.start.unwrap();
    let names = git(&p, &task, &["ls-tree", "-r", "--name-only", commit(&start)]);
    assert!(String::from_utf8_lossy(&names).contains("untracked.txt"));
    assert!(!String::from_utf8_lossy(&names).contains("ignored/secret"));
    assert_eq!(
        git(
            &p,
            &task,
            &["show", &format!("{}:tracked.txt", commit(&start))]
        ),
        b"unstaged\n"
    );
    assert_eq!(
        git(&p, &task, &["rev-parse", &format!("{}^", commit(&start))]),
        head
    );
    assert_eq!(git(&p, &task, &["symbolic-ref", "HEAD"]), branch);
    assert_eq!(
        fs::read(p.worktree(task.id).git_directory.join("index")).unwrap(),
        index
    );
    assert_eq!(fs::read(p.source.join(".git/index")).unwrap(), source_index);
    for reference in String::from_utf8(user_refs).unwrap().lines() {
        assert!(String::from_utf8_lossy(&p.git(&["show-ref"]))
            .lines()
            .any(|r| r == reference));
    }
    fs::write(task.workspace.join("untracked.txt"), "after\n").unwrap();
    finish(&mut p, &a);
    assert!(!p.store.attempt_snapshots(task.id, a.id).unwrap().running);
    let diff = p.store.attempt_diff(task.id, a.id).unwrap();
    assert_eq!(diff.files.len(), 1);
    assert_eq!(diff.files[0].display_path, "untracked.txt");
    assert!(diff.files[0].patch.as_ref().unwrap().contains("+after"));
    assert_eq!(git(&p, &task, &["rev-parse", "HEAD"]), head);
    assert_eq!(
        fs::read(p.worktree(task.id).git_directory.join("index")).unwrap(),
        index
    );
    assert_eq!(fs::read(p.source.join(".git/index")).unwrap(), source_index);
}

#[test]
fn a_finished_role_command_imports_its_commits() {
    let mut p = Project::new();
    let task = p.create();
    let a = start(&mut p, &task, true);
    let mut run = crate::AgentToolRun {
        started_ms: None,
        ended_ms: None,
        display: None,
        id: 0,
        attempt_id: a.id,
        turn_id: "turn".into(),
        item_id: "commit".into(),
        status: crate::AgentToolStatus::Running,
        tool: crate::AgentTool::Command {
            command: "git commit".into(),
            directory: ".".into(),
            exit_code: None,
            output: None,
            output_truncated: false,
        },
    };
    run = p.store.record_agent_tool(run).unwrap();
    let tip = super::objects::role_commit(&p, &task, "committed");
    assert!(!p.try_git(&["cat-file", "-e", &tip]).status.success());
    run.status = crate::AgentToolStatus::Completed;
    p.store.record_agent_tool(run).unwrap();
    p.git(&["cat-file", "-e", &tip]);
    finish(&mut p, &a);
}

#[test]
fn the_end_snapshot_follows_a_role_commit_from_the_task_store() {
    let mut p = Project::new();
    let task = p.create();
    let a = start(&mut p, &task, true);
    let tip = super::objects::role_commit(&p, &task, "committed");
    fs::write(task.workspace.join("after.txt"), "after\n").unwrap();
    finish(&mut p, &a);
    let end = p
        .store
        .attempt_snapshots(task.id, a.id)
        .unwrap()
        .end
        .unwrap();
    assert_eq!(
        String::from_utf8(p.git(&["rev-parse", &format!("{}^", commit(&end))])).unwrap(),
        format!("{tip}\n")
    );
    p.git(&["fsck", "--no-dangling"]);
    let diff = p.store.attempt_diff(task.id, a.id).unwrap();
    let mut paths: Vec<_> = diff.files.iter().map(|f| f.display_path.clone()).collect();
    paths.sort();
    assert_eq!(paths, ["after.txt", "committed.txt", "tracked.txt"]);
}

#[test]
fn edits_between_calls_do_not_enter_the_next_calls_diff() {
    let mut p = Project::new();
    let task = p.create();
    let a = start(&mut p, &task, true);
    fs::write(task.workspace.join("first"), "first call\n").unwrap();
    finish(&mut p, &a);
    fs::write(task.workspace.join("tracked.txt"), "user edit\n").unwrap();
    fs::write(task.workspace.join("user.txt"), "between calls\n").unwrap();
    p.store
        .reconcile_workspace(task.id, Progress::default())
        .unwrap();
    let b = start(&mut p, &task, true);
    fs::write(task.workspace.join("second"), "second call\n").unwrap();
    finish(&mut p, &b);
    let diff = p.store.attempt_diff(task.id, b.id).unwrap();
    assert_eq!(diff.files.len(), 1);
    assert_eq!(diff.files[0].display_path, "second");
    assert_eq!(
        p.store.attempt_diff(task.id, a.id).unwrap().files[0].display_path,
        "first"
    );
}

#[test]
fn each_line_names_the_call_that_wrote_it() {
    let mut p = Project::new();
    let task = p.create();
    let notes = task.workspace.join("notes.txt");
    let a = start(&mut p, &task, true);
    fs::write(&notes, "one\ntwo\n").unwrap();
    finish(&mut p, &a);
    // A line written between calls has no call.
    fs::write(&notes, "one\ntwo\nmine\n").unwrap();
    p.store
        .reconcile_workspace(task.id, Progress::default())
        .unwrap();
    let b = start(&mut p, &task, true);
    fs::write(&notes, "one\nTWO\nmine\nthree\n").unwrap();
    finish(&mut p, &b);
    fs::write(&notes, "zero\none\nTWO\nmine\nthree\n").unwrap();
    assert_eq!(
        p.store.line_owners(task.id, "notes.txt").unwrap(),
        [None, Some(a.id), Some(b.id), None, Some(b.id)]
    );
    assert!(p.store.line_owners(task.id, "../notes.txt").is_err());
}

#[test]
fn restore_and_undo_preserve_exact_trees_and_do_not_move_head() {
    let mut p = Project::new();
    let task = p.create();
    fs::write(task.workspace.join(".gitignore"), "ignored\n").unwrap();
    fs::write(task.workspace.join("ignored"), "keep\n").unwrap();
    fs::write(task.workspace.join("untracked"), "before\n").unwrap();
    p.store
        .reconcile_workspace(task.id, Progress::default())
        .unwrap();
    let a = start(&mut p, &task, true);
    fs::remove_file(task.workspace.join("untracked")).unwrap();
    fs::remove_file(task.workspace.join("tracked.txt")).unwrap();
    fs::create_dir(task.workspace.join("tracked.txt")).unwrap();
    fs::write(task.workspace.join("tracked.txt/child"), b"\0\x01\x02").unwrap();
    fs::write(task.workspace.join("executable"), "echo ok\n").unwrap();
    fs::set_permissions(
        task.workspace.join("executable"),
        fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    std::os::unix::fs::symlink("executable", task.workspace.join("link")).unwrap();
    git(&p, &task, &["add", "."]);
    git(&p, &task, &["commit", "-m", "call commit"]);
    fs::write(task.workspace.join("later"), "not committed\n").unwrap();
    finish(&mut p, &a);
    fs::write(
        task.workspace.join("user-after-call"),
        "user edit after the end snapshot\n",
    )
    .unwrap();
    let head = git(&p, &task, &["rev-parse", "HEAD"]);
    let expected = checkpoint(&p, &task);
    let restored = p.store.restore_attempt(task.id, a.id, expected).unwrap();
    assert_eq!(git(&p, &task, &["write-tree"]), tree_id(&p, &task, "HEAD"));
    assert!(String::from_utf8_lossy(&git(
        &p,
        &task,
        &["ls-files", "--others", "--exclude-standard"]
    ))
    .lines()
    .any(|p| p == "untracked"));
    assert_eq!(
        fs::read(task.workspace.join("tracked.txt")).unwrap(),
        b"base\n"
    );
    assert_eq!(
        fs::read(task.workspace.join("untracked")).unwrap(),
        b"before\n"
    );
    assert!(!task.workspace.join("later").exists());
    assert!(!task.workspace.join("user-after-call").exists());
    assert_eq!(fs::read(task.workspace.join("ignored")).unwrap(), b"keep\n");
    assert_eq!(git(&p, &task, &["rev-parse", "HEAD"]), head);
    let undone = p
        .store
        .undo_workspace_restore(task.id, restored.id, restored.id)
        .unwrap();
    assert_eq!(git(&p, &task, &["write-tree"]), tree_id(&p, &task, "HEAD"));
    assert!(String::from_utf8_lossy(&git(
        &p,
        &task,
        &["ls-files", "--others", "--exclude-standard"]
    ))
    .lines()
    .any(|p| p == "user-after-call"));
    assert_eq!(
        fs::read(task.workspace.join("user-after-call")).unwrap(),
        b"user edit after the end snapshot\n"
    );
    assert_eq!(
        fs::read_link(task.workspace.join("link")).unwrap(),
        PathBuf::from("executable")
    );
    assert_eq!(
        fs::read(task.workspace.join("tracked.txt/child")).unwrap(),
        b"\0\x01\x02"
    );
    assert_eq!(git(&p, &task, &["rev-parse", "HEAD"]), head);
    assert_eq!(
        undone.workspace_revision,
        crate::store::task_workspace_revision(&p.store.db, &task.workspace).unwrap()
    );
    let next = start(&mut p, &task, true);
    finish(&mut p, &next);
    let after = p
        .store
        .attempt_snapshots(task.id, next.id)
        .unwrap()
        .start
        .unwrap();
    assert_eq!(
        tree_id(&p, &task, commit(&after)),
        tree_id(&p, &task, commit(&restored))
    );
}

#[test]
fn a_tracked_folder_replaced_by_a_link_reads_as_deleted_files_and_a_new_link() {
    let mut p = Project::new();
    for folder in ["docs", "other"] {
        fs::create_dir(p.source.join(folder)).unwrap();
        fs::write(p.source.join(folder).join("page.md"), folder).unwrap();
    }
    p.git(&["add", "."]);
    p.git(&["commit", "--quiet", "-m", "folders"]);
    let task = p.create();
    let call = start(&mut p, &task, true);
    let before = crate::store::task_workspace_revision(&p.store.db, &task.workspace).unwrap();
    fs::remove_dir_all(task.workspace.join("docs")).unwrap();
    std::os::unix::fs::symlink("other", task.workspace.join("docs")).unwrap();
    // The fingerprint, the task diff and the end snapshot all still work.
    let after = crate::store::task_workspace_revision(&p.store.db, &task.workspace).unwrap();
    assert_ne!(after, before);
    finish(&mut p, &call);
    let changed = |files: &[FileChange]| -> Vec<(String, FileChangeStatus)> {
        files
            .iter()
            .map(|f| (f.display_path.clone(), f.status))
            .collect()
    };
    let expected = [
        ("docs".to_owned(), FileChangeStatus::Added),
        ("docs/page.md".to_owned(), FileChangeStatus::Deleted),
    ];
    assert_eq!(changed(&p.store.git_diff(task.id).unwrap().files), expected);
    assert_eq!(
        changed(&p.store.attempt_diff(task.id, call.id).unwrap().files),
        expected
    );
    // The linked folder's own file is never read as the replaced one.
    assert_eq!(
        fs::read_to_string(task.workspace.join("other/page.md")).unwrap(),
        "other"
    );
    // Rewinding removes the link and brings the folder back.
    let latest = checkpoint(&p, &task);
    p.store.restore_attempt(task.id, call.id, latest).unwrap();
    assert!(task
        .workspace
        .join("docs")
        .symlink_metadata()
        .unwrap()
        .is_dir());
    assert_eq!(
        fs::read_to_string(task.workspace.join("docs/page.md")).unwrap(),
        "docs"
    );
    assert_eq!(
        crate::store::task_workspace_revision(&p.store.db, &task.workspace).unwrap(),
        before
    );
}

#[test]
fn files_the_users_own_git_ignores_stay_out_of_changes_snapshots_and_rewind() {
    let Some(home) = fixture_home(
        "git_workspace::tests::snapshots::files_the_users_own_git_ignores_stay_out_of_changes_snapshots_and_rewind",
    ) else {
        return;
    };
    fs::write(
        home.join(".gitconfig"),
        "[core]\n excludesFile = ~/.gitignore_global\n",
    )
    .unwrap();
    fs::write(home.join(".gitignore_global"), ".DS_Store\n.idea/\n").unwrap();
    let mut p = Project::new();
    let task = p.create();
    let clean = crate::store::task_workspace_revision(&p.store.db, &task.workspace).unwrap();
    let call = start(&mut p, &task, true);
    fs::write(task.workspace.join(".DS_Store"), "finder").unwrap();
    fs::create_dir(task.workspace.join(".idea")).unwrap();
    fs::write(task.workspace.join(".idea/workspace.xml"), "editor").unwrap();
    fs::write(task.workspace.join("tracked.txt"), "role edit\n").unwrap();
    finish(&mut p, &call);
    let paths = |files: &[FileChange]| -> Vec<String> {
        files.iter().map(|f| f.display_path.clone()).collect()
    };
    assert_eq!(
        paths(&p.store.git_diff(task.id).unwrap().files),
        ["tracked.txt"]
    );
    assert_eq!(
        paths(&p.store.attempt_diff(task.id, call.id).unwrap().files),
        ["tracked.txt"]
    );
    let latest = checkpoint(&p, &task);
    p.store.restore_attempt(task.id, call.id, latest).unwrap();
    assert_eq!(
        fs::read_to_string(task.workspace.join(".DS_Store")).unwrap(),
        "finder"
    );
    assert!(task.workspace.join(".idea/workspace.xml").exists());
    // The `@` file list leaves them out too. The fingerprint keeps its
    // broader scope, so it still sees them.
    assert_ne!(
        crate::store::task_workspace_revision(&p.store.db, &task.workspace).unwrap(),
        clean
    );
    let listed = crate::WorkspaceFiles::read(&task.workspace)
        .unwrap()
        .entries;
    assert_eq!(
        listed.iter().map(|e| e.path.as_str()).collect::<Vec<_>>(),
        ["tracked.txt"]
    );
}

#[test]
fn a_calls_changes_follow_the_projects_attributes_like_the_task_diff() {
    let mut p = Project::new();
    fs::write(p.source.join(".gitattributes"), "*.dat -diff\n").unwrap();
    fs::write(p.source.join("table.dat"), "one\n").unwrap();
    p.git(&["add", "."]);
    p.git(&["commit", "--quiet", "-m", "attributes"]);
    let task = p.create();
    let call = start(&mut p, &task, true);
    fs::write(task.workspace.join("table.dat"), "two\n").unwrap();
    finish(&mut p, &call);
    // The project marks the file as not for diffing, so neither view shows
    // its text. The retired task's diff reads the branch the same way.
    let shown = |files: &[FileChange]| -> Vec<(String, Option<u64>, bool)> {
        files
            .iter()
            .map(|f| (f.display_path.clone(), f.additions, f.patch.is_some()))
            .collect()
    };
    let expected = [("table.dat".to_owned(), None, false)];
    assert_eq!(shown(&p.store.git_diff(task.id).unwrap().files), expected);
    assert_eq!(
        shown(&p.store.attempt_diff(task.id, call.id).unwrap().files),
        expected
    );
    let list = p
        .store
        .attempt_file_list(task.id, call.id)
        .unwrap()
        .unwrap();
    assert_eq!(shown(&list.files), expected);
    git(&p, &task, &["commit", "-qam", "task change"]);
    assert!(p.store.retire_git_workspace(task.id).unwrap());
    assert_eq!(shown(&p.store.git_diff(task.id).unwrap().files), expected);
}

#[test]
fn rewind_keeps_the_permissions_of_the_files_it_rewrites() {
    let mut p = Project::new();
    let task = p.create();
    let mode = |name: &str| {
        fs::metadata(task.workspace.join(name))
            .unwrap()
            .permissions()
            .mode()
            & 0o777
    };
    let set = |name: &str, mode: u32| {
        fs::set_permissions(task.workspace.join(name), fs::Permissions::from_mode(mode)).unwrap();
    };
    fs::write(task.workspace.join("private.txt"), "before\n").unwrap();
    fs::write(task.workspace.join("tool.sh"), "before\n").unwrap();
    set("private.txt", 0o600);
    set("tool.sh", 0o700);
    p.store
        .reconcile_workspace(task.id, Progress::default())
        .unwrap();
    let call = start(&mut p, &task, true);
    for name in ["private.txt", "tool.sh", "tracked.txt"] {
        fs::write(task.workspace.join(name), "role edit\n").unwrap();
    }
    finish(&mut p, &call);
    let latest = checkpoint(&p, &task);
    p.store.restore_attempt(task.id, call.id, latest).unwrap();
    assert_eq!(
        fs::read_to_string(task.workspace.join("private.txt")).unwrap(),
        "before\n"
    );
    assert_eq!(mode("private.txt"), 0o600);
    assert_eq!(mode("tool.sh"), 0o700);
    assert_eq!(mode("tracked.txt"), 0o644);
}

#[test]
fn running_restore_and_undo_are_rejected_without_touching_files() {
    let mut p = Project::new();
    let task = p.create();
    let a = start(&mut p, &task, true);
    fs::write(task.workspace.join("tracked.txt"), "call\n").unwrap();
    let expected = checkpoint(&p, &task);
    assert!(p.store.restore_attempt(task.id, a.id, expected).is_err());
    assert_eq!(
        fs::read(task.workspace.join("tracked.txt")).unwrap(),
        b"call\n"
    );
    finish(&mut p, &a);
    let expected = checkpoint(&p, &task);
    let restored = p.store.restore_attempt(task.id, a.id, expected).unwrap();
    let b = start(&mut p, &task, true);
    let expected = checkpoint(&p, &task);
    assert!(p
        .store
        .undo_workspace_restore(task.id, restored.id, expected)
        .is_err());
    finish(&mut p, &b);
}

#[test]
fn ignored_obstructions_are_never_overwritten_or_removed() {
    let mut p = Project::new();
    let task = p.create();
    fs::write(task.workspace.join("future-secret"), "snapshot\n").unwrap();
    p.store
        .reconcile_workspace(task.id, Progress::default())
        .unwrap();
    let a = start(&mut p, &task, true);
    fs::write(task.workspace.join(".gitignore"), "future-secret\n").unwrap();
    fs::write(task.workspace.join("future-secret"), "private\n").unwrap();
    fs::write(task.workspace.join("tracked.txt"), "keep after rejection\n").unwrap();
    finish(&mut p, &a);
    let index = fs::read(p.worktree(task.id).git_directory.join("index")).unwrap();
    let expected = checkpoint(&p, &task);
    assert!(p.store.restore_attempt(task.id, a.id, expected).is_err());
    assert_eq!(
        fs::read(task.workspace.join("future-secret")).unwrap(),
        b"private\n"
    );
    assert_eq!(
        fs::read(task.workspace.join("tracked.txt")).unwrap(),
        b"keep after rejection\n"
    );
    assert_eq!(
        fs::read(p.worktree(task.id).git_directory.join("index")).unwrap(),
        index
    );
    let backup = p
        .store
        .attempt_snapshots(task.id, a.id)
        .unwrap()
        .latest_restore
        .unwrap();
    assert!(
        !backup
            .workspace_snapshot
            .as_ref()
            .unwrap()
            .restore
            .as_ref()
            .unwrap()
            .applied
    );
    p.store
        .undo_workspace_restore(task.id, backup.id, backup.id)
        .unwrap();
    assert_eq!(
        fs::read(task.workspace.join("future-secret")).unwrap(),
        b"private\n"
    );
}

#[test]
fn failed_start_is_recorded_once_and_does_not_block_execution() {
    let mut p = Project::new();
    let task = p.create();
    let lock = foreign_lock(&p.store);
    let a = start(&mut p, &task, true);
    let before = p
        .store
        .attempt_snapshots(task.id, a.id)
        .unwrap()
        .start
        .unwrap();
    assert!(before.workspace_snapshot.as_ref().unwrap().commit.is_none());
    assert!(before.workspace_snapshot.as_ref().unwrap().error.is_some());
    drop(lock);
    assert!(super::super::capture_attempt_snapshot(
        &p.store.db,
        &p.store.path,
        &a,
        SnapshotPhase::Start,
    )
    .unwrap()
    .is_none());
    let after = p
        .store
        .attempt_snapshots(task.id, a.id)
        .unwrap()
        .start
        .unwrap();
    assert_eq!(
        serde_json::to_value(before).unwrap(),
        serde_json::to_value(after).unwrap()
    );
    finish(&mut p, &a);
    assert!(p
        .store
        .attempt_snapshots(task.id, a.id)
        .unwrap()
        .end
        .unwrap()
        .workspace_snapshot
        .unwrap()
        .commit
        .is_some());
    assert!(p.store.attempt_diff(task.id, a.id).is_err());
}

#[test]
fn read_only_unmanaged_and_recovered_calls_do_not_gain_snapshots() {
    let mut p = Project::new();
    let task = p.create();
    let a = start(&mut p, &task, false);
    finish(&mut p, &a);
    let read_only = p.store.attempt_snapshots(task.id, a.id).unwrap();
    assert!(read_only.start.is_none() && read_only.end.is_none());
    let unmanaged = p.store.create_task("Current folder", &p.source).unwrap();
    let a = start(&mut p, &unmanaged, true);
    finish(&mut p, &a);
    let no_worktree = p.store.attempt_snapshots(unmanaged.id, a.id).unwrap();
    assert!(no_worktree.start.is_none() && no_worktree.end.is_none());
    let a = start(&mut p, &task, true);
    fs::write(task.workspace.join("interrupted"), "partial\n").unwrap();
    p.reopen();
    p.store.reconcile_stop(a.id, evidence()).unwrap();
    let interrupted = p.store.attempt_snapshots(task.id, a.id).unwrap();
    assert!(!interrupted.running);
    assert!(interrupted.start.is_some() && interrupted.end.is_none());
    assert!(p.store.attempt_diff(task.id, a.id).is_err());
}

#[test]
fn old_checkpoint_json_opens_without_schema_change() {
    let mut p = Project::new();
    let task = p.create();
    p.store
        .db
        .execute(
            "UPDATE checkpoints SET data=json_remove(data,'$.workspace_snapshot')",
            [],
        )
        .unwrap();
    p.reopen();
    let checkpoint = p.store.handoff(task.id).unwrap().checkpoint.unwrap();
    assert!(checkpoint.workspace_snapshot.is_none());
    let version: i64 = p
        .store
        .db
        .pragma_query_value(None, "user_version", |r| r.get(0))
        .unwrap();
    assert_eq!(version, crate::store::SCHEMA_VERSION);
}

#[test]
fn archive_and_trash_keep_refs_delete_and_empty_trash_remove_only_their_tasks() {
    let mut p = Project::new();
    let first = p.create();
    let second = p.create();
    for task in [&first, &second] {
        let a = start(&mut p, task, true);
        finish(&mut p, &a);
    }
    let before = refs(&p);
    // A call that changes nothing ends on its start snapshot's ref.
    assert_eq!(
        before
            .split(|c| *c == b'\n')
            .filter(|s| !s.is_empty())
            .count(),
        2
    );
    p.store.set_task_archived(first.id, true).unwrap();
    assert_eq!(refs(&p), before);
    p.store.trash_task(first.id).unwrap();
    assert_eq!(refs(&p), before);
    p.store.expire_trashed(Some(first.id)).unwrap();
    assert!(p.store.purge_expired_tasks().unwrap().is_empty());
    let remaining = String::from_utf8(refs(&p)).unwrap();
    assert_eq!(remaining.lines().count(), 1);
    assert!(remaining
        .lines()
        .all(|r| r.split('/').nth(3) == Some(&second.id.to_string())));
    p.store.trash_task(second.id).unwrap();
    assert_eq!(String::from_utf8(refs(&p)).unwrap(), remaining);
    p.store.expire_trashed(None).unwrap();
    assert!(p.store.purge_expired_tasks().unwrap().is_empty());
    assert!(refs(&p).is_empty());
}

#[test]
fn an_interrupted_restore_keeps_its_backup_and_excludes_admission_until_undo() {
    let mut p = Project::new();
    let task = p.create();
    let a = start(&mut p, &task, true);
    fs::write(task.workspace.join("tracked.txt"), "before restore\n").unwrap();
    finish(&mut p, &a);
    let expected = checkpoint(&p, &task);
    let restored = p.store.restore_attempt(task.id, a.id, expected).unwrap();
    // Crash after checkout, before its resulting fingerprint and lease release.
    // The backup was already durable; even a matching fingerprint cannot admit.
    p.store.db.execute("UPDATE checkpoints SET data=json_set(data,'$.workspace_snapshot.restore.pending',json('true'),'$.workspace_snapshot.restore.applied',json('false')) WHERE id=?1", [restored.id]).unwrap();
    p.reopen();
    let footer = p.store.workspace_restore_status(task.id).unwrap().unwrap();
    assert!(!footer.execution_started);
    assert!(
        footer
            .checkpoint
            .workspace_snapshot
            .as_ref()
            .unwrap()
            .restore
            .as_ref()
            .unwrap()
            .pending
    );
    assert!(try_start(&mut p, &task, true).is_err());
    assert!(try_start(&mut p, &task, false).is_err());
    assert!(p
        .store
        .reconcile_workspace(task.id, Progress::default())
        .is_err());
    assert!(p.store.trash_task(task.id).is_err());
    let state = p.store.attempt_snapshots(task.id, a.id).unwrap();
    assert!(
        state
            .latest_restore
            .as_ref()
            .unwrap()
            .workspace_snapshot
            .as_ref()
            .unwrap()
            .restore
            .as_ref()
            .unwrap()
            .pending
    );
    p.store
        .undo_workspace_restore(task.id, restored.id, restored.id)
        .unwrap();
    assert_eq!(
        fs::read(task.workspace.join("tracked.txt")).unwrap(),
        b"before restore\n"
    );
    let next = start(&mut p, &task, true);
    finish(&mut p, &next);
}

#[test]
fn restore_and_undo_leave_unchanged_files_and_untracked_status_intact() {
    use std::os::unix::fs::MetadataExt;
    use std::time::SystemTime;

    let mut p = Project::new();
    fs::write(p.source.join("stable"), "unchanged tracked file\n").unwrap();
    fs::write(p.source.join("mode-only"), "unchanged bytes\n").unwrap();
    std::os::unix::fs::symlink("stable", p.source.join("stable-link")).unwrap();
    p.git(&["add", "stable", "mode-only", "stable-link"]);
    p.git(&["commit", "-m", "stable file"]);
    let task = p.create();
    fs::write(
        task.workspace.join("untracked-stable"),
        "unchanged untracked file\n",
    )
    .unwrap();
    fs::write(task.workspace.join("-odd\nname"), "before\n").unwrap();
    let stable = ["stable", "untracked-stable", "stable-link"];
    for name in stable {
        fs::File::options()
            .write(true)
            .open(task.workspace.join(name))
            .unwrap()
            .set_times(
                fs::FileTimes::new()
                    .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000)),
            )
            .unwrap();
    }
    let identity = |name: &str| {
        let meta = fs::symlink_metadata(task.workspace.join(name)).unwrap();
        (meta.ino(), meta.modified().unwrap())
    };
    let before = stable.map(identity);
    p.store
        .reconcile_workspace(task.id, Progress::default())
        .unwrap();
    let a = start(&mut p, &task, true);
    fs::set_permissions(
        task.workspace.join("mode-only"),
        fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    fs::write(task.workspace.join("tracked.txt"), "changed\n").unwrap();
    fs::write(task.workspace.join("-odd\nname"), "after\n").unwrap();
    finish(&mut p, &a);
    // Also clear a user's staged entry without rewriting the unchanged file.
    git(&p, &task, &["add", "untracked-stable"]);
    let expected = checkpoint(&p, &task);
    let restored = p.store.restore_attempt(task.id, a.id, expected).unwrap();
    assert_eq!(stable.map(identity), before);
    assert_eq!(
        fs::metadata(task.workspace.join("mode-only"))
            .unwrap()
            .mode()
            & 0o111,
        0
    );
    assert_eq!(
        fs::read(task.workspace.join("tracked.txt")).unwrap(),
        b"base\n"
    );
    assert_eq!(
        fs::read(task.workspace.join("-odd\nname")).unwrap(),
        b"before\n"
    );
    assert_eq!(git(&p, &task, &["write-tree"]), tree_id(&p, &task, "HEAD"));
    let untracked = git(
        &p,
        &task,
        &["ls-files", "--others", "--exclude-standard", "-z"],
    );
    for path in ["untracked-stable", "-odd\nname"] {
        assert!(untracked.split(|b| *b == 0).any(|p| p == path.as_bytes()));
    }
    let undone = p
        .store
        .undo_workspace_restore(task.id, restored.id, restored.id)
        .unwrap();
    assert_eq!(stable.map(identity), before);
    assert_eq!(
        fs::metadata(task.workspace.join("mode-only"))
            .unwrap()
            .mode()
            & 0o111,
        0o111
    );
    assert_eq!(
        fs::read(task.workspace.join("-odd\nname")).unwrap(),
        b"after\n"
    );
    assert_eq!(git(&p, &task, &["write-tree"]), tree_id(&p, &task, "HEAD"));
    assert_eq!(
        git(
            &p,
            &task,
            &["ls-files", "--others", "--exclude-standard", "-z"]
        ),
        untracked
    );
    // An already matching tree performs no worktree writes either.
    let restored = p.store.restore_attempt(task.id, a.id, undone.id).unwrap();
    let same = fs::symlink_metadata(task.workspace.join("tracked.txt")).unwrap();
    p.store.restore_attempt(task.id, a.id, restored.id).unwrap();
    let after = fs::symlink_metadata(task.workspace.join("tracked.txt")).unwrap();
    assert_eq!(
        (same.ino(), same.modified().unwrap()),
        (after.ino(), after.modified().unwrap())
    );
}

#[test]
fn start_and_end_capture_allow_other_connections_to_write_while_retaining_the_lease() {
    use std::cell::Cell;
    use std::rc::Rc;

    let mut p = Project::new();
    let task = p.create();
    let other = p.create();
    let other_attempt = start(&mut p, &other, false);
    let (during_start, started) = {
        let mut writer = Store::open(&p.store.path).unwrap();
        writer.db.busy_timeout(Duration::ZERO).unwrap();
        let workspace = task.workspace.clone();
        let other_id = other_attempt.id;
        let ran = Rc::new(Cell::new(false));
        let completed = ran.clone();
        let hook = CaptureHook::install(move || {
            // The real capture has already run Git and still holds its Git lock.
            // A zero timeout makes this fail immediately if it owns SQLite's writer.
            writer.request_stop(other_id, Outcome::Cancelled).unwrap();
            assert!(crate::store::workspace_free(&writer.db, &workspace).is_err());
            completed.set(true);
        });
        (hook, ran)
    };
    let a = start(&mut p, &task, true);
    assert!(started.get());
    drop(during_start);
    assert!(p
        .store
        .attempt_snapshots(task.id, a.id)
        .unwrap()
        .start
        .unwrap()
        .workspace_snapshot
        .unwrap()
        .commit
        .is_some());
    // No provider is launched by this fixture; admission returns only after capture.
    assert_eq!(
        p.store
            .db
            .query_row(
                "SELECT count(*) FROM processes WHERE attempt_id=?1",
                [a.id],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
        0
    );
    let mut writer = Store::open(&p.store.path).unwrap();
    writer.db.busy_timeout(Duration::ZERO).unwrap();
    let workspace = task.workspace.clone();
    let ended = Rc::new(Cell::new(false));
    let completed = ended.clone();
    let _during_end = CaptureHook::install(move || {
        writer
            .request_stop(other_attempt.id, Outcome::Cancelled)
            .unwrap();
        writer.request_stop(a.id, Outcome::Cancelled).unwrap();
        assert!(crate::store::workspace_free(&writer.db, &workspace).is_err());
        completed.set(true);
    });
    finish(&mut p, &a);
    assert!(ended.get());
    assert_eq!(
        p.store.attempt(a.id).unwrap().outcome,
        Some(Outcome::Cancelled)
    );
    assert!(p
        .store
        .attempt_snapshots(task.id, a.id)
        .unwrap()
        .end
        .unwrap()
        .workspace_snapshot
        .unwrap()
        .commit
        .is_some());
    assert!(crate::store::workspace_free(&p.store.db, &task.workspace).is_ok());
}

#[test]
fn capture_cannot_save_after_losing_its_execution_lease() {
    for end in [false, true] {
        let mut p = Project::new();
        let task = p.create();
        let a = end.then(|| start(&mut p, &task, true));
        let writer = Store::open(&p.store.path).unwrap();
        writer.db.busy_timeout(Duration::ZERO).unwrap();
        let _hook = CaptureHook::install(move || {
            writer
                .db
                .execute_batch(&format!(
                    "DELETE FROM lease_holders WHERE task_id={0}; DELETE FROM leases WHERE task_id={0};",
                    task.id
                ))
                .unwrap();
        });
        if let Some(a) = a {
            assert!(p
                .store
                .finish_attempt(a.id, Outcome::Succeeded, evidence())
                .is_err());
            assert!(p
                .store
                .attempt_snapshots(task.id, a.id)
                .unwrap()
                .end
                .is_none());
            assert!(p.store.attempt(a.id).unwrap().ended_ms.is_none());
        } else {
            assert!(try_start(&mut p, &task, true).is_err());
            let a = &p.store.report(task.id).unwrap().attempts[0].attempt;
            assert!(p
                .store
                .attempt_snapshots(task.id, a.id)
                .unwrap()
                .start
                .is_none());
        }
    }
}

#[test]
fn restore_backup_capture_allows_database_writes_and_reserves_the_workspace() {
    use std::cell::Cell;
    use std::rc::Rc;

    let mut p = Project::new();
    let task = p.create();
    let a = start(&mut p, &task, true);
    fs::write(task.workspace.join("tracked.txt"), "after\n").unwrap();
    finish(&mut p, &a);
    let expected = checkpoint(&p, &task);
    let writer = Store::open(&p.store.path).unwrap();
    writer.db.busy_timeout(Duration::ZERO).unwrap();
    let workspace = task.workspace.clone();
    let ran = Rc::new(Cell::new(false));
    let completed = ran.clone();
    let _hook = CaptureHook::install(move || {
        // A separate writer commits while the backup's Git capture is in progress.
        writer
            .rename_task(task.id, "Renamed during backup")
            .unwrap();
        assert!(crate::store::workspace_free(&writer.db, &workspace).is_err());
        completed.set(true);
    });
    let restored = p.store.restore_attempt(task.id, a.id, expected).unwrap();
    assert!(ran.get());
    assert_eq!(
        fs::read(task.workspace.join("tracked.txt")).unwrap(),
        b"base\n"
    );
    assert_eq!(
        git(
            &p,
            &task,
            &["show", &format!("{}:tracked.txt", commit(&restored))]
        ),
        b"after\n"
    );
}

#[test]
fn restore_interrupted_before_backup_can_retry_without_touching_files() {
    let mut p = Project::new();
    let task = p.create();
    let a = start(&mut p, &task, true);
    fs::write(task.workspace.join("tracked.txt"), "after\n").unwrap();
    finish(&mut p, &a);
    let expected = checkpoint(&p, &task);
    let restored = p.store.restore_attempt(task.id, a.id, expected).unwrap();
    // Simulate the durable reservation before any backup or checkout was saved.
    fs::write(task.workspace.join("tracked.txt"), "after\n").unwrap();
    p.store.db.execute("UPDATE checkpoints SET data=json_set(data,'$.workspace_snapshot.commit',NULL,'$.workspace_snapshot.restore.pending',json('true'),'$.workspace_snapshot.restore.applied',json('false')) WHERE id=?1", [restored.id]).unwrap();
    p.reopen();
    let footer = p.store.workspace_restore_status(task.id).unwrap().unwrap();
    assert!(!footer.execution_started);
    assert!(
        footer
            .checkpoint
            .workspace_snapshot
            .as_ref()
            .unwrap()
            .restore
            .as_ref()
            .unwrap()
            .pending
    );
    assert!(try_start(&mut p, &task, true).is_err());
    assert!(p.store.trash_task(task.id).is_err());
    assert!(p
        .store
        .undo_workspace_restore(task.id, restored.id, restored.id)
        .is_err());
    let retried = p.store.restore_attempt(task.id, a.id, restored.id).unwrap();
    assert_eq!(
        fs::read(task.workspace.join("tracked.txt")).unwrap(),
        b"base\n"
    );
    p.store
        .undo_workspace_restore(task.id, retried.id, retried.id)
        .unwrap();
    assert_eq!(
        fs::read(task.workspace.join("tracked.txt")).unwrap(),
        b"after\n"
    );
}

#[test]
fn restore_footer_counts_saved_role_calls_and_expires_undo_on_admission() {
    let mut p = Project::new();
    let task = p.create();
    let original = start(&mut p, &task, true);
    finish(&mut p, &original);
    // Only the later writer counts; a read-only role and Lead turn do not.
    for writes in [true, false, false] {
        let call = start(&mut p, &task, writes);
        finish(&mut p, &call);
        if call.id <= original.id + 2 {
            p.store
                .db
                .execute(
                    "UPDATE attempts SET data=json_set(data,'$.parent_attempt',?2) WHERE id=?1",
                    rusqlite::params![call.id, original.id],
                )
                .unwrap();
        }
    }
    let expected = checkpoint(&p, &task);
    let restored = p
        .store
        .restore_attempt(task.id, original.id, expected)
        .unwrap();
    let status = p.store.workspace_restore_status(task.id).unwrap().unwrap();
    assert_eq!(status.later_calls, 1);
    assert_eq!(status.role, "Coding");
    assert_eq!(status.checkpoint_id, restored.id);
    assert!(!status.execution_started);
    p.reopen();
    assert!(
        !p.store
            .workspace_restore_status(task.id)
            .unwrap()
            .unwrap()
            .execution_started
    );
    let next = start(&mut p, &task, false);
    // Timestamp ordering must not be needed, even within the same millisecond.
    p.store
        .db
        .execute(
            "UPDATE attempts SET data=json_set(data,'$.started_ms',0) WHERE id=?1",
            [next.id],
        )
        .unwrap();
    assert!(
        p.store
            .workspace_restore_status(task.id)
            .unwrap()
            .unwrap()
            .execution_started
    );
    finish(&mut p, &next);
    p.reopen();
    let status = p.store.workspace_restore_status(task.id).unwrap().unwrap();
    assert!(status.execution_started);
    assert_eq!(status.later_calls, 1);
}

#[test]
fn terminal_overlap_is_reported_after_admission_and_restore_waits_for_session_cleanup() -> Result<()>
{
    let mut p = Project::new();
    let task = p.create();
    let attempt = start(&mut p, &task, true);
    assert!(
        !p.store
            .attempt_snapshots(task.id, attempt.id)?
            .terminal_overlap
    );
    let mut terminal = crate::terminal::Terminal::spawn_shell(
        &mut p.store,
        task.id,
        80,
        24,
        Path::new("/bin/zsh"),
        &["-f", "-i"],
    )?;
    fs::write(task.workspace.join("tracked.txt"), "shared edits\n")?;
    finish(&mut p, &attempt);
    assert!(
        p.store
            .attempt_snapshots(task.id, attempt.id)?
            .terminal_overlap
    );
    assert!(p.store.attempt_diff(task.id, attempt.id)?.terminal_overlap);
    let current = checkpoint(&p, &task);
    assert!(p
        .store
        .restore_attempt(task.id, attempt.id, current)
        .is_err());
    // A direct controller has no runtime-owned cleanup callback. Reject the
    // live terminal before reserving a durable restore checkpoint.
    let flow = serde_json::json!({
        "task_id": task.id, "revision": 1, "team": {"id":1,"revision":1},
        "checkpoint": null, "action": {"kind":"ask","question":"Ready"},
        "source": {"role":"orchestrator", "model": {"provider":"fixture","account":"local","product":"fixture","model":"fixture"}, "effort":"low", "purpose":"work", "instructions":"Inspect", "reason":"Fixture"},
        "active":null, "feedback":"", "verification":null
    });
    p.store.db.execute(
        "INSERT INTO orchestrations(task_id,revision,data) VALUES(?1,1,?2)",
        rusqlite::params![task.id, flow.to_string()],
    )?;
    let mut runtime = crate::interactive::TaskRuntime::try_new(
        &p.store.path,
        crate::interactive::RuntimeConfig {
            clients: Vec::new(),
            catalog: Vec::new(),
            policy: Policy {
                revision: "fixture".into(),
                models: Vec::new(),
            },
        },
    )?;
    let mut controller = runtime.open_task(task.id)?;
    let control = controller.snapshot()?;
    assert!(controller
        .apply(crate::interactive::Action::RestoreAttempt {
            session: control.session,
            revision: control.revision,
            workflow_revision: control.workflow_revision,
            checkpoint: current,
            attempt_id: attempt.id,
        })
        .is_err());
    assert_eq!(
        checkpoint(&p, &task),
        current,
        "direct controller rejection must not reserve a checkpoint"
    );
    assert!(terminal.state()?.running);
    drop(controller);
    drop(runtime);
    p.store
        .db
        .execute("DELETE FROM orchestrations WHERE task_id=?1", [task.id])?;

    assert_eq!(
        checkpoint(&p, &task),
        current,
        "rejected direct restore must not reserve a checkpoint"
    );
    assert!(p
        .store
        .restore_attempt_cleaning(
            task.id,
            attempt.id,
            current + 1,
            Some(&mut || terminal.close())
        )
        .is_err());
    assert!(
        terminal.state()?.running,
        "a stale checkpoint must preserve the shell"
    );
    assert!(p
        .store
        .restore_attempt_cleaning(task.id, i64::MAX, current, Some(&mut || terminal.close()))
        .is_err());
    assert!(
        terminal.state()?.running,
        "an invalid target must preserve the shell"
    );
    p.store.restore_attempt_cleaning(
        task.id,
        attempt.id,
        current,
        Some(&mut || terminal.close()),
    )?;
    assert!(
        terminal.state().is_err(),
        "validated restore stops the terminal before backup"
    );
    // An abandoned metadata interval from a previous host is bounded at reopen.
    crate::store::audit(
        &p.store.db,
        task.id,
        None,
        "terminal_opened",
        &serde_json::json!({"id":"crashed-host", "workspace":task.workspace}),
    )?;
    crate::terminal::reconcile(&p.store)?;
    std::thread::sleep(std::time::Duration::from_millis(2));
    let next = start(&mut p, &task, true);
    finish(&mut p, &next);
    assert!(
        !p.store
            .attempt_snapshots(task.id, next.id)?
            .terminal_overlap
    );
    assert!(!p.store.attempt_diff(task.id, next.id)?.terminal_overlap);
    Ok(())
}

#[test]
fn a_later_review_marks_a_blocking_problem_fixed_with_the_writing_calls_change() {
    let mut p = Project::new();
    let task = p.create();
    fs::write(task.workspace.join("cart.py"), "a\nreturn FLAT\nb\n").unwrap();
    p.store
        .reconcile_workspace(task.id, Progress::default())
        .unwrap();
    // Role calls carry their Lead; review calls are read-only.
    let role = |p: &mut Project, writes: bool, edit: Option<&str>| {
        let mut attempt = start(p, &task, writes);
        if let Some(text) = edit {
            fs::write(task.workspace.join("cart.py"), text).unwrap();
        }
        finish(p, &attempt);
        p.store
            .db
            .execute(
                "UPDATE attempts SET data=json_set(data,'$.parent_attempt',0) WHERE id=?1",
                [attempt.id],
            )
            .unwrap();
        attempt.parent_attempt = Some(0);
        if !writes {
            attempt.assignment.purpose = Some(Purpose::Review);
        }
        attempt
    };
    let first = role(&mut p, false, None);
    let found = |text: &str| serde_json::json!({"problem": text, "path": "cart.py", "line": 2});
    p.store
        .block(&first, found("Empty carts pay shipping"))
        .unwrap();
    let id = p.store.blocking_problems(task.id).unwrap()[0].id;
    let fixed = serde_json::json!({ "fixed": id });
    assert!(p.store.block(&first, fixed.clone()).is_err());
    assert!(p
        .store
        .block(&first, serde_json::json!({"problem": "two\nlines"}))
        .is_err());
    assert!(p
        .store
        .problems_status(task.id)
        .unwrap()
        .unwrap()
        .contains(&format!("#{id} cart.py:2 Empty carts pay shipping")));

    let writer = role(&mut p, true, Some("a\nreturn 0 if empty else FLAT\nb\n"));
    let second = role(&mut p, false, None);
    p.store.block(&second, fixed.clone()).unwrap();
    assert!(p.store.block(&second, fixed).is_err());
    let problem = &p.store.blocking_problems(task.id).unwrap()[0];
    assert_eq!(problem.fixed_in, Some(second.id));
    let fix = problem.fix.as_ref().unwrap();
    assert_eq!(fix.roles, ["Coding"]);
    assert_eq!((fix.added, fix.removed), (Some(1), Some(1)));
    assert_eq!(
        fix.patch.as_deref(),
        Some("@@ -1,3 +1,3 @@\n a\n-return FLAT\n+return 0 if empty else FLAT\n b")
    );
    assert_eq!(
        p.store.problems_status(task.id).unwrap().as_deref(),
        Some("No blocking problems from reviews are open.")
    );
    assert_eq!(p.store.open_problems(task.id).unwrap(), None);
    let latest = checkpoint(&p, &task);
    let restored = p.store.restore_attempt(task.id, writer.id, latest).unwrap();
    let reopened = &p.store.blocking_problems(task.id).unwrap()[0];
    assert!(reopened.fixed_in.is_none() && reopened.fix.is_none());
    p.store
        .undo_workspace_restore(task.id, restored.id, restored.id)
        .unwrap();
    assert_eq!(&p.store.blocking_problems(task.id).unwrap()[0], problem);
}

#[test]
fn start_snapshot_waits_for_a_git_read_on_another_thread() {
    let mut p = Project::new();
    let task = p.create();
    let reader = read_on_another_thread(&p.store, Duration::from_millis(300));
    let a = start(&mut p, &task, true);
    reader.join().unwrap();
    let start = p
        .store
        .attempt_snapshots(task.id, a.id)
        .unwrap()
        .start
        .unwrap();
    commit(&start);
    finish(&mut p, &a);
}

fn changed(p: &Project, task: &Task, attempt: i64) -> Vec<String> {
    let mut names: Vec<_> = p
        .store
        .attempt_diff(task.id, attempt)
        .unwrap()
        .files
        .into_iter()
        .map(|f| f.display_path)
        .collect();
    names.sort();
    names
}

#[test]
fn a_kept_snapshot_index_still_sees_every_change_and_leaves_with_the_checkout() {
    let mut p = Project::new();
    let task = p.create();
    let path = task.workspace.join("tracked.txt");
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
    let set_time = |time| {
        fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(time)
            .unwrap();
    };
    // An old time keeps the entry out of Git's racily clean window.
    set_time(old);
    let first = start(&mut p, &task, true);
    let index = super::workspace_snapshot::snapshot_index(&p.store.path, &task.workspace).unwrap();
    assert!(index.exists());
    // Same size and modification time: only the content and ctime change.
    let size = fs::metadata(&path).unwrap().len() as usize;
    fs::write(&path, "x".repeat(size)).unwrap();
    set_time(old);
    fs::write(task.workspace.join("new.txt"), "new\n").unwrap();
    finish(&mut p, &first);
    assert_eq!(changed(&p, &task, first.id), ["new.txt", "tracked.txt"]);
    // Git's stat cache cannot see an attribute change; it starts a new index.
    let rules = fs::read(super::workspace_snapshot::rules_path(&index)).unwrap();
    fs::write(task.workspace.join(".gitattributes"), "*.txt text\n").unwrap();
    p.store
        .reconcile_workspace(task.id, Progress::default())
        .unwrap();
    let second = start(&mut p, &task, true);
    assert_ne!(
        fs::read(super::workspace_snapshot::rules_path(&index)).unwrap(),
        rules
    );
    fs::remove_file(task.workspace.join("new.txt")).unwrap();
    finish(&mut p, &second);
    assert_eq!(changed(&p, &task, second.id), ["new.txt"]);
    git(&p, &task, &["add", "-A"]);
    git(&p, &task, &["commit", "-qm", "task change"]);
    assert!(p.store.retire_git_workspace(task.id).unwrap());
    assert!(!index.exists());
}

#[test]
fn a_lock_file_left_on_the_kept_index_fails_one_capture_only() {
    let mut p = Project::new();
    let task = p.create();
    let first = start(&mut p, &task, true);
    let index = super::workspace_snapshot::snapshot_index(&p.store.path, &task.workspace).unwrap();
    // What a power loss during `update-index` leaves behind.
    let mut lock = index.into_os_string();
    lock.push(".lock");
    fs::write(&lock, "").unwrap();
    fs::write(task.workspace.join("new.txt"), "new\n").unwrap();
    finish(&mut p, &first);
    let end = p
        .store
        .attempt_snapshots(task.id, first.id)
        .unwrap()
        .end
        .unwrap();
    let error = end.workspace_snapshot.unwrap().error.unwrap();
    assert!(error.contains("File exists"), "{error}");
    assert!(!Path::new(&lock).exists());
    p.store
        .reconcile_workspace(task.id, Progress::default())
        .unwrap();
    let second = start(&mut p, &task, true);
    fs::write(task.workspace.join("second.txt"), "second\n").unwrap();
    finish(&mut p, &second);
    assert_eq!(changed(&p, &task, second.id), ["second.txt"]);
}

#[test]
fn a_snapshot_that_repeats_the_task_tree_and_head_reuses_its_commit_and_ref() {
    let mut p = Project::new();
    let task = p.create();
    let count = |p: &Project| String::from_utf8(refs(p)).unwrap().lines().count();
    let a = start(&mut p, &task, true);
    fs::write(task.workspace.join("first.txt"), "first\n").unwrap();
    finish(&mut p, &a);
    assert_eq!(count(&p), 2);
    let b = start(&mut p, &task, true);
    let first = p.store.attempt_snapshots(task.id, a.id).unwrap();
    let second = p.store.attempt_snapshots(task.id, b.id).unwrap();
    assert_eq!(
        commit(second.start.as_ref().unwrap()),
        commit(first.end.as_ref().unwrap())
    );
    assert_eq!(count(&p), 2);
    fs::write(task.workspace.join("second.txt"), "second\n").unwrap();
    finish(&mut p, &b);
    assert_eq!(count(&p), 3);
    assert_eq!(changed(&p, &task, a.id), ["first.txt"]);
    assert_eq!(changed(&p, &task, b.id), ["second.txt"]);

    // The backup repeats the last end, and undo restores from it.
    let restored = p
        .store
        .restore_attempt(task.id, b.id, checkpoint(&p, &task))
        .unwrap();
    assert_eq!(count(&p), 3);
    assert!(task.workspace.join("first.txt").exists());
    assert!(!task.workspace.join("second.txt").exists());
    p.store
        .undo_workspace_restore(task.id, restored.id, restored.id)
        .unwrap();
    assert!(task.workspace.join("second.txt").exists());
    let restored = p
        .store
        .restore_attempt(task.id, a.id, checkpoint(&p, &task))
        .unwrap();
    assert!(!task.workspace.join("first.txt").exists());
    assert!(!task.workspace.join("second.txt").exists());
    p.store
        .undo_workspace_restore(task.id, restored.id, restored.id)
        .unwrap();
    assert!(task.workspace.join("first.txt").exists());
    assert!(task.workspace.join("second.txt").exists());
    // Each backup repeated the files the second call ended with.
    assert_eq!(count(&p), 3);

    // The same files under a new HEAD are a new snapshot.
    p.store
        .reconcile_workspace(task.id, Progress::default())
        .unwrap();
    let c = start(&mut p, &task, true);
    git(&p, &task, &["add", "."]);
    git(&p, &task, &["commit", "-m", "call commit"]);
    finish(&mut p, &c);
    let third = p.store.attempt_snapshots(task.id, c.id).unwrap();
    let (start, end) = (third.start.unwrap(), third.end.unwrap());
    assert_ne!(commit(&start), commit(&end));
    assert_eq!(
        tree_id(&p, &task, commit(&start)),
        tree_id(&p, &task, commit(&end))
    );
    assert_eq!(
        git(&p, &task, &["rev-parse", &format!("{}^", commit(&end))]),
        git(&p, &task, &["rev-parse", "HEAD"])
    );
}
