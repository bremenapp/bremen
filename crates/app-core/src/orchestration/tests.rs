use super::*;
use crate::store;
use crate::store::WorkflowBoundary;
use crate::AgentTool;
use crate::AgentToolRun;
use crate::Bucket;
use crate::Effort;
use crate::ExecutionOverrides;
use crate::ExecutionPreferences;
use crate::FileIdentity;
use crate::GitWorkspace;
use crate::GitWorkspacePhase;
use crate::ModelId;
use crate::ModelPolicy;
use crate::Policy;
use crate::Preference;
use crate::QuotaLimit;
use crate::QuotaObservation;
use crate::Speed;
use tempfile::TempDir;

struct Fixture {
    _root: TempDir,
    store: Store,
    flow: Workflow,
    policy: Policy,
    quota: Vec<QuotaObservation>,
}
impl Fixture {
    fn try_new() -> Result<Self> {
        let root = tempfile::tempdir()?;
        let workspace = root.path().join("workspace");
        std::fs::create_dir(&workspace)?;
        let mut store = Store::open(&root.path().join("tasks.sqlite"))?;
        let model = ModelId {
            provider: "google".into(),
            account: "local".into(),
            product: "antigravity-cli".into(),
            model: "fixture".into(),
        };
        let saved = store.default_crew()?;
        let mut config = saved.config;
        config.preferences = ExecutionPreferences {
            speed: Speed::Standard,
            model: Preference::Fixed(model.clone()),
            effort: Preference::Fixed(Effort::ModelDefined),
        };
        for role in &mut config.roles {
            role.definition = None;
            role.execution = ExecutionOverrides::default();
        }
        let crew = store.update_crew(saved.reference, config)?;
        let task = store.create_task_with_saved_crew(
            "Inspect the current files",
            &workspace,
            Some(crew.reference.id),
        )?;
        let request = ModelRequest::configured(
            &crew,
            crew.config.orchestrator.as_deref().unwrap(),
            None,
            "Inspect the current files".into(),
            "User request".into(),
        )?;
        let flow = store.start_workflow(task.id, request)?;
        let policy = Policy {
            revision: "fixture".into(),
            models: vec![ModelPolicy {
                model: model.clone(),
                allow_workspace_write: true,
                limits: vec![QuotaLimit {
                    continue_until_reset: None,
                    window: "fixture".into(),
                    max_percent: 80.,
                    max_age_ms: 60_000,
                }],
            }],
        };
        let now = store::now()?;
        let quota = vec![QuotaObservation {
            bucket: Bucket {
                provider: model.provider,
                account: model.account,
                product: model.product,
                window: "fixture".into(),
            },
            used_percent: 1.,
            observed_ms: now,
            resets_ms: now + 60_000,
            window_not_started: false,
        }];
        Ok(Self {
            _root: root,
            store,
            flow,
            policy,
            quota,
        })
    }
    fn record(&mut self, role: &str, purpose: Purpose) -> Result<()> {
        self.flow.calls.push(RoleCall {
            question_for: None,
            role: role.into(),
            purpose,
            instructions: "Inspect".into(),
            attempt_id: self.flow.calls.len() as i64 + 1,
            report: Some("Observed files".into()),
        });
        Ok(())
    }
    fn parent(&mut self) -> Result<Attempt> {
        self.store.claim_workflow(&mut self.flow)?;
        self.store.start_attempt_in_workflow(
            self.flow.task_id,
            self.flow.source.assignment(self.flow.crew),
            &self.policy,
            &self.quota,
            "Lead",
            Some(WorkflowBoundary {
                checkpoint: self.flow.checkpoint,
                revision: self.flow.revision,
            }),
        )
    }
    fn child(&mut self, parent: i64) -> Result<Attempt> {
        let crew = self.store.task_crew_revision(self.flow.task_id)?;
        let request = ModelRequest::configured(
            &crew,
            "implementation",
            None,
            "Edit files".into(),
            "Role tool".into(),
        )?;
        self.store.start_role_attempt(
            parent,
            request.assignment(self.flow.crew),
            &self.policy,
            &self.quota,
            "Role tool",
        )
    }
}
fn stopped() -> StopEvidence {
    StopEvidence {
        scope: StopScope::AllWriters,
        provider_finished: true,
        owned_processes_stopped: true,
        external_writers_stopped: true,
        detail: "Fixture did not launch processes".into(),
        confirmed_by: None,
    }
}

#[test]
fn a_resumed_lead_does_not_resend_its_previous_report_as_instructions() -> Result<()> {
    let mut f = Fixture::try_new()?;
    let data: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/smoke_context.json"))?;
    let response = data["previous_response"].as_str().unwrap();
    let answer = data["answer"].as_str().unwrap();
    f.flow.last_response = Some(response.into());
    f.store.save_workflow(&mut f.flow)?;
    f.store
        .send_message(f.flow.task_id, "smoke-answer", answer)?;
    assert!(f.store.apply_pending_messages(&mut f.flow)?);
    let crew = f.store.task_crew_revision(f.flow.task_id)?;
    let request = storage::lead_request(&crew, &f.flow, &f.flow.feedback)?;
    let (after, ids) = prompt::build(&f.store, &f.flow, &request, true, true)?;
    let mut old = f.flow.clone();
    old.feedback = response.into();
    let request = storage::lead_request(&crew, &old, &old.feedback)?;
    let (before, _) = prompt::build(&f.store, &old, &request, true, true)?;
    let completion = after.input.pieces["completion"] + 2;
    assert_eq!(before.input.total_bytes, 1180 + completion);
    assert_eq!(after.input.total_bytes, 136 + completion);
    assert_eq!(ids.len(), 1);
    assert_eq!(after.text.matches(answer).count(), 1);
    assert!(!after.text.contains(response));
    let request = storage::lead_request(&crew, &f.flow, &f.flow.feedback)?;
    let (fresh, _) = prompt::build(&f.store, &f.flow, &request, true, false)?;
    assert!(fresh.text.contains(response));
    assert!(fresh.text.contains(answer));
    Ok(())
}

#[test]
fn completion_protocol_is_attached_to_the_lead_not_delegated_roles() -> Result<()> {
    let f = Fixture::try_new()?;
    let crew = f.store.task_crew_revision(f.flow.task_id)?;
    let mut assignment = f.flow.source.assignment(f.flow.crew);
    let rules = prompt::session_rules(&assignment, &crew.config)?;
    assert!(rules.contains("call team_finish before your final report"));
    assignment.role = crew
        .config
        .roles
        .iter()
        .find(|role| Some(role.id.as_str()) != crew.config.orchestrator.as_deref())
        .unwrap()
        .id
        .clone();
    assert!(
        !prompt::session_rules(&assignment, &crew.config)?.contains("Task completion protocol:")
    );
    let finish = crate::role_tools::specs(&crew.config)
        .into_iter()
        .find(|spec| spec["name"] == crate::role_tools::FINISH)
        .unwrap();
    assert!(finish["description"]
        .as_str()
        .unwrap()
        .contains("Required before the final report"));
    for resumed in [false, true] {
        let (lead, _) = prompt::build(&f.store, &f.flow, &f.flow.source, true, resumed)?;
        assert_eq!(
            lead.text
                .matches("call team_finish before the final report")
                .count(),
            1
        );
        assert!(lead.input.pieces.contains_key("completion"));
        let (worker, _) = prompt::build(&f.store, &f.flow, &f.flow.source, false, resumed)?;
        assert!(!worker.input.pieces.contains_key("completion"));
        assert!(!worker.text.contains("team_finish"));
    }
    Ok(())
}

#[test]
fn review_is_optional_and_required_is_only_a_tool_description() -> Result<()> {
    let mut f = Fixture::try_new()?;
    let crew = f.store.task_crew_revision(f.flow.task_id)?;
    let specs = crate::role_tools::specs(&crew.config);
    let lead = crew.config.orchestrator.as_deref().unwrap();
    let roles: Vec<_> = crew.config.roles.iter().filter(|r| r.id != lead).collect();
    assert!(
        roles.len() < crew.config.roles.len(),
        "The fixture crew has a lead"
    );
    assert_eq!(
        specs.len(),
        roles.len() + 5,
        "The lead is not its own role tool"
    );
    let lead_tool =
        crate::role_tools::name(crew.config.roles.iter().position(|r| r.id == lead).unwrap());
    assert!(specs.iter().all(|s| s["name"] != lead_tool.as_str()));
    let call = crate::role_tools::Call {
        receipt: json!(1),
        name: lead_tool,
        arguments: json!({"instructions":"Do the whole task", "purpose":"work"}),
    };
    assert!(crate::orchestration::workflow::role_request(&crew, &f.flow, &call).is_err());
    for (role, spec) in roles.into_iter().zip(&specs) {
        assert_eq!(
            spec["description"]
                .as_str()
                .unwrap()
                .contains("the user marked this role as required for this team"),
            role.required
        );
        assert_eq!(
            spec["inputSchema"]["required"],
            json!(["instructions", "purpose"])
        );
    }
    f.store.finish_workflow(&mut f.flow)?;
    assert_eq!(f.store.task(f.flow.task_id)?.state, TaskState::Completed);
    Ok(())
}

#[test]
fn lead_can_choose_a_review_role_and_the_app_only_validates_its_settings() -> Result<()> {
    let mut f = Fixture::try_new()?;
    let crew = f.store.task_crew_revision(f.flow.task_id)?;
    let call = |role: &str, purpose: &str| crate::role_tools::Call {
        receipt: json!(1),
        name: crate::role_tools::name(crew.config.roles.iter().position(|r| r.id == role).unwrap()),
        arguments: json!({"instructions":"Keep the actual report", "purpose":purpose}),
    };
    crate::orchestration::workflow::role_request(
        &crew,
        &f.flow,
        &call("implementation", "review"),
    )?;
    f.record("implementation", Purpose::Work)?;
    f.record("verification", Purpose::ReadOnly)?;
    crate::orchestration::workflow::role_request(
        &crew,
        &f.flow,
        &call("implementation", "review"),
    )?;
    let review = crate::orchestration::workflow::role_request(
        &crew,
        &f.flow,
        &call("verification", "review"),
    )?;
    assert!(!review.assignment(f.flow.crew).writes_workspace);
    assert_eq!(review.instructions, "Keep the actual report");
    f.record("verification", Purpose::Work)?;
    crate::orchestration::workflow::role_request(
        &crew,
        &f.flow,
        &call("implementation", "review"),
    )?;
    let mut extra = call("verification", "work");
    extra.arguments["model"] = json!("override");
    assert!(crate::orchestration::workflow::role_request(&crew, &f.flow, &extra).is_err());
    Ok(())
}

#[test]
fn finish_preserves_the_leads_judgment_after_more_work_or_changed_files() -> Result<()> {
    let mut f = Fixture::try_new()?;
    f.record("verification", Purpose::Review)?;
    f.record("implementation", Purpose::Work)?;
    std::fs::write(
        f.store.task(f.flow.task_id)?.workspace.join("changed"),
        "after review",
    )?;
    f.store.finish_workflow(&mut f.flow)?;
    assert_eq!(f.store.task(f.flow.task_id)?.state, TaskState::Completed);
    Ok(())
}

#[test]
fn nested_role_returns_lease_only_after_confirmed_cleanup() -> Result<()> {
    let mut f = Fixture::try_new()?;
    let parent = f.parent()?;
    let child = f.child(parent.id)?;
    assert_eq!(child.parent_attempt, Some(parent.id));
    assert!(store::owns_lease(&f.store.db, &parent).is_err());
    assert!(f.child(parent.id).is_err());
    assert!(f.child(child.id).is_err());
    let mut unknown = stopped();
    unknown.owned_processes_stopped = false;
    f.store
        .finish_attempt(child.id, Outcome::Succeeded, unknown)?;
    assert!(store::owns_lease(&f.store.db, &parent).is_err());
    f.store.reconcile_stop(child.id, stopped())?;
    store::owns_lease(&f.store.db, &parent)?;
    assert_eq!(f.store.task(f.flow.task_id)?.state, TaskState::Running);
    f.store
        .finish_attempt(parent.id, Outcome::Succeeded, stopped())?;
    assert_eq!(f.store.task(f.flow.task_id)?.state, TaskState::Waiting);
    Ok(())
}

#[test]
fn nested_cancel_propagates_to_lead_and_new_input_blocks_admission() -> Result<()> {
    let mut f = Fixture::try_new()?;
    let parent = f.parent()?;
    let child = f.child(parent.id)?;
    f.store
        .finish_attempt(child.id, Outcome::Cancelled, stopped())?;
    assert_eq!(
        f.store.attempt(parent.id)?.stop_requested,
        Some(Outcome::Cancelled)
    );
    assert!(f.child(parent.id).is_err());
    f.store
        .finish_attempt(parent.id, Outcome::Cancelled, stopped())?;
    assert_eq!(f.store.task(f.flow.task_id)?.state, TaskState::Interrupted);
    Ok(())
}

#[test]
fn failed_finish_save_does_not_complete_task() -> Result<()> {
    let mut f = Fixture::try_new()?;
    f.store.db.execute_batch("CREATE TRIGGER reject_flow BEFORE UPDATE ON orchestrations BEGIN SELECT RAISE(ABORT,'fixture'); END;")?;
    let before = serde_json::to_value(&f.flow)?;
    assert!(f.store.finish_workflow(&mut f.flow).is_err());
    assert_eq!(serde_json::to_value(&f.flow)?, before);
    assert_ne!(f.store.task(f.flow.task_id)?.state, TaskState::Completed);
    assert!(!matches!(
        f.store.workflow(f.flow.task_id)?.unwrap().action,
        Action::Complete
    ));
    Ok(())
}

#[test]
fn a_new_lead_gets_plain_reports_while_a_resumed_lead_keeps_its_context() -> Result<()> {
    let mut f = Fixture::try_new()?;
    f.record("implementation", Purpose::Work)?;
    f.flow.last_response = Some("The previous lead found the failing input".into());
    let (fresh, _) = prompt::build(&f.store, &f.flow, &f.flow.source, true, false)?;
    assert!(fresh.text.contains("Observed files"));
    assert!(fresh
        .text
        .contains("The previous lead found the failing input"));
    assert!(fresh.text.contains("Inspect the current files"));
    let (resumed, _) = prompt::build(&f.store, &f.flow, &f.flow.source, true, true)?;
    assert!(!resumed.text.contains("Observed files"));
    assert!(!resumed
        .text
        .contains("The previous lead found the failing input"));
    assert!(resumed.input.total_bytes < fresh.input.total_bytes);
    assert!(!fresh.input.decision_repair);
    let (worker, _) = prompt::build(&f.store, &f.flow, &f.flow.source, false, false)?;
    assert!(!worker.input.pieces.contains_key("task"));
    assert!(!worker.text.contains("Observed files"));
    f.flow.feedback = "Continue with the user answer".into();
    f.flow.source.instructions = f.flow.feedback.clone();
    let (answered, _) = prompt::build(&f.store, &f.flow, &f.flow.source, true, true)?;
    assert_eq!(
        answered
            .text
            .matches("Continue with the user answer")
            .count(),
        1
    );
    Ok(())
}

#[test]
fn fresh_lead_receives_saved_fetch_fallback_without_repeating_it() -> Result<()> {
    let f = Fixture::try_new()?;
    let task = f.store.task(f.flow.task_id)?;
    let build = |lead, resumed| {
        prompt::build(&f.store, &f.flow, &f.flow.source, lead, resumed).map(|p| p.0)
    };
    assert!(!build(true, false)?
        .input
        .pieces
        .contains_key("starting_commit"));
    let mut git = GitWorkspace {
        checkout_commit: None,
        retired: false,
        continued_after_merge: 0,
        session_boundary: 0,
        task_id: task.id,
        source: task.workspace.clone(),
        directory: task.workspace,
        source_head: "local-commit".into(),
        base_branch: Some("main".into()),
        base_reference: Some("refs/heads/main".into()),
        fetch_error: None,
        initial_revision: None,
        phase: GitWorkspacePhase::Ready,
        directory_identity: FileIdentity {
            device: 0,
            inode: 0,
        },
        git_identity: None,
        worktree: None,
        owner_token: "fixture".into(),
    };
    f.store.db.execute(
        "INSERT INTO git_workspaces(task_id,data) VALUES(?1,?2)",
        rusqlite::params![task.id, store::encode(&git)?],
    )?;
    assert!(!build(true, false)?
        .input
        .pieces
        .contains_key("starting_commit"));
    let reason = "연결".repeat(250);
    git.fetch_error = Some(format!("{reason}omitted tail"));
    f.store.db.execute(
        "UPDATE git_workspaces SET data=?2 WHERE task_id=?1",
        rusqlite::params![task.id, store::encode(&git)?],
    )?;
    let fresh = build(true, false)?;
    assert!(fresh.input.pieces.contains_key("starting_commit"));
    assert!(fresh
        .text
        .contains("worktree starts from the local commit; the remote may have newer commits"));
    assert!(fresh.text.contains(&reason));
    assert!(!fresh.text.contains("omitted tail"));
    for (lead, resumed) in [(true, true), (false, false), (false, true)] {
        let prompt = build(lead, resumed)?;
        assert!(!prompt.input.pieces.contains_key("starting_commit"));
        assert!(!prompt.text.contains(&reason));
    }
    Ok(())
}

#[test]
fn pr_observations_keep_one_entry_per_url_without_restamping_the_same_tool() -> Result<()> {
    let mut f = Fixture::try_new()?;
    let parent = f.parent()?;
    let record = |f: &mut Fixture, item: &str, pr: serde_json::Value| -> Result<i64> {
        let mut run = f.store.record_agent_tool(AgentToolRun {
            started_ms: None,
            display: None,
            id: 0,
            attempt_id: parent.id,
            turn_id: "fixture".into(),
            item_id: item.into(),
            status: AgentToolStatus::Running,
            tool: AgentTool::Command {
                command: "gh pr view --json url,number,state,headRefOid,baseRefName".into(),
                directory: f
                    .store
                    .task(f.flow.task_id)?
                    .workspace
                    .display()
                    .to_string(),
                exit_code: Some(0),
                output: Some(pr.to_string()),
                output_truncated: false,
            },
        })?;
        run.status = AgentToolStatus::Completed;
        Ok(f.store.record_agent_tool(run)?.id)
    };
    let observe = |f: &mut Fixture, item: &str, pr: serde_json::Value| -> Result<i64> {
        let id = record(f, item, pr)?;
        crate::publication::refresh_observation(&f.store.db, &mut f.flow, parent.id)?;
        Ok(id)
    };
    let pr = |number: u64, state: &str| {
        json!({"url":format!("https://github.com/example/repo/pull/{number}"),"number":number,
            "state":state,"headRefOid":"a".repeat(40),"baseRefName":"main"})
    };
    let first = observe(&mut f, "first", pr(1, "OPEN"))?;
    let stamped = f.flow.pull_requests[0].observed_ms;
    // The same output seen again keeps its observation time.
    crate::publication::refresh_observation(&f.store.db, &mut f.flow, parent.id)?;
    assert_eq!(f.flow.pull_requests.len(), 1);
    assert_eq!(f.flow.pull_requests[0].observed_ms, stamped);
    assert_eq!(f.flow.pull_requests[0].tool_id, first);

    // A follow-up PR is added after the first.
    observe(&mut f, "second", pr(2, "OPEN"))?;
    // The first PR seen again under its URL is updated in place, details included.
    let mut merged = pr(1, "MERGED");
    merged["title"] = json!("Split the change");
    merged["additions"] = json!(12);
    merged["deletions"] = json!(3);
    let again = observe(&mut f, "again", merged)?;
    let seen: Vec<_> = f
        .flow
        .pull_requests
        .iter()
        .map(|o| (o.pr.number, o.pr.state.as_str(), o.tool_id))
        .collect();
    assert_eq!(seen[0], (1, "merged", again));
    assert_eq!(seen[1].0, 2);
    assert_eq!(seen.len(), 2);
    let details = &f.flow.pull_requests[0].pr;
    assert_eq!(
        (
            details.title.as_deref(),
            details.additions,
            details.deletions
        ),
        (Some("Split the change"), Some(12), Some(3))
    );

    // Within one refresh, outputs that are not PRs never hide or abort valid
    // ones, and a URL keeps the place where it was first seen.
    record(&mut f, "numeric", json!({"url":42}))?;
    record(&mut f, "third", pr(3, "OPEN"))?;
    record(
        &mut f,
        "partial",
        json!({"url":"https://github.com/example/repo/pull/3"}),
    )?;
    record(&mut f, "fourth", pr(4, "OPEN"))?;
    let last = record(&mut f, "third again", pr(3, "CLOSED"))?;
    crate::publication::refresh_observation(&f.store.db, &mut f.flow, parent.id)?;
    let seen: Vec<_> = f
        .flow
        .pull_requests
        .iter()
        .map(|o| (o.pr.number, o.pr.state.as_str()))
        .collect();
    assert_eq!(
        seen,
        [(1, "merged"), (2, "open"), (3, "closed"), (4, "open")]
    );
    assert_eq!(f.flow.pull_requests[2].tool_id, last);
    Ok(())
}

#[test]
fn stop_after_delegated_crash_reclaims_both_role_and_lead_processes() -> Result<()> {
    use crate::interactive::{Action as UserAction, RuntimeConfig, TaskRuntime};
    use crate::supervisor::tests::{host_attempt, until, HostGuard};
    let mut f = Fixture::try_new()?;
    let parent = f.parent()?;
    let parent_ready = f._root.path().join("parent-ready");
    let mut parent_host = HostGuard(host_attempt(
        &f.store.path,
        parent.id,
        &parent_ready,
        "idle",
    ));
    until(|| parent_ready.exists());
    let child = f.child(parent.id)?;
    let child_ready = f._root.path().join("child-ready");
    let mut child_host = HostGuard(host_attempt(
        &f.store.path,
        child.id,
        &child_ready,
        "running",
    ));
    let writes = f.store.task(f.flow.task_id)?.workspace.join("writes");
    until(|| child_ready.exists() && writes.exists());
    parent_host.0.kill()?;
    parent_host.0.wait()?;
    child_host.0.kill()?;
    child_host.0.wait()?;
    let mut app = TaskRuntime::try_new(
        &f.store.path,
        RuntimeConfig {
            clients: vec![],
            catalog: vec![],
            policy: f.policy.clone(),
        },
    )?;
    let mut view = app.open_task(f.flow.task_id)?;
    let shown = view.snapshot()?;
    assert_eq!(
        shown.recovery,
        Some(crate::ProcessOwner::Attempt {
            attempt_id: child.id
        })
    );
    assert!(shown.can_cancel);
    view.apply(UserAction::Cancel {
        session: shown.session,
        revision: shown.revision,
        workflow_revision: Some(shown.workflow_revision),
        owner: shown.recovery,
    })?;
    until(|| {
        let snapshot = view.snapshot().unwrap();
        !snapshot.running || snapshot.pending.is_some()
    });
    let done = view.snapshot()?;
    assert!(!done.running && done.recovery.is_none(), "{done:?}");
    for id in [child.id, parent.id] {
        let attempt = f.store.attempt(id)?;
        assert_eq!(attempt.outcome, Some(Outcome::Cancelled));
        assert!(attempt.stop.is_some_and(|stop| stop.confirmed()));
        assert_eq!(
            f.store.process(id)?.unwrap().phase,
            crate::ProcessPhase::GroupStopped
        );
    }
    let saved = std::fs::read(&writes)?;
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert_eq!(saved, std::fs::read(&writes)?);
    assert_eq!(f.store.report(f.flow.task_id)?.attempts.len(), 2);
    app.shutdown()?;
    Ok(())
}

#[test]
fn fresh_lead_context_excludes_private_role_questions() -> Result<()> {
    let mut f = Fixture::try_new()?;
    f.record("implementation", Purpose::Work)?;
    f.record("implementation", Purpose::ReadOnly)?;
    f.flow.calls[1].question_for = Some(f.flow.calls[0].attempt_id);
    f.flow.calls[1].instructions = "Private user question".into();
    f.flow.calls[1].report = Some("Private role answer".into());
    let (prompt, _) = super::prompt::build(&f.store, &f.flow, &f.flow.source, true, false)?;
    assert!(prompt.text.contains("Observed files"));
    assert!(!prompt.text.contains("Private user question"));
    assert!(!prompt.text.contains("Private role answer"));
    Ok(())
}

#[test]
fn stopping_one_role_resumes_its_lead_after_cleanup_and_task_stop_wins() -> Result<()> {
    for stop_task in [false, true] {
        let mut f = Fixture::try_new()?;
        let parent = f.parent()?;
        let child = f.child(parent.id)?;
        assert!(f.store.stop_role(f.flow.task_id, parent.id).is_err());
        f.store.stop_role(f.flow.task_id, child.id)?;
        assert!(f.store.stop_role(f.flow.task_id, child.id).is_err());
        let mut incomplete = stopped();
        incomplete.owned_processes_stopped = false;
        f.store
            .finish_attempt(child.id, Outcome::Cancelled, incomplete)?;
        assert!(store::owns_lease(&f.store.db, &parent).is_err());
        if stop_task {
            f.store.cancel_task(f.flow.task_id)?;
        }
        f.store.reconcile_stop(child.id, stopped())?;
        store::owns_lease(&f.store.db, &parent)?;
        assert_eq!(
            f.store.attempt(parent.id)?.stop_requested,
            stop_task.then_some(Outcome::Cancelled)
        );
        assert!(f.store.stop_role(f.flow.task_id, child.id).is_err());
        f.store.finish_attempt(
            parent.id,
            if stop_task {
                Outcome::Cancelled
            } else {
                Outcome::Succeeded
            },
            stopped(),
        )?;
    }
    Ok(())
}

#[test]
fn task_plan_roles_come_from_the_task_snapshot_and_legacy_decisions_still_read() -> Result<()> {
    let f = Fixture::try_new()?;
    let crew = f.store.task_crew_revision(f.flow.task_id)?;
    let id = &crew.config.roles[0].id;
    let plan: crate::TaskPlan = serde_json::from_value(json!({
        "goal":"Ship", "items":[{"id":"one","text":"Implement","done":false,"running":true,"role_id":id,
            "role":{"id":"fake","name":"Spoofed","symbol":"bug"}}],
        "decisions":[{"text":"Keep the existing storage","source_role_id":id},"Legacy note"]
    }))?;
    f.store.save_task_plan(f.flow.task_id, &plan)?;
    let saved = f.store.task_plan(f.flow.task_id)?;
    assert_eq!(saved.items[0].role.as_ref().unwrap().id, *id);
    assert_eq!(saved.items[0].role, saved.decisions[0].source_role);
    assert!(saved.items[0].running);
    assert_eq!(saved.decisions[1].text, "Legacy note");
    let mut invalid = saved.clone();
    invalid.items[0].role_id = Some("not-in-this-team".into());
    assert!(f.store.save_task_plan(f.flow.task_id, &invalid).is_err());
    invalid = saved;
    invalid.items[0].done = true;
    assert!(f.store.save_task_plan(f.flow.task_id, &invalid).is_err());
    Ok(())
}

#[test]
fn queued_input_finish_rejection_preserves_input_and_explains_automatic_delivery() -> Result<()> {
    let mut f = Fixture::try_new()?;
    f.store.send_message(
        f.flow.task_id,
        "queued-during-lead",
        "Please include the new instruction",
    )?;
    let before = serde_json::to_value(&f.flow)?;
    for _ in 0..2 {
        let error = f
            .store
            .finish_workflow(&mut f.flow)
            .unwrap_err()
            .to_string();
        assert!(error.contains("delivered automatically when this turn ends"));
        assert!(error.contains("without retrying this call"));
        assert_eq!(f.store.pending_messages(f.flow.task_id)?, 1);
        assert_eq!(serde_json::to_value(&f.flow)?, before);
        assert_ne!(f.store.task(f.flow.task_id)?.state, TaskState::Completed);
    }
    assert!(f.store.apply_pending_messages(&mut f.flow)?);
    assert_eq!(f.store.pending_messages(f.flow.task_id)?, 0);
    assert!(!f.store.apply_pending_messages(&mut f.flow)?);
    f.store.finish_workflow(&mut f.flow)?;
    assert_eq!(f.store.task(f.flow.task_id)?.state, TaskState::Completed);
    Ok(())
}
