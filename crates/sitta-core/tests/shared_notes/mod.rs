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
