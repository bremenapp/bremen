use super::*;
use tempfile::TempDir;

fn parse_action(action: serde_json::Value, crew: &CrewRevision) -> Result<Decision> {
    Decision::parse(
        &json!({"progress":Progress::default(),"action":action}).to_string(),
        crew,
    )
}

#[test]
fn role_proposals_resolve_check_branches_and_validate_legacy_execution() -> Result<()> {
    let mut config = CrewConfig::new("Proposals")?;
    config.preferences = ExecutionPreferences {
        speed: Default::default(),
        model: Preference::Fixed(ModelId {
            provider: "fixture".into(),
            account: "local".into(),
            product: "subscription".into(),
            model: "configured".into(),
        }),
        effort: Preference::Fixed("high".into()),
    };
    let crew = CrewRevision {
        reference: CrewRef { id: 1, revision: 1 },
        config,
    };
    let work = json!({"role":"implementation","function":null,"purpose":"work","instructions":"Repair the failure","reason":"Failed check"});
    let review = json!({"role":"verification","purpose":"review","instructions":"Inspect independently","reason":"Verify repair"});
    let action = json!({"kind":"check","commands":[{"program":"/usr/bin/true","args":[],"directory":"."}],
        "on_failure":work,"on_success":review});
    let decision = parse_action(action.clone(), &crew)?;
    let Action::Check {
        on_failure,
        on_success,
        ..
    } = &decision.action
    else {
        unreachable!()
    };
    assert_eq!(on_failure.purpose, Purpose::Work);
    assert_eq!(on_success.as_ref().unwrap().purpose, Purpose::Review);
    assert_eq!(on_success.as_ref().unwrap().model.model, "configured");
    assert_eq!(on_success.as_ref().unwrap().effort, Effort::from("high"));
    // Persisted decisions remain fully resolved and readable without migration.
    let saved = serde_json::to_value(&decision)?;
    let reopened: Decision = serde_json::from_value(saved.clone())?;
    assert_eq!(serde_json::to_value(reopened)?, saved);
    assert_eq!(
        serde_json::to_value(Decision::parse(&saved.to_string(), &crew)?)?,
        saved
    );
    // Purpose remains a per-call model choice even for resumed legacy replies.
    for purpose in [Purpose::Work, Purpose::ReadOnly, Purpose::Review] {
        for mut proposal in [action.clone(), saved["action"].clone()] {
            proposal["on_success"]["purpose"] = serde_json::to_value(purpose)?;
            let Action::Check { on_success, .. } = parse_action(proposal, &crew)?.action else {
                unreachable!()
            };
            assert_eq!(on_success.unwrap().purpose, purpose);
        }
    }
    let mut missing = action.clone();
    missing["on_success"]
        .as_object_mut()
        .unwrap()
        .remove("purpose");
    assert!(parse_action(missing, &crew).unwrap_err().is::<Rejected>());
    let mut optional = action.clone();
    optional.as_object_mut().unwrap().remove("on_success");
    assert!(matches!(
        parse_action(optional, &crew)?.action,
        Action::Check {
            on_success: None,
            ..
        }
    ));

    for slot in ["on_failure", "on_success"] {
        for (field, value) in [
            (
                "model",
                json!({"provider":"fixture","account":"local","product":"subscription","model":"another"}),
            ),
            ("effort", json!({"kind":"level","value":"low"})),
        ] {
            let mut legacy = saved.clone();
            legacy["action"][slot][field] = value.clone();
            let error = Decision::parse(&legacy.to_string(), &crew).unwrap_err();
            assert!(
                !error.is::<Rejected>(),
                "execution drift must not trigger content repair"
            );
            let mut partial = action.clone();
            partial[slot][field] = value;
            assert!(parse_action(partial, &crew).is_err());
        }
        let mut unknown = action.clone();
        unknown[slot]["role"] = json!("outside-crew");
        assert!(parse_action(unknown, &crew).is_err());
        let mut disabled = action.clone();
        disabled[slot]["function"] = json!("disabled");
        assert!(parse_action(disabled, &crew).is_err());
    }
    for field in ["fallback", "alternatives", "writes_workspace"] {
        let mut invalid = work.clone();
        invalid[field] = json!(true);
        assert!(parse_action(json!({"kind":"model","request":invalid}), &crew).is_err());
    }
    Ok(())
}

#[test]
fn role_proposals_preserve_instructions_and_resolve_saved_execution() -> Result<()> {
    let mut config = CrewConfig::new("Prompt crew")?;
    let model = ModelId {
        provider: "fixture".into(),
        account: "local".into(),
        product: "subscription".into(),
        model: "base".into(),
    };
    config.preferences = ExecutionPreferences {
        speed: Default::default(),
        model: Preference::Fixed(model.clone()),
        effort: Preference::Fixed("low".into()),
    };
    config.roles[1].required = true;
    config.roles[1].execution.effort = Some(Preference::Fixed("high".into()));
    config.functions = vec![
        CrewFunction {
            id: "inspect".into(),
            name: "Inspect".into(),
            instructions: "Inspect independently and retain limitations.".into(),
            execution: Some(ExecutionOverrides {
                speed: Default::default(),
                model: Some(Preference::Fixed(ModelId {
                    model: "function".into(),
                    ..model.clone()
                })),
                effort: None,
            }),
        },
        CrewFunction {
            id: "local".into(),
            name: "Local".into(),
            instructions: "No model call or permission grant.".into(),
            execution: None,
        },
    ];
    config.roles[1].functions = vec!["inspect".into(), "local".into()];
    config.roles[2].functions = vec!["inspect".into()];
    config.runtime_models.insert(
        config.roles[2].id.clone(),
        ExecutionPreferences {
            speed: Default::default(),
            model: Preference::Fixed(ModelId {
                model: "user-changed".into(),
                ..model.clone()
            }),
            effort: Preference::Fixed("medium".into()),
        },
    );
    let crew = CrewRevision {
        reference: CrewRef {
            id: 42,
            revision: 3,
        },
        config,
    };
    let context = prompt_crew(&crew);
    assert_eq!(context["instructions"], crew.config.instructions);
    assert_eq!(context["orchestrator"], "orchestrator");
    for (index, role) in crew.config.roles.iter().enumerate() {
        let projected = &context["roles"][index];
        assert_eq!(projected["id"], role.id);
        assert_eq!(projected["instructions"], role.instructions);
        assert_eq!(projected["required"], role.required);
        for function in std::iter::once(None).chain(role.functions.iter().filter_map(|id| {
            crew.config
                .functions
                .iter()
                .find(|f| &f.id == id)
                .filter(|f| f.execution.is_some())
                .map(|_| Some(id.as_str()))
        })) {
            let expected = ModelRequest::configured(&crew, &role.id, function, "work", "test")?;
            let decision = parse_action(
                json!({"kind":"model","request":{
                    "role":role.id,"function":function,"purpose":expected.purpose,"instructions":"work","reason":"test"
                }}),
                &crew,
            )?;
            let Action::Model { request } = decision.action else {
                unreachable!()
            };
            assert_eq!(
                serde_json::to_value(request)?,
                serde_json::to_value(expected)?
            );
        }
    }
    assert!(context["roles"][1]["functions"][1]["unavailable"].is_string());
    for (index, function) in crew.config.functions.iter().enumerate() {
        assert_eq!(
            context["functions"][index]["instructions"],
            function.instructions
        );
    }
    assert!(context["roles"][2]["functions"][0]["unavailable"].is_null());
    assert!(!context.to_string().contains("user-changed"));
    assert!(!context.to_string().contains("effort"));
    Ok(())
}

#[test]
fn prompt_team_keeps_unconfigured_roles_visible_without_inventing_execution() -> Result<()> {
    let mut config = CrewConfig::new("Legacy crew")?;
    config.roles[0].required = true;
    config.roles[0].functions = vec!["legacy".into()];
    config.functions = vec![CrewFunction {
        id: "legacy".into(),
        name: "Legacy function".into(),
        instructions: "Configured function".into(),
        execution: Some(ExecutionOverrides {
            speed: Default::default(),
            model: Some(Preference::Fixed(ModelId {
                provider: "fixture".into(),
                account: "local".into(),
                product: "subscription".into(),
                model: "configured".into(),
            })),
            effort: Some(Preference::Fixed(Effort::ModelDefined)),
        }),
    }];
    let mut crew = CrewRevision {
        reference: CrewRef { id: 1, revision: 1 },
        config,
    };
    let context = prompt_crew(&crew);
    assert_eq!(
        context["roles"].as_array().unwrap().len(),
        crew.config.roles.len()
    );
    assert_eq!(context["roles"][0]["required"], true);
    assert!(context["roles"][0]["unavailable"].is_string());
    assert!(context["roles"][0]["functions"][0]["unavailable"].is_null());
    let action = json!({"kind":"model","request":{
        "role":"orchestrator","function":"legacy","purpose":"work","instructions":"work","reason":"test"
    }});
    let Action::Model { request } = parse_action(action.clone(), &crew)?.action else {
        unreachable!()
    };
    assert_eq!(request.model.model, "configured");
    assert_eq!(request.effort, Effort::ModelDefined);
    let mut primary = action.clone();
    primary["request"]["function"] = serde_json::Value::Null;
    assert!(parse_action(primary, &crew).is_err());
    crew.config.roles[0].effort_requires_selection = true;
    let blocked = prompt_crew(&crew);
    assert!(blocked["roles"][0]["functions"][0]["unavailable"].is_string());
    assert!(parse_action(action, &crew).is_err());
    Ok(())
}

fn finish_fixture_model(
    store: &mut Store,
    flow: &mut Workflow,
    request: &ModelRequest,
) -> Result<i64> {
    let time = now()?;
    let model = request.model.clone();
    store.claim_workflow(flow)?;
    let attempt = store.start_attempt_in_workflow(
        flow.task_id,
        request.assignment(flow.crew),
        &Policy {
            account_credits: Default::default(),
            revision: "fixture".into(),
            models: vec![ModelPolicy {
                model: model.clone(),
                allow_workspace_write: true,
                limits: vec![QuotaLimit {
                    continue_until_reset: None,
                    window: "fixture".into(),
                    max_percent: 80.0,
                    max_age_ms: 60_000,
                }],
            }],
        },
        &[QuotaObservation {
            bucket: Bucket {
                provider: model.provider,
                account: model.account,
                product: model.product,
                window: "fixture".into(),
            },
            used_percent: 1.0,
            observed_ms: time,
            resets_ms: time + 60_000,
            window_not_started: false,
        }],
        "storage fixture",
        Some(WorkflowBoundary {
            checkpoint: flow.checkpoint,
            revision: flow.revision,
        }),
    )?;
    flow.active = Some(ActiveStep::Model(attempt.id));
    store.save_workflow(flow)?;
    store.save_checkpoint(attempt.id, 1, Progress::default())?;
    store.finish_attempt(
        attempt.id,
        Outcome::Succeeded,
        StopEvidence {
            scope: crate::StopScope::AllWriters,
            provider_finished: true,
            owned_processes_stopped: true,
            external_writers_stopped: true,
            detail: "storage fixture never starts a provider".into(),
        },
    )?;
    Ok(attempt.id)
}

struct CompletedCheck {
    _root: TempDir,
    store: Store,
    flow: Workflow,
    command: i64,
}
impl CompletedCheck {
    fn new() -> Result<Self> {
        let root = tempfile::tempdir()?;
        let workspace = root.path().join("workspace");
        std::fs::create_dir(&workspace)?;
        let mut store = Store::open(&root.path().join("tasks.sqlite"))?;
        let task = store.create_task("verify current files", &workspace)?;
        let request = ModelRequest {
            note_refs: vec![],
            speed: Default::default(),
            role: "orchestrator".into(),
            function: None,
            model: ModelId {
                provider: "google".into(),
                account: "local".into(),
                product: "antigravity-cli".into(),
                model: "fixture-model".into(),
            },
            effort: Effort::ModelDefined,
            purpose: Purpose::Review,
            instructions: "inspect then verify current files".into(),
            reason: "storage fixture".into(),
        };
        let crew = store.default_crew()?;
        let mut config = crew.config;
        config.preferences = ExecutionPreferences {
            speed: Default::default(),
            model: Preference::Fixed(request.model.clone()),
            effort: Preference::Fixed(request.effort.clone()),
        };
        config.roles[0].definition = None;

        config.roles[0].execution = ExecutionOverrides::default();
        let configured = store.update_crew(crew.reference, config)?;
        let task = store.create_task_with_saved_crew(
            &task.request,
            &task.workspace,
            Some(configured.reference.id),
        )?;
        let mut flow = store.start_workflow(task.id, request.clone())?;
        let command = CommandRequest {
            program: "/usr/bin/true".into(),
            args: vec![],
            directory: ".".into(),
        };
        let attempt_id = finish_fixture_model(&mut store, &mut flow, &request)?;
        let plan = TaskPlan {
            responsibilities: vec![RoleResponsibility {
                requires_review: false,
                role: "orchestrator".into(),
                scope: "inspect fixture".into(),
                acceptance: "unchanged files".into(),
            }],
            omitted: configured
                .config
                .roles
                .iter()
                .filter(|r| r.id != "orchestrator")
                .map(|r| OmittedRole {
                    role: r.id.clone(),
                    reason: "outside fixture scope".into(),
                })
                .collect(),
            reason: "storage fixture".into(),
        };
        store.accept_workflow_decision(
            &mut flow,
            attempt_id,
            None,
            Decision {
                next_instruction: None,
                notes: vec![],
                pull_request: None,
                title: None,
                response: None,
                plan: Some(plan),
                contribution: Some(Assessment {
                    summary: "Inspected".into(),
                    evidence: "Empty fixture directory inspected".into(),
                    limitations: vec![],
                }),
                progress: Progress::default(),
                action: Action::Check {
                    on_success: None,
                    commands: vec![command.clone()],
                    on_failure: request,
                },
            },
        )?;
        store.claim_workflow(&mut flow)?;
        let mut running = RunningCommand::start_in_workflow(
            &mut store,
            task.id,
            command,
            &CommandPermission {
                policy_revision: "fixture".into(),
                allowed: true,
                reason: "fixed true executable".into(),
            },
            Some(WorkflowBoundary {
                checkpoint: flow.checkpoint,
                revision: flow.revision,
            }),
        )?;
        let command = running.id();
        flow.active = Some(ActiveStep::Command(command));
        store.save_workflow(&mut flow)?;
        while !running.poll(&mut store, POLL)? {}
        let run = running.finish(
            &mut store,
            CommandStop {
                scope: crate::StopScope::AllWriters,
                command_id: Some(command),
                external_writers_stopped: true,
                detail: "true creates no detached work".into(),
            },
        )?;
        ensure!(
            run.outcome == Some(Outcome::Succeeded),
            "fixture check failed"
        );
        Ok(Self {
            _root: root,
            store,
            flow,
            command,
        })
    }
    fn verification_count(&self) -> Result<i64> {
        Ok(self.store.db.query_row(
            "SELECT count(*) FROM verifications WHERE task_id=?1",
            [self.flow.task_id],
            |r| r.get(0),
        )?)
    }
}

#[test]
fn compact_prompt_retains_task_evidence_and_followup_authority() -> Result<()> {
    let mut fixture = CompletedCheck::new()?;
    let task_id = fixture.flow.task_id;
    fixture
        .store
        .send_message(task_id, "followup", "Keep the existing public API.")?;
    fixture.store.apply_pending_messages(&mut fixture.flow)?;
    let delivered_id = fixture.flow.user_message.unwrap();
    fixture
        .store
        .send_message(task_id, "later", "This message has not been applied yet.")?;
    fixture.flow.last_response = Some("Earlier assessment, not fresh evidence.".into());
    let request = &fixture.flow.source;
    let (build, command, message_ids) = prompt(&fixture.store, &fixture.flow, request)?;
    let text = build.render(false, None)?.text;
    let data: serde_json::Value = serde_json::from_str(text.split_once("Task data:\n").unwrap().1)?;
    let original = serde_json::to_value(fixture.store.handoff(task_id)?)?;
    for field in ["task", "checkpoint", "previous_attempt"] {
        assert_eq!(data["handoff"][field], original[field]);
    }
    let original_request = serde_json::to_value(request)?;
    for field in ["role", "function", "purpose", "instructions", "reason"] {
        assert_eq!(data["execution"][field], original_request[field]);
    }
    assert!(data["execution"].get("model").is_none());
    assert!(data["execution"].get("effort").is_none());
    assert_eq!(
        data["responsibilities"],
        serde_json::to_value(fixture.store.task_plan(task_id)?)?
    );
    assert_eq!(
        data["user_messages"],
        fixture
            .store
            .message_context(task_id, fixture.flow.user_message)?
    );
    assert_eq!(
        data["user_messages"]["messages"][0]["text"],
        "Keep the existing public API."
    );
    assert_eq!(message_ids, vec![delivered_id]);
    assert_eq!(
        data["user_messages"]["messages"].as_array().unwrap().len(),
        1
    );
    assert!(!text.contains("This message has not been applied yet."));
    assert_eq!(
        data["previous_response"],
        serde_json::to_value(&fixture.flow.last_response)?
    );
    let (expected_command, last_command) = fixture.store.last_workflow_command(task_id)?;
    assert_eq!(command, expected_command);
    assert_eq!(data["last_command"], serde_json::to_value(last_command)?);
    assert!(data.get("available_models").is_none());
    assert!(data.get("model_policy").is_none());
    assert!(data["handoff"]["team"].get("preferences").is_none());
    assert!(!text.contains("Do not perform edits or checks in follow_up."));
    fixture.flow.completed_followup = Some(1);
    let followup = prompt(&fixture.store, &fixture.flow, &fixture.flow.source)?
        .0
        .render(false, None)?
        .text;
    assert!(followup.contains("including Git and GitHub tools"));
    assert!(followup.contains("Existing user instructions authorize their scope"));
    Ok(())
}

#[test]
fn a_replanned_workflow_cannot_be_completed_by_previous_checks() -> Result<()> {
    let mut fixture = CompletedCheck::new()?;
    let id = fixture.flow.task_id;
    // Stop at the exact public race boundary: the command released its lease,
    // but its originating workflow has not yet committed completion.
    let mut other = Store::open(&fixture.store.path)?;
    let mut next = fixture.flow.source.clone();
    next.instructions = "implement the newly requested change".into();
    other.replan_workflow(id, next, "user changed the plan after the check")?;
    let replanned = other.workflow(id)?.unwrap();
    assert_eq!(replanned.checkpoint, fixture.flow.checkpoint);
    assert!(replanned.revision > fixture.flow.revision);
    assert!(fixture
        .store
        .complete_workflow(
            &mut fixture.flow,
            storage::Evidence::Commands(&[fixture.command])
        )
        .is_err());
    assert_eq!(fixture.store.task(id)?.state, TaskState::Waiting);
    assert_eq!(fixture.verification_count()?, 0);
    assert_eq!(
        fixture.store.workflow(id)?.unwrap().revision,
        replanned.revision
    );
    assert!(!fixture
        .store
        .events(id)?
        .iter()
        .any(|e| e.kind == "completed"));
    Ok(())
}

#[test]
fn workflow_save_failure_rolls_back_completion_and_verification() -> Result<()> {
    let mut fixture = CompletedCheck::new()?;
    let id = fixture.flow.task_id;
    let revision = fixture.flow.revision;
    fixture.store.db.execute_batch("CREATE TRIGGER reject_completion BEFORE UPDATE ON orchestrations WHEN json_extract(NEW.data,'$.verification') IS NOT NULL BEGIN SELECT RAISE(FAIL,'injected workflow save failure'); END;")?;
    assert!(fixture
        .store
        .complete_workflow(
            &mut fixture.flow,
            storage::Evidence::Commands(&[fixture.command])
        )
        .is_err());
    assert_eq!(fixture.store.task(id)?.state, TaskState::Waiting);
    assert_eq!(fixture.flow.revision, revision);
    assert_eq!(fixture.store.workflow(id)?.unwrap().revision, revision);
    assert_eq!(fixture.verification_count()?, 0);
    assert!(!fixture
        .store
        .events(id)?
        .iter()
        .any(|e| e.kind == "completed"));
    fixture
        .store
        .db
        .execute_batch("DROP TRIGGER reject_completion")?;
    fixture.store.complete_workflow(
        &mut fixture.flow,
        storage::Evidence::Commands(&[fixture.command]),
    )?;
    assert_eq!(fixture.store.task(id)?.state, TaskState::Completed);
    assert_eq!(fixture.verification_count()?, 1);
    let saved = fixture.store.workflow(id)?.unwrap();
    assert!(saved.active.is_none());
    assert_eq!(saved.verification, fixture.flow.verification);
    assert!(saved.verification.is_some());
    Ok(())
}

#[test]
fn idle_cancellation_is_atomic_and_cannot_overwrite_another_dispatch() -> Result<()> {
    let mut f = CompletedCheck::new()?;
    let id = f.flow.task_id;
    f.store
        .replan_workflow(id, f.flow.source.clone(), "new proposal")?;
    let mut idle = f.store.workflow(id)?.unwrap();
    let revision = idle.revision;
    f.store.db.execute_batch("CREATE TRIGGER reject_cancel BEFORE UPDATE ON tasks WHEN NEW.state='\"Interrupted\"' BEGIN SELECT RAISE(FAIL,'injected cancellation save failure'); END;")?;
    assert!(f.store.cancel_workflow(&mut idle).is_err());
    assert_eq!(idle.revision, revision);
    assert_eq!(f.store.workflow(id)?.unwrap().revision, revision);
    assert_eq!(f.store.task(id)?.state, TaskState::Waiting);
    assert!(!f
        .store
        .events(id)?
        .iter()
        .any(|e| e.kind == "user_cancelled"));
    f.store.db.execute_batch("DROP TRIGGER reject_cancel")?;
    let mut other = Store::open(&f.store.path)?;
    let mut dispatched = other.workflow(id)?.unwrap();
    other.claim_workflow(&mut dispatched)?;
    assert!(f.store.cancel_workflow(&mut idle).is_err());
    assert_eq!(f.store.task(id)?.state, TaskState::Waiting);
    assert_eq!(f.store.workflow(id)?.unwrap().revision, dispatched.revision);
    Ok(())
}

#[test]
fn plan_and_role_evidence_roll_back_when_the_decision_save_fails() -> Result<()> {
    let mut f = CompletedCheck::new()?;
    let id = f.flow.task_id;
    let source = f.flow.source.clone();
    f.store
        .replan_workflow(id, source.clone(), "revisit scope")?;
    f.flow = f.store.workflow(id)?.unwrap();
    let attempt = finish_fixture_model(&mut f.store, &mut f.flow, &source)?;
    let before = f.store.task_plan(id)?.unwrap();
    assert!(
        before.evidence.is_empty(),
        "a new role attempt supersedes its earlier result"
    );
    let mut proposal = before.plan.clone();
    proposal.reason = "Updated scope requires a fresh decision".into();
    proposal.responsibilities[0].scope = "New fixture scope".into();
    let decision = Decision {
        next_instruction: None,
        notes: vec![WorkNote::Concern {
            text: "Public concern for the new scope".into(),
        }],
        pull_request: None,
        title: None,
        response: None,
        plan: Some(proposal),
        contribution: Some(Assessment {
            summary: "Inspected new scope".into(),
            evidence: "Compared the empty fixture with the revised scope".into(),
            limitations: vec![],
        }),
        progress: Progress::default(),
        action: Action::Ask {
            options: Vec::new(),
            question: "Continue?".into(),
        },
    };
    f.store.db.execute_batch("CREATE TRIGGER reject_decision BEFORE UPDATE ON orchestrations BEGIN SELECT RAISE(FAIL,'injected decision save failure'); END;")?;
    let revision = f.flow.revision;
    let events = f.store.events(id)?.len();
    let timeline = serde_json::to_value(f.store.timeline(id, None, 100)?)?;
    assert!(f
        .store
        .accept_workflow_decision(&mut f.flow, attempt, Some(f.command), decision.clone())
        .is_err());
    assert_eq!(f.flow.revision, revision);
    assert_eq!(f.store.workflow(id)?.unwrap().revision, revision);
    assert_eq!(
        serde_json::to_value(f.store.task_plan(id)?.unwrap())?,
        serde_json::to_value(before)?
    );
    assert_eq!(f.store.events(id)?.len(), events);
    assert_eq!(
        serde_json::to_value(f.store.timeline(id, None, 100)?)?,
        timeline
    );
    assert_eq!(
        f.store
            .db
            .query_row("SELECT count(*) FROM shared_notes", [], |r| r
                .get::<_, i64>(0))?,
        0
    );
    f.store.db.execute_batch("DROP TRIGGER reject_decision")?;
    f.store
        .accept_workflow_decision(&mut f.flow, attempt, Some(f.command), decision)?;
    let accepted = f.store.task_plan(id)?.unwrap();
    assert_eq!(accepted.evidence.len(), 1);
    assert_eq!(accepted.evidence[0].attempt_id, attempt);
    assert_eq!(accepted.plan.responsibilities[0].scope, "New fixture scope");
    assert_eq!(
        f.store
            .db
            .query_row("SELECT count(*) FROM shared_notes", [], |r| r
                .get::<_, i64>(0))?,
        1
    );
    Ok(())
}

#[test]
fn commands_after_model_input_require_a_fresh_review_decision() -> Result<()> {
    fn failed_check(store: &mut Store, task_id: i64) -> Result<()> {
        let mut running = RunningCommand::start(
            store,
            task_id,
            CommandRequest {
                program: "/usr/bin/false".into(),
                args: vec![],
                directory: ".".into(),
            },
            &CommandPermission {
                allowed: true,
                policy_revision: "fixture".into(),
                reason: "intervening failed check".into(),
            },
        )?;
        let command_id = running.id();
        // A running command must not be frozen into model input as though its
        // eventual result were already available under the same command ID.
        let error = store.last_workflow_command(task_id).unwrap_err();
        assert!(error.to_string().contains("not settled"), "{error:#}");
        while !running.poll(store, POLL)? {}
        let result = running.finish(
            store,
            CommandStop {
                scope: crate::StopScope::AllWriters,
                command_id: Some(command_id),
                external_writers_stopped: true,
                detail: "false creates no detached work".into(),
            },
        )?;
        assert_eq!(result.outcome, Some(Outcome::Failed));
        Ok(())
    }
    for before_admission in [true, false] {
        let mut f = CompletedCheck::new()?;
        let task_id = f.flow.task_id;
        let source = f.flow.source.clone();
        f.store
            .replan_workflow(task_id, source.clone(), "review again")?;
        f.flow = f.store.workflow(task_id)?.unwrap();
        let (input_command, _) = f.store.last_workflow_command(task_id)?;
        if before_admission {
            failed_check(&mut f.store, task_id)?;
        }
        let attempt = finish_fixture_model(&mut f.store, &mut f.flow, &source)?;
        if !before_admission {
            failed_check(&mut f.store, task_id)?;
        }
        let decision = Decision {
            next_instruction: None,
            notes: vec![],
            pull_request: None,
            title: None,
            response: None,
            plan: None,
            contribution: Some(Assessment {
                summary: "Reviewed".into(),
                evidence: "Inspected the supplied artifacts and command results".into(),
                limitations: vec![],
            }),
            progress: Progress::default(),
            action: Action::Check {
                commands: vec![CommandRequest {
                    program: "/usr/bin/true".into(),
                    args: vec![],
                    directory: ".".into(),
                }],
                on_failure: source.clone(),
                on_success: None,
            },
        };
        let revision = f.flow.revision;
        let error = f
            .store
            .accept_workflow_decision(&mut f.flow, attempt, input_command, decision.clone())
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("commands changed after model input"),
            "{error:#}"
        );
        assert_eq!(f.store.workflow(task_id)?.unwrap().revision, revision);
        assert!(f.store.task_plan(task_id)?.unwrap().evidence.is_empty());

        f.store
            .replan_workflow(task_id, source.clone(), "inspect the newer command result")?;
        f.flow = f.store.workflow(task_id)?.unwrap();
        let (input_command, _) = f.store.last_workflow_command(task_id)?;
        let attempt = finish_fixture_model(&mut f.store, &mut f.flow, &source)?;
        f.store
            .accept_workflow_decision(&mut f.flow, attempt, input_command, decision)?;
        let evidence = &f.store.task_plan(task_id)?.unwrap().evidence[0];
        assert_eq!(evidence.attempt_id, attempt);
        assert_eq!(evidence.last_command, input_command);
    }
    Ok(())
}

#[test]
fn followup_receipts_survive_restart_and_hold_old_completion_for_interpretation() -> Result<()> {
    let mut f = CompletedCheck::new()?;
    let id = f.flow.task_id;
    f.store
        .complete_workflow(&mut f.flow, storage::Evidence::Commands(&[f.command]))?;
    let old_verification = f.flow.verification.unwrap();
    assert!(f
        .store
        .send_message(id, "receipt-1", "Also inspect the error response")?);
    assert!(!f
        .store
        .send_message(id, "receipt-1", "Also inspect the error response")?);
    assert!(f
        .store
        .send_message(id, "receipt-1", "different request")
        .is_err());
    let path = f.store.path.clone();
    f.store = Store::open(&path)?;
    assert_eq!(f.store.pending_messages(id)?, 1);
    assert!(f.store.apply_pending_messages(&mut f.flow)?);
    assert_eq!(f.store.task(id)?.state, TaskState::Waiting);
    assert!(!f.store.task_plan(id)?.unwrap().evidence.is_empty());
    assert_eq!(f.flow.completed_followup, Some(old_verification));
    assert!(f.store.complete_task(id, old_verification).is_err());
    assert_eq!(f.store.user_messages(id, 0, 10)?[0].status, "applied");
    assert!(!f.store.apply_pending_messages(&mut f.flow)?);
    assert!(f.flow.active.is_none());
    assert!(matches!(f.flow.action, Action::Model { .. }));
    Ok(())
}

#[test]
fn followup_before_completion_cannot_be_certified_by_the_old_checks() -> Result<()> {
    let mut f = CompletedCheck::new()?;
    let id = f.flow.task_id;
    f.store
        .send_message(id, "receipt", "Change the requested output")?;
    assert!(f
        .store
        .complete_workflow(&mut f.flow, storage::Evidence::Commands(&[f.command]))
        .is_err());
    assert_ne!(f.store.task(id)?.state, TaskState::Completed);
    assert_eq!(f.verification_count()?, 0);
    assert!(f.store.apply_pending_messages(&mut f.flow)?);
    Ok(())
}

#[test]
fn followup_application_rolls_back_with_evidence_and_receipt() -> Result<()> {
    let mut f = CompletedCheck::new()?;
    let id = f.flow.task_id;
    f.store.send_message(id, "receipt", "New instructions")?;
    let old_revision = f.flow.revision;
    let old_evidence = f.store.task_plan(id)?.unwrap().evidence.len();
    assert!(old_evidence > 0);
    f.store.db.execute_batch("CREATE TRIGGER reject_message_application BEFORE UPDATE ON orchestrations BEGIN SELECT RAISE(FAIL,'injected follow-up save failure'); END;")?;
    assert!(f.store.apply_pending_messages(&mut f.flow).is_err());
    assert_eq!(f.flow.revision, old_revision);
    assert_eq!(f.store.pending_messages(id)?, 1);
    assert_eq!(f.store.task_plan(id)?.unwrap().evidence.len(), old_evidence);
    f.store
        .db
        .execute_batch("DROP TRIGGER reject_message_application;")?;
    assert!(f.store.apply_pending_messages(&mut f.flow)?);
    Ok(())
}

#[test]
fn cancellation_does_not_automatically_resume_queued_messages() -> Result<()> {
    let mut f = CompletedCheck::new()?;
    let id = f.flow.task_id;
    f.store.send_message(id, "before-stop", "Queued work")?;
    f.store.cancel_task(id)?;
    f.flow = f.store.workflow(id)?.unwrap();
    assert!(!f.store.apply_pending_messages(&mut f.flow)?);
    assert_eq!(f.store.task(id)?.state, TaskState::Interrupted);
    assert_eq!(f.store.user_messages(id, 0, 10)?[0].status, "cancelled");
    f.store
        .send_message(id, "after-stop", "Continue with the new instructions")?;
    assert!(f.store.apply_pending_messages(&mut f.flow)?);
    assert_eq!(f.store.task(id)?.state, TaskState::Waiting);
    let context = f
        .store
        .message_context(id, f.flow.user_message)?
        .to_string();
    assert!(!context.contains("Queued work"));
    assert!(context.contains("Continue with the new instructions"));
    Ok(())
}

#[test]
fn followup_queued_after_completion_can_be_cancelled_before_dispatch() -> Result<()> {
    let mut f = CompletedCheck::new()?;
    f.store
        .complete_workflow(&mut f.flow, storage::Evidence::Commands(&[f.command]))?;
    let id = f.flow.task_id;
    f.store.send_message(id, "queued", "More work")?;
    f.store.cancel_task(id)?;
    assert_eq!(f.store.task(id)?.state, TaskState::Interrupted);
    assert_eq!(f.store.pending_messages(id)?, 0);
    assert_eq!(f.store.user_messages(id, 0, 10)?[0].status, "cancelled");
    Ok(())
}

#[test]
fn followup_budget_waits_for_committed_model_progress() -> Result<()> {
    let mut f = CompletedCheck::new()?;
    let id = f.flow.task_id;
    for message in 0..4 {
        f.store
            .send_message(id, &format!("first-{message}"), &"x".repeat(16_000))?;
    }
    assert!(f.store.apply_pending_messages(&mut f.flow)?);
    assert_eq!(f.store.pending_messages(id)?, 0);
    assert_eq!(f.store.outstanding_messages(id)?, 4);
    assert!(f
        .store
        .send_message(id, "overflow", &"y".repeat(16_000))
        .is_err());
    let request = f.flow.source.clone();
    let attempt = finish_fixture_model(&mut f.store, &mut f.flow, &request)?;
    let decision = Decision {
        next_instruction: None,
        notes: vec![],
        pull_request: None,
        title: None,
        response: None,
        plan: None,
        contribution: None,
        progress: Progress::default(),
        action: Action::Ask {
            options: Vec::new(),
            question: "Next requirement?".into(),
        },
    };
    f.store.db.execute_batch("CREATE TRIGGER reject_message_ack BEFORE UPDATE ON orchestrations BEGIN SELECT RAISE(FAIL,'injected acknowledgement failure'); END;")?;
    assert!(f
        .store
        .accept_workflow_decision(&mut f.flow, attempt, Some(f.command), decision.clone())
        .is_err());
    assert_eq!(f.store.outstanding_messages(id)?, 4);
    assert_eq!(f.store.workflow(id)?.unwrap().consumed_user_message, None);
    f.store
        .db
        .execute_batch("DROP TRIGGER reject_message_ack")?;
    f.store
        .accept_workflow_decision(&mut f.flow, attempt, Some(f.command), decision)?;
    assert_eq!(f.store.outstanding_messages(id)?, 0);
    assert_eq!(f.flow.consumed_user_message, f.flow.user_message);
    for message in 0..4 {
        f.store
            .send_message(id, &format!("next-{message}"), &"z".repeat(16_000))?;
    }
    assert!(f.store.apply_pending_messages(&mut f.flow)?);
    let context = f.store.message_context(id, f.flow.user_message)?;
    assert!(context["omitted_before"].is_i64());
    assert_eq!(context["messages"].as_array().unwrap().len(), 4);
    assert!(context["messages"]
        .as_array()
        .unwrap()
        .iter()
        .all(|m| m["client_id"].as_str().unwrap().starts_with("next-")));
    Ok(())
}

#[test]
fn cancelling_applied_but_unconsumed_messages_releases_the_budget() -> Result<()> {
    let mut f = CompletedCheck::new()?;
    let id = f.flow.task_id;
    for message in 0..4 {
        f.store
            .send_message(id, &format!("withdraw-{message}"), &"x".repeat(16_000))?;
    }
    assert!(f.store.apply_pending_messages(&mut f.flow)?);
    f.store.cancel_task(id)?;
    assert_eq!(f.store.outstanding_messages(id)?, 0);
    assert!(f
        .store
        .user_messages(id, 0, 10)?
        .iter()
        .all(|message| message.status == "cancelled"));
    assert_eq!(f.store.workflow(id)?.unwrap().consumed_user_message, None);
    f.store
        .send_message(id, "replacement", &"y".repeat(16_000))?;
    f.flow = f.store.workflow(id)?.unwrap();
    assert!(f.store.apply_pending_messages(&mut f.flow)?);
    assert_eq!(
        f.store.message_context(id, f.flow.user_message)?["messages"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    Ok(())
}

#[test]
fn legacy_unacknowledged_history_cannot_be_silently_truncated() -> Result<()> {
    let mut f = CompletedCheck::new()?;
    let id = f.flow.task_id;
    // Reproduce older receipt accounting, where every proposal application
    // released the inbox budget even when no model had seen the messages.
    for batch in 0..2 {
        for message in 0..3 {
            f.store.send_message(
                id,
                &format!("legacy-{batch}-{message}"),
                &"x".repeat(16_000),
            )?;
        }
        assert!(f.store.apply_pending_messages(&mut f.flow)?);
        f.flow.consumed_user_message = f.flow.user_message;
        f.store.save_workflow(&mut f.flow)?;
    }
    f.store.db.execute_batch(
        "UPDATE orchestrations SET data=json_remove(data,'$.consumed_user_message')",
    )?;
    f.flow = f.store.workflow(id)?.unwrap();
    let error = f
        .store
        .message_context(id, f.flow.user_message)
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("unconsumed message history exceeds"),
        "{error:#}"
    );
    assert_eq!(f.store.outstanding_messages(id)?, 6);
    // Completed historical tasks must offer the same explicit recovery.
    f.store.db.execute(
        "UPDATE tasks SET state=?2 WHERE id=?1",
        rusqlite::params![id, encode(&TaskState::Completed)?],
    )?;
    f.store.cancel_task(id)?;
    assert_eq!(f.store.outstanding_messages(id)?, 0);
    assert_eq!(f.store.user_messages(id, 0, 10)?.len(), 6);
    f.store
        .send_message(id, "replacement", &"y".repeat(16_000))?;
    Ok(())
}

#[test]
fn completed_followup_preserves_proof_for_reply_and_questions() -> Result<()> {
    for action in [
        Action::Reply,
        Action::Ask {
            options: Vec::new(),
            question: "Which branch?".into(),
        },
    ] {
        let mut f = CompletedCheck::new()?;
        let id = f.flow.task_id;
        f.store
            .complete_workflow(&mut f.flow, storage::Evidence::Commands(&[f.command]))?;
        let original = f.flow.verification;
        let proof = serde_json::to_value(f.store.task_plan(id)?)?;
        f.store
            .send_message(id, "followup", "Publish the completed result")?;
        f.store.apply_pending_messages(&mut f.flow)?;
        let Action::Model { request } = f.flow.action.clone() else {
            unreachable!()
        };
        assert_eq!(request.purpose, Purpose::Work);
        assert!(request.assignment(f.flow.crew).writes_workspace);
        let (input_command, _) = f.store.last_workflow_command(id)?;
        let attempt = finish_fixture_model(&mut f.store, &mut f.flow, &request)?;
        assert_eq!(serde_json::to_value(f.store.task_plan(id)?)?, proof);
        let waiting = matches!(action, Action::Ask { .. });
        f.store.accept_workflow_decision(
            &mut f.flow,
            attempt,
            input_command,
            Decision {
                next_instruction: None,
                notes: vec![],
                pull_request: None,
                title: None,
                response: Some("Prepared the requested response".into()),
                plan: None,
                contribution: None,
                progress: Progress::default(),
                action,
            },
        )?;
        assert_eq!(f.flow.verification, original);
        assert_eq!(f.flow.completed_followup, original);
        assert_eq!(
            f.store.task(id)?.state,
            if waiting {
                TaskState::Waiting
            } else {
                TaskState::Completed
            }
        );
        assert_eq!(serde_json::to_value(f.store.task_plan(id)?)?, proof);
        assert_eq!(f.store.outstanding_messages(id)?, 0);
    }
    Ok(())
}

#[test]
fn completed_followup_work_handoff_invalidates_prior_proof() -> Result<()> {
    let mut f = CompletedCheck::new()?;
    let id = f.flow.task_id;
    f.store
        .complete_workflow(&mut f.flow, storage::Evidence::Commands(&[f.command]))?;
    let old = f.flow.verification.unwrap();
    let work = f.flow.source.clone();
    f.store
        .send_message(id, "change", "Change the error output before publishing")?;
    f.store.apply_pending_messages(&mut f.flow)?;
    let Action::Model { request } = f.flow.action.clone() else {
        unreachable!()
    };
    let (input, _) = f.store.last_workflow_command(id)?;
    let attempt = finish_fixture_model(&mut f.store, &mut f.flow, &request)?;
    f.store.accept_workflow_decision(
        &mut f.flow,
        attempt,
        input,
        Decision {
            next_instruction: None,
            notes: vec![],
            pull_request: None,
            title: None,
            response: None,
            plan: None,
            contribution: None,
            progress: Progress::default(),
            action: Action::Model { request: work },
        },
    )?;
    assert!(f.flow.completed_followup.is_none());
    assert!(f.flow.verification.is_none());
    assert!(f.store.task_plan(id)?.unwrap().evidence.is_empty());
    assert!(f.store.complete_task(id, old).is_err());
    Ok(())
}

#[test]
fn changed_files_or_plan_cannot_keep_completed_proof() -> Result<()> {
    for change_files in [false, true] {
        let mut f = CompletedCheck::new()?;
        let id = f.flow.task_id;
        f.store
            .complete_workflow(&mut f.flow, storage::Evidence::Commands(&[f.command]))?;
        f.store.send_message(id, "change", "Publish the result")?;
        f.store.apply_pending_messages(&mut f.flow)?;
        let Action::Model { request } = f.flow.action.clone() else {
            unreachable!()
        };
        let (input, _) = f.store.last_workflow_command(id)?;
        let attempt = finish_fixture_model(&mut f.store, &mut f.flow, &request)?;
        let plan = (!change_files).then(|| f.store.task_plan(id).unwrap().unwrap().plan);
        if change_files {
            std::fs::write(
                f.store.task(id)?.workspace.join("outside-change"),
                "changed",
            )?;
        }
        assert!(f
            .store
            .accept_workflow_decision(
                &mut f.flow,
                attempt,
                input,
                Decision {
                    next_instruction: None,
                    notes: vec![],
                    pull_request: None,
                    title: None,
                    response: None,
                    plan,
                    contribution: None,
                    progress: Progress::default(),
                    action: Action::Reply,
                }
            )
            .is_err());
        assert_eq!(f.store.task(id)?.state, TaskState::Waiting);
    }
    Ok(())
}

#[test]
fn prompts_use_selected_native_product_tools_and_reject_other_products() -> Result<()> {
    let fixture = CompletedCheck::new()?;
    let mut request = fixture.flow.source.clone();
    for (provider, product, expected) in [
        ("openai", "codex", "native"),
        ("anthropic", "claude-code", "native"),
        ("google", "antigravity-cli", "native"),
    ] {
        request.model.provider = provider.into();
        request.model.product = product.into();
        let text = prompt(&fixture.store, &fixture.flow, &request)?
            .0
            .render(false, None)?
            .text;
        assert!(text.contains(expected));
        assert!(!text.contains("Do not invoke native shell"));
        assert!(!text.contains("sitta-reader"));
        request.model.product = "unsupported-product".into();
        assert!(prompt(&fixture.store, &fixture.flow, &request).is_err());
    }
    Ok(())
}

#[test]
fn explicit_replan_of_a_historical_completed_followup_starts_new_work() -> Result<()> {
    let mut f = CompletedCheck::new()?;
    let id = f.flow.task_id;
    f.store
        .complete_workflow(&mut f.flow, storage::Evidence::Commands(&[f.command]))?;
    f.store
        .send_message(id, "followup", "Extend the completed result")?;
    f.store.apply_pending_messages(&mut f.flow)?;
    let crew = f.store.task_crew_revision(id)?;
    let work = ModelRequest::configured(
        &crew,
        "orchestrator",
        None,
        "extend the result",
        "new scope",
    )?;
    f.store
        .replan_workflow(id, work, "new work requires fresh evidence")?;
    f.flow = f.store.workflow(id)?.unwrap();
    let Action::Model { request } = f.flow.action.clone() else {
        unreachable!()
    };
    assert_eq!(request.purpose, Purpose::Work);
    assert!(f.flow.completed_followup.is_none());
    assert!(f.flow.verification.is_none());
    assert!(f.store.task_plan(id)?.unwrap().evidence.is_empty());
    finish_fixture_model(&mut f.store, &mut f.flow, &request)?;
    assert_ne!(f.store.task(id)?.state, TaskState::Completed);
    Ok(())
}

fn observed_pr_tool(
    f: &CompletedCheck,
    attempt_id: i64,
    status: AgentToolStatus,
    code: Option<i32>,
    truncated: bool,
    raw: &str,
) -> Result<i64> {
    let run = AgentToolRun {
        id: 0,
        display: None,
        attempt_id,
        turn_id: "observed".into(),
        // Each observation is its own native command item.
        item_id: format!(
            "pr-{}",
            f.store
                .db
                .query_row("SELECT count(*) FROM agent_tools", [], |r| r
                    .get::<_, i64>(0))?
        ),
        status,
        tool: AgentTool::Command {
            command: "gh pr view --json url,number,state,headRefOid,baseRefName".into(),
            directory: ".".into(),
            exit_code: code,
            output: Some(raw.into()),
            output_truncated: truncated,
        },
    };
    f.store.db.execute(
        "INSERT INTO agent_tools(task_id,attempt_id,turn_id,item_id,data) VALUES(?1,?2,?3,?4,?5)",
        rusqlite::params![
            f.flow.task_id,
            attempt_id,
            run.turn_id,
            run.item_id,
            encode(&run)?
        ],
    )?;
    Ok(f.store.db.last_insert_rowid())
}

#[test]
fn pr_observation_requires_complete_error_free_output_from_this_task() -> Result<()> {
    let url = "https://github.com/fixture/project/pull/42";
    for case in [
        "valid",
        "unknown_exit",
        "failed",
        "exit",
        "truncated",
        "prose",
        "mismatch",
        "number",
        "head",
        "state",
        "earlier_attempt",
        "role",
        "other_task",
        "worker",
    ] {
        let mut f = CompletedCheck::new()?;
        let request = f.flow.source.clone();
        // Use the finished lead attempt whose checkpoint produced the current check.
        let attempt_id = f.store.report(f.flow.task_id)?.attempts[0].attempt.id;
        let mut observed = json!({"url":url,"number":42,"state":"OPEN","headRefOid":"a".repeat(40),"baseRefName":"main"});
        match case {
            "mismatch" => observed["url"] = json!("https://github.com/fixture/project/pull/43"),
            "number" => observed["number"] = json!(43),
            "head" => observed["headRefOid"] = json!("unknown"),
            "state" => observed["state"] = json!("unknown"),
            _ => {}
        }
        let raw = if case == "prose" {
            format!("PR created: {url}")
        } else {
            observed.to_string()
        };
        let tool_id = observed_pr_tool(
            &f,
            attempt_id,
            if case == "failed" {
                AgentToolStatus::Failed
            } else {
                AgentToolStatus::Completed
            },
            if case == "unknown_exit" {
                None
            } else {
                Some(if case == "exit" { 1 } else { 0 })
            },
            case == "truncated",
            &raw,
        )?;
        if case == "other_task" {
            let other = f
                .store
                .create_task("another task", &f._root.path().join("workspace"))?;
            f.store.db.execute(
                "UPDATE agent_tools SET task_id=?1 WHERE id=?2",
                [other.id, tool_id],
            )?;
        }
        if case == "worker" || case == "role" {
            f.store.db.execute("UPDATE attempts SET data=json_set(data,'$.assignment.role','implementation') WHERE id=?1", [attempt_id])?;
        }
        // A later lead attempt can attach what an earlier attempt or another role observed.
        let selected = if matches!(case, "earlier_attempt" | "role") {
            finish_fixture_model(&mut f.store, &mut f.flow, &request)?
        } else {
            attempt_id
        };
        let result =
            crate::publication::accept_observation(&f.store.db, &mut f.flow, selected, Some(url));
        if matches!(case, "valid" | "unknown_exit" | "earlier_attempt" | "role") {
            result?;
            assert_eq!(f.flow.pull_requests.len(), 1);
            assert_eq!(f.flow.pull_requests[0].tool_id, tool_id);
            assert_eq!(f.flow.pull_requests[0].pr.state, "open");
            assert_eq!(f.flow.pull_requests[0].pr.title, None);
            crate::publication::accept_observation(&f.store.db, &mut f.flow, selected, None)?;
            assert_eq!(
                f.flow.pull_requests.len(),
                1,
                "omission preserves the last observation"
            );
            if case == "valid" {
                // A second PR joins the list; observing the first again updates it.
                let second = "https://github.com/fixture/project/pull/43";
                let raw = json!({"url":second,"number":43,"state":"OPEN","headRefOid":"b".repeat(40),"baseRefName":"main","title":"Follow-up","additions":12,"deletions":3});
                observed_pr_tool(
                    &f,
                    attempt_id,
                    AgentToolStatus::Completed,
                    Some(0),
                    false,
                    &raw.to_string(),
                )?;
                crate::publication::accept_observation(
                    &f.store.db,
                    &mut f.flow,
                    selected,
                    Some(second),
                )?;
                observed["state"] = json!("MERGED");
                let again = observed_pr_tool(
                    &f,
                    attempt_id,
                    AgentToolStatus::Completed,
                    Some(0),
                    false,
                    &observed.to_string(),
                )?;
                crate::publication::accept_observation(
                    &f.store.db,
                    &mut f.flow,
                    selected,
                    Some(url),
                )?;
                let saved: Vec<_> = f
                    .flow
                    .pull_requests
                    .iter()
                    .map(|p| (p.pr.number, p.pr.state.as_str(), p.tool_id))
                    .collect();
                assert_eq!(saved[0], (42, "merged", again));
                assert_eq!((saved.len(), saved[1].0, saved[1].1), (2, 43, "open"));
                let follow_up = &f.flow.pull_requests[1].pr;
                assert_eq!(
                    (
                        follow_up.title.as_deref(),
                        follow_up.additions,
                        follow_up.deletions
                    ),
                    (Some("Follow-up"), Some(12), Some(3))
                );
            }
        } else {
            assert!(result.is_err(), "{case}");
            assert!(f.flow.pull_requests.is_empty(), "{case}");
        }
    }
    Ok(())
}

#[test]
fn pr_reusing_a_tool_preserves_time_and_equal_numbers_in_other_repositories_survive() -> Result<()>
{
    let mut f = CompletedCheck::new()?;
    let lead = f.store.report(f.flow.task_id)?.attempts[0].attempt.id;
    let first = "https://github.com/fixture/project/pull/42";
    let other = "https://github.com/fixture/other/pull/42";
    let output = |url: &str, state: &str| {
        json!({"url":url,"number":42,"state":state,
        "headRefOid":"a".repeat(40),"baseRefName":"main"})
        .to_string()
    };
    let tool = observed_pr_tool(
        &f,
        lead,
        AgentToolStatus::Completed,
        Some(0),
        false,
        &output(first, "OPEN"),
    )?;
    crate::publication::accept_observation(&f.store.db, &mut f.flow, lead, Some(first))?;
    // Model a saved observation from long before this attachment, without a timing sleep.
    f.flow.pull_requests[0].observed_ms = 1;
    crate::publication::accept_observation(&f.store.db, &mut f.flow, lead, Some(first))?;
    assert_eq!(f.flow.pull_requests[0].tool_id, tool);
    assert_eq!(f.flow.pull_requests[0].observed_ms, 1);
    let replay_time: i64 = f.store.db.query_row(
        "SELECT json_extract(data,'$.observed_ms') FROM events WHERE task_id=?1 AND kind='pull_request_observed' ORDER BY id DESC LIMIT 1",
        [f.flow.task_id], |r| r.get(0))?;
    assert_eq!(replay_time, 1, "audit retains the observation time too");
    observed_pr_tool(
        &f,
        lead,
        AgentToolStatus::Completed,
        Some(0),
        false,
        &output(other, "OPEN"),
    )?;
    crate::publication::accept_observation(&f.store.db, &mut f.flow, lead, Some(other))?;
    assert_eq!(f.flow.pull_requests.len(), 2);
    assert_eq!(f.flow.pull_requests[0].pr.url, first);
    assert_eq!(f.flow.pull_requests[1].pr.url, other);
    observed_pr_tool(
        &f,
        lead,
        AgentToolStatus::Completed,
        Some(0),
        false,
        &output(first, "MERGED"),
    )?;
    crate::publication::accept_observation(&f.store.db, &mut f.flow, lead, Some(first))?;
    assert_eq!(f.flow.pull_requests.len(), 2);
    assert_eq!(f.flow.pull_requests[0].pr.state, "merged");
    assert!(f.flow.pull_requests[0].observed_ms > 1);
    assert_eq!(f.flow.pull_requests[1].pr.state, "open");
    let count: i64 = f.store.db.query_row(
        "SELECT count(*) FROM events WHERE task_id=?1 AND kind='pull_request_observed'",
        [f.flow.task_id],
        |r| r.get(0),
    )?;
    assert_eq!(count, 4, "each attachment still leaves an audit event");
    Ok(())
}

#[test]
fn completed_followup_cannot_bypass_review_after_a_failed_native_tool() -> Result<()> {
    let mut f = CompletedCheck::new()?;
    let id = f.flow.task_id;
    f.store
        .complete_workflow(&mut f.flow, storage::Evidence::Commands(&[f.command]))?;
    // Lead's work requires review, and the verification role reviewed it.
    let lead = f.store.report(id)?.attempts[0].attempt.id;
    f.store.db.execute(
        "INSERT INTO attempts(task_id,data) SELECT task_id,json_set(data,'$.assignment.role','verification') FROM attempts WHERE id=?1",
        [lead],
    )?;
    let reviewer = f.store.db.last_insert_rowid();
    f.store.db.execute(
        "UPDATE attempts SET data=json_set(data,'$.id',?1) WHERE id=?1",
        [reviewer],
    )?;
    f.store.db.execute(
        "UPDATE task_plans SET data=json_set(data,
            '$.plan.responsibilities[0].requires_review',json('true'),
            '$.evidence[#]',json_set(json_extract(data,'$.evidence[0]'),'$.role','verification','$.attempt_id',?2))
         WHERE task_id=?1",
        [id, reviewer],
    )?;
    f.store
        .send_message(id, "check", "Check the completed result")?;
    f.store.apply_pending_messages(&mut f.flow)?;
    let Action::Model { request } = f.flow.action.clone() else {
        unreachable!()
    };
    let attempt = finish_fixture_model(&mut f.store, &mut f.flow, &request)?;
    observed_pr_tool(
        &f,
        attempt,
        AgentToolStatus::Failed,
        Some(1),
        false,
        "failed check",
    )?;
    let error = f
        .store
        .accept_workflow_decision(
            &mut f.flow,
            attempt,
            Some(f.command),
            Decision {
                next_instruction: None,
                notes: vec![],
                pull_request: None,
                title: None,
                response: Some("Done".into()),
                plan: None,
                contribution: None,
                progress: Progress::default(),
                action: Action::Reply,
            },
        )
        .unwrap_err();
    assert!(error.is::<Rejected>());
    assert_eq!(f.store.task(id)?.state, TaskState::Waiting);
    Ok(())
}

mod shared_notes;

#[test]
fn computer_use_is_visible_to_lead_but_cannot_be_dispatched() -> Result<()> {
    let mut config = CrewConfig::starter("All roles".into(), true)?;
    assert_eq!(config.roles.len(), 7);
    assert!(config.roles.iter().all(|role| !role.requires_computer_use));
    // Existing saved crews can still contain a Computer Use role.
    let mut screen = config.roles[3].clone();
    screen.id = "computer_use".into();
    screen.name = "Computer Use".into();
    screen.instructions = "Inspect the running app with screen tools.".into();
    screen.symbol = RoleSymbol::Cursor;
    screen.requires_computer_use = true;
    config.roles.insert(4, screen);
    config.preferences.effort = Preference::Fixed("high".into());
    for (provider, product) in [
        ("openai", "codex"),
        ("anthropic", "claude-code"),
        ("google", "antigravity-cli"),
    ] {
        config.preferences.model = Preference::Fixed(ModelId {
            provider: provider.into(),
            product: product.into(),
            account: "fixture".into(),
            model: "configured".into(),
        });
        let crew = CrewRevision {
            reference: CrewRef { id: 1, revision: 1 },
            config: config.clone(),
        };
        let context = prompt_crew(&crew);
        assert!(context["roles"][4]["unavailable"]
            .as_str()
            .unwrap()
            .contains("Computer Use"));
        assert!(context["roles"][0]["unavailable"].is_null());
        for purpose in ["work", "read_only", "review"] {
            let action = json!({"kind":"model","request":{"role":"computer_use", "function":null,
                "purpose":purpose,"instructions":"Check the running app","reason":"Needs the screen"}});
            assert!(parse_action(action, &crew)
                .unwrap_err()
                .to_string()
                .contains("Computer Use"));
        }
    }
    Ok(())
}

#[test]
fn next_instruction_does_not_repair_malformed_metadata_or_accept_worker_suggestions() -> Result<()>
{
    let f = CompletedCheck::new()?;
    let crew = f.store.task_crew_revision(f.flow.task_id)?;
    for value in [
        json!(false),
        json!({"execute":"anything"}),
        json!(["suggestion"]),
        json!(" \n\t"),
    ] {
        let decision = Decision::parse(&json!({"progress":Progress::default(), "action":{"kind":"reply"}, "next_instruction":value}).to_string(), &crew)?;
        assert!(decision.next_instruction.is_none());
    }
    let decision = Decision::parse(&json!({"progress":Progress::default(), "action":{"kind":"reply"}, "next_instruction":"  제안\u{2028}한 줄\u{0000}  "}).to_string(), &crew)?;
    assert_eq!(decision.next_instruction.as_deref(), Some("제안 한 줄"));
    let mut flow = f.flow.clone();
    flow.source.role = crew.config.orchestrator.clone().unwrap();
    assert_eq!(
        conversation::suggestion(&crew, &flow, &decision).as_deref(),
        Some("제안 한 줄")
    );
    flow.source.role = "worker".into();
    assert!(conversation::suggestion(&crew, &flow, &decision).is_none());
    Ok(())
}

#[test]
fn pull_request_takes_the_url_from_a_copied_pr_object() -> Result<()> {
    let f = CompletedCheck::new()?;
    let crew = f.store.task_crew_revision(f.flow.task_id)?;
    let url = "https://github.com/fixture/project/pull/42";
    for value in [json!(url), json!({"url":url,"number":42,"state":"OPEN"})] {
        let decision = Decision::parse(&json!({"progress":Progress::default(), "action":{"kind":"reply"}, "pull_request":value}).to_string(), &crew)?;
        assert_eq!(decision.pull_request.as_deref(), Some(url));
    }
    for value in [json!(42), json!({"number":42})] {
        let decision = json!({"progress":Progress::default(), "action":{"kind":"reply"}, "pull_request":value});
        assert!(Decision::parse(&decision.to_string(), &crew).is_err());
    }
    Ok(())
}

#[test]
fn lead_names_the_task_once_and_workers_cannot() -> Result<()> {
    let mut f = CompletedCheck::new()?;
    let crew = f.store.task_crew_revision(f.flow.task_id)?;
    let attempt_id = f.store.report(f.flow.task_id)?.attempts[0].attempt.id;
    let title = |value: serde_json::Value| -> Result<Option<String>> {
        let decision =
            json!({"progress":Progress::default(), "action":{"kind":"reply"}, "title":value});
        Ok(Decision::parse(&decision.to_string(), &crew)?.title)
    };
    assert_eq!(
        title(json!("  결제\n 재시도\t정리 "))?.as_deref(),
        Some("결제 재시도 정리")
    );
    assert_eq!(title(json!(42))?, None);
    // Lead sometimes names the field after the context key it was shown.
    let decision =
        json!({"progress":Progress::default(), "action":{"kind":"reply"}, "task_title":"PR 검토"});
    assert_eq!(
        Decision::parse(&decision.to_string(), &crew)?
            .title
            .as_deref(),
        Some("PR 검토")
    );
    assert_eq!(title(json!(" \n "))?, None);
    f.store.db.execute(
        "UPDATE attempts SET data=json_set(data,'$.assignment.role','implementation') WHERE id=?1",
        [attempt_id],
    )?;
    accept_title(&f.store.db, &mut f.flow, attempt_id, Some("Worker title"))?;
    assert_eq!(f.flow.title, None);
    f.store.db.execute(
        "UPDATE attempts SET data=json_set(data,'$.assignment.role','orchestrator') WHERE id=?1",
        [attempt_id],
    )?;
    accept_title(
        &f.store.db,
        &mut f.flow,
        attempt_id,
        Some("결제 재시도 정리"),
    )?;
    accept_title(&f.store.db, &mut f.flow, attempt_id, Some("Renamed"))?;
    assert_eq!(f.flow.title.as_deref(), Some("결제 재시도 정리"));
    Ok(())
}

#[test]
fn next_instruction_is_cleared_when_a_new_execution_is_claimed() -> Result<()> {
    let mut f = CompletedCheck::new()?;
    f.flow.action = Action::Model {
        request: f.flow.source.clone(),
    };
    // An older display value must not survive a new execution, even without a message.
    f.flow.next_instruction = Some("old suggestion".into());
    f.store.claim_workflow(&mut f.flow)?;
    assert!(f.flow.next_instruction.is_none());
    assert!(f
        .store
        .workflow(f.flow.task_id)?
        .unwrap()
        .next_instruction
        .is_none());
    Ok(())
}

#[test]
fn applied_unsent_edits_invalidate_dispatch_and_requeue_latest_text() -> Result<()> {
    let mut f = CompletedCheck::new()?;
    let id = f.flow.task_id;
    f.store.send_message(id, "editable", "old instruction")?;
    f.store
        .send_message(id, "newer", "preserve newer instruction")?;
    f.store.apply_pending_messages(&mut f.flow)?;
    let messages = f.store.user_messages(id, 0, 10)?;
    let message = messages[0].id;
    let newer = messages[1].id;
    f.store.claim_workflow(&mut f.flow)?;
    let stale = f.flow.clone();
    f.store
        .change_pending_message(id, message, "old instruction", Some("new instruction"))?;
    let mut current = f.store.workflow(id)?.unwrap();
    assert!(current.revision > stale.revision && current.active.is_none());
    assert_eq!(f.store.pending_messages(id)?, 1);
    assert!(f.store.claim_workflow(&mut stale.clone()).is_err());
    f.store.apply_pending_messages(&mut current)?;
    let Action::Model { request } = &current.action else {
        unreachable!()
    };
    let (build, _, ids) = prompt(&f.store, &current, request)?;
    let input = build.render(false, None)?.text;
    assert!(input.contains("new instruction") && !input.contains("old instruction"));
    assert_eq!(ids, vec![message, newer]);
    assert!(input.contains("preserve newer instruction"));
    // Admission freezes captured text even before the provider has received it.
    f.store.db.execute(
        "INSERT INTO leases(workspace,task_id,attempt_id) SELECT ?1,?2,max(id) FROM attempts WHERE task_id=?2",
        rusqlite::params![f.store.task(id)?.workspace.to_str(), id],
    )?;
    assert!(f
        .store
        .change_pending_message(id, message, "new instruction", None)
        .is_err());
    // A new queued message was never in that prompt, so remains editable.
    f.store.send_message(id, "later", "queued later")?;
    let later = f.store.user_messages(id, newer, 10)?[0].id;
    f.store
        .change_pending_message(id, later, "queued later", Some("changed later"))?;
    f.store
        .db
        .execute("DELETE FROM leases WHERE task_id=?1", [id])?;
    f.store
        .change_pending_message(id, message, "new instruction", None)?;
    let (build, _, ids) = prompt(&f.store, &f.store.workflow(id)?.unwrap(), request)?;
    let input = build.render(false, None)?.text;
    assert!(!input.contains("new instruction") && !ids.contains(&message));
    Ok(())
}

#[test]
fn question_options_decode_old_decisions_and_preserve_model_recommendations() -> Result<()> {
    let crew = CrewRevision {
        reference: CrewRef { id: 1, revision: 1 },
        config: CrewConfig::new("Question contract")?,
    };
    for action in [
        json!({"kind":"ask","question":"어떻게 진행할까요?"}),
        json!({"kind":"ask","question":"어떻게 진행할까요?","options":[]}),
    ] {
        let decision = parse_action(action.clone(), &crew)?;
        assert!(matches!(decision.action, Action::Ask { ref options, .. } if options.is_empty()));
        let saved: Action = serde_json::from_value(action)?;
        assert!(matches!(saved, Action::Ask { options, .. } if options.is_empty()));
    }
    for count in 2..=4 {
        for recommendation in [None, Some(count - 1)] {
            let options: Vec<_> = (0..count)
                .map(|i| {
                    json!({
                        "label":format!("Choice {i}"), "description":format!("Explanation {i}."),
                        "recommended":recommendation == Some(i)
                    })
                })
                .collect();
            let decision = parse_action(
                json!({"kind":"ask","question":"어떻게 진행할까요?","options":options}),
                &crew,
            )?;
            let Action::Ask { question, options } = &decision.action else {
                unreachable!()
            };
            assert_eq!(question, "어떻게 진행할까요?");
            assert_eq!(options.len(), count);
            assert_eq!(options[0].recommended, recommendation.is_some());
            assert_eq!(
                options[0].label,
                format!("Choice {}", recommendation.unwrap_or(0))
            );
            let expected: Vec<_> = (0..count)
                .filter(|i| Some(*i) != recommendation)
                .map(|i| format!("Choice {i}"))
                .collect();
            assert_eq!(
                options
                    .iter()
                    .filter(|o| !o.recommended)
                    .map(|o| o.label.clone())
                    .collect::<Vec<_>>(),
                expected
            );
            let serialized = serde_json::to_value(&decision)?;
            let reopened: Decision = serde_json::from_value(serialized.clone())?;
            assert_eq!(serde_json::to_value(reopened)?, serialized);
        }
    }
    let option = json!({"label":"Inspect","description":"Review the current result."});
    let other = json!({"label":"Revise","description":"Update the current result."});
    let decision = parse_action(
        json!({"kind":"ask","question":"Next?","options":[option, other]}),
        &crew,
    )?;
    assert!(
        matches!(decision.action, Action::Ask { options, .. } if options.iter().all(|o| !o.recommended))
    );
    for options in [
        json!(null),
        json!({}),
        json!([option]),
        json!([option, other, option, other, option]),
        json!([option, option]),
        json!([{ "label":"Inspect", "description":"First.", "recommended":true },
            { "label":"Revise", "description":"Second.", "recommended":true }]),
        json!([{ "label":"", "description":"Empty name." },other]),
        json!([{ "label":"Inspect", "description":" \t" },other]),
        json!([{ "label":"Inspect\nnow", "description":"Multiline name." },other]),
        json!([{ "label":"Inspect", "description":"Two\nlines." },other]),
        json!([{ "label":"x".repeat(16 * 1024 + 1), "description":"Cannot fit in a reply." },other]),
        json!([{ "label":"Inspect" },other]),
        json!([{ "label":"Inspect", "description":"Wrong type.", "recommended":"true" },other]),
    ] {
        assert!(parse_action(
            json!({"kind":"ask","question":"Next?","options":options}),
            &crew
        )
        .unwrap_err()
        .is::<Rejected>());
    }
    Ok(())
}

#[test]
fn question_options_remain_in_reply_context_after_unsent_edits_and_new_messages() -> Result<()> {
    for edit in [false, true] {
        let mut f = CompletedCheck::new()?;
        let id = f.flow.task_id;
        f.flow.action = Action::Ask {
            question: "Which scope?".into(),
            options: vec![
                QuestionOption {
                    label: "Focused".into(),
                    description: "Inspect only the authentication module.".into(),
                    recommended: true,
                },
                QuestionOption {
                    label: "Full".into(),
                    description: "Inspect every application module.".into(),
                    recommended: false,
                },
            ],
        };
        f.flow.active = None;
        storage::update(&f.store.db, &mut f.flow)?;
        state(&f.store.db, id, TaskState::Waiting)?;
        f.store
            .send_message_at(id, "choice", "Focused", Some(f.flow.revision))?;
        assert!(f.store.apply_pending_messages(&mut f.flow)?);
        if edit {
            let message = f.store.user_messages(id, 0, 10)?[0].id;
            f.store
                .change_pending_message(id, message, "Focused", Some("Full"))?;
        } else {
            f.store
                .send_message(id, "more", "Include the current changes")?;
        }
        f.flow = f.store.workflow(id)?.unwrap();
        assert!(f.store.apply_pending_messages(&mut f.flow)?);
        f.store = Store::open(&f.store.path)?;
        f.flow = f.store.workflow(id)?.unwrap();
        let Action::Model { request } = &f.flow.action else {
            unreachable!()
        };
        let input = prompt(&f.store, &f.flow, request)?
            .0
            .render(false, None)?
            .text;
        assert!(input.contains("Inspect only the authentication module."));
        assert!(input.contains("Inspect every application module."));
        let messages = f.store.message_context(id, f.flow.user_message)?;
        assert_eq!(
            messages["messages"][0]["text"],
            if edit { "Full" } else { "Focused" }
        );
        assert!(messages["messages"][0]["question"]
            .as_str()
            .unwrap()
            .contains("Inspect every application module."));
    }
    Ok(())
}

#[test]
fn a_start_that_missed_the_remote_reaches_the_model_once() -> Result<()> {
    let fixture = CompletedCheck::new()?;
    let task = fixture.store.task(fixture.flow.task_id)?;
    let workspace = GitWorkspace {
        task_id: task.id,
        source: std::path::PathBuf::from("/fixture"),
        directory: task.workspace,
        source_head: "local commit".into(),
        base_branch: Some("main".into()),
        base_reference: Some("refs/heads/main".into()),
        fetch_error: Some("Could not resolve host".into()),
        initial_revision: None,
        phase: GitWorkspacePhase::Ready,
        directory_identity: FileIdentity {
            device: 0,
            inode: 0,
        },
        git_identity: None,
        worktree: None,
        owner_token: "fixture".into(),
    };
    fixture.store.db.execute(
        "INSERT INTO git_workspaces(task_id,data) VALUES(?1,?2)",
        rusqlite::params![task.id, serde_json::to_string(&workspace)?],
    )?;
    let mut request = fixture.flow.source.clone();
    request.purpose = Purpose::Work;
    let (build, _, _) = prompt(&fixture.store, &fixture.flow, &request)?;
    let full = build.render(false, None)?;
    let data: serde_json::Value =
        serde_json::from_str(full.text.split_once("Task data:\n").unwrap().1)?;
    assert_eq!(data["starting_commit"]["source"], "local_fallback");
    assert_eq!(
        data["starting_commit"]["fetch_error"],
        "Could not resolve host"
    );
    // A resumed conversation already holds it.
    let delta = build.render(true, Some(&full.input.held))?;
    assert!(delta
        .input
        .omitted
        .iter()
        .any(|piece| piece == "starting_commit"));
    Ok(())
}

#[test]
fn resumed_conversations_receive_only_changed_pieces() -> Result<()> {
    let fixture = CompletedCheck::new()?;
    let mut request = fixture.flow.source.clone();
    request.purpose = Purpose::Work;
    let (build, _, _) = prompt(&fixture.store, &fixture.flow, &request)?;
    let full = build.render(false, None)?;
    // This fixture is not a Git worktree, so it has no starting_commit.
    let stable: Vec<_> = STABLE_PIECES
        .into_iter()
        .filter(|piece| *piece != "starting_commit")
        .collect();
    assert_eq!(full.input.shape, PromptShape::Full);
    assert_eq!(full.input.held.len(), stable.len() + 1);
    assert!(full.input.omitted.is_empty());
    // A new conversation carries the fixed rules in its session-level
    // instructions, so its message starts with the task data.
    assert!(full.text.starts_with("Task data:\n"));
    assert_eq!(full.input.pieces["rules"], 0);
    let crew = fixture.store.task_crew_revision(fixture.flow.task_id)?;
    assert_eq!(
        full.input.held["rules"],
        digest(
            prompt::session_rules(
                Provider::for_model(&request.model).unwrap(),
                &request.role,
                &crew.config
            )
            .as_bytes()
        )
    );
    // A resumed conversation without recorded digests gets everything,
    // including the rules, since what its session holds is unknown.
    let unknown = build.render(true, None)?;
    assert_eq!(unknown.input.shape, PromptShape::Full);
    assert!(unknown
        .text
        .starts_with("The session instructions this conversation started with no longer apply"));
    assert!(unknown.text.contains("\nExecute the Sitta task"));
    assert_eq!(
        build.render(false, Some(&full.input.held))?.input.shape,
        PromptShape::Full
    );
    let delta = build.render(true, Some(&full.input.held))?;
    assert_eq!(delta.input.shape, PromptShape::Delta);
    assert_eq!(delta.input.omitted, stable);
    assert_eq!(delta.input.held, full.input.held);
    assert!(delta.input.total_bytes < full.input.total_bytes);
    assert!(delta
        .text
        .starts_with("Earlier turns of this conversation already hold handoff.task"));
    let data: serde_json::Value =
        serde_json::from_str(delta.text.split_once("Task data:\n").unwrap().1)?;
    assert!(data.get("workspace_root_entries").is_none());
    assert!(data["handoff"].get("team").is_none() && data["handoff"].get("task").is_none());
    for piece in [
        "execution",
        "handoff.checkpoint",
        "responsibilities",
        "user_messages",
    ] {
        assert!(delta.input.pieces.contains_key(piece), "{piece}");
    }
    // A piece whose digest changed since the conversation last saw it is sent again.
    let mut stale = full.input.held.clone();
    stale.insert("handoff.team".into(), "changed".into());
    let partial = build.render(true, Some(&stale))?;
    assert_eq!(partial.input.shape, PromptShape::Delta);
    assert!(!partial.input.omitted.iter().any(|p| p == "handoff.team"));
    assert!(partial.input.pieces.contains_key("handoff.team"));
    assert_eq!(partial.input.held, full.input.held);
    // The rules are re-sent in full when the conversation's session holds
    // other rules, ahead of the line about the pieces it already holds.
    stale.insert("rules".into(), "changed".into());
    let rules = build.render(true, Some(&stale))?;
    assert!(rules
        .text
        .starts_with("The session instructions this conversation started with no longer apply"));
    assert!(rules.text.contains("\nExecute the Sitta task"));
    assert!(rules.text.contains("still apply"));
    assert_eq!(rules.input.held, full.input.held);
    // Task state alone does not count as a change.
    let mut later = fixture.flow.clone();
    crate::store::state(&fixture.store.db, later.task_id, TaskState::Waiting)?;
    let (waiting, _, _) = prompt(&fixture.store, &later, &request)?;
    assert_eq!(
        waiting.render(true, Some(&full.input.held))?.input.omitted,
        stable
    );
    // A decision repair and a review always receive the full context; the
    // follow-up rules travel with every delta.
    later.decision_repair = Some(DecisionRepair::new(
        None,
        1,
        &Rejected::new(Issue::Format, "fixture"),
        "{}",
    ));
    let (repair, _, _) = prompt(&fixture.store, &later, &request)?;
    let repair = repair.render(true, Some(&full.input.held))?;
    assert_eq!(repair.input.shape, PromptShape::Full);
    assert!(repair.input.decision_repair);
    later.decision_repair = None;
    later.completed_followup = Some(1);
    let (followup, _, _) = prompt(&fixture.store, &later, &request)?;
    let followup = followup.render(true, Some(&full.input.held))?;
    assert_eq!(followup.input.shape, PromptShape::Delta);
    assert!(followup.text.contains("Continue the follow-up as Lead"));
    assert!(followup.text.contains(r#"ACTION may be {"kind":"reply"}"#));
    let mut review = request.clone();
    review.purpose = Purpose::Review;
    let (review, _, _) = prompt(&fixture.store, &later, &review)?;
    assert_eq!(
        review.render(true, Some(&full.input.held))?.input.shape,
        PromptShape::Full
    );
    Ok(())
}
