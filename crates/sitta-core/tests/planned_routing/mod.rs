use super::*;
use lead_supervision::{complete, next_role};

fn boot(
    finish: PlanFinish,
    checks: bool,
) -> Result<(
    Project,
    Models,
    flow::ModelRequest,
    flow::ModelRequest,
    flow::ModelRequest,
)> {
    boot_with_function(finish, checks, false)
}

fn boot_with_function(
    finish: PlanFinish,
    checks: bool,
    reviewer_function: bool,
) -> Result<(
    Project,
    Models,
    flow::ModelRequest,
    flow::ModelRequest,
    flow::ModelRequest,
)> {
    let mut p = Project::new()?;
    let models = setup(&mut p, &[Provider::Codex])?;
    let lead = request(
        &models.catalog,
        Provider::Codex,
        "orchestrator",
        Purpose::Work,
    );
    let worker = request(
        &models.catalog,
        Provider::Codex,
        "implementation",
        Purpose::Work,
    );
    let reviewer = request(
        &models.catalog,
        Provider::Codex,
        "verification",
        Purpose::Review,
    );
    if reviewer_function {
        let crew = p.store.default_crew()?;
        let mut config = crew.config;
        config.functions.push(CrewFunction {
            id: "focused-review".into(),
            name: "Focused review".into(),
            instructions: "Inspect the greeting API's compatibility with existing callers.".into(),
            execution: Some(ExecutionOverrides::default()),
        });
        let role = config
            .roles
            .iter_mut()
            .find(|r| r.id == reviewer.role)
            .unwrap();
        role.definition = None;
        role.functions.push("focused-review".into());
        p.store.update_crew(crew.reference, config)?;
    }
    start(&mut p, lead.clone(), &[worker.clone(), reviewer.clone()])?;
    let mut first: serde_json::Value = serde_json::from_str(&decision(
        &p,
        flow::Action::Model {
            request: worker.clone(),
        },
    ))?;
    first["plan"]["finish"] = serde_json::to_value(finish)?;
    for duty in first["plan"]["responsibilities"].as_array_mut().unwrap() {
        duty["requires_review"] = json!(duty["role"] == "implementation");
        duty["next"] = match duty["role"].as_str().unwrap() {
            "orchestrator" => json!({"kind":"role","role":"implementation"}),
            "implementation" => json!({"kind":"role","role":"verification"}),
            _ => json!({"kind":"complete"}),
        };
        if checks && duty["role"] == "implementation" {
            duty["checks"] = json!([check()]);
        }
        if reviewer_function && duty["role"] == "verification" {
            duty["function"] = json!("focused-review");
        }
    }
    response(&p, Provider::Codex, &first.to_string(), None)?;
    assert_eq!(
        models.advance(&mut p, &mut Host::new())?,
        flow::Status::Advanced
    );
    Ok((p, models, lead, worker, reviewer))
}

fn model(p: &mut Project, models: &Models, value: &str, edit: Option<&str>) -> Result<()> {
    response(p, Provider::Codex, value, edit)?;
    assert_eq!(models.advance(p, &mut Host::new())?, flow::Status::Advanced);
    Ok(())
}

fn exception_kinds(p: &Project) -> Result<Vec<String>> {
    let db = rusqlite::Connection::open(&p.db)?;
    let mut q = db.prepare("SELECT json_extract(data,'$.kind') FROM events WHERE task_id=?1 AND kind='orchestration_exception' ORDER BY id")?;
    let rows = q
        .query_map([p.task.id], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

#[test]
fn checks_chain_to_independent_review_and_selected_final_owner() -> Result<()> {
    for finish in [PlanFinish::Lead, PlanFinish::ReviewerReport] {
        let (mut p, models, _, worker, _) = boot(finish, true)?;
        let proposal = decision(
            &p,
            flow::Action::Check {
                commands: vec![check()],
                on_failure: worker,
                on_success: None,
            },
        );
        model(&mut p, &models, &proposal, Some(GOOD))?;
        assert_eq!(
            models.advance(&mut p, &mut Host::new())?,
            flow::Status::Advanced
        );
        assert_eq!(next_role(&p), "verification");
        let flow::Action::Model { request } = p.store.workflow(p.task.id)?.unwrap().action else {
            unreachable!()
        };
        assert_eq!(request.purpose, Purpose::Review);
        assert_eq!(p.store.report(p.task.id)?.attempts.len(), 2);
        p.reopen()?;
        let proposal = decision(&p, complete());
        model(&mut p, &models, &proposal, None)?;
        if finish == PlanFinish::Lead {
            assert_eq!(next_role(&p), "orchestrator");
            let proposal = decision(&p, complete());
            model(&mut p, &models, &proposal, None)?;
        }
        assert_eq!(
            models.advance(&mut p, &mut Host::new())?,
            flow::Status::Completed
        );
        let report = p.store.report(p.task.id)?;
        assert_eq!(
            report.attempts.len(),
            if finish == PlanFinish::Lead { 4 } else { 3 }
        );
        assert!(report
            .attempts
            .iter()
            .flat_map(|a| &a.inputs)
            .all(|i| !i.decision_repair));
        assert!(exception_kinds(&p)?.is_empty());
    }
    Ok(())
}

#[test]
fn automatic_handoffs_keep_the_planned_function_execution_and_instructions() -> Result<()> {
    let (mut p, models, _, _, reviewer) =
        boot_with_function(PlanFinish::ReviewerReport, false, true)?;
    let proposal = decision(&p, complete());
    model(&mut p, &models, &proposal, Some(GOOD))?;
    let flow::Action::Model { request } = p.store.workflow(p.task.id)?.unwrap().action else {
        unreachable!()
    };
    assert_eq!(request.role, "verification");
    assert_eq!(request.function.as_deref(), Some("focused-review"));
    assert_eq!(request.model, reviewer.model);
    assert_eq!(request.effort, reviewer.effort);
    assert_eq!(request.purpose, Purpose::Review);
    p.reopen()?;
    let proposal = decision(&p, complete());
    model(&mut p, &models, &proposal, None)?;
    assert_eq!(
        models.advance(&mut p, &mut Host::new())?,
        flow::Status::Completed
    );
    let report = p.store.report(p.task.id)?;
    assert_eq!(report.attempts.len(), 3);
    assert_eq!(
        (report.calls.lead, report.calls.worker, report.calls.repairs),
        (1, 2, 0)
    );
    assert_eq!(
        report.attempts[2]
            .attempt
            .assignment
            .crew
            .as_ref()
            .unwrap()
            .function
            .as_deref(),
        Some("focused-review")
    );
    let inputs = fs::read_to_string(p.root.path().join("codex/native-turns"))?;
    assert!(inputs.contains("Inspect the greeting API's compatibility with existing callers."));
    assert!(exception_kinds(&p)?.is_empty());
    Ok(())
}

#[test]
fn unmet_checks_questions_concerns_review_objections_and_disagreements_escalate() -> Result<()> {
    for case in [
        "unmet_check",
        "question",
        "concern",
        "question_during_continuation",
        "disagreement",
        "review_rejection",
    ] {
        let (mut p, models, lead, worker, _) = boot(PlanFinish::Lead, case == "unmet_check")?;
        if case == "review_rejection" {
            let proposal = decision(&p, complete());
            model(&mut p, &models, &proposal, Some(GOOD))?;
            assert_eq!(next_role(&p), "verification");
        }
        let action = match case {
            "question" => flow::Action::Ask {
                question: "Which behavior is intended?".into(),
                options: vec![],
            },
            "question_during_continuation" => flow::Action::Model {
                request: worker.clone(),
            },
            "disagreement" => flow::Action::Model { request: lead },
            "review_rejection" => flow::Action::Model { request: worker },
            _ => complete(),
        };
        let mut proposal: serde_json::Value = serde_json::from_str(&decision(&p, action))?;
        if case == "concern" {
            proposal["notes"] =
                json!([{"kind":"concern","text":"The requirement cannot be met in this scope"}]);
        }
        if case == "question_during_continuation" {
            proposal["notes"] = json!([{"kind":"question","target":"orchestrator","text":"The requirement is ambiguous"}]);
        }
        if matches!(case, "review_rejection" | "disagreement") {
            proposal["contribution"] = serde_json::Value::Null;
        }
        model(&mut p, &models, &proposal.to_string(), None)?;
        assert_eq!(next_role(&p), "orchestrator", "{case}");
        assert_eq!(exception_kinds(&p)?.len(), 1, "{case}");
        assert_ne!(p.store.task(p.task.id)?.state, TaskState::Completed);
        assert!(p
            .store
            .workflow(p.task.id)?
            .unwrap()
            .decision_repair
            .is_none());
    }
    Ok(())
}

#[test]
fn an_explicit_lead_request_preserves_completed_work_without_advancing_the_plan() -> Result<()> {
    let (mut p, models, mut lead, _, _) = boot(PlanFinish::Lead, false)?;
    lead.instructions = "The assigned API fix is complete, but a related authentication issue is outside this scope. Decide whether to expand the plan.".into();
    let proposal = decision(&p, flow::Action::Model { request: lead });
    model(&mut p, &models, &proposal, Some(GOOD))?;
    assert_eq!(next_role(&p), "orchestrator");
    assert_eq!(exception_kinds(&p)?, ["role_escalation"]);
    assert!(p
        .store
        .task_plan(p.task.id)?
        .unwrap()
        .evidence
        .iter()
        .any(|e| e.role == "implementation"));
    let saved = p.store.workflow(p.task.id)?.unwrap();
    assert!(saved.feedback.contains("authentication issue"));
    assert!(saved.decision_repair.is_none());
    assert_ne!(p.store.task(p.task.id)?.state, TaskState::Completed);
    Ok(())
}

#[test]
fn one_failed_check_repair_survives_reopen_then_escalates_or_advances() -> Result<()> {
    for repaired in [false, true] {
        let (mut p, models, _, worker, _) = boot(PlanFinish::Lead, true)?;
        for round in 0..2 {
            let proposal = decision(
                &p,
                flow::Action::Check {
                    commands: vec![check()],
                    on_failure: worker.clone(),
                    on_success: None,
                },
            );
            model(
                &mut p,
                &models,
                &proposal,
                Some(if round == 1 && repaired { GOOD } else { BAD }),
            )?;
            assert_eq!(
                models.advance(&mut p, &mut Host::new())?,
                flow::Status::Advanced
            );
            assert_eq!(
                next_role(&p),
                if round == 0 {
                    "implementation"
                } else if repaired {
                    "verification"
                } else {
                    "orchestrator"
                }
            );
            p.reopen()?;
        }
        assert_eq!(p.store.commands(p.task.id)?.len(), 2);
    }
    Ok(())
}

#[test]
fn user_scope_change_cancels_the_saved_successor_and_returns_to_lead() -> Result<()> {
    let (mut p, models, _, _, _) = boot(PlanFinish::Lead, false)?;
    let proposal = decision(&p, complete());
    model(&mut p, &models, &proposal, Some(GOOD))?;
    assert_eq!(next_role(&p), "verification");
    p.store.send_message(
        p.task.id,
        "change-scope",
        "Preserve whitespace instead; revise the plan",
    )?;
    assert_eq!(
        models.advance(&mut p, &mut Host::new())?,
        flow::Status::Advanced
    );
    assert_eq!(next_role(&p), "orchestrator");
    assert!(p.store.task_plan(p.task.id)?.unwrap().evidence.is_empty());
    Ok(())
}

#[test]
fn explicit_lead_review_uses_review_purpose_and_can_finish() -> Result<()> {
    let (mut p, models, _, _, _) = boot(PlanFinish::Lead, false)?;
    // An actual lead replan adds its own review responsibility for user-requested review.
    p.store.send_message(
        p.task.id,
        "lead-review",
        "Lead must independently review the implementation",
    )?;
    let mut plan = p.store.task_plan(p.task.id)?.unwrap().plan;
    for duty in &mut plan.responsibilities {
        if duty.role == "orchestrator" {
            duty.requires_review = false;
            duty.purpose = Some(Purpose::Review);
            duty.next = Some(NextStep::Complete);
        }
        if duty.role == "verification" {
            duty.next = Some(NextStep::Role {
                role: "orchestrator".into(),
            });
        }
    }
    let worker = request(
        &models.catalog,
        Provider::Codex,
        "implementation",
        Purpose::Work,
    );
    let mut proposal: serde_json::Value =
        serde_json::from_str(&decision(&p, flow::Action::Model { request: worker }))?;
    proposal["plan"] = serde_json::to_value(plan)?;
    proposal["contribution"] = serde_json::Value::Null;
    model(&mut p, &models, &proposal.to_string(), None)?;
    for role in ["implementation", "verification"] {
        assert_eq!(next_role(&p), role);
        let proposal = decision(&p, complete());
        model(
            &mut p,
            &models,
            &proposal,
            (role == "implementation").then_some(GOOD),
        )?;
    }
    let flow::Action::Model { request } = p.store.workflow(p.task.id)?.unwrap().action else {
        unreachable!()
    };
    assert_eq!(request.role, "orchestrator");
    assert_eq!(request.purpose, Purpose::Review);
    let proposal = decision(&p, complete());
    model(&mut p, &models, &proposal, None)?;
    assert_eq!(
        models.advance(&mut p, &mut Host::new())?,
        flow::Status::Completed
    );
    Ok(())
}

#[test]
fn lead_only_crew_still_performs_checks_and_completes_without_handoffs() -> Result<()> {
    let mut p = Project::new()?;
    let models = setup(&mut p, &[Provider::Codex])?;
    let crew = p.store.default_crew()?;
    let mut config = crew.config;
    config.roles.retain(|r| r.id == "orchestrator");
    p.store.update_crew(crew.reference, config)?;
    let lead = request(
        &models.catalog,
        Provider::Codex,
        "orchestrator",
        Purpose::Work,
    );
    start(&mut p, lead.clone(), &[])?;
    let proposal = decision(
        &p,
        flow::Action::Check {
            commands: vec![check()],
            on_failure: lead,
            on_success: None,
        },
    );
    model(&mut p, &models, &proposal, Some(GOOD))?;
    assert_eq!(
        models.advance(&mut p, &mut Host::new())?,
        flow::Status::Completed
    );
    assert_eq!(p.store.report(p.task.id)?.attempts.len(), 1);
    Ok(())
}

#[test]
fn reviewer_report_followup_preserves_completion_and_records_attributed_observations_once(
) -> Result<()> {
    let (mut p, models, _, _, _) = boot(PlanFinish::ReviewerReport, false)?;
    for role in ["implementation", "verification"] {
        let action = if role == "verification" {
            flow::Action::Check {
                commands: vec![check()],
                on_failure: request(
                    &models.catalog,
                    Provider::Codex,
                    "orchestrator",
                    Purpose::Work,
                ),
                on_success: None,
            }
        } else {
            complete()
        };
        let mut proposal: serde_json::Value = serde_json::from_str(&decision(&p, action))?;
        proposal["response"] = serde_json::Value::Null;
        model(
            &mut p,
            &models,
            &proposal.to_string(),
            (role == "implementation").then_some(GOOD),
        )?;
    }
    assert_eq!(
        models.advance(&mut p, &mut Host::new())?,
        flow::Status::Completed
    );
    assert!(p
        .store
        .workflow(p.task.id)?
        .unwrap()
        .last_response
        .unwrap()
        .contains("Fixture role inspected its scope"));
    assert_eq!(
        models.advance(&mut p, &mut Host::new())?,
        flow::Status::Completed
    );
    let verified = p.store.workflow(p.task.id)?.unwrap().verification.unwrap();
    let proof = p.store.verification(p.task.id, verified)?;
    assert_eq!(proof.checks.len(), 1);
    assert!(proof.assessment.is_none());
    let attempts = p.store.report(p.task.id)?.attempts;
    let worker = attempts[1].attempt.id;
    let final_author = attempts[2].attempt.id;
    p.store.send_message(p.task.id, "result-feedback", "The role should have asked about scope; I reject this reviewed result. Explain why this happened.")?;
    let message = p.store.user_messages(p.task.id, 0, 10)?.last().unwrap().id;
    let mut proposal: serde_json::Value = serde_json::from_str(&decision(&p, flow::Action::Reply))?;
    proposal["contribution"] = serde_json::Value::Null;
    let missed = json!({"kind":"missed_escalation","attempt_id":worker,"user_message_id":message,"evidence":"User identified the missing scope clarification"});
    proposal["routing_observations"] = json!([missed, missed, {"kind":"rejected_result","attempt_id":final_author,"user_message_id":message,"evidence":"User rejected the reviewed result"},
        {"kind":"unknown"},
        {"kind":"rejected_result","attempt_id":-1,"user_message_id":message,"evidence":"not linked"},
        {"kind":"rejected_result","attempt_id":final_author,"user_message_id":-1,"evidence":"no user feedback"}]);
    model(&mut p, &models, &proposal.to_string(), None)?;
    assert_eq!(p.store.task(p.task.id)?.state, TaskState::Completed);
    let db = rusqlite::Connection::open(&p.db)?;
    let count: i64 = db.query_row(
        "SELECT count(*) FROM events WHERE task_id=?1 AND kind='orchestration_observation'",
        [p.task.id],
        |r| r.get(0),
    )?;
    assert_eq!(count, 2);
    assert_eq!(p.store.report(p.task.id)?.attempts.len(), 4);
    Ok(())
}

#[test]
fn failed_checks_cannot_be_bypassed_by_an_assessment_or_repaired_by_a_reviewer() -> Result<()> {
    for reviewing in [false, true] {
        let (mut p, models, _, worker, _) = boot(PlanFinish::Lead, false)?;
        if reviewing {
            let proposal = decision(&p, complete());
            model(&mut p, &models, &proposal, Some(BAD))?;
            assert_eq!(next_role(&p), "verification");
        }
        let proposal = decision(
            &p,
            flow::Action::Check {
                commands: vec![check()],
                on_failure: worker,
                on_success: None,
            },
        );
        model(&mut p, &models, &proposal, (!reviewing).then_some(BAD))?;
        assert_eq!(
            models.advance(&mut p, &mut Host::new())?,
            flow::Status::Advanced
        );
        if !reviewing {
            assert_eq!(next_role(&p), "implementation");
            let proposal = decision(&p, complete());
            model(&mut p, &models, &proposal, None)?;
        }
        assert_eq!(next_role(&p), "orchestrator");
        assert_eq!(exception_kinds(&p)?, ["check_failure"]);
    }
    Ok(())
}

#[test]
fn an_older_plan_without_successors_requests_replanning_instead_of_guessing() -> Result<()> {
    let (mut p, models, _, _, _) = boot(PlanFinish::Lead, false)?;
    let db = rusqlite::Connection::open(&p.db)?;
    db.execute("UPDATE task_plans SET data=json_remove(data,'$.plan.responsibilities[1].next') WHERE task_id=?1", [p.task.id])?;
    p.reopen()?;
    let proposal = decision(&p, complete());
    model(&mut p, &models, &proposal, Some(GOOD))?;
    assert_eq!(next_role(&p), "orchestrator");
    assert_eq!(exception_kinds(&p)?, ["missing_next_step"]);
    Ok(())
}
