use super::*;

fn configured(enabled: bool) -> Result<(Project, Models)> {
    let mut p = Project::new()?;
    let models = setup(
        &mut p,
        &[Provider::Codex, Provider::Claude, Provider::Gemini],
    )?;
    let lead = p
        .store
        .roles()?
        .into_iter()
        .find(|r| r.definition.name == "Lead")
        .unwrap();
    let primary = request(
        &models.catalog,
        Provider::Codex,
        "unused",
        flow::Purpose::Work,
    );
    let writer = request(
        &models.catalog,
        Provider::Claude,
        "unused",
        flow::Purpose::ReadOnly,
    );
    let mut definition = lead.definition;
    definition.model = Some(primary.model);
    definition.effort = Some(primary.effort);
    definition.conversation = enabled.then_some(ConversationModel {
        model: writer.model,
        effort: writer.effort,
    });
    let lead = p
        .store
        .update_role(lead.reference, definition, &models.catalog)?;
    let team = p.store.create_role_team(
        "Lead only",
        &[RoleBinding {
            role: lead.reference,
            model: None,
            effort: None,
            speed: None,
            required: true,
        }],
        None,
        &models.catalog,
    )?;
    p.pin_fixture_team(team.reference)?;
    let request = flow::ModelRequest::configured(
        &team,
        &team.config.roles[0].id,
        None,
        "Inspect the fixture",
        "User request",
    )?;
    p.store.start_workflow(p.task.id, request)?;
    Ok((p, models))
}

fn lead_response(p: &Project, action: flow::Action) -> Result<String> {
    let text = decision(p, action);
    response(p, Provider::Codex, &text, None)?;
    Ok(text)
}

#[test]
fn unset_conversation_adds_no_call_and_enabled_prose_preserves_decision_evidence() -> Result<()> {
    for enabled in [false, true] {
        let (mut p, models) = configured(enabled)?;
        let text = lead_response(&p, lead_supervision::complete())?;
        let original: serde_json::Value = serde_json::from_str(&text)?;
        assert_eq!(
            models.advance(&mut p, &mut Host::new())?,
            flow::Status::Advanced
        );
        let plan = serde_json::to_value(p.store.task_plan(p.task.id)?)?;
        let checkpoint = p.store.handoff(p.task.id)?.checkpoint.unwrap();
        if enabled {
            p.reopen()?;
            response(
                &p,
                Provider::Claude,
                r#"{"response":"검토한 결과를 안내합니다.","question":null}"#,
                None,
            )?;
            assert_eq!(
                models.advance(&mut p, &mut Host::new())?,
                flow::Status::Advanced
            );
            assert_eq!(
                p.store.handoff(p.task.id)?.checkpoint.unwrap().id,
                checkpoint.id
            );
            assert_eq!(serde_json::to_value(p.store.task_plan(p.task.id)?)?, plan);
            let flow = p.store.workflow(p.task.id)?.unwrap();
            assert!(flow.pending_conversation.is_none());
            assert_eq!(serde_json::to_value(&flow.action)?, original["action"]);
            assert_eq!(
                flow.last_response.as_deref(),
                Some("검토한 결과를 안내합니다.")
            );
        }
        assert_eq!(
            models.advance(&mut p, &mut Host::new())?,
            flow::Status::Completed
        );
        let report = p.store.report(p.task.id)?;
        assert_eq!(report.attempts.len(), if enabled { 2 } else { 1 });
        assert_eq!(
            report
                .attempts
                .iter()
                .map(|a| a.submitted_turns.unwrap())
                .sum::<u64>(),
            if enabled { 2 } else { 1 }
        );
        let conversation: Vec<_> = report
            .attempts
            .iter()
            .filter(|a| {
                a.attempt
                    .assignment
                    .team
                    .as_ref()
                    .unwrap()
                    .function
                    .as_deref()
                    == Some(LEAD_CONVERSATION_FUNCTION)
            })
            .collect();
        assert_eq!(conversation.len(), usize::from(enabled));
        let answers: Vec<_> = p
            .store
            .timeline(p.task.id, None, 100)?
            .entries
            .into_iter()
            .filter(|e| e.kind == timeline::TimelineKind::Answer)
            .collect();
        assert_eq!(answers.len(), 1);
        assert_eq!(
            answers[0].source.as_ref().unwrap().provider,
            if enabled { "anthropic" } else { "openai" }
        );
    }
    Ok(())
}

#[test]
fn malformed_conversation_cannot_change_action_or_evidence_and_falls_back_without_another_model(
) -> Result<()> {
    for writer_reply in [
        r#"{"response":"changed","question":null,"action":{"kind":"ask","question":"new decision"}}"#,
        r#"{"response":"changed","question":null,"evidence":"invented"}"#,
        "not JSON",
    ] {
        let (mut p, models) = configured(true)?;
        let text = lead_response(&p, lead_supervision::complete())?;
        let original: serde_json::Value = serde_json::from_str(&text)?;
        models.advance(&mut p, &mut Host::new())?;
        response(&p, Provider::Claude, writer_reply, None)?;
        assert_eq!(
            models.advance(&mut p, &mut Host::new())?,
            flow::Status::Advanced
        );
        let flow = p.store.workflow(p.task.id)?.unwrap();
        assert_eq!(serde_json::to_value(&flow.action)?, original["action"]);
        assert_eq!(flow.last_response.as_deref(), original["response"].as_str());
        assert_eq!(
            models.advance(&mut p, &mut Host::new())?,
            flow::Status::Completed
        );
        let report = p.store.report(p.task.id)?;
        assert_eq!(report.attempts.len(), 2);
        assert!(p.store.task_model_changes(p.task.id)?.is_empty());
        let answer = p
            .store
            .timeline(p.task.id, None, 100)?
            .entries
            .into_iter()
            .find(|e| e.kind == timeline::TimelineKind::Answer)
            .unwrap();
        assert_eq!(answer.text, original["response"].as_str().unwrap());
        assert_eq!(answer.source.unwrap().provider, "openai");
    }
    Ok(())
}

#[test]
fn conversation_limit_switch_is_explicit_and_does_not_replace_lead_model() -> Result<()> {
    let (mut p, models) = configured(true)?;
    lead_response(
        &p,
        flow::Action::Ask {
            question: "원래 질문입니다.".into(),
        },
    )?;
    models.advance(&mut p, &mut Host::new())?;
    p.mode(Provider::Claude, "high")?;
    assert!(matches!(
        models.advance(&mut p, &mut Host::new())?,
        flow::Status::AwaitingInput(_)
    ));
    assert_eq!(p.store.report(p.task.id)?.attempts.len(), 1);
    let before = p.store.workflow(p.task.id)?.unwrap();
    let replacement = request(
        &models.catalog,
        Provider::Gemini,
        "unused",
        flow::Purpose::ReadOnly,
    );
    p.store.answer_limit(
        p.task.id,
        before.revision,
        LimitChoice::Switch {
            model: replacement.model.clone(),
            effort: Some(replacement.effort),
        },
    )?;
    p.reopen()?;
    let team = p.store.task_execution_snapshot(p.task.id)?;
    let lead = team.config.orchestrator.as_deref().unwrap();
    assert_eq!(
        team.config.configured_execution(lead, None)?.0.provider,
        "openai"
    );
    assert_eq!(
        team.config
            .configured_execution(lead, Some(LEAD_CONVERSATION_FUNCTION))?
            .0,
        replacement.model
    );
    response(
        &p,
        Provider::Gemini,
        r#"{"response":"응답입니다.","question":"표현을 다듬은 질문입니다."}"#,
        None,
    )?;
    assert_eq!(
        models.advance(&mut p, &mut Host::new())?,
        flow::Status::AwaitingInput("표현을 다듬은 질문입니다.".into())
    );
    let flow = p.store.workflow(p.task.id)?.unwrap();
    assert!(
        matches!(flow.action, flow::Action::Ask { ref question } if question == "원래 질문입니다.")
    );
    assert_eq!(p.store.report(p.task.id)?.attempts.len(), 2);
    Ok(())
}

#[test]
fn failed_or_disconnected_conversation_keeps_lead_bytes_and_never_substitutes_a_model() -> Result<()>
{
    for disconnected in [false, true] {
        let (mut p, mut models) = configured(true)?;
        let text = lead_response(&p, lead_supervision::complete())?;
        let original: serde_json::Value = serde_json::from_str(&text)?;
        models.advance(&mut p, &mut Host::new())?;
        if disconnected {
            models
                .clients
                .retain(|c| c.provider != flow::Provider::Claude);
        } else {
            p.mode(Provider::Claude, "zero-error")?;
        }
        assert_eq!(
            models.advance(&mut p, &mut Host::new())?,
            flow::Status::Advanced
        );
        assert_eq!(
            p.store
                .workflow(p.task.id)?
                .unwrap()
                .last_response
                .as_deref(),
            original["response"].as_str()
        );
        assert_eq!(
            models.advance(&mut p, &mut Host::new())?,
            flow::Status::Completed
        );
        assert_eq!(
            p.store.report(p.task.id)?.attempts.len(),
            if disconnected { 1 } else { 2 }
        );
        assert!(p.store.task_model_changes(p.task.id)?.is_empty());
    }
    Ok(())
}

#[test]
fn completed_followup_uses_conversation_without_replacing_verification() -> Result<()> {
    let (mut p, models) = configured(true)?;
    lead_response(&p, lead_supervision::complete())?;
    models.advance(&mut p, &mut Host::new())?;
    response(
        &p,
        Provider::Claude,
        r#"{"response":"완료했습니다.","question":null}"#,
        None,
    )?;
    models.advance(&mut p, &mut Host::new())?;
    assert_eq!(
        models.advance(&mut p, &mut Host::new())?,
        flow::Status::Completed
    );
    let verification = p.store.workflow(p.task.id)?.unwrap().verification;
    p.store
        .send_message(p.task.id, "explain", "결과를 설명해 주세요")?;
    let mut reply: serde_json::Value = serde_json::from_str(&decision(&p, flow::Action::Reply))?;
    reply["plan"] = serde_json::Value::Null;
    reply["contribution"] = serde_json::Value::Null;
    response(&p, Provider::Codex, &reply.to_string(), None)?;
    assert_eq!(
        models.advance(&mut p, &mut Host::new())?,
        flow::Status::Advanced
    );
    response(
        &p,
        Provider::Claude,
        r#"{"response":"검증한 결과를 설명합니다.","question":null}"#,
        None,
    )?;
    assert_eq!(
        models.advance(&mut p, &mut Host::new())?,
        flow::Status::Completed
    );
    assert_eq!(
        p.store.workflow(p.task.id)?.unwrap().verification,
        verification
    );
    assert_eq!(p.store.report(p.task.id)?.attempts.len(), 4);
    Ok(())
}
