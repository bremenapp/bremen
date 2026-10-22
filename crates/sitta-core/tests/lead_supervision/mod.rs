use super::*;

pub(super) fn complete() -> flow::Action {
    flow::Action::Complete {
        assessment: Assessment {
            summary: "The assigned API change is ready".into(),
            evidence: "Inspected api.py against the trimming requirement and recorded checks"
                .into(),
            limitations: vec![],
        },
    }
}

pub(super) fn next_role(p: &Project) -> String {
    match p.store.workflow(p.task.id).unwrap().unwrap().action {
        flow::Action::Model { request } => request.role,
        other => panic!("expected a model handoff, got {other:?}"),
    }
}

#[test]
fn delegated_completion_requests_final_lead_across_all_provider_pairs() -> Result<()> {
    for lead_provider in PROVIDERS {
        for worker_provider in PROVIDERS {
            if lead_provider == worker_provider {
                continue;
            }
            let mut p = Project::new()?;
            let models = setup(&mut p, &[lead_provider, worker_provider])?;
            let lead = request(
                &models.catalog,
                lead_provider,
                "orchestrator",
                flow::Purpose::Work,
            );
            let worker = request(
                &models.catalog,
                worker_provider,
                "implementation",
                flow::Purpose::Work,
            );
            start(&mut p, lead.clone(), std::slice::from_ref(&worker))?;
            let mut host = Host::new();
            response(
                &p,
                lead_provider,
                &decision(
                    &p,
                    flow::Action::Model {
                        request: worker.clone(),
                    },
                ),
                None,
            )?;
            assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Advanced);
            let original_plan = p.store.task_plan(p.task.id)?.unwrap();
            // Repeating an identical plan must not discard the worker's result
            // when the lead receives it after a database reopen.
            response(&p, worker_provider, &decision(&p, complete()), Some(GOOD))?;
            assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Advanced);
            assert_eq!(next_role(&p), "orchestrator");
            let flow::Action::Model { request: returned } =
                p.store.workflow(p.task.id)?.unwrap().action
            else {
                unreachable!()
            };
            assert_eq!(returned.purpose, lead.purpose);
            assert_eq!(returned.model, lead.model);
            assert_eq!(returned.effort, lead.effort);
            assert_ne!(p.store.task(p.task.id)?.state, TaskState::Completed);
            assert!(p.store.workflow(p.task.id)?.unwrap().feedback.is_empty());
            assert!(returned
                .instructions
                .contains("final self-contained response"));
            let worker_evidence = p
                .store
                .task_plan(p.task.id)?
                .unwrap()
                .evidence
                .into_iter()
                .find(|e| e.role == "implementation")
                .unwrap();
            let actual = p.store.attempt(worker_evidence.attempt_id)?;
            assert_eq!(actual.assignment.model, worker.model);
            assert!(actual.stop.as_ref().is_some_and(StopEvidence::confirmed));
            p.reopen()?;
            let mut final_decision: serde_json::Value =
                serde_json::from_str(&decision(&p, complete()))?;
            final_decision["plan"] = serde_json::to_value(&original_plan.plan)?;
            response(&p, lead_provider, &final_decision.to_string(), None)?;
            assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Advanced);
            assert_eq!(
                p.store.task_plan(p.task.id)?.unwrap().revision,
                original_plan.revision
            );
            assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Completed);
            let report = p.store.report(p.task.id)?;
            assert_eq!(report.attempts.len(), 3);
            assert_eq!(
                report.attempts.last().unwrap().attempt.assignment.role,
                lead.role
            );
            assert_eq!(fs::read_to_string(p.workspace.join("api.py"))?, GOOD);
        }
    }
    Ok(())
}

#[test]
fn worker_checks_retry_once_and_questions_reach_lead_without_finishing_or_prompting_user(
) -> Result<()> {
    for outcome in ["pass", "fail", "question", "reassign"] {
        let mut p = Project::new()?;
        let models = setup(&mut p, &[Provider::Codex, Provider::Claude])?;
        let lead = request(
            &models.catalog,
            Provider::Codex,
            "orchestrator",
            flow::Purpose::Work,
        );
        let worker = request(
            &models.catalog,
            Provider::Claude,
            "implementation",
            flow::Purpose::Work,
        );
        start(&mut p, lead.clone(), std::slice::from_ref(&worker))?;
        let mut host = Host::new();
        response(
            &p,
            Provider::Codex,
            &decision(
                &p,
                flow::Action::Model {
                    request: worker.clone(),
                },
            ),
            None,
        )?;
        models.advance(&mut p, &mut host)?;
        let action = match outcome {
            "question" => flow::Action::Ask {
                options: Vec::new(),
                question: "The assigned scope needs clarification".into(),
            },
            "reassign" => flow::Action::Model {
                request: lead.clone(),
            },
            _ => flow::Action::Check {
                commands: vec![check()],
                on_failure: worker,
                on_success: None,
            },
        };
        response(
            &p,
            Provider::Claude,
            &decision(&p, action),
            Some(if outcome == "fail" { BAD } else { GOOD }),
        )?;
        assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Advanced);
        if matches!(outcome, "pass" | "fail") {
            assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Advanced);
            assert_eq!(p.store.commands(p.task.id)?.len(), 1);
            if let Some(id) = p.store.workflow(p.task.id)?.unwrap().verification {
                assert!(p.store.complete_task(p.task.id, id).is_err());
            }
        }
        assert_eq!(
            next_role(&p),
            if outcome == "fail" {
                "implementation"
            } else {
                "orchestrator"
            }
        );
        assert_ne!(p.store.task(p.task.id)?.state, TaskState::Completed);
        assert_eq!(p.store.report(p.task.id)?.attempts.len(), 2);
    }
    Ok(())
}

#[test]
fn a_plan_cannot_omit_the_lead_even_when_its_role_is_optional() -> Result<()> {
    let mut p = Project::new()?;
    let models = setup(&mut p, &[Provider::Codex])?;
    let lead = request(
        &models.catalog,
        Provider::Codex,
        "orchestrator",
        flow::Purpose::Work,
    );
    let worker = request(
        &models.catalog,
        Provider::Codex,
        "implementation",
        flow::Purpose::Work,
    );
    start(&mut p, lead, std::slice::from_ref(&worker))?;
    let mut value: serde_json::Value =
        serde_json::from_str(&decision(&p, flow::Action::Model { request: worker }))?;
    // Remove required only in the pinned fixture snapshot to exercise the lead
    // invariant separately from ordinary required-role enforcement.
    let db = rusqlite::Connection::open(&p.db)?;
    db.execute(
        "UPDATE team_revisions SET data=json_set(data,'$.roles[0].required',json('false'))",
        [],
    )?;
    let duties = value["plan"]["responsibilities"].as_array_mut().unwrap();
    duties.retain(|d| d["role"] != "orchestrator");
    value["plan"]["omitted"]
        .as_array_mut()
        .unwrap()
        .push(json!({"role":"orchestrator","reason":"delegate everything"}));
    value["contribution"] = serde_json::Value::Null;
    response(&p, Provider::Codex, &value.to_string(), None)?;
    let status = models.advance(&mut p, &mut Host::new())?;
    assert!(matches!(
        status,
        flow::Status::Advanced | flow::Status::Paused(_)
    ));
    assert!(p.store.task_plan(p.task.id)?.is_none());
    assert_eq!(next_role(&p), "orchestrator");
    Ok(())
}

#[test]
fn independent_review_returns_to_lead_and_remains_required_for_completion() -> Result<()> {
    let mut p = Project::new()?;
    let models = setup(&mut p, &[Provider::Codex, Provider::Claude])?;
    let lead = request(
        &models.catalog,
        Provider::Codex,
        "orchestrator",
        flow::Purpose::Work,
    );
    let reviewer = request(
        &models.catalog,
        Provider::Claude,
        "verification",
        flow::Purpose::Review,
    );
    start(&mut p, lead, std::slice::from_ref(&reviewer))?;
    let mut host = Host::new();
    response(&p, Provider::Codex, &decision(&p, complete()), Some(GOOD))?;
    assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Advanced);
    assert!(p
        .store
        .workflow(p.task.id)?
        .unwrap()
        .decision_repair
        .is_some());
    response(
        &p,
        Provider::Codex,
        &decision(&p, flow::Action::Model { request: reviewer }),
        None,
    )?;
    models.advance(&mut p, &mut host)?;
    response(&p, Provider::Claude, &decision(&p, complete()), None)?;
    models.advance(&mut p, &mut host)?;
    assert_eq!(next_role(&p), "orchestrator");
    let evidence = p
        .store
        .task_plan(p.task.id)?
        .unwrap()
        .evidence
        .into_iter()
        .find(|e| e.role == "verification")
        .unwrap();
    assert_eq!(evidence.purpose, Some(flow::Purpose::Review));
    assert!(
        !p.store
            .attempt(evidence.attempt_id)?
            .assignment
            .writes_workspace
    );
    response(&p, Provider::Codex, &decision(&p, complete()), None)?;
    fs::write(
        p.root.path().join("codex/workflow.json"),
        serde_json::to_vec(&json!({
            "text": decision(&p, complete()),
            "native_commands": [["/bin/cat", "api.py"]]
        }))?,
    )?;
    assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Advanced);
    assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Completed);
    let report = p.store.report(p.task.id)?;
    let final_lead = &report.attempts.last().unwrap().attempt;
    assert_eq!(final_lead.assignment.purpose, Some(flow::Purpose::Work));
    assert!(final_lead.assignment.writes_workspace);
    assert!(p
        .store
        .agent_tools(p.task.id, 0, 100)?
        .iter()
        .any(|tool| tool.attempt_id == final_lead.id && tool.status == AgentToolStatus::Completed));
    Ok(())
}

#[test]
fn lead_can_inspect_and_repair_a_returned_result_in_one_call() -> Result<()> {
    let mut p = Project::new()?;
    let models = setup(&mut p, &[Provider::Codex, Provider::Claude])?;
    let lead = request(
        &models.catalog,
        Provider::Codex,
        "orchestrator",
        flow::Purpose::Work,
    );
    let worker = request(
        &models.catalog,
        Provider::Claude,
        "implementation",
        flow::Purpose::Work,
    );
    start(&mut p, lead, std::slice::from_ref(&worker))?;
    let mut host = Host::new();
    response(
        &p,
        Provider::Codex,
        &decision(&p, flow::Action::Model { request: worker }),
        None,
    )?;
    models.advance(&mut p, &mut host)?;
    response(&p, Provider::Claude, &decision(&p, complete()), Some(BAD))?;
    models.advance(&mut p, &mut host)?;
    response(&p, Provider::Codex, &decision(&p, complete()), Some(GOOD))?;
    models.advance(&mut p, &mut host)?;
    assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Completed);
    let report = p.store.report(p.task.id)?;
    assert_eq!(report.attempts.len(), 3);
    assert_eq!(
        report.attempts[2].attempt.assignment.purpose,
        Some(flow::Purpose::Work)
    );
    assert_eq!(fs::read_to_string(p.workspace.join("api.py"))?, GOOD);
    Ok(())
}

#[test]
fn result_return_preserves_the_leads_latest_chosen_read_only_purpose() -> Result<()> {
    let mut p = Project::new()?;
    let models = setup(&mut p, &[Provider::Codex, Provider::Claude])?;
    let lead = request(
        &models.catalog,
        Provider::Codex,
        "orchestrator",
        flow::Purpose::Work,
    );
    let worker = request(
        &models.catalog,
        Provider::Claude,
        "implementation",
        flow::Purpose::Work,
    );
    start(&mut p, lead.clone(), std::slice::from_ref(&worker))?;
    let mut host = Host::new();
    let mut inspection = lead;
    inspection.purpose = flow::Purpose::ReadOnly;
    response(
        &p,
        Provider::Codex,
        &decision(
            &p,
            flow::Action::Model {
                request: inspection,
            },
        ),
        None,
    )?;
    models.advance(&mut p, &mut host)?;
    response(
        &p,
        Provider::Codex,
        &decision(&p, flow::Action::Model { request: worker }),
        None,
    )?;
    models.advance(&mut p, &mut host)?;
    response(&p, Provider::Claude, &decision(&p, complete()), Some(GOOD))?;
    models.advance(&mut p, &mut host)?;
    let flow::Action::Model { request } = p.store.workflow(p.task.id)?.unwrap().action else {
        unreachable!()
    };
    assert_eq!(request.role, "orchestrator");
    assert_eq!(request.purpose, flow::Purpose::ReadOnly);
    response(&p, Provider::Codex, &decision(&p, complete()), None)?;
    models.advance(&mut p, &mut host)?;
    assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Completed);
    assert!(
        !p.store
            .report(p.task.id)?
            .attempts
            .last()
            .unwrap()
            .attempt
            .assignment
            .writes_workspace
    );
    Ok(())
}
