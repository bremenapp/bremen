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
/// which completes. Every later call of a role resumes that role's conversation.
#[test]
fn three_roles_five_exchanges_record_each_call_and_its_unchanged_share() -> Result<()> {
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
            let (rules, data) = text.split_once("\nTask data:\n").unwrap();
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
        "rules",
        "handoff.task",
        "handoff.team",
        "workspace_root_entries",
        "root_listing_may_be_partial",
        "native_tool_context_is_partial",
    ];
    let mut lines = vec![
        "| call | role | conversation | shape | bytes | unchanged bytes | unchanged share |"
            .to_owned(),
        "|---|---|---|---|---|---|---|".to_owned(),
    ];
    let (mut total, mut resumed_total, mut resumed_unchanged, mut lead_calls) = (0, 0, 0, 0);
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
        assert_eq!(call.input.shape, PromptShape::Full);
        assert!(call.input.pieces["execution"] > 0);
        let unchanged: u64 = fixed.iter().map(|piece| call.input.pieces[*piece]).sum();
        if let Some(first) = first {
            // The resumed conversation already received exactly these bytes.
            assert_eq!(call.rules, first.rules);
            for piece in ["workspace_root_entries", "root_listing_may_be_partial"] {
                assert_eq!(call.data[piece], first.data[piece]);
            }
            assert_eq!(call.data["handoff"]["team"], first.data["handoff"]["team"]);
            // Only the task state differs between calls: Ready, then Waiting.
            for field in ["id", "request", "workspace", "team"] {
                assert_eq!(
                    call.data["handoff"]["task"][field],
                    first.data["handoff"]["task"][field]
                );
            }
            resumed_total += call.input.total_bytes;
            resumed_unchanged += unchanged;
        }
        total += call.input.total_bytes;
        lead_calls += usize::from(call.input.lead);
        lines.push(format!(
            "| {} | {} | {} | {:?} | {} | {} | {:.1}% |",
            index + 1,
            call.role,
            if call.input.resumed { "resumed" } else { "new" },
            call.input.shape,
            call.input.total_bytes,
            unchanged,
            100.0 * unchanged as f64 / call.input.total_bytes as f64
        ));
    }
    assert_eq!(lead_calls, 5);
    eprintln!("{}", lines.join("\n"));
    eprintln!(
        "calls {} (lead {lead_calls}, workers {}) · total {total} bytes · mean {} bytes/call · resumed calls {} bytes of which unchanged {} ({:.1}%)",
        calls.len(),
        calls.len() - lead_calls,
        total / calls.len() as u64,
        resumed_total,
        resumed_unchanged,
        100.0 * resumed_unchanged as f64 / resumed_total as f64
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
