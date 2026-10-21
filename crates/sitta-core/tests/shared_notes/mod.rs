use super::*;

fn with_notes(text: String, enabled: bool, label: &str) -> String {
    if !enabled {
        return text;
    }
    let mut decision: serde_json::Value = serde_json::from_str(&text).unwrap();
    decision["notes"] = json!([
        {"kind":"fact","text":label,"references":["api.py:1"]},
        {"kind":"question","text":"Does the greeting preserve the public response shape?","target":"orchestrator"},
        {"kind":"concern","text":"Whitespace-only names need a product decision"},
        {"kind":"fact","text":"Malformed optional note without references"}
    ]);
    decision.to_string()
}
fn saved_notes(p: &Project) -> Result<Vec<flow::SharedNote>> {
    Ok(p.store
        .timeline(p.task.id, None, 100)?
        .entries
        .into_iter()
        .flat_map(|e| e.notes)
        .collect())
}

#[test]
fn shared_notes_survive_role_handoff_reopen_and_user_model_switch_without_extra_calls() -> Result<()>
{
    for enabled in [false, true] {
        let mut p = Project::new()?;
        let models = setup(
            &mut p,
            &[Provider::Codex, Provider::Claude, Provider::Antigravity],
        )?;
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
            &with_notes(
                decision(
                    &p,
                    flow::Action::Model {
                        request: worker.clone(),
                    },
                ),
                enabled,
                "LEAD_FACT",
            ),
            None,
        )?;
        assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Advanced);
        let before = saved_notes(&p)?;
        assert_eq!(before.len(), if enabled { 3 } else { 0 });
        p.reopen()?;
        assert_eq!(saved_notes(&p)?, before);
        response(
            &p,
            Provider::Claude,
            &with_notes(
                decision(&p, lead_supervision::complete()),
                enabled,
                "WORKER_FACT",
            ),
            Some(GOOD),
        )?;
        assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Advanced);
        let accumulated = saved_notes(&p)?;
        assert_eq!(accumulated.len(), if enabled { 6 } else { 0 });
        if enabled {
            assert_ne!(accumulated[0].attempt_id, accumulated[3].attempt_id);
            assert_eq!(accumulated[0].role, "orchestrator");
            assert_eq!(accumulated[3].role, "implementation");
        }
        // Switch the same lead role through the existing user-authorized quota
        // path. An unavailable candidate does not submit a provider turn.
        p.mode(Provider::Codex, "quota-high")?;
        assert!(matches!(
            models.advance(&mut p, &mut host)?,
            flow::Status::QuotaWait { .. }
        ));
        let revision = p.store.workflow(p.task.id)?.unwrap().revision;
        let replacement = request(
            &models.catalog,
            Provider::Antigravity,
            "orchestrator",
            flow::Purpose::Work,
        )
        .model;
        p.store.answer_limit(
            p.task.id,
            revision,
            LimitChoice::Switch {
                model: replacement.clone(),
                effort: Some(Effort::ModelDefined),
            },
        )?;
        p.reopen()?;
        assert_eq!(saved_notes(&p)?, accumulated);
        assert_eq!(p.store.task_model_changes(p.task.id)?[0].model, replacement);
        response(
            &p,
            Provider::Antigravity,
            &with_notes(
                decision(&p, lead_supervision::complete()),
                enabled,
                "REPLACEMENT_FACT",
            ),
            None,
        )?;
        assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Advanced);
        assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Completed);
        let report = p.store.report(p.task.id)?;
        assert_eq!(report.attempts.len(), 3);
        assert!(report.attempts.iter().all(|a| a.submitted_turns == Some(1)));
        assert_eq!(report.attempts[2].attempt.assignment.model, replacement);
        assert_eq!(saved_notes(&p)?.len(), if enabled { 9 } else { 0 });
        // Optional notes neither create repair turns nor act as role evidence.
        assert!(!p
            .store
            .events(p.task.id)?
            .iter()
            .any(|e| e.kind == "decision_rejected"));
        if enabled {
            let plan = p.store.task_plan(p.task.id)?.unwrap();
            assert!(!serde_json::to_string(&plan.evidence)?.contains("FACT"));
        }
    }
    Ok(())
}

/// The same three-role, nine-call task as the input measurement, with every
/// decision leaving three notes and the lead selecting notes for each handoff.
/// Each call's record says how many notes the task held, how many the lead
/// selected and how many went out at what size; the report counts the notes
/// each attempt wrote. A review receives only the selection.
#[test]
fn note_use_is_measured_per_call_on_a_synthetic_task() -> Result<()> {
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
        flow::Purpose::Review,
    );
    start(
        &mut p,
        lead.clone(),
        &[implementation.clone(), verification.clone()],
    )?;
    // Each accepted decision stores three notes, so call k writes notes
    // 3k-2..=3k. `selections[k]` is what decision k+1 hands over: the lead
    // gives the review two of the implementation's notes and the next
    // implementation round one of the review's.
    let selections: [&[i64]; 8] = [&[], &[], &[4, 5], &[], &[10], &[], &[16, 17], &[]];
    let roles = [
        &implementation,
        &lead,
        &verification,
        &lead,
        &implementation,
        &lead,
        &verification,
        &lead,
    ];
    let targets: Vec<_> = roles
        .iter()
        .zip(selections)
        .map(|(role, refs)| flow::ModelRequest {
            note_refs: refs.to_vec(),
            ..(*role).clone()
        })
        .collect();
    let mut turns = Vec::new();
    for (index, target) in targets.iter().enumerate() {
        let mut proposal: serde_json::Value = serde_json::from_str(&with_notes(
            decision(
                &p,
                flow::Action::Model {
                    request: target.clone(),
                },
            ),
            true,
            &format!("FACT_{}", index + 1),
        ))?;
        if index > 0 {
            proposal["plan"] = serde_json::Value::Null;
        }
        turns.push(json!({"text":proposal.to_string()}));
    }
    let mut last: serde_json::Value = serde_json::from_str(&with_notes(
        decision(&p, lead_supervision::complete()),
        true,
        "FACT_9",
    ))?;
    last["plan"] = serde_json::Value::Null;
    turns.push(json!({"text":last.to_string()}));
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
    assert_eq!(saved_notes(&p)?.len(), 27);
    let mut lines = vec![
        "| call | role | purpose | notes held | selected | sent | note bytes | shared_notes piece | message bytes | written |".to_owned(),
        "|---|---|---|---:|---:|---:|---:|---:|---:|---:|".to_owned(),
    ];
    let (mut sent, mut bytes, mut total) = (0, 0, 0);
    for (index, a) in report.attempts.iter().enumerate() {
        assert_eq!(a.inputs.len(), 1);
        let input = &a.inputs[0];
        let notes = input.notes;
        // Decision k chooses the notes call k+1 receives.
        let selected = index
            .checked_sub(1)
            .map_or(0, |previous| selections[previous].len() as u64);
        assert_eq!(notes.held, 3 * index as u64, "call {}", index + 1);
        assert_eq!(notes.selected, selected, "call {}", index + 1);
        // A review sees only the selection; everything else fits the ceiling.
        let expected = if input.purpose == Some(Purpose::Review) {
            selected
        } else {
            notes.held
        };
        assert_eq!(notes.sent, expected, "call {}", index + 1);
        assert_eq!(notes.bytes == 0, notes.sent == 0);
        assert!(notes.bytes <= input.pieces["shared_notes"]);
        assert_eq!(a.notes_written, 3);
        sent += notes.sent;
        bytes += notes.bytes;
        total += input.total_bytes;
        lines.push(format!(
            "| {} | {} | {:?} | {} | {} | {} | {} | {} | {} | {} |",
            index + 1,
            a.attempt.assignment.role,
            input.purpose.unwrap(),
            notes.held,
            notes.selected,
            notes.sent,
            notes.bytes,
            input.pieces["shared_notes"],
            input.total_bytes,
            a.notes_written
        ));
    }
    eprintln!("{}", lines.join("\n"));
    eprintln!(
        "calls 9 · notes written 27 · notes delivered {sent} ({bytes} bytes) · messages {total} bytes · note share {:.1}%",
        bytes as f64 * 100. / total as f64
    );
    // The timeline shows the note use next to each call's input.
    let shown = p
        .store
        .timeline(p.task.id, None, 200)?
        .entries
        .iter()
        .filter(|e| e.detail.contains("shared notes: sent "))
        .count();
    assert_eq!(shown, 8);
    Ok(())
}
