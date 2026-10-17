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
            speeds: Default::default(),
            unavailable_speeds: Default::default(),
            unavailable_efforts: Vec::new(),
            model: model("a"),
            effort: EffortSupport::Levels(vec!["low".into(), "high".into()]),
        },
        ModelCapabilities {
            speeds: Default::default(),
            unavailable_speeds: Default::default(),
            unavailable_efforts: Vec::new(),
            model: model("b"),
            effort: EffortSupport::ModelDefined,
        },
    ]
}
fn proposal(name: &str) -> Assignment {
    Assignment {
        purpose: None,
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
fn config(name: &str, chosen: &str) -> ExecutionConfig {
    with_function(
        ExecutionConfig::recommended(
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
fn with_function(mut config: ExecutionConfig, execution: ExecutionOverrides) -> ExecutionConfig {
    config.functions.push(ExecutionFunction {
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
        allow_codex_credits: false,
        allow_gemini_credits: false,
        allow_claude_credits: Default::default(),
        revision: "fixture".into(),
        models: ["a", "b"]
            .into_iter()
            .map(|name| ModelPolicy {
                model: model(name),
                allow_workspace_write: true,
                limits: vec![QuotaLimit {
                    continue_until_reset: None,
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
    let recommended = ExecutionConfig::recommended(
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
            speed: Default::default(),
            model: Some(Preference::Fixed(model("b"))),
            effort: Some(Preference::Fixed(Effort::ModelDefined)),
        },
    );
    let team = p.store.create_team(recommended).unwrap();
    let task = p.task("app", Some(team.reference.id));
    let primary = p
        .store
        .resolve_team_assignment(task.id, proposal("a"), None, &catalog())
        .unwrap();
    assert_eq!(
        primary.selection.unwrap().preferences.effort,
        Preference::Fixed("high".into())
    );
    let align = p
        .store
        .resolve_team_assignment(task.id, proposal("b"), Some("clarify".into()), &catalog())
        .unwrap();
    assert_eq!(align.selection.unwrap().effort, Effort::ModelDefined);
    let copy = p.store.copy_team(team.reference, "My team").unwrap();
    let mut edited = copy.config;
    edited.roles.retain(|role| role.id != "verification");
    edited.roles.push(ExecutionRole {
        requires_computer_use: false,
        conversation: None,
        inherits_role_speed: Default::default(),
        symbol: RoleSymbol::Sparkles,
        inherits_role_effort: false,
        effort_requires_selection: false,
        definition: None,
        inherits_role_model: false,
        kind: None,
        required: false,
        id: "custom-review".into(),
        name: "내 리뷰".into(),
        instructions: "Review API behavior".into(),
        execution: ExecutionOverrides::default(),
        functions: vec!["clarify".into()],
    });
    let saved = p.store.update_team(copy.reference, edited.clone()).unwrap();
    edited.roles.last_mut().unwrap().definition = saved.config.roles.last().unwrap().definition;
    assert_eq!(saved.config, edited);
    assert_eq!(p.store.execution_snapshot(team.reference).unwrap(), team);
    assert_eq!(p.store.default_team().unwrap(), initial);
    p.reopen();
    assert_eq!(
        p.store.execution_snapshot(saved.reference).unwrap().config,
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
        assert!(ExecutionConfig::recommended("invalid", &[recommendation], &catalog()).is_err());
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
    p.store.create_team(config("Third", "a")).unwrap();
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
    assert!(p
        .store
        .delete_team(current.reference, Some(current.reference.id))
        .is_err());
    p.store
        .delete_team(current.reference, Some(first.reference.id))
        .unwrap();
    p.reopen();
    assert_eq!(p.store.default_team().unwrap(), first);
    assert_eq!(
        p.store.task(explicit.id).unwrap().team,
        Some(second.reference)
    );
    assert_eq!(
        p.store.execution_snapshot(second.reference).unwrap(),
        second
    );
    assert!(p.store.set_default_team(second.reference.id).is_err());
    assert!(p
        .store
        .select_task_team(implicit.id, second.reference.id)
        .is_err());
    assert_eq!(p.task("new-default", None).team, Some(first.reference));
}

#[test]
fn deleting_the_default_automatically_selects_the_only_remaining_saved_team() {
    let mut p = Project::new();
    let first = p.store.default_team().unwrap();
    let second = p.store.copy_team(first.reference, "Second").unwrap();
    let deleted = p.store.copy_team(first.reference, "Deleted").unwrap();
    p.store.delete_team(deleted.reference, None).unwrap();
    for invalid in [first.reference.id, deleted.reference.id, -1] {
        assert!(p.store.delete_team(first.reference, Some(invalid)).is_err());
        assert_eq!(p.store.default_team().unwrap(), first);
        assert_eq!(p.store.teams().unwrap().len(), 2);
    }
    p.store.delete_team(first.reference, None).unwrap();
    p.reopen();
    assert_eq!(p.store.teams().unwrap(), vec![second.clone()]);
    assert_eq!(p.store.default_team().unwrap(), second);
    assert!(p.store.delete_team(second.reference, None).is_err());
    assert_eq!(p.task("new-default", None).team, Some(second.reference));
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
    let roles = p.store.roles().unwrap();
    p.store.delete_team(b.reference, None).unwrap();
    assert_eq!(p.store.task(task_b.id).unwrap().state, TaskState::Running);
    assert_eq!(p.store.task_execution_snapshot(task_b.id).unwrap(), b);
    assert_eq!(p.store.roles().unwrap(), roles);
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
fn changed_team_context_unknown_roles_and_disabled_functions_cannot_be_spoofed() {
    let mut p = Project::new();
    let mut cfg = config("A", "a");
    cfg.functions.push(ExecutionFunction {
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
        .resolve_team_assignment(task.id, proposal("a"), None, &catalog())
        .unwrap();
    for function in ["local", "missing"] {
        assert!(p
            .store
            .resolve_team_assignment(task.id, proposal("a"), Some(function.into()), &catalog())
            .is_err());
    }
    let mut invalid = proposal("a");
    invalid.role = "not-in-this-team".into();
    assert!(start(&mut p.store, task.id, invalid).is_err());
    let reference = team
        .config
        .roles
        .iter()
        .find(|r| r.id == "implementation")
        .unwrap()
        .definition
        .unwrap();
    let mut definition = p.store.role_revision(reference).unwrap().definition;
    definition.functions.clear();
    p.store
        .update_role(reference, definition, &catalog())
        .unwrap();
    let edited = p
        .store
        .teams()
        .unwrap()
        .into_iter()
        .find(|t| t.reference.id == team.reference.id)
        .unwrap();
    let new_task = p.task("changed-functions", Some(edited.reference.id));
    assert!(start(&mut p.store, new_task.id, prepared).is_err());
    assert!(p
        .store
        .resolve_team_assignment(
            new_task.id,
            proposal("a"),
            Some("clarify".into()),
            &catalog()
        )
        .is_err());
    let other = p.store.default_team().unwrap();
    let mut invalid = proposal("a");
    invalid.team = Some(ExecutionBinding {
        team: other.reference,
        function: None,
    });
    assert!(start(&mut p.store, task.id, invalid).is_err());
    let mut invalid = proposal("b");
    invalid.selection.as_mut().unwrap().preferences = ExecutionPreferences::default();
    assert!(start(&mut p.store, task.id, invalid).is_err());
    assert!(p.store.report(task.id).unwrap().attempts.is_empty());
}

#[test]
fn task_configuration_remains_fixed_after_completion_and_cancellation() {
    let mut p = Project::new();
    let task = p.task("fixed", None);
    let other = p.store.create_team(config("B", "b")).unwrap();
    let run = start(&mut p.store, task.id, proposal("a")).unwrap();
    p.store
        .save_checkpoint(
            run.id,
            1,
            Progress {
                completed: vec!["inspected".into()],
                remaining: vec!["finish".into()],
                constraints: vec![],
            },
        )
        .unwrap();
    p.store.request_stop(run.id, Outcome::Cancelled).unwrap();
    p.store
        .finish_attempt(run.id, Outcome::Cancelled, stopped())
        .unwrap();
    let before = p.store.handoff(task.id).unwrap().checkpoint.unwrap();
    assert!(p
        .store
        .select_task_team(task.id, other.reference.id)
        .is_err());
    p.reopen();
    let after = p.store.handoff(task.id).unwrap().checkpoint.unwrap();
    assert_eq!(before.team, after.team);
    assert_eq!(before.progress.completed, after.progress.completed);
    assert_eq!(p.store.task(task.id).unwrap().state, TaskState::Interrupted);
    p.store.resume_task(task.id).unwrap();
    assert!(p
        .store
        .select_task_team(task.id, other.reference.id)
        .is_err());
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
        speed: Default::default(),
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
    let task = p.task("fixed-choice", Some(team.reference.id));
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
    db.execute_batch("ALTER TABLE tasks DROP COLUMN observed_cleanup; ALTER TABLE tasks DROP COLUMN initial_delivery; DROP TABLE IF EXISTS task_model_changes; DROP TABLE IF EXISTS task_limits; DROP TABLE IF EXISTS team_roles; DROP TABLE IF EXISTS role_revisions; DROP TABLE IF EXISTS roles; DROP TABLE agent_tools; DROP TABLE task_plans; DROP TABLE orchestrations; DROP TABLE task_teams; DROP TABLE team_default; DROP TABLE team_revisions; DROP TABLE teams;
        UPDATE attempts SET data=json_remove(data,'$.assignment.team');
        UPDATE checkpoints SET data=json_remove(data,'$.team'); DROP TABLE task_trash; DROP TRIGGER task_sequence_insert; DROP TABLE task_sequence; DROP TABLE timeline_entries; DROP TABLE timeline_heads; DROP TABLE timeline_meta; DROP TABLE user_messages; DROP TABLE publications; DROP TABLE IF EXISTS workspace_files; DROP TABLE IF EXISTS workspace_texts; DROP TABLE IF EXISTS workspace_baselines; PRAGMA user_version=8;").unwrap();
    let original: String = db
        .query_row("SELECT data FROM attempts WHERE id=?1", [run.id], |r| {
            r.get(0)
        })
        .unwrap();
    p.reopen();
    assert_eq!(p.store.teams().unwrap().len(), 1);
    let roles = p.store.roles().unwrap();
    assert_eq!(
        roles
            .iter()
            .map(|role| role.definition.name.as_str())
            .collect::<Vec<_>>(),
        [
            "Lead",
            "Architecture",
            "Implementation",
            "Verification",
            "Computer Use",
            "Design",
            "Writing",
            "Diagram"
        ]
    );
    let crew = p.store.default_team().unwrap();
    assert_eq!(
        crew.config
            .roles
            .iter()
            .map(|role| role.name.as_str())
            .collect::<Vec<_>>(),
        ["Lead", "Architecture", "Implementation", "Verification"]
    );
    assert!(roles
        .iter()
        .all(|role| role.definition.model.is_none() && role.definition.effort.is_none()));
    p.reopen();
    assert_eq!(p.store.roles().unwrap(), roles);
    assert_eq!(p.store.default_team().unwrap(), crew);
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
            .configured_execution("implementation", None)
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
    let historical = p.store.execution_snapshot(levels.reference).unwrap();
    assert_eq!(
        historical
            .config
            .configured_execution("implementation", None)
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
            .configured_execution("implementation", None)
            .unwrap(),
        (model("a"), Effort::Level("high".into()))
    );
    assert_eq!(
        p.store.execution_snapshot(concrete.reference).unwrap(),
        concrete
    );
    assert!(p
        .store
        .default_team()
        .unwrap()
        .config
        .configured_execution("orchestrator", None)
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
fn starter_roles_have_per_call_permissions_without_fixed_kinds() {
    let p = Project::new();
    let config = p.store.default_team().unwrap().config;
    assert_eq!(config.permission_contract, PermissionContract::PerCall);
    assert!(config.roles.iter().all(|r| r.kind.is_none()));
    assert!(config.functions.is_empty());
    assert_eq!(config.orchestrator.as_deref(), Some("orchestrator"));
}

#[test]
fn read_only_calls_cannot_be_assigned_workspace_writes() {
    let mut p = Project::new();
    let team = p.store.create_team(config("Read only", "a")).unwrap();
    let task = p.task("read-only", Some(team.reference.id));
    let mut writing = proposal("a");
    writing.role = "architecture".into();
    writing.purpose = Some(Purpose::ReadOnly);
    let error = start(&mut p.store, task.id, writing.clone()).unwrap_err();
    assert!(error.to_string().contains("writes do not match"));
    writing.writes_workspace = false;
    assert_eq!(
        start(&mut p.store, task.id, writing)
            .unwrap()
            .assignment
            .role,
        "architecture"
    );
}

#[test]
fn recommendation_sets_fill_only_connected_targets_and_track_user_edits() {
    let set = recommendation_set("2026.10", "high");
    let (config, unavailable) =
        ExecutionConfig::from_recommendation("Balanced", &set, TeamGoal::Balanced, &catalog())
            .unwrap();
    assert_eq!(
        unavailable,
        vec![RecommendationTarget::Role("verification".into())]
    );
    let lead = RecommendationTarget::Role("orchestrator".into());
    let implementation = RecommendationTarget::Role("implementation".into());
    assert!(config.follows_recommendation(&lead));
    assert!(config.follows_recommendation(&implementation));
    assert_eq!(
        config.configured_execution("orchestrator", None).unwrap().0,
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
    assert!(ExecutionConfig::from_recommendation(
        "Missing goal",
        &set,
        TeamGoal::Economy,
        &catalog()
    )
    .is_err());
}

#[test]
fn newer_recommendations_are_compared_and_applied_per_target() {
    let mut p = Project::new();
    let old = recommendation_set("2026.10", "high");
    let (config, _) =
        ExecutionConfig::from_recommendation("Balanced", &old, TeamGoal::Balanced, &catalog())
            .unwrap();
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
            .configured_execution("implementation", None)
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
            .execution_snapshot(saved.reference)
            .unwrap()
            .config
            .origin,
        saved.config.origin
    );
}

#[test]
fn initial_calls_use_work_regardless_of_role_name() {
    let mut p = Project::new();
    let team = p.store.create_team(config("Purposes", "a")).unwrap();
    for (role, purpose) in [
        ("architecture", orchestration::Purpose::Work),
        ("verification", orchestration::Purpose::Work),
        ("implementation", orchestration::Purpose::Work),
    ] {
        let request =
            orchestration::ModelRequest::configured(&team, role, None, "Do the work", "test")
                .unwrap();
        assert_eq!(request.purpose, purpose, "{role}");
    }
}

#[test]
fn independent_role_edits_reach_every_saved_team_but_never_existing_tasks() {
    let mut p = Project::new();
    let role = p
        .store
        .create_role(
            RoleDefinition {
                requires_computer_use: false,
                conversation: None,
                speed: Default::default(),
                symbol: RoleSymbol::Sparkles,
                effort: Some(Effort::Level("low".into())),
                model: Some(model("a")),
                name: "API work".into(),
                instructions: "Preserve response compatibility".into(),
                functions: vec![],
            },
            &catalog(),
        )
        .unwrap();
    let lead = configured_lead(&mut p.store, "a");
    let bindings = [
        RoleBinding {
            speed: Default::default(),
            effort: None,
            role: role.reference,
            model: Some(model("a")),
            required: true,
        },
        lead_binding(lead.reference),
    ];
    let a = p
        .store
        .create_role_team("A", &bindings, None, &catalog())
        .unwrap();
    let b = p.store.copy_team(a.reference, "B").unwrap();
    let b = p
        .store
        .set_role_execution(
            b.reference,
            role.reference.id,
            Some(model("b")),
            Some(Effort::ModelDefined),
            &catalog(),
        )
        .unwrap();
    let a_task = p.task("role-a", Some(a.reference.id));
    let b_task = p.task("role-b", Some(b.reference.id));
    let mut definition = role.definition.clone();
    definition.instructions = "Preserve response compatibility and document errors".into();
    definition.name = "API development".into();
    let next = p
        .store
        .update_role(role.reference, definition.clone(), &catalog())
        .unwrap();
    assert!(p
        .store
        .update_role(role.reference, definition, &catalog())
        .is_err());
    p.reopen();
    for old in [&a, &b] {
        let current = p
            .store
            .teams()
            .unwrap()
            .into_iter()
            .find(|t| t.reference.id == old.reference.id)
            .unwrap();
        assert_eq!(current.reference.revision, old.reference.revision + 1);
        assert_eq!(current.config.roles[0].definition, Some(next.reference));
        assert_eq!(
            current.config.roles[0].instructions,
            next.definition.instructions
        );
        assert_eq!(
            current.config.roles[0].execution,
            old.config.roles[0].execution
        );
        assert_eq!(p.store.execution_snapshot(old.reference).unwrap(), *old);
    }
    assert_eq!(p.store.task(a_task.id).unwrap().team, Some(a.reference));
    assert_eq!(p.store.task(b_task.id).unwrap().team, Some(b.reference));
    assert_eq!(
        p.store.role_revision(role.reference).unwrap().definition,
        role.definition
    );
    assert_eq!(p.store.roles().unwrap().len(), 9);
    let new_task = p.task("role-new", Some(a.reference.id));
    assert_eq!(
        p.store
            .execution_snapshot(new_task.team.unwrap())
            .unwrap()
            .config
            .roles[0]
            .definition,
        Some(next.reference)
    );
}

#[test]
fn ad_hoc_roles_are_pinned_and_visible_in_history_without_becoming_saved_teams() {
    let mut p = Project::new();
    let initial = p.store.default_team().unwrap();
    let mut config = initial.config;
    config.preferences = ExecutionPreferences {
        speed: Default::default(),
        model: Preference::Fixed(model("a")),
        effort: Preference::Fixed("high".into()),
    };
    p.store.update_team(initial.reference, config).unwrap();
    let lead = p
        .store
        .roles()
        .unwrap()
        .into_iter()
        .find(|r| r.definition.name == "Lead")
        .unwrap();
    let mut definition = lead.definition.clone();
    definition.model = Some(model("b"));
    definition.effort = Some(Effort::ModelDefined);
    let lead = p
        .store
        .update_role(lead.reference, definition, &catalog())
        .unwrap();
    let workspace = p.root.path().join("ad-hoc");
    fs::create_dir(&workspace).unwrap();
    let task = p
        .store
        .create_task_with_roles(
            "One role",
            &workspace,
            &[lead.reference],
            Some(lead.reference.id),
        )
        .unwrap();
    let snapshot = p.store.execution_snapshot(task.team.unwrap()).unwrap();
    assert_eq!(snapshot.config.composition, CompositionKind::AdHoc);
    assert_eq!(snapshot.config.roles.len(), 1);
    let role = &snapshot.config.roles[0];
    assert_eq!(
        snapshot.config.orchestrator.as_deref(),
        Some(role.id.as_str())
    );
    assert_eq!(
        snapshot
            .config
            .configured_execution(&role.id, None)
            .unwrap()
            .0,
        model("b")
    );
    assert_eq!(p.store.teams().unwrap().len(), 1);
    assert!(p.store.set_default_team(snapshot.reference.id).is_err());
    assert!(p
        .store
        .set_role_model(
            snapshot.reference,
            lead.reference.id,
            Some(model("b")),
            &catalog()
        )
        .is_err());
    let mut definition = lead.definition;
    definition.instructions = "New instructions".into();
    p.store
        .update_role(lead.reference, definition, &catalog())
        .unwrap();
    p.reopen();
    assert_eq!(
        p.store.execution_snapshot(task.team.unwrap()).unwrap(),
        snapshot
    );
    assert_eq!(p.store.roles().unwrap().len(), 8);
    assert_eq!(p.store.teams().unwrap().len(), 1);
    assert!(p
        .store
        .create_task_with_roles("empty", &workspace, &[], None)
        .is_err());
    let current = p
        .store
        .roles()
        .unwrap()
        .into_iter()
        .find(|r| r.reference.id == lead.reference.id)
        .unwrap();
    assert!(p
        .store
        .create_task_with_roles(
            "duplicate",
            &workspace,
            &[current.reference, current.reference],
            None
        )
        .is_err());
    assert!(p
        .store
        .create_task_with_roles(
            "missing planner",
            &workspace,
            &[current.reference],
            Some(-1)
        )
        .is_err());
}

#[test]
fn role_creation_persists_without_launch_and_team_snapshots_cannot_edit_definitions() {
    let mut p = Project::new();
    assert_eq!(p.store.roles().unwrap().len(), 8);
    let role = p
        .store
        .create_role(
            RoleDefinition {
                requires_computer_use: false,
                conversation: None,
                speed: Default::default(),
                symbol: RoleSymbol::Sparkles,
                effort: Some(Effort::Level("low".into())),
                model: Some(model("a")),
                name: "UX review".into(),
                instructions: "Inspect the user journey".into(),
                functions: vec![],
            },
            &catalog(),
        )
        .unwrap();
    let lead = configured_lead(&mut p.store, "a");
    let team = p
        .store
        .create_role_team(
            "UX",
            &[
                RoleBinding {
                    speed: Default::default(),
                    effort: None,
                    role: role.reference,
                    model: Some(model("a")),
                    required: false,
                },
                lead_binding(lead.reference),
            ],
            None,
            &catalog(),
        )
        .unwrap();
    let mut tampered = team.config.clone();
    tampered.roles[0].instructions = "Change the independent definition through a team".into();
    assert!(p.store.update_team(team.reference, tampered).is_err());
    let db = rusqlite::Connection::open(&p.db).unwrap();
    assert_eq!(
        db.query_row("SELECT count(*) FROM processes", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        0
    );
    p.reopen();
    assert_eq!(
        p.store.roles().unwrap().last().unwrap().reference,
        role.reference
    );
    assert_eq!(p.store.execution_snapshot(team.reference).unwrap(), team);
}

#[test]
fn v18_role_migration_preserves_leadless_history_and_distinct_definitions() {
    let mut p = Project::new();
    let first = p.store.create_team(config("First", "a")).unwrap();
    let mut second = config("Second", "b");
    second.roles[0].instructions = "Different lead instructions".into();
    let second = p.store.create_team(second).unwrap();
    let task = p.task("old", Some(first.reference.id));
    let run = start(&mut p.store, task.id, proposal("a")).unwrap();
    p.store
        .finish_attempt(run.id, Outcome::Succeeded, stopped())
        .unwrap();
    let db = rusqlite::Connection::open(&p.db).unwrap();
    // Real v18 fields: nested role definitions and ad_hoc did not exist.
    db.execute_batch("ALTER TABLE tasks DROP COLUMN observed_cleanup; ALTER TABLE tasks DROP COLUMN initial_delivery; DROP INDEX IF EXISTS timeline_chapters; ALTER TABLE user_messages DROP COLUMN delivery; ALTER TABLE user_messages DROP COLUMN delivered_ms; ALTER TABLE user_messages DROP COLUMN delivered_attempt_id; DROP TABLE task_model_changes; DROP TABLE task_limits; DROP TABLE team_roles; DROP TABLE role_revisions; DROP TABLE roles; ALTER TABLE teams DROP COLUMN ad_hoc; DROP TABLE IF EXISTS workspace_files; DROP TABLE IF EXISTS workspace_texts; DROP TABLE IF EXISTS workspace_baselines; PRAGMA user_version=18;").unwrap();
    let original: String = db
        .query_row(
            "SELECT data FROM team_revisions WHERE team_id=?1 AND revision=?2",
            rusqlite::params![first.reference.id, first.reference.revision],
            |r| r.get(0),
        )
        .unwrap();
    let mut legacy: serde_json::Value = serde_json::from_str(&original).unwrap();
    legacy["orchestrator"] = serde_json::Value::Null;
    legacy["fallbacks"] = serde_json::json!([{"id":"old", "model":model("b"), "effort":{"mode":"fixed","value":{"kind":"model_defined"}}}]);
    for role in legacy["roles"].as_array_mut().unwrap() {
        role.as_object_mut().unwrap().remove("definition");
    }
    let legacy = legacy.to_string();
    db.execute(
        "UPDATE team_revisions SET data=?3 WHERE team_id=?1 AND revision=?2",
        rusqlite::params![first.reference.id, first.reference.revision, legacy],
    )
    .unwrap();
    let attempt: String = db
        .query_row("SELECT data FROM attempts WHERE id=?1", [run.id], |r| {
            r.get(0)
        })
        .unwrap();
    p.reopen();
    assert_eq!(p.store.task(task.id).unwrap().team, Some(first.reference));
    assert_eq!(
        db.query_row("SELECT data FROM attempts WHERE id=?1", [run.id], |r| {
            r.get::<_, String>(0)
        })
        .unwrap(),
        attempt
    );
    assert_eq!(
        db.query_row(
            "SELECT data FROM team_revisions WHERE team_id=?1 AND revision=?2",
            rusqlite::params![first.reference.id, first.reference.revision],
            |r| r.get::<_, String>(0)
        )
        .unwrap(),
        legacy
    );
    let teams = p.store.teams().unwrap();
    let a = teams
        .iter()
        .find(|t| t.reference.id == first.reference.id)
        .unwrap();
    let b = teams
        .iter()
        .find(|t| t.reference.id == second.reference.id)
        .unwrap();
    assert_eq!(a.config.orchestrator.as_deref(), Some("orchestrator"));
    assert!(p
        .store
        .execution_snapshot(first.reference)
        .unwrap()
        .config
        .orchestrator
        .is_none());
    let new_task = p.task("new-with-lead", Some(a.reference.id));
    assert_eq!(new_task.team, Some(a.reference));
    assert_ne!(a.config.roles[0].definition, b.config.roles[0].definition);
    assert_ne!(
        a.config.roles[0].instructions,
        b.config.roles[0].instructions
    );
    assert!(!serde_json::to_string(&a.config)
        .unwrap()
        .contains("fallback"));
    assert!(p.store.report(task.id).unwrap().attempts[0]
        .attempt
        .stop
        .as_ref()
        .unwrap()
        .confirmed());
}

fn configured_lead(store: &mut Store, selected: &str) -> RoleRevision {
    let role = store
        .roles()
        .unwrap()
        .into_iter()
        .find(|r| r.definition.name == "Lead")
        .unwrap();
    let mut definition = role.definition;
    definition.model = Some(model(selected));
    definition.effort = Some(if selected == "b" {
        Effort::ModelDefined
    } else {
        "low".into()
    });
    store
        .update_role(role.reference, definition, &catalog())
        .unwrap()
}
fn lead_binding(role: RoleRef) -> RoleBinding {
    RoleBinding {
        speed: Default::default(),
        role,
        model: None,
        effort: None,
        required: true,
    }
}

fn user_role(store: &mut Store, name: &str, selected: &str) -> RoleRevision {
    store
        .create_role(
            RoleDefinition {
                requires_computer_use: false,
                conversation: None,
                speed: Default::default(),
                symbol: RoleSymbol::Sparkles,
                effort: Some(if selected == "b" {
                    Effort::ModelDefined
                } else {
                    "low".into()
                }),
                model: Some(model(selected)),
                name: name.into(),
                instructions: "Handle the request".into(),
                functions: vec![],
            },
            &catalog(),
        )
        .unwrap()
}

#[test]
fn role_model_changes_reach_inheriting_teams_and_override_reset_but_not_started_tasks() {
    let mut p = Project::new();
    let role = configured_lead(&mut p.store, "a");
    let inherited = p
        .store
        .create_role_team(
            "Inherited",
            &[RoleBinding {
                speed: Default::default(),
                effort: None,
                role: role.reference,
                model: None,
                required: false,
            }],
            Some(role.reference.id),
            &catalog(),
        )
        .unwrap();
    let copied = p.store.copy_team(inherited.reference, "Copy").unwrap();
    // An explicit override is still an override when it equals the role model.
    let explicit = p
        .store
        .create_role_team(
            "Explicit A",
            &[RoleBinding {
                speed: Default::default(),
                effort: Some("low".into()),
                role: role.reference,
                model: Some(model("a")),
                required: false,
            }],
            Some(role.reference.id),
            &catalog(),
        )
        .unwrap();
    let task = p.task("running-inherited", Some(inherited.reference.id));
    let old = p.store.execution_snapshot(task.team.unwrap()).unwrap();
    let mut assignment = proposal("a");
    assignment.role = inherited.config.roles[0].id.clone();
    assignment.selection.as_mut().unwrap().effort = Effort::Level("low".into());
    let attempt = start(&mut p.store, task.id, assignment).unwrap();
    let mut definition = role.definition.clone();
    definition.model = Some(model("b"));
    definition.effort = Some(Effort::ModelDefined);
    let updated = p
        .store
        .update_role(role.reference, definition, &catalog())
        .unwrap();
    assert_eq!(p.store.task(task.id).unwrap().state, TaskState::Running);
    assert_eq!(p.store.execution_snapshot(task.team.unwrap()).unwrap(), old);
    assert_eq!(p.store.task_execution_snapshot(task.id).unwrap(), old);
    for original in [&inherited, &copied, &explicit] {
        let current = p
            .store
            .teams()
            .unwrap()
            .into_iter()
            .find(|t| t.reference.id == original.reference.id)
            .unwrap();
        let member = &current.config.roles[0];
        assert_eq!(member.definition, Some(updated.reference));
        assert_eq!(
            current
                .config
                .configured_execution(&member.id, None)
                .unwrap()
                .0,
            model(if original.reference == explicit.reference {
                "a"
            } else {
                "b"
            })
        );
    }
    let current_explicit = p
        .store
        .teams()
        .unwrap()
        .into_iter()
        .find(|t| t.reference.id == explicit.reference.id)
        .unwrap();
    let restored = p
        .store
        .set_role_execution(
            current_explicit.reference,
            role.reference.id,
            None,
            None,
            &catalog(),
        )
        .unwrap();
    assert!(restored.config.roles[0].inherits_role_model);
    assert_eq!(
        restored
            .config
            .configured_execution(&restored.config.roles[0].id, None)
            .unwrap(),
        (model("b"), Effort::ModelDefined)
    );
    let future = p.task("future", Some(inherited.reference.id));
    assert_eq!(
        p.store
            .task_execution_snapshot(future.id)
            .unwrap()
            .config
            .configured_execution(&inherited.config.roles[0].id, None)
            .unwrap()
            .0,
        model("b")
    );
    p.store
        .finish_attempt(attempt.id, Outcome::Succeeded, stopped())
        .unwrap();
    p.reopen();
    assert_eq!(p.store.task_execution_snapshot(task.id).unwrap(), old);
    assert_eq!(p.store.role_revision(role.reference).unwrap(), role);
    assert_eq!(
        p.store
            .roles()
            .unwrap()
            .into_iter()
            .find(|r| r.reference.id == role.reference.id)
            .unwrap()
            .definition
            .model,
        Some(model("b"))
    );
}

#[test]
fn ad_hoc_selection_uses_each_role_model_and_unconfigured_roles_never_borrow_a_team_model() {
    let mut p = Project::new();
    let team = p.store.default_team().unwrap();
    let mut configuration = team.config;
    configuration.preferences = ExecutionPreferences {
        speed: Default::default(),
        model: Preference::Fixed(model("b")),
        effort: Preference::Fixed(Effort::ModelDefined),
    };
    configuration.roles[0].execution = ExecutionOverrides {
        speed: Default::default(),
        model: Some(Preference::Fixed(model("b"))),
        effort: Some(Preference::Fixed(Effort::ModelDefined)),
    };
    let configured = p.store.update_team(team.reference, configuration).unwrap();
    assert_eq!(
        configured
            .config
            .configured_execution(&configured.config.roles[0].id, None)
            .unwrap()
            .0,
        model("b")
    );
    let unset = p
        .store
        .roles()
        .unwrap()
        .into_iter()
        .find(|r| r.definition.name == "Lead")
        .unwrap();
    let workspace = p.root.path().join("adhoc-models");
    fs::create_dir(&workspace).unwrap();
    assert!(p
        .store
        .create_task_with_roles("unconfigured", &workspace, &[unset.reference], None)
        .is_err());
    let db = rusqlite::Connection::open(&p.db).unwrap();
    assert_eq!(
        db.query_row("SELECT count(*) FROM teams WHERE ad_hoc=1", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
    let mut definition = unset.definition;
    assert!(p.store.create_role(definition.clone(), &catalog()).is_err());
    definition.model = Some(model("missing"));
    assert!(p.store.create_role(definition, &catalog()).is_err());
    let a = configured_lead(&mut p.store, "a");
    let b = user_role(&mut p.store, "Second", "b");
    let task = p
        .store
        .create_task_with_roles(
            "both",
            &workspace,
            &[a.reference, b.reference],
            Some(a.reference.id),
        )
        .unwrap();
    let pinned = p.store.task_execution_snapshot(task.id).unwrap();
    for (member, expected) in pinned.config.roles.iter().zip(["a", "b"]) {
        assert_eq!(
            pinned
                .config
                .configured_execution(&member.id, None)
                .unwrap()
                .0,
            model(expected)
        );
    }
    let mut definition = a.definition.clone();
    definition.model = Some(model("missing"));
    assert!(p
        .store
        .update_role(a.reference, definition, &catalog())
        .is_err());
    assert_eq!(p.store.role_revision(a.reference).unwrap(), a);
    assert_eq!(p.store.task_execution_snapshot(task.id).unwrap(), pinned);
}

#[test]
fn v19_role_defaults_and_explicit_team_models_migrate_without_rewriting_history() {
    let mut p = Project::new();
    let role = configured_lead(&mut p.store, "a");
    let team = p
        .store
        .create_role_team(
            "Old explicit team",
            &[RoleBinding {
                speed: Default::default(),
                effort: None,
                role: role.reference,
                model: Some(model("a")),
                required: false,
            }],
            Some(role.reference.id),
            &catalog(),
        )
        .unwrap();
    let task = p.task("old-model-task", Some(team.reference.id));
    let db = rusqlite::Connection::open(&p.db).unwrap();
    let mut legacy_role = serde_json::to_value(&role).unwrap();
    legacy_role["definition"]
        .as_object_mut()
        .unwrap()
        .remove("model");
    legacy_role["definition"]
        .as_object_mut()
        .unwrap()
        .remove("effort");
    legacy_role["defaults"] = serde_json::to_value(ExecutionPreferences {
        speed: Default::default(),
        model: Preference::Fixed(model("a")),
        effort: Preference::Fixed("low".into()),
    })
    .unwrap();
    let raw_role = legacy_role.to_string();
    db.execute(
        "UPDATE role_revisions SET data=?3 WHERE role_id=?1 AND revision=?2",
        rusqlite::params![role.reference.id, role.reference.revision, raw_role],
    )
    .unwrap();
    let mut legacy_team = serde_json::to_value(&team.config).unwrap();
    for member in legacy_team["roles"].as_array_mut().unwrap() {
        member
            .as_object_mut()
            .unwrap()
            .remove("inherits_role_effort");
        member
            .as_object_mut()
            .unwrap()
            .remove("effort_requires_selection");
        member
            .as_object_mut()
            .unwrap()
            .remove("inherits_role_model");
    }
    let raw_team = legacy_team.to_string();
    db.execute(
        "UPDATE team_revisions SET data=?3 WHERE team_id=?1 AND revision=?2",
        rusqlite::params![team.reference.id, team.reference.revision, raw_team],
    )
    .unwrap();
    db.execute_batch(
        "DROP TABLE workspace_files; DROP TABLE workspace_texts; DROP TABLE workspace_baselines;",
    )
    .unwrap();
    db.execute_batch("ALTER TABLE tasks DROP COLUMN observed_cleanup; ALTER TABLE tasks DROP COLUMN initial_delivery; DROP INDEX timeline_chapters; ALTER TABLE user_messages DROP COLUMN delivery; ALTER TABLE user_messages DROP COLUMN delivered_ms; ALTER TABLE user_messages DROP COLUMN delivered_attempt_id;").unwrap();
    db.pragma_update(None, "user_version", 19).unwrap();
    p.reopen();
    assert_eq!(
        db.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
            .unwrap(),
        33
    );
    assert_eq!(
        p.store
            .role_revision(role.reference)
            .unwrap()
            .definition
            .model,
        Some(model("a"))
    );
    let migrated = p.store.execution_snapshot(team.reference).unwrap();
    assert!(!migrated.config.roles[0].inherits_role_model);
    assert_eq!(p.store.task(task.id).unwrap().team, Some(team.reference));
    let mut definition = role.definition;
    definition.model = Some(model("b"));
    definition.effort = Some(Effort::ModelDefined);
    let updated = p
        .store
        .update_role(role.reference, definition, &catalog())
        .unwrap();
    let current_team = p
        .store
        .teams()
        .unwrap()
        .into_iter()
        .find(|t| t.reference.id == team.reference.id)
        .unwrap();
    assert_eq!(
        current_team.config.roles[0].definition,
        Some(updated.reference)
    );
    assert_eq!(
        current_team
            .config
            .configured_execution(&current_team.config.roles[0].id, None)
            .unwrap()
            .0,
        model("a")
    );
    assert_eq!(p.store.task_execution_snapshot(task.id).unwrap(), migrated);
    assert_eq!(
        db.query_row(
            "SELECT data FROM role_revisions WHERE role_id=?1 AND revision=?2",
            rusqlite::params![role.reference.id, role.reference.revision],
            |r| r.get::<_, String>(0)
        )
        .unwrap(),
        raw_role
    );
    assert_eq!(
        db.query_row(
            "SELECT data FROM team_revisions WHERE team_id=?1 AND revision=?2",
            rusqlite::params![team.reference.id, team.reference.revision],
            |r| r.get::<_, String>(0)
        )
        .unwrap(),
        raw_team
    );
    let inherited = p
        .store
        .set_role_execution(
            current_team.reference,
            role.reference.id,
            None,
            None,
            &catalog(),
        )
        .unwrap();
    assert_eq!(
        inherited
            .config
            .configured_execution(&inherited.config.roles[0].id, None)
            .unwrap()
            .0,
        model("b")
    );
}

#[test]
fn fresh_starter_team_inherits_models_selected_for_its_roles() {
    let mut p = Project::new();
    let initial = p.store.default_team().unwrap();
    assert!(initial.config.roles.iter().all(|r| r.inherits_role_model));
    let member = &initial.config.roles[0];
    let role = p.store.role_revision(member.definition.unwrap()).unwrap();
    let mut definition = role.definition;
    definition.model = Some(model("b"));
    definition.effort = Some(Effort::ModelDefined);
    p.store
        .update_role(role.reference, definition, &catalog())
        .unwrap();
    let updated = p.store.default_team().unwrap();
    assert_eq!(
        updated
            .config
            .configured_execution(&member.id, None)
            .unwrap()
            .0,
        model("b")
    );
    assert!(p
        .store
        .execution_snapshot(initial.reference)
        .unwrap()
        .config
        .configured_execution(&member.id, None)
        .is_err());
}

#[test]
fn user_effort_is_required_supported_and_never_replaced_on_model_change() {
    let mut p = Project::new();
    let role = user_role(&mut p.store, "Effort", "a");
    for effort in [None, Some("medium".into()), Some(Effort::ModelDefined)] {
        let mut definition = role.definition.clone();
        definition.effort = effort;
        assert!(p.store.create_role(definition.clone(), &catalog()).is_err());
        assert!(p
            .store
            .update_role(role.reference, definition, &catalog())
            .is_err());
    }
    let mut definition = role.definition.clone();
    definition.model = Some(model("b"));
    assert!(p
        .store
        .update_role(role.reference, definition.clone(), &catalog())
        .is_err());
    assert_eq!(p.store.roles().unwrap().last().unwrap(), &role);
    definition.effort = Some(Effort::ModelDefined);
    let selected = p
        .store
        .update_role(role.reference, definition, &catalog())
        .unwrap();
    assert_eq!(selected.definition.effort, Some(Effort::ModelDefined));
    let mut metadata = selected.definition.clone();
    metadata.name = "Offline rename".into();
    p.store
        .update_role(selected.reference, metadata, &[])
        .unwrap();
    assert_eq!(p.store.role_revision(role.reference).unwrap(), role);
}

#[test]
fn effort_inheritance_is_independent_and_incompatible_crews_wait_for_user_selection() {
    let mut p = Project::new();
    let role = configured_lead(&mut p.store, "a");
    let mut teams = Vec::new();
    for (name, model, effort) in [
        ("Inherited", None, None),
        ("Effort override", None, Some("low".into())),
        ("Model override", Some(model("a")), None),
        ("Both overrides", Some(model("a")), Some("low".into())),
    ] {
        teams.push(
            p.store
                .create_role_team(
                    name,
                    &[RoleBinding {
                        speed: Default::default(),
                        role: role.reference,
                        model,
                        effort,
                        required: false,
                    }],
                    Some(role.reference.id),
                    &catalog(),
                )
                .unwrap(),
        );
    }
    let task = p.task("pinned-effort", Some(teams[0].reference.id));
    let snapshot = p.store.task_execution_snapshot(task.id).unwrap();
    let mut definition = role.definition.clone();
    definition.effort = Some("high".into());
    let role = p
        .store
        .update_role(role.reference, definition, &catalog())
        .unwrap();
    for (index, original) in teams.iter_mut().enumerate() {
        *original = p
            .store
            .teams()
            .unwrap()
            .into_iter()
            .find(|t| t.reference.id == original.reference.id)
            .unwrap();
        let member = &original.config.roles[0];
        assert_eq!(member.inherits_role_effort, index % 2 == 0);
        assert_eq!(
            original
                .config
                .configured_execution(&member.id, None)
                .unwrap()
                .1,
            if index % 2 == 0 {
                "high".into()
            } else {
                "low".into()
            }
        );
    }
    let mut definition = role.definition.clone();
    definition.model = Some(model("b"));
    definition.effort = Some(Effort::ModelDefined);
    p.store
        .update_role(role.reference, definition, &catalog())
        .unwrap();
    p.reopen();
    for (index, original) in teams.iter().enumerate() {
        let current = p
            .store
            .teams()
            .unwrap()
            .into_iter()
            .find(|t| t.reference.id == original.reference.id)
            .unwrap();
        let member = &current.config.roles[0];
        let incompatible = index == 1 || index == 2;
        assert_eq!(member.effort_requires_selection, incompatible);
        assert_eq!(
            current
                .config
                .configured_execution(&member.id, None)
                .is_err(),
            incompatible
        );
        if incompatible {
            let workspace = p.root.path().join(format!("blocked-{index}"));
            fs::create_dir(&workspace).unwrap();
            assert!(p
                .store
                .create_task_with_team("blocked", &workspace, Some(current.reference.id))
                .is_err());
            // A stale write or unsupported explicit choice cannot clear the flag.
            assert!(p
                .store
                .set_role_execution(
                    original.reference,
                    role.reference.id,
                    None,
                    None,
                    &catalog()
                )
                .is_err());
            assert!(p
                .store
                .set_role_execution(
                    current.reference,
                    role.reference.id,
                    Some(model("b")),
                    Some("low".into()),
                    &catalog()
                )
                .is_err());
            let mut tampered = current.config.clone();
            tampered.roles[0].effort_requires_selection = false;
            assert!(p.store.update_team(current.reference, tampered).is_err());
            let repaired = p
                .store
                .set_role_execution(current.reference, role.reference.id, None, None, &catalog())
                .unwrap();
            assert!(repaired.config.roles[0].inherits_role_effort);
            assert!(repaired.config.roles[0].inherits_role_model);
            assert_eq!(
                repaired
                    .config
                    .configured_execution(&member.id, None)
                    .unwrap(),
                (model("b"), Effort::ModelDefined)
            );
            p.store
                .create_task_with_team("repaired", &workspace, Some(repaired.reference.id))
                .unwrap();
        }
    }
    assert_eq!(p.store.task_execution_snapshot(task.id).unwrap(), snapshot);
    assert_eq!(
        snapshot
            .config
            .configured_execution(&snapshot.config.roles[0].id, None)
            .unwrap(),
        (model("a"), "low".into())
    );
}

#[test]
fn compatible_model_change_retains_effort_and_reset_changes_only_requested_dimension() {
    let mut p = Project::new();
    let role = configured_lead(&mut p.store, "a");
    let mut catalog = catalog();
    catalog.push(ModelCapabilities {
        speeds: Default::default(),
        unavailable_speeds: Default::default(),
        unavailable_efforts: Vec::new(),
        model: model("c"),
        effort: EffortSupport::Levels(vec!["low".into(), "high".into()]),
    });
    let team = p
        .store
        .create_role_team(
            "Crew",
            &[RoleBinding {
                speed: Default::default(),
                role: role.reference,
                model: None,
                effort: Some("high".into()),
                required: false,
            }],
            Some(role.reference.id),
            &catalog,
        )
        .unwrap();
    let changed = p
        .store
        .set_role_model(
            team.reference,
            role.reference.id,
            Some(model("c")),
            &catalog,
        )
        .unwrap();
    assert_eq!(
        changed
            .config
            .configured_execution(&changed.config.roles[0].id, None)
            .unwrap(),
        (model("c"), "high".into())
    );
    assert!(!changed.config.roles[0].inherits_role_effort);
    let reset = p
        .store
        .set_role_execution(
            changed.reference,
            role.reference.id,
            Some(model("c")),
            None,
            &catalog,
        )
        .unwrap();
    assert!(reset.config.roles[0].inherits_role_effort);
    assert!(!reset.config.roles[0].inherits_role_model);
    assert_eq!(
        reset
            .config
            .configured_execution(&reset.config.roles[0].id, None)
            .unwrap(),
        (model("c"), "low".into())
    );
}

#[test]
fn v21_effort_and_inheritance_project_without_rewriting_task_or_role_json() {
    let mut p = Project::new();
    let role = configured_lead(&mut p.store, "a");
    let team = p
        .store
        .create_role_team(
            "Old crew",
            &[RoleBinding {
                speed: Default::default(),
                role: role.reference,
                model: None,
                effort: None,
                required: false,
            }],
            Some(role.reference.id),
            &catalog(),
        )
        .unwrap();
    let task = p.task("v21-task", Some(team.reference.id));
    let db = rusqlite::Connection::open(&p.db).unwrap();
    let mut legacy = serde_json::to_value(&role).unwrap();
    legacy["definition"]
        .as_object_mut()
        .unwrap()
        .remove("effort");
    legacy["effort"] = serde_json::to_value(Preference::Fixed(Effort::from("low"))).unwrap();
    let raw_role = legacy.to_string();
    let mut legacy = serde_json::to_value(&team.config).unwrap();
    for member in legacy["roles"].as_array_mut().unwrap() {
        member
            .as_object_mut()
            .unwrap()
            .remove("inherits_role_effort");
        member
            .as_object_mut()
            .unwrap()
            .remove("effort_requires_selection");
    }
    let raw_team = legacy.to_string();
    db.execute(
        "UPDATE role_revisions SET data=?3 WHERE role_id=?1 AND revision=?2",
        rusqlite::params![role.reference.id, role.reference.revision, raw_role],
    )
    .unwrap();
    db.execute(
        "UPDATE team_revisions SET data=?3 WHERE team_id=?1 AND revision=?2",
        rusqlite::params![team.reference.id, team.reference.revision, raw_team],
    )
    .unwrap();
    db.execute_batch("ALTER TABLE tasks DROP COLUMN observed_cleanup; ALTER TABLE tasks DROP COLUMN initial_delivery; DROP INDEX timeline_chapters; ALTER TABLE user_messages DROP COLUMN delivery; ALTER TABLE user_messages DROP COLUMN delivered_ms; ALTER TABLE user_messages DROP COLUMN delivered_attempt_id;").unwrap();
    db.pragma_update(None, "user_version", 21).unwrap();
    p.reopen();
    assert_eq!(p.store.role_revision(role.reference).unwrap(), role);
    assert_eq!(p.store.task_execution_snapshot(task.id).unwrap(), team);
    let mut definition = role.definition;
    definition.effort = Some("high".into());
    p.store
        .update_role(role.reference, definition, &catalog())
        .unwrap();
    assert_eq!(p.store.task_execution_snapshot(task.id).unwrap(), team);
    assert_eq!(
        db.query_row(
            "SELECT data FROM role_revisions WHERE role_id=?1 AND revision=?2",
            rusqlite::params![role.reference.id, role.reference.revision],
            |r| r.get::<_, String>(0)
        )
        .unwrap(),
        raw_role
    );
    assert_eq!(
        db.query_row(
            "SELECT data FROM team_revisions WHERE team_id=?1 AND revision=?2",
            rusqlite::params![team.reference.id, team.reference.revision],
            |r| r.get::<_, String>(0)
        )
        .unwrap(),
        raw_team
    );
}

#[test]
fn crews_list_roles_and_teams_without_publishing_task_local_compositions() {
    let mut p = Project::new();
    let initial = p.store.crews().unwrap();
    assert_eq!(
        initial.len(),
        p.store.roles().unwrap().len() + p.store.teams().unwrap().len()
    );
    assert!(initial
        .iter()
        .any(|crew| matches!(crew, Crew::Role(role) if role.reference.id == 1)));
    assert!(initial
        .iter()
        .any(|crew| matches!(crew, Crew::Team(team) if team.reference.id == 1)));
    let initial = p.store.default_team().unwrap();
    let lead = initial
        .config
        .roles
        .iter()
        .find(|r| Some(r.id.as_str()) == initial.config.orchestrator.as_deref())
        .unwrap()
        .definition
        .unwrap();
    let mut definition = p.store.role_revision(lead).unwrap().definition;
    definition.model = Some(model("a"));
    definition.effort = Some("low".into());
    let role = p.store.update_role(lead, definition, &catalog()).unwrap();
    let before = p.store.crews().unwrap();
    let workspace = p.root.path().join("crew-role");
    fs::create_dir(&workspace).unwrap();
    let task = p
        .store
        .create_task_with_crew(
            "One role",
            &workspace,
            &CrewSelection::Role {
                role: role.reference,
            },
        )
        .unwrap();
    let pinned = p.store.task_execution_snapshot(task.id).unwrap();
    assert_eq!(pinned.config.composition, CompositionKind::AdHoc);
    assert_eq!(pinned.config.roles[0].definition, Some(role.reference));
    assert_eq!(
        pinned
            .config
            .configured_execution(&pinned.config.roles[0].id, None)
            .unwrap(),
        (model("a"), "low".into())
    );
    assert_eq!(p.store.crews().unwrap(), before);
    let raw = serde_json::to_string(&pinned).unwrap();
    let mut definition = role.definition;
    definition.effort = Some("high".into());
    p.store
        .update_role(role.reference, definition, &catalog())
        .unwrap();
    p.reopen();
    assert_eq!(
        serde_json::to_string(&p.store.task_execution_snapshot(task.id).unwrap()).unwrap(),
        raw
    );
    assert!(p
        .store
        .create_task_with_crew(
            "Stale role",
            &workspace,
            &CrewSelection::Role {
                role: role.reference
            }
        )
        .is_err());
    let db = rusqlite::Connection::open(&p.db).unwrap();
    assert_eq!(
        db.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
            .unwrap(),
        33
    );
    assert_eq!(
        db.query_row("SELECT count(*) FROM tasks", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        1
    );
}

#[test]
fn crew_selection_pins_saved_team_or_ad_hoc_roles_and_rejects_stale_references() {
    let mut p = Project::new();
    let role = configured_lead(&mut p.store, "a");
    let reader = user_role(&mut p.store, "Reader crew", "b");
    let team = p
        .store
        .create_role_team(
            "Saved crew",
            &[RoleBinding {
                speed: Default::default(),
                role: role.reference,
                model: None,
                effort: None,
                required: false,
            }],
            Some(role.reference.id),
            &catalog(),
        )
        .unwrap();
    let workspace = p.root.path().join("crew-team");
    fs::create_dir(&workspace).unwrap();
    let task = p
        .store
        .create_task_with_crew(
            "Saved team",
            &workspace,
            &CrewSelection::Team {
                team: team.reference,
            },
        )
        .unwrap();
    assert_eq!(task.team, Some(team.reference));
    assert_eq!(p.store.task_execution_snapshot(task.id).unwrap(), team);
    let mut config = team.config.clone();
    config.name = "Edited team".into();
    p.store.update_team(team.reference, config).unwrap();
    assert!(p
        .store
        .create_task_with_crew(
            "Stale team",
            &workspace,
            &CrewSelection::Team {
                team: team.reference
            }
        )
        .is_err());
    assert_eq!(p.store.task_execution_snapshot(task.id).unwrap(), team);
    let before = p.store.crews().unwrap();
    let adhoc = p
        .store
        .create_task_with_crew(
            "Ad hoc",
            &workspace,
            &CrewSelection::AdHoc {
                roles: vec![role.reference, reader.reference],
                planner: None,
            },
        )
        .unwrap();
    let pinned = p.store.task_execution_snapshot(adhoc.id).unwrap();
    assert_eq!(pinned.config.roles.len(), 2);
    assert_eq!(
        pinned.config.orchestrator.as_deref(),
        Some(pinned.config.roles[0].id.as_str())
    );
    assert_eq!(p.store.crews().unwrap(), before);
}

#[test]
fn symbols_survive_role_edits_and_legacy_snapshots_without_rewriting_history() {
    let mut p = Project::new();
    let roles = p.store.roles().unwrap();
    for (name, expected) in [
        ("Lead", RoleSymbol::Compass),
        ("Architecture", RoleSymbol::Layers),
        ("Implementation", RoleSymbol::Code),
        ("Verification", RoleSymbol::ShieldCheck),
        ("Computer Use", RoleSymbol::Cursor),
        ("Design", RoleSymbol::Eye),
        ("Writing", RoleSymbol::Pen),
        ("Diagram", RoleSymbol::Nodes),
    ] {
        assert_eq!(
            roles
                .iter()
                .find(|r| r.definition.name == name)
                .unwrap()
                .definition
                .symbol,
            expected
        );
    }
    let lead = roles.iter().find(|r| r.definition.name == "Lead").unwrap();
    let task = p.task("pinned-symbol", None);
    let snapshot = p.store.execution_snapshot(task.team.unwrap()).unwrap();
    let mut edited = lead.definition.clone();
    edited.symbol = RoleSymbol::Bug;
    p.store.update_role(lead.reference, edited, &[]).unwrap();
    assert_eq!(
        p.store.default_team().unwrap().config.roles[0].symbol,
        RoleSymbol::Bug
    );
    assert_eq!(
        p.store.execution_snapshot(task.team.unwrap()).unwrap(),
        snapshot
    );
    let db = rusqlite::Connection::open(&p.db).unwrap();
    let mut legacy = serde_json::to_value(&snapshot.config).unwrap();
    for role in legacy["roles"].as_array_mut().unwrap() {
        role.as_object_mut().unwrap().remove("symbol");
    }
    let raw = legacy.to_string();
    db.execute(
        "UPDATE team_revisions SET data=?3 WHERE team_id=?1 AND revision=?2",
        rusqlite::params![snapshot.reference.id, snapshot.reference.revision, raw],
    )
    .unwrap();
    p.reopen();
    assert_eq!(
        p.store
            .execution_snapshot(snapshot.reference)
            .unwrap()
            .config
            .roles[0]
            .symbol,
        RoleSymbol::Compass
    );
    assert_eq!(
        db.query_row(
            "SELECT data FROM team_revisions WHERE team_id=?1 AND revision=?2",
            rusqlite::params![snapshot.reference.id, snapshot.reference.revision],
            |r| r.get::<_, String>(0)
        )
        .unwrap(),
        raw
    );
    let mut explicit = legacy["roles"][0].clone();
    explicit["symbol"] = serde_json::json!("sparkles");
    assert_eq!(
        serde_json::from_value::<ExecutionRole>(explicit.clone())
            .unwrap()
            .symbol,
        RoleSymbol::Sparkles
    );
    for name in [
        "Architecture",
        "Computer Use",
        "Design",
        "Writing",
        "Diagram",
    ] {
        let mut custom = legacy["roles"][0].clone();
        custom["name"] = serde_json::json!(name);
        assert_eq!(
            serde_json::from_value::<ExecutionRole>(custom)
                .unwrap()
                .symbol,
            RoleSymbol::Sparkles
        );
    }
    explicit["symbol"] = serde_json::json!("unknown");
    assert!(serde_json::from_value::<ExecutionRole>(explicit).is_err());
}

#[test]
fn permission_migration_preserves_pinned_tasks_and_advances_only_current_teams() {
    let mut p = Project::new();
    let saved = p.store.create_team(config("Historical", "a")).unwrap();
    let old_task = p.task("old-permissions", Some(saved.reference.id));
    let raw = rusqlite::Connection::open(&p.db).unwrap();
    let mut legacy = serde_json::to_value(&saved.config).unwrap();
    legacy
        .as_object_mut()
        .unwrap()
        .remove("permission_contract");
    for role in legacy["roles"].as_array_mut().unwrap() {
        role["kind"] = serde_json::json!(if role["id"] == "architecture" {
            "read_only"
        } else {
            "work"
        });
    }
    let original = legacy.to_string();
    raw.execute(
        "UPDATE team_revisions SET data=?1 WHERE team_id=?2 AND revision=?3",
        rusqlite::params![original, saved.reference.id, saved.reference.revision],
    )
    .unwrap();
    raw.execute_batch("ALTER TABLE tasks DROP COLUMN observed_cleanup; ALTER TABLE tasks DROP COLUMN initial_delivery; DROP INDEX timeline_chapters; ALTER TABLE user_messages DROP COLUMN delivery; ALTER TABLE user_messages DROP COLUMN delivered_ms; ALTER TABLE user_messages DROP COLUMN delivered_attempt_id;").unwrap();
    raw.pragma_update(None, "user_version", 22).unwrap();
    p.reopen();
    let historical = p.store.execution_snapshot(saved.reference).unwrap();
    assert_eq!(
        historical.config.permission_contract,
        PermissionContract::LegacyRoles
    );
    assert_eq!(
        p.store.task(old_task.id).unwrap().team,
        Some(saved.reference)
    );
    assert_eq!(
        orchestration::ModelRequest::configured(
            &historical,
            "architecture",
            None,
            "Inspect",
            "legacy"
        )
        .unwrap()
        .purpose,
        Purpose::ReadOnly
    );
    let retained: String = raw
        .query_row(
            "SELECT data FROM team_revisions WHERE team_id=?1 AND revision=?2",
            rusqlite::params![saved.reference.id, saved.reference.revision],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(retained, original);
    let current = p
        .store
        .teams()
        .unwrap()
        .into_iter()
        .find(|t| t.reference.id == saved.reference.id)
        .unwrap();
    assert_eq!(current.reference.revision, saved.reference.revision + 1);
    assert_eq!(
        current.config.permission_contract,
        PermissionContract::PerCall
    );
    assert!(current.config.roles.iter().all(|r| r.kind.is_none()));
    let new_task = p.task("new-permissions", Some(current.reference.id));
    let mut work = proposal("a");
    work.role = "architecture".into();
    work.purpose = Some(Purpose::Work);
    assert!(start(&mut p.store, old_task.id, work.clone())
        .unwrap_err()
        .to_string()
        .contains("cannot write"));
    assert!(
        start(&mut p.store, new_task.id, work)
            .unwrap()
            .assignment
            .writes_workspace
    );
    p.reopen();
    assert_eq!(
        p.store
            .teams()
            .unwrap()
            .into_iter()
            .find(|t| t.reference.id == saved.reference.id)
            .unwrap()
            .reference,
        current.reference
    );
}

#[test]
fn new_crews_require_a_lead_without_reinterpreting_a_single_specialist() {
    let mut p = Project::new();
    let original = p.store.default_team().unwrap();
    let mut config = original.config.clone();
    config.orchestrator = None;
    assert!(p.store.update_team(original.reference, config).is_err());
    let mut config = original.config.clone();
    config
        .roles
        .retain(|r| Some(&r.id) != config.orchestrator.as_ref());
    assert!(p.store.update_team(original.reference, config).is_err());
    assert_eq!(p.store.default_team().unwrap(), original);
    let specialist = user_role(&mut p.store, "Designer", "a");
    let workspace = p.root.path().join("missing-lead");
    fs::create_dir(&workspace).unwrap();
    assert!(p
        .store
        .create_task_with_crew(
            "Design",
            &workspace,
            &CrewSelection::Role {
                role: specialist.reference
            }
        )
        .is_err());
    assert!(p
        .store
        .create_task_with_roles("Design", &workspace, &[specialist.reference], None)
        .is_err());
    let error = p
        .store
        .create_task_with_roles(
            "Lead design",
            &workspace,
            &[specialist.reference],
            Some(specialist.reference.id),
        )
        .unwrap_err();
    assert!(error
        .to_string()
        .contains("다른 역할은 리드로 지정할 수 없습니다"));
    let mut config = original.config.clone();
    config.orchestrator = Some("implementation".into());
    assert!(p
        .store
        .create_team(config.clone())
        .unwrap_err()
        .to_string()
        .contains("Lead"));
    assert!(p.store.update_team(original.reference, config).is_err());
    let lead = configured_lead(&mut p.store, "a");
    let mut renamed = lead.definition.clone();
    renamed.name = "Designer".into();
    assert!(p
        .store
        .update_role(lead.reference, renamed, &catalog())
        .is_err());
    let mut impersonated = specialist.definition.clone();
    impersonated.name = "Lead".into();
    assert!(p
        .store
        .update_role(specialist.reference, impersonated, &catalog())
        .is_err());
    assert!(p.store.delete_role(lead.reference).is_err());
}

#[test]
fn deleting_roles_preserves_history_and_requires_removal_from_every_saved_team() {
    let mut p = Project::new();
    let lead = configured_lead(&mut p.store, "a");
    let specialist = user_role(&mut p.store, "Designer", "a");
    let bindings: Vec<_> = [lead.reference, specialist.reference]
        .into_iter()
        .map(|role| RoleBinding {
            speed: Default::default(),
            role,
            model: None,
            effort: None,
            required: false,
        })
        .collect();
    let team = p
        .store
        .create_role_team("Design", &bindings, Some(lead.reference.id), &catalog())
        .unwrap();
    let copy = p.store.copy_team(team.reference, "Design copy").unwrap();
    let task = p.task("saved-role-history", Some(team.reference.id));
    let workspace = p.root.path().join("ad-hoc-role-history");
    fs::create_dir(&workspace).unwrap();
    let ad_hoc = p
        .store
        .create_task_with_roles(
            "Design",
            &workspace,
            &[lead.reference, specialist.reference],
            Some(lead.reference.id),
        )
        .unwrap();
    let pinned_ad_hoc = p.store.task_execution_snapshot(ad_hoc.id).unwrap();
    assert!(p.store.delete_role(specialist.reference).is_err());
    assert!(p.store.delete_role(lead.reference).is_err());
    let mut invalid = team.config.clone();
    invalid
        .roles
        .retain(|r| r.definition != Some(lead.reference));
    assert!(p.store.update_team(team.reference, invalid).is_err());
    for (index, saved) in [team.clone(), copy].into_iter().enumerate() {
        let mut config = saved.config;
        config
            .roles
            .retain(|r| r.definition != Some(specialist.reference));
        p.store.update_team(saved.reference, config).unwrap();
        if index == 0 {
            assert!(p.store.delete_role(specialist.reference).is_err());
        }
    }
    let mut definition = specialist.definition.clone();
    definition.instructions = "Inspect the requested design".into();
    let latest = p
        .store
        .update_role(specialist.reference, definition, &catalog())
        .unwrap();
    assert!(p.store.delete_role(specialist.reference).is_err());
    p.store.delete_role(latest.reference).unwrap();
    p.reopen();
    assert!(!p
        .store
        .roles()
        .unwrap()
        .iter()
        .any(|r| r.reference.id == specialist.reference.id));
    assert!(!p
        .store
        .crews()
        .unwrap()
        .iter()
        .any(|c| matches!(c, Crew::Role(r) if r.reference.id == specialist.reference.id)));
    assert_eq!(
        p.store
            .role_revision(specialist.reference)
            .unwrap()
            .definition,
        specialist.definition
    );
    assert_eq!(
        p.store.role_revision(latest.reference).unwrap().definition,
        latest.definition
    );
    assert_eq!(p.store.task_execution_snapshot(task.id).unwrap(), team);
    assert_eq!(
        p.store.task_execution_snapshot(ad_hoc.id).unwrap(),
        pinned_ad_hoc
    );
    assert!(p
        .store
        .update_role(latest.reference, latest.definition.clone(), &catalog())
        .is_err());
    assert!(p.store.delete_role(latest.reference).is_err());
    assert!(p
        .store
        .create_task_with_roles(
            "Deleted",
            &workspace,
            &[latest.reference],
            Some(latest.reference.id)
        )
        .is_err());
    assert!(p
        .store
        .create_role_team(
            "Deleted",
            &[RoleBinding {
                speed: Default::default(),
                role: latest.reference,
                model: None,
                effort: None,
                required: false
            }],
            Some(latest.reference.id),
            &catalog()
        )
        .is_err());
    assert!(p
        .store
        .copy_team(team.reference, "Revive deleted role")
        .is_err());
    let current = p
        .store
        .teams()
        .unwrap()
        .into_iter()
        .find(|t| t.reference.id == team.reference.id)
        .unwrap();
    assert!(p.store.update_team(current.reference, team.config).is_err());
    assert!(p.store.report(task.id).unwrap().attempts.is_empty());
}

#[test]
fn v25_role_deletion_migration_preserves_saved_json() {
    let mut p = Project::new();
    let role = user_role(&mut p.store, "Archived design", "a");
    let lead = configured_lead(&mut p.store, "a");
    let workspace = p.root.path().join("v25-role-history");
    fs::create_dir(&workspace).unwrap();
    let task = p
        .store
        .create_task_with_roles(
            "Design",
            &workspace,
            &[role.reference, lead.reference],
            None,
        )
        .unwrap();
    let pinned = p.store.task_execution_snapshot(task.id).unwrap();
    let db = rusqlite::Connection::open(&p.db).unwrap();
    let before: String = db
        .query_row(
            "SELECT data FROM role_revisions WHERE role_id=?1 AND revision=?2",
            rusqlite::params![role.reference.id, role.reference.revision],
            |r| r.get(0),
        )
        .unwrap();
    db.execute_batch("ALTER TABLE tasks DROP COLUMN observed_cleanup; ALTER TABLE roles DROP COLUMN deleted; PRAGMA user_version=25;")
        .unwrap();
    p.reopen();
    assert_eq!(
        db.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
            .unwrap(),
        33
    );
    assert!(p
        .store
        .roles()
        .unwrap()
        .iter()
        .any(|r| r.reference == role.reference));
    p.store.delete_role(role.reference).unwrap();
    p.reopen();
    let after: String = db
        .query_row(
            "SELECT data FROM role_revisions WHERE role_id=?1 AND revision=?2",
            rusqlite::params![role.reference.id, role.reference.revision],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(before, after);
    assert_eq!(p.store.task_execution_snapshot(task.id).unwrap(), pinned);
}

#[test]
fn v27_upgrade_repairs_current_crews_and_preserves_task_compositions() {
    for prior_lead in [
        "present",
        "renamed",
        "deleted",
        "specialist",
        "explicit_duplicate",
        "ambiguous_duplicate",
    ] {
        let mut p = Project::new();
        let task = p.task("historical", None);
        let mut team = p.store.default_team().unwrap();
        let lead = p
            .store
            .roles()
            .unwrap()
            .into_iter()
            .find(|r| r.definition.name == "Lead")
            .unwrap();
        let db = rusqlite::Connection::open(&p.db).unwrap();
        // These team-wide choices must not configure a newly added Lead.
        team.config.preferences = ExecutionPreferences {
            speed: Default::default(),
            model: Preference::Fixed(model("b")),
            effort: Preference::Fixed(Effort::ModelDefined),
        };
        let implementation = team
            .config
            .roles
            .iter_mut()
            .find(|r| r.id == "implementation")
            .unwrap();
        implementation.inherits_role_model = false;
        implementation.inherits_role_effort = false;
        implementation.execution = ExecutionOverrides {
            speed: Default::default(),
            model: Some(Preference::Fixed(model("a"))),
            effort: Some(Preference::Fixed("high".into())),
        };
        implementation.functions.push("custom".into());
        let mut role = p
            .store
            .role_revision(implementation.definition.unwrap())
            .unwrap();
        role.definition.functions.push(RoleFunction {
            id: "custom".into(),
            name: "Existing function".into(),
            instructions: "Keep this choice".into(),
            calls_model: true,
        });
        db.execute(
            "UPDATE role_revisions SET data=?3 WHERE role_id=?1 AND revision=?2",
            rusqlite::params![
                role.reference.id,
                role.reference.revision,
                serde_json::to_string(&role).unwrap()
            ],
        )
        .unwrap();
        team.config.functions.push(ExecutionFunction {
            id: "custom".into(),
            name: "Existing function".into(),
            instructions: "Keep this choice".into(),
            execution: Some(ExecutionOverrides {
                speed: Default::default(),
                model: Some(Preference::Fixed(model("a"))),
                effort: Some(Preference::Fixed("high".into())),
            }),
        });
        // v27 allowed these saved states through role and team editing.
        match prior_lead {
            "renamed" => {
                db.execute(
                    "UPDATE role_revisions SET data=json_set(data,'$.definition.name','Coordinator') WHERE role_id=?1 AND revision=?2",
                    rusqlite::params![lead.reference.id, lead.reference.revision],
                ).unwrap();
                team.config.roles[0].name = "Coordinator".into();
            }
            "deleted" => {
                team.config
                    .roles
                    .retain(|r| r.definition != Some(lead.reference));
                team.config.orchestrator = Some("implementation".into());
                db.execute(
                    "DELETE FROM team_roles WHERE role_id=?1",
                    [lead.reference.id],
                )
                .unwrap();
                db.execute(
                    "UPDATE roles SET deleted=1 WHERE id=?1",
                    [lead.reference.id],
                )
                .unwrap();
            }
            "specialist" => team.config.orchestrator = Some("implementation".into()),
            "explicit_duplicate" | "ambiguous_duplicate" => {
                let duplicate = &mut team.config.roles[1];
                duplicate.name = "Lead".into();
                let reference = duplicate.definition.unwrap();
                db.execute(
                    "UPDATE role_revisions SET data=json_set(data,'$.definition.name','Lead') WHERE role_id=?1 AND revision=?2",
                    rusqlite::params![reference.id, reference.revision],
                ).unwrap();
                if prior_lead == "ambiguous_duplicate" {
                    team.config.orchestrator = Some("implementation".into());
                }
            }
            _ => {}
        }
        db.execute(
            "UPDATE team_revisions SET data=?3 WHERE team_id=?1 AND revision=?2",
            rusqlite::params![
                team.reference.id,
                team.reference.revision,
                serde_json::to_string(&team.config).unwrap()
            ],
        )
        .unwrap();
        assert_eq!(
            p.store.set_default_team(team.reference.id).is_err(),
            !matches!(prior_lead, "present" | "explicit_duplicate")
        );
        let saved_json = |table: &str, id: &str| -> Vec<(i64, i64, String)> {
            db.prepare(&format!(
                "SELECT {id},revision,data FROM {table} ORDER BY {id},revision"
            ))
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
        };
        let roles_before = saved_json("role_revisions", "role_id");
        let teams_before = saved_json("team_revisions", "team_id");
        db.execute_batch("ALTER TABLE tasks DROP COLUMN observed_cleanup; PRAGMA user_version=27;")
            .unwrap();
        if prior_lead == "renamed" {
            db.execute_batch("CREATE TRIGGER reject_lead BEFORE INSERT ON roles BEGIN SELECT RAISE(ABORT,'fixture'); END;").unwrap();
            assert!(Store::open(&p.db).is_err());
            assert_eq!(
                db.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
                    .unwrap(),
                27
            );
            let migrated: bool = db.query_row(
                "SELECT EXISTS(SELECT 1 FROM pragma_table_info('tasks') WHERE name='observed_cleanup')", [], |r| r.get(0),
            ).unwrap();
            assert!(!migrated);
            assert_eq!(saved_json("role_revisions", "role_id"), roles_before);
            db.execute_batch("DROP TRIGGER reject_lead;").unwrap();
        }
        p.reopen();
        let migrated = !matches!(prior_lead, "present" | "explicit_duplicate");
        let added = matches!(prior_lead, "renamed" | "deleted" | "ambiguous_duplicate");
        let current = p.store.default_team().unwrap();
        assert_eq!(current.reference.id, team.reference.id);
        assert_eq!(
            current.reference.revision,
            team.reference.revision + i64::from(migrated)
        );
        let selected = current
            .config
            .roles
            .iter()
            .find(|r| Some(&r.id) == current.config.orchestrator.as_ref())
            .unwrap();
        assert_eq!(selected.name, "Lead");
        let restored = p.store.role_revision(selected.definition.unwrap()).unwrap();
        assert_eq!(restored.definition.model, None);
        assert_eq!(restored.definition.effort, None);
        assert_eq!(restored.reference == lead.reference, !added);
        let mut expected = team.config.clone();
        if added {
            assert_eq!(selected.execution.model, Some(Preference::Sitta));
            assert_eq!(selected.execution.effort, Some(Preference::Sitta));
            assert!(selected.inherits_role_model && selected.inherits_role_effort);
            assert!(current
                .config
                .configured_execution(&selected.id, None)
                .is_err());
            expected.roles.push(selected.clone());
        }
        if migrated {
            expected.orchestrator = Some(selected.id.clone());
            expected
                .roles
                .iter_mut()
                .find(|r| r.id == selected.id)
                .unwrap()
                .required = true;
        }
        assert_eq!(current.config, expected);
        let roles_after = saved_json("role_revisions", "role_id");
        assert!(roles_after.starts_with(&roles_before));
        assert_eq!(roles_after.len(), roles_before.len() + usize::from(added));
        let teams_after = saved_json("team_revisions", "team_id");
        assert!(teams_after.starts_with(&teams_before));
        assert_eq!(
            teams_after.len(),
            teams_before.len() + usize::from(migrated)
        );
        assert_eq!(p.store.task_execution_snapshot(task.id).unwrap(), team);
        p.reopen();
        assert_eq!(saved_json("role_revisions", "role_id"), roles_after);
        assert_eq!(saved_json("team_revisions", "team_id"), teams_after);
        p.store.set_default_team(current.reference.id).unwrap();
        let mut definition = restored.definition;
        definition.model = Some(model("a"));
        definition.effort = Some("low".into());
        let configured = p
            .store
            .update_role(restored.reference, definition, &catalog())
            .unwrap();
        if matches!(prior_lead, "explicit_duplicate" | "ambiguous_duplicate") {
            let current = p.store.default_team().unwrap();
            let bindings: Vec<_> = current
                .config
                .roles
                .iter()
                .map(|r| RoleBinding {
                    speed: Default::default(),
                    role: r.definition.unwrap(),
                    model: None,
                    effort: None,
                    required: r.required,
                })
                .collect();
            let specialist = current
                .config
                .roles
                .iter()
                .find(|r| r.name == "Implementation")
                .unwrap()
                .definition
                .unwrap();
            assert!(p
                .store
                .update_role_team(
                    current.reference,
                    &bindings,
                    Some(specialist.id),
                    &catalog()
                )
                .is_err());
            assert!(p
                .store
                .create_role_team("Ambiguous new crew", &bindings, None, &catalog())
                .is_err());
            let updated = p
                .store
                .update_role_team(current.reference, &bindings, None, &catalog())
                .unwrap();
            let chosen = updated
                .config
                .roles
                .iter()
                .find(|r| Some(&r.id) == updated.config.orchestrator.as_ref())
                .unwrap();
            assert_eq!(chosen.definition, Some(configured.reference));
        }
        let workspace = p.root.path().join("new-lead");
        fs::create_dir(&workspace).unwrap();
        let new_task = p
            .store
            .create_task_with_roles("New work", &workspace, &[configured.reference], None)
            .unwrap();
        let snapshot = p.store.task_execution_snapshot(new_task.id).unwrap();
        let selected = snapshot.config.orchestrator.as_deref().unwrap();
        assert_eq!(
            snapshot
                .config
                .roles
                .iter()
                .find(|r| r.id == selected)
                .unwrap()
                .definition,
            Some(configured.reference)
        );
        assert_eq!(p.store.task_execution_snapshot(task.id).unwrap(), team);
    }
}

#[test]
fn v27_lead_migration_leaves_archived_and_task_local_revisions_unchanged() {
    let mut p = Project::new();
    for mut role in p
        .store
        .roles()
        .unwrap()
        .into_iter()
        .filter(|r| matches!(r.definition.name.as_str(), "Lead" | "Implementation"))
    {
        role.definition.model = Some(model("a"));
        role.definition.effort = Some("low".into());
        p.store
            .update_role(role.reference, role.definition, &catalog())
            .unwrap();
    }
    let default = p.store.default_team().unwrap();
    let archived = p.store.copy_team(default.reference, "Archived").unwrap();
    p.store.delete_team(archived.reference, None).unwrap();
    let selected: Vec<_> = default
        .config
        .roles
        .iter()
        .filter(|r| matches!(r.name.as_str(), "Lead" | "Implementation"))
        .map(|r| r.definition.unwrap())
        .collect();
    let workspace = p.root.path().join("task-local");
    fs::create_dir(&workspace).unwrap();
    let task = p
        .store
        .create_task_with_roles("Historical", &workspace, &selected, None)
        .unwrap();
    let db = rusqlite::Connection::open(&p.db).unwrap();
    let mut preserved = Vec::new();
    for reference in [archived.reference, task.team.unwrap()] {
        let mut snapshot = p.store.execution_snapshot(reference).unwrap();
        snapshot.config.orchestrator = snapshot
            .config
            .roles
            .iter()
            .find(|r| r.name == "Implementation")
            .map(|r| r.id.clone());
        let raw = serde_json::to_string(&snapshot.config).unwrap();
        db.execute(
            "UPDATE team_revisions SET data=?3 WHERE team_id=?1 AND revision=?2",
            rusqlite::params![reference.id, reference.revision, raw],
        )
        .unwrap();
        preserved.push((snapshot, raw));
    }
    db.execute_batch("ALTER TABLE tasks DROP COLUMN observed_cleanup; PRAGMA user_version=27;")
        .unwrap();
    p.reopen();
    assert_eq!(p.store.default_team().unwrap(), default);
    for (snapshot, raw) in preserved {
        assert_eq!(
            p.store.execution_snapshot(snapshot.reference).unwrap(),
            snapshot
        );
        assert_eq!(
            db.query_row(
                "SELECT data FROM team_revisions WHERE team_id=?1 AND revision=?2",
                rusqlite::params![snapshot.reference.id, snapshot.reference.revision],
                |r| r.get::<_, String>(0)
            )
            .unwrap(),
            raw
        );
        assert_eq!(
            db.query_row(
                "SELECT revision FROM teams WHERE id=?1",
                [snapshot.reference.id],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            snapshot.reference.revision
        );
    }
    assert_eq!(p.store.task(task.id).unwrap().team, task.team);
}

#[test]
fn editing_a_team_keeps_lead_and_rejects_a_specialist_as_lead() {
    let mut p = Project::new();
    let lead = configured_lead(&mut p.store, "a");
    let specialist = user_role(&mut p.store, "Designer", "a");
    let bindings = [
        lead_binding(lead.reference),
        lead_binding(specialist.reference),
    ];
    let team = p
        .store
        .create_role_team("Design", &bindings, None, &catalog())
        .unwrap();
    let task = p.task("team-lead-history", Some(team.reference.id));
    assert!(p
        .store
        .create_role_team(
            "Invalid",
            &bindings,
            Some(specialist.reference.id),
            &catalog()
        )
        .is_err());
    assert!(p
        .store
        .update_role_team(
            team.reference,
            &bindings,
            Some(specialist.reference.id),
            &catalog()
        )
        .is_err());
    assert!(p
        .store
        .update_role_team(
            team.reference,
            &[lead_binding(specialist.reference)],
            None,
            &catalog()
        )
        .is_err());
    let updated = p
        .store
        .update_role_team(team.reference, &bindings, None, &catalog())
        .unwrap();
    assert_eq!(updated.config.orchestrator, team.config.orchestrator);
    assert_eq!(p.store.task_execution_snapshot(task.id).unwrap(), team);
}

#[test]
fn membership_edits_preserve_function_execution_until_its_role_settings_change() {
    for change in [
        "membership",
        "namespace",
        "model",
        "effort",
        "model_inheritance",
        "effort_inheritance",
    ] {
        let mut p = Project::new();
        let role = configured_lead(&mut p.store, "a");
        let mut definition = role.definition;
        definition.functions.push(RoleFunction {
            id: "design".into(),
            name: "Design".into(),
            instructions: "Inspect design".into(),
            calls_model: true,
        });
        let role = p
            .store
            .update_role(role.reference, definition, &catalog())
            .unwrap();
        let extra = user_role(&mut p.store, "Additional role", "a");
        let mut binding = RoleBinding {
            speed: Default::default(),
            role: role.reference,
            model: Some(model("a")),
            effort: Some("high".into()),
            required: false,
        };
        let team = p
            .store
            .create_role_team(
                "Design",
                &[binding.clone()],
                Some(role.reference.id),
                &catalog(),
            )
            .unwrap();
        let mut config = team.config;
        config.functions[0].execution = Some(ExecutionOverrides {
            speed: Default::default(),
            model: Some(Preference::Fixed(model("b"))),
            effort: Some(Preference::Fixed(Effort::ModelDefined)),
        });
        if change == "namespace" {
            config.orchestrator = Some("saved-lead".into());
            config.roles[0].id = "saved-lead".into();
            config.functions[0].id = "saved-lead/design".into();
            config.roles[0].functions = vec![config.functions[0].id.clone()];
        }
        let team = p.store.update_team(team.reference, config).unwrap();
        let task = p.task("function-history", Some(team.reference.id));
        match change {
            "model" => {
                binding.model = Some(model("b"));
                binding.effort = Some(Effort::ModelDefined);
            }
            "effort" => binding.effort = Some("low".into()),
            "model_inheritance" => binding.model = None,
            "effort_inheritance" => binding.effort = None,
            _ => {}
        }
        let updated = p
            .store
            .update_role_team(
                team.reference,
                &[
                    binding,
                    RoleBinding {
                        speed: Default::default(),
                        role: extra.reference,
                        model: None,
                        effort: None,
                        required: false,
                    },
                ],
                None,
                &catalog(),
            )
            .unwrap();
        let member = updated
            .config
            .roles
            .iter()
            .find(|r| r.definition == Some(role.reference))
            .unwrap();
        let actual = updated
            .config
            .configured_execution(&member.id, Some(&member.functions[0]))
            .unwrap();
        let expected = match change {
            "membership" | "namespace" | "model" => (model("b"), Effort::ModelDefined),
            "model_inheritance" => (model("a"), "high".into()),
            _ => (model("a"), "low".into()),
        };
        assert_eq!(actual, expected, "{change}");
        if !matches!(change, "membership" | "namespace") {
            assert_eq!(
                updated.config.functions[0].execution,
                Some(ExecutionOverrides::default())
            );
        }
        // The normal team writer also rejects invalid inherited function overrides.
        p.store
            .update_team(updated.reference, updated.config)
            .unwrap();
        assert_eq!(p.store.task_execution_snapshot(task.id).unwrap(), team);
    }
}

#[test]
fn historical_non_lead_orchestrator_stays_readable_but_cannot_start_new_tasks() {
    let mut p = Project::new();
    let team = p.store.create_team(config("Historical crew", "a")).unwrap();
    let task = p.task("old-lead-binding", Some(team.reference.id));
    let mut historical = team.config.clone();
    historical.orchestrator = Some("implementation".into());
    let raw = serde_json::to_string(&historical).unwrap();
    let db = rusqlite::Connection::open(&p.db).unwrap();
    db.execute(
        "UPDATE team_revisions SET data=?1 WHERE team_id=?2 AND revision=?3",
        rusqlite::params![raw, team.reference.id, team.reference.revision],
    )
    .unwrap();
    p.reopen();
    assert_eq!(
        p.store.task_execution_snapshot(task.id).unwrap().config,
        historical
    );
    let workspace = p.root.path().join("new-task");
    fs::create_dir(&workspace).unwrap();
    assert!(p
        .store
        .create_task_with_team("new task", &workspace, Some(team.reference.id))
        .unwrap_err()
        .to_string()
        .contains("Lead"));
    assert_eq!(
        db.query_row(
            "SELECT data FROM team_revisions WHERE team_id=?1 AND revision=?2",
            rusqlite::params![team.reference.id, team.reference.revision],
            |r| r.get::<_, String>(0)
        )
        .unwrap(),
        raw
    );
}

#[test]
fn fresh_install_has_eight_roles_and_four_default_crew_members() {
    let mut p = Project::new();
    let names = |roles: Vec<RoleRevision>| {
        roles
            .into_iter()
            .map(|r| r.definition.name)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        names(p.store.roles().unwrap()),
        [
            "Lead",
            "Architecture",
            "Implementation",
            "Verification",
            "Computer Use",
            "Design",
            "Writing",
            "Diagram"
        ]
    );
    let team = p.store.default_team().unwrap();
    assert_eq!(
        team.config
            .roles
            .iter()
            .map(|r| r.name.as_str())
            .collect::<Vec<_>>(),
        ["Lead", "Architecture", "Implementation", "Verification"]
    );
    assert!(team
        .config
        .roles
        .iter()
        .all(|r| r.inherits_role_model && r.inherits_role_effort));
    p.reopen();
    assert_eq!(p.store.roles().unwrap().len(), 8);
    assert_eq!(p.store.default_team().unwrap(), team);
}

#[test]
fn first_run_recommendations_cover_roles_outside_the_default_crew() {
    let recommendations = [
        "orchestrator",
        "architecture",
        "implementation",
        "verification",
        "computer_use",
        "design",
        "writing",
        "diagram",
    ]
    .map(|id| TeamRecommendation {
        target: RecommendationTarget::Role(id.into()),
        model: model("a"),
        effort: Effort::Level("high".into()),
    });
    let roles = RoleDefinition::recommended(&recommendations, &catalog()).unwrap();
    assert_eq!(roles.len(), 8);
    assert!(roles
        .iter()
        .all(|r| r.model == Some(model("a")) && r.effort == Some(Effort::Level("high".into()))));
    let mut unsupported = recommendations;
    unsupported[6].effort = Effort::Level("unknown".into());
    assert!(RoleDefinition::recommended(&unsupported, &catalog()).is_err());
}

#[test]
fn saved_explore_general_crews_and_tasks_are_not_converted() {
    let mut p = Project::new();
    for (old, name, symbol) in [
        ("Architecture", "Explore", RoleSymbol::MagnifyingGlass),
        ("Design", "General", RoleSymbol::Sparkles),
    ] {
        let role = p
            .store
            .roles()
            .unwrap()
            .into_iter()
            .find(|r| r.definition.name == old)
            .unwrap();
        let mut definition = role.definition;
        definition.name = name.into();
        definition.symbol = symbol;
        definition.instructions = format!("Saved {name} instructions");
        p.store
            .update_role(role.reference, definition, &[])
            .unwrap();
    }
    let task = p.task("saved-roles", None);
    let roles = p.store.roles().unwrap();
    let crews = p.store.crews().unwrap();
    let snapshot = p.store.task_execution_snapshot(task.id).unwrap();
    p.reopen();
    assert_eq!(p.store.roles().unwrap(), roles);
    assert_eq!(p.store.crews().unwrap(), crews);
    assert_eq!(p.store.task_execution_snapshot(task.id).unwrap(), snapshot);
    assert!(p
        .store
        .roles()
        .unwrap()
        .iter()
        .all(|r| r.definition.name != "Architecture" && r.definition.name != "Design"));
}

#[test]
fn conversation_settings_are_lead_only_supported_and_pinned_in_old_tasks() {
    let mut p = Project::new();
    let lead = p
        .store
        .roles()
        .unwrap()
        .into_iter()
        .find(|r| r.definition.name == "Lead")
        .unwrap();
    let task = p.task("before-conversation", None);
    let before = p.store.task_execution_snapshot(task.id).unwrap();
    let mut definition = lead.definition;
    definition.conversation = Some(ConversationModel {
        model: model("a"),
        effort: "unsupported".into(),
    });
    assert!(p
        .store
        .update_role(lead.reference, definition.clone(), &catalog())
        .is_err());
    definition.conversation.as_mut().unwrap().effort = "high".into();
    let lead = p
        .store
        .update_role(lead.reference, definition.clone(), &catalog())
        .unwrap();
    assert_eq!(
        p.store.default_team().unwrap().config.roles[0].conversation,
        definition.conversation
    );
    assert_eq!(p.store.task_execution_snapshot(task.id).unwrap(), before);
    definition.name = "Other".into();
    definition.model = Some(model("a"));
    definition.effort = Some("high".into());
    assert!(p.store.create_role(definition, &catalog()).is_err());
    let mut definition = lead.definition;
    definition.conversation = None;
    p.store
        .update_role(lead.reference, definition, &catalog())
        .unwrap();
    assert!(p.store.default_team().unwrap().config.roles[0]
        .conversation
        .is_none());
}

#[test]
fn computer_use_requirement_survives_edits_and_blocks_direct_admission() {
    let mut p = Project::new();
    let lead = configured_lead(&mut p.store, "a");
    let screen = p
        .store
        .roles()
        .unwrap()
        .into_iter()
        .find(|r| r.definition.name == "Computer Use")
        .unwrap();
    assert!(screen.definition.requires_computer_use);
    let mut definition = screen.definition;
    // A client rebuilding editable fields must not clear internal requirements.
    definition.requires_computer_use = false;
    definition.name = "Screen check".into();
    definition.symbol = RoleSymbol::Eye;
    definition.model = Some(model("a"));
    definition.effort = Some("high".into());
    let screen = p
        .store
        .update_role(screen.reference, definition, &catalog())
        .unwrap();
    let workspace = p.root.path().join("screen");
    fs::create_dir(&workspace).unwrap();
    let task = p
        .store
        .create_task_with_roles(
            "Check the screen",
            &workspace,
            &[lead.reference, screen.reference],
            None,
        )
        .unwrap();
    let team = p.store.task_execution_snapshot(task.id).unwrap();
    let role = team
        .config
        .roles
        .iter()
        .find(|r| r.name == "Screen check")
        .unwrap();
    assert!(role.requires_computer_use);
    let displayed = serde_json::to_value(&screen).unwrap();
    assert_eq!(
        displayed["tool_unavailability"].as_str(),
        Some(
            team.config
                .configured_execution(&role.id, None)
                .unwrap_err()
                .to_string()
                .as_str()
        )
    );
    assert!(serde_json::to_value(&lead).unwrap()["tool_unavailability"].is_null());
    assert!(team
        .config
        .configured_execution(&role.id, None)
        .unwrap_err()
        .to_string()
        .contains("Computer Use"));
    let mut assignment = proposal("a");
    assignment.role = role.id.clone();
    assert!(start(&mut p.store, task.id, assignment)
        .unwrap_err()
        .to_string()
        .contains("Computer Use"));
    assert!(p.store.report(task.id).unwrap().attempts.is_empty());
    p.reopen();
    assert_eq!(p.store.task_execution_snapshot(task.id).unwrap(), team);
}

#[test]
fn display_tool_availability_uses_admission_without_changing_saved_snapshots() {
    let mut p = Project::new();
    let lead = configured_lead(&mut p.store, "a");
    let screen = p
        .store
        .roles()
        .unwrap()
        .into_iter()
        .find(|r| r.definition.requires_computer_use)
        .unwrap();
    let team = p
        .store
        .create_role_team(
            "Tool availability",
            &[
                lead_binding(lead.reference),
                RoleBinding {
                    role: screen.reference,
                    required: false,
                    ..lead_binding(lead.reference)
                },
            ],
            None,
            &catalog(),
        )
        .unwrap();
    let task = p.task("tool-availability", Some(team.reference.id));
    let before = p.store.task_execution_snapshot(task.id).unwrap();
    let saved = serde_json::to_value(&before).unwrap();
    let reason = before
        .config
        .configured_execution(&before.config.roles[1].id, None)
        .unwrap_err()
        .to_string();
    let display = before.display_value().unwrap();
    assert_eq!(display["config"]["roles"][1]["tool_unavailability"], reason);
    assert_eq!(
        serde_json::to_value(&screen).unwrap()["tool_unavailability"],
        reason
    );
    assert!(display["config"]["roles"][0]
        .get("tool_unavailability")
        .unwrap()
        .is_null());
    assert!(saved["config"]["roles"]
        .as_array()
        .unwrap()
        .iter()
        .all(|r| r.get("tool_unavailability").is_none()));

    // Display metadata cannot grant support, and names/symbols are not capability IDs.
    let mut spoof = display;
    spoof["config"]["roles"][1]["tool_unavailability"] = serde_json::Value::Null;
    spoof["config"]["roles"][1]["name"] = serde_json::json!("Renamed screen role");
    spoof["config"]["roles"][1]["symbol"] = serde_json::json!("eye");
    let decoded: ExecutionSnapshot = serde_json::from_value(spoof).unwrap();
    assert_eq!(
        decoded.display_value().unwrap()["config"]["roles"][1]["tool_unavailability"],
        reason
    );
    assert!(decoded
        .config
        .configured_execution(&decoded.config.roles[1].id, None)
        .is_err());

    // Historical snapshots lacking the requirement remain readable. A null tool
    // blocker does not claim that unconfigured model/effort values are executable.
    let mut historical = saved.clone();
    historical["config"]["roles"][1]
        .as_object_mut()
        .unwrap()
        .remove("requires_computer_use");
    let historical: ExecutionSnapshot = serde_json::from_value(historical).unwrap();
    assert!(historical.display_value().unwrap()["config"]["roles"][1]
        .get("tool_unavailability")
        .unwrap()
        .is_null());
    assert!(historical
        .config
        .configured_execution(&historical.config.roles[1].id, None)
        .is_err());

    for crew in p.store.crews().unwrap() {
        let value = crew.display_value().unwrap();
        match crew {
            Crew::Role(_) => assert!(value["value"].get("tool_unavailability").is_some()),
            Crew::Team(_) => assert!(value["value"]["config"]["roles"]
                .as_array()
                .unwrap()
                .iter()
                .all(|r| r.get("tool_unavailability").is_some())),
        }
    }
    p.reopen();
    assert_eq!(p.store.task_execution_snapshot(task.id).unwrap(), before);
    assert_eq!(
        serde_json::to_value(p.store.task_execution_snapshot(task.id).unwrap()).unwrap(),
        saved
    );
    assert_eq!(
        p.store
            .task_execution_snapshot(task.id)
            .unwrap()
            .display_value()
            .unwrap()["config"]["roles"][1]["tool_unavailability"],
        reason
    );
    assert!(p.store.report(task.id).unwrap().attempts.is_empty());
}
