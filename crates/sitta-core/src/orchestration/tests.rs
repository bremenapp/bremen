use super::*;
use tempfile::TempDir;

fn parse_action(action: serde_json::Value, team: &ExecutionSnapshot) -> Result<Decision> {
    Decision::parse(
        &json!({"progress":Progress::default(),"action":action}).to_string(),
        team,
    )
}

#[test]
fn role_proposals_resolve_check_branches_and_validate_legacy_execution() -> Result<()> {
    let mut config = ExecutionConfig::new("Proposals")?;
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
    let team = ExecutionSnapshot {
        reference: ExecutionRef { id: 1, revision: 1 },
        config,
    };
    let work = json!({"role":"implementation","function":null,"purpose":"work","instructions":"Repair the failure","reason":"Failed check"});
    let review = json!({"role":"verification","purpose":"review","instructions":"Inspect independently","reason":"Verify repair"});
    let action = json!({"kind":"check","commands":[{"program":"/usr/bin/true","args":[],"directory":"."}],
        "on_failure":work,"on_success":review});
    let decision = parse_action(action.clone(), &team)?;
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
        serde_json::to_value(Decision::parse(&saved.to_string(), &team)?)?,
        saved
    );
    // Purpose remains a per-call model choice even for resumed legacy replies.
    for purpose in [Purpose::Work, Purpose::ReadOnly, Purpose::Review] {
        for mut proposal in [action.clone(), saved["action"].clone()] {
            proposal["on_success"]["purpose"] = serde_json::to_value(purpose)?;
            let Action::Check { on_success, .. } = parse_action(proposal, &team)?.action else {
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
    assert!(parse_action(missing, &team).unwrap_err().is::<Rejected>());
    let mut historical = team.clone();
    historical.config.permission_contract = PermissionContract::LegacyRoles;
    historical
        .config
        .roles
        .iter_mut()
        .find(|r| r.id == "verification")
        .unwrap()
        .kind = Some(RoleKind::Review);
    for mut proposal in [action.clone(), saved["action"].clone()] {
        parse_action(proposal.clone(), &historical)?;
        proposal["on_success"]["purpose"] = json!("work");
        assert!(parse_action(proposal, &historical).is_err());
    }
    let mut optional = action.clone();
    optional.as_object_mut().unwrap().remove("on_success");
    assert!(matches!(
        parse_action(optional, &team)?.action,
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
            let error = Decision::parse(&legacy.to_string(), &team).unwrap_err();
            assert!(
                !error.is::<Rejected>(),
                "execution drift must not trigger content repair"
            );
            let mut partial = action.clone();
            partial[slot][field] = value;
            assert!(parse_action(partial, &team).is_err());
        }
        let mut unknown = action.clone();
        unknown[slot]["role"] = json!("outside-team");
        assert!(parse_action(unknown, &team).is_err());
        let mut disabled = action.clone();
        disabled[slot]["function"] = json!("disabled");
        assert!(parse_action(disabled, &team).is_err());
    }
    for field in ["fallback", "alternatives", "writes_workspace"] {
        let mut invalid = work.clone();
        invalid[field] = json!(true);
        assert!(parse_action(json!({"kind":"model","request":invalid}), &team).is_err());
    }
    Ok(())
}

#[test]
fn role_proposals_preserve_instructions_and_resolve_saved_execution() -> Result<()> {
    let mut config = ExecutionConfig::new("Prompt team")?;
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
        ExecutionFunction {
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
        ExecutionFunction {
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
    let team = ExecutionSnapshot {
        reference: ExecutionRef {
            id: 42,
            revision: 3,
        },
        config,
    };
    let context = prompt_team(&team);
    assert_eq!(context["instructions"], team.config.instructions);
    assert_eq!(context["orchestrator"], "orchestrator");
    assert_eq!(context["permission_contract"], "per_call");
    for (index, role) in team.config.roles.iter().enumerate() {
        let projected = &context["roles"][index];
        assert_eq!(projected["id"], role.id);
        assert_eq!(projected["instructions"], role.instructions);
        assert_eq!(projected["kind"], serde_json::to_value(role.kind)?);
        assert_eq!(projected["required"], role.required);
        for function in std::iter::once(None).chain(role.functions.iter().filter_map(|id| {
            team.config
                .functions
                .iter()
                .find(|f| &f.id == id)
                .filter(|f| f.execution.is_some())
                .map(|_| Some(id.as_str()))
        })) {
            let expected = ModelRequest::configured(&team, &role.id, function, "work", "test")?;
            let decision = parse_action(
                json!({"kind":"model","request":{
                    "role":role.id,"function":function,"purpose":expected.purpose,"instructions":"work","reason":"test"
                }}),
                &team,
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
    for (index, function) in team.config.functions.iter().enumerate() {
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
    let mut config = ExecutionConfig::new("Legacy team")?;
    config.roles[0].required = true;
    config.roles[0].functions = vec!["legacy".into()];
    config.functions = vec![ExecutionFunction {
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
    let mut team = ExecutionSnapshot {
        reference: ExecutionRef { id: 1, revision: 1 },
        config,
    };
    let context = prompt_team(&team);
    assert_eq!(
        context["roles"].as_array().unwrap().len(),
        team.config.roles.len()
    );
    assert_eq!(context["roles"][0]["required"], true);
    assert!(context["roles"][0]["unavailable"].is_string());
    assert!(context["roles"][0]["functions"][0]["unavailable"].is_null());
    let action = json!({"kind":"model","request":{
        "role":"orchestrator","function":"legacy","purpose":"work","instructions":"work","reason":"test"
    }});
    let Action::Model { request } = parse_action(action.clone(), &team)?.action else {
        unreachable!()
    };
    assert_eq!(request.model.model, "configured");
    assert_eq!(request.effort, Effort::ModelDefined);
    let mut primary = action.clone();
    primary["request"]["function"] = serde_json::Value::Null;
    assert!(parse_action(primary, &team).is_err());
    team.config.roles[0].effort_requires_selection = true;
    let blocked = prompt_team(&team);
    assert!(blocked["roles"][0]["functions"][0]["unavailable"].is_string());
    assert!(parse_action(action, &team).is_err());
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
        request.assignment(flow.team),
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
        let team = store.default_team()?;
        let mut config = team.config;
        config.preferences = ExecutionPreferences {
            speed: Default::default(),
            model: Preference::Fixed(request.model.clone()),
            effort: Preference::Fixed(request.effort.clone()),
        };
        config.roles[0].definition = None;
        config.roles[0].inherits_role_model = false;
        config.roles[0].inherits_role_effort = false;
        config.roles[0].execution = ExecutionOverrides::default();
        let configured = store.update_team(team.reference, config)?;
        let task = store.create_task_with_team(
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
                requires_review: true,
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
    let (text, command, message_ids) = prompt(&fixture.store, &fixture.flow, request)?;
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
    let (followup, _, _) = prompt(&fixture.store, &fixture.flow, &fixture.flow.source)?;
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
fn v14_followup_migration_keeps_existing_workflow_and_history() -> Result<()> {
    let mut f = CompletedCheck::new()?;
    let id = f.flow.task_id;
    let original = serde_json::to_value(f.store.workflow(id)?)?;
    let events: i64 = f.store.db.query_row(
        "SELECT count(*) FROM timeline_entries WHERE task_id=?1",
        [id],
        |r| r.get(0),
    )?;
    f.store.db.execute_batch(
        "ALTER TABLE tasks DROP COLUMN observed_cleanup; ALTER TABLE tasks DROP COLUMN initial_delivery; DROP INDEX IF EXISTS timeline_chapters; DROP TABLE IF EXISTS task_model_changes; DROP TABLE IF EXISTS task_limits; DROP TABLE IF EXISTS team_roles; DROP TABLE IF EXISTS role_revisions; DROP TABLE IF EXISTS roles; DROP TABLE user_messages; DROP TABLE publications; DROP TABLE task_trash; DROP TRIGGER task_sequence_insert; DROP TABLE task_sequence; ALTER TABLE timeline_heads DROP COLUMN capture_start_seq; DROP TABLE IF EXISTS workspace_files; DROP TABLE IF EXISTS workspace_texts; DROP TABLE IF EXISTS workspace_baselines; PRAGMA user_version=14;",
    )?;
    f.store = Store::open(&f.store.path)?;
    assert_eq!(serde_json::to_value(f.store.workflow(id)?)?, original);
    assert_eq!(
        f.store.db.query_row(
            "SELECT count(*) FROM timeline_entries WHERE task_id=?1",
            [id],
            |r| r.get::<_, i64>(0)
        )?,
        events
    );
    assert_eq!(f.store.pending_messages(id)?, 0);
    f.store
        .send_message(id, "first-new-message", "Inspect the next requirement")?;
    assert!(f.store.apply_pending_messages(&mut f.flow)?);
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
        assert!(request.assignment(f.flow.team).writes_workspace);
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
        ("google", "antigravity-cli", "run_command"),
    ] {
        request.model.provider = provider.into();
        request.model.product = product.into();
        let (text, _, _) = prompt(&fixture.store, &fixture.flow, &request)?;
        assert!(text.contains(expected));
        assert!(!text.contains("Do not invoke native shell"));
        if provider == "google" {
            assert!(text.contains("sitta-reader"));
            assert!(text.contains("Cwd"));
            assert!(text.contains("manage_task"));
        }
        request.model.product = "unsupported-product".into();
        assert!(prompt(&fixture.store, &fixture.flow, &request).is_err());
    }
    Ok(())
}

#[test]
fn historical_lead_adoption_recovers_function_binding_from_source_or_attempt() -> Result<()> {
    for (use_source, stale_bootstrap, new_message) in [true, false].into_iter().flat_map(|source| {
        [true, false].into_iter().flat_map(move |bootstrap| {
            [true, false].map(move |message| (source, bootstrap, message))
        })
    }) {
        let mut f = CompletedCheck::new()?;
        let mut team = f.store.task_execution_snapshot(f.flow.task_id)?;
        let lead = team.config.orchestrator.clone().unwrap();
        let mut model = f.flow.source.model.clone();
        model.model = "historical-function-model".into();
        team.config.functions.push(ExecutionFunction {
            id: "historical-function".into(),
            name: "Historical function".into(),
            instructions: "Inspect the assigned results".into(),
            execution: Some(ExecutionOverrides {
                speed: Default::default(),
                model: Some(Preference::Fixed(model.clone())),
                effort: Some(Preference::Fixed(Effort::ModelDefined)),
            }),
        });
        team.config
            .roles
            .iter_mut()
            .find(|r| r.id == lead)
            .unwrap()
            .functions
            .push("historical-function".into());
        let worker = team
            .config
            .roles
            .iter_mut()
            .find(|r| r.id == "implementation")
            .unwrap();
        worker.execution = ExecutionOverrides {
            speed: Default::default(),
            model: Some(Preference::Fixed(f.flow.source.model.clone())),
            effort: Some(Preference::Fixed(f.flow.source.effort.clone())),
        };
        let raw = serde_json::to_string(&team.config)?;
        f.store.db.execute(
            "UPDATE team_revisions SET data=?3 WHERE team_id=?1 AND revision=?2",
            rusqlite::params![team.reference.id, team.reference.revision, raw],
        )?;
        let report = f.store.report(f.flow.task_id)?;
        let mut attempt = report.attempts[0].attempt.clone();
        attempt.assignment.team.as_mut().unwrap().function = Some("historical-function".into());
        attempt.assignment.model = model.clone();
        // The original lead was a review call; recovering its binding must not
        // silently broaden it to Work when the newer bootstrap field is absent.
        f.store.db.execute(
            "UPDATE attempts SET data=?2 WHERE id=?1",
            rusqlite::params![attempt.id, serde_json::to_string(&attempt)?],
        )?;
        f.flow.contract = 1;
        f.flow.active = None;
        // Contract 1 retained its initial bootstrap even after a later lead
        // call changed purpose or function. A present field may still be stale.
        f.flow.orchestration_request = if stale_bootstrap {
            let mut bootstrap = f.flow.source.clone();
            bootstrap.purpose = Purpose::Work;
            Some(bootstrap)
        } else {
            None
        };
        f.flow.source = ModelRequest::configured(
            &team,
            &lead,
            Some("historical-function"),
            "inspect",
            "fixture",
        )?;
        f.flow.source.purpose = Purpose::Review;
        if !use_source {
            f.flow.source.role = "implementation".into();
        }
        f.store.save_workflow(&mut f.flow)?;
        if new_message {
            // A new message is applied before legacy adoption in advance_at.
            // It must recover the same latest function, not the old bootstrap.
            f.store
                .send_message(f.flow.task_id, "resume", "Continue the requested scope")?;
            assert!(f.store.apply_pending_messages(&mut f.flow)?);
        } else {
            f.store.adopt_lead_contract(&mut f.flow)?;
        }
        let Action::Model { request } = &f.flow.action else {
            unreachable!()
        };
        assert_eq!(request.role, lead);
        assert_eq!(request.function.as_deref(), Some("historical-function"));
        assert_eq!(request.model, model);
        assert_eq!(request.effort, Effort::ModelDefined);
        assert_eq!(
            request.purpose,
            if new_message {
                Purpose::Work
            } else {
                Purpose::Review
            }
        );
        // Explicit recovery can intentionally select the configured primary
        // lead call instead of the old function binding, with new instructions.
        f.flow.contract = 1;
        f.store.save_workflow(&mut f.flow)?;
        let requested = ModelRequest::configured(
            &team,
            &lead,
            None,
            "Inspect the newly requested scope",
            "explicit recovery",
        )?;
        f.store
            .replan_workflow(f.flow.task_id, requested.clone(), "user changed the scope")?;
        f.flow = f.store.workflow(f.flow.task_id)?.unwrap();
        let Action::Model { request } = &f.flow.action else {
            unreachable!()
        };
        assert_eq!(
            serde_json::to_value(request)?,
            serde_json::to_value(requested)?
        );
        // A specialist recovery proposal instead goes to the lead without
        // losing the exact requested scope or being dispatched directly.
        f.flow.contract = 1;
        f.store.save_workflow(&mut f.flow)?;
        let worker = ModelRequest::configured(
            &team,
            "implementation",
            None,
            "Repair only the newly reported endpoint",
            "explicit worker proposal",
        )?;
        f.store
            .replan_workflow(f.flow.task_id, worker, "inspect before repair")?;
        f.flow = f.store.workflow(f.flow.task_id)?.unwrap();
        let Action::Model { request } = &f.flow.action else {
            unreachable!()
        };
        assert_eq!(request.role, lead);
        assert!(f
            .flow
            .feedback
            .contains("Repair only the newly reported endpoint"));
        assert!(f.flow.feedback.contains("not yet executed"));

        assert_eq!(
            f.store.db.query_row(
                "SELECT data FROM team_revisions WHERE team_id=?1 AND revision=?2",
                rusqlite::params![team.reference.id, team.reference.revision],
                |r| r.get::<_, String>(0)
            )?,
            raw
        );
    }
    Ok(())
}

#[test]
fn historical_completed_followup_adoption_preserves_purpose_and_proof() -> Result<()> {
    let mut f = CompletedCheck::new()?;
    let id = f.flow.task_id;
    f.store
        .complete_workflow(&mut f.flow, storage::Evidence::Commands(&[f.command]))?;
    let original = f.flow.verification;
    let proof = serde_json::to_value(f.store.task_plan(id)?)?;
    f.store
        .send_message(id, "followup", "Explain the completed result")?;
    f.store.apply_pending_messages(&mut f.flow)?;
    let Action::Model { request } = f.flow.action.clone() else {
        unreachable!()
    };
    let (input_command, _) = f.store.last_workflow_command(id)?;
    let attempt = finish_fixture_model(&mut f.store, &mut f.flow, &request)?;
    f.store.accept_workflow_decision(
        &mut f.flow,
        attempt,
        input_command,
        Decision {
            next_instruction: None,
            notes: vec![],
            pull_request: None,
            response: None,
            plan: None,
            contribution: None,
            progress: Progress::default(),
            action: Action::Ask {
                options: Vec::new(),
                question: "Which part?".into(),
            },
        },
    )?;
    f.flow.contract = 1;
    f.store.save_workflow(&mut f.flow)?;
    f.store.adopt_lead_contract(&mut f.flow)?;
    let Action::Model { request } = f.flow.action.clone() else {
        unreachable!()
    };
    assert_eq!(request.purpose, Purpose::Work);
    assert_eq!(f.flow.verification, original);
    assert_eq!(f.flow.completed_followup, original);
    let attempt = finish_fixture_model(&mut f.store, &mut f.flow, &request)?;
    f.store.accept_workflow_decision(
        &mut f.flow,
        attempt,
        input_command,
        Decision {
            next_instruction: None,
            notes: vec![],
            pull_request: None,
            response: Some("The result remains verified".into()),
            plan: None,
            contribution: None,
            progress: Progress::default(),
            action: Action::Reply,
        },
    )?;
    assert_eq!(f.store.task(id)?.state, TaskState::Completed);
    assert_eq!(f.flow.verification, original);
    assert_eq!(serde_json::to_value(f.store.task_plan(id)?)?, proof);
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
    f.flow.contract = 1;
    f.store.save_workflow(&mut f.flow)?;
    let team = f.store.task_execution_snapshot(id)?;
    let work = ModelRequest::configured(
        &team,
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
        item_id: "pr".into(),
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
fn pr_observation_requires_complete_error_free_output_from_the_selected_lead_attempt() -> Result<()>
{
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
        "foreign_attempt",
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
        if case == "worker" {
            f.store.db.execute("UPDATE attempts SET data=json_set(data,'$.assignment.role','implementation') WHERE id=?1", [attempt_id])?;
        }
        let selected = if case == "foreign_attempt" {
            finish_fixture_model(&mut f.store, &mut f.flow, &request)?
        } else {
            attempt_id
        };
        let result =
            crate::publication::accept_observation(&f.store.db, &mut f.flow, selected, Some(url));
        if matches!(case, "valid" | "unknown_exit") {
            result?;
            assert_eq!(f.flow.pull_request.as_ref().unwrap().tool_id, tool_id);
            assert_eq!(f.flow.pull_request.as_ref().unwrap().pr.state, "open");
            crate::publication::accept_observation(&f.store.db, &mut f.flow, selected, None)?;
            assert!(
                f.flow.pull_request.is_some(),
                "omission preserves the last observation"
            );
        } else {
            assert!(result.is_err(), "{case}");
            assert!(f.flow.pull_request.is_none(), "{case}");
        }
    }
    Ok(())
}

#[test]
fn completed_followup_cannot_bypass_review_after_a_failed_native_tool() -> Result<()> {
    let mut f = CompletedCheck::new()?;
    let id = f.flow.task_id;
    f.store
        .complete_workflow(&mut f.flow, storage::Evidence::Commands(&[f.command]))?;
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

#[test]
fn legacy_completed_publish_is_readable_but_resumes_through_the_lead() -> Result<()> {
    let mut f = CompletedCheck::new()?;
    let id = f.flow.task_id;
    f.store
        .complete_workflow(&mut f.flow, storage::Evidence::Commands(&[f.command]))?;
    let proof = f.flow.verification;
    f.flow.contract = 2;
    f.flow.action = Action::Publish {
        request: PublicationRequest {
            remote: "origin".into(),
            base: "main".into(),
            commit_message: "feat: result".into(),
            title: "Result".into(),
            body: "Verified".into(),
        },
    };
    // Simulate an intact v26 record, without invoking a retired executor.
    f.store.db.execute(
        "UPDATE orchestrations SET data=?2 WHERE task_id=?1",
        rusqlite::params![id, encode(&f.flow)?],
    )?;
    f.store
        .db
        .execute_batch("ALTER TABLE tasks DROP COLUMN observed_cleanup;")?;
    f.store.db.pragma_update(None, "user_version", 26)?;
    let path = f.store.path.clone();
    f.store = Store::open(&path)?;
    f.flow = f.store.workflow(id)?.unwrap();
    assert!(matches!(f.flow.action, Action::Publish { .. }));
    assert_eq!(f.store.task(id)?.state, TaskState::Completed);
    assert!(Decision::parse(
        &json!({"progress":Progress::default(),"action":f.flow.action}).to_string(),
        &f.store.task_execution_snapshot(id)?
    )
    .unwrap_err()
    .is::<Rejected>());
    assert_cancelled_legacy_publish_stays_completed(&mut f)?;
    f.flow = f.store.workflow(id)?.unwrap();
    f.store.adopt_lead_contract(&mut f.flow)?;
    let Action::Model { request } = &f.flow.action else {
        unreachable!()
    };
    assert_eq!(request.purpose, Purpose::Work);
    assert_eq!(f.flow.verification, proof);
    assert_eq!(f.flow.completed_followup, proof);
    assert_eq!(f.flow.contract, 3);
    assert_eq!(f.store.task(id)?.state, TaskState::Waiting);
    assert_eq!(f.store.commands(id)?.len(), 1);
    assert!(f.store.publications(id)?.is_empty());
    Ok(())
}

fn assert_cancelled_legacy_publish_stays_completed(f: &mut CompletedCheck) -> Result<()> {
    struct CancelledHost;
    impl Host for CancelledHost {
        fn command_permission(&mut self, _: &CommandRequest) -> Result<Option<CommandPermission>> {
            panic!("cancelled migration must not request command permission")
        }
        fn command_stop(&mut self, _: &CommandRun) -> Result<CommandStop> {
            panic!("migration must not infer writer cleanup")
        }
        fn cancelled(&mut self, _: Active) -> Result<bool> {
            Ok(true)
        }
    }
    let id = f.flow.task_id;
    let before = f.store.report(id)?.attempts.len();
    let proof = f.flow.verification;
    let status = advance(
        &mut f.store,
        id,
        &[],
        &[],
        &Policy {
            account_credits: Default::default(),
            revision: "cancelled-migration".into(),
            models: vec![],
        },
        &mut CancelledHost,
    )?;
    assert_eq!(status, Status::Interrupted);
    assert_eq!(f.store.task(id)?.state, TaskState::Completed);
    let saved = f.store.workflow(id)?.unwrap();
    assert!(matches!(saved.action, Action::Publish { .. }));
    assert_eq!(saved.verification, proof);
    assert_eq!(f.store.report(id)?.attempts.len(), before);
    Ok(())
}

#[test]
fn historical_publication_cancel_preserves_unknown_writer_lease_until_fresh_cleanup() -> Result<()>
{
    let mut f = CompletedCheck::new()?;
    let id = f.flow.task_id;
    f.store
        .complete_workflow(&mut f.flow, storage::Evidence::Commands(&[f.command]))?;
    let task = f.store.task(id)?;
    let revision = latest_checkpoint(&f.store.db, id)?
        .unwrap()
        .workspace_revision;
    let value = GitPublication {
        id: 1,
        task_id: id,
        verification_id: f.flow.verification.unwrap(),
        request: PublicationRequest {
            remote: "origin".into(),
            base: "main".into(),
            commit_message: "result".into(),
            title: "result".into(),
            body: String::new(),
        },
        review: GitDeliveryStatus {
            task_id: id,
            workspace: task.workspace,
            task_branch: "task".into(),
            branch: Some("task".into()),
            head_commit: "a".repeat(40),
            baseline_commit: "a".repeat(40),
            workspace_revision: revision,
            git_revision: "historical".into(),
            changes: vec![],
            operation_in_progress: false,
        },
        tree: "b".repeat(40),
        remote_url: "https://github.com/fixture/project.git".into(),
        repository: "fixture/project".into(),
        commit: None,
        committed_review: None,
        pull_request: None,
        cancelled: false,
        last_error: None,
        permission: None,
    };
    f.store.db.execute(
        "INSERT INTO publications(id,task_id,verification_id,data) VALUES(?1,?2,?3,?4)",
        rusqlite::params![value.id, id, value.verification_id, encode(&value)?],
    )?;
    // A saved publication whose local process stopped but external writers were
    // never confirmed. Migration must not infer cleanup from process exit.
    let mut run = f.store.command(f.command)?;
    run.publication = Some(PublicationCommand {
        publication_id: value.id,
        step: PublicationStep::Push,
    });
    run.stop.as_mut().unwrap().external_writers_stopped = false;
    f.store.db.execute(
        "UPDATE commands SET data=?2 WHERE id=?1",
        rusqlite::params![run.id, encode(&run)?],
    )?;
    f.store.db.execute(
        "INSERT INTO command_leases(workspace,task_id,command_id) VALUES(?1,?2,?3)",
        rusqlite::params![run.working_directory.to_str(), id, run.id],
    )?;
    f.flow.action = Action::Publish {
        request: value.request,
    };
    f.flow.publication = Some(value.id);
    f.store.db.execute(
        "UPDATE orchestrations SET data=?2 WHERE task_id=?1",
        rusqlite::params![id, encode(&f.flow)?],
    )?;
    f.store
        .db
        .execute_batch("ALTER TABLE tasks DROP COLUMN observed_cleanup;")?;
    f.store.db.pragma_update(None, "user_version", 26)?;
    let path = f.store.path.clone();
    f.store = Store::open(&path)?;
    assert_eq!(f.store.publications(id)?.len(), 1);
    f.store.cancel_publication(value.id)?;
    assert!(f.store.publication(value.id)?.cancelled);
    assert_eq!(
        f.store.command(run.id)?.stop_requested,
        Some(Outcome::Cancelled)
    );
    assert!(workspace_free(&f.store.db, &f.store.task(id)?.workspace).is_err());
    assert!(f.store.adopt_lead_contract(&mut f.flow).is_err());
    let mut stop = run.stop.unwrap();
    stop.external_writers_stopped = true;
    stop.detail = "fresh fixture cleanup receipt".into();
    f.store.finish_command(run.id, Outcome::Succeeded, stop)?;
    workspace_free(&f.store.db, &f.store.task(id)?.workspace)?;
    assert_eq!(f.store.command(run.id)?.outcome, Some(Outcome::Cancelled));
    assert!(f.store.publication(value.id)?.cancelled);
    assert_cancelled_legacy_publish_stays_completed(&mut f)?;
    Ok(())
}

#[test]
fn legacy_review_lead_stays_read_only_for_completed_followup() -> Result<()> {
    let mut f = CompletedCheck::new()?;
    let id = f.flow.task_id;
    f.store
        .complete_workflow(&mut f.flow, storage::Evidence::Commands(&[f.command]))?;
    let mut team = f.store.task_execution_snapshot(id)?;
    team.config.permission_contract = PermissionContract::LegacyRoles;
    team.config
        .roles
        .iter_mut()
        .find(|r| r.id == "orchestrator")
        .unwrap()
        .kind = Some(RoleKind::Review);
    f.store.db.execute(
        "UPDATE team_revisions SET data=?3 WHERE team_id=?1 AND revision=?2",
        rusqlite::params![
            team.reference.id,
            team.reference.revision,
            encode(&team.config)?
        ],
    )?;
    f.store
        .send_message(id, "explain", "Explain the completed result")?;
    f.store.apply_pending_messages(&mut f.flow)?;
    let Action::Model { request } = f.flow.action.clone() else {
        unreachable!()
    };
    assert_eq!(request.purpose, Purpose::Review);
    assert!(!request.assignment(f.flow.team).writes_workspace);
    let attempt = finish_fixture_model(&mut f.store, &mut f.flow, &request)?;
    f.store.accept_workflow_decision(
        &mut f.flow,
        attempt,
        Some(f.command),
        Decision {
            next_instruction: None,
            notes: vec![],
            pull_request: None,
            response: Some("The saved result remains unchanged".into()),
            plan: None,
            contribution: None,
            progress: Progress::default(),
            action: Action::Reply,
        },
    )?;
    assert_eq!(f.store.task(id)?.state, TaskState::Completed);
    assert_eq!(f.store.task_execution_snapshot(id)?.config, team.config);
    Ok(())
}

mod shared_notes;

#[test]
fn computer_use_is_visible_to_lead_but_cannot_be_dispatched() -> Result<()> {
    let mut config = ExecutionConfig::starter("All roles".into(), true)?;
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
        let team = ExecutionSnapshot {
            reference: ExecutionRef { id: 1, revision: 1 },
            config: config.clone(),
        };
        let context = prompt_team(&team);
        assert!(context["roles"][4]["unavailable"]
            .as_str()
            .unwrap()
            .contains("Computer Use"));
        assert!(context["roles"][0]["unavailable"].is_null());
        for purpose in ["work", "read_only", "review"] {
            let action = json!({"kind":"model","request":{"role":"computer_use", "function":null,
                "purpose":purpose,"instructions":"Check the running app","reason":"Needs the screen"}});
            assert!(parse_action(action, &team)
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
    let team = f.store.task_execution_snapshot(f.flow.task_id)?;
    for value in [
        json!(false),
        json!({"execute":"anything"}),
        json!(["suggestion"]),
        json!(" \n\t"),
    ] {
        let decision = Decision::parse(&json!({"progress":Progress::default(), "action":{"kind":"reply"}, "next_instruction":value}).to_string(), &team)?;
        assert!(decision.next_instruction.is_none());
    }
    let decision = Decision::parse(&json!({"progress":Progress::default(), "action":{"kind":"reply"}, "next_instruction":"  제안\u{2028}한 줄\u{0000}  "}).to_string(), &team)?;
    assert_eq!(decision.next_instruction.as_deref(), Some("제안 한 줄"));
    let mut flow = f.flow.clone();
    flow.source.role = team.config.orchestrator.clone().unwrap();
    assert_eq!(
        conversation::suggestion(&team, &flow, &decision).as_deref(),
        Some("제안 한 줄")
    );
    flow.source.role = "worker".into();
    assert!(conversation::suggestion(&team, &flow, &decision).is_none());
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
    let (input, _, ids) = prompt(&f.store, &current, request)?;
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
    let (input, _, ids) = prompt(&f.store, &f.store.workflow(id)?.unwrap(), request)?;
    assert!(!input.contains("new instruction") && !ids.contains(&message));
    Ok(())
}

#[test]
fn question_options_decode_old_decisions_and_preserve_model_recommendations() -> Result<()> {
    let team = ExecutionSnapshot {
        reference: ExecutionRef { id: 1, revision: 1 },
        config: ExecutionConfig::new("Question contract")?,
    };
    for action in [
        json!({"kind":"ask","question":"어떻게 진행할까요?"}),
        json!({"kind":"ask","question":"어떻게 진행할까요?","options":[]}),
    ] {
        let decision = parse_action(action.clone(), &team)?;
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
                &team,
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
        &team,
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
            &team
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
        let (input, _, _) = prompt(&f.store, &f.flow, request)?;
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
