use super::*;

#[test]
fn model_decision_repair_cannot_mask_changed_state() -> Result<()> {
    struct BoundaryHost {
        mode: &'static str,
        db: std::path::PathBuf,
        workspace: std::path::PathBuf,
        task: i64,
        acted: bool,
    }
    impl flow::Host for BoundaryHost {
        fn codex_approval(
            &mut self,
            request: &codex::CodexApproval,
        ) -> Result<Option<codex::ApprovalDecision>> {
            Host::new().codex_approval(request)
        }

        fn activity(&mut self, event: flow::Activity<'_>) {
            if !matches!(event, flow::Activity::Stopped { .. }) || self.acted {
                return;
            }
            self.acted = true;
            let mut store = Store::open(&self.db).unwrap();
            match self.mode {
                "files" => {
                    fs::write(self.workspace.join("external-change"), "not model work").unwrap()
                }
                "checkpoint" => {
                    store
                        .reconcile_workspace(self.task, Progress::default())
                        .unwrap();
                }
                "cancel" => store.cancel_task(self.task).unwrap(),
                "message" => {
                    store
                        .send_message(self.task, "supersede", "Inspect another case instead")
                        .unwrap();
                }
                "uncertain" => {}
                _ => unreachable!(),
            }
        }
        fn command_permission(&mut self, _: &CommandRequest) -> Result<Option<CommandPermission>> {
            unreachable!()
        }
        fn command_stop(&mut self, _: &CommandRun) -> Result<CommandStop> {
            unreachable!()
        }
        fn cancelled(&mut self, _: flow::Active) -> Result<bool> {
            Ok(false)
        }
        fn agent_stop(
            &mut self,
            attempt: &Attempt,
            turn: &str,
            _: &[AgentToolRun],
        ) -> Result<Option<AgentStop>> {
            Ok(Some(AgentStop {
                scope: sitta_core::StopScope::AllWriters,
                attempt_id: attempt.id,
                turn_id: turn.into(),
                external_writers_stopped: self.mode != "uncertain",
                detail: "fixture boundary evidence".into(),
            }))
        }
    }
    for mode in ["files", "checkpoint", "cancel", "message"] {
        let mut p = Project::new()?;
        let models = setup(&mut p, &[Provider::Codex])?;
        let first = request(
            &models.catalog,
            Provider::Codex,
            "orchestrator",
            flow::Purpose::Work,
        );
        start(&mut p, first, &[])?;
        response(&p, Provider::Codex, &missing_plan(&p)?, None)?;
        if mode == "uncertain" {
            p.use_legacy_cleanup()?;
            let path = p.root.path().join("codex/workflow.json");
            let mut data: serde_json::Value = serde_json::from_slice(&fs::read(&path)?)?;
            data["native_commands"] = json!([["/usr/bin/true"]]);
            fs::write(path, serde_json::to_vec(&data)?)?;
        }
        let mut host = BoundaryHost {
            mode,
            db: p.db.clone(),
            workspace: p.workspace.clone(),
            task: p.task.id,
            acted: false,
        };
        let status = models.advance(&mut p, &mut host)?;
        assert!(
            p.store
                .workflow(p.task.id)?
                .unwrap()
                .decision_repair
                .is_none(),
            "{mode}: {status:?}"
        );
        assert_eq!(p.store.report(p.task.id)?.attempts.len(), 1);
        assert!(p.store.task_plan(p.task.id)?.is_none());
        match mode {
            "message" => {
                assert_eq!(status, flow::Status::Advanced);
                assert_eq!(p.store.pending_messages(p.task.id)?, 0);
                assert!(p.store.workflow(p.task.id)?.unwrap().user_message.is_some());
            }
            "cancel" => assert_eq!(status, flow::Status::Interrupted),
            _ => assert!(
                matches!(status, flow::Status::Paused(_)),
                "{mode}: {status:?}"
            ),
        }
        if mode == "uncertain" {
            assert_eq!(p.store.task(p.task.id)?.state, TaskState::Blocked);
        }
    }
    Ok(())
}

fn complete() -> flow::Action {
    flow::Action::Complete {
        assessment: Assessment {
            summary: "Repaired the greeting".into(),
            evidence: "Compared the saved API with the requested trimming behavior".into(),
            limitations: vec![],
        },
    }
}

fn missing_plan(p: &Project) -> Result<String> {
    let mut value: serde_json::Value = serde_json::from_str(&decision(p, complete()))?;
    value["plan"] = serde_json::Value::Null;
    value["response"] = json!("REJECTED-RESPONSE-MARKER");
    Ok(value.to_string())
}

#[test]
fn model_decision_repair_preserves_artifacts_and_execution_across_reopen() -> Result<()> {
    for which in PROVIDERS {
        let mut p = Project::new()?;
        let models = setup(&mut p, &[which])?;
        let first = request(&models.catalog, which, "orchestrator", flow::Purpose::Work);
        start(&mut p, first.clone(), &[])?;
        let rejected = missing_plan(&p)?;
        response(&p, which, &rejected, Some(GOOD))?;
        if matches!(which, Provider::Codex) {
            let path = p.root.path().join("codex/workflow.json");
            let mut data: serde_json::Value = serde_json::from_slice(&fs::read(&path)?)?;
            data["native_commands"] = json!([["/bin/sh", "-c", "printf x >> repair-count"]]);
            fs::write(path, serde_json::to_vec(&data)?)?;
        }
        let mut host = Host::new();
        assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Advanced);
        assert_eq!(fs::read_to_string(p.workspace.join("api.py"))?, GOOD);
        assert!(p.store.task_plan(p.task.id)?.is_none());
        assert!(p.store.commands(p.task.id)?.is_empty());
        let saved = p.store.workflow(p.task.id)?.unwrap();
        assert!(saved.last_response.is_none());
        assert!(saved.active.is_none());
        let repair = saved.decision_repair.as_ref().unwrap();
        assert!(!repair.repeated);
        assert!(repair.reason.contains("assign responsibilities"));
        assert_eq!(repair.rejected_response, rejected);
        let old_attempt = repair.attempt_id;
        let page = p.store.timeline(p.task.id, None, 200)?;
        assert!(page
            .entries
            .iter()
            .any(|e| e.text.contains("Response repair requested")));
        assert!(!page
            .entries
            .iter()
            .any(|e| e.kind == timeline::TimelineKind::Response));
        let usage_before = p.store.report(p.task.id)?.attempts[0].usage.clone();
        p.reopen()?;
        assert_eq!(p.store.report(p.task.id)?.attempts.len(), 1);
        assert_eq!(
            p.store
                .workflow(p.task.id)?
                .unwrap()
                .decision_repair
                .unwrap()
                .attempt_id,
            old_attempt
        );
        response(&p, which, &decision(&p, complete()), None)?;
        assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Advanced);
        assert!(p
            .store
            .workflow(p.task.id)?
            .unwrap()
            .decision_repair
            .is_none());
        assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Completed);
        assert_eq!(fs::read_to_string(p.workspace.join("api.py"))?, GOOD);
        let report = p.store.report(p.task.id)?;
        assert_eq!(report.attempts.len(), 2);
        assert_eq!(
            serde_json::to_value(&report.attempts[0].usage)?,
            serde_json::to_value(usage_before)?
        );
        for entry in &report.attempts {
            assert_eq!(entry.attempt.assignment.model, first.model);
            assert_eq!(entry.attempt.assignment.role, first.role);
            assert_eq!(entry.attempt.outcome, Some(Outcome::Succeeded));
            assert!(entry.attempt.stop.as_ref().unwrap().confirmed());
        }
        assert_eq!(host.calls, 0);
        if matches!(which, Provider::Codex) {
            assert_eq!(fs::read_to_string(p.workspace.join("repair-count"))?, "x");
            assert_eq!(
                p.store
                    .agent_tools(p.task.id, 0, 100)?
                    .iter()
                    .filter(|t| matches!(t.tool, AgentTool::Command { .. }))
                    .count(),
                1
            );
            let rows = fs::read_to_string(p.root.path().join("codex/thread-requests"))?;
            let rows: Vec<serde_json::Value> = rows
                .lines()
                .map(serde_json::from_str)
                .collect::<std::result::Result<_, _>>()?;
            assert_eq!(rows.len(), 2);
            assert_eq!(rows[1]["method"], "thread/resume");
            assert_eq!(rows[0]["thread"], rows[1]["thread"]);
            let prompt = fs::read_to_string(p.root.path().join("codex/turn-params"))?;
            assert!(prompt.contains("assign responsibilities"));
            assert!(prompt.contains("REJECTED-RESPONSE-MARKER"));
        }
    }
    Ok(())
}

#[test]
fn model_decision_repair_stops_repeated_categories_even_when_errors_cycle() -> Result<()> {
    let mut p = Project::new()?;
    let models = setup(&mut p, &[Provider::Codex])?;
    let first = request(
        &models.catalog,
        Provider::Codex,
        "orchestrator",
        flow::Purpose::Work,
    );
    start(&mut p, first, &[])?;
    let mut host = Host::new();
    for (i, text) in [
        "not JSON".into(),
        missing_plan(&p)?,
        "still not JSON".into(),
    ]
    .iter()
    .enumerate()
    {
        response(&p, Provider::Codex, text, None)?;
        let status = models.advance(&mut p, &mut host)?;
        if i < 2 {
            assert_eq!(status, flow::Status::Advanced);
        } else {
            assert!(matches!(status, flow::Status::Paused(ref s) if s.contains("recurr")));
        }
    }
    p.reopen()?;
    assert!(
        p.store
            .workflow(p.task.id)?
            .unwrap()
            .decision_repair
            .unwrap()
            .repeated
    );
    assert!(matches!(
        models.advance(&mut p, &mut host)?,
        flow::Status::Paused(_)
    ));
    assert_eq!(p.store.report(p.task.id)?.attempts.len(), 3);
    p.store.send_message(
        p.task.id,
        "repair-direction",
        "Record the missing role plan and finish",
    )?;
    response(&p, Provider::Codex, &decision(&p, complete()), None)?;
    assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Advanced);
    assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Completed);
    assert!(p
        .store
        .workflow(p.task.id)?
        .unwrap()
        .decision_repair
        .is_none());
    Ok(())
}

#[test]
fn model_decision_repair_respects_cancellation_and_fresh_admission() -> Result<()> {
    for cancel in [true, false] {
        let mut p = Project::new()?;
        let mut models = setup(&mut p, &[Provider::Codex])?;
        let first = request(
            &models.catalog,
            Provider::Codex,
            "orchestrator",
            flow::Purpose::Work,
        );
        start(&mut p, first, &[])?;
        response(&p, Provider::Codex, &missing_plan(&p)?, None)?;
        assert_eq!(
            models.advance(&mut p, &mut Host::new())?,
            flow::Status::Advanced
        );
        if cancel {
            p.store.cancel_task(p.task.id)?;
            p.reopen()?;
            assert_eq!(
                models.advance(&mut p, &mut Host::new())?,
                flow::Status::Interrupted
            );
            assert!(p
                .store
                .workflow(p.task.id)?
                .unwrap()
                .decision_repair
                .is_none());
        } else {
            // The prepared repair cannot carry an old admission across a policy change.
            models.policy.models.clear();
            assert!(matches!(
                models.advance(&mut p, &mut Host::new())?,
                flow::Status::Paused(_)
            ));
        }
        assert_eq!(p.store.report(p.task.id)?.attempts.len(), 1);
        assert!(p.store.commands(p.task.id)?.is_empty());
    }
    Ok(())
}

#[test]
fn model_decision_repair_save_failure_does_not_release_dispatch_or_publish_response() -> Result<()>
{
    let mut p = Project::new()?;
    let models = setup(&mut p, &[Provider::Codex])?;
    let first = request(
        &models.catalog,
        Provider::Codex,
        "orchestrator",
        flow::Purpose::Work,
    );
    start(&mut p, first, &[])?;
    response(&p, Provider::Codex, &missing_plan(&p)?, Some(GOOD))?;
    let db = rusqlite::Connection::open(&p.db)?;
    db.execute_batch("CREATE TRIGGER reject_repair BEFORE UPDATE ON orchestrations WHEN json_extract(NEW.data,'$.decision_repair') IS NOT NULL BEGIN SELECT RAISE(FAIL,'injected repair save failure'); END;")?;
    let status = models.advance(&mut p, &mut Host::new())?;
    assert!(
        matches!(status, flow::Status::Paused(ref s) if s.contains("injected repair save failure")),
        "{status:?}"
    );
    p.reopen()?;
    let flow = p.store.workflow(p.task.id)?.unwrap();
    assert!(flow.decision_repair.is_none());
    assert!(flow.active.is_some());
    assert!(flow.last_response.is_none());
    assert!(p.store.task_plan(p.task.id)?.is_none());
    assert!(models.advance(&mut p, &mut Host::new()).is_err());
    assert_eq!(p.store.report(p.task.id)?.attempts.len(), 1);
    assert!(!p
        .store
        .timeline(p.task.id, None, 200)?
        .entries
        .iter()
        .any(|e| e.text.contains("Response repair requested")));
    Ok(())
}
