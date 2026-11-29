#![allow(
    clippy::unwrap_used,
    reason = "Test fixtures fail immediately when setup fails."
)]

use super::*;
use crate::store;
use crate::FileIdentity;
use crate::GitWorkspace;
use crate::GitWorkspacePhase;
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
/// Write the row an older build's command admission left: the command, its
/// workspace lease, both empty output tails and a running task. Current builds
/// never write one; startup recovery settles it.
pub(crate) fn leftover(store: &mut Store, task_id: i64) -> CommandRun {
    let tx = store.db.unchecked_transaction().unwrap();
    let task = store::task(&tx, task_id).unwrap();
    let input = match store::latest_checkpoint(&tx, task_id).unwrap() {
        Some(value) => value,
        None => store::checkpoint(&tx, &task, None, crate::Progress::default()).unwrap(),
    };
    tx.execute(
        "INSERT INTO commands(task_id,data) VALUES(?1,'{}')",
        [task_id],
    )
    .unwrap();
    let value = CommandRun {
        after_attempt_id: None,
        id: tx.last_insert_rowid(),
        task_id,
        request: crate::CommandRequest {
            program: "/usr/bin/true".into(),
            args: vec![],
            directory: ".".into(),
        },
        working_directory: task.workspace.clone(),
        policy_revision: "fixture".into(),
        permission_reason: "Row an older build left".into(),
        input_checkpoint: input.id,
        input_revision: input.workspace_revision,
        started_ms: store::now().unwrap(),
        ended_ms: None,
        outcome: None,
        stop_requested: None,
        stop: None,
        process: None,
        final_revision: None,
    };
    save(&tx, &value).unwrap();
    tx.execute(
        "INSERT INTO command_leases(workspace,task_id,command_id) VALUES(?1,?2,?3)",
        params![task.workspace.to_str(), task_id, value.id],
    )
    .unwrap();
    for stream in ["stdout", "stderr"] {
        tx.execute(
            "INSERT INTO command_output VALUES(?1,?2,?3,0,0)",
            params![value.id, stream, Vec::<u8>::new()],
        )
        .unwrap();
    }
    store::state(&tx, task_id, TaskState::Running).unwrap();
    tx.commit().unwrap();
    value
}
/// Give a leftover row the process record its older build saved.
pub(crate) fn record_process(store: &Store, process: &ProcessRecord) {
    let ProcessOwner::Command { command_id } = process.owner else {
        panic!("expected a command process");
    };
    let mut value = run(&store.db, command_id).unwrap();
    value.process = Some(process.clone());
    save(&store.db, &value).unwrap();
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
        let command = leftover(&mut store, task.id).id;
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
    let other_command = leftover(&mut f.store, other_task.id).id;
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
            crate::Progress::default(),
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
    let mut process = ProcessRecord {
        owner: ProcessOwner::Command {
            command_id: f.command,
        },
        phase: ProcessPhase::NeverExecuted,
        leader: None,
        members: Vec::new(),
        exit_code: None,
        exit_signal: None,
    };
    record_process(&f.store, &process);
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
