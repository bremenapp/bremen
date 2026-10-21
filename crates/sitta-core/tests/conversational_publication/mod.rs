// Included by orchestration.rs to exercise the real adapter, store and Git runner.
use super::*;
use crate::unclassified_process;

struct PublicationHost {
    base: Host,
    db: std::path::PathBuf,
    task: i64,
    force_uncertain: bool,
    orphan: Option<unclassified_process::UnclassifiedProcess>,
    cleanup_requests: usize,
}

impl flow::Host for PublicationHost {
    fn codex_approval(
        &mut self,
        request: &codex::CodexApproval,
    ) -> Result<Option<codex::ApprovalDecision>> {
        self.base.codex_approval(request)
    }

    fn activity(&mut self, event: flow::Activity<'_>) {
        if self.force_uncertain
            && self.orphan.is_none()
            && matches!(
                event,
                flow::Activity::Provider {
                    event: flow::ProviderEvent::Codex(codex::CodexEvent::Tool(_)),
                    ..
                }
            )
        {
            // The provider has launched. This unrelated orphan must not block
            // delivery; owned-process stop evidence does not cover it.
            self.orphan = Some(unclassified_process::UnclassifiedProcess::start().unwrap());
        }
        self.base.activity(event);
    }

    fn command_permission(&mut self, _: &CommandRequest) -> Result<Option<CommandPermission>> {
        unreachable!("publication uses native commands")
    }

    fn command_stop(&mut self, _: &CommandRun) -> Result<CommandStop> {
        unreachable!("publication uses native commands")
    }

    fn cancelled(&mut self, _: flow::Active) -> Result<bool> {
        Ok(false)
    }

    fn agent_stop(
        &mut self,
        attempt: &Attempt,
        turn_id: &str,
        tools: &[AgentToolRun],
    ) -> Result<Option<AgentStop>> {
        self.cleanup_requests += 1;
        let store = Store::open(&self.db)?;
        assert_eq!(store.task(self.task)?.state, TaskState::Blocked);
        assert_eq!(
            store.process(attempt.id)?.unwrap().phase,
            ProcessPhase::GroupStopped
        );
        assert!(store.attempt(attempt.id)?.ended_ms.is_none());
        assert!(store.workflow(self.task)?.unwrap().pull_requests.is_empty());
        assert_eq!(tools.len(), 3);
        assert!(tools.iter().all(|tool| {
            tool.attempt_id == attempt.id
                && tool.turn_id == turn_id
                && tool.status == AgentToolStatus::Completed
                && matches!(tool.tool, AgentTool::Command { .. })
        }));
        let db = rusqlite::Connection::open(&self.db)?;
        let owner: i64 = db.query_row(
            "SELECT attempt_id FROM leases WHERE task_id=?1",
            [self.task],
            |row| row.get(0),
        )?;
        assert_eq!(owner, attempt.id);
        Ok(Some(AgentStop {
            scope: sitta_core::StopScope::AllWriters,
            attempt_id: attempt.id,
            turn_id: turn_id.into(),
            external_writers_stopped: true,
            detail: "publication fixture verified terminal results for its fixed git add, hook-free unsigned git commit, and printf commands; none creates detached or remote work".into(),
        }))
    }
}

pub(super) fn fixture() -> Result<(Project, Models)> {
    let mut p = Project::new()?;
    fs::write(p.workspace.join("api.py"), GOOD)?;
    git(&p, &["init", "-q", "--initial-branch=main"])?;
    git(&p, &["add", "."])?;
    git(
        &p,
        &["-c", "commit.gpgSign=false", "commit", "-qm", "fixture"],
    )?;
    git(&p, &["config", "user.name", "Fixture"])?;
    git(&p, &["config", "user.email", "fixture@example.test"])?;
    git(&p, &["config", "commit.gpgSign", "false"])?;
    git(
        &p,
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/fixture/project.git",
        ],
    )?;
    let source = p.workspace.clone();
    p.task = p
        .store
        .create_git_task("Complete and publish the API", &source)?;
    p.workspace = p.task.workspace.clone();
    fs::write(p.workspace.join("result.txt"), "Verified result\n")?;
    p.store
        .reconcile_workspace(p.task.id, Progress::default())?;
    let models = setup(&mut p, &[Provider::Codex])?;
    let first = request(
        &models.catalog,
        Provider::Codex,
        "orchestrator",
        flow::Purpose::Work,
    );
    start(&mut p, first, &[])?;
    response(
        &p,
        Provider::Codex,
        &decision(
            &p,
            flow::Action::Complete {
                assessment: Assessment {
                    summary: "Result ready".into(),
                    evidence: "Inspected fixture files".into(),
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
    Ok((p, models))
}

#[test]
fn lead_native_delivery_preserves_unchanged_proof_and_records_observed_pr() -> Result<()> {
    lead_native_delivery(false)
}

#[test]
fn lead_native_delivery_does_not_claim_unrelated_processes_are_stopped() -> Result<()> {
    lead_native_delivery(true)
}

fn lead_native_delivery(force_uncertain: bool) -> Result<()> {
    let (mut p, models) = fixture()?;
    let original = p.store.workflow(p.task.id)?.unwrap().verification;
    let url = "https://github.com/fixture/project/pull/1";
    let observed = json!({"url":url,"number":1,"state":"OPEN","headRefOid":"a".repeat(40),"baseRefName":"main"});
    let reply = json!({"response":"PR created", "pull_request":url,"progress":Progress::default(),"action":{"kind":"reply"}});
    p.mode(Provider::Codex, "workflow")?;
    fs::write(
        p.root.path().join("codex/workflow.json"),
        serde_json::to_vec(&json!([{
            "text":reply.to_string(),"native_commands":[
                ["/usr/bin/git","add","result.txt"],
                ["/usr/bin/git","-c","core.hooksPath=/dev/null","-c","commit.gpgSign=false","commit","-qm","verified result"],
                ["/usr/bin/printf","%s",observed.to_string()]
            ]
        }]))?,
    )?;
    p.store.send_message(p.task.id, "publish", "PR 만들어줘")?;
    let mut host = PublicationHost {
        base: Host::new(),
        db: p.db.clone(),
        task: p.task.id,
        force_uncertain,
        orphan: None,
        cleanup_requests: 0,
    };
    assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Advanced);
    if force_uncertain {
        assert_eq!(host.cleanup_requests, 0);
        host.orphan
            .take()
            .expect("orphan was not started")
            .finish()?;
    } else {
        assert_eq!(host.cleanup_requests, 0);
    }
    let saved = p.store.workflow(p.task.id)?.unwrap();
    assert_eq!(saved.verification, original);
    assert_eq!(saved.pull_requests.len(), 1);
    assert_eq!(saved.pull_requests[0].pr.url, url);
    assert_eq!(p.store.task(p.task.id)?.state, TaskState::Completed);
    let status = Command::new("/usr/bin/git")
        .arg("-C")
        .arg(&p.workspace)
        .args(["status", "--porcelain"])
        .output()?;
    assert!(status.status.success() && status.stdout.is_empty());
    let head = Command::new("/usr/bin/git")
        .arg("-C")
        .arg(&p.workspace)
        .args(["rev-parse", "HEAD"])
        .output()?;
    assert!(head.status.success());
    assert_ne!(
        String::from_utf8(head.stdout)?.trim(),
        p.store.git_workspace(p.task.id)?.unwrap().source_head
    );
    assert!(!p
        .store
        .git_workspace(p.task.id)?
        .unwrap()
        .source
        .join("result.txt")
        .exists());
    assert!(p.store.commands(p.task.id)?.is_empty());
    let report = p.store.report(p.task.id)?;
    assert_eq!(report.attempts.len(), 2);
    let attempt = &report.attempts.last().unwrap().attempt;
    assert_eq!(attempt.outcome, Some(Outcome::Succeeded));
    assert!(attempt.ended_ms.is_some());
    assert!(attempt.stop.as_ref().unwrap().confirmed());
    assert_eq!(
        p.store.process(attempt.id)?.unwrap().phase,
        ProcessPhase::GroupStopped
    );
    let db = rusqlite::Connection::open(&p.db)?;
    let leases: i64 = db.query_row(
        "SELECT COUNT(*) FROM leases WHERE task_id=?1",
        [p.task.id],
        |row| row.get(0),
    )?;
    assert_eq!(leases, 0);
    let config = sitta_core::interactive::RuntimeConfig {
        clients: models.clients.clone(),
        policy: models.policy.clone(),
    };
    let runtime = sitta_core::interactive::TaskRuntime::new(&p.db, config.clone())?;
    let listing = runtime.overview(None, 100)?;
    let row = listing.tasks.iter().find(|t| t.id == p.task.id).unwrap();
    assert_eq!(
        row.pull_requests
            .iter()
            .map(|p| (p.pr.url.as_str(), p.pr.state.as_str()))
            .collect::<Vec<_>>(),
        [(url, "open")]
    );
    assert_eq!(
        row.status.as_ref().unwrap().reason,
        Some(sitta_core::interactive::TaskStatusReason::PullRequestOpen)
    );
    let controller =
        sitta_core::interactive::TaskController::new(&p.db, p.task.id, config.clone())?;
    assert!(!controller.snapshot()?.running);
    let timeline = p.store.timeline(p.task.id, None, 200)?;
    assert!(timeline.entries.iter().any(|e| e.detail.contains(url)
        && matches!(
            e.reference,
            Some(sitta_core::timeline::TimelineReference::Tool(_))
        )));
    p.reopen()?;
    assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Completed);
    assert_eq!(
        p.store.workflow(p.task.id)?.unwrap().pull_requests[0]
            .pr
            .url,
        url
    );
    if force_uncertain {
        return Ok(());
    }
    // A follow-up PR joins the list; observing the first again updates its entry.
    let second = "https://github.com/fixture/project/pull/2";
    let observe = |url: &str, number: u64, state: &str, extra: serde_json::Value| {
        let mut observed = json!({"url":url,"number":number,"state":state,"headRefOid":"b".repeat(40),"baseRefName":"main"});
        observed
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        json!({
            "text":json!({"response":"PR observed","pull_request":url,"progress":Progress::default(),"action":{"kind":"reply"}}).to_string(),
            "native_commands":[["/usr/bin/printf","%s",observed.to_string()]]
        })
    };
    fs::write(
        p.root.path().join("codex/workflow.json"),
        serde_json::to_vec(&json!([
            observe(
                second,
                2,
                "OPEN",
                json!({"title":"Split the docs","additions":12,"deletions":3})
            ),
            observe(url, 1, "MERGED", json!({}))
        ]))?,
    )?;
    for message in ["second", "refresh"] {
        p.store.send_message(p.task.id, message, "PR 하나 더")?;
        models.advance(&mut p, &mut host)?;
    }
    let runtime = sitta_core::interactive::TaskRuntime::new(&p.db, config)?;
    let listing = runtime.overview(None, 100)?;
    let row = listing.tasks.iter().find(|t| t.id == p.task.id).unwrap();
    assert_eq!(
        row.pull_requests
            .iter()
            .map(|p| (
                p.pr.number,
                p.pr.state.as_str(),
                p.pr.title.as_deref(),
                p.pr.additions
            ))
            .collect::<Vec<_>>(),
        [
            (1, "merged", None, None),
            (2, "open", Some("Split the docs"), Some(12))
        ]
    );
    Ok(())
}

#[test]
fn prose_alone_cannot_attach_a_pr_or_complete_changed_followup() -> Result<()> {
    for changed in [false, true] {
        let (mut p, models) = fixture()?;
        p.mode(Provider::Codex, "workflow")?;
        let mut step = json!({"text":json!({"response":"PR created","pull_request":"https://github.com/fixture/project/pull/1","progress":Progress::default(),"action":{"kind":"reply"}}).to_string()});
        if changed {
            let mut reply: serde_json::Value =
                serde_json::from_str(step["text"].as_str().unwrap())?;
            reply.as_object_mut().unwrap().remove("pull_request");
            step["text"] = json!(reply.to_string());
            step["write"] = json!({"path":"result.txt","content":"Changed result"});
        }
        fs::write(
            p.root.path().join("codex/workflow.json"),
            serde_json::to_vec(&json!([step]))?,
        )?;
        p.store.send_message(p.task.id, "publish", "PR 만들어줘")?;
        let status = models.advance(&mut p, &mut Host::new())?;
        assert_ne!(status, flow::Status::Completed);
        assert!(p
            .store
            .workflow(p.task.id)?
            .unwrap()
            .pull_requests
            .is_empty());
        assert_ne!(p.store.task(p.task.id)?.state, TaskState::Completed);
    }
    Ok(())
}

#[test]
fn editing_a_completed_result_can_ask_a_question_without_reusing_completion() -> Result<()> {
    let (mut p, models) = fixture()?;
    p.mode(Provider::Codex, "workflow")?;
    let reply = json!({"response":"Updated the result; one detail remains", "progress":Progress::default(),"action":{"kind":"ask","question":"Which target branch?"}});
    fs::write(
        p.root.path().join("codex/workflow.json"),
        serde_json::to_vec(&json!([{
            "text":reply.to_string(),"write":{"path":"result.txt","content":"Updated result"}
        }]))?,
    )?;
    p.store
        .send_message(p.task.id, "change", "Update the result before delivery")?;
    models.advance(&mut p, &mut Host::new())?;
    let saved = p.store.workflow(p.task.id)?.unwrap();
    assert!(matches!(saved.action, flow::Action::Ask { .. }));
    assert!(saved.verification.is_none());
    assert!(saved.completed_followup.is_none());
    assert!(saved.decision_repair.is_none());
    assert_eq!(p.store.task(p.task.id)?.state, TaskState::Waiting);
    assert!(p.store.task_plan(p.task.id)?.unwrap().evidence.is_empty());
    Ok(())
}
