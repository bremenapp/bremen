#![allow(
    clippy::unwrap_used,
    reason = "Test fixtures fail immediately when setup fails."
)]

use app_core::{
    Assignment, Attempt, Billing, Bucket, CheckResult, Cost, CostBasis, Effort, EffortSupport,
    EffortUnavailableReason, ExecutionPreferences, ExecutionSelection, ModelCapabilities, ModelId,
    ModelPolicy, Outcome, Policy, Preference, Progress, QuotaLimit, QuotaObservation, StopEvidence,
    Store, Task, TaskReport, TaskState, TokenSubtotal, UnavailableEffort, Usage, Verification,
};
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Barrier};
use std::time::{SystemTime, UNIX_EPOCH};
use tempfile::TempDir;

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
}
fn model(name: &str) -> ModelId {
    ModelId {
        provider: name.into(),
        account: "account".into(),
        product: "subscription".into(),
        model: name.into(),
    }
}
fn assignment(name: &str) -> Assignment {
    Assignment {
        purpose: None,
        model: model(name),
        selection: Some(ExecutionSelection {
            preferences: ExecutionPreferences::default(),
            effort: Effort::ModelDefined,
            reason: "fixture execution selection".into(),
        }),
        role: "implementation".into(),
        crew: None,
        billing: Billing::Subscription,
        writes_workspace: true,
    }
}
fn policy() -> Policy {
    Policy {
        revision: "settings-1".into(),
        models: ["primary", "fallback"]
            .into_iter()
            .map(|name| ModelPolicy {
                model: model(name),
                allow_workspace_write: true,
                limits: vec![
                    QuotaLimit {
                        continue_until_reset: None,
                        window: "5h".into(),
                        max_percent: 90.0,
                        max_age_ms: 30_000,
                    },
                    QuotaLimit {
                        continue_until_reset: None,
                        window: "weekly".into(),
                        max_percent: 80.0,
                        max_age_ms: 30_000,
                    },
                ],
            })
            .collect(),
    }
}
fn observations() -> Vec<QuotaObservation> {
    let time = now();
    ["primary", "fallback"]
        .into_iter()
        .flat_map(|provider| {
            ["5h", "weekly"].map(|window| QuotaObservation {
                bucket: Bucket {
                    provider: provider.into(),
                    account: "account".into(),
                    product: "subscription".into(),
                    window: window.into(),
                },
                used_percent: 10.0,
                observed_ms: time,
                resets_ms: time + 100_000,
                window_not_started: false,
            })
        })
        .collect()
}
fn stopped() -> StopEvidence {
    // Represents trusted supervisor evidence, not a claim that this test spawns providers.
    StopEvidence {
        scope: app_core::StopScope::AllWriters,
        provider_finished: true,
        owned_processes_stopped: true,
        external_writers_stopped: true,
        detail: "test supervisor confirmed all writers stopped".into(),
        confirmed_by: None,
    }
}

fn tokens<'a>(report: &'a TaskReport, provider: &str) -> &'a TokenSubtotal {
    &report
        .tokens
        .iter()
        .find(|value| value.provider == provider)
        .unwrap()
        .tokens
}

#[test]
fn selection_preserves_independent_user_choices_and_rejects_unsupported_combinations() {
    let selected = model("primary");
    let catalog = vec![ModelCapabilities {
        default_effort: None,
        speeds: Default::default(),
        unavailable_speeds: Default::default(),
        unavailable_efforts: Vec::new(),
        model: selected.clone(),
        effort: EffortSupport::Levels(vec!["low".into(), "high".into()]),
    }];
    for model_choice in [Preference::Auto, Preference::Fixed(selected.clone())] {
        for effort_choice in [Preference::Auto, Preference::Fixed("high".into())] {
            let preferences = ExecutionPreferences {
                speed: Default::default(),
                model: model_choice.clone(),
                effort: effort_choice,
            };
            let resolved = ExecutionSelection::resolve(
                preferences.clone(),
                &selected,
                Effort::Level("high".into()),
                "The app selected the configured model for this task".into(),
                &catalog,
            )
            .unwrap();
            assert_eq!(resolved.preferences, preferences);
            assert_eq!(resolved.effort, Effort::Level("high".into()));
        }
    }
    for (preferences, effort) in [
        (
            ExecutionPreferences {
                speed: Default::default(),
                model: Preference::Fixed(model("fallback")),
                effort: Preference::Auto,
            },
            Effort::Level("high".into()),
        ),
        (
            ExecutionPreferences {
                speed: Default::default(),
                model: Preference::Auto,
                effort: Preference::Fixed("low".into()),
            },
            Effort::Level("high".into()),
        ),
        (
            ExecutionPreferences::default(),
            Effort::Level("unavailable".into()),
        ),
        (ExecutionPreferences::default(), Effort::ModelDefined),
    ] {
        assert!(ExecutionSelection::resolve(
            preferences,
            &selected,
            effort,
            "proposal".into(),
            &catalog
        )
        .is_err());
    }
    let model_defined = vec![ModelCapabilities {
        default_effort: None,
        speeds: Default::default(),
        unavailable_speeds: Default::default(),
        unavailable_efforts: Vec::new(),
        model: selected.clone(),
        effort: EffortSupport::ModelDefined,
    }];
    assert!(ExecutionSelection::resolve(
        ExecutionPreferences::default(),
        &selected,
        Effort::ModelDefined,
        "model defines its effort".into(),
        &model_defined
    )
    .is_ok());
    assert!(ExecutionSelection::resolve(
        ExecutionPreferences::default(),
        &selected,
        Effort::Level("high".into()),
        "proposal".into(),
        &model_defined
    )
    .is_err());
    assert!(ExecutionSelection::resolve(
        ExecutionPreferences::default(),
        &selected,
        Effort::Level("high".into()),
        "".into(),
        &catalog
    )
    .is_err());
    for invalid in [
        vec![],
        vec![catalog[0].clone(), catalog[0].clone()],
        vec![ModelCapabilities {
            default_effort: None,
            speeds: Default::default(),
            unavailable_speeds: Default::default(),
            unavailable_efforts: Vec::new(),
            model: selected.clone(),
            effort: EffortSupport::Levels(vec!["high".into(), "high".into()]),
        }],
    ] {
        assert!(ExecutionSelection::resolve(
            ExecutionPreferences::default(),
            &selected,
            Effort::Level("high".into()),
            "proposal".into(),
            &invalid
        )
        .is_err());
    }
}

#[test]
fn app_selection_survives_reopen_and_does_not_bypass_admission_policy() {
    let mut p = Project::new();
    let mut a = assignment("primary");
    a.selection = Some(
        ExecutionSelection::resolve(
            ExecutionPreferences::default(),
            &a.model,
            Effort::Level("high".into()),
            "The app selected high effort for the requested diagnosis".into(),
            &[ModelCapabilities {
                default_effort: None,
                speeds: Default::default(),
                unavailable_speeds: Default::default(),
                unavailable_efforts: Vec::new(),
                model: a.model.clone(),
                effort: EffortSupport::Levels(vec!["low".into(), "high".into()]),
            }],
        )
        .unwrap(),
    );
    let mut exhausted = observations();
    exhausted[0].used_percent = 95.;
    assert!(p
        .store
        .start_attempt(
            p.task.id,
            a.clone(),
            &policy(),
            &exhausted,
            "automatic selection"
        )
        .is_err());
    let mut paid = a.clone();
    paid.billing = Billing::Api;
    assert!(p
        .store
        .start_attempt(
            p.task.id,
            paid,
            &policy(),
            &observations(),
            "automatic selection"
        )
        .is_err());
    let mut forbidden = policy();
    forbidden.models[0].allow_workspace_write = false;
    assert!(p
        .store
        .start_attempt(
            p.task.id,
            a.clone(),
            &forbidden,
            &observations(),
            "automatic selection"
        )
        .is_err());
    let mut unconfigured = a.clone();
    unconfigured.model = model("unconfigured");
    assert!(p
        .store
        .start_attempt(
            p.task.id,
            unconfigured,
            &policy(),
            &observations(),
            "automatic selection"
        )
        .is_err());
    let mut changed = a.clone();
    changed.selection.as_mut().unwrap().preferences = ExecutionPreferences {
        speed: Default::default(),
        model: Preference::Fixed(a.model.clone()),
        effort: Preference::Fixed("high".into()),
    };
    changed.model = model("fallback");
    assert!(p
        .store
        .start_attempt(
            p.task.id,
            changed.clone(),
            &policy(),
            &observations(),
            "proposal changed a fixed model"
        )
        .unwrap_err()
        .to_string()
        .contains("fixed model"));
    changed.model = a.model.clone();
    changed.selection.as_mut().unwrap().effort = Effort::Level("low".into());
    assert!(p
        .store
        .start_attempt(
            p.task.id,
            changed,
            &policy(),
            &observations(),
            "proposal changed a fixed effort"
        )
        .unwrap_err()
        .to_string()
        .contains("fixed effort"));
    let attempt = p
        .store
        .start_attempt(
            p.task.id,
            a.clone(),
            &policy(),
            &observations(),
            "automatic selection",
        )
        .unwrap();
    drop(p.store);
    let reopened = Store::open(&p.db).unwrap();
    assert_eq!(
        reopened.attempt(attempt.id).unwrap().assignment.selection,
        a.selection
    );
    let report = reopened.report(p.task.id).unwrap();
    assert_eq!(report.attempts[0].attempt.assignment.model, a.model);
    assert_eq!(report.attempts[0].attempt.assignment.selection, a.selection);
}

#[test]
fn legacy_assignments_remain_readable_without_inventing_an_effort() {
    let mut p = Project::new();
    let attempt = p.start("primary");
    drop(p.store);
    let db = rusqlite::Connection::open(&p.db).unwrap();
    let mut old = serde_json::to_value(&attempt).unwrap();
    old["assignment"]
        .as_object_mut()
        .unwrap()
        .remove("selection");
    db.execute(
        "UPDATE attempts SET data=?1 WHERE id=?2",
        rusqlite::params![old.to_string(), attempt.id],
    )
    .unwrap();
    drop(db);
    let mut reopened = Store::open(&p.db).unwrap();
    let saved = reopened.attempt(attempt.id).unwrap();
    assert!(saved.assignment.selection.is_none());
    assert!(reopened.report(p.task.id).unwrap().attempts[0]
        .attempt
        .assignment
        .selection
        .is_none());
    let other = reopened
        .create_task("new task needs a selection", &p.workspace)
        .unwrap();
    let error = reopened
        .start_attempt(
            other.id,
            saved.assignment,
            &policy(),
            &observations(),
            "legacy data is not automatic selection",
        )
        .unwrap_err();
    assert!(error.to_string().contains("execution selection is missing"));
}
fn usage(meter: &str, model: &str, input: i64, output: i64) -> Usage {
    Usage {
        meter: meter.into(),
        model: model.into(),
        input_tokens: Some(input),
        output_tokens: Some(output),
        cached_input_tokens: Some(input / 2),
        cache_creation_input_tokens: None,
        reasoning_output_tokens: Some(0),
        cost: None,
        is_final: false,
        context_tokens: None,
        context_window: None,
    }
}
struct Project {
    _root: TempDir,
    db: PathBuf,
    workspace: PathBuf,
    store: Store,
    task: Task,
}
impl Project {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        fs::create_dir(&workspace).unwrap();
        let workspace = workspace.canonicalize().unwrap();
        fs::write(workspace.join("source.txt"), "initial").unwrap();
        let db = root.path().join("data/tasks.sqlite");
        let mut store = Store::open(&db).unwrap();
        let task = store
            .create_task("Complete the project change", &workspace)
            .unwrap();
        Self {
            _root: root,
            db,
            workspace,
            store,
            task,
        }
    }
    fn start(&mut self, name: &str) -> Attempt {
        self.store
            .start_attempt(
                self.task.id,
                assignment(name),
                &policy(),
                &observations(),
                "selected configured model",
            )
            .unwrap()
    }
    fn verification(&self, exit_code: i32) -> Verification {
        let checkpoint = self
            .store
            .handoff(self.task.id)
            .unwrap()
            .checkpoint
            .unwrap();
        Verification {
            assessment: None,
            checkpoint_id: checkpoint.id,
            workspace_revision: checkpoint.workspace_revision,
            verifier: "independent-command-runner".into(),
            checks: vec![CheckResult {
                command: vec!["project-tests".into()],
                exit_code,
            }],
        }
    }
}

#[test]
fn same_task_and_artifacts_survive_provider_handoff_and_reopen() {
    let mut p = Project::new();
    let first = p.start("primary");
    fs::write(p.workspace.join("source.txt"), "partial work").unwrap();
    let saved = p
        .store
        .save_checkpoint(
            first.id,
            1,
            Progress {
                completed: vec!["first change".into()],
                remaining: vec!["finish and test".into()],
                constraints: vec![],
            },
        )
        .unwrap()
        .unwrap();
    let mut first_usage = usage("thread-a", "primary", 100, 5);
    first_usage.is_final = true;
    p.store.record_usage(first.id, 2, first_usage).unwrap();
    p.store.request_stop(first.id, Outcome::Fallback).unwrap();
    p.store
        .finish_attempt(first.id, Outcome::Succeeded, stopped())
        .unwrap();
    drop(p.store);
    let mut store = Store::open(&p.db).unwrap();
    let handoff = store.handoff(p.task.id).unwrap();
    assert_eq!(handoff.task.workspace, p.workspace);
    assert_eq!(
        handoff.checkpoint.unwrap().progress.remaining,
        ["finish and test"]
    );
    assert_eq!(
        store.checkpoint(saved.id).unwrap().workspace_revision,
        saved.workspace_revision
    );
    let next = store
        .start_attempt(
            p.task.id,
            assignment("fallback"),
            &policy(),
            &observations(),
            "primary quota reached",
        )
        .unwrap();
    assert_eq!(
        (next.previous_attempt, next.previous_seq),
        (Some(first.id), Some(2))
    );
    assert_eq!(next.reason, "primary quota reached");
    assert_eq!(
        fs::read_to_string(p.workspace.join("source.txt")).unwrap(),
        "partial work"
    );
    fs::write(p.workspace.join("source.txt"), "completed work").unwrap();
    store
        .finish_attempt(next.id, Outcome::Succeeded, stopped())
        .unwrap();
    // Provider success alone leaves the task awaiting independent verification.
    assert_eq!(store.task(p.task.id).unwrap().state, TaskState::Waiting);
    let checkpoint = store.handoff(p.task.id).unwrap().checkpoint.unwrap();
    let verified = store
        .record_verification(
            p.task.id,
            Verification {
                assessment: None,
                checkpoint_id: checkpoint.id,
                workspace_revision: checkpoint.workspace_revision,
                verifier: "separate test runner".into(),
                checks: vec![CheckResult {
                    command: vec!["test".into()],
                    exit_code: 0,
                }],
            },
        )
        .unwrap();
    store.complete_task(p.task.id, verified).unwrap();
    assert_eq!(store.task(p.task.id).unwrap().state, TaskState::Completed);
    let report = store.report(p.task.id).unwrap();
    assert_eq!(report.attempts.len(), 2);
    assert_eq!(report.attempts[0].attempt.outcome, Some(Outcome::Fallback));
    assert_eq!(tokens(&report, "primary").input_tokens, Some(100));
    assert!(!tokens(&report, "primary").incomplete);
    assert_eq!(tokens(&report, "fallback").input_tokens, None);
    assert!(tokens(&report, "fallback").incomplete);
    assert!(report.attempts[0].usage[0].cost.is_none());
}

#[test]
fn restart_does_not_release_active_owner_or_replay_a_side_effect() {
    let mut p = Project::new();
    let first = p.start("primary");
    fs::write(p.workspace.join("source.txt"), "side effect before crash").unwrap();
    drop(p.store);
    let mut reopened = Store::open(&p.db).unwrap();
    assert!(reopened
        .start_attempt(
            p.task.id,
            assignment("fallback"),
            &policy(),
            &observations(),
            "retry"
        )
        .is_err());
    let queued = reopened
        .create_task("another queued task", &p.workspace)
        .unwrap();
    assert!(reopened
        .start_attempt(
            queued.id,
            assignment("primary"),
            &policy(),
            &observations(),
            "queued"
        )
        .is_err());
    let mut unknown = stopped();
    unknown.external_writers_stopped = false;
    assert!(reopened.reconcile_stop(first.id, unknown).is_err());
    reopened.reconcile_stop(first.id, stopped()).unwrap();
    let next = reopened
        .start_attempt(
            p.task.id,
            assignment("fallback"),
            &policy(),
            &observations(),
            "reconciled",
        )
        .unwrap();
    assert_eq!(next.previous_attempt, Some(first.id));
    assert_eq!(
        fs::read_to_string(p.workspace.join("source.txt")).unwrap(),
        "side effect before crash"
    );
}

#[test]
fn unknown_external_writers_remain_blocked_after_reopen() {
    let mut p = Project::new();
    let first = p.start("primary");
    let mut unknown = stopped();
    unknown.external_writers_stopped = false;
    p.store
        .finish_attempt(first.id, Outcome::Fallback, unknown)
        .unwrap();
    assert_eq!(p.store.task(p.task.id).unwrap().state, TaskState::Blocked);
    drop(p.store);
    let mut store = Store::open(&p.db).unwrap();
    assert!(store
        .start_attempt(
            p.task.id,
            assignment("fallback"),
            &policy(),
            &observations(),
            "retry"
        )
        .is_err());
    store.reconcile_stop(first.id, stopped()).unwrap();
    assert_eq!(store.task(p.task.id).unwrap().state, TaskState::Waiting);
    let events = store.events(p.task.id).unwrap();
    assert_eq!(
        events.iter().find(|e| e.kind == "ended").unwrap().data[1]["external_writers_stopped"],
        false
    );
    assert_eq!(events.last().unwrap().kind, "stop_reconciled");
}

#[test]
fn cancellation_is_durable_before_cleanup_and_requires_explicit_resume() {
    let mut p = Project::new();
    let first = p.start("primary");
    p.store.request_stop(first.id, Outcome::Cancelled).unwrap();
    p.store.request_stop(first.id, Outcome::Fallback).unwrap();
    drop(p.store);
    let mut store = Store::open(&p.db).unwrap();
    store.reconcile_stop(first.id, stopped()).unwrap();
    assert_eq!(store.task(p.task.id).unwrap().state, TaskState::Interrupted);
    assert_eq!(
        store.attempt(first.id).unwrap().outcome,
        Some(Outcome::Cancelled)
    );
    assert!(store
        .start_attempt(
            p.task.id,
            assignment("fallback"),
            &policy(),
            &observations(),
            "automatic retry"
        )
        .is_err());
    store.resume_task(p.task.id).unwrap();
    store
        .start_attempt(
            p.task.id,
            assignment("fallback"),
            &policy(),
            &observations(),
            "user resumed",
        )
        .unwrap();
}

#[test]
fn two_connections_cannot_assign_writers_to_the_same_workspace() {
    let mut p = Project::new();
    let second = p.store.create_task("second task", &p.workspace).unwrap();
    let barrier = Arc::new(Barrier::new(2));
    let handles: Vec<_> = [p.task.id, second.id]
        .into_iter()
        .map(|id| {
            let path = p.db.clone();
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                let mut store = Store::open(&path).unwrap();
                barrier.wait();
                store
                    .start_attempt(
                        id,
                        assignment("primary"),
                        &policy(),
                        &observations(),
                        "concurrent assignment",
                    )
                    .is_ok()
            })
        })
        .collect();
    let won: usize = handles
        .into_iter()
        .map(|h| usize::from(h.join().unwrap()))
        .sum();
    assert_eq!(won, 1);
}

#[test]
fn cumulative_usage_is_not_added_twice_and_failed_attempts_remain_reported() {
    let mut p = Project::new();
    let first = p.start("primary");
    assert!(p
        .store
        .record_usage(first.id, 1, usage("call-1", "primary", 100, 5))
        .unwrap());
    assert!(p
        .store
        .record_usage(first.id, 2, usage("call-1", "primary", 150, 8))
        .unwrap());
    assert!(!p
        .store
        .record_usage(first.id, 2, usage("call-1", "primary", 9000, 99))
        .unwrap());
    let mut final_usage = usage("call-1", "primary", 150, 8);
    final_usage.is_final = true;
    final_usage.cost = Some(Cost {
        currency: "USD".into(),
        micros: 40,
        basis: CostBasis::Estimated,
    });
    p.store.record_usage(first.id, 3, final_usage).unwrap();
    assert!(p
        .store
        .record_usage(first.id, 4, usage("call-1", "primary", 160, 9))
        .is_err());
    assert_eq!(p.store.attempt(first.id).unwrap().last_seq, 3);
    p.store
        .finish_attempt(first.id, Outcome::Failed, stopped())
        .unwrap();
    assert!(!p
        .store
        .record_usage(first.id, 99, usage("call-1", "primary", 9999, 10))
        .unwrap());
    let second = p.start("fallback");
    let mut sample = usage("call-2", "fallback", 20, 2);
    sample.is_final = true;
    p.store.record_usage(second.id, 1, sample).unwrap();
    p.store
        .finish_attempt(second.id, Outcome::Succeeded, stopped())
        .unwrap();
    let report = p.store.report(p.task.id).unwrap();
    assert_eq!(report.tokens.len(), 2);
    assert_eq!(tokens(&report, "primary").input_tokens, Some(150));
    assert_eq!(tokens(&report, "primary").output_tokens, Some(8));
    assert!(!tokens(&report, "primary").incomplete);
    assert_eq!(tokens(&report, "fallback").input_tokens, Some(20));
    assert_eq!(tokens(&report, "fallback").output_tokens, Some(2));
    assert!(!tokens(&report, "fallback").incomplete);
    assert_eq!(report.attempts[0].attempt.outcome, Some(Outcome::Failed));
    assert_eq!(
        report.attempts[0].usage[0].cost.as_ref().unwrap().basis,
        CostBasis::Estimated
    );
    assert!(report.attempts[1].usage[0].cost.is_none());
}

#[test]
fn meter_identity_regression_missing_values_and_overflow_are_not_silently_hidden() {
    let mut p = Project::new();
    let first = p.start("primary");
    p.store
        .record_usage(first.id, 1, usage("a", "primary", 10, 2))
        .unwrap();
    assert!(p
        .store
        .record_usage(first.id, 2, usage("a", "other", 20, 3))
        .is_err());
    assert!(p
        .store
        .record_usage(first.id, 2, usage("a", "primary", 9, 1))
        .is_err());
    let mut missing = usage("a", "primary", 10, 2);
    missing.input_tokens = None;
    assert!(p.store.record_usage(first.id, 2, missing).is_err());
    p.store
        .record_usage(first.id, 2, usage("b", "nested-model", i64::MAX, 3))
        .unwrap();
    assert!(p.store.report(p.task.id).is_err());
}

#[test]
fn token_subtotals_keep_each_providers_missing_or_unfinished_usage_separate() {
    let mut p = Project::new();
    let first = p.start("primary");
    let mut known = usage("known", "primary", 12, 3);
    known.is_final = true;
    p.store.record_usage(first.id, 1, known).unwrap();
    p.store
        .finish_attempt(first.id, Outcome::Succeeded, stopped())
        .unwrap();
    let second = p.start("fallback");
    let pending = p.store.report(p.task.id).unwrap();
    assert_eq!(tokens(&pending, "primary").input_tokens, Some(12));
    assert!(!tokens(&pending, "primary").incomplete);
    assert_eq!(tokens(&pending, "fallback").input_tokens, None);
    assert!(tokens(&pending, "fallback").incomplete);
    let mut partial = usage("partial", "fallback", 7, 0);
    partial.output_tokens = None;
    p.store.record_usage(second.id, 1, partial).unwrap();
    p.store
        .finish_attempt(second.id, Outcome::Failed, stopped())
        .unwrap();
    let saved = p.store.report(p.task.id).unwrap();
    assert_eq!(tokens(&saved, "primary").input_tokens, Some(12));
    assert!(!tokens(&saved, "primary").incomplete);
    assert_eq!(tokens(&saved, "fallback").input_tokens, Some(7));
    assert_eq!(tokens(&saved, "fallback").output_tokens, None);
    assert!(tokens(&saved, "fallback").incomplete);
    assert_eq!(saved.attempts[1].usage[0].input_tokens, Some(7));
}

#[test]
fn unknown_usage_is_not_zero_or_a_complete_total() {
    let mut p = Project::new();
    let first = p.start("primary");
    let unknown = p.store.report(p.task.id).unwrap();
    assert!(unknown.tokens[0].tokens.incomplete);
    assert_eq!(unknown.tokens[0].tokens.input_tokens, None);
    let mut sample = usage("meter", "primary", 0, 0);
    sample.output_tokens = None;
    sample.is_final = true;
    p.store.record_usage(first.id, 1, sample).unwrap();
    let partial = p.store.report(p.task.id).unwrap();
    assert_eq!(partial.tokens[0].tokens.input_tokens, Some(0));
    assert_eq!(partial.tokens[0].tokens.output_tokens, None);
    assert!(partial.tokens[0].tokens.incomplete);
}

#[test]
fn unobserved_file_changes_require_explicit_reconciliation() {
    let mut p = Project::new();
    let first = p.start("primary");
    p.store
        .finish_attempt(first.id, Outcome::Fallback, stopped())
        .unwrap();
    fs::write(p.workspace.join("untracked.txt"), "external edit").unwrap();
    assert!(p
        .store
        .start_attempt(
            p.task.id,
            assignment("fallback"),
            &policy(),
            &observations(),
            "retry"
        )
        .is_err());
    assert_eq!(p.store.report(p.task.id).unwrap().attempts.len(), 1);
    p.store
        .reconcile_workspace(
            p.task.id,
            Progress {
                remaining: vec!["inspect external edit".into()],
                ..Progress::default()
            },
        )
        .unwrap();
    p.start("fallback");
}

#[test]
fn verification_cannot_complete_stale_changed_or_failed_artifacts() {
    let mut p = Project::new();
    let first = p.start("primary");
    assert!(p.store.complete_task(p.task.id, 1).is_err());
    p.store
        .finish_attempt(first.id, Outcome::Succeeded, stopped())
        .unwrap();
    let passing = p
        .store
        .record_verification(p.task.id, p.verification(0))
        .unwrap();
    let failed = p
        .store
        .record_verification(p.task.id, p.verification(1))
        .unwrap();
    assert!(p.store.complete_task(p.task.id, passing).is_err());
    assert!(p.store.complete_task(p.task.id, failed).is_err());
    let passing = p
        .store
        .record_verification(p.task.id, p.verification(0))
        .unwrap();
    fs::remove_file(p.workspace.join("source.txt")).unwrap();
    assert!(p.store.complete_task(p.task.id, passing).is_err());
    let stale = p.verification(0);
    assert!(p.store.record_verification(p.task.id, stale).is_err());
    p.store
        .reconcile_workspace(p.task.id, Progress::default())
        .unwrap();
    assert!(p.store.complete_task(p.task.id, passing).is_err());
    let verified = p
        .store
        .record_verification(p.task.id, p.verification(0))
        .unwrap();
    p.store.complete_task(p.task.id, verified).unwrap();
    assert!(p
        .store
        .start_attempt(
            p.task.id,
            assignment("primary"),
            &policy(),
            &observations(),
            "duplicate completion"
        )
        .is_err());
}

#[test]
fn failed_checkpoint_transaction_keeps_owner_and_retry_history_has_no_fixed_limit() {
    let mut p = Project::new();
    let first = p.start("primary");
    let moved = p.workspace.with_extension("moved");
    fs::rename(&p.workspace, &moved).unwrap();
    assert!(p
        .store
        .finish_attempt(first.id, Outcome::Succeeded, stopped())
        .is_err());
    assert!(p.store.attempt(first.id).unwrap().ended_ms.is_none());
    assert_eq!(p.store.task(p.task.id).unwrap().state, TaskState::Running);
    fs::rename(&moved, &p.workspace).unwrap();
    p.store
        .finish_attempt(first.id, Outcome::Failed, stopped())
        .unwrap();
    for _ in 0..5 {
        let run = p.start("primary");
        p.store
            .finish_attempt(run.id, Outcome::Failed, stopped())
            .unwrap();
    }
    assert_eq!(p.store.report(p.task.id).unwrap().attempts.len(), 6);
}

#[test]
fn stale_and_duplicate_checkpoint_events_do_not_replace_progress() {
    let mut p = Project::new();
    let run = p.start("primary");
    let first = p
        .store
        .save_checkpoint(
            run.id,
            1,
            Progress {
                completed: vec!["kept".into()],
                ..Progress::default()
            },
        )
        .unwrap()
        .unwrap();
    assert!(p
        .store
        .save_checkpoint(run.id, 1, Progress::default())
        .unwrap()
        .is_none());
    p.store
        .finish_attempt(run.id, Outcome::Fallback, stopped())
        .unwrap();
    assert!(p
        .store
        .save_checkpoint(run.id, 2, Progress::default())
        .unwrap()
        .is_none());
    assert_eq!(
        p.store.checkpoint(first.id).unwrap().progress.completed,
        ["kept"]
    );
}

#[test]
fn failed_table_install_leaves_a_new_store_uninitialized() -> rusqlite::Result<()> {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("tasks.sqlite");
    let db = rusqlite::Connection::open(&path)?;
    // Force a late failure when the thread module indexes this name.
    db.execute_batch("CREATE VIEW thread_rows AS SELECT 1 AS task_id")?;
    assert!(Store::open(&path).is_err());
    for pragma in ["application_id", "user_version"] {
        assert_eq!(
            db.pragma_query_value(None, pragma, |r| r.get::<_, i64>(0))?,
            0
        );
    }
    let count: i64 = db.query_row(
        "SELECT count(*) FROM sqlite_master WHERE type='table'",
        [],
        |row| row.get(0),
    )?;
    assert_eq!(count, 0);
    db.execute_batch("DROP VIEW thread_rows")?;
    Store::open(&path).unwrap();
    Ok(())
}

#[test]
fn storage_must_not_mutate_project_or_open_foreign_databases() {
    let mut p = Project::new();
    assert!(p
        .store
        .create_task("store would be inside this workspace", p._root.path())
        .is_err());
    let foreign = p._root.path().join("foreign.sqlite");
    let connection = rusqlite::Connection::open(&foreign).unwrap();
    connection
        .execute_batch("CREATE TABLE unrelated(data TEXT); INSERT INTO unrelated VALUES('keep');")
        .unwrap();
    assert!(Store::open(&foreign).is_err());
    assert_eq!(
        connection
            .query_row("SELECT data FROM unrelated", [], |r| r.get::<_, String>(0))
            .unwrap(),
        "keep"
    );
    connection.pragma_update(None, "user_version", 99).unwrap();
    assert!(Store::open(&foreign).is_err());
}

#[test]
fn fingerprint_detects_names_deletions_and_symlinks_but_not_git_admin_changes() {
    use std::os::unix::fs::PermissionsExt;
    let p = Project::new();
    assert!(std::process::Command::new("/usr/bin/git")
        .arg("-C")
        .arg(&p.workspace)
        .args(["init", "-q"])
        .status()
        .unwrap()
        .success());
    let initial = app_core::workspace_revision(&p.workspace).unwrap();
    fs::write(
        p.workspace.join(".git/app-test-metadata"),
        "administrative change",
    )
    .unwrap();
    assert_eq!(app_core::workspace_revision(&p.workspace).unwrap(), initial);
    fs::rename(
        p.workspace.join("source.txt"),
        p.workspace.join("renamed.txt"),
    )
    .unwrap();
    assert_ne!(app_core::workspace_revision(&p.workspace).unwrap(), initial);
    std::os::unix::fs::symlink("renamed.txt", p.workspace.join("link")).unwrap();
    let linked = app_core::workspace_revision(&p.workspace).unwrap();
    fs::remove_file(p.workspace.join("link")).unwrap();
    std::os::unix::fs::symlink("missing.txt", p.workspace.join("link")).unwrap();
    assert_ne!(app_core::workspace_revision(&p.workspace).unwrap(), linked);
    let before_mode_change = app_core::workspace_revision(&p.workspace).unwrap();
    fs::set_permissions(
        p.workspace.join("renamed.txt"),
        fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    assert_ne!(
        app_core::workspace_revision(&p.workspace).unwrap(),
        before_mode_change
    );
}

#[test]
fn reported_quota_windows_account_identity_and_policy_permissions_are_enforced() {
    let mut p = Project::new();
    let mut values = observations();
    values[0].used_percent = 90.0;
    assert!(p
        .store
        .start_attempt(
            p.task.id,
            assignment("primary"),
            &policy(),
            &values,
            "limit"
        )
        .is_err());
    values[0].used_percent = 10.0;
    values[1].used_percent = 80.0;
    assert!(app_core::authorize(&policy(), &assignment("primary"), &values, now()).is_err());
    // Resetting only 5h cannot clear a weekly limit.
    values[0].resets_ms += 100_000;
    assert!(app_core::authorize(&policy(), &assignment("primary"), &values, now()).is_err());
    assert!(app_core::authorize(&policy(), &assignment("fallback"), &values, now()).is_ok());
    values = observations();
    for value in &mut values {
        value.bucket.account = "another account".into();
    }
    assert!(app_core::authorize(&policy(), &assignment("primary"), &values, now()).is_err());
    let mut api = assignment("primary");
    api.billing = Billing::Api;
    assert!(app_core::authorize(&policy(), &api, &observations(), now()).is_err());
    let mut no_write = policy();
    no_write.models[0].allow_workspace_write = false;
    assert!(
        app_core::authorize(&no_write, &assignment("primary"), &observations(), now()).is_err()
    );
    assert!(app_core::authorize(
        &policy(),
        &assignment("unconfigured"),
        &observations(),
        now()
    )
    .is_err());
    assert!(p.store.report(p.task.id).unwrap().attempts.is_empty());
}

#[test]
fn quota_observations_fail_closed_on_expiry_ambiguity_and_invalid_numbers() {
    let original = observations();
    let time = now();
    for mode in 0..7 {
        let mut values = original.clone();
        match mode {
            0 => values[0].observed_ms = time - 30_001,
            1 => values[0].observed_ms = time + 1,
            2 => values[0].resets_ms = time,
            3 => values[0].used_percent = f64::NAN,
            4 => values[0].used_percent = -1.0,
            5 => {
                values.push(values[0].clone());
            }
            _ => {
                values.retain(|value| value.bucket.provider != "primary");
            }
        }
        assert!(
            app_core::authorize(&policy(), &assignment("primary"), &values, time).is_err(),
            "mode {mode}"
        );
    }
    let mut partial = original.clone();
    partial.remove(0);
    assert!(app_core::authorize(&policy(), &assignment("primary"), &partial, time).is_ok());
    let mut invalid = policy();
    invalid.models[0].limits.clear();
    assert!(app_core::authorize(&invalid, &assignment("primary"), &original, time).is_err());
    let mut invalid = policy();
    let duplicate = invalid.models[0].limits[0].clone();
    invalid.models[0].limits.push(duplicate);
    assert!(app_core::authorize(&invalid, &assignment("primary"), &original, time).is_err());
}

#[test]
fn nested_paths_and_symlink_aliases_cannot_bypass_workspace_ownership() {
    let mut p = Project::new();
    fs::create_dir(p.workspace.join("subproject")).unwrap();
    let child = p
        .store
        .create_task("nested project", &p.workspace.join("subproject"))
        .unwrap();
    let alias = p._root.path().join("alias");
    std::os::unix::fs::symlink(&p.workspace, &alias).unwrap();
    let alias_task = p.store.create_task("same root alias", &alias).unwrap();
    let run = p.start("primary");
    for id in [child.id, alias_task.id] {
        assert!(p
            .store
            .start_attempt(
                id,
                assignment("fallback"),
                &policy(),
                &observations(),
                "overlapping writer"
            )
            .is_err());
    }
    p.store
        .finish_attempt(run.id, Outcome::Succeeded, stopped())
        .unwrap();
    p.store
        .start_attempt(
            child.id,
            assignment("fallback"),
            &policy(),
            &observations(),
            "safe nested assignment",
        )
        .unwrap();
    assert!(p
        .store
        .start_attempt(
            p.task.id,
            assignment("primary"),
            &policy(),
            &observations(),
            "parent while child active"
        )
        .is_err());
}

#[test]
fn cancellation_while_blocked_survives_later_stop_reconciliation() {
    let mut p = Project::new();
    let run = p.start("primary");
    let mut unknown = stopped();
    unknown.external_writers_stopped = false;
    p.store
        .finish_attempt(run.id, Outcome::Fallback, unknown)
        .unwrap();
    p.store.request_stop(run.id, Outcome::Cancelled).unwrap();
    drop(p.store);
    let mut store = Store::open(&p.db).unwrap();
    store.reconcile_stop(run.id, stopped()).unwrap();
    assert_eq!(store.task(p.task.id).unwrap().state, TaskState::Interrupted);
    assert!(store
        .start_attempt(
            p.task.id,
            assignment("fallback"),
            &policy(),
            &observations(),
            "automatic retry"
        )
        .is_err());
}

#[test]
fn unavailable_effort_metadata_is_compatible_and_never_authorizes_a_selection() {
    let selected = model("primary");
    let legacy =
        serde_json::json!({"model": selected, "effort": {"kind":"levels","values":["high"]}});
    let mut capability: ModelCapabilities = serde_json::from_value(legacy).unwrap();
    assert!(capability.unavailable_efforts.is_empty());
    capability.unavailable_efforts.push(UnavailableEffort {
        value: "ultra".into(),
        reason: EffortUnavailableReason::UncontrolledDelegation,
    });
    // An inconsistent caller catalog cannot promote a display-only value.
    capability.effort = EffortSupport::Levels(vec!["high".into(), "ultra".into()]);
    assert!(ExecutionSelection::resolve(
        ExecutionPreferences::default(),
        &selected,
        "ultra".into(),
        "unsupported proposal".into(),
        &[capability.clone()]
    )
    .is_err());
    assert!(ExecutionSelection::resolve(
        ExecutionPreferences::default(),
        &selected,
        "high".into(),
        "supported proposal".into(),
        &[capability]
    )
    .is_ok());
}

#[test]
fn failed_and_cancelled_attempts_without_usage_never_gain_zero_totals() {
    let mut p = Project::new();
    for outcome in [Outcome::Failed, Outcome::Cancelled] {
        let attempt = p.start("primary");
        p.store
            .finish_attempt(attempt.id, outcome, stopped())
            .unwrap();
        let report = p.store.report(p.task.id).unwrap();
        let subtotal = tokens(&report, "primary");
        assert_eq!(subtotal.input_tokens, None);
        assert_eq!(subtotal.output_tokens, None);
        assert!(subtotal.incomplete);
        assert!(report.attempts.iter().all(|a| a.usage.is_empty()));
        assert!(report.attempts.iter().all(|a| a.submitted_turns.is_none()));
        assert_eq!(
            report.attempts.last().unwrap().attempt.outcome,
            Some(outcome)
        );
    }
    assert_eq!(
        p.store.task(p.task.id).unwrap().state,
        TaskState::Interrupted
    );
}

#[test]
fn submitted_turn_counts_require_saved_evidence_and_preserve_unknown_delivery() {
    let mut p = Project::new();
    let attempt = p.start("primary");
    assert_eq!(
        p.store.report(p.task.id).unwrap().attempts[0].submitted_turns,
        None
    );
    let db = rusqlite::Connection::open(&p.db).unwrap();
    for (saved, expected) in [
        (serde_json::json!({"protocol_failed":false}), None),
        (serde_json::json!({"turns_started":2}), None),
        (
            serde_json::json!({"turns_started":0,"protocol_failed":false}),
            Some(0),
        ),
        (
            serde_json::json!({"turns_started":2,"protocol_failed":false}),
            Some(2),
        ),
        (
            serde_json::json!({"turns_started":2,"protocol_failed":true}),
            None,
        ),
    ] {
        db.execute(
            "INSERT INTO provider_states(attempt_id,data) VALUES(?1,?2)
             ON CONFLICT(attempt_id) DO UPDATE SET data=excluded.data",
            rusqlite::params![attempt.id, saved.to_string()],
        )
        .unwrap();
        assert_eq!(
            p.store.report(p.task.id).unwrap().attempts[0].submitted_turns,
            expected,
            "saved provider evidence: {saved}"
        );
    }
    p.store
        .finish_attempt(attempt.id, Outcome::Failed, stopped())
        .unwrap();
    assert_eq!(
        p.store.report(p.task.id).unwrap().attempts[0].submitted_turns,
        None
    );
}
