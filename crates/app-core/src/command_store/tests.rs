#![allow(
    clippy::unwrap_used,
    reason = "Test fixtures fail immediately when setup fails."
)]

use super::*;
use crate::store;
use crate::FileIdentity;
use crate::GitWorkspace;
use crate::GitWorkspacePhase;
use crate::ProcessIdentity;
use crate::Task;
use std::cell::RefCell;
use std::fs;
use std::path::PathBuf;
use std::time::Duration;

type Hook = Box<dyn FnOnce(i64)>;
thread_local! {
    static DURING: RefCell<Option<Hook>> = const { RefCell::new(None) };
    static AFTER: RefCell<Option<Hook>> = const { RefCell::new(None) };
}
pub(super) fn during_scan(id: i64) {
    if let Some(hook) = DURING.with_borrow_mut(Option::take) {
        hook(id);
    }
}
pub(super) fn after_scan(id: i64) {
    if let Some(hook) = AFTER.with_borrow_mut(Option::take) {
        hook(id);
    }
}
struct ScanHook;
impl ScanHook {
    fn during(hook: impl FnOnce(i64) + 'static) -> Self {
        DURING.with_borrow_mut(|slot| {
            assert!(slot.is_none());
            *slot = Some(Box::new(hook));
        });
        Self
    }
    fn after(hook: impl FnOnce(i64) + 'static) -> Self {
        AFTER.with_borrow_mut(|slot| {
            assert!(slot.is_none());
            *slot = Some(Box::new(hook));
        });
        Self
    }
}
impl Drop for ScanHook {
    fn drop(&mut self) {
        DURING.with_borrow_mut(|slot| *slot = None);
        AFTER.with_borrow_mut(|slot| *slot = None);
    }
}

struct Fixture {
    _root: tempfile::TempDir,
    store: Store,
    task: Task,
    command: i64,
}
fn admit(store: &mut Store, task: i64) -> i64 {
    store
        .admit_command(
            task,
            CommandRequest {
                program: "/usr/bin/true".into(),
                args: vec![],
                directory: ".".into(),
            },
            &CommandPermission {
                policy_revision: "fixture".into(),
                allowed: true,
                reason: "Storage fixture only; no process is spawned".into(),
            },
            None,
        )
        .unwrap()
        .id
}
impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        fs::create_dir(&workspace).unwrap();
        fs::write(workspace.join("file"), "before").unwrap();
        let mut store = Store::open(&root.path().join("tasks.sqlite")).unwrap();
        let task = store
            .create_task("Inspect command transaction boundaries", &workspace)
            .unwrap();
        let command = admit(&mut store, task.id);
        Self {
            _root: root,
            store,
            task,
            command,
        }
    }
    fn other(&self) -> Store {
        let store = Store::open(&self.store.path).unwrap();
        // A conflicting writer fails immediately; success proves the scan did
        // not hold SQLite's write lock, without a timing assertion.
        store.db.busy_timeout(Duration::ZERO).unwrap();
        store
    }
    fn register(&mut self) {
        let mut process = self.store.prepare_command_process(self.command).unwrap();
        // Storage-only identity; never passed to the process supervisor.
        process.leader = Some(ProcessIdentity {
            pid: 424242,
            started_seconds: 0,
            started_microseconds: 0,
        });
        process.phase = ProcessPhase::Registered;
        self.store.save_command_process(&process).unwrap();
    }
    fn finish(&mut self) -> Result<CommandRun> {
        self.store.finish_command(
            self.command,
            Outcome::Succeeded,
            StopEvidence {
                scope: crate::StopScope::AllWriters,
                provider_finished: true,
                owned_processes_stopped: true,
                external_writers_stopped: true,
                detail: "Storage fixture never spawned a process".into(),
                confirmed_by: None,
            },
        )
    }
    fn retained(&self) {
        let value = self.store.command(self.command).unwrap();
        super::owns(&self.store.db, &value).unwrap();
        assert!(value.ended_ms.is_none());
    }
}

#[test]
fn final_scan_allows_other_task_cancellation_but_keeps_workspace_lease() {
    let mut f = Fixture::new();
    let other_workspace = f._root.path().join("other");
    fs::create_dir(&other_workspace).unwrap();
    let other_task = f
        .store
        .create_task("Other command", &other_workspace)
        .unwrap();
    let other_command = admit(&mut f.store, other_task.id);
    let workspace = f.task.workspace.clone();
    let mut writer = f.other();
    let _hook = ScanHook::during(move |_| {
        writer
            .request_command_stop(other_command, Outcome::Cancelled)
            .unwrap();
        assert!(store::workspace_free(&writer.db, &workspace).is_err());
    });
    let finished = f.finish().unwrap();
    assert_eq!(finished.outcome, Some(Outcome::Succeeded));
    assert_eq!(
        f.store.command(other_command).unwrap().stop_requested,
        Some(Outcome::Cancelled)
    );
    assert!(super::owns(&f.store.db, &finished).is_err());
}

#[test]
fn cancellation_committed_during_activation_scan_prevents_exec() {
    let mut f = Fixture::new();
    f.register();
    let mut writer = f.other();
    let _hook =
        ScanHook::during(move |id| writer.request_command_stop(id, Outcome::Cancelled).unwrap());
    let mut activated = false;
    let error = f
        .store
        .activate_command_process(f.command, || {
            activated = true;
            Ok(())
        })
        .unwrap_err();
    assert!(error.to_string().contains("cannot launch"));
    assert!(!activated);
    f.retained();
}

#[test]
fn cancellation_committed_during_final_scan_wins_over_success() {
    let mut f = Fixture::new();
    let mut writer = f.other();
    let _hook =
        ScanHook::during(move |id| writer.request_command_stop(id, Outcome::Cancelled).unwrap());
    let result = f.finish().unwrap();
    assert_eq!(result.outcome, Some(Outcome::Cancelled));
    assert_eq!(
        f.store.task(f.task.id).unwrap().state,
        TaskState::Interrupted
    );
    assert!(result.stop.unwrap().confirmed());
}

#[test]
fn activation_still_reads_same_size_same_mtime_content_changes() {
    let mut f = Fixture::new();
    f.register();
    let file = f.task.workspace.join("file");
    let modified = fs::metadata(&file).unwrap().modified().unwrap();
    let _hook = ScanHook::during(move |_| {
        fs::write(&file, "after!").unwrap();
        fs::File::open(&file)
            .unwrap()
            .set_times(fs::FileTimes::new().set_modified(modified))
            .unwrap();
    });
    let error = f
        .store
        .activate_command_process(f.command, || panic!("changed contents reached exec"))
        .unwrap_err();
    assert!(error
        .to_string()
        .contains("workspace changed before command activation"));
    f.retained();
}

#[test]
fn final_scan_rejects_changed_checkpoint_and_retains_command() {
    let mut f = Fixture::new();
    let writer = f.other();
    let task = f.task.clone();
    let _hook = ScanHook::after(move |_| {
        // Simulate a concurrent state replacement; normal writers cannot
        // reconcile this workspace while its command lease remains owned.
        store::save_checkpoint_record(
            &writer.db,
            &task,
            None,
            Progress::default(),
            "replacement".into(),
        )
        .unwrap();
    });
    assert!(f
        .finish()
        .unwrap_err()
        .to_string()
        .contains("context changed"));
    f.retained();
}

#[test]
fn final_scan_rejects_replaced_plain_workspace_directory() {
    let mut f = Fixture::new();
    let workspace = f.task.workspace.clone();
    let _hook = ScanHook::after(move |_| {
        fs::rename(&workspace, workspace.with_extension("old")).unwrap();
        fs::create_dir(&workspace).unwrap();
    });
    assert!(f
        .finish()
        .unwrap_err()
        .to_string()
        .contains("identity changed"));
    f.retained();
}

#[test]
fn final_scan_cannot_release_a_lost_lease() {
    let mut f = Fixture::new();
    let writer = f.other();
    let _hook = ScanHook::after(move |id| {
        writer
            .db
            .execute("DELETE FROM command_leases WHERE command_id=?1", [id])
            .unwrap();
    });
    assert!(f.finish().is_err());
    assert!(f.store.command(f.command).unwrap().ended_ms.is_none());
}

#[test]
fn final_scan_rechecks_process_cleanup_before_releasing_owner() {
    let mut f = Fixture::new();
    let mut process = f.store.prepare_command_process(f.command).unwrap();
    process.phase = ProcessPhase::NeverExecuted;
    f.store.save_command_process(&process).unwrap();
    let mut writer = f.other();
    let _hook = ScanHook::after(move |_| {
        process.phase = ProcessPhase::Running;
        writer.save_command_process(&process).unwrap();
    });
    assert!(f
        .finish()
        .unwrap_err()
        .to_string()
        .contains("cleanup has not been recorded"));
    f.retained();
}

#[test]
fn final_scan_rejects_a_changed_managed_baseline_binding() {
    let mut f = Fixture::new();
    let writer = f.other();
    let task = f.task.clone();
    let _hook = ScanHook::after(move |_| {
        let metadata = GitWorkspace {
            checkout_commit: None,
            retired: false,
            continued_after_merge: 0,
            session_boundary: 0,
            base_branch: None,
            base_reference: None,
            fetch_error: None,
            include_error: None,
            task_id: task.id,
            source: PathBuf::from("/fixture"),
            directory: task.workspace,
            source_head: "different baseline".into(),
            initial_revision: None,
            phase: GitWorkspacePhase::Preparing,
            directory_identity: FileIdentity {
                device: 0,
                inode: 0,
            },
            git_identity: None,
            worktree: None,
            planned_branch: None,
            owner_token: "replacement".into(),
        };
        writer
            .db
            .execute(
                "INSERT INTO git_workspaces(task_id,data) VALUES(?1,?2)",
                params![task.id, store::encode(&metadata).unwrap()],
            )
            .unwrap();
    });
    assert!(f
        .finish()
        .unwrap_err()
        .to_string()
        .contains("context changed"));
    f.retained();
}
