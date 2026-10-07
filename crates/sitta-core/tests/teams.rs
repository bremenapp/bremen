use sitta_core::*;
use std::{
    fs,
    path::PathBuf,
    sync::{Arc, Barrier},
    time::{SystemTime, UNIX_EPOCH},
};

struct Project {
    root: tempfile::TempDir,
    db: PathBuf,
    store: Store,
}
impl Project {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let db = root.path().join("tasks.sqlite");
        let store = Store::open(&db).unwrap();
        Self { root, db, store }
    }
    fn task(&mut self, name: &str, team: Option<i64>) -> Task {
        let workspace = self.root.path().join(name);
        fs::create_dir(&workspace).unwrap();
        fs::write(workspace.join("source.txt"), "source\n").unwrap();
        self.store
            .create_task_with_team(name, &workspace, team)
            .unwrap()
    }
    fn reopen(&mut self) {
        self.store = Store::open(&self.db).unwrap();
    }
}
fn model(name: &str) -> ModelId {
    ModelId {
        provider: name.into(),
        account: "fixture".into(),
        product: "subscription".into(),
        model: name.into(),
    }
}
fn catalog() -> Vec<ModelCapabilities> {
    vec![
        ModelCapabilities {
            model: model("a"),
            effort: EffortSupport::Levels(vec!["low".into(), "high".into()]),
        },
        ModelCapabilities {
            model: model("b"),
            effort: EffortSupport::ModelDefined,
        },
    ]
}
fn proposal(name: &str) -> Assignment {
    Assignment {
        model: model(name),
        role: "implementation".into(),
        team: None,
        selection: Some(ExecutionSelection {
            preferences: ExecutionPreferences::default(),
            effort: if name == "b" {
                Effort::ModelDefined
            } else {
                Effort::Level("high".into())
            },
            reason: "fixture proposal".into(),
        }),
        billing: Billing::Subscription,
        writes_workspace: true,
    }
}
fn config(name: &str, chosen: &str) -> TeamConfig {
    with_function(
        TeamConfig::recommended(
            name,
            &[TeamRecommendation {
                target: RecommendationTarget::Team,
                model: model(chosen),
                effort: proposal(chosen).selection.unwrap().effort,
            }],
            &catalog(),
        )
        .unwrap(),
        ExecutionOverrides::default(),
    )
}
/// The starter team has no functions; add a user-defined one to every role.
fn with_function(mut config: TeamConfig, execution: ExecutionOverrides) -> TeamConfig {
    config.functions.push(TeamFunction {
        id: "clarify".into(),
        name: "Clarify".into(),
        instructions: "Clarify the request when needed.".into(),
        execution: Some(execution),
    });
    for role in &mut config.roles {
        role.functions.push("clarify".into());
    }
    config
}
fn policy() -> Policy {
    Policy {
        revision: "fixture".into(),
        models: ["a", "b"]
            .into_iter()
            .map(|name| ModelPolicy {
                model: model(name),
                allow_workspace_write: true,
                limits: vec![QuotaLimit {
                    window: "weekly".into(),
                    max_percent: 80.,
                    max_age_ms: 60_000,
                }],
            })
            .collect(),
    }
}
fn observations() -> Vec<QuotaObservation> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    ["a", "b"]
        .into_iter()
        .map(|name| QuotaObservation {
            bucket: Bucket {
                provider: name.into(),
                account: "fixture".into(),
                product: "subscription".into(),
                window: "weekly".into(),
            },
            used_percent: 10.,
            observed_ms: now,
            resets_ms: now + 120_000,
            window_not_started: false,
        })
        .collect()
}
fn stopped() -> StopEvidence {
    StopEvidence {
        provider_finished: true,
        owned_processes_stopped: true,
        external_writers_stopped: true,
        detail: "fixture never launches a provider".into(),
    }
}
fn start(store: &mut Store, task: i64, proposal: Assignment) -> anyhow::Result<Attempt> {
    store.start_attempt(task, proposal, &policy(), &observations(), "team test")
}

#[test]
fn initial_team_recommendations_and_user_edits_are_independent() {
    let mut p = Project::new();
    let initial = p.store.default_team().unwrap();
    assert_eq!(p.store.teams().unwrap(), vec![initial.clone()]);
    assert_eq!(initial.config.preferences, ExecutionPreferences::default());
    assert!(initial
        .config
        .roles
        .iter()
        .any(|r| r.id == "implementation"));
    let recommended = TeamConfig::recommended(
        "App",
        &[
            TeamRecommendation {
                target: RecommendationTarget::Team,
                model: model("a"),
                effort: Effort::Level("low".into()),
            },
            TeamRecommendation {
                target: RecommendationTarget::Role("implementation".into()),
                model: model("a"),
                effort: Effort::Level("high".into()),
            },
        ],
        &catalog(),
    )
    .unwrap();
    let recommended = with_function(
        recommended,
        ExecutionOverrides {
            model: Some(Preference::Fixed(model("b"))),
            effort: Some(Preference::Fixed(Effort::ModelDefined)),
            fallbacks: None,
        },
    );
    let team = p.store.create_team(recommended).unwrap();
    let task = p.task("app", Some(team.reference.id));
    let primary = p
        .store
        .resolve_team_assignment(task.id, proposal("a"), None, None, &catalog())
        .unwrap();
    assert_eq!(
        primary.selection.unwrap().preferences.effort,
        Preference::Fixed("high".into())
    );
    let align = p
        .store
        .resolve_team_assignment(
            task.id,
            proposal("b"),
            Some("clarify".into()),
            None,
            &catalog(),
        )
        .unwrap();
    assert_eq!(align.selection.unwrap().effort, Effort::ModelDefined);
    let copy = p.store.copy_team(team.reference, "My team").unwrap();
    let mut edited = copy.config;
    edited.roles.retain(|role| role.id != "verification");
    edited.roles.push(TeamRole {
        kind: RoleKind::Review,
        required: false,
        id: "custom-review".into(),
        name: "내 리뷰".into(),
        instructions: "Review API behavior".into(),
        execution: ExecutionOverrides::default(),
        functions: vec!["clarify".into()],
    });
    let saved = p.store.update_team(copy.reference, edited.clone()).unwrap();
    assert_eq!(saved.config, edited);
    assert_eq!(p.store.team_revision(team.reference).unwrap(), team);
    assert_eq!(p.store.default_team().unwrap(), initial);
    p.reopen();
    assert_eq!(
        p.store.team_revision(saved.reference).unwrap().config,
        edited
    );
    assert_eq!(p.store.report(task.id).unwrap().attempts.len(), 0);
    let custom = p.task("custom-role", Some(saved.reference.id));
    let mut requested = proposal("a");
    requested.role = "custom-review".into();
    requested.writes_workspace = false;
    requested.selection.as_mut().unwrap().effort = Effort::Level("low".into());
    let run = start(&mut p.store, custom.id, requested).unwrap();
    assert_eq!(run.assignment.role, "custom-review");
}

#[test]
fn invalid_recommendations_and_dangling_configuration_are_rejected() {
    let mut p = Project::new();
    for recommendation in [
        TeamRecommendation {
            target: RecommendationTarget::Team,
            model: model("missing"),
            effort: Effort::ModelDefined,
        },
        TeamRecommendation {
            target: RecommendationTarget::Role("missing".into()),
            model: model("a"),
            effort: Effort::Level("high".into()),
        },
        TeamRecommendation {
            target: RecommendationTarget::Team,
            model: model("b"),
            effort: Effort::Level("high".into()),
        },
    ] {
        assert!(TeamConfig::recommended("invalid", &[recommendation], &catalog()).is_err());
    }
    let original = p.store.default_team().unwrap();
    let mut duplicate = original.config.clone();
    duplicate.roles.push(duplicate.roles[0].clone());
    let mut dangling = original.config.clone();
    dangling.roles[0].functions.push("missing".into());
    let mut orchestrator = original.config.clone();
    orchestrator.orchestrator = Some("missing".into());
    let mut empty_model = original.config.clone();
    empty_model.preferences.model = Preference::Fixed(model(""));
    for invalid in [duplicate, dangling, orchestrator, empty_model] {
        assert!(p.store.create_team(invalid.clone()).is_err());
        assert!(p.store.update_team(original.reference, invalid).is_err());
    }
    assert_eq!(p.store.teams().unwrap(), vec![original]);
}

#[test]
fn minimum_team_default_selection_and_optimistic_edits_survive_reopen() {
    let mut p = Project::new();
    let first = p.store.default_team().unwrap();
    assert!(p.store.delete_team(first.reference, None).is_err());
    let second = p.store.create_team(config("Second", "b")).unwrap();
    let explicit = p.task("explicit", Some(second.reference.id));
    let implicit = p.task("implicit", None);
    assert_eq!(explicit.team, Some(second.reference));
    assert_eq!(implicit.team, Some(first.reference));
    assert_eq!(p.store.default_team().unwrap(), first);
    p.store.set_default_team(second.reference.id).unwrap();
    let mut update = second.config.clone();
    update.name = "Renamed".into();
    let current = p.store.update_team(second.reference, update).unwrap();
    assert!(p
        .store
        .update_team(second.reference, second.config.clone())
        .is_err());
    assert!(p
        .store
        .delete_team(second.reference, Some(first.reference.id))
        .is_err());
    assert!(p.store.delete_team(current.reference, None).is_err());
    assert!(p.store.delete_team(current.reference, Some(-1)).is_err());
    p.store
        .delete_team(current.reference, Some(first.reference.id))
        .unwrap();
    p.reopen();
    assert_eq!(p.store.default_team().unwrap(), first);
    assert_eq!(
        p.store.task(explicit.id).unwrap().team,
        Some(second.reference)
    );
    assert_eq!(p.store.team_revision(second.reference).unwrap(), second);
    assert!(p.store.set_default_team(second.reference.id).is_err());
    assert!(p
        .store
        .select_task_team(implicit.id, second.reference.id)
        .is_err());
    assert_eq!(p.task("new-default", None).team, Some(first.reference));
}

#[test]
fn concurrent_deletions_cannot_remove_the_last_team_or_its_default() {
    let mut p = Project::new();
    let first = p.store.default_team().unwrap();
    let second = p.store.copy_team(first.reference, "Second").unwrap();
    let gate = Arc::new(Barrier::new(2));
    let workers: Vec<_> = [
        (first.reference, Some(second.reference.id)),
        (second.reference, None),
    ]
    .into_iter()
    .map(|(reference, replacement)| {
        let db = p.db.clone();
        let gate = gate.clone();
        std::thread::spawn(move || {
            let mut store = Store::open(&db).unwrap();
            gate.wait();
            store.delete_team(reference, replacement).is_ok()
        })
    })
    .collect();
    let succeeded = workers
        .into_iter()
        .map(|worker| worker.join().unwrap())
        .filter(|value| *value)
        .count();
    assert_eq!(succeeded, 1);
    p.reopen();
    assert_eq!(
        p.store.teams().unwrap(),
        vec![p.store.default_team().unwrap()]
    );
}

#[test]
fn two_teams_admit_their_own_settings_and_keep_pinned_history_after_edit_and_delete() {
    let mut p = Project::new();
    let a = p.store.create_team(config("A", "a")).unwrap();
    let b = p.store.create_team(config("B", "b")).unwrap();
    let task_a = p.task("task-a", Some(a.reference.id));
    let task_b = p.task("task-b", Some(b.reference.id));
    assert!(start(&mut p.store, task_a.id, proposal("b")).is_err());
    assert!(start(&mut p.store, task_b.id, proposal("a")).is_err());
    let run_a = start(&mut p.store, task_a.id, proposal("a")).unwrap();
    let run_b = start(&mut p.store, task_b.id, proposal("b")).unwrap();
    assert_eq!(run_a.assignment.team.as_ref().unwrap().team, a.reference);
    assert_eq!(
        run_b.assignment.selection.as_ref().unwrap().effort,
        Effort::ModelDefined
    );
    assert_eq!(
        run_a.assignment.selection.as_ref().unwrap().preferences,
        a.config.preferences
    );
    let changed = p
        .store
        .update_team(a.reference, config("A now uses B", "b"))
        .unwrap();
    p.store.delete_team(b.reference, None).unwrap();
    assert!(p.store.select_task_team(task_a.id, a.reference.id).is_err());
    p.store
        .finish_attempt(run_a.id, Outcome::Succeeded, stopped())
        .unwrap();
    p.store
        .finish_attempt(run_b.id, Outcome::Succeeded, stopped())
        .unwrap();
    p.reopen();
    assert_eq!(p.store.handoff(task_a.id).unwrap().team.unwrap(), a);
    assert_eq!(p.store.handoff(task_b.id).unwrap().team.unwrap(), b);
    assert_eq!(
        p.store.report(task_a.id).unwrap().attempts[0]
            .attempt
            .assignment
            .team
            .as_ref()
            .unwrap()
            .team,
        a.reference
    );
    let resumed = start(&mut p.store, task_b.id, proposal("b")).unwrap();
    p.store
        .finish_attempt(resumed.id, Outcome::Succeeded, stopped())
        .unwrap();
    let task_new = p.task("new-a", Some(a.reference.id));
    assert_eq!(task_new.team, Some(changed.reference));
    assert!(start(&mut p.store, task_new.id, proposal("a")).is_err());
    assert!(start(&mut p.store, task_new.id, proposal("b")).is_ok());
}

#[test]
fn inheritance_explicit_auto_and_configured_fallbacks_are_enforced_at_admission() {
    let mut p = Project::new();
    let mut cfg = config("Inheritance", "a");
    cfg.fallbacks.push(TeamFallback {
        id: "other".into(),
        model: model("b"),
        effort: Preference::Sitta,
    });
    let role = cfg
        .roles
        .iter_mut()
        .find(|role| role.id == "implementation")
        .unwrap();
    role.execution.effort = Some(Preference::Fixed("low".into()));
    cfg.functions
        .iter_mut()
        .find(|function| function.id == "clarify")
        .unwrap()
        .execution
        .as_mut()
        .unwrap()
        .effort = Some(Preference::Fixed("high".into()));
    let team = p.store.create_team(cfg).unwrap();
    let task = p.task("inheritance", Some(team.reference.id));
    assert!(start(&mut p.store, task.id, proposal("a")).is_err());
    let align = p
        .store
        .resolve_team_assignment(
            task.id,
            proposal("a"),
            Some("clarify".into()),
            None,
            &catalog(),
        )
        .unwrap();
    let run = start(&mut p.store, task.id, align).unwrap();
    assert_eq!(
        run.assignment.selection.unwrap().preferences.effort,
        Preference::Fixed("high".into())
    );
    p.store
        .finish_attempt(run.id, Outcome::Fallback, stopped())
        .unwrap();
    assert!(p
        .store
        .resolve_team_assignment(
            task.id,
            proposal("b"),
            None,
            Some("invented".into()),
            &catalog()
        )
        .is_err());
    assert!(start(&mut p.store, task.id, proposal("b")).is_err());
    let alternative = p
        .store
        .resolve_team_assignment(
            task.id,
            proposal("b"),
            None,
            Some("other".into()),
            &catalog(),
        )
        .unwrap();
    let run = start(&mut p.store, task.id, alternative).unwrap();
    assert_eq!(
        run.assignment.team.unwrap().fallback.as_deref(),
        Some("other")
    );
    p.store
        .finish_attempt(run.id, Outcome::Succeeded, stopped())
        .unwrap();
    let mut cfg = team.config;
    let role = cfg
        .roles
        .iter_mut()
        .find(|role| role.id == "implementation")
        .unwrap();
    role.execution.model = Some(Preference::Sitta);
    role.execution.effort = Some(Preference::Sitta);
    role.execution.fallbacks = Some(vec![]);
    let changed = p.store.update_team(team.reference, cfg).unwrap();
    p.store
        .select_task_team(task.id, changed.reference.id)
        .unwrap();
    assert!(p
        .store
        .resolve_team_assignment(
            task.id,
            proposal("b"),
            None,
            Some("other".into()),
            &catalog()
        )
        .is_err());
    let automatic = p
        .store
        .resolve_team_assignment(task.id, proposal("b"), None, None, &catalog())
        .unwrap();
    assert_eq!(
        automatic.selection.as_ref().unwrap().preferences,
        ExecutionPreferences::default()
    );
    assert!(start(&mut p.store, task.id, automatic).is_ok());
}

#[test]
fn changed_team_context_unknown_roles_and_disabled_functions_cannot_be_spoofed() {
    let mut p = Project::new();
    let mut cfg = config("A", "a");
    cfg.functions.push(TeamFunction {
        id: "local".into(),
        name: "Local".into(),
        instructions: "No model".into(),
        execution: None,
    });
    cfg.roles
        .iter_mut()
        .find(|role| role.id == "implementation")
        .unwrap()
        .functions
        .push("local".into());
    let team = p.store.create_team(cfg).unwrap();
    let task = p.task("context", Some(team.reference.id));
    let prepared = p
        .store
        .resolve_team_assignment(task.id, proposal("a"), None, None, &catalog())
        .unwrap();
    for function in ["local", "missing"] {
        assert!(p
            .store
            .resolve_team_assignment(
                task.id,
                proposal("a"),
                Some(function.into()),
                None,
                &catalog()
            )
            .is_err());
    }
    let mut invalid = proposal("a");
    invalid.role = "not-in-this-team".into();
    assert!(start(&mut p.store, task.id, invalid).is_err());
    let mut cfg = team.config;
    cfg.roles
        .iter_mut()
        .find(|role| role.id == "implementation")
        .unwrap()
        .functions
        .clear();
    let edited = p.store.update_team(team.reference, cfg).unwrap();
    p.store
        .select_task_team(task.id, edited.reference.id)
        .unwrap();
    assert!(start(&mut p.store, task.id, prepared).is_err());
    assert!(p
        .store
        .resolve_team_assignment(
            task.id,
            proposal("a"),
            Some("clarify".into()),
            None,
            &catalog()
        )
        .is_err());
    let other = p.store.default_team().unwrap();
    let mut invalid = proposal("a");
    invalid.team = Some(TeamExecution {
        team: other.reference,
        function: None,
        fallback: None,
    });
    assert!(start(&mut p.store, task.id, invalid).is_err());
    let mut invalid = proposal("b");
    invalid.selection.as_mut().unwrap().preferences = ExecutionPreferences::default();
    assert!(start(&mut p.store, task.id, invalid).is_err());
    assert!(p.store.report(task.id).unwrap().attempts.is_empty());
}

#[test]
fn team_selection_keeps_progress_and_cancellation_and_invalidates_old_verification() {
    let mut p = Project::new();
    let task = p.task("switch", None);
    let other = p.store.create_team(config("B", "b")).unwrap();
    let run = start(&mut p.store, task.id, proposal("a")).unwrap();
    assert!(p
        .store
        .select_task_team(task.id, other.reference.id)
        .is_err());
    let progress = Progress {
        completed: vec!["source inspected".into()],
        remaining: vec!["finish request".into()],
        constraints: vec![],
    };
    p.store.save_checkpoint(run.id, 1, progress).unwrap();
    p.store
        .finish_attempt(run.id, Outcome::Succeeded, stopped())
        .unwrap();
    let before = p.store.handoff(task.id).unwrap();
    let checkpoint = before.checkpoint.unwrap();
    let verified = p
        .store
        .record_verification(
            task.id,
            Verification {
                assessment: None,
                checkpoint_id: checkpoint.id,
                workspace_revision: checkpoint.workspace_revision.clone(),
                verifier: "fixture".into(),
                checks: vec![CheckResult {
                    command: vec!["independent-check".into()],
                    exit_code: 0,
                }],
            },
        )
        .unwrap();
    fs::write(task.workspace.join("source.txt"), "external edit\n").unwrap();
    assert!(p
        .store
        .select_task_team(task.id, other.reference.id)
        .is_err());
    assert_eq!(p.store.task(task.id).unwrap().team, task.team);
    fs::write(task.workspace.join("source.txt"), "source\n").unwrap();
    p.store
        .select_task_team(task.id, other.reference.id)
        .unwrap();
    let after = p.store.handoff(task.id).unwrap().checkpoint.unwrap();
    assert_eq!(after.progress.completed, checkpoint.progress.completed);
    assert_eq!(after.workspace_revision, checkpoint.workspace_revision);
    assert_eq!(after.team, Some(other.reference));
    assert!(p.store.complete_task(task.id, verified).is_err());
    let run = start(&mut p.store, task.id, proposal("b")).unwrap();
    p.store.request_stop(run.id, Outcome::Cancelled).unwrap();
    p.store
        .finish_attempt(run.id, Outcome::Cancelled, stopped())
        .unwrap();
    let initial = p.store.default_team().unwrap();
    p.store
        .select_task_team(task.id, initial.reference.id)
        .unwrap();
    assert_eq!(p.store.task(task.id).unwrap().state, TaskState::Interrupted);
    assert!(start(&mut p.store, task.id, proposal("a")).is_err());
    p.store.resume_task(task.id).unwrap();
    assert!(start(&mut p.store, task.id, proposal("a")).is_ok());
}

#[test]
fn team_preferences_do_not_bypass_quota_paid_billing_or_unconfirmed_cleanup() {
    let mut p = Project::new();
    let task = p.task("policies", None);
    let mut exhausted = observations();
    exhausted[0].used_percent = 90.;
    assert!(p
        .store
        .start_attempt(task.id, proposal("a"), &policy(), &exhausted, "quota")
        .is_err());
    let mut paid = proposal("a");
    paid.billing = Billing::Api;
    assert!(start(&mut p.store, task.id, paid).is_err());
    let run = start(&mut p.store, task.id, proposal("a")).unwrap();
    let mut uncertain = stopped();
    uncertain.external_writers_stopped = false;
    p.store
        .finish_attempt(run.id, Outcome::Failed, uncertain)
        .unwrap();
    let other = p.store.create_team(config("B", "b")).unwrap();
    assert!(p
        .store
        .select_task_team(task.id, other.reference.id)
        .is_err());
    assert!(start(&mut p.store, task.id, proposal("b")).is_err());
}

#[test]
fn explicit_choices_can_narrow_automatic_team_settings_but_never_relax_fixed_choices() {
    let mut p = Project::new();
    let task = p.task("explicit-choice", None);
    let mut chosen = proposal("a");
    chosen.selection.as_mut().unwrap().preferences = ExecutionPreferences {
        model: Preference::Fixed(model("a")),
        effort: Preference::Fixed("high".into()),
    };
    let expected = chosen.selection.as_ref().unwrap().preferences.clone();
    let run = start(&mut p.store, task.id, chosen).unwrap();
    assert_eq!(run.assignment.selection.unwrap().preferences, expected);
    p.store
        .finish_attempt(run.id, Outcome::Succeeded, stopped())
        .unwrap();
    let team = p.store.create_team(config("Fixed B", "b")).unwrap();
    p.store
        .select_task_team(task.id, team.reference.id)
        .unwrap();
    let mut wrong = proposal("a");
    wrong.selection.as_mut().unwrap().preferences = expected;
    assert!(start(&mut p.store, task.id, wrong).is_err());
}

#[test]
fn v8_upgrade_preserves_unbound_history_without_inventing_team_settings() {
    let mut p = Project::new();
    let task = p.task("legacy", None);
    let run = start(&mut p.store, task.id, proposal("a")).unwrap();
    p.store
        .finish_attempt(run.id, Outcome::Succeeded, stopped())
        .unwrap();
    let db = rusqlite::Connection::open(&p.db).unwrap();
    db.execute_batch("DROP TABLE agent_tools; DROP TABLE task_plans; DROP TABLE orchestrations; DROP TABLE task_teams; DROP TABLE team_default; DROP TABLE team_revisions; DROP TABLE teams;
        UPDATE attempts SET data=json_remove(data,'$.assignment.team');
        UPDATE checkpoints SET data=json_remove(data,'$.team'); DROP TABLE task_trash; DROP TRIGGER task_sequence_insert; DROP TABLE task_sequence; DROP TABLE timeline_entries; DROP TABLE timeline_heads; DROP TABLE timeline_meta; DROP TABLE user_messages; DROP TABLE publications; PRAGMA user_version=8;").unwrap();
    let original: String = db
        .query_row("SELECT data FROM attempts WHERE id=?1", [run.id], |r| {
            r.get(0)
        })
        .unwrap();
    p.reopen();
    assert_eq!(p.store.teams().unwrap().len(), 1);
    assert!(p.store.task(task.id).unwrap().team.is_none());
    assert!(p.store.attempt(run.id).unwrap().assignment.team.is_none());
    assert!(p.store.handoff(task.id).unwrap().team.is_none());
    let retained: String = db
        .query_row("SELECT data FROM attempts WHERE id=?1", [run.id], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(retained, original);
    let selected = p.store.default_team().unwrap();
    p.store
        .select_task_team(task.id, selected.reference.id)
        .unwrap();
    let next = start(&mut p.store, task.id, proposal("a")).unwrap();
    assert_eq!(next.assignment.team.unwrap().team, selected.reference);
    assert!(p.store.attempt(run.id).unwrap().assignment.team.is_none());
}

#[test]
fn concrete_model_defined_effort_and_legacy_fixed_levels_survive_reopen() {
    let mut p = Project::new();
    let concrete = p.store.create_team(config("Model-defined", "b")).unwrap();
    assert_eq!(
        concrete
            .config
            .configured_execution("implementation", None, None)
            .unwrap(),
        (model("b"), Effort::ModelDefined)
    );
    let levels = p.store.create_team(config("Levels", "a")).unwrap();
    let db = rusqlite::Connection::open(&p.db).unwrap();
    db.execute("UPDATE team_revisions SET data=json_set(data,'$.preferences.effort.value','high') WHERE team_id=?1", [levels.reference.id]).unwrap();
    let before: String = db
        .query_row(
            "SELECT data FROM team_revisions WHERE team_id=?1",
            [levels.reference.id],
            |r| r.get(0),
        )
        .unwrap();
    p.reopen();
    let historical = p.store.team_revision(levels.reference).unwrap();
    assert_eq!(
        historical
            .config
            .configured_execution("implementation", None, None)
            .unwrap(),
        (model("a"), Effort::Level("high".into()))
    );
    assert_eq!(
        db.query_row(
            "SELECT data FROM team_revisions WHERE team_id=?1",
            [levels.reference.id],
            |r| r.get::<_, String>(0)
        )
        .unwrap(),
        before
    );
    let mut edited = historical.config;
    edited.name = "User name retained with concrete execution".into();
    let updated = p.store.update_team(levels.reference, edited).unwrap();
    assert_eq!(
        updated
            .config
            .configured_execution("implementation", None, None)
            .unwrap(),
        (model("a"), Effort::Level("high".into()))
    );
    assert_eq!(p.store.team_revision(concrete.reference).unwrap(), concrete);
    assert!(p
        .store
        .default_team()
        .unwrap()
        .config
        .configured_execution("orchestrator", None, None)
        .is_err());
}

fn candidate(name: &str, effort: Effort) -> RecommendedModel {
    RecommendedModel {
        provider: name.into(),
        product: "subscription".into(),
        model: name.into(),
        effort,
    }
}

fn recommendation_set(version: &str, implementation: &str) -> RecommendationSet {
    let high = || Effort::Level("high".into());
    RecommendationSet {
        id: "fixture".into(),
        version: version.into(),
        goals: vec![GoalRecommendation {
            goal: TeamGoal::Balanced,
            targets: vec![
                RecommendedTarget {
                    target: RecommendationTarget::Role("orchestrator".into()),
                    // An unconnected provider is skipped in favour of the next candidate.
                    candidates: vec![candidate("unconnected", high()), candidate("a", high())],
                },
                RecommendedTarget {
                    target: RecommendationTarget::Role("implementation".into()),
                    candidates: vec![if implementation == "b" {
                        candidate("b", Effort::ModelDefined)
                    } else {
                        candidate("a", Effort::Level(implementation.into()))
                    }],
                },
                RecommendedTarget {
                    target: RecommendationTarget::Role("verification".into()),
                    candidates: vec![candidate("unconnected", high())],
                },
            ],
        }],
    }
}

#[test]
fn starter_roles_separate_read_only_work_from_review() {
    let p = Project::new();
    let config = p.store.default_team().unwrap().config;
    let kinds: Vec<_> = config
        .roles
        .iter()
        .map(|r| (r.id.as_str(), r.kind))
        .collect();
    assert_eq!(
        kinds,
        vec![
            ("orchestrator", RoleKind::Work),
            ("explore", RoleKind::ReadOnly),
            ("implementation", RoleKind::Work),
            ("verification", RoleKind::Review),
        ]
    );
    assert!(config.functions.is_empty());
    assert_eq!(config.orchestrator.as_deref(), Some("orchestrator"));
}

#[test]
fn read_only_roles_cannot_be_assigned_workspace_writes() {
    let mut p = Project::new();
    let team = p.store.create_team(config("Read only", "a")).unwrap();
    let task = p.task("read-only", Some(team.reference.id));
    let mut writing = proposal("a");
    writing.role = "explore".into();
    let error = start(&mut p.store, task.id, writing.clone()).unwrap_err();
    assert!(error.to_string().contains("cannot write the workspace"));
    writing.writes_workspace = false;
    assert_eq!(
        start(&mut p.store, task.id, writing)
            .unwrap()
            .assignment
            .role,
        "explore"
    );
}

#[test]
fn recommendation_sets_fill_only_connected_targets_and_track_user_edits() {
    let set = recommendation_set("2026.10", "high");
    let (config, unavailable) =
        TeamConfig::from_recommendation("Balanced", &set, TeamGoal::Balanced, &catalog()).unwrap();
    assert_eq!(
        unavailable,
        vec![RecommendationTarget::Role("verification".into())]
    );
    let lead = RecommendationTarget::Role("orchestrator".into());
    let implementation = RecommendationTarget::Role("implementation".into());
    assert!(config.follows_recommendation(&lead));
    assert!(config.follows_recommendation(&implementation));
    assert_eq!(
        config
            .configured_execution("orchestrator", None, None)
            .unwrap()
            .0,
        model("a")
    );
    // Unavailable targets stay unset rather than receiving another model.
    assert!(config
        .roles
        .iter()
        .find(|r| r.id == "verification")
        .unwrap()
        .execution
        .model
        .is_none());

    let mut edited = config.clone();
    edited
        .roles
        .iter_mut()
        .find(|r| r.id == "implementation")
        .unwrap()
        .execution
        .effort = Some(Preference::Fixed("low".into()));
    assert!(!edited.follows_recommendation(&implementation));
    assert!(edited.follows_recommendation(&lead));
    assert!(
        TeamConfig::from_recommendation("Missing goal", &set, TeamGoal::Economy, &catalog())
            .is_err()
    );
}

#[test]
fn newer_recommendations_are_compared_and_applied_per_target() {
    let mut p = Project::new();
    let old = recommendation_set("2026.10", "high");
    let (config, _) =
        TeamConfig::from_recommendation("Balanced", &old, TeamGoal::Balanced, &catalog()).unwrap();
    let team = p.store.create_team(config).unwrap();
    let task = p.task("pinned", Some(team.reference.id));
    let newer = recommendation_set("2026.11", "b");
    let implementation = RecommendationTarget::Role("implementation".into());
    let changes = team
        .config
        .recommendation_changes(&newer, TeamGoal::Balanced, &catalog())
        .unwrap();
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].target, implementation);
    assert!(changes[0].follows);
    assert_eq!(changes[0].next.as_ref().unwrap().model, model("b"));

    // Applying nothing changes no saved value; applying the target does.
    let untouched = team
        .config
        .apply_recommendation(&newer, TeamGoal::Balanced, &catalog(), &[])
        .unwrap();
    assert_eq!(untouched.roles, team.config.roles);
    let applied = team
        .config
        .apply_recommendation(
            &newer,
            TeamGoal::Balanced,
            &catalog(),
            std::slice::from_ref(&implementation),
        )
        .unwrap();
    assert_eq!(
        applied
            .configured_execution("implementation", None, None)
            .unwrap(),
        (model("b"), Effort::ModelDefined)
    );
    assert!(applied.follows_recommendation(&implementation));
    assert_eq!(applied.origin.as_ref().unwrap().version, "2026.11");
    assert!(applied
        .apply_recommendation(
            &newer,
            TeamGoal::Balanced,
            &catalog(),
            &[RecommendationTarget::Role("verification".into())],
        )
        .is_err());

    let saved = p.store.update_team(team.reference, applied).unwrap();
    // The task created earlier keeps the revision it was pinned to.
    assert_eq!(p.store.task(task.id).unwrap().team, Some(team.reference));
    p.reopen();
    assert_eq!(
        p.store
            .team_revision(saved.reference)
            .unwrap()
            .config
            .origin,
        saved.config.origin
    );
}

#[test]
fn read_only_roles_request_read_only_work() {
    let mut p = Project::new();
    let team = p.store.create_team(config("Purposes", "a")).unwrap();
    for (role, purpose) in [
        ("explore", orchestration::Purpose::ReadOnly),
        ("verification", orchestration::Purpose::Review),
        ("implementation", orchestration::Purpose::Work),
    ] {
        let request =
            orchestration::ModelRequest::configured(&team, role, None, "Do the work", "test")
                .unwrap();
        assert_eq!(request.purpose, purpose, "{role}");
    }
}
