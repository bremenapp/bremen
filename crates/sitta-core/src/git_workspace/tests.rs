use super::*;
use crate::commands::RunningCommand;
use std::{
    thread,
    time::{Duration, Instant},
};
use tempfile::TempDir;

struct Project {
    root: TempDir,
    source: PathBuf,
    store: Store,
}
impl Project {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("source");
        fs::create_dir(&source).unwrap();
        let store = Store::open(&root.path().join("tasks.sqlite")).unwrap();
        let value = Self {
            root,
            source,
            store,
        };
        value.git(&["init", "--quiet", "--initial-branch=main"]);
        fs::write(value.source.join("tracked.txt"), "base\n").unwrap();
        value.git(&["add", "."]);
        value.git(&["commit", "--quiet", "-m", "base"]);
        value
    }
    fn git(&self, values: &[&str]) -> Vec<u8> {
        let out = Command::new("/usr/bin/git")
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_AUTHOR_NAME", "Fixture")
            .env("GIT_AUTHOR_EMAIL", "fixture@example.test")
            .env("GIT_COMMITTER_NAME", "Fixture")
            .env("GIT_COMMITTER_EMAIL", "fixture@example.test")
            .args([
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "commit.gpgSign=false",
            ])
            .args(values)
            .current_dir(&self.source)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        out.stdout
    }
    fn create(&mut self) -> Task {
        self.store
            .create_git_task("edit and check in isolation", &self.source)
            .unwrap()
    }
    fn reopen(&mut self) {
        self.store = Store::open(&self.store.path).unwrap();
    }
}
fn permission() -> CommandPermission {
    CommandPermission {
        policy_revision: "fixture".into(),
        allowed: true,
        reason: "reviewed local test script".into(),
    }
}
fn request(script: &str) -> CommandRequest {
    CommandRequest {
        program: "/usr/bin/python3".into(),
        args: vec!["-B".into(), "-c".into(), script.into()],
        directory: ".".into(),
    }
}
fn proof(id: i64) -> CommandStop {
    CommandStop {
        command_id: Some(id),
        external_writers_stopped: true,
        detail: "reviewed fixture starts no detached or remote work".into(),
    }
}
fn run(store: &mut Store, task: i64, script: &str) -> CommandRun {
    let mut running = RunningCommand::start(store, task, request(script), &permission()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !running.poll(store, Duration::from_millis(10)).unwrap() {
        assert!(Instant::now() < deadline);
    }
    let id = running.id();
    running.finish(store, proof(id)).unwrap()
}

#[test]
fn dirty_source_index_files_and_ignored_data_are_preserved() {
    let mut p = Project::new();
    fs::write(p.source.join(".gitignore"), "ignored/\n").unwrap();
    fs::create_dir(p.source.join("removed")).unwrap();
    fs::write(p.source.join("removed/file"), "gone").unwrap();
    p.git(&["add", "."]);
    p.git(&["commit", "--quiet", "-m", "files"]);
    fs::write(p.source.join("tracked.txt"), "staged\n").unwrap();
    p.git(&["add", "tracked.txt"]);
    fs::write(p.source.join("tracked.txt"), "unstaged\n").unwrap();
    fs::remove_dir_all(p.source.join("removed")).unwrap();
    fs::write(p.source.join("new binary\nfile"), [0, 255, 1]).unwrap();
    fs::write(p.source.join("run"), "#!/bin/sh\n").unwrap();
    fs::set_permissions(p.source.join("run"), fs::Permissions::from_mode(0o751)).unwrap();
    std::os::unix::fs::symlink("tracked.txt", p.source.join("link")).unwrap();
    fs::create_dir(p.source.join("ignored")).unwrap();
    fs::write(
        p.source.join("ignored/local.env"),
        "local fixture configuration",
    )
    .unwrap();
    let before = workspace_revision(&p.source).unwrap();
    let index = fs::read(p.source.join(".git/index")).unwrap();
    let head = p.git(&["rev-parse", "HEAD"]);
    let task = p.create();
    assert_eq!(
        fs::read_to_string(task.workspace.join("tracked.txt")).unwrap(),
        "unstaged\n"
    );
    assert_eq!(
        fs::read(task.workspace.join("new binary\nfile")).unwrap(),
        [0, 255, 1]
    );
    assert_eq!(
        fs::metadata(task.workspace.join("run"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o751
    );
    assert_eq!(
        fs::read_link(task.workspace.join("link")).unwrap(),
        PathBuf::from("tracked.txt")
    );
    assert!(!task.workspace.join("removed").exists());
    assert!(!task.workspace.join("ignored").exists());
    assert_eq!(workspace_revision(&p.source).unwrap(), before);
    assert_eq!(fs::read(p.source.join(".git/index")).unwrap(), index);
    assert_eq!(p.git(&["rev-parse", "HEAD"]), head);
    assert!(p.store.git_diff(task.id).unwrap().patch.is_empty());
    fs::write(task.workspace.join("tracked.txt"), "task edit\n").unwrap();
    let diff = p.store.git_diff(task.id).unwrap();
    let patch = String::from_utf8_lossy(&diff.patch);
    assert!(patch.contains("-unstaged") && patch.contains("+task edit"));
    assert!(!patch.contains("-base"));
    assert_eq!(workspace_revision(&p.source).unwrap(), before);
    p.reopen();
    let recovered = p.store.recover_git_workspace(task.id).unwrap();
    assert_eq!(recovered.phase, GitWorkspacePhase::Ready);
    assert_eq!(p.store.git_diff(task.id).unwrap().patch, diff.patch);
}

#[test]
fn raw_line_endings_survive_attributes_and_source_filters_never_execute() {
    let mut p = Project::new();
    let marker = p.root.path().join("filter-ran");
    fs::write(
        p.source.join(".gitattributes"),
        "*.txt text eol=lf filter=fixture\n",
    )
    .unwrap();
    p.git(&[
        "config",
        "filter.fixture.clean",
        &format!("touch {}; cat", marker.display()),
    ]);
    fs::write(p.source.join("tracked.txt"), b"raw\r\nbytes\r\n").unwrap();
    let task = p.create();
    assert!(!marker.exists());
    assert_eq!(
        fs::read(task.workspace.join("tracked.txt")).unwrap(),
        b"raw\r\nbytes\r\n"
    );
    assert!(p.store.git_diff(task.id).unwrap().patch.is_empty());
}

#[test]
fn commands_run_only_in_task_copy_and_verify_after_reopen() {
    let mut p = Project::new();
    let task = p.create();
    let changed = run(
        &mut p.store,
        task.id,
        "from pathlib import Path; Path('tracked.txt').write_text('changed')",
    );
    assert!(p
        .store
        .record_command_verification(task.id, &[changed.id], "fixture")
        .is_err());
    let checked = run(
        &mut p.store,
        task.id,
        "from pathlib import Path; assert Path('tracked.txt').read_text() == 'changed'",
    );
    p.reopen();
    p.store.recover_git_workspace(task.id).unwrap();
    let verified = p
        .store
        .record_command_verification(task.id, &[checked.id], "fixture")
        .unwrap();
    p.store.complete_task(task.id, verified).unwrap();
    assert_eq!(
        fs::read_to_string(p.source.join("tracked.txt")).unwrap(),
        "base\n"
    );
    assert!(
        String::from_utf8_lossy(&p.store.git_diff(task.id).unwrap().patch).contains("+changed")
    );
}

#[test]
fn active_command_blocks_diff_and_recovery_never_releases_its_lease() {
    let mut p = Project::new();
    let task = p.create();
    let mut running = RunningCommand::start(
        &mut p.store,
        task.id,
        request("import time; time.sleep(60)"),
        &permission(),
    )
    .unwrap();
    p.reopen();
    assert_eq!(
        p.store.recover_git_workspace(task.id).unwrap().phase,
        GitWorkspacePhase::Ready
    );
    assert!(p.store.git_diff(task.id).is_err());
    assert!(RunningCommand::start(&mut p.store, task.id, request("pass"), &permission()).is_err());
    let id = running.id();
    assert_eq!(
        running.cancel(&mut p.store, proof(id)).unwrap().outcome,
        Some(Outcome::Cancelled)
    );
    assert_eq!(p.store.task(task.id).unwrap().state, TaskState::Interrupted);
}

#[test]
fn replaced_workspace_or_git_directory_blocks_new_execution() {
    for replace_git in [false, true] {
        let mut p = Project::new();
        let task = p.create();
        let target = if replace_git {
            task.workspace.join(".git")
        } else {
            task.workspace.clone()
        };
        fs::rename(&target, p.root.path().join("saved")).unwrap();
        fs::create_dir(&target).unwrap();
        p.reopen();
        assert!(p.store.recover_git_workspace(task.id).is_err());
        assert!(
            RunningCommand::start(&mut p.store, task.id, request("pass"), &permission()).is_err()
        );
        assert!(p.store.git_diff(task.id).is_err());
    }
}

#[test]
fn baseline_files_remain_in_diff_after_index_and_ignore_changes() {
    let mut p = Project::new();
    let task = p.create();
    let saved = std::mem::replace(&mut p.source, task.workspace.clone());
    p.git(&["rm", "--cached", "tracked.txt"]);
    fs::write(task.workspace.join(".gitignore"), "tracked.txt\n").unwrap();
    fs::write(task.workspace.join("tracked.txt"), "still part of task\n").unwrap();
    p.source = saved;
    let patch = p.store.git_diff(task.id).unwrap().patch;
    assert!(String::from_utf8_lossy(&patch).contains("+still part of task"));
}

type CopyHook = Box<dyn FnOnce(&GitWorkspace)>;
thread_local! {
    static AFTER_COPY: std::cell::RefCell<Option<CopyHook>> = const {std::cell::RefCell::new(None)};
}
pub(super) fn after_copy(value: &GitWorkspace) {
    AFTER_COPY.with_borrow_mut(|hook| {
        if let Some(hook) = hook.take() {
            hook(value);
        }
    });
}

#[test]
fn source_changes_during_capture_leave_a_blocked_partial_workspace() {
    let mut p = Project::new();
    let source = p.source.clone();
    AFTER_COPY.with_borrow_mut(|hook| {
        *hook = Some(Box::new(move |_| {
            fs::write(source.join("tracked.txt"), "new external edit").unwrap();
        }))
    });
    assert!(p.store.create_git_task("capture", &p.source).is_err());
    let id = p
        .store
        .db
        .query_row("SELECT max(id) FROM tasks", [], |r| r.get(0))
        .unwrap();
    let value = p.store.git_workspace(id).unwrap().unwrap();
    assert_eq!(value.phase, GitWorkspacePhase::Preparing);
    assert_eq!(
        fs::read_to_string(value.directory.join("tracked.txt")).unwrap(),
        "base\n"
    );
    assert_eq!(
        fs::read_to_string(p.source.join("tracked.txt")).unwrap(),
        "new external edit"
    );
    p.reopen();
    assert!(p.store.recover_git_workspace(id).is_err());
    assert!(RunningCommand::start(&mut p.store, id, request("pass"), &permission()).is_err());
}

#[test]
fn sealed_preparation_recovers_after_the_final_transaction_fails() {
    let mut p = Project::new();
    p.store.db.execute_batch("CREATE TRIGGER fail_ready BEFORE INSERT ON events WHEN NEW.kind='git_workspace_ready' BEGIN SELECT RAISE(FAIL,'fixture storage failure'); END;").unwrap();
    assert!(p.store.create_git_task("capture", &p.source).is_err());
    let id = p
        .store
        .db
        .query_row("SELECT max(id) FROM tasks", [], |r| r.get(0))
        .unwrap();
    assert_eq!(
        p.store.git_workspace(id).unwrap().unwrap().phase,
        GitWorkspacePhase::Prepared
    );
    p.store.db.execute_batch("DROP TRIGGER fail_ready").unwrap();
    p.reopen();
    let value = p.store.recover_git_workspace(id).unwrap();
    assert_eq!(value.phase, GitWorkspacePhase::Ready);
    assert_eq!(p.store.task(id).unwrap().state, TaskState::Ready);
    assert!(p.store.git_diff(id).unwrap().patch.is_empty());
}

#[test]
fn large_diff_is_bounded_without_staging_or_changing_files() {
    let mut p = Project::new();
    let task = p.create();
    let content = (0..100_000)
        .map(|i| format!("new content line {i:08}\n"))
        .collect::<String>();
    fs::write(task.workspace.join("large.txt"), &content).unwrap();
    let index = fs::read(task.workspace.join(".git/index")).unwrap();
    let objects = workspace_revision(&task.workspace.join(".git/objects")).unwrap();
    let diff = p.store.git_diff(task.id).unwrap();
    assert!(diff.truncated);
    assert_eq!(diff.patch.len(), DIFF_LIMIT);
    assert!(diff.total_bytes > DIFF_LIMIT as u64);
    assert_eq!(
        workspace_revision(&task.workspace.join(".git/objects")).unwrap(),
        objects
    );
    assert_eq!(
        fs::read_to_string(task.workspace.join("large.txt")).unwrap(),
        content
    );
    assert_eq!(fs::read(task.workspace.join(".git/index")).unwrap(), index);
}

#[test]
fn source_symlink_parents_and_submodule_entries_do_not_escape_capture() {
    let mut p = Project::new();
    fs::create_dir(p.source.join("folder")).unwrap();
    fs::write(p.source.join("folder/file"), "inside").unwrap();
    p.git(&["add", "."]);
    p.git(&["commit", "--quiet", "-m", "folder"]);
    fs::remove_dir_all(p.source.join("folder")).unwrap();
    std::os::unix::fs::symlink(p.root.path(), p.source.join("folder")).unwrap();
    assert!(p.store.create_git_task("capture", &p.source).is_err());
    fs::remove_file(p.source.join("folder")).unwrap();
    let head = String::from_utf8(p.git(&["rev-parse", "HEAD"])).unwrap();
    p.git(&[
        "update-index",
        "--add",
        "--cacheinfo",
        &format!("160000,{},module", head.trim()),
    ]);
    assert!(p.store.create_git_task("capture", &p.source).is_err());
}

#[test]
#[ignore = "subprocess fixture launched by Git workspace crash test"]
fn crash_host() {
    let Ok(db) = std::env::var("SITTA_GIT_TEST_DB") else {
        return;
    };
    let source = std::env::var("SITTA_GIT_TEST_SOURCE").unwrap();
    let ready = std::env::var("SITTA_GIT_TEST_READY").unwrap();
    AFTER_COPY.with_borrow_mut(|hook| {
        *hook = Some(Box::new(move |value| {
            fs::write(ready, value.task_id.to_string()).unwrap();
            loop {
                thread::park();
            }
        }))
    });
    let mut store = Store::open(Path::new(&db)).unwrap();
    store
        .create_git_task("interrupted capture", Path::new(&source))
        .unwrap();
}
#[test]
fn killed_capture_host_never_replays_or_exposes_partial_files() {
    struct Host(std::process::Child);
    impl Drop for Host {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let mut p = Project::new();
    let ready = p.root.path().join("host-ready");
    let before = workspace_revision(&p.source).unwrap();
    let mut host = Host(
        Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "git_workspace::tests::crash_host",
                "--ignored",
                "--nocapture",
            ])
            .env("SITTA_GIT_TEST_DB", &p.store.path)
            .env("SITTA_GIT_TEST_SOURCE", &p.source)
            .env("SITTA_GIT_TEST_READY", &ready)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap(),
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    while !ready.exists() {
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(10));
    }
    let id = fs::read_to_string(&ready).unwrap().parse().unwrap();
    assert!(p.store.recover_git_workspace(id).is_err());
    assert!(Lock::acquire(&p.store).is_err());
    host.0.kill().unwrap();
    host.0.wait().unwrap();
    p.reopen();
    assert!(Lock::acquire(&p.store).is_ok());
    assert!(p.store.recover_git_workspace(id).is_err());
    assert_eq!(p.store.task(id).unwrap().state, TaskState::Blocked);
    assert!(RunningCommand::start(&mut p.store, id, request("pass"), &permission()).is_err());
    assert_eq!(workspace_revision(&p.source).unwrap(), before);
    let other = p.create();
    assert_ne!(other.id, id);
    assert_eq!(other.state, TaskState::Ready);
}

#[test]
fn v5_upgrade_preserves_active_command_ownership() {
    let mut p = Project::new();
    let task = p.store.create_task("legacy plain task", &p.source).unwrap();
    let mut running = RunningCommand::start(
        &mut p.store,
        task.id,
        request("import time; time.sleep(60)"),
        &permission(),
    )
    .unwrap();
    p.store
        .db
        .execute_batch("DROP TABLE git_workspaces; PRAGMA user_version=5;")
        .unwrap();
    p.reopen();
    assert!(p.store.git_workspace(task.id).unwrap().is_none());
    assert!(RunningCommand::start(&mut p.store, task.id, request("pass"), &permission()).is_err());
    let id = running.id();
    assert_eq!(
        running.cancel(&mut p.store, proof(id)).unwrap().outcome,
        Some(Outcome::Cancelled)
    );
    assert_eq!(p.create().state, TaskState::Ready);
}

#[test]
fn missing_git_metadata_never_prevents_process_cancellation() {
    let mut p = Project::new();
    let task = p.create();
    let mut running = RunningCommand::start(
        &mut p.store,
        task.id,
        request("import time; time.sleep(60)"),
        &permission(),
    )
    .unwrap();
    let git = task.workspace.join(".git");
    let saved = p.root.path().join("saved-git");
    fs::rename(&git, &saved).unwrap();
    let id = running.id();
    assert!(running.cancel(&mut p.store, proof(id)).is_err());
    let command = p.store.command(id).unwrap();
    assert_eq!(command.stop_requested, Some(Outcome::Cancelled));
    assert_eq!(command.process.unwrap().phase, ProcessPhase::GroupStopped);
    fs::rename(saved, git).unwrap();
    assert_eq!(
        running.cancel(&mut p.store, proof(id)).unwrap().outcome,
        Some(Outcome::Cancelled)
    );
}

#[test]
fn nested_task_cannot_bypass_an_incomplete_workspace() {
    let mut p = Project::new();
    let source = p.source.clone();
    fs::create_dir(p.source.join("folder")).unwrap();
    fs::write(p.source.join("folder/file"), "inside").unwrap();
    AFTER_COPY.with_borrow_mut(|hook| {
        *hook = Some(Box::new(move |_| {
            fs::write(source.join("tracked.txt"), "changed").unwrap()
        }))
    });
    assert!(p.store.create_git_task("capture", &p.source).is_err());
    let id = p
        .store
        .db
        .query_row("SELECT max(id) FROM tasks", [], |r| r.get(0))
        .unwrap();
    let value = p.store.git_workspace(id).unwrap().unwrap();
    let nested = p
        .store
        .create_task("nested path", &value.directory.join("folder"))
        .unwrap();
    assert!(
        RunningCommand::start(&mut p.store, nested.id, request("pass"), &permission()).is_err()
    );
}

#[test]
fn captured_links_cannot_point_back_to_original_or_external_files() {
    for target in ["../outside", "tracked.txt", ".git/config"] {
        let mut p = Project::new();
        let target = if target == "tracked.txt" {
            p.source.join(target)
        } else {
            PathBuf::from(target)
        };
        std::os::unix::fs::symlink(target, p.source.join("unsafe-link")).unwrap();
        assert!(p.store.create_git_task("capture", &p.source).is_err());
        assert_eq!(
            fs::read_to_string(p.source.join("tracked.txt")).unwrap(),
            "base\n"
        );
    }
}
