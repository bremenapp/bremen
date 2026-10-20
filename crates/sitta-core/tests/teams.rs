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
        {
            let mut config = ExecutionConfig::new(name).unwrap();
            config.preferences.model = Preference::Fixed(model(chosen));
            config.preferences.effort =
                Preference::Fixed(proposal(chosen).selection.unwrap().effort);
            config
        },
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
        account_credits: Default::default(),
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
        scope: sitta_core::StopScope::AllWriters,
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
fn dangling_configuration_is_rejected() {
    let mut p = Project::new();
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
        a.config
            .execution_preferences("implementation", None)
            .unwrap()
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

#[test]
fn starter_roles_have_no_functions_and_a_lead() {
    let p = Project::new();
    let config = p.store.default_team().unwrap().config;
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
            role: role.reference,
            required: true,
        },
        lead_binding(lead.reference),
    ];
    let a = p
        .store
        .create_role_team("A", &bindings, None, &catalog())
        .unwrap();
    let b = p.store.copy_team(a.reference, "B").unwrap();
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
    assert_eq!(p.store.roles().unwrap().len(), 8);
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
    assert_eq!(p.store.roles().unwrap().len(), 7);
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
    assert_eq!(p.store.roles().unwrap().len(), 7);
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
                    role: role.reference,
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
    assert!(p.store.update_team(team.reference, configuration).is_err());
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
fn fresh_starter_team_inherits_models_selected_for_its_roles() {
    let mut p = Project::new();
    let initial = p.store.default_team().unwrap();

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
        2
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
                role: role.reference,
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
    assert!(error.to_string().contains("Other roles cannot be the lead"));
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
            role,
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
                role: latest.reference,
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
fn fresh_install_has_seven_roles_and_four_default_crew_members() {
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
    p.reopen();
    assert_eq!(p.store.roles().unwrap().len(), 7);
    assert_eq!(p.store.default_team().unwrap(), team);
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

// Model a role saved before Computer Use was removed from the starter list.
fn saved_computer_use_role(store: &mut Store) -> RoleRevision {
    store
        .create_role(
            RoleDefinition {
                requires_computer_use: true,
                conversation: None,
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
    let screen = saved_computer_use_role(&mut p.store);
    let team = p
        .store
        .create_role_team(
            "Tool availability",
            &[
                lead_binding(lead.reference),
                RoleBinding {
                    role: screen.reference,
                    required: false,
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
    historical["config"]["roles"][1]["execution"]["model"] =
        serde_json::to_value(Preference::<ModelId>::Sitta).unwrap();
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
    let roles = p.store.roles().unwrap();
    let crews = p.store.crews().unwrap();
    p.reopen();
    assert_eq!(p.store.roles().unwrap(), roles);
    assert_eq!(p.store.crews().unwrap(), crews);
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
