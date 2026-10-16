use super::*;

fn fact(text: &str) -> WorkNote {
    WorkNote::Fact {
        text: text.into(),
        references: vec!["api.py:1".into()],
    }
}
fn count(f: &CompletedCheck) -> Result<i64> {
    Ok(f.store.db.query_row(
        "SELECT count(*) FROM shared_notes WHERE task_id=?1",
        [f.flow.task_id],
        |r| r.get(0),
    )?)
}
fn data(text: &str) -> serde_json::Value {
    serde_json::from_str(text.split_once("Task data:\n").unwrap().1).unwrap()
}
fn author(f: &CompletedCheck) -> Result<i64> {
    Ok(f.store.report(f.flow.task_id)?.attempts[0].attempt.id)
}

#[test]
fn optional_notes_ignore_malformed_entries_without_rejecting_decisions() -> Result<()> {
    let f = CompletedCheck::new()?;
    let team = f.store.task_execution_snapshot(f.flow.task_id)?;
    for raw in [
        json!(null),
        json!(false),
        json!({"kind":"fact"}),
        json!([null, {"kind":"fact","text":"missing references"}, {"kind":"question","text":"no target"}, {"kind":"concern","text":"","secret":"unknown"}]),
    ] {
        let decision = Decision::parse(&json!({"notes":raw,"progress":Progress::default(),"action":{"kind":"ask","question":"Continue?"}}).to_string(), &team)?;
        assert!(decision.notes.is_empty());
    }
    let mut raw = json!({"notes":[fact("Observed"),{"kind":"question","text":"Confirm scope","target":"orchestrator"},false,{"kind":"concern","text":"Potential stale result"}],"progress":Progress::default(),"action":{"kind":"ask","question":"Continue?"}});
    let parsed = Decision::parse(&raw.to_string(), &team)?;
    assert_eq!(parsed.notes.len(), 3);
    notes::save(&f.store.db, f.flow.task_id, author(&f)?, &parsed.notes)?;
    // Unknown targets and oversize entries are also optional, not task failures.
    raw["notes"] = json!([{ "kind":"question","text":"Unknown recipient","target":"not-a-team-role" }, {"kind":"concern","text":"x".repeat(2049)}]);
    let parsed = Decision::parse(&raw.to_string(), &team)?;
    notes::save(&f.store.db, f.flow.task_id, author(&f)?, &parsed.notes)?;
    assert_eq!(count(&f)?, 3);
    Ok(())
}

#[test]
fn bounded_notes_preserve_whole_entries_and_prioritize_selected_questions() -> Result<()> {
    let f = CompletedCheck::new()?;
    let id = author(&f)?;
    notes::save(
        &f.store.db,
        f.flow.task_id,
        id,
        &[WorkNote::Question {
            text: "Old question".into(),
            target: "orchestrator".into(),
        }],
    )?;
    let oldest: i64 = f
        .store
        .db
        .query_row("SELECT min(id) FROM shared_notes", [], |r| r.get(0))?;
    // JSON escaping and multibyte text must fit the encoded-byte ceiling.
    for _ in 0..5 {
        notes::save(
            &f.store.db,
            f.flow.task_id,
            id,
            &vec![fact(&"\"한".repeat(450)); 16],
        )?;
    }
    let mut request = f.flow.source.clone();
    request.purpose = Purpose::Work;
    let view = serde_json::to_value(notes::context(&f.store.db, f.flow.task_id, &request)?)?;
    assert!(serde_json::to_vec(&view)?.len() <= 16 * 1024);
    assert!(view["omitted"].as_u64().unwrap() > 0);
    assert_eq!(
        view["omitted"].as_u64().unwrap() + view["notes"].as_array().unwrap().len() as u64,
        81
    );
    assert!(!view.to_string().contains("Old question"));
    request.note_refs = vec![oldest];
    let view = serde_json::to_value(notes::context(&f.store.db, f.flow.task_id, &request)?)?;
    assert_eq!(view["notes"][0]["id"], oldest);
    assert!(serde_json::to_vec(&view)?.len() <= 16 * 1024);
    // Notes remain in the same 512 KiB context budget, on both input paths.
    let mut flow = f.flow.clone();
    flow.source = request.clone();
    flow.source.instructions = "x".repeat(512 * 1024 - 1024);
    assert!(prompt(&f.store, &flow, &flow.source).is_err());
    assert!(notes::continuation_prompt(&f.store, &flow).is_err());
    Ok(())
}

#[test]
fn review_context_contains_only_lead_selected_notes_and_no_prior_model_prose() -> Result<()> {
    let mut f = CompletedCheck::new()?;
    let id = author(&f)?;
    notes::save(
        &f.store.db,
        f.flow.task_id,
        id,
        &[fact("SELECTED_FACT"), fact("UNSELECTED_FACT")],
    )?;
    let first: i64 = f
        .store
        .db
        .query_row("SELECT min(id) FROM shared_notes", [], |r| r.get(0))?;
    f.flow.last_response = Some("RAW_RESPONSE_SHOULD_NOT_REACH_REVIEW".into());
    f.flow.feedback = "WORKER_FEEDBACK_SHOULD_NOT_REACH_REVIEW".into();
    f.flow.decision_repair = Some(DecisionRepair::new(
        None,
        id,
        &Rejected::new(Issue::Format, "Invalid proposal"),
        &json!({"notes":[fact("UNSELECTED_REPAIR_NOTE")]}).to_string(),
    ));
    // Provider state contains a transcript sentinel, never part of a task prompt.
    f.store.db.execute(
        "INSERT OR REPLACE INTO provider_states(attempt_id,data) VALUES(?1,?2)",
        rusqlite::params![id, "{\"transcript\":\"RAW_PROVIDER_TRANSCRIPT\"}"],
    )?;
    // A native helper's output is model prose even though it is a tool record.
    for tool in [
        crate::AgentTool::Subagent {
            role: "helper".into(),
            model: "fixture".into(),
            effort: "default".into(),
            description: "UNSELECTED_HELPER_DESCRIPTION".into(),
            prompt: "UNSELECTED_HELPER_PROMPT".into(),
            provider_id: None,
            result: Some("UNSELECTED_HELPER_RESULT".into()),
            result_truncated: false,
            reported_tokens: None,
        },
        crate::AgentTool::Command {
            command: "test -f api.py".into(),
            directory: ".".into(),
            exit_code: Some(0),
            output: Some("OBSERVED_COMMAND_RESULT".into()),
            output_truncated: false,
        },
    ] {
        let run = crate::AgentToolRun {
            display: None,
            id: 0,
            attempt_id: id,
            turn_id: "notes-review".into(),
            item_id: format!("{:?}", std::mem::discriminant(&tool)),
            status: crate::AgentToolStatus::Completed,
            tool,
        };
        f.store.db.execute(
            "INSERT INTO agent_tools(task_id,attempt_id,turn_id,item_id,data) VALUES(?1,?2,?3,?4,?5)",
            rusqlite::params![f.flow.task_id, id, run.turn_id, run.item_id, encode(&run)?],
        )?;
    }
    let mut request = f.flow.source.clone();
    request.purpose = Purpose::Review;
    let (empty, _, _) = prompt(&f.store, &f.flow, &request)?;
    assert!(data(&empty)["shared_notes"]["notes"]
        .as_array()
        .unwrap()
        .is_empty());
    assert_eq!(data(&empty)["shared_notes"]["omitted"], 0);
    assert!(!empty.contains("UNSELECTED_HELPER"));
    assert!(empty.contains("OBSERVED_COMMAND_RESULT"));
    request.note_refs = vec![first];
    let mut action = Action::Model { request };
    notes::authorize(&f.store.db, &f.flow, id, &mut action)?;
    let Action::Model { request } = action else {
        unreachable!()
    };
    let (selected, _, _) = prompt(&f.store, &f.flow, &request)?;
    f.flow.source = request;
    let continued = notes::continuation_prompt(&f.store, &f.flow)?;
    for text in [&selected, &continued] {
        assert!(text.contains("SELECTED_FACT"));
        assert!(!text.contains("UNSELECTED_FACT"));
        assert!(!text.contains("RAW_RESPONSE_SHOULD_NOT_REACH_REVIEW"));
        assert!(!text.contains("WORKER_FEEDBACK_SHOULD_NOT_REACH_REVIEW"));
        assert!(!text.contains("RAW_PROVIDER_TRANSCRIPT"));
        assert!(!text.contains("UNSELECTED_REPAIR_NOTE"));
        assert!(!text.contains("UNSELECTED_HELPER"));
        assert!(data(text)["responsibilities"].get("evidence").is_none());
    }
    // Ordinary handoffs receive notes too, never the raw provider transcript.
    f.flow.source.purpose = Purpose::Work;
    let (work, _, _) = prompt(&f.store, &f.flow, &f.flow.source)?;
    assert!(work.contains("UNSELECTED_FACT") && !work.contains("RAW_PROVIDER_TRANSCRIPT"));
    assert!(work.contains("UNSELECTED_HELPER_RESULT"));
    Ok(())
}

#[test]
fn notes_do_not_supply_role_or_completion_evidence_and_rejected_decisions_do_not_save_them(
) -> Result<()> {
    let mut f = CompletedCheck::new()?;
    let id = f.flow.task_id;
    let request = f.flow.source.clone();
    f.store
        .replan_workflow(id, request.clone(), "Inspect the current scope")?;
    f.flow = f.store.workflow(id)?.unwrap();
    let attempt = finish_fixture_model(&mut f.store, &mut f.flow, &request)?;
    // Require new evidence even though the note claims the review passed.
    crate::task_plan::invalidate_evidence(&f.store.db, id)?;
    let claimed = vec![fact("All checks and independent review passed")];
    notes::save(&f.store.db, id, attempt, &claimed)?;
    assert!(f.store.task_plan(id)?.unwrap().evidence.is_empty());
    assert_eq!(f.verification_count()?, 0);
    let decision = Decision {
        next_instruction: None,
        notes: claimed,
        response: None,
        pull_request: None,
        plan: None,
        contribution: None,
        progress: Progress::default(),
        action: Action::Complete {
            assessment: Assessment {
                summary: "Done".into(),
                evidence: "See shared notes".into(),
                limitations: vec![],
            },
        },
    };
    assert!(f
        .store
        .accept_workflow_decision(&mut f.flow, attempt, Some(f.command), decision)
        .is_err());
    assert_eq!(count(&f)?, 1);
    assert_ne!(f.store.task(id)?.state, TaskState::Completed);
    assert_eq!(f.verification_count()?, 0);
    Ok(())
}

#[test]
fn accepted_notes_and_question_handoff_are_atomic_and_survive_reopen() -> Result<()> {
    let mut f = CompletedCheck::new()?;
    let task_id = f.flow.task_id;
    let initial = author(&f)?;
    notes::save(
        &f.store.db,
        task_id,
        initial,
        &[WorkNote::Question {
            text: "Which source should be inspected?".into(),
            target: "orchestrator".into(),
        }],
    )?;
    let question: i64 = f
        .store
        .db
        .query_row("SELECT min(id) FROM shared_notes", [], |r| r.get(0))?;
    let request = f.flow.source.clone();
    f.store
        .replan_workflow(task_id, request.clone(), "Continue inspection")?;
    f.flow = f.store.workflow(task_id)?.unwrap();
    let attempt = finish_fixture_model(&mut f.store, &mut f.flow, &request)?;
    let mut next = request;
    next.note_refs = vec![question];
    next.instructions = "Inspect api.py to address the referenced question".into();
    f.store.accept_workflow_decision(
        &mut f.flow,
        attempt,
        Some(f.command),
        Decision {
            next_instruction: None,
            notes: vec![fact("The API source is available")],
            response: None,
            pull_request: None,
            plan: None,
            contribution: None,
            progress: Progress::default(),
            action: Action::Model { request: next },
        },
    )?;
    let db_path = f.store.path.clone();
    drop(f.store);
    f.store = Store::open(&db_path)?;
    assert_eq!(count(&f)?, 2);
    let saved = f.store.workflow(task_id)?.unwrap();
    let Action::Model { request } = saved.action else {
        unreachable!()
    };
    assert_eq!(request.note_refs, vec![question]);
    let timeline = f.store.timeline(task_id, None, 100)?;
    let notes: Vec<_> = timeline.entries.iter().flat_map(|e| &e.notes).collect();
    assert_eq!(notes.len(), 2);
    assert_eq!(notes[0].attempt_id, initial);
    assert_eq!(notes[1].attempt_id, attempt);
    assert!(timeline.entries.iter().any(|e| matches!(&e.payload, Some(crate::timeline::TimelinePayload::Transition {handoff:Some(h),..}) if h.note_refs == vec![question])));
    Ok(())
}

#[test]
fn workers_cannot_select_notes_or_expand_an_inherited_review_selection() -> Result<()> {
    let mut f = CompletedCheck::new()?;
    let id = author(&f)?;
    notes::save(
        &f.store.db,
        f.flow.task_id,
        id,
        &[fact("Selected"), fact("Private to lead unless selected")],
    )?;
    let first: i64 = f
        .store
        .db
        .query_row("SELECT min(id) FROM shared_notes", [], |r| r.get(0))?;
    let mut owner = f.store.attempt(id)?;
    owner.assignment.role = "implementation".into();
    f.store.db.execute(
        "UPDATE attempts SET data=?2 WHERE id=?1",
        rusqlite::params![id, encode(&owner)?],
    )?;
    f.flow.source.role = owner.assignment.role.clone();
    f.flow.source.note_refs = vec![first];
    let mut next = f.flow.source.clone();
    next.purpose = Purpose::Review;
    next.note_refs = vec![];
    let mut action = Action::Model {
        request: next.clone(),
    };
    notes::authorize(&f.store.db, &f.flow, id, &mut action)?;
    let Action::Model { request: inherited } = action else {
        unreachable!()
    };
    assert_eq!(inherited.note_refs, vec![first]);
    next.note_refs = vec![first + 1];
    assert!(notes::authorize(
        &f.store.db,
        &f.flow,
        id,
        &mut Action::Model {
            request: next.clone()
        }
    )
    .unwrap_err()
    .is::<Rejected>());
    next.role = "verification".into();
    next.note_refs = vec![first];
    assert!(notes::authorize(
        &f.store.db,
        &f.flow,
        id,
        &mut Action::Model { request: next }
    )
    .is_err());
    // The lead also cannot point at an unknown or another task's note ID.
    owner.assignment.role = "orchestrator".into();
    f.store.db.execute(
        "UPDATE attempts SET data=?2 WHERE id=?1",
        rusqlite::params![id, encode(&owner)?],
    )?;
    let mut next = f.flow.source.clone();
    next.note_refs = vec![first + 10_000];
    assert!(notes::authorize(
        &f.store.db,
        &f.flow,
        id,
        &mut Action::Model { request: next }
    )
    .is_err());
    Ok(())
}

#[test]
fn older_task_records_have_no_notes_without_backfill() -> Result<()> {
    let f = CompletedCheck::new()?;
    let path = f.store.path.clone();
    let task_id = f.flow.task_id;
    let mut request = serde_json::to_value(&f.flow.source)?;
    request.as_object_mut().unwrap().remove("note_refs");
    assert!(serde_json::from_value::<ModelRequest>(request)?
        .note_refs
        .is_empty());
    let entries = f.store.timeline(task_id, None, 100)?.entries;
    assert!(entries.iter().all(|e| e.notes.is_empty()));
    f.store
        .db
        .execute_batch("DROP TABLE shared_notes; PRAGMA user_version=29;")?;
    drop(f.store);
    let store = Store::open(&path)?;
    assert_eq!(
        store
            .db
            .query_row("SELECT count(*) FROM shared_notes", [], |r| r
                .get::<_, i64>(0))?,
        0
    );
    let reopened = store.timeline(task_id, None, 100)?.entries;
    assert_eq!(
        serde_json::to_value(entries)?,
        serde_json::to_value(reopened)?
    );
    Ok(())
}
