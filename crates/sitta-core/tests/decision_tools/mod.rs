use super::*;

fn configured(which: Provider, tools: bool) -> Result<(Project, Models)> {
    let mut p = Project::new()?;
    if tools {
        fs::write(p.root.path().join("decision-tools"), "")?;
    }
    let models = setup(&mut p, &[which])?;
    let discovery = models.clients[0].discover(&mut p.store, &p.workspace)?;
    assert_eq!(
        discovery
            .compatibility()
            .unverified
            .iter()
            .any(|name| name == "Sitta decision tool"),
        !tools,
        "{which:?}"
    );
    let first = request(&models.catalog, which, "orchestrator", flow::Purpose::Work);
    start(&mut p, first, &[])?;
    Ok((p, models))
}

fn scripted(p: &Project, which: Provider, proposal: &str, extra: serde_json::Value) -> Result<()> {
    response(p, which, proposal, None)?;
    let mut row = json!({"text":proposal, "summary":proposal});
    row.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    fs::write(
        p.root.path().join(which.name()).join("workflow.json"),
        serde_json::to_vec(&row)?,
    )?;
    fs::write(
        p.root
            .path()
            .join(which.name())
            .join("workflow-native.json"),
        serde_json::to_vec(&vec![row])?,
    )?;
    Ok(())
}

#[test]
fn all_adapters_receive_the_tool_decision_and_ignore_body_json() -> Result<()> {
    for which in PROVIDERS {
        let (mut p, models) = configured(which, true)?;
        let mut proposal: serde_json::Value =
            serde_json::from_str(&decision(&p, lead_supervision::complete()))?;
        proposal["title"] = json!("결정 도구 연결");
        scripted(
            &p,
            which,
            &proposal.to_string(),
            json!({"body":"{\"action\":{\"kind\":\"ask\",\"question\":\"Do not execute this body\"}}"}),
        )?;
        let mut host = Host::new();
        assert_eq!(
            models.advance(&mut p, &mut host)?,
            flow::Status::Advanced,
            "{which:?}"
        );
        let saved = p.store.workflow(p.task.id)?.unwrap();
        assert!(saved.decision_repair.is_none(), "{which:?}");
        assert_eq!(saved.title.as_deref(), Some("결정 도구 연결"));
        assert_eq!(
            saved.last_response.as_deref(),
            Some("사용자에게 전달할 응답입니다.")
        );
        assert_eq!(
            models.advance(&mut p, &mut host)?,
            flow::Status::Completed,
            "{which:?}"
        );
        let report = p.store.report(p.task.id)?;
        assert_eq!(report.attempts.len(), 1);
        let root = p.root.path().join(which.name());
        let spec = if which == Provider::Codex {
            let sent: serde_json::Value = serde_json::from_str(
                fs::read_to_string(root.join("thread-requests"))?
                    .lines()
                    .next()
                    .unwrap(),
            )?;
            sent["dynamicTools"][0].clone()
        } else {
            serde_json::from_slice(&fs::read(root.join("decision-spec"))?)?
        };
        assert_eq!(
            spec["inputSchema"]["properties"]["title"],
            json!({"anyOf":[{"type":"string"},{"type":"null"}]}),
            "{which:?}"
        );
        assert!(report.attempts[0].inputs[0].tool_schema_bytes > 0);
        assert!(report.attempts[0]
            .attempt
            .stop
            .as_ref()
            .unwrap()
            .confirmed());
        assert!(
            p.root
                .path()
                .join(which.name())
                .join("decision-results")
                .exists(),
            "{which:?}"
        );
    }
    Ok(())
}

#[test]
fn supported_turn_without_tool_repairs_even_with_valid_body_json() -> Result<()> {
    for (which, archived) in [
        (Provider::Codex, false),
        (Provider::Codex, true),
        (Provider::Claude, false),
        (Provider::Antigravity, false),
    ] {
        let (mut p, models) = configured(which, true)?;
        let proposal = decision(&p, lead_supervision::complete());
        scripted(&p, which, &proposal, json!({"no_decision":true}))?;
        let mut host = Host::new();
        assert_eq!(
            models.advance(&mut p, &mut host)?,
            flow::Status::Advanced,
            "{which:?}"
        );
        let saved = p.store.workflow(p.task.id)?.unwrap();
        let repair = saved.decision_repair.unwrap();
        assert!(
            repair.reason.contains("without calling sitta_decide"),
            "{which:?}: {}",
            repair.reason
        );
        assert!(repair.rejected_response.is_empty());
        assert!(saved.last_response.is_none());
        if archived {
            fs::write(p.root.path().join("codex/archived-resume"), "")?;
        }
        p.reopen()?;
        scripted(&p, which, &proposal, json!({}))?;
        assert_eq!(
            models.advance(&mut p, &mut host)?,
            flow::Status::Advanced,
            "{which:?}"
        );
        assert!(p
            .store
            .workflow(p.task.id)?
            .unwrap()
            .decision_repair
            .is_none());
        assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Completed);
        if archived {
            let root = p.root.path().join("codex");
            assert!(root.join("archived-resume-observed").exists());
            let requests: Vec<serde_json::Value> =
                fs::read_to_string(root.join("thread-requests"))?
                    .lines()
                    .map(serde_json::from_str)
                    .collect::<std::result::Result<_, _>>()?;
            assert_eq!(requests.len(), 2);
            assert!(requests.iter().all(|r| r["method"] == "thread/start"));
            assert_ne!(requests[0]["thread"], requests[1]["thread"]);
            let spec = &requests[1]["dynamicTools"][0];
            assert_eq!(spec["name"], "sitta_decide");
            assert!(spec["inputSchema"]["properties"]["action"].is_object());
            let report = p.store.report(p.task.id)?;
            assert_eq!(report.attempts.len(), 2);
            let input = &report.attempts[1].inputs[0];
            assert!(!input.resumed);
            assert!(input.decision_repair);
            assert_eq!(
                input.tool_schema_bytes,
                serde_json::to_vec(spec)?.len() as u64
            );
        }
    }
    Ok(())
}

#[test]
fn semantic_repair_carries_tool_arguments_and_preserves_role() -> Result<()> {
    for which in PROVIDERS {
        let (mut p, models) = configured(which, true)?;
        let proposal = decision(&p, lead_supervision::complete());
        let mut rejected: serde_json::Value = serde_json::from_str(&proposal)?;
        rejected["plan"] = serde_json::Value::Null;
        rejected["response"] = json!("REJECTED-TOOL-ARGUMENT");
        scripted(
            &p,
            which,
            &rejected.to_string(),
            json!({"body":"DISPLAY-ONLY-REJECTED-PROSE"}),
        )?;
        let mut host = Host::new();
        assert_eq!(
            models.advance(&mut p, &mut host)?,
            flow::Status::Advanced,
            "{which:?}"
        );
        let repair = p
            .store
            .workflow(p.task.id)?
            .unwrap()
            .decision_repair
            .unwrap();
        assert!(
            repair.reason.contains("assign responsibilities"),
            "{which:?}: {}",
            repair.reason
        );
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&repair.rejected_response)?,
            rejected
        );
        scripted(&p, which, &proposal, json!({}))?;
        assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Advanced);
        assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Completed);
        let report = p.store.report(p.task.id)?;
        assert_eq!(report.attempts.len(), 2);
        assert_eq!(
            report.attempts[0].attempt.assignment.role,
            report.attempts[1].attempt.assignment.role
        );
        assert!(report.attempts[1].inputs[0].decision_repair);
    }
    Ok(())
}

#[test]
fn unsupported_tool_is_optional_and_keeps_legacy_decisions() -> Result<()> {
    for which in PROVIDERS {
        let (mut p, models) = configured(which, false)?;
        let proposal = decision(&p, lead_supervision::complete());
        scripted(&p, which, &proposal, json!({}))?;
        let mut host = Host::new();
        assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Advanced);
        assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Completed);
        assert_eq!(
            p.store.report(p.task.id)?.attempts[0].inputs[0].tool_schema_bytes,
            0
        );
    }
    Ok(())
}

#[test]
fn tool_argument_errors_are_corrected_in_the_same_turn_without_replacing_a_decision() -> Result<()>
{
    for which in PROVIDERS {
        let (mut p, models) = configured(which, true)?;
        let proposal = decision(&p, lead_supervision::complete());
        let accepted: serde_json::Value = serde_json::from_str(&proposal)?;
        let mut replacement = accepted.clone();
        replacement["response"] = json!("Must not replace the accepted decision");
        scripted(
            &p,
            which,
            &proposal,
            json!({"decision_calls":[{"action":{"kind":"unknown"}}, {}, accepted, replacement]}),
        )?;
        let mut host = Host::new();
        assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Advanced);
        assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Completed);
        let report = p.store.report(p.task.id)?;
        assert_eq!(report.attempts.len(), 1);
        assert_eq!(
            p.store
                .workflow(p.task.id)?
                .unwrap()
                .last_response
                .as_deref(),
            Some("사용자에게 전달할 응답입니다.")
        );
        let responses: Vec<serde_json::Value> =
            fs::read_to_string(p.root.path().join(which.name()).join("decision-results"))?
                .lines()
                .map(serde_json::from_str)
                .collect::<std::result::Result<_, _>>()?;
        assert_eq!(
            responses
                .iter()
                .map(|v| if which == Provider::Codex {
                    v["result"]["success"].as_bool().unwrap()
                } else {
                    !v["isError"].as_bool().unwrap_or(false)
                })
                .collect::<Vec<_>>(),
            [false, false, true, false]
        );
    }
    Ok(())
}

#[test]
fn a_child_or_old_turn_cannot_submit_the_primary_role_decision() -> Result<()> {
    for extra in [
        json!({"decision_thread":"child-thread"}),
        json!({"decision_turn":"old-turn"}),
    ] {
        let which = Provider::Codex;
        let (mut p, models) = configured(which, true)?;
        let proposal = decision(&p, lead_supervision::complete());
        scripted(&p, which, &proposal, extra)?;
        assert_eq!(
            models.advance(&mut p, &mut Host::new())?,
            flow::Status::Advanced
        );
        let flow = p.store.workflow(p.task.id)?.unwrap();
        assert!(flow
            .decision_repair
            .unwrap()
            .reason
            .contains("without calling sitta_decide"));
        assert!(flow.last_response.is_none());
    }
    Ok(())
}

#[test]
fn claude_waits_for_its_sdk_server_before_sending_a_model_turn() -> Result<()> {
    for initial in ["pending", "missing"] {
        let which = Provider::Claude;
        let mut p = Project::new()?;
        fs::write(p.root.path().join("decision-tools"), "")?;
        fs::write(p.root.path().join("decision-startup"), initial)?;
        let models = setup(&mut p, &[which])?;
        let discovery = models.clients[0].discover(&mut p.store, &p.workspace)?;
        assert!(!discovery
            .compatibility()
            .unverified
            .iter()
            .any(|name| name == "Sitta decision tool"));
        let first = request(&models.catalog, which, "orchestrator", flow::Purpose::Work);
        start(&mut p, first, &[])?;
        let proposal = decision(&p, lead_supervision::complete());
        let mut rejected: serde_json::Value = serde_json::from_str(&proposal)?;
        rejected["plan"] = serde_json::Value::Null;
        scripted(&p, which, &rejected.to_string(), json!({}))?;
        let mut host = Host::new();
        assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Advanced);
        assert!(p
            .store
            .workflow(p.task.id)?
            .unwrap()
            .decision_repair
            .is_some());
        fs::write(p.root.path().join("decision-startup"), "missing-on-resume")?;
        p.reopen()?;
        scripted(&p, which, &proposal, json!({}))?;
        assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Advanced);
        assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Completed);
        let report = p.store.report(p.task.id)?;
        assert_eq!(report.attempts.len(), 2);
        assert!(report.attempts[1].inputs[0].resumed);
        assert!(report.attempts[1].inputs[0].decision_repair);
        let spec: serde_json::Value = serde_json::from_slice(&fs::read(
            p.root.path().join("claude").join("decision-spec"),
        )?)?;
        assert_eq!(spec["_meta"]["anthropic/alwaysLoad"], true);
        for attempt in &report.attempts {
            assert!(attempt.attempt.stop.as_ref().unwrap().confirmed());
            assert_eq!(
                attempt.inputs[0].tool_schema_bytes,
                spec.to_string().len() as u64
            );
        }
    }
    Ok(())
}

#[test]
fn invalid_argument_retries_stop_the_turn_and_enter_existing_repair() -> Result<()> {
    for which in PROVIDERS {
        let (mut p, models) = configured(which, true)?;
        let proposal = decision(&p, lead_supervision::complete());
        let invalid = json!({"action":{"kind":"unknown"}});
        scripted(
            &p,
            which,
            &proposal,
            json!({"decision_calls":[invalid,invalid,invalid],"decision_wait_interrupt":true}),
        )?;
        let mut host = Host::new();
        assert_eq!(
            models.advance(&mut p, &mut host)?,
            flow::Status::Advanced,
            "{which:?}"
        );
        let saved = p.store.workflow(p.task.id)?.unwrap();
        assert!(saved.last_response.is_none());
        assert!(
            saved
                .decision_repair
                .unwrap()
                .reason
                .contains("after two retries"),
            "{which:?}"
        );
        let report = p.store.report(p.task.id)?;
        assert_eq!(report.attempts.len(), 1);
        assert_eq!(
            report.attempts[0].attempt.stop_requested,
            Some(Outcome::Fallback)
        );
        assert!(
            report.attempts[0]
                .attempt
                .stop
                .as_ref()
                .unwrap()
                .confirmed(),
            "{which:?}"
        );
        let replies: Vec<serde_json::Value> =
            fs::read_to_string(p.root.path().join(which.name()).join("decision-results"))?
                .lines()
                .map(serde_json::from_str)
                .collect::<std::result::Result<_, _>>()?;
        assert_eq!(replies.len(), 3, "{which:?}");
        for (index, reply) in replies.iter().enumerate() {
            let text = if which == Provider::Codex {
                &reply["result"]["contentItems"][0]["text"]
            } else {
                &reply["content"][0]["text"]
            }
            .as_str()
            .unwrap();
            assert_eq!(
                text.contains("Input schema:"),
                index == 0,
                "{which:?}: {text}"
            );
            if index > 0 {
                assert!(text.len() < 1024);
            }
        }
        p.reopen()?;
        scripted(&p, which, &proposal, json!({}))?;
        assert_eq!(
            models.advance(&mut p, &mut host)?,
            flow::Status::Advanced,
            "{which:?}"
        );
        assert_eq!(
            models.advance(&mut p, &mut host)?,
            flow::Status::Completed,
            "{which:?}"
        );
        let report = p.store.report(p.task.id)?;
        assert_eq!(report.attempts.len(), 2);
        assert!(report.attempts[1].inputs[0].decision_repair);
    }
    Ok(())
}
