use super::*;
use tempfile::TempDir;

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
            revision: "fixture".into(),
            models: vec![ModelPolicy {
                model: model.clone(),
                allow_workspace_write: false,
                limits: vec![QuotaLimit {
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
            role: "orchestrator".into(),
            function: None,
            fallback: None,
            alternatives: vec![],
            model: ModelId {
                provider: "fixture".into(),
                account: "local".into(),
                product: "fixture".into(),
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
            model: Preference::Fixed(request.model.clone()),
            effort: Preference::Fixed(request.effort.clone()),
        };
        config.roles[0].kind = RoleKind::Review;
        let configured = store.update_team(team.reference, config)?;
        store.select_task_team(task.id, configured.reference.id)?;
        let mut flow = store.start_workflow(task.id, request.clone())?;
        let command = CommandRequest {
            program: "/usr/bin/true".into(),
            args: vec![],
            directory: ".".into(),
        };
        let attempt_id = finish_fixture_model(&mut store, &mut flow, &request)?;
        let plan = TaskPlan {
            responsibilities: vec![RoleResponsibility {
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
        response: None,
        plan: Some(proposal),
        contribution: Some(Assessment {
            summary: "Inspected new scope".into(),
            evidence: "Compared the empty fixture with the revised scope".into(),
            limitations: vec![],
        }),
        progress: Progress::default(),
        action: Action::Ask {
            question: "Continue?".into(),
        },
    };
    f.store.db.execute_batch("CREATE TRIGGER reject_decision BEFORE UPDATE ON orchestrations BEGIN SELECT RAISE(FAIL,'injected decision save failure'); END;")?;
    let revision = f.flow.revision;
    let events = f.store.events(id)?.len();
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
    f.store.db.execute_batch("DROP TRIGGER reject_decision")?;
    f.store
        .accept_workflow_decision(&mut f.flow, attempt, Some(f.command), decision)?;
    let accepted = f.store.task_plan(id)?.unwrap();
    assert_eq!(accepted.evidence.len(), 1);
    assert_eq!(accepted.evidence[0].attempt_id, attempt);
    assert_eq!(accepted.plan.responsibilities[0].scope, "New fixture scope");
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
        "DROP TABLE user_messages; DROP TABLE publications; DROP TABLE task_trash; DROP TRIGGER task_sequence_insert; DROP TABLE task_sequence; ALTER TABLE timeline_heads DROP COLUMN capture_start_seq; PRAGMA user_version=14;",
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
        response: None,
        plan: None,
        contribution: None,
        progress: Progress::default(),
        action: Action::Ask {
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
fn followup_binding_survives_other_roles_and_legacy_workflows_but_not_team_changes() -> Result<()> {
    for legacy in [false, true] {
        let mut f = CompletedCheck::new()?;
        let id = f.flow.task_id;
        let old = f.store.team_revision(f.flow.team)?;
        let mut config = old.config;
        config.functions.push(crate::TeamFunction {
            id: "clarify".into(),
            name: "Clarify".into(),
            instructions: "Clarify the request when needed.".into(),
            execution: Some(crate::ExecutionOverrides::default()),
        });
        for role in &mut config.roles {
            role.functions.push("clarify".into());
        }
        config.fallbacks = ["saved", "alternative"]
            .into_iter()
            .map(|name| TeamFallback {
                id: name.into(),
                model: f.flow.source.model.clone(),
                effort: Preference::Fixed(f.flow.source.effort.clone()),
            })
            .collect();
        let team = f.store.update_team(old.reference, config)?;
        f.store.select_task_team(id, team.reference.id)?;
        let mut original = f.flow.source.clone();
        original.function = Some("clarify".into());
        original.fallback = Some("saved".into());
        original.alternatives = vec![FallbackChoice {
            id: "alternative".into(),
            effort: original.effort.clone(),
            reason: "configured alternative".into(),
        }];
        f.store
            .replan_workflow(id, original.clone(), "explicit orchestration binding")?;
        f.flow = f.store.workflow(id)?.unwrap();
        let attempt = finish_fixture_model(&mut f.store, &mut f.flow, &original)?;
        let reviewer = ModelRequest::configured(
            &team,
            "verification",
            None,
            "Inspect assigned scope",
            "independent review",
        )?;
        let plan = TaskPlan {
            responsibilities: ["orchestrator", "verification"]
                .into_iter()
                .map(|role| RoleResponsibility {
                    role: role.into(),
                    scope: "inspect fixture".into(),
                    acceptance: "unchanged files".into(),
                })
                .collect(),
            omitted: team
                .config
                .roles
                .iter()
                .filter(|r| r.id != "orchestrator" && r.id != "verification")
                .map(|r| OmittedRole {
                    role: r.id.clone(),
                    reason: "outside fixture scope".into(),
                })
                .collect(),
            reason: "assign review".into(),
        };
        f.store.accept_workflow_decision(
            &mut f.flow,
            attempt,
            Some(f.command),
            Decision {
                response: None,
                plan: Some(plan),
                contribution: None,
                progress: Progress::default(),
                action: Action::Model {
                    request: reviewer.clone(),
                },
            },
        )?;
        // Match the real model dispatch: source becomes the executing role.
        f.flow.source = reviewer.clone();
        let attempt = finish_fixture_model(&mut f.store, &mut f.flow, &reviewer)?;
        f.store.accept_workflow_decision(
            &mut f.flow,
            attempt,
            Some(f.command),
            Decision {
                response: None,
                plan: None,
                contribution: None,
                progress: Progress::default(),
                action: Action::Ask {
                    question: "Continue?".into(),
                },
            },
        )?;
        if legacy {
            f.store.db.execute_batch(
                "UPDATE orchestrations SET data=json_remove(data,'$.orchestration_request')",
            )?;
        }
        f.store = Store::open(&f.store.path)?;
        f.flow = f.store.workflow(id)?.unwrap();
        f.store
            .send_message(id, "followup", "Inspect the new case")?;
        assert!(f.store.apply_pending_messages(&mut f.flow)?);
        let Action::Model { request } = &f.flow.action else {
            panic!("missing follow-up request")
        };
        assert_eq!(request.role, "orchestrator");
        assert_eq!(request.function, original.function);
        assert_eq!(request.fallback, original.fallback);
        assert_eq!(request.alternatives.len(), if legacy { 0 } else { 1 });
        if !legacy {
            assert_eq!(request.alternatives[0].id, "alternative");
        }
        // A newly selected team must never inherit the old execution binding.
        let mut config = team.config;
        let mut model = original.model;
        model.model = "new-team-model".into();
        config.preferences.model = Preference::Fixed(model.clone());
        let changed = f.store.update_team(team.reference, config)?;
        f.store.select_task_team(id, changed.reference.id)?;
        f.store
            .send_message(id, "new-team", "Use the selected team's configuration")?;
        assert!(f.store.apply_pending_messages(&mut f.flow)?);
        let Action::Model { request } = &f.flow.action else {
            panic!("missing new-team request")
        };
        assert_eq!(request.model, model);
        assert!(request.function.is_none());
        assert!(request.fallback.is_none());
        assert!(request.alternatives.is_empty());
    }
    Ok(())
}

#[test]
fn completed_followup_preserves_proof_only_for_publish_reply_and_questions() -> Result<()> {
    for action in [
        Action::Publish {
            request: PublicationRequest {
                remote: "origin".into(),
                base: "main".into(),
                commit_message: "feat: finish task".into(),
                title: "Finish task".into(),
                body: "Verified result".into(),
            },
        },
        Action::Reply,
        Action::Ask {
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
        assert_eq!(request.purpose, Purpose::FollowUp);
        assert!(!request.assignment(f.flow.team).writes_workspace);
        let (input_command, _) = f.store.last_workflow_command(id)?;
        let attempt = finish_fixture_model(&mut f.store, &mut f.flow, &request)?;
        assert_eq!(serde_json::to_value(f.store.task_plan(id)?)?, proof);
        let waiting = matches!(action, Action::Ask { .. });
        f.store.accept_workflow_decision(
            &mut f.flow,
            attempt,
            input_command,
            Decision {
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
fn cancelling_publication_also_cancels_queued_intent_before_any_record_exists() -> Result<()> {
    let mut f = CompletedCheck::new()?;
    let id = f.flow.task_id;
    f.store
        .complete_workflow(&mut f.flow, storage::Evidence::Commands(&[f.command]))?;
    f.store.send_message(id, "publish", "Publish this result")?;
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
            response: None,
            plan: None,
            contribution: None,
            progress: Progress::default(),
            action: Action::Publish {
                request: PublicationRequest {
                    remote: "origin".into(),
                    base: "main".into(),
                    commit_message: "feat: deliver".into(),
                    title: "Deliver".into(),
                    body: String::new(),
                },
            },
        },
    )?;
    f.store
        .send_message(id, "queued", "Change the destination")?;
    let stale_revision = f.flow.revision;
    f.store.cancel_task(id)?;
    assert!(super::publication::check_revision(&f.store.db, id, stale_revision).is_err());
    assert_eq!(f.store.user_messages(id, 0, 10)?[1].status, "cancelled");
    assert_eq!(f.store.pending_messages(id)?, 0);
    assert_eq!(f.store.task(id)?.state, TaskState::Completed);
    f.flow = f.store.workflow(id)?.unwrap();
    assert!(!f.store.apply_pending_messages(&mut f.flow)?);
    Ok(())
}
