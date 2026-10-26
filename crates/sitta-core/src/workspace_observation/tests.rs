use super::*;
use crate::store;
use crate::Assignment;
use crate::Billing;
use crate::Bucket;
use crate::Effort;
use crate::ExecutionPreferences;
use crate::ExecutionSelection;
use crate::ModelId;
use crate::Outcome;
use crate::Policy;
use crate::ProcessIdentity;
use crate::ProcessPhase;
use crate::Progress;
use crate::QuotaObservation;
use crate::StopEvidence;
use crate::Store;
use std::cell::RefCell;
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

use serde_json::json;
use std::fs;
use std::sync::{Arc, RwLock};
use std::time::Duration;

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
    root: tempfile::TempDir,
    store: Store,
    task: Task,
    assignment: Assignment,
    policy: Policy,
    observations: Vec<QuotaObservation>,
}
impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        fs::create_dir(&workspace).unwrap();
        fs::write(workspace.join("file"), "before").unwrap();
        let mut store = Store::open(&root.path().join("tasks.sqlite")).unwrap();
        let task = store
            .create_task("Observe files outside the database writer", &workspace)
            .unwrap();
        let model = ModelId {
            provider: "fixture".into(),
            account: "fixture".into(),
            product: "subscription".into(),
            model: "fixture".into(),
        };
        let assignment = Assignment {
            purpose: None,
            model: model.clone(),
            role: "implementation".into(),
            crew: None,
            selection: Some(ExecutionSelection {
                preferences: ExecutionPreferences::default(),
                effort: Effort::ModelDefined,
                reason: "storage-only fixture".into(),
            }),
            billing: Billing::Subscription,
            writes_workspace: true,
        };
        let policy = serde_json::from_value(json!({"revision":"fixture","models":[{"model":model,"allow_workspace_write":true,"limits":[{"window":"window","max_percent":90,"max_age_ms":60000}]}]})).unwrap();
        let at = store::now().unwrap();
        let observations = vec![QuotaObservation {
            bucket: Bucket {
                provider: model.provider,
                account: model.account,
                product: model.product,
                window: "window".into(),
            },
            used_percent: 10.,
            observed_ms: at,
            resets_ms: at + 60000,
            window_not_started: false,
        }];
        Self {
            root,
            store,
            task,
            assignment,
            policy,
            observations,
        }
    }
    fn admit(&mut self) -> Result<Attempt> {
        self.store.start_attempt(
            self.task.id,
            self.assignment.clone(),
            &self.policy,
            &self.observations,
            "fixture",
        )
    }
    fn other(&self) -> Store {
        let store = Store::open(&self.store.path).unwrap();
        store.db.busy_timeout(Duration::ZERO).unwrap();
        store
    }
    fn finish(&mut self, id: i64) -> Result<()> {
        self.store.finish_attempt(id, Outcome::Succeeded, stopped())
    }
    fn register(&mut self, id: i64) {
        let mut record = self.store.prepare_process(id).unwrap();
        record.leader = Some(ProcessIdentity {
            pid: 424242,
            started_seconds: 0,
            started_microseconds: 0,
        });
        record.phase = ProcessPhase::Registered;
        self.store.save_process(&record).unwrap();
    }
    fn activate(
        &mut self,
        id: i64,
        process: bool,
        submit: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        if process {
            self.store.activate_process(id, submit)
        } else {
            let state: crate::codex::CodexState = serde_json::from_value(json!({"attempt_id":id,"cli_version":"fixture","account":"fixture","plan":[],"quota":{"observations":[],"blocked_products":[]},"protocol_failed":false,"external_writers_possible":false,"background_cleaned":true,"turns_started":1,"isolation_verified":true})).unwrap();
            self.store.activate_provider_action(
                id,
                &state,
                &self.policy,
                &self.observations,
                true,
                submit,
            )
        }
    }
    fn retained(&self, id: i64) {
        let value = self.store.attempt(id).unwrap();
        store::owns_lease(&self.store.db, &value).unwrap();
        assert!(value.ended_ms.is_none());
    }
}
fn stopped() -> StopEvidence {
    StopEvidence {
        scope: crate::StopScope::AllWriters,
        provider_finished: true,
        owned_processes_stopped: true,
        external_writers_stopped: true,
        detail: "No process was spawned by this storage fixture".into(),
    }
}

#[test]
fn invalid_admission_never_starts_a_workspace_scan() {
    for mode in 0..3 {
        let mut f = Fixture::new();
        match mode {
            0 => f.assignment.selection = None,
            1 => f.policy.models[0].allow_workspace_write = false,
            _ => f.observations[0].observed_ms -= 60_001,
        }
        let _hook =
            ScanHook::during(|_| panic!("unauthorized admission inspected workspace files"));
        assert!(f.admit().is_err());
        assert!(f.store.report(f.task.id).unwrap().attempts.is_empty());
    }
}

#[test]
fn final_scan_allows_another_task_to_cancel_but_retains_its_own_lease() {
    let mut f = Fixture::new();
    let attempt = f.admit().unwrap();
    let other_workspace = f.root.path().join("other");
    fs::create_dir(&other_workspace).unwrap();
    let other = f.store.create_task("Other task", &other_workspace).unwrap();
    let other_attempt = f
        .store
        .start_attempt(
            other.id,
            f.assignment.clone(),
            &f.policy,
            &f.observations,
            "fixture",
        )
        .unwrap();
    let mut writer = f.other();
    let workspace = f.task.workspace.clone();
    let _hook = ScanHook::during(move |_| {
        writer
            .request_stop(other_attempt.id, Outcome::Cancelled)
            .unwrap();
        assert!(store::workspace_free(&writer.db, &workspace).is_err());
    });
    f.finish(attempt.id).unwrap();
    assert_eq!(
        f.store.attempt(other_attempt.id).unwrap().stop_requested,
        Some(Outcome::Cancelled)
    );
    assert!(store::owns_lease(&f.store.db, &f.store.attempt(attempt.id).unwrap()).is_err());
}

#[test]
fn cancellation_during_either_launch_scan_prevents_submission() {
    for process in [false, true] {
        let mut f = Fixture::new();
        let id = f.admit().unwrap().id;
        if process {
            f.register(id);
        }
        let mut writer = f.other();
        let _hook = ScanHook::during(move |_| writer.request_stop(id, Outcome::Cancelled).unwrap());
        assert!(f
            .activate(id, process, || panic!(
                "cancelled execution reached submission"
            ))
            .is_err());
        f.retained(id);
    }
}

#[test]
fn changed_policy_during_scan_is_checked_before_admission_or_submission() {
    for phase in [0, 1, 2] {
        let mut f = Fixture::new();
        let id = if phase == 0 { 0 } else { f.admit().unwrap().id };
        if phase == 2 {
            f.register(id);
        }
        let policy = Arc::new(RwLock::new(f.policy.clone()));
        f.store.live_policy = Some(policy.clone());
        let _hook = ScanHook::during(move |_| {
            policy.write().unwrap().models[0].allow_workspace_write = false;
        });
        if phase == 0 {
            assert!(f.admit().is_err());
        } else {
            assert!(f
                .activate(id, phase == 2, || panic!(
                    "revoked policy reached submission"
                ))
                .is_err());
            f.retained(id);
        }
    }
}

#[test]
fn cancellation_during_final_scan_wins_over_success() {
    let mut f = Fixture::new();
    let id = f.admit().unwrap().id;
    let mut writer = f.other();
    let _hook = ScanHook::during(move |_| writer.request_stop(id, Outcome::Cancelled).unwrap());
    f.finish(id).unwrap();
    assert_eq!(
        f.store.attempt(id).unwrap().outcome,
        Some(Outcome::Cancelled)
    );
    assert_eq!(
        f.store.task(f.task.id).unwrap().state,
        TaskState::Interrupted
    );
}

#[test]
fn changed_checkpoint_identity_lease_or_process_cannot_release_an_attempt() {
    for mode in 0..4 {
        let mut f = Fixture::new();
        let id = f.admit().unwrap().id;
        let writer = f.other();
        let task = f.task.clone();
        let _hook = ScanHook::after(move |_| match mode {
            0 => {
                store::save_checkpoint_record(
                    &writer.db,
                    &task,
                    None,
                    Progress::default(),
                    "replaced".into(),
                )
                .unwrap();
            }
            1 => {
                fs::rename(&task.workspace, task.workspace.with_extension("old")).unwrap();
                fs::create_dir(&task.workspace).unwrap();
            }
            2 => {
                writer
                    .db
                    .execute("DELETE FROM leases WHERE attempt_id=?1", [id])
                    .unwrap();
            }
            _ => {
                writer
                    .db
                    .execute(
                        "INSERT INTO processes VALUES(?1,?2)",
                        rusqlite::params![
                            id,
                            json!({"attempt_id":id,"phase":"Running","members":[]}).to_string()
                        ],
                    )
                    .unwrap();
            }
        });
        assert!(f.finish(id).is_err());
        assert!(f.store.attempt(id).unwrap().ended_ms.is_none());
        if mode != 2 {
            f.retained(id);
        }
    }
}

#[test]
fn admission_rejects_an_overlapping_execution_even_when_contents_match() {
    let mut f = Fixture::new();
    let mut writer = f.other();
    let other = writer
        .create_task("Same workspace", &f.task.workspace)
        .unwrap();
    let assignment = f.assignment.clone();
    let policy = f.policy.clone();
    let observations = f.observations.clone();
    let _hook = ScanHook::during(move |_| {
        let value = writer
            .start_attempt(other.id, assignment, &policy, &observations, "fixture")
            .unwrap();
        writer
            .finish_attempt(value.id, Outcome::Succeeded, stopped())
            .unwrap();
    });
    assert!(f
        .admit()
        .unwrap_err()
        .to_string()
        .contains("context changed"));
    assert!(f.store.report(f.task.id).unwrap().attempts.is_empty());
}

#[test]
fn unchanged_mtime_cannot_hide_modified_contents_at_launch() {
    for process in [false, true] {
        let mut f = Fixture::new();
        let id = f.admit().unwrap().id;
        if process {
            f.register(id);
        }
        let path = f.task.workspace.join("file");
        let modified = fs::metadata(&path).unwrap().modified().unwrap();
        let _hook = ScanHook::during(move |_| {
            fs::write(&path, "after!").unwrap();
            fs::File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_times(fs::FileTimes::new().set_modified(modified))
                .unwrap();
        });
        assert!(f
            .activate(id, process, || panic!(
                "changed contents reached submission"
            ))
            .is_err());
        f.retained(id);
    }
}

#[test]
fn checkpoints_ignore_late_events_and_unconfirmed_stop_never_scans_or_releases() {
    let mut f = Fixture::new();
    let id = f.admit().unwrap().id;
    let mut writer = f.other();
    let hook = ScanHook::during(move |_| writer.request_stop(id, Outcome::Cancelled).unwrap());
    assert!(f
        .store
        .save_checkpoint(id, 1, Progress::default())
        .unwrap()
        .is_some());
    drop(hook);
    let _hook = ScanHook::during(|_| panic!("duplicate or unconfirmed stop scanned the workspace"));
    assert!(f
        .store
        .save_checkpoint(id, 1, Progress::default())
        .unwrap()
        .is_none());
    let mut evidence = stopped();
    evidence.external_writers_stopped = false;
    f.store
        .finish_attempt(id, Outcome::Succeeded, evidence)
        .unwrap();
    assert_eq!(f.store.task(f.task.id).unwrap().state, TaskState::Blocked);
    store::owns_lease(&f.store.db, &f.store.attempt(id).unwrap()).unwrap();
    assert!(f
        .store
        .save_checkpoint(id, 2, Progress::default())
        .unwrap()
        .is_none());
}
