// Included by orchestration.rs to exercise the real adapter, store and Git runner.
use super::*;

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
    let mut host = Host::new();
    assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Advanced);
    assert_eq!(
        host.cleanup_requests, 0,
        "observed Git delivery must not ask for cleanup"
    );
    let saved = p.store.workflow(p.task.id)?.unwrap();
    assert_eq!(saved.verification, original);
    assert_eq!(saved.pull_request.as_ref().unwrap().pr.url, url);
    assert_eq!(p.store.task(p.task.id)?.state, TaskState::Completed);
    assert!(p.store.publications(p.task.id)?.is_empty());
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
    assert_eq!(p.store.report(p.task.id)?.attempts.len(), 2);
    let config = sitta_core::interactive::RuntimeConfig {
        clients: models.clients.clone(),
        policy: models.policy.clone(),
    };
    let runtime = sitta_core::interactive::TaskRuntime::new(&p.db, config.clone())?;
    let listing = runtime.overview(None, 100)?;
    let status = listing
        .tasks
        .iter()
        .find(|t| t.id == p.task.id)
        .unwrap()
        .status
        .as_ref()
        .unwrap();
    assert_eq!(status.pull_request_url.as_deref(), Some(url));
    assert_eq!(
        status.reason,
        Some(sitta_core::interactive::TaskStatusReason::PullRequestOpen)
    );
    let controller = sitta_core::interactive::TaskController::new(&p.db, p.task.id, config)?;
    assert_eq!(controller.snapshot()?.pull_request.unwrap().pr.url, url);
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
        p.store
            .workflow(p.task.id)?
            .unwrap()
            .pull_request
            .unwrap()
            .pr
            .url,
        url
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
        assert!(p.store.workflow(p.task.id)?.unwrap().pull_request.is_none());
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
