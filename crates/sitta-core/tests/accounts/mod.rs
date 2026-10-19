use super::*;

#[test]
fn account_limit_waits_for_explicit_selection_and_executes_only_that_profile() -> Result<()> {
    for provider_id in [Provider::Codex, Provider::Claude] {
        let mut p = Project::new()?;
        let mut models = setup(&mut p, &[provider_id])?;
        let first = request(
            &models.catalog,
            provider_id,
            "orchestrator",
            flow::Purpose::Work,
        );
        models.clients[0].account = Some(first.model.account.clone());
        let profile = p.root.path().join("second-profile");
        fs::create_dir(&profile)?;
        fs::write(profile.join("fixture-account"), "second@example.test")?;
        fs::write(profile.join("fixture-mode"), "workflow")?;
        let mut second = models.clients[0].clone();
        second.profile = Some(profile.clone());
        second.account = None;
        let discovery = second.discover(&mut p.store, &p.workspace)?;
        let capabilities = discovery.capabilities();
        let other = capabilities[0].model.clone();
        assert_ne!(other.account, first.model.account);
        assert_eq!(other.model, first.model.model);
        second.account = Some(other.account.clone());
        for cap in &capabilities {
            models.policy.models.push(ModelPolicy {
                model: cap.model.clone(),
                allow_workspace_write: true,
                limits: discovery
                    .observations()
                    .iter()
                    .map(|o| QuotaLimit {
                        window: o.bucket.window.clone(),
                        max_percent: 80.,
                        max_age_ms: 60_000,
                        continue_until_reset: None,
                    })
                    .collect(),
            });
        }
        models.catalog.extend(capabilities);
        models.clients.push(second.clone());
        start(&mut p, first.clone(), &[])?;
        let original = p.store.execution_snapshot(p.task.team.unwrap())?;
        p.mode(
            provider_id,
            if provider_id == Provider::Codex {
                "quota-high"
            } else {
                "high"
            },
        )?;
        // The limit waits for the reset until the user picks another account.
        for _ in 0..2 {
            assert!(matches!(
                models.advance(&mut p, &mut Host::new())?,
                flow::Status::QuotaWait { .. }
            ));
            assert!(p.store.report(p.task.id)?.attempts.is_empty());
            assert!(p.store.task_model_changes(p.task.id)?.is_empty());
        }
        let question = p.store.limit_question(p.task.id)?.unwrap();
        assert!(question.waiting);
        assert!(question.models.iter().any(|c| c.model == other));
        // A profile that was signed into another account must fail before a turn.
        fs::write(profile.join("fixture-account"), "unexpected@example.test")?;
        assert!(second.discover(&mut p.store, &p.workspace).is_err());
        assert!(!p
            .root
            .path()
            .join(provider_id.name())
            .join("account-turns")
            .exists());
        fs::write(profile.join("fixture-account"), "second@example.test")?;
        let revision = p.store.workflow(p.task.id)?.unwrap().revision;
        p.store.answer_limit(
            p.task.id,
            revision,
            LimitChoice::Switch {
                model: other.clone(),
                effort: Some(Effort::from("high")),
            },
        )?;
        assert!(p
            .store
            .answer_limit(p.task.id, revision, LimitChoice::Stop)
            .is_err());
        p.reopen()?;
        assert_eq!(p.store.execution_snapshot(p.task.team.unwrap())?, original);
        let changes = p.store.task_model_changes(p.task.id)?;
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].previous, first.model);
        assert_eq!(changes[0].model, other);
        response(
            &p,
            provider_id,
            &decision(
                &p,
                flow::Action::Complete {
                    assessment: Assessment {
                        summary: "Done".into(),
                        evidence: "Read unchanged fixture".into(),
                        limitations: vec![],
                    },
                },
            ),
            None,
        )?;
        assert_eq!(
            models.advance(&mut p, &mut Host::new())?,
            flow::Status::Advanced
        );
        assert_eq!(
            models.advance(&mut p, &mut Host::new())?,
            flow::Status::Completed
        );
        let attempts = p.store.report(p.task.id)?.attempts;
        assert_eq!(attempts.len(), 1);
        assert_eq!(attempts[0].attempt.assignment.model, other);
        assert_eq!(
            fs::read_to_string(p.root.path().join(provider_id.name()).join("account-turns"))?,
            "second@example.test\n"
        );
    }
    Ok(())
}
