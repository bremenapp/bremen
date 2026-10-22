//! What Sitta sends per model call, measured on a synthetic task through the
//! local Codex protocol peer. No subscription model runs here.
use super::*;

/// One recorded call joined with the text the peer actually received.
struct Call<'a> {
    role: &'a str,
    input: &'a PromptInput,
    rules: &'a str,
    data: serde_json::Value,
}

/// Three roles hand work back and forth five times: Lead → implementation →
/// Lead → verification → Lead → implementation → Lead → verification → Lead,
/// which completes. Every later call of a role resumes that role's conversation
/// and receives only what changed since its earlier turns.
#[test]
fn three_roles_five_exchanges_resume_with_changes_only() -> Result<()> {
    let mut p = Project::new()?;
    let models = setup(&mut p, &[Provider::Codex])?;
    let lead = request(
        &models.catalog,
        Provider::Codex,
        "orchestrator",
        flow::Purpose::Work,
    );
    let implementation = request(
        &models.catalog,
        Provider::Codex,
        "implementation",
        flow::Purpose::Work,
    );
    let verification = request(
        &models.catalog,
        Provider::Codex,
        "verification",
        flow::Purpose::Work,
    );
    start(
        &mut p,
        lead.clone(),
        &[implementation.clone(), verification.clone()],
    )?;
    let next = [
        &implementation,
        &lead,
        &verification,
        &lead,
        &implementation,
        &lead,
        &verification,
        &lead,
    ];
    let mut turns = Vec::new();
    for (index, target) in next.iter().enumerate() {
        let mut proposal: flow::DecisionData<flow::RoleRequest> = serde_json::from_str(&decision(
            &p,
            flow::Action::Model {
                request: (*target).clone(),
            },
        ))?;
        if index > 0 {
            proposal.plan = None;
        }
        turns.push(json!({"text":serde_json::to_string(&proposal)?}));
    }
    let mut last: flow::DecisionData<flow::RoleRequest> =
        serde_json::from_str(&decision(&p, lead_supervision::complete()))?;
    last.plan = None;
    turns.push(json!({"text":serde_json::to_string(&last)?}));
    p.mode(Provider::Codex, "workflow")?;
    let root = p.root.path().join("codex");
    fs::write(root.join("workflow.json"), serde_json::to_vec(&turns)?)?;
    let mut host = Host::new();
    for _ in 0..9 {
        assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Advanced);
    }
    assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Completed);

    let report = p.store.report(p.task.id)?;
    assert_eq!(report.attempts.len(), 9);
    let sent: Vec<serde_json::Value> = fs::read_to_string(root.join("native-turns"))?
        .lines()
        .map(serde_json::from_str)
        .collect::<std::result::Result<_, _>>()?;
    assert_eq!(sent.len(), 9);
    let calls: Vec<Call> = report
        .attempts
        .iter()
        .zip(&sent)
        .map(|(attempt, turn)| {
            assert_eq!(attempt.inputs.len(), 1);
            let text = turn["params"]["input"][0]["text"].as_str().unwrap();
            // A message without rules starts with the task data.
            let (rules, data) = match text.split_once("\nTask data:\n") {
                Some(parts) => parts,
                None => ("", text.strip_prefix("Task data:\n").unwrap()),
            };
            assert_eq!(text.len() as u64, attempt.inputs[0].total_bytes);
            Ok(Call {
                role: &attempt.attempt.assignment.role,
                input: &attempt.inputs[0],
                rules,
                data: serde_json::from_str(data)?,
            })
        })
        .collect::<Result<_>>()?;
    let starts: Vec<serde_json::Value> = fs::read_to_string(root.join("thread-requests"))?
        .lines()
        .map(serde_json::from_str)
        .collect::<std::result::Result<_, _>>()?;
    assert_eq!(starts.len(), 9);
    // The first call of each role opens a thread; every later one resumes it.
    let fixed = [
        "handoff.task",
        "handoff.team",
        "workspace_root_entries",
        "root_listing_may_be_partial",
        "native_tool_context_is_partial",
    ];
    let mut lines = vec![
        "| call | role | conversation | shape | message bytes | session instruction bytes | bytes held by the conversation |"
            .to_owned(),
        "|---|---|---|---|---|---|---|".to_owned(),
    ];
    let (mut total, mut session_total, mut resumed_total, mut resumed_held, mut lead_calls) =
        (0, 0, 0, 0, 0);
    for (index, call) in calls.iter().enumerate() {
        let first = calls[..index].iter().find(|c| c.role == call.role);
        assert_eq!(call.input.resumed, first.is_some(), "call {index}");
        assert_eq!(
            starts[index]["method"],
            if first.is_some() {
                "thread/resume"
            } else {
                "thread/start"
            }
        );
        assert_eq!(call.input.lead, call.role == "orchestrator");
        assert_eq!(call.input.turn, 1);
        assert_eq!(call.input.purpose, Some(Purpose::Work));
        assert!(!call.input.decision_repair);
        assert!(call.input.pieces["execution"] > 0);
        assert_eq!(call.input.held.len(), fixed.len() + 1);
        // The fixed rules go to the thread's developer instructions, once per
        // connection, and never into the message; the record keeps their size
        // apart from the message bytes.
        let developer = starts[index]["developerInstructions"].as_str().unwrap();
        assert!(developer.starts_with("Execute the Sitta task"));
        assert_eq!(call.input.session_bytes, developer.len() as u64);
        assert!(!call.rules.contains("Execute the Sitta task"));
        assert_eq!(call.input.pieces["rules"], call.rules.len() as u64);
        let mut held = 0;
        if let Some(first) = first {
            // The resumed conversation keeps the pieces its first turn sent and
            // receives a line saying so instead of the bytes.
            assert_eq!(call.input.shape, PromptShape::Delta);
            assert_eq!(call.input.omitted, fixed);
            assert_eq!(call.input.held, first.input.held);
            assert!(call.rules.contains("still apply"), "{}", call.rules);
            assert!(call.rules.len() < 300, "{}", call.rules);
            for piece in ["workspace_root_entries", "root_listing_may_be_partial"] {
                assert!(call.data.get(piece).is_none());
                assert!(!call.input.pieces.contains_key(piece));
            }
            for piece in ["task", "team"] {
                assert!(call.data["handoff"].get(piece).is_none());
            }
            for piece in [
                "execution",
                "handoff.checkpoint",
                "feedback",
                "responsibilities",
            ] {
                assert!(call.input.pieces[piece] > 0, "{piece}");
            }
            held = fixed.iter().map(|piece| first.input.pieces[*piece]).sum();
            resumed_total += call.input.total_bytes;
            resumed_held += held;
        } else {
            assert_eq!(call.input.shape, PromptShape::Full);
            assert!(call.input.omitted.is_empty());
            assert!(call.rules.is_empty(), "{}", call.rules);
            for piece in fixed {
                assert!(call.input.pieces[piece] > 0, "{piece}");
            }
        }
        total += call.input.total_bytes;
        session_total += call.input.session_bytes;
        lead_calls += usize::from(call.input.lead);
        lines.push(format!(
            "| {} | {} | {} | {:?} | {} | {} | {} |",
            index + 1,
            call.role,
            if call.input.resumed { "resumed" } else { "new" },
            call.input.shape,
            call.input.total_bytes,
            call.input.session_bytes,
            held,
        ));
    }
    assert_eq!(lead_calls, 5);
    eprintln!("{}", lines.join("\n"));
    eprintln!(
        "calls {} (lead {lead_calls}, workers {}) · messages {total} bytes · mean {} bytes/call · session instructions {session_total} bytes handed to the CLI · resumed calls sent {} bytes and kept {} bytes in the conversation",
        calls.len(),
        calls.len() - lead_calls,
        total / calls.len() as u64,
        resumed_total,
        resumed_held,
    );
    let pieces: std::collections::BTreeMap<_, _> = calls[0].input.pieces.iter().collect();
    eprintln!("first call pieces: {pieces:?}");
    // The timeline shows each call's input next to its handoff.
    let (mut cursor, mut shown) = (None, 0);
    loop {
        let page = p.store.timeline(p.task.id, cursor.as_ref(), 200)?;
        shown += page
            .entries
            .iter()
            .filter(|e| e.text.starts_with("Model input · "))
            .count();
        if !page.has_more {
            break;
        }
        cursor = Some(page.cursor);
    }
    assert_eq!(shown, 9);
    Ok(())
}

/// The same four worker turns as the eight-handoff fixture, grouped by assigned
/// responsibility. Two same-role turns retain their native connection; accepted
/// responsibility results move directly to the next role in the lead's plan.
#[test]
fn planned_responsibilities_keep_four_worker_turns_without_intermediate_lead_calls() -> Result<()> {
    let mut p = Project::new()?;
    let models = setup(&mut p, &[Provider::Codex])?;
    let lead = request(
        &models.catalog,
        Provider::Codex,
        "orchestrator",
        Purpose::Work,
    );
    let implementation = request(
        &models.catalog,
        Provider::Codex,
        "implementation",
        Purpose::Work,
    );
    let verification = request(
        &models.catalog,
        Provider::Codex,
        "verification",
        Purpose::Work,
    );
    start(
        &mut p,
        lead.clone(),
        &[implementation.clone(), verification.clone()],
    )?;
    let actions = [
        flow::Action::Model {
            request: implementation.clone(),
        },
        flow::Action::Model {
            request: implementation,
        },
        lead_supervision::complete(),
        flow::Action::Model {
            request: verification,
        },
        lead_supervision::complete(),
        lead_supervision::complete(),
    ];
    let mut turns = Vec::new();
    for (index, action) in actions.into_iter().enumerate() {
        let mut value: serde_json::Value = serde_json::from_str(&decision(&p, action))?;
        if index == 0 {
            for duty in value["plan"]["responsibilities"].as_array_mut().unwrap() {
                duty["next"] = match duty["role"].as_str().unwrap() {
                    "orchestrator" => json!({"kind":"role","role":"implementation"}),
                    "implementation" => json!({"kind":"role","role":"verification"}),
                    _ => json!({"kind":"complete"}),
                };
            }
        } else {
            value["plan"] = serde_json::Value::Null;
        }
        if matches!(index, 1 | 3) {
            value["contribution"] = serde_json::Value::Null;
        }
        turns.push(json!({"text":value.to_string()}));
    }
    p.mode(Provider::Codex, "workflow")?;
    let root = p.root.path().join("codex");
    fs::write(root.join("workflow.json"), serde_json::to_vec(&turns)?)?;
    let mut host = Host::new();
    for _ in 0..4 {
        assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Advanced);
    }
    assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Completed);
    let report = p.store.report(p.task.id)?;
    let inputs: Vec<_> = report.attempts.iter().flat_map(|a| &a.inputs).collect();
    let sent: Vec<serde_json::Value> = fs::read_to_string(root.join("native-turns"))?
        .lines()
        .map(serde_json::from_str)
        .collect::<std::result::Result<_, _>>()?;
    assert_eq!(inputs.len(), 6);
    assert_eq!(sent.len(), 6);
    assert_eq!(inputs.iter().filter(|i| i.lead).count(), 2);
    assert_eq!(
        inputs
            .iter()
            .filter(|i| i.shape == PromptShape::Continuation)
            .count(),
        2
    );
    assert_eq!(inputs.iter().filter(|i| i.decision_repair).count(), 0);
    for (input, turn) in inputs.iter().zip(&sent) {
        assert_eq!(
            input.total_bytes,
            turn["params"]["input"][0]["text"].as_str().unwrap().len() as u64
        );
    }
    let total: u64 = inputs.iter().map(|i| i.total_bytes).sum();
    let session: u64 = inputs.iter().map(|i| i.session_bytes).sum();
    eprintln!("PLANNED_MEASUREMENT calls={} lead=2 workers=4 repairs=0 message_bytes={total} session_bytes={session} completed=true", inputs.len());
    Ok(())
}
