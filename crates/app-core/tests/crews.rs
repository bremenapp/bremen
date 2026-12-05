#![allow(
    clippy::unwrap_used,
    reason = "Test fixtures fail immediately when setup fails."
)]

use app_core::{
    Assignment, Attempt, Billing, Bucket, CompositionKind, Crew, CrewBinding, CrewConfig,
    CrewFunction, CrewRevision, CrewRole, CrewSelection, Effort, EffortSupport, ExecutionOverrides,
    ExecutionPreferences, ExecutionSelection, ModelCapabilities, ModelId, ModelPolicy, Outcome,
    Policy, Preference, Progress, Purpose, QuotaLimit, QuotaObservation, RoleBinding,
    RoleDefinition, RoleOverride, RoleRef, RoleRevision, RoleRun, RoleSymbol, StopEvidence, Store,
    Task, TaskState,
};
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Barrier};
use std::time::{SystemTime, UNIX_EPOCH};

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
    fn task(&mut self, name: &str, crew: Option<i64>) -> Task {
        let workspace = self.root.path().join(name);
        fs::create_dir(&workspace).unwrap();
        fs::write(workspace.join("source.txt"), "source\n").unwrap();
        self.store
            .create_task_with_saved_crew(name, &workspace, crew)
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
            default_effort: None,
            speeds: Default::default(),
            unavailable_speeds: Default::default(),
            unavailable_efforts: Vec::new(),
            model: model("a"),
            effort: EffortSupport::Levels(vec!["low".into(), "high".into()]),
        },
        ModelCapabilities {
            default_effort: None,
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
        crew: None,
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
fn config(name: &str, chosen: &str) -> CrewConfig {
    with_function(
        {
            let mut config = CrewConfig::try_new(name.into()).unwrap();
            config.preferences.model = Preference::Fixed(model(chosen));
            config.preferences.effort =
                Preference::Fixed(proposal(chosen).selection.unwrap().effort);
            config
        },
        ExecutionOverrides::default(),
    )
}
/// The starter crew has no functions; add a user-defined one to every role.
fn with_function(mut config: CrewConfig, execution: ExecutionOverrides) -> CrewConfig {
    config.functions.push(CrewFunction {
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
        scope: app_core::StopScope::AllWriters,
        provider_finished: true,
        owned_processes_stopped: true,
        external_writers_stopped: true,
        detail: "fixture never launches a provider".into(),
        confirmed_by: None,
    }
}
fn start(store: &mut Store, task: i64, proposal: Assignment) -> anyhow::Result<Attempt> {
    store.start_attempt(task, proposal, &policy(), &observations(), "crew test")
}

#[test]
fn dangling_configuration_is_rejected() {
    let mut p = Project::new();
    let original = p.store.default_crew().unwrap();
    let mut duplicate = original.config.clone();
    duplicate.roles.push(duplicate.roles[0].clone());
    let mut dangling = original.config.clone();
    dangling.roles[0].functions.push("missing".into());
    let mut orchestrator = original.config.clone();
    orchestrator.orchestrator = Some("missing".into());
    let mut empty_model = original.config.clone();
    empty_model.preferences.model = Preference::Fixed(model(""));
    for invalid in [duplicate, dangling, orchestrator, empty_model] {
        assert!(p.store.create_crew(invalid.clone()).is_err());
        assert!(p.store.update_crew(original.reference, invalid).is_err());
    }
    assert_eq!(p.store.saved_crews().unwrap().len(), 1);
    assert_eq!(p.store.default_crew().unwrap(), original);
}

#[test]
fn a_new_store_has_the_seven_default_roles_and_no_team() {
    let p = Project::new();
    let names: Vec<_> = p
        .store
        .roles()
        .unwrap()
        .into_iter()
        .map(|role| role.definition.name)
        .collect();
    assert_eq!(
        names,
        [
            "Lead",
            "Quick",
            "Research",
            "Design",
            "Architecture",
            "Coding",
            "Review"
        ]
    );
    assert_eq!(p.store.saved_crews().unwrap(), vec![]);
    let db = rusqlite::Connection::open(&p.db).unwrap();
    let defaults: i64 = db
        .query_row("SELECT count(*) FROM team_default", [], |row| row.get(0))
        .unwrap();
    assert_eq!(defaults, 0);
    let lead = p.store.lead_role().unwrap();
    assert_eq!(p.store.role_revision(lead).unwrap().definition.name, "Lead");
    assert!(
        p.store
            .roles()
            .unwrap()
            .iter()
            .find(|r| r.definition.name == "Review")
            .unwrap()
            .definition
            .fresh_session
    );
}

#[test]
fn a_new_role_can_start_without_a_model_and_get_one_later() {
    // Teams' New role takes Lead's model, which is empty before a
    // subscription is connected.
    let mut p = Project::new();
    let unset = RoleDefinition {
        description: None,
        requires_computer_use: false,
        fresh_session: false,
        speed: Default::default(),
        symbol: RoleSymbol::Sparkles,
        effort: None,
        model: None,
        name: "New role".into(),
        instructions: String::new(),
        functions: vec![],
    };
    let created = p.store.create_role(unset.clone(), &catalog()).unwrap();
    assert!(!created.runnable());
    assert_eq!(created.definition.model, None);
    let mut chosen = created.definition.clone();
    chosen.model = Some(model("a"));
    chosen.effort = Some(Effort::Level("low".into()));
    let updated = p
        .store
        .update_role(created.reference, chosen, &catalog())
        .unwrap();
    assert!(updated.runnable());
    // A chosen model still has to be one the catalog can run.
    let mut unknown = unset;
    unknown.model = Some(model("missing"));
    unknown.effort = Some(Effort::Level("low".into()));
    assert!(p.store.create_role(unknown, &catalog()).is_err());
}

#[test]
fn built_in_roles_carry_a_description_and_user_roles_do_not() {
    let mut p = Project::new();
    for role in p.store.roles().unwrap() {
        let value = serde_json::to_value(&role).unwrap();
        let description = value["definition"]["description"]
            .as_str()
            .unwrap_or_default();
        assert!(
            !description.is_empty(),
            "{} has no description",
            role.definition.name
        );
    }
    let own = p
        .store
        .create_role(
            RoleDefinition {
                description: None,
                requires_computer_use: false,
                fresh_session: false,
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
    assert_eq!(
        serde_json::to_value(&own).unwrap()["definition"]["description"],
        serde_json::Value::Null
    );
}

#[test]
fn a_renamed_default_role_stays_built_in_and_a_user_role_named_like_one_does_not() {
    let mut p = Project::new();
    let coding = p
        .store
        .roles()
        .unwrap()
        .into_iter()
        .find(|r| r.definition.name == "Coding")
        .unwrap();
    let mut renamed = coding.definition.clone();
    renamed.name = "Builder".into();
    p.store
        .update_role(coding.reference, renamed, &catalog())
        .unwrap();
    let mut imitation = coding.definition;
    imitation.name = "Coding".into();
    imitation.description = None;
    p.store.create_role(imitation, &catalog()).unwrap();
    p.reopen();
    let roles = p.store.roles().unwrap();
    let builder = roles
        .iter()
        .find(|r| r.definition.name == "Builder")
        .unwrap();
    assert_eq!(builder.built_in.as_deref(), Some("Coding"));
    assert_eq!(
        serde_json::to_value(builder).unwrap()["definition"]["description"],
        "Writes code and runs tests"
    );
    let imitation = roles
        .iter()
        .find(|r| r.definition.name == "Coding")
        .unwrap();
    assert_eq!(imitation.built_in, None);
    assert_eq!(
        serde_json::to_value(imitation).unwrap()["definition"]["description"],
        serde_json::Value::Null
    );
}

#[test]
fn a_default_role_renamed_before_the_built_in_key_is_found_by_its_first_name() {
    let mut p = Project::new();
    let roles = p.store.roles().unwrap();
    let coding = roles
        .iter()
        .find(|r| r.definition.name == "Coding")
        .unwrap()
        .clone();
    let mut renamed = coding.definition.clone();
    renamed.name = "Builder".into();
    p.store
        .update_role(coding.reference, renamed, &catalog())
        .unwrap();
    // A user role first saved as "Coding" later than the default one.
    let imitation = p.store.create_role(coding.definition, &catalog()).unwrap();
    // Revisions written before the key existed have no `built_in`.
    let db = rusqlite::Connection::open(&p.db).unwrap();
    db.execute(
        "UPDATE role_revisions SET data=json_remove(data,'$.built_in','$.definition.description')",
        [],
    )
    .unwrap();
    drop(db);
    p.reopen();
    let roles = p.store.roles().unwrap();
    let by_name = |name: &str| roles.iter().find(|r| r.definition.name == name).unwrap();
    assert_eq!(by_name("Builder").built_in.as_deref(), Some("Coding"));
    // A default renamed back then takes its default description.
    assert_eq!(
        by_name("Builder").definition.description.as_deref(),
        Some("Writes code and runs tests")
    );
    assert_eq!(by_name("Research").built_in.as_deref(), Some("Research"));
    let imitation = roles
        .iter()
        .find(|r| r.reference.id == imitation.reference.id)
        .unwrap();
    assert_eq!(imitation.built_in, None);
    assert_eq!(imitation.definition.description, None);
    // The key is written once and survives later opens.
    p.reopen();
    assert_eq!(
        p.store
            .roles()
            .unwrap()
            .iter()
            .find(|r| r.definition.name == "Builder")
            .unwrap()
            .built_in
            .as_deref(),
        Some("Coding")
    );
}

#[test]
fn any_role_keeps_the_one_line_description_its_user_writes() {
    let mut p = Project::new();
    let coding = p
        .store
        .roles()
        .unwrap()
        .into_iter()
        .find(|r| r.definition.name == "Coding")
        .unwrap();
    let mut own = coding.definition.clone();
    own.name = "API work".into();
    own.description = Some("  Keeps the public API compatible  ".into());
    let own = p.store.create_role(own, &catalog()).unwrap();
    assert_eq!(
        own.definition.description.as_deref(),
        Some("Keeps the public API compatible")
    );
    let mut edited = coding.definition.clone();
    edited.description = Some("Builds features end to end".into());
    let edited = p
        .store
        .update_role(coding.reference, edited, &catalog())
        .unwrap();
    assert_eq!(
        edited.definition.description.as_deref(),
        Some("Builds features end to end")
    );
    // A blank description is none; more than one line is refused.
    let mut blank = edited.definition.clone();
    blank.description = Some("   ".into());
    let blank = p
        .store
        .update_role(edited.reference, blank, &catalog())
        .unwrap();
    assert_eq!(blank.definition.description, None);
    let mut lines = blank.definition.clone();
    lines.description = Some("One\nTwo".into());
    assert!(p
        .store
        .update_role(blank.reference, lines, &catalog())
        .is_err());
    let mut long = blank.definition.clone();
    long.description = Some("x".repeat(201));
    assert!(p
        .store
        .update_role(blank.reference, long, &catalog())
        .is_err());
    p.reopen();
    let own = p
        .store
        .roles()
        .unwrap()
        .into_iter()
        .find(|r| r.definition.name == "API work")
        .unwrap();
    assert_eq!(
        own.definition.description.as_deref(),
        Some("Keeps the public API compatible")
    );
}

#[test]
fn a_role_saved_before_the_built_in_key_is_matched_by_its_name() {
    let mut value = serde_json::to_value(&Project::new().store.roles().unwrap()[0]).unwrap();
    let name = value["definition"]["name"].clone();
    value.as_object_mut().unwrap().remove("built_in");
    let old: app_core::RoleRevision = serde_json::from_value(value.clone()).unwrap();
    assert_eq!(old.built_in.as_deref(), name.as_str());
    value["definition"]["name"] = "Renamed earlier".into();
    let renamed: app_core::RoleRevision = serde_json::from_value(value).unwrap();
    assert_eq!(renamed.built_in, None);
}

#[test]
fn optimistic_team_edits_survive_reopen_and_any_team_can_be_deleted() {
    let mut p = Project::new();
    let first = p.store.create_crew(config("First", "a")).unwrap();
    let second = p.store.create_crew(config("Second", "b")).unwrap();
    let explicit = p.task("explicit", Some(second.reference.id));
    assert_eq!(explicit.crew, Some(second.reference));
    let mut update = second.config.clone();
    update.name = "Renamed".into();
    let current = p.store.update_crew(second.reference, update).unwrap();
    assert!(p
        .store
        .update_crew(second.reference, second.config.clone())
        .is_err());
    assert!(p.store.delete_crew(second.reference).is_err());
    p.store.delete_crew(current.reference).unwrap();
    p.store.delete_crew(first.reference).unwrap();
    p.reopen();
    assert_eq!(p.store.saved_crews().unwrap(), vec![]);
    assert_eq!(
        p.store.task(explicit.id).unwrap().crew,
        Some(second.reference)
    );
    assert_eq!(p.store.crew_revision(second.reference).unwrap(), second);
    assert!(p
        .store
        .create_task_with_saved_crew("gone", p.root.path(), Some(first.reference.id))
        .is_err());
}

#[test]
fn concurrent_deletions_of_one_team_succeed_once() {
    let mut p = Project::new();
    let team = p.store.create_crew(config("Only", "a")).unwrap();
    let gate = Arc::new(Barrier::new(2));
    let workers: Vec<_> = (0..2)
        .map(|_| {
            let db = p.db.clone();
            let gate = gate.clone();
            std::thread::spawn(move || {
                let mut store = Store::open(&db).unwrap();
                gate.wait();
                store.delete_crew(team.reference).is_ok()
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
    assert_eq!(p.store.saved_crews().unwrap(), vec![]);
}

#[test]
fn two_teams_admit_their_own_settings_and_keep_pinned_history_after_edit_and_delete() {
    let mut p = Project::new();
    let a = p.store.create_crew(config("A", "a")).unwrap();
    let b = p.store.create_crew(config("B", "b")).unwrap();
    let task_a = p.task("task-a", Some(a.reference.id));
    let task_b = p.task("task-b", Some(b.reference.id));
    assert!(start(&mut p.store, task_a.id, proposal("b")).is_err());
    assert!(start(&mut p.store, task_b.id, proposal("a")).is_err());
    let run_a = start(&mut p.store, task_a.id, proposal("a")).unwrap();
    let run_b = start(&mut p.store, task_b.id, proposal("b")).unwrap();
    assert_eq!(run_a.assignment.crew.as_ref().unwrap().crew, a.reference);
    assert_eq!(
        run_b.assignment.selection.as_ref().unwrap().effort,
        Effort::ModelDefined
    );
    assert_eq!(
        run_a.assignment.selection.as_ref().unwrap().preferences,
        a.config
            .execution_preferences("implementation", None)
            .unwrap()
    );
    let changed = p
        .store
        .update_crew(a.reference, config("A now uses B", "b"))
        .unwrap();
    let roles = p.store.roles().unwrap();
    p.store.delete_crew(b.reference).unwrap();
    assert_eq!(p.store.task(task_b.id).unwrap().state, TaskState::Running);
    assert_eq!(p.store.task_crew_revision(task_b.id).unwrap(), b);
    assert_eq!(p.store.roles().unwrap(), roles);
    assert!(p.store.select_task_crew(task_a.id, a.reference.id).is_err());
    p.store
        .finish_attempt(run_a.id, Outcome::Succeeded, stopped())
        .unwrap();
    p.store
        .finish_attempt(run_b.id, Outcome::Succeeded, stopped())
        .unwrap();
    p.reopen();
    assert_eq!(p.store.handoff(task_a.id).unwrap().crew.unwrap(), a);
    assert_eq!(p.store.handoff(task_b.id).unwrap().crew.unwrap(), b);
    assert_eq!(
        p.store.report(task_a.id).unwrap().attempts[0]
            .attempt
            .assignment
            .crew
            .as_ref()
            .unwrap()
            .crew,
        a.reference
    );
    let resumed = start(&mut p.store, task_b.id, proposal("b")).unwrap();
    p.store
        .finish_attempt(resumed.id, Outcome::Succeeded, stopped())
        .unwrap();
    let task_new = p.task("new-a", Some(a.reference.id));
    assert_eq!(task_new.crew, Some(changed.reference));
    assert!(start(&mut p.store, task_new.id, proposal("a")).is_err());
    assert!(start(&mut p.store, task_new.id, proposal("b")).is_ok());
}

#[test]
fn changed_team_context_unknown_roles_and_disabled_functions_cannot_be_spoofed() {
    let mut p = Project::new();
    let mut cfg = config("A", "a");
    cfg.functions.push(CrewFunction {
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
    let crew = p.store.create_crew(cfg).unwrap();
    let task = p.task("context", Some(crew.reference.id));
    let prepared = p
        .store
        .resolve_crew_assignment(task.id, proposal("a"), None, &catalog())
        .unwrap();
    for function in ["local", "missing"] {
        assert!(p
            .store
            .resolve_crew_assignment(task.id, proposal("a"), Some(function.into()), &catalog())
            .is_err());
    }
    let mut invalid = proposal("a");
    invalid.role = "not-in-this-crew".into();
    assert!(start(&mut p.store, task.id, invalid).is_err());
    let reference = crew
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
        .saved_crews()
        .unwrap()
        .into_iter()
        .find(|t| t.reference.id == crew.reference.id)
        .unwrap();
    let new_task = p.task("changed-functions", Some(edited.reference.id));
    assert!(start(&mut p.store, new_task.id, prepared).is_err());
    assert!(p
        .store
        .resolve_crew_assignment(
            new_task.id,
            proposal("a"),
            Some("clarify".into()),
            &catalog()
        )
        .is_err());
    let other = p.store.default_crew().unwrap();
    let mut invalid = proposal("a");
    invalid.crew = Some(CrewBinding {
        crew: other.reference,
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
    let other = p.store.create_crew(config("B", "b")).unwrap();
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
        .select_task_crew(task.id, other.reference.id)
        .is_err());
    p.reopen();
    let after = p.store.handoff(task.id).unwrap().checkpoint.unwrap();
    assert_eq!(before.crew, after.crew);
    assert_eq!(before.progress.completed, after.progress.completed);
    assert_eq!(p.store.task(task.id).unwrap().state, TaskState::Interrupted);
    p.store.resume_task(task.id).unwrap();
    assert!(p
        .store
        .select_task_crew(task.id, other.reference.id)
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
    let other = p.store.create_crew(config("B", "b")).unwrap();
    assert!(p
        .store
        .select_task_crew(task.id, other.reference.id)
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
    let crew = p.store.create_crew(config("Fixed B", "b")).unwrap();
    let task = p.task("fixed-choice", Some(crew.reference.id));
    let mut wrong = proposal("a");
    wrong.selection.as_mut().unwrap().preferences = expected;
    assert!(start(&mut p.store, task.id, wrong).is_err());
}

#[test]
fn concrete_model_defined_effort_and_legacy_fixed_levels_survive_reopen() {
    let mut p = Project::new();
    let concrete = p.store.create_crew(config("Model-defined", "b")).unwrap();
    assert_eq!(
        concrete
            .config
            .configured_execution("implementation", None)
            .unwrap(),
        (model("b"), Effort::ModelDefined)
    );
    let levels = p.store.create_crew(config("Levels", "a")).unwrap();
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
    let historical = p.store.crew_revision(levels.reference).unwrap();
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
    let updated = p.store.update_crew(levels.reference, edited).unwrap();
    assert_eq!(
        updated
            .config
            .configured_execution("implementation", None)
            .unwrap(),
        (model("a"), Effort::Level("high".into()))
    );
    assert_eq!(p.store.crew_revision(concrete.reference).unwrap(), concrete);
    // A role without a model says which role and where to choose one.
    assert_eq!(
        p.store
            .default_crew()
            .unwrap()
            .config
            .configured_execution("orchestrator", None)
            .unwrap_err()
            .to_string(),
        "Choose a model for Lead in Teams, then try again."
    );
}

#[test]
fn read_only_calls_cannot_be_assigned_workspace_writes() {
    let mut p = Project::new();
    let crew = p.store.create_crew(config("Read only", "a")).unwrap();
    let task = p.task("read-only", Some(crew.reference.id));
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
fn independent_role_edits_reach_every_saved_team_but_never_existing_tasks() {
    let mut p = Project::new();
    let role = p
        .store
        .create_role(
            RoleDefinition {
                description: None,
                requires_computer_use: false,
                fresh_session: false,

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
            role: role.reference,
            required: true,
        },
        lead_binding(lead.reference),
    ];
    let a = p
        .store
        .create_crew_from_roles("A".into(), &bindings, None)
        .unwrap();
    let b = p.store.copy_crew(a.reference, "B".into()).unwrap();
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
            .saved_crews()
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
        assert_eq!(p.store.crew_revision(old.reference).unwrap(), *old);
    }
    assert_eq!(p.store.task(a_task.id).unwrap().crew, Some(a.reference));
    assert_eq!(p.store.task(b_task.id).unwrap().crew, Some(b.reference));
    assert_eq!(
        p.store.role_revision(role.reference).unwrap().definition,
        role.definition
    );
    assert_eq!(p.store.roles().unwrap().len(), 8);
    let new_task = p.task("role-new", Some(a.reference.id));
    assert_eq!(
        p.store
            .crew_revision(new_task.crew.unwrap())
            .unwrap()
            .config
            .roles[0]
            .definition,
        Some(next.reference)
    );
}

#[test]
fn a_team_cannot_hold_two_roles_the_lead_would_call_by_one_name() {
    let mut p = Project::new();
    let lead = configured_lead(&mut p.store, "a");
    let first = user_role(&mut p.store, "Docs", "a");
    let second = user_role(&mut p.store, " docs", "a");
    let binding = |role: &RoleRevision| RoleBinding {
        role: role.reference,
        required: false,
    };
    let error = p
        .store
        .create_crew_from_roles(
            "A".into(),
            &[
                binding(&first),
                binding(&second),
                lead_binding(lead.reference),
            ],
            None,
        )
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "Two roles in this team are named docs. Rename one so the Lead can call it."
    );
    // Renaming a member to another member's name is refused the same way.
    let other = user_role(&mut p.store, "Notes", "a");
    p.store
        .create_crew_from_roles(
            "B".into(),
            &[
                binding(&first),
                binding(&other),
                lead_binding(lead.reference),
            ],
            None,
        )
        .unwrap();
    let mut renamed = other.definition.clone();
    renamed.name = "DOCS".into();
    assert!(p
        .store
        .update_role(other.reference, renamed, &catalog())
        .is_err());
}

#[test]
fn a_team_override_replaces_shared_values_in_that_team_only_and_survives_shared_edits() {
    let mut p = Project::new();
    let role = user_role(&mut p.store, "API work", "a");
    let lead = configured_lead(&mut p.store, "a");
    let bindings = [
        RoleBinding {
            role: role.reference,
            required: false,
        },
        lead_binding(lead.reference),
    ];
    let a = p
        .store
        .create_crew_from_roles("A".into(), &bindings, None)
        .unwrap();
    let b = p.store.copy_crew(a.reference, "B".into()).unwrap();
    let before = p.task("override-before", Some(a.reference.id));
    let member = |crew: &CrewRevision| {
        crew.config
            .roles
            .iter()
            .find(|r| r.definition.is_some_and(|d| d.id == role.reference.id))
            .unwrap()
            .clone()
    };
    let current = |p: &Project, id: i64| {
        p.store
            .saved_crews()
            .unwrap()
            .into_iter()
            .find(|t| t.reference.id == id)
            .unwrap()
    };
    let custom = RoleOverride {
        instructions: Some("Only for team A".into()),
        added: None,
        run: Some(RoleRun {
            model: model("b"),
            effort: Effort::ModelDefined,
        }),
    };
    assert!(p
        .store
        .set_crew_role_override(
            a.reference,
            role.reference.id,
            RoleOverride {
                run: Some(RoleRun {
                    model: model("b"),
                    effort: "low".into(),
                }),
                ..custom.clone()
            },
            &catalog()
        )
        .is_err());
    let a = p
        .store
        .set_crew_role_override(a.reference, role.reference.id, custom.clone(), &catalog())
        .unwrap();
    let ours = member(&a);
    assert_eq!(ours.custom, custom);
    assert_eq!(ours.instructions, "Only for team A");
    assert_eq!(
        a.config.configured_execution(&ours.id, None).unwrap(),
        (model("b"), Effort::ModelDefined)
    );
    let theirs = member(&current(&p, b.reference.id));
    assert_eq!(theirs.instructions, role.definition.instructions);
    assert!(theirs.custom.is_empty());
    assert_eq!(
        p.store.task_crew_revision(before.id).unwrap().config.roles[0].instructions,
        role.definition.instructions,
        "a running task keeps the revision it started with"
    );

    // A later shared edit reaches B, but A keeps its own values.
    let mut definition = role.definition.clone();
    definition.instructions = "Shared, revised".into();
    definition.effort = Some("high".into());
    p.store
        .update_role(role.reference, definition, &catalog())
        .unwrap();
    p.reopen();
    let a = current(&p, a.reference.id);
    let ours = member(&a);
    assert_eq!(ours.instructions, "Only for team A");
    assert_eq!(
        a.config.configured_execution(&ours.id, None).unwrap(),
        (model("b"), Effort::ModelDefined)
    );
    let b = current(&p, b.reference.id);
    let theirs = member(&b);
    assert_eq!(theirs.instructions, "Shared, revised");
    assert_eq!(
        b.config.configured_execution(&theirs.id, None).unwrap(),
        (model("a"), "high".into())
    );

    // Membership edits and copies keep the override; Reset returns to shared.
    let other = user_role(&mut p.store, "Docs", "a");
    let a = p
        .store
        .update_crew_roles(
            a.reference,
            &a.config
                .roles
                .iter()
                .map(|r| RoleBinding {
                    role: r.definition.unwrap(),
                    required: r.required,
                })
                .chain([RoleBinding {
                    role: other.reference,
                    required: false,
                }])
                .collect::<Vec<_>>(),
            None,
        )
        .unwrap();
    assert_eq!(member(&a).custom, custom);
    let copy = p.store.copy_crew(a.reference, "A copy".into()).unwrap();
    assert_eq!(member(&copy).custom, custom);
    let task = p.task("override-after", Some(a.reference.id));
    let pinned = p.store.task_crew_revision(task.id).unwrap();
    assert_eq!(member(&pinned).instructions, "Only for team A");
    let a = p
        .store
        .set_crew_role_override(
            a.reference,
            role.reference.id,
            RoleOverride {
                instructions: Some("Shared, revised".into()),
                ..RoleOverride::default()
            },
            &catalog(),
        )
        .unwrap();
    assert!(
        member(&a).custom.is_empty(),
        "a value equal to the shared one is not the team's own"
    );
    assert_eq!(member(&a).instructions, "Shared, revised");
}

#[test]
fn ad_hoc_roles_are_pinned_and_visible_in_history_without_becoming_saved_teams() {
    let mut p = Project::new();
    let initial = p.store.default_crew().unwrap();
    let mut config = initial.config;
    config.preferences = ExecutionPreferences {
        speed: Default::default(),
        model: Preference::Fixed(model("a")),
        effort: Preference::Fixed("high".into()),
    };
    p.store.update_crew(initial.reference, config).unwrap();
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
    let snapshot = p.store.crew_revision(task.crew.unwrap()).unwrap();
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
    assert_eq!(p.store.saved_crews().unwrap().len(), 1);
    assert!(p.store.set_default_crew(snapshot.reference.id).is_err());
    let mut definition = lead.definition;
    definition.instructions = "New instructions".into();
    p.store
        .update_role(lead.reference, definition, &catalog())
        .unwrap();
    p.reopen();
    assert_eq!(p.store.crew_revision(task.crew.unwrap()).unwrap(), snapshot);
    assert_eq!(p.store.roles().unwrap().len(), 7);
    assert_eq!(p.store.saved_crews().unwrap().len(), 1);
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
    assert_eq!(p.store.roles().unwrap().len(), 7);
    let role = p
        .store
        .create_role(
            RoleDefinition {
                description: None,
                requires_computer_use: false,
                fresh_session: false,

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
    let crew = p
        .store
        .create_crew_from_roles(
            "UX".into(),
            &[
                RoleBinding {
                    role: role.reference,
                    required: false,
                },
                lead_binding(lead.reference),
            ],
            None,
        )
        .unwrap();
    let mut tampered = crew.config.clone();
    tampered.roles[0].instructions = "Change the independent definition through a crew".into();
    assert!(p.store.update_crew(crew.reference, tampered).is_err());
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
    assert_eq!(p.store.crew_revision(crew.reference).unwrap(), crew);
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
        role,
        required: true,
    }
}

fn user_role(store: &mut Store, name: &str, selected: &str) -> RoleRevision {
    store
        .create_role(
            RoleDefinition {
                description: None,
                requires_computer_use: false,
                fresh_session: false,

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
fn ad_hoc_selection_uses_each_role_model_and_unconfigured_roles_never_borrow_a_team_model() {
    let mut p = Project::new();
    let crew = p.store.default_crew().unwrap();
    let mut configuration = crew.config;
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
    assert!(p.store.update_crew(crew.reference, configuration).is_err());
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
    let pinned = p.store.task_crew_revision(task.id).unwrap();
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
    assert_eq!(p.store.task_crew_revision(task.id).unwrap(), pinned);
}

#[test]
fn fresh_starter_team_inherits_models_selected_for_its_roles() {
    let mut p = Project::new();
    let initial = p.store.default_crew().unwrap();

    let member = &initial.config.roles[0];
    let role = p.store.role_revision(member.definition.unwrap()).unwrap();
    let mut definition = role.definition;
    definition.model = Some(model("b"));
    definition.effort = Some(Effort::ModelDefined);
    p.store
        .update_role(role.reference, definition, &catalog())
        .unwrap();
    let updated = p.store.default_crew().unwrap();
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
        .crew_revision(initial.reference)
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
fn crews_list_roles_and_teams_without_publishing_task_local_compositions() {
    let mut p = Project::new();
    p.store.default_crew().unwrap();
    let initial = p.store.crews().unwrap();
    assert_eq!(
        initial.len(),
        p.store.roles().unwrap().len() + p.store.saved_crews().unwrap().len()
    );
    assert!(initial
        .iter()
        .any(|crew| matches!(crew, Crew::Role(role) if role.reference.id == 1)));
    assert!(initial
        .iter()
        .any(|crew| matches!(crew, Crew::Saved(crew) if crew.reference.id == 1)));
    let initial = p.store.default_crew().unwrap();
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
    let pinned = p.store.task_crew_revision(task.id).unwrap();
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
        serde_json::to_string(&p.store.task_crew_revision(task.id).unwrap()).unwrap(),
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
        3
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
    let crew = p
        .store
        .create_crew_from_roles(
            "Saved crew".into(),
            &[RoleBinding {
                role: role.reference,
                required: false,
            }],
            Some(role.reference.id),
        )
        .unwrap();
    let workspace = p.root.path().join("crew-crew");
    fs::create_dir(&workspace).unwrap();
    let task = p
        .store
        .create_task_with_crew(
            "Saved crew",
            &workspace,
            &CrewSelection::Saved {
                crew: crew.reference,
            },
        )
        .unwrap();
    assert_eq!(task.crew, Some(crew.reference));
    assert_eq!(p.store.task_crew_revision(task.id).unwrap(), crew);
    let mut config = crew.config.clone();
    config.name = "Edited crew".into();
    p.store.update_crew(crew.reference, config).unwrap();
    assert!(p
        .store
        .create_task_with_crew(
            "Stale crew",
            &workspace,
            &CrewSelection::Saved {
                crew: crew.reference
            }
        )
        .is_err());
    assert_eq!(p.store.task_crew_revision(task.id).unwrap(), crew);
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
    let pinned = p.store.task_crew_revision(adhoc.id).unwrap();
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
        ("Architecture", RoleSymbol::Nodes),
        ("Coding", RoleSymbol::Code),
        ("Review", RoleSymbol::MagnifyingGlass),
        ("Design", RoleSymbol::Pen),
        ("Research", RoleSymbol::Book),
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
    let snapshot = p.store.crew_revision(task.crew.unwrap()).unwrap();
    let mut edited = lead.definition.clone();
    edited.symbol = RoleSymbol::Bug;
    p.store.update_role(lead.reference, edited, &[]).unwrap();
    assert_eq!(
        p.store.default_crew().unwrap().config.roles[0].symbol,
        RoleSymbol::Bug
    );
    assert_eq!(p.store.crew_revision(task.crew.unwrap()).unwrap(), snapshot);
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
            .crew_revision(snapshot.reference)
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
        serde_json::from_value::<CrewRole>(explicit.clone())
            .unwrap()
            .symbol,
        RoleSymbol::Sparkles
    );
    for name in [
        "Architecture",
        "Computer Use",
        "Design",
        "Writing",
        "Diagrams",
    ] {
        let mut custom = legacy["roles"][0].clone();
        custom["name"] = serde_json::json!(name);
        assert_eq!(
            serde_json::from_value::<CrewRole>(custom).unwrap().symbol,
            RoleSymbol::Sparkles
        );
    }
    explicit["symbol"] = serde_json::json!("unknown");
    assert!(serde_json::from_value::<CrewRole>(explicit).is_err());
}

#[test]
fn new_crews_require_a_lead_but_one_chosen_role_leads_itself() {
    let mut p = Project::new();
    let original = p.store.default_crew().unwrap();
    let mut config = original.config.clone();
    config.orchestrator = None;
    assert!(p.store.update_crew(original.reference, config).is_err());
    let mut config = original.config.clone();
    config
        .roles
        .retain(|r| Some(&r.id) != config.orchestrator.as_ref());
    assert!(p.store.update_crew(original.reference, config).is_err());
    assert_eq!(p.store.default_crew().unwrap(), original);
    let specialist = user_role(&mut p.store, "Designer", "a");
    let workspace = p.root.path().join("missing-lead");
    fs::create_dir(&workspace).unwrap();
    // Choosing one role on purpose lets it work alone and lead itself.
    let alone = p
        .store
        .create_task_with_crew(
            "Design",
            &workspace,
            &CrewSelection::Role {
                role: specialist.reference,
            },
        )
        .unwrap();
    let crew = p.store.task_crew_revision(alone.id).unwrap().config;
    assert_eq!(crew.roles.len(), 1);
    assert_eq!(
        crew.orchestrator.as_deref(),
        Some(crew.roles[0].id.as_str())
    );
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
    assert!(error.to_string().contains("Other roles cannot be the lead"));
    let mut config = original.config.clone();
    config.orchestrator = Some("implementation".into());
    assert!(p
        .store
        .create_crew(config.clone())
        .unwrap_err()
        .to_string()
        .contains("Lead"));
    assert!(p.store.update_crew(original.reference, config).is_err());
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
            role,
            required: false,
        })
        .collect();
    let crew = p
        .store
        .create_crew_from_roles("Design".into(), &bindings, Some(lead.reference.id))
        .unwrap();
    let copy = p
        .store
        .copy_crew(crew.reference, "Design copy".into())
        .unwrap();
    let task = p.task("saved-role-history", Some(crew.reference.id));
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
    let pinned_ad_hoc = p.store.task_crew_revision(ad_hoc.id).unwrap();
    assert!(p.store.delete_role(specialist.reference).is_err());
    assert!(p.store.delete_role(lead.reference).is_err());
    let mut invalid = crew.config.clone();
    invalid
        .roles
        .retain(|r| r.definition != Some(lead.reference));
    assert!(p.store.update_crew(crew.reference, invalid).is_err());
    for (index, saved) in [crew.clone(), copy].into_iter().enumerate() {
        let mut config = saved.config;
        config
            .roles
            .retain(|r| r.definition != Some(specialist.reference));
        p.store.update_crew(saved.reference, config).unwrap();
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
    assert_eq!(p.store.task_crew_revision(task.id).unwrap(), crew);
    assert_eq!(
        p.store.task_crew_revision(ad_hoc.id).unwrap(),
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
        .create_crew_from_roles(
            "Deleted".into(),
            &[RoleBinding {
                role: latest.reference,
                required: false
            }],
            Some(latest.reference.id)
        )
        .is_err());
    assert!(p
        .store
        .copy_crew(crew.reference, "Revive deleted role".into())
        .is_err());
    let current = p
        .store
        .saved_crews()
        .unwrap()
        .into_iter()
        .find(|t| t.reference.id == crew.reference.id)
        .unwrap();
    assert!(p.store.update_crew(current.reference, crew.config).is_err());
    assert!(p.store.report(task.id).unwrap().attempts.is_empty());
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
    let crew = p
        .store
        .create_crew_from_roles("Design".into(), &bindings, None)
        .unwrap();
    let task = p.task("crew-lead-history", Some(crew.reference.id));
    assert!(p
        .store
        .create_crew_from_roles("Invalid".into(), &bindings, Some(specialist.reference.id))
        .is_err());
    assert!(p
        .store
        .update_crew_roles(crew.reference, &bindings, Some(specialist.reference.id))
        .is_err());
    assert!(p
        .store
        .update_crew_roles(crew.reference, &[lead_binding(specialist.reference)], None)
        .is_err());
    let updated = p
        .store
        .update_crew_roles(crew.reference, &bindings, None)
        .unwrap();
    assert_eq!(updated.config.orchestrator, crew.config.orchestrator);
    assert_eq!(p.store.task_crew_revision(task.id).unwrap(), crew);
}

#[test]
fn historical_non_lead_orchestrator_stays_readable_but_cannot_start_new_tasks() {
    let mut p = Project::new();
    let crew = p.store.create_crew(config("Historical crew", "a")).unwrap();
    let task = p.task("old-lead-binding", Some(crew.reference.id));
    let mut historical = crew.config.clone();
    historical.orchestrator = Some("implementation".into());
    let raw = serde_json::to_string(&historical).unwrap();
    let db = rusqlite::Connection::open(&p.db).unwrap();
    db.execute(
        "UPDATE team_revisions SET data=?1 WHERE team_id=?2 AND revision=?3",
        rusqlite::params![raw, crew.reference.id, crew.reference.revision],
    )
    .unwrap();
    p.reopen();
    assert_eq!(
        p.store.task_crew_revision(task.id).unwrap().config,
        historical
    );
    let workspace = p.root.path().join("new-task");
    fs::create_dir(&workspace).unwrap();
    assert!(p
        .store
        .create_task_with_saved_crew("new task", &workspace, Some(crew.reference.id))
        .unwrap_err()
        .to_string()
        .contains("Lead"));
    assert_eq!(
        db.query_row(
            "SELECT data FROM team_revisions WHERE team_id=?1 AND revision=?2",
            rusqlite::params![crew.reference.id, crew.reference.revision],
            |r| r.get::<_, String>(0)
        )
        .unwrap(),
        raw
    );
}

#[test]
fn saved_explore_general_crews_and_tasks_are_not_converted() {
    let mut p = Project::new();
    // The team is saved before its roles are renamed.
    p.store.default_crew().unwrap();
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
    let snapshot = p.store.task_crew_revision(task.id).unwrap();
    p.reopen();
    assert_eq!(p.store.roles().unwrap(), roles);
    assert_eq!(p.store.crews().unwrap(), crews);
    assert_eq!(p.store.task_crew_revision(task.id).unwrap(), snapshot);
    assert!(p
        .store
        .roles()
        .unwrap()
        .iter()
        .all(|r| r.definition.name != "Architecture" && r.definition.name != "Design"));
}

// Model a role saved before Computer Use was removed from the starter list.
fn saved_computer_use_role(store: &mut Store) -> RoleRevision {
    store
        .create_role(
            RoleDefinition {
                description: None,
                requires_computer_use: true,
                fresh_session: false,

                symbol: RoleSymbol::Cursor,
                model: Some(model("a")),
                effort: Some("high".into()),
                speed: Default::default(),
                name: "Computer Use".into(),
                instructions: "Inspect the running app with screen tools.".into(),
                functions: vec![],
            },
            &catalog(),
        )
        .unwrap()
}

#[test]
fn computer_use_requirement_survives_edits_and_blocks_direct_admission() {
    let mut p = Project::new();
    let lead = configured_lead(&mut p.store, "a");
    let screen = saved_computer_use_role(&mut p.store);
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
    let crew = p.store.task_crew_revision(task.id).unwrap();
    let role = crew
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
            crew.config
                .configured_execution(&role.id, None)
                .unwrap_err()
                .to_string()
                .as_str()
        )
    );
    assert!(serde_json::to_value(&lead).unwrap()["tool_unavailability"].is_null());
    assert!(crew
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
    assert_eq!(p.store.task_crew_revision(task.id).unwrap(), crew);
}

#[test]
fn display_tool_availability_uses_admission_without_changing_saved_snapshots() {
    let mut p = Project::new();
    let lead = configured_lead(&mut p.store, "a");
    let screen = saved_computer_use_role(&mut p.store);
    let crew = p
        .store
        .create_crew_from_roles(
            "Tool availability".into(),
            &[
                lead_binding(lead.reference),
                RoleBinding {
                    role: screen.reference,
                    required: false,
                },
            ],
            None,
        )
        .unwrap();
    let task = p.task("tool-availability", Some(crew.reference.id));
    let before = p.store.task_crew_revision(task.id).unwrap();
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
    let decoded: CrewRevision = serde_json::from_value(spoof).unwrap();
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
    historical["config"]["roles"][1]["execution"]["model"] =
        serde_json::to_value(Preference::<ModelId>::Auto).unwrap();
    let historical: CrewRevision = serde_json::from_value(historical).unwrap();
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
            Crew::Saved(_) => assert!(value["value"]["config"]["roles"]
                .as_array()
                .unwrap()
                .iter()
                .all(|r| r.get("tool_unavailability").is_some())),
        }
    }
    let roles = p.store.roles().unwrap();
    let crews = p.store.crews().unwrap();
    p.reopen();
    assert_eq!(p.store.roles().unwrap(), roles);
    assert_eq!(p.store.crews().unwrap(), crews);
    assert_eq!(p.store.task_crew_revision(task.id).unwrap(), before);
    assert_eq!(
        serde_json::to_value(p.store.task_crew_revision(task.id).unwrap()).unwrap(),
        saved
    );
    assert_eq!(
        p.store
            .task_crew_revision(task.id)
            .unwrap()
            .display_value()
            .unwrap()["config"]["roles"][1]["tool_unavailability"],
        reason
    );
    assert!(p.store.report(task.id).unwrap().attempts.is_empty());
}

/// A store the previous release made: nine default roles, its four starter
/// teams with a default, a Product role the user edited and a task pinned to
/// the Bug fix team. `.dump` leaves out the store's pragmas.
fn previous_release_store(root: &std::path::Path) -> PathBuf {
    let workspace = root.join("workspace");
    fs::create_dir_all(&workspace).unwrap();
    let path = root.join("tasks.sqlite");
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch(
        &include_str!("fixtures/store-nine-roles.sql")
            .replace("@WORKSPACE@", workspace.to_str().unwrap()),
    )
    .unwrap();
    db.pragma_update(None, "application_id", 1_094_993_201)
        .unwrap();
    db.pragma_update(None, "user_version", 3).unwrap();
    path
}

#[test]
fn previous_release_teams_and_product_and_deploy_stay_as_the_users() {
    let root = tempfile::tempdir().unwrap();
    let path = previous_release_store(root.path());
    let mut store = Store::open(&path).unwrap();
    let roles = store.roles().unwrap();
    let teams = store.saved_crews().unwrap();
    assert_eq!(
        teams
            .iter()
            .map(|t| t.config.name.as_str())
            .collect::<Vec<_>>(),
        ["Product build", "Bug fix", "Design pass", "Research"]
    );
    let names = |roles: &[RoleRevision]| -> Vec<String> {
        roles.iter().map(|r| r.definition.name.clone()).collect()
    };
    assert_eq!(
        names(&roles),
        [
            "Lead",
            "Quick",
            "Research",
            "Product",
            "Design",
            "Architecture",
            "Coding",
            "Review",
            "Deploy"
        ]
    );
    let product = roles
        .iter()
        .find(|r| r.definition.name == "Product")
        .unwrap();
    assert_eq!(
        product.definition.instructions,
        "Write the acceptance criteria the way our team does."
    );
    // Opening the old store gives each default role today's description and
    // leaves the user's roles, Product and Deploy among them, without one.
    for role in &roles {
        assert_eq!(
            role.definition.description.as_deref(),
            app_core::default_description(&role.definition.name),
            "{}",
            role.definition.name
        );
    }
    assert!(product.definition.description.is_none());
    // Product and Deploy are no longer default roles, so they have no
    // recommendation and no default to reset to.
    let defaults = RoleDefinition::defaults().unwrap();
    assert!(defaults
        .iter()
        .all(|d| d.name != "Product" && d.name != "Deploy"));
    let recommendations = app_core::recommendations::calculate(&[], &catalog());
    assert!(recommendations
        .roles
        .iter()
        .all(|r| r.name != "Product" && r.name != "Deploy"));
    // The upgrades a previous release's settings run change neither the
    // library nor the teams.
    store.migrate_starter_presets().unwrap();
    store
        .fill_recommended_roles(&recommendations, &catalog())
        .unwrap();
    drop(store);
    let store = Store::open(&path).unwrap();
    assert_eq!(store.roles().unwrap(), roles);
    assert_eq!(store.saved_crews().unwrap(), teams);
    let bug_fix = teams.iter().find(|t| t.config.name == "Bug fix").unwrap();
    let task = store.task(1).unwrap();
    assert_eq!(task.crew, Some(bug_fix.reference));
    assert_eq!(
        store
            .role_revision(store.lead_role().unwrap())
            .unwrap()
            .definition
            .name,
        "Lead"
    );
}
