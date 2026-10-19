#![cfg(target_os = "macos")]
#[allow(dead_code)]
mod support;
#[path = "support/unclassified_process.rs"]
mod unclassified_process;
use anyhow::{ensure, Result};
use serde_json::json;
use sha2::{Digest, Sha256};
use sitta_core::{orchestration as flow, *};
use std::{fs, process::Command};
use support::{Project, Provider, PROVIDERS};

const BAD: &str = "def greet(name):\n    return {'message': 'Hello, ' + name + '!'}\n";
const GOOD: &str = "def greet(name):\n    return {'message': 'Hello, ' + name.strip() + '!'}\n";
#[path = "accounts/mod.rs"]
mod accounts;
#[path = "conversational_publication/mod.rs"]
mod conversational_publication;
#[path = "decision_repair/mod.rs"]
mod decision_repair;
#[path = "lead_conversation/mod.rs"]
mod lead_conversation;
#[path = "lead_supervision/mod.rs"]
mod lead_supervision;
#[path = "shared_notes/mod.rs"]
mod shared_notes;
fn check() -> CommandRequest {
    CommandRequest {
        program: "/usr/bin/python3".into(),
        args: vec![
            "-B".into(),
            "-c".into(),
            "import api; assert api.greet(' Ada ') == {'message': 'Hello, Ada!'}".into(),
        ],
        directory: ".".into(),
    }
}
struct Host {
    allow: bool,
    allow_children: bool,
    cancel: bool,
    calls: usize,
    cleanup_requests: usize,
    command: CommandRequest,
    activity: Vec<String>,
}
impl Host {
    fn new() -> Self {
        Self {
            allow: true,
            allow_children: false,
            cancel: false,
            calls: 0,
            cleanup_requests: 0,
            command: check(),
            activity: Vec::new(),
        }
    }
}
impl flow::Host for Host {
    fn codex_approval(
        &mut self,
        _: &codex::CodexApproval,
    ) -> Result<Option<codex::ApprovalDecision>> {
        Ok(Some(if self.allow {
            codex::ApprovalDecision::Approve
        } else {
            codex::ApprovalDecision::Decline
        }))
    }
    fn activity(&mut self, activity: flow::Activity<'_>) {
        use flow::{Activity, ProviderEvent};
        let label = match activity {
            Activity::Preparing { task_id, .. } => format!("preparing:{task_id}"),
            Activity::Assigned(a) => format!("assigned:{}", a.id),
            Activity::Provider { attempt, event } => {
                let detail = match event {
                    ProviderEvent::Codex(codex::CodexEvent::ReasoningSummaryDelta {
                        text, ..
                    }) => format!("summary:{text}"),
                    ProviderEvent::Codex(codex::CodexEvent::CommandOutputDelta {
                        text, ..
                    }) => format!("output:{text}"),
                    ProviderEvent::Codex(_) => "codex".into(),
                    ProviderEvent::Claude(_) => "claude".into(),
                    ProviderEvent::Gemini(_) => "gemini".into(),
                };
                format!("provider:{}:{detail}", attempt.id)
            }
            Activity::Settling(a) => format!("settling:{}", a.id),
            Activity::Stopped { attempt, evidence } => {
                format!("stopped:{}:{}", attempt.id, evidence.confirmed())
            }
            Activity::Decision {
                attempt_id,
                continuing,
                ..
            } => format!("decision:{attempt_id}:{continuing}"),
            Activity::CheckStarted(run) => format!("check-start:{}", run.id),
            Activity::CheckFinished(run) => format!("check-finish:{}", run.id),
            Activity::Status { status, .. } => format!("status:{status:?}"),
        };
        self.activity.push(label);
    }

    fn command_permission(
        &mut self,
        request: &CommandRequest,
    ) -> Result<Option<CommandPermission>> {
        self.calls += 1;
        Ok(Some(CommandPermission {
            policy_revision: "fixture".into(),
            allowed: self.allow && *request == self.command,
            reason: "independent fixture invocation".into(),
        }))
    }
    fn claude_approval(
        &mut self,
        request: &claude::ClaudeApproval,
    ) -> Result<Option<codex::ApprovalDecision>> {
        Ok(Some(
            if request.params["tool_name"] == "Write"
                || (self.allow_children
                    && matches!(request.params["tool_name"].as_str(), Some("Agent" | "Read")))
            {
                codex::ApprovalDecision::Approve
            } else {
                codex::ApprovalDecision::Decline
            },
        ))
    }
    fn gemini_approval(
        &mut self,
        request: &gemini::GeminiApproval,
    ) -> Result<Option<codex::ApprovalDecision>> {
        Ok(Some(
            if matches!(
                request.params["tool_name"].as_str(),
                Some("write_to_file" | "view_file")
            ) {
                codex::ApprovalDecision::Approve
            } else {
                codex::ApprovalDecision::Decline
            },
        ))
    }
    fn command_stop(&mut self, command: &CommandRun) -> Result<CommandStop> {
        self.cleanup_requests += 1;
        Ok(CommandStop { scope: sitta_core::StopScope::AllWriters, command_id: Some(command.id), external_writers_stopped: true,
            detail: "the independently fixed fixture check only imports the temporary API and creates no detached or remote work".into() })
    }
    fn agent_stop(
        &mut self,
        attempt: &Attempt,
        turn_id: &str,
        _: &[AgentToolRun],
    ) -> Result<Option<AgentStop>> {
        self.cleanup_requests += 1;
        Ok(Some(AgentStop { scope: sitta_core::StopScope::AllWriters, attempt_id: attempt.id, turn_id: turn_id.into(), external_writers_stopped: true,
            detail: "this protocol peer runs only the fixture's fixed local subprocesses, which create no detached or remote work".into() }))
    }
    fn cancelled(&mut self, active: flow::Active) -> Result<bool> {
        Ok(self.cancel && !matches!(active, flow::Active::Task(_)))
    }
}
fn provider(value: Provider) -> flow::Provider {
    match value {
        Provider::Codex => flow::Provider::Codex,
        Provider::Claude => flow::Provider::Claude,
        Provider::Gemini => flow::Provider::Gemini,
    }
}
struct Models {
    clients: Vec<flow::Client>,
    catalog: Vec<ModelCapabilities>,
    policy: Policy,
}
impl Models {
    fn advance(&self, p: &mut Project, host: &mut impl flow::Host) -> Result<flow::Status> {
        flow::advance(
            &mut p.store,
            p.task.id,
            &self.clients,
            &self.catalog,
            &self.policy,
            host,
        )
    }
}
fn setup(p: &mut Project, providers: &[Provider]) -> Result<Models> {
    let mut clients = Vec::new();
    let mut catalog = Vec::new();
    let mut policies = Vec::new();
    for &provider_id in providers {
        let client = p.fixture(provider_id)?;
        let d = client.discover(&mut p.store, &p.workspace)?;
        let caps = match &d {
            support::Discovery::Codex(d) => d.capabilities(),
            support::Discovery::Claude(d) => d.capabilities(),
            support::Discovery::Gemini(d) => d.capabilities(),
        };
        for cap in &caps {
            policies.push(ModelPolicy {
                model: cap.model.clone(),
                allow_workspace_write: true,
                limits: d
                    .observations()
                    .iter()
                    .map(|o| QuotaLimit {
                        continue_until_reset: None,
                        window: o.bucket.window.clone(),
                        max_percent: 80.,
                        max_age_ms: 60_000,
                    })
                    .collect(),
            });
        }
        clients.push(flow::Client::new(provider(provider_id), client.executable));
        catalog.extend(caps);
    }
    Ok(Models {
        clients,
        catalog,
        policy: Policy {
            account_credits: Default::default(),
            revision: "fixture".into(),
            models: policies,
        },
    })
}
fn request(
    catalog: &[ModelCapabilities],
    which: Provider,
    role: &str,
    purpose: flow::Purpose,
) -> flow::ModelRequest {
    let (provider, _) = which.identity();
    let cap = catalog
        .iter()
        .find(|c| c.model.provider == provider)
        .unwrap();
    flow::ModelRequest {
    note_refs: vec![],
    speed: Default::default(),
        role: role.into(), function: None, model: cap.model.clone(),
        effort: if which == Provider::Gemini { Effort::ModelDefined } else { Effort::Level("high".into()) },
        purpose, instructions: "Fix the API greeting so whitespace around a name is stripped, then verify independently.".into(), reason: "fixture model decision".into(),
    }
}
fn start(
    p: &mut Project,
    initial: flow::ModelRequest,
    roles: &[flow::ModelRequest],
) -> Result<flow::Workflow> {
    let team = p.store.default_team()?;
    let mut config = team.config;
    config.preferences = ExecutionPreferences {
        speed: Default::default(),
        model: Preference::Fixed(initial.model.clone()),
        effort: Preference::Fixed(initial.effort.clone()),
    };
    for request in std::iter::once(&initial).chain(roles) {
        let role = config
            .roles
            .iter_mut()
            .find(|r| r.id == request.role)
            .unwrap();
        role.definition = None;

        role.execution.model = Some(Preference::Fixed(request.model.clone()));
        role.execution.effort = Some(Preference::Fixed(request.effort.clone()));
        role.required = true;
    }
    let reviews: Vec<_> = std::iter::once(&initial)
        .chain(roles)
        .filter(|r| r.purpose == flow::Purpose::Review)
        .map(|r| r.role.clone())
        .collect();
    fs::write(
        p.root.path().join("review-roles.json"),
        serde_json::to_vec(&reviews)?,
    )?;
    let saved = p.store.update_team(team.reference, config)?;
    p.pin_fixture_team(saved.reference)?;
    p.store.start_workflow(p.task.id, initial)
}

fn decision(p: &Project, action: flow::Action) -> String {
    let flow = p.store.workflow(p.task.id).unwrap().unwrap();
    let active = match &flow.action {
        flow::Action::Model { request } => request,
        _ => &flow.source,
    };
    let team = p.store.execution_snapshot(flow.team).unwrap();
    let existing = p.store.task_plan(p.task.id).unwrap();
    let review_path = p.root.path().join("review-roles.json");
    let reviews: Vec<String> = if review_path.exists() {
        serde_json::from_slice(&fs::read(review_path).unwrap()).unwrap()
    } else {
        vec![]
    };
    let plan = existing.is_none().then(|| TaskPlan {
        responsibilities: team
            .config
            .roles
            .iter()
            .filter(|r| r.required || r.id == active.role)
            .map(|r| RoleResponsibility {
                requires_review: reviews.contains(&r.id),
                role: r.id.clone(),
                scope: "Inspect or repair the fixture API".into(),
                acceptance: "Greeting shape and trimming satisfy the request".into(),
            })
            .collect(),
        omitted: team
            .config
            .roles
            .iter()
            .filter(|r| !r.required && r.id != active.role)
            .map(|r| OmittedRole {
                role: r.id.clone(),
                reason: "Not needed for this fixture's scope".into(),
            })
            .collect(),
        reason: "Fixture responsibilities for the selected team".into(),
    });
    let contribution = Some(Assessment {
        summary: "Fixture role inspected its scope".into(),
        evidence: "Inspected the temporary API source; executable checks are proposed separately"
            .into(),
        limitations: vec![],
    });
    let mut proposal = serde_json::to_value(&flow::Decision {
        next_instruction: None,
        notes: vec![],
        pull_request: None,
        response: Some("사용자에게 전달할 응답입니다.".into()),
        plan,
        contribution,
        progress: Progress {
            completed: vec!["inspected API".into()],
            remaining: vec!["independent verification".into()],
            constraints: vec!["retain API response shape".into()],
        },
        action,
    })
    .unwrap();
    // Model replies propose roles; the executor supplies execution settings.
    for field in ["request", "on_failure", "on_success"] {
        if let Some(request) = proposal["action"]
            .get_mut(field)
            .and_then(|v| v.as_object_mut())
        {
            if request.contains_key("role") {
                for execution in ["model", "effort", "speed"] {
                    request.remove(execution);
                }
            }
        }
    }
    proposal.to_string()
}
fn response(p: &Project, which: Provider, text: &str, write: Option<&str>) -> Result<()> {
    p.mode(which, "workflow")?;
    let root = p.root.path().join(which.name());
    let hash = fs::read(p.workspace.join("api.py"))
        .ok()
        .map(|v| format!("{:x}", Sha256::digest(v)));
    let write =
        write.map(|content| json!({"path":"api.py","content":content,"expected_sha256":hash}));
    fs::write(
        root.join("workflow.json"),
        serde_json::to_vec(&json!({"text":text,"write":write}))?,
    )?;
    fs::write(
        root.join("workflow-summary.json"),
        serde_json::to_vec(text)?,
    )?;
    let actions = write
        .map(|mut v| {
            v["name"] = json!("sitta_write_file");
            vec![v]
        })
        .unwrap_or_default();
    fs::write(
        root.join("workflow-actions.json"),
        serde_json::to_vec(&actions)?,
    )?;
    Ok(())
}
fn git(p: &Project, args: &[&str]) -> Result<()> {
    let output = Command::new("/usr/bin/git")
        .arg("-C")
        .arg(&p.workspace)
        .args(args)
        .env("GIT_AUTHOR_NAME", "Fixture")
        .env("GIT_AUTHOR_EMAIL", "fixture@example.test")
        .env("GIT_COMMITTER_NAME", "Fixture")
        .env("GIT_COMMITTER_EMAIL", "fixture@example.test")
        .output()?;
    ensure!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

#[test]
fn all_providers_repair_failed_api_checks_and_finish_in_a_git_worktree() -> Result<()> {
    for (index, writer) in PROVIDERS.into_iter().enumerate() {
        let reviewer = PROVIDERS[(index + 1) % PROVIDERS.len()];
        let mut p = Project::new()?;
        fs::write(
            p.workspace.join("api.py"),
            "def greet(name):\n    return {'message': name}\n",
        )?;
        git(&p, &["init", "-q"])?;
        git(&p, &["add", "api.py"])?;
        git(&p, &["commit", "-qm", "fixture"])?;
        let source = p.workspace.clone();
        p.task = p.store.create_git_task(
            "Make the API greeting strip surrounding whitespace",
            &source,
        )?;
        p.workspace = p.task.workspace.clone();
        let models = setup(&mut p, &[writer, reviewer])?;
        let initial = request(&models.catalog, writer, "orchestrator", flow::Purpose::Work);
        let repair = request(
            &models.catalog,
            writer,
            "implementation",
            flow::Purpose::Work,
        );
        let review = request(
            &models.catalog,
            reviewer,
            "verification",
            flow::Purpose::Review,
        );
        start(&mut p, initial, &[repair.clone(), review.clone()])?;
        let mut host = Host::new();
        for contents in [BAD, GOOD] {
            if contents == GOOD {
                response(
                    &p,
                    writer,
                    &decision(
                        &p,
                        flow::Action::Model {
                            request: repair.clone(),
                        },
                    ),
                    None,
                )?;
                assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Advanced);
                response(
                    &p,
                    writer,
                    &decision(&p, lead_supervision::complete()),
                    Some(GOOD),
                )?;
                assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Advanced);
            }
            response(
                &p,
                writer,
                &decision(
                    &p,
                    flow::Action::Model {
                        request: review.clone(),
                    },
                ),
                (contents == BAD).then_some(BAD),
            )?;
            assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Advanced);
            p.reopen()?;
            response(
                &p,
                reviewer,
                &decision(
                    &p,
                    flow::Action::Check {
                        on_success: None,
                        commands: if contents == GOOD {
                            vec![check(), check()]
                        } else {
                            vec![check()]
                        },
                        on_failure: repair.clone(),
                    },
                ),
                None,
            )?;
            assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Advanced);
            p.reopen()?;
            assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Advanced);
            assert_eq!(lead_supervision::next_role(&p), "orchestrator");
            p.reopen()?;
        }
        response(
            &p,
            writer,
            &decision(&p, lead_supervision::complete()),
            None,
        )?;
        assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Advanced);
        assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Completed);
        assert_eq!(host.calls, 3);
        let report = p.store.report(p.task.id)?;
        assert_eq!(report.task.state, TaskState::Completed);
        assert_eq!(report.attempts.len(), 7);
        assert!(report
            .attempts
            .iter()
            .all(|a| a.attempt.stop.as_ref().unwrap().confirmed()));
        assert_eq!(
            report
                .attempts
                .iter()
                .map(|a| a.attempt.assignment.writes_workspace)
                .collect::<Vec<_>>(),
            [true, false, true, true, true, false, true]
        );
        assert!(report
            .tokens
            .iter()
            .all(|subtotal| subtotal.tokens.input_tokens.unwrap() > 0));
        assert_eq!(fs::read_to_string(p.workspace.join("api.py"))?, GOOD);
        assert!(!fs::read_to_string(source.join("api.py"))?.contains("strip"));
        let diff = p.store.git_diff(p.task.id)?;
        assert!(String::from_utf8_lossy(&diff.patch).contains("name.strip()"));
        let commands = p.store.commands(p.task.id)?;
        assert_eq!(commands[0].process.as_ref().unwrap().exit_code, Some(1));
        assert_eq!(commands[1].process.as_ref().unwrap().exit_code, Some(0));
        assert_eq!(commands[2].process.as_ref().unwrap().exit_code, Some(0));
        if writer == Provider::Gemini {
            let page = p.store.timeline(p.task.id, None, 200)?;
            let tools = p.store.agent_tools(p.task.id, 0, 20)?;
            assert_eq!(tools.len(), 2);
            assert!(tools.iter().all(|r| r.status == AgentToolStatus::Completed
                && matches!(r.tool, AgentTool::FileChange { .. })));
            assert_eq!(
                page.entries
                    .iter()
                    .filter(|e| e.kind == timeline::TimelineKind::Approval
                        && e.text == "Antigravity approval sent")
                    .count(),
                0
            );
            assert!(!page.entries.iter().any(
                |e| e.text.contains("must not reach display") || e.text.contains("\"action\"")
            ));
            assert!(
                page.entries
                    .iter()
                    .find(|e| e.kind == timeline::TimelineKind::Tool)
                    .unwrap()
                    .seq
                    < page
                        .entries
                        .iter()
                        .find(|e| e.kind == timeline::TimelineKind::Answer)
                        .unwrap()
                        .seq
            );
        }
    }
    Ok(())
}

#[test]
fn all_providers_can_complete_with_attributed_assessment_without_review_or_commands() -> Result<()>
{
    for provider in PROVIDERS {
        let mut p = Project::new()?;
        let models = setup(&mut p, &[provider])?;
        let initial = request(
            &models.catalog,
            provider,
            "orchestrator",
            flow::Purpose::Work,
        );
        start(&mut p, initial, &[])?;
        let assessment = Assessment {
            summary: "Updated the API example".into(),
            evidence: "Compared api.py with the requested greeting example; the dictionary shape and whitespace trimming match. This fixture exercises source inspection, not an API test.".into(),
            limitations: vec!["No executable or browser check was performed".into()],
        };
        response(
            &p,
            provider,
            &decision(
                &p,
                flow::Action::Complete {
                    assessment: assessment.clone(),
                },
            ),
            Some(GOOD),
        )?;
        let mut host = Host::new();
        assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Advanced);
        assert_ne!(p.store.task(p.task.id)?.state, TaskState::Completed);
        p.reopen()?;
        assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Completed);
        p.reopen()?;
        let saved = p.store.workflow(p.task.id)?.unwrap();
        let verified = p
            .store
            .verification(p.task.id, saved.verification.unwrap())?;
        assert!(verified.checks.is_empty());
        let evidence = verified.assessment.unwrap();
        assert_eq!(evidence.assessment.evidence, assessment.evidence);
        assert_eq!(evidence.assessment.limitations, assessment.limitations);
        assert_eq!(
            verified.workspace_revision,
            workspace_revision(&p.workspace)?
        );
        let report = p.store.report(p.task.id)?;
        assert_eq!(report.attempts.len(), 1);
        assert_eq!(evidence.attempt_id, report.attempts[0].attempt.id);
        assert!(report.attempts[0]
            .attempt
            .stop
            .as_ref()
            .unwrap()
            .confirmed());
        assert!(p.store.commands(p.task.id)?.is_empty());
        assert_eq!(host.calls, 0);
    }
    Ok(())
}

#[test]
fn work_models_can_check_directly_and_git_ignored_caches_do_not_invalidate_results() -> Result<()> {
    for provider in PROVIDERS {
        let mut p = Project::new()?;
        fs::write(p.workspace.join(".gitignore"), "__pycache__/\n")?;
        fs::write(p.workspace.join("api.py"), BAD)?;
        git(&p, &["init", "-q"])?;
        git(&p, &["add", "."])?;
        git(&p, &["commit", "-qm", "fixture"])?;
        p.store
            .reconcile_workspace(p.task.id, Progress::default())?;
        let models = setup(&mut p, &[provider])?;
        let initial = request(
            &models.catalog,
            provider,
            "orchestrator",
            flow::Purpose::Work,
        );
        start(&mut p, initial.clone(), &[])?;
        let mut host = Host::new();
        // Deliberately write inside the ignored cache; inherited Python settings
        // cannot turn this into a test that accidentally produces no output.
        host.command.args[2].push_str("; import pathlib; pathlib.Path('__pycache__').mkdir(exist_ok=True); pathlib.Path('__pycache__/fixture.cache').write_text('cached')");
        response(
            &p,
            provider,
            &decision(
                &p,
                flow::Action::Check {
                    on_success: None,
                    commands: vec![host.command.clone()],
                    on_failure: initial,
                },
            ),
            Some(GOOD),
        )?;
        assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Advanced);
        assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Completed);
        assert!(p.workspace.join("__pycache__/fixture.cache").is_file());
        assert_eq!(p.store.report(p.task.id)?.attempts.len(), 1);
        let run = &p.store.commands(p.task.id)?[0];
        assert_eq!(
            run.input_revision,
            run.final_revision.as_ref().unwrap().as_str()
        );
        let verified = p.store.verification(
            p.task.id,
            p.store.workflow(p.task.id)?.unwrap().verification.unwrap(),
        )?;
        assert_eq!(verified.checks.len(), 1);
        assert!(verified.assessment.is_none());
    }
    Ok(())
}

#[test]
fn assessment_completion_rejects_changed_artifacts_and_rolls_back_failed_saves() -> Result<()> {
    for mode in ["files", "checkpoint", "command", "save"] {
        let mut p = Project::new()?;
        let models = setup(&mut p, &[Provider::Codex])?;
        let initial = request(
            &models.catalog,
            Provider::Codex,
            "orchestrator",
            flow::Purpose::Work,
        );
        start(&mut p, initial, &[])?;
        response(
            &p,
            Provider::Codex,
            &decision(
                &p,
                flow::Action::Complete {
                    assessment: Assessment {
                        summary: "Edited source".into(),
                        evidence: "Compared api.py with the requested example".into(),
                        limitations: vec![],
                    },
                },
            ),
            Some(GOOD),
        )?;
        let mut host = Host::new();
        assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Advanced);
        let db = rusqlite::Connection::open(p.root.path().join("tasks.sqlite"))?;
        match mode {
            "files" => fs::write(p.workspace.join("api.py"), BAD)?,
            "checkpoint" => { p.store.reconcile_workspace(p.task.id, Progress::default())?; },
            "command" => {
                let mut run = sitta_core::commands::RunningCommand::start(
                    &mut p.store, p.task.id,
                    CommandRequest { program: "/usr/bin/false".into(), args: vec![], directory: ".".into() },
                    &CommandPermission { allowed: true, policy_revision: "fixture".into(), reason: "new failure after assessment".into() },
                )?;
                while !run.poll(&mut p.store, std::time::Duration::from_millis(10))? {}
                let stop = CommandStop { scope: sitta_core::StopScope::AllWriters, command_id: Some(run.id()), external_writers_stopped: true, detail: "false has no background work".into() };
                assert_eq!(run.finish(&mut p.store, stop)?.outcome, Some(Outcome::Failed));
            }
            _ => db.execute_batch("CREATE TRIGGER reject_assessment BEFORE UPDATE ON orchestrations WHEN json_extract(NEW.data,'$.verification') IS NOT NULL BEGIN SELECT RAISE(FAIL,'injected completion save failure'); END;")?,
        }
        let result = models.advance(&mut p, &mut host);
        assert!(
            matches!(result, Err(_) | Ok(flow::Status::Paused(_))),
            "{mode}: {result:?}"
        );
        assert_ne!(p.store.task(p.task.id)?.state, TaskState::Completed);
        assert_eq!(
            db.query_row("SELECT count(*) FROM verifications", [], |r| r
                .get::<_, i64>(0))?,
            0
        );
        assert!(p.store.workflow(p.task.id)?.unwrap().verification.is_none());
    }
    Ok(())
}

#[test]
fn completed_decisions_preserve_team_context_and_user_answers() -> Result<()> {
    let mut p = Project::new()?;
    let team = p.store.default_team()?;
    let mut config = team.config;
    config.instructions = "TEAM-CONTEXT-MARKER".into();
    config.roles[0].definition = None;

    config.roles[0].instructions = "ROLE-CONTEXT-MARKER".into();
    let updated = p.store.update_team(team.reference, config)?;
    p.pin_fixture_team(updated.reference)?;
    let models = setup(&mut p, &[Provider::Claude])?;
    let first = request(
        &models.catalog,
        Provider::Claude,
        "orchestrator",
        flow::Purpose::Work,
    );
    start(&mut p, first, &[])?;
    response(
        &p,
        Provider::Claude,
        &decision(
            &p,
            flow::Action::Ask {
                options: Vec::new(),
                question: "Which endpoint?".into(),
            },
        ),
        None,
    )?;
    let mut host = Host::new();
    assert_eq!(
        models.advance(&mut p, &mut host)?,
        flow::Status::AwaitingInput("Which endpoint?".into())
    );
    assert_eq!(host.calls, 0);
    let submitted = fs::read_to_string(p.root.path().join("claude/submitted"))?;
    assert!(submitted.contains("TEAM-CONTEXT-MARKER") && submitted.contains("ROLE-CONTEXT-MARKER"));
    p.reopen()?;
    p.store
        .answer_workflow(p.task.id, "Use the greeting endpoint")?;
    response(
        &p,
        Provider::Claude,
        &decision(
            &p,
            flow::Action::Ask {
                options: Vec::new(),
                question: "Saved".into(),
            },
        ),
        None,
    )?;
    models.advance(&mut p, &mut host)?;
    assert!(fs::read_to_string(p.root.path().join("claude/submitted"))?
        .contains("Use the greeting endpoint"));
    Ok(())
}

#[test]
fn valid_decision_json_in_nonfinal_messages_cannot_dispatch() -> Result<()> {
    for (which, kind) in [
        (Provider::Codex, "delta"),
        (Provider::Codex, "commentary"),
        (Provider::Claude, "delta"),
    ] {
        let mut p = Project::new()?;
        let models = setup(&mut p, &[which])?;
        let first = request(&models.catalog, which, "orchestrator", flow::Purpose::Work);
        start(&mut p, first.clone(), &[])?;
        let text = decision(
            &p,
            flow::Action::Check {
                commands: vec![check()],
                on_failure: first.clone(),
                on_success: None,
            },
        );
        p.mode(which, "workflow")?;
        fs::write(
            p.root.path().join(which.name()).join("workflow.json"),
            serde_json::to_vec(&json!({"text":null,"interim":text,"interim_kind":kind}))?,
        )?;
        let mut host = Host::new();
        let status = models.advance(&mut p, &mut host)?;
        let flow::Status::Advanced = status else {
            anyhow::bail!("{which:?}/{kind} dispatched an interim decision: {status:?}");
        };
        let reason = p
            .store
            .workflow(p.task.id)?
            .unwrap()
            .decision_repair
            .unwrap()
            .reason;
        // The peer completed normally; rejection must come from the missing
        // final decision, not an unrelated protocol, quota or setup failure.
        assert!(
            reason.contains("expected one complete decision JSON object"),
            "{reason}"
        );
        let report = p.store.report(p.task.id)?;
        assert_eq!(report.attempts.len(), 1);
        let attempt = &report.attempts[0].attempt;
        assert_eq!(attempt.outcome, Some(Outcome::Succeeded));
        assert!(attempt.stop.as_ref().unwrap().confirmed());
        assert!(p.store.task_plan(p.task.id)?.is_none());
        assert!(p.store.commands(p.task.id)?.is_empty());
        assert_eq!(host.calls, 0);
        assert!(host.activity.iter().any(|e| e.starts_with("provider:")));
        assert!(!host.activity.iter().any(|e| e.starts_with("decision:")));

        // The identical JSON is a valid decision when supplied as a final answer.
        p.store
            .replan_workflow(p.task.id, first, "retry with a final answer")?;
        response(&p, which, &text, None)?;
        assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Advanced);
        assert!(matches!(
            p.store.workflow(p.task.id)?.unwrap().action,
            flow::Action::Check { .. }
        ));
    }
    Ok(())
}

#[test]
fn model_cannot_omit_evidence_bypass_command_permission_or_select_an_unknown_role() -> Result<()> {
    for invalid in [
        "empty-check",
        "empty-assessment",
        "unknown-role",
        "forged-permission",
        "malformed",
    ] {
        let mut p = Project::new()?;
        let models = setup(&mut p, &[Provider::Codex])?;
        let first = request(
            &models.catalog,
            Provider::Codex,
            "orchestrator",
            flow::Purpose::Work,
        );
        start(&mut p, first.clone(), &[])?;
        let text = match invalid {
            "empty-check" => decision(&p, flow::Action::Check { on_success: None, commands: vec![], on_failure: first.clone() }),
            "empty-assessment" => decision(&p, flow::Action::Complete { assessment: Assessment { summary: "Done".into(), evidence: " ".into(), limitations: vec![] } }),
            "unknown-role" => { let mut wrong = first; wrong.role = "unknown".into(); decision(&p, flow::Action::Model { request: wrong }) },
            "forged-permission" => "{\"progress\":{\"completed\":[],\"remaining\":[],\"constraints\":[]},\"action\":{\"kind\":\"ask\",\"question\":\"ok\",\"permission\":true}}".into(),
            _ => "finished!".into(),
        };
        response(&p, Provider::Codex, &text, None)?;
        let mut host = Host::new();
        let status = models.advance(&mut p, &mut host)?;
        if invalid == "unknown-role" {
            assert!(matches!(status, flow::Status::Paused(_)));
            assert!(p
                .store
                .workflow(p.task.id)?
                .unwrap()
                .decision_repair
                .is_none());
        } else {
            assert_eq!(status, flow::Status::Advanced);
            assert!(p
                .store
                .workflow(p.task.id)?
                .unwrap()
                .decision_repair
                .is_some());
        }
        assert_eq!(host.calls, 0);
        assert!(p.store.commands(p.task.id)?.is_empty());
        assert_ne!(p.store.task(p.task.id)?.state, TaskState::Completed);
    }
    let mut p = Project::new()?;
    let models = setup(&mut p, &[Provider::Codex])?;
    let first = request(
        &models.catalog,
        Provider::Codex,
        "orchestrator",
        flow::Purpose::Review,
    );
    start(&mut p, first.clone(), &[])?;
    response(
        &p,
        Provider::Codex,
        &decision(
            &p,
            flow::Action::Check {
                on_success: None,
                commands: vec![check()],
                on_failure: first,
            },
        ),
        None,
    )?;
    let mut host = Host::new();
    assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Advanced);
    host.allow = false;
    assert!(matches!(
        models.advance(&mut p, &mut host)?,
        flow::Status::Paused(_)
    ));
    assert!(p.store.commands(p.task.id)?.is_empty());
    Ok(())
}

#[test]
fn stale_decisions_and_interrupted_command_dispatch_are_not_replayed() -> Result<()> {
    let mut p = Project::new()?;
    fs::write(p.workspace.join("api.py"), GOOD)?;
    let models = setup(&mut p, &[Provider::Codex])?;
    let review = request(
        &models.catalog,
        Provider::Codex,
        "orchestrator",
        flow::Purpose::Review,
    );
    start(&mut p, review.clone(), &[])?;
    let proposal = decision(
        &p,
        flow::Action::Check {
            on_success: None,
            commands: vec![check()],
            on_failure: review.clone(),
        },
    );
    response(&p, Provider::Codex, &proposal, None)?;
    let mut host = Host::new();
    models.advance(&mut p, &mut host)?;
    p.store
        .reconcile_workspace(p.task.id, Progress::default())?;
    assert!(models.advance(&mut p, &mut host).is_err());
    assert_eq!(host.calls, 0);
    p.store
        .replan_workflow(p.task.id, review.clone(), "accept new checkpoint")?;
    models.advance(&mut p, &mut host)?;
    let db = rusqlite::Connection::open(&p.db)?;
    db.execute_batch("CREATE TRIGGER reject_workflow_command BEFORE UPDATE ON orchestrations WHEN json_extract(NEW.data,'$.active.Command') IS NOT NULL BEGIN SELECT RAISE(FAIL,'injected workflow save failure'); END;")?;
    assert!(matches!(
        models.advance(&mut p, &mut host)?,
        flow::Status::Paused(_)
    ));
    db.execute_batch("DROP TRIGGER reject_workflow_command;")?;
    p.reopen()?;
    assert!(models.advance(&mut p, &mut host).is_err());
    let runs = p.store.commands(p.task.id)?;
    assert_eq!(runs.len(), 1);
    let id = runs[0].id;
    sitta_core::commands::recover(
        &mut p.store,
        id,
        CommandStop {
            scope: sitta_core::StopScope::AllWriters,
            command_id: Some(id),
            external_writers_stopped: true,
            detail: "fixture creates no detached work".into(),
        },
    )?;
    p.store.replan_workflow(
        p.task.id,
        review,
        "command was interrupted; inspect instead of replaying",
    )?;
    response(
        &p,
        Provider::Codex,
        &decision(
            &p,
            flow::Action::Ask {
                options: Vec::new(),
                question: "replanned".into(),
            },
        ),
        None,
    )?;
    assert_eq!(
        models.advance(&mut p, &mut host)?,
        flow::Status::AwaitingInput("replanned".into())
    );
    assert_eq!(p.store.commands(p.task.id)?.len(), 1);
    Ok(())
}

#[test]
fn review_sessions_cannot_write_through_any_provider() -> Result<()> {
    for which in PROVIDERS {
        let mut p = Project::new()?;
        fs::write(p.workspace.join("api.py"), GOOD)?;
        let models = setup(&mut p, &[which])?;
        let review = request(
            &models.catalog,
            which,
            "orchestrator",
            flow::Purpose::Review,
        );
        start(&mut p, review, &[])?;
        response(
            &p,
            which,
            &decision(
                &p,
                flow::Action::Ask {
                    options: Vec::new(),
                    question: "inspected".into(),
                },
            ),
            Some(BAD),
        )?;
        let _ = models.advance(&mut p, &mut Host::new())?;
        assert_eq!(fs::read_to_string(p.workspace.join("api.py"))?, GOOD);
        assert!(
            !p.store.report(p.task.id)?.attempts[0]
                .attempt
                .assignment
                .writes_workspace
        );
        assert_ne!(p.store.task(p.task.id)?.state, TaskState::Completed);
    }
    Ok(())
}

#[test]
fn command_admission_rechecks_checkpoint_after_host_authorization() -> Result<()> {
    struct RacingHost {
        db: std::path::PathBuf,
        task: i64,
        replan: bool,
    }
    impl flow::Host for RacingHost {
        fn command_permission(
            &mut self,
            request: &CommandRequest,
        ) -> Result<Option<CommandPermission>> {
            let mut store = Store::open(&self.db)?;
            if self.replan {
                let source = store.workflow(self.task)?.unwrap().source;
                store.replan_workflow(
                    self.task,
                    source,
                    "user changed direction during authorization",
                )?;
            } else {
                store.reconcile_workspace(self.task, Progress::default())?;
            }
            Host::new().command_permission(request)
        }
        fn command_stop(&mut self, _: &CommandRun) -> Result<CommandStop> {
            unreachable!()
        }
        fn cancelled(&mut self, _: flow::Active) -> Result<bool> {
            Ok(false)
        }
    }
    for replan in [false, true] {
        let mut p = Project::new()?;
        fs::write(p.workspace.join("api.py"), GOOD)?;
        let models = setup(&mut p, &[Provider::Codex])?;
        let review = request(
            &models.catalog,
            Provider::Codex,
            "orchestrator",
            flow::Purpose::Review,
        );
        start(&mut p, review.clone(), &[])?;
        response(
            &p,
            Provider::Codex,
            &decision(
                &p,
                flow::Action::Check {
                    on_success: None,
                    commands: vec![check()],
                    on_failure: review,
                },
            ),
            None,
        )?;
        models.advance(&mut p, &mut Host::new())?;
        let mut host = RacingHost {
            db: p.db.clone(),
            task: p.task.id,
            replan,
        };
        assert!(matches!(
            models.advance(&mut p, &mut host)?,
            flow::Status::Paused(_)
        ));
        assert!(p.store.commands(p.task.id)?.is_empty());
    }
    Ok(())
}

#[test]
fn cancelled_command_with_owned_cleanup_releases_the_workspace() -> Result<()> {
    struct UncertainHost;
    impl flow::Host for UncertainHost {
        fn command_permission(
            &mut self,
            request: &CommandRequest,
        ) -> Result<Option<CommandPermission>> {
            Host::new().command_permission(request)
        }
        fn command_stop(&mut self, command: &CommandRun) -> Result<CommandStop> {
            Ok(CommandStop {
                scope: sitta_core::StopScope::AllWriters,
                command_id: Some(command.id),
                external_writers_stopped: false,
                detail: "cleanup could not be confirmed".into(),
            })
        }
        fn cancelled(&mut self, active: flow::Active) -> Result<bool> {
            Ok(matches!(active, flow::Active::Command(_)))
        }
    }
    let mut p = Project::new()?;
    p.use_legacy_cleanup()?;
    fs::write(p.workspace.join("api.py"), GOOD)?;
    let models = setup(&mut p, &[Provider::Codex])?;
    let review = request(
        &models.catalog,
        Provider::Codex,
        "orchestrator",
        flow::Purpose::Review,
    );
    start(&mut p, review.clone(), &[])?;
    response(
        &p,
        Provider::Codex,
        &decision(
            &p,
            flow::Action::Check {
                on_success: None,
                commands: vec![check()],
                on_failure: review.clone(),
            },
        ),
        None,
    )?;
    models.advance(&mut p, &mut UncertainHost)?;
    assert!(matches!(
        models.advance(&mut p, &mut UncertainHost)?,
        flow::Status::Interrupted
    ));
    assert_ne!(p.store.task(p.task.id)?.state, TaskState::Blocked);
    assert!(p.store.commands(p.task.id)?[0]
        .stop
        .as_ref()
        .unwrap()
        .confirmed());
    assert_eq!(
        p.store.commands(p.task.id)?[0].outcome,
        Some(Outcome::Cancelled)
    );
    Ok(())
}

#[test]
fn v9_upgrade_preserves_existing_records_and_does_not_start_work() -> Result<()> {
    let mut p = Project::new()?;
    p.store.reconcile_workspace(
        p.task.id,
        Progress {
            completed: vec!["saved before upgrade".into()],
            ..Progress::default()
        },
    )?;
    let db = rusqlite::Connection::open(&p.db)?;
    let before: String = db.query_row(
        "SELECT data FROM checkpoints WHERE task_id=?1 ORDER BY id DESC LIMIT 1",
        [p.task.id],
        |r| r.get(0),
    )?;
    let team = p.store.default_team()?;
    p.materialize_legacy_teams()?;
    db.execute_batch("ALTER TABLE tasks DROP COLUMN observed_cleanup; ALTER TABLE tasks DROP COLUMN initial_delivery; DROP TABLE IF EXISTS task_model_changes; DROP TABLE IF EXISTS task_limits; DROP TABLE IF EXISTS team_roles; DROP TABLE IF EXISTS role_revisions; DROP TABLE IF EXISTS roles; DROP TABLE agent_tools; DROP TABLE task_plans; DROP TABLE orchestrations; DROP TABLE task_trash; DROP TRIGGER task_sequence_insert; DROP TABLE task_sequence; DROP TABLE timeline_entries; DROP TABLE timeline_heads; DROP TABLE timeline_meta; DROP TABLE user_messages; DROP TABLE publications; DROP TABLE IF EXISTS workspace_files; DROP TABLE IF EXISTS workspace_texts; DROP TABLE IF EXISTS workspace_baselines; PRAGMA user_version=9;")?;
    p.reopen()?;
    let after: String = db.query_row(
        "SELECT data FROM checkpoints WHERE task_id=?1 ORDER BY id DESC LIMIT 1",
        [p.task.id],
        |r| r.get(0),
    )?;
    assert_eq!(before, after);
    assert_eq!(p.store.default_team()?.reference.id, team.reference.id);
    assert_eq!(p.store.execution_snapshot(team.reference)?, team);
    assert_eq!(p.store.task(p.task.id)?.team, Some(team.reference));
    assert!(p.store.workflow(p.task.id)?.is_none());
    assert!(p.store.report(p.task.id)?.attempts.is_empty());
    assert!(p.store.commands(p.task.id)?.is_empty());
    assert_eq!(
        db.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))?,
        36
    );
    Ok(())
}

#[test]
#[ignore = "requires an explicitly selected Codex subscription; consumes model usage"]
fn live_codex_orchestration_edits_reviews_and_verifies() -> Result<()> {
    use std::time::{Duration, Instant};
    struct LiveHost {
        workspace: std::path::PathBuf,
        deadline: Instant,
    }
    impl flow::Host for LiveHost {
        fn codex_approval(
            &mut self,
            request: &codex::CodexApproval,
        ) -> Result<Option<codex::ApprovalDecision>> {
            Ok(Some(
                if request.method == "item/fileChange/requestApproval" {
                    codex::ApprovalDecision::Approve
                } else {
                    codex::ApprovalDecision::Decline
                },
            ))
        }

        fn command_permission(
            &mut self,
            request: &CommandRequest,
        ) -> Result<Option<CommandPermission>> {
            // Inspect generated syntax without evaluating it before authorizing
            // this fixture's one command. Never claim arbitrary code is confined.
            let output = Command::new("/usr/bin/python3").args(["-B", "-c",
                "import ast,pathlib,sys; assert ast.dump(ast.parse(pathlib.Path(sys.argv[1]).read_text())) == ast.dump(ast.parse(sys.argv[2]))"])
                .arg(self.workspace.join("api.py")).arg(GOOD).output()?;
            ensure!(
                output.status.success(),
                "generated API exceeded the fixture's allowed syntax"
            );
            Host::new().command_permission(request)
        }
        fn command_stop(&mut self, command: &CommandRun) -> Result<CommandStop> {
            Host::new().command_stop(command)
        }
        fn cancelled(&mut self, _: flow::Active) -> Result<bool> {
            Ok(Instant::now() >= self.deadline)
        }
    }
    let mut p = Project::new()?;
    fs::write(p.workspace.join("api.py"), BAD)?;
    git(&p, &["init", "-q"])?;
    git(&p, &["add", "api.py"])?;
    git(&p, &["commit", "-qm", "fixture"])?;
    let instructions = format!("Assign implementation and verification responsibilities. Have the implementation role fix api.py so greet strips surrounding whitespace before greeting. The exact required Python source is {GOOD:?}; use native apply_patch and do not run native commands in this fixture. The independently authorized fixture command is {}. Have a fresh read-only verification session inspect the implementation and propose exactly this command; no other command is authorized. No clarification is needed.", serde_json::to_string(&check())?);
    p.task = p.store.create_git_task(&instructions, &p.workspace)?;
    p.workspace = p.task.workspace.clone();
    let live = support::Client::live(Provider::Codex)?;
    let discovery = live.discover(&mut p.store, &p.workspace)?;
    let caps = match &discovery {
        support::Discovery::Codex(d) => d.capabilities(),
        _ => unreachable!(),
    };
    let selected = caps
        .into_iter()
        .find(|c| c.model.model == live.model)
        .ok_or_else(|| anyhow::anyhow!("explicit live model is not discovered"))?;
    let policy = Policy {
        account_credits: Default::default(),
        revision: "orchestration-live-fixture".into(),
        models: vec![ModelPolicy {
            model: selected.model.clone(),
            allow_workspace_write: true,
            limits: discovery
                .observations()
                .iter()
                .map(|o| QuotaLimit {
                    continue_until_reset: None,
                    window: o.bucket.window.clone(),
                    max_percent: 80.,
                    max_age_ms: 60_000,
                })
                .collect(),
        }],
    };
    let catalog = vec![selected];
    let mut first = request(
        &catalog,
        Provider::Codex,
        "orchestrator",
        flow::Purpose::Work,
    );
    first.effort = Effort::Level("low".into());
    first.instructions = instructions;
    first.reason = "explicit live fixture bootstrap; subsequent roles are model proposals".into();
    let mut implementation = first.clone();
    implementation.role = "implementation".into();
    let mut review = first.clone();
    review.role = "verification".into();
    review.purpose = flow::Purpose::Review;
    start(&mut p, first, &[implementation, review])?;
    let clients = vec![flow::Client::new(flow::Provider::Codex, live.executable)];
    let mut host = LiveHost {
        workspace: p.workspace.clone(),
        deadline: Instant::now() + Duration::from_secs(180),
    };
    // Fixture-only usage/time bounds, never product task limits.
    for _ in 0..8 {
        match flow::advance(
            &mut p.store,
            p.task.id,
            &clients,
            &catalog,
            &policy,
            &mut host,
        )? {
            flow::Status::Advanced => p.reopen()?,
            flow::Status::Completed => break,
            status => anyhow::bail!("live workflow did not complete: {status:?}"),
        }
    }
    let report = p.store.report(p.task.id)?;
    ensure!(
        report.task.state == TaskState::Completed,
        "fixture step bound reached"
    );
    ensure!(
        report
            .attempts
            .iter()
            .any(|a| !a.attempt.assignment.writes_workspace),
        "independent review missing"
    );
    ensure!(
        report.attempts.iter().all(|a| a
            .attempt
            .stop
            .as_ref()
            .is_some_and(StopEvidence::confirmed)),
        "cleanup missing"
    );
    ensure!(
        String::from_utf8_lossy(&p.store.git_diff(p.task.id)?.patch).contains("strip"),
        "expected diff missing"
    );
    let responsibilities = p
        .store
        .task_plan(p.task.id)?
        .ok_or_else(|| anyhow::anyhow!("missing responsibility plan"))?;
    ensure!(
        ["orchestrator", "implementation", "verification"]
            .iter()
            .all(|role| responsibilities.evidence.iter().any(|e| e.role == *role)),
        "assigned role evidence missing"
    );
    println!(
        "completed: attempts={}, commands={}, tokens={:?}",
        report.attempts.len(),
        p.store.commands(p.task.id)?.len(),
        report.tokens
    );
    Ok(())
}

#[test]
fn crashed_check_returns_saved_signal_evidence_to_repair_model() -> Result<()> {
    let mut p = Project::new()?;
    fs::write(
        p.workspace.join("api.py"),
        "import os, signal\nos.kill(os.getpid(), signal.SIGKILL)\n",
    )?;
    let models = setup(&mut p, &[Provider::Codex, Provider::Claude])?;
    let review = request(
        &models.catalog,
        Provider::Codex,
        "orchestrator",
        flow::Purpose::Review,
    );
    let repair = request(
        &models.catalog,
        Provider::Claude,
        "implementation",
        flow::Purpose::Work,
    );
    start(&mut p, review, std::slice::from_ref(&repair))?;
    response(
        &p,
        Provider::Codex,
        &decision(
            &p,
            flow::Action::Check {
                on_success: None,
                commands: vec![check()],
                on_failure: repair,
            },
        ),
        None,
    )?;
    let mut host = Host::new();
    assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Advanced);
    assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Advanced);
    p.reopen()?;
    let saved = p.store.workflow(p.task.id)?.unwrap();
    assert!(saved.active.is_none());
    assert!(
        matches!(saved.action, flow::Action::Model { request } if request.role == "implementation" && request.model.provider == "anthropic")
    );
    let run = p.store.commands(p.task.id)?.pop().unwrap();
    assert_eq!(run.outcome, Some(Outcome::Failed));
    assert_eq!(run.process.unwrap().exit_signal, Some(9));
    assert!(run.stop.unwrap().confirmed());
    response(
        &p,
        Provider::Claude,
        &decision(
            &p,
            flow::Action::Ask {
                options: Vec::new(),
                question: "repaired".into(),
            },
        ),
        Some(GOOD),
    )?;
    assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Advanced);
    assert_eq!(lead_supervision::next_role(&p), "orchestrator");
    let submitted: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(p.root.path().join("claude/submitted"))?)?;
    let prompt = submitted
        .pointer("/message/content/0/text")
        .unwrap()
        .as_str()
        .unwrap();
    let context: serde_json::Value =
        serde_json::from_str(prompt.split_once("Task data:\n").unwrap().1)?;
    assert_eq!(context["last_command"]["run"]["process"]["exit_signal"], 9);
    assert_eq!(fs::read_to_string(p.workspace.join("api.py"))?, GOOD);
    assert_ne!(p.store.task(p.task.id)?.state, TaskState::Completed);
    Ok(())
}

#[test]
fn idle_cancellation_survives_restart_and_requires_replanning() -> Result<()> {
    struct CancelTask;
    impl flow::Host for CancelTask {
        fn command_permission(&mut self, _: &CommandRequest) -> Result<Option<CommandPermission>> {
            panic!("cancelled task must not request a command")
        }
        fn command_stop(&mut self, _: &CommandRun) -> Result<CommandStop> {
            panic!("cancelled idle task has no command")
        }
        fn cancelled(&mut self, active: flow::Active) -> Result<bool> {
            assert!(matches!(active, flow::Active::Task(_)));
            Ok(true)
        }
    }
    for action in ["complete", "check", "ask", "model"] {
        let mut p = Project::new()?;
        let models = setup(&mut p, &[Provider::Codex])?;
        let initial = request(
            &models.catalog,
            Provider::Codex,
            "orchestrator",
            flow::Purpose::Work,
        );
        let mut next = initial.clone();
        next.role = "implementation".into();
        start(
            &mut p,
            initial.clone(),
            if action == "model" {
                std::slice::from_ref(&next)
            } else {
                &[]
            },
        )?;
        let proposed = match action {
            "complete" => flow::Action::Complete {
                assessment: Assessment {
                    summary: "Updated example".into(),
                    evidence: "Inspected saved source".into(),
                    limitations: vec![],
                },
            },
            "check" => flow::Action::Check {
                on_success: None,
                commands: vec![check()],
                on_failure: initial.clone(),
            },
            "ask" => flow::Action::Ask {
                options: Vec::new(),
                question: "Continue?".into(),
            },
            _ => flow::Action::Model { request: next },
        };
        response(&p, Provider::Codex, &decision(&p, proposed), Some(GOOD))?;
        let mut host = Host::new();
        let status = models.advance(&mut p, &mut host)?;
        assert!(matches!(
            status,
            flow::Status::Advanced | flow::Status::AwaitingInput(_)
        ));
        assert_eq!(
            models.advance(&mut p, &mut CancelTask)?,
            flow::Status::Interrupted
        );
        p.reopen()?;
        assert_eq!(p.store.task(p.task.id)?.state, TaskState::Interrupted);
        assert_eq!(p.store.report(p.task.id)?.attempts.len(), 1);
        assert!(p.store.commands(p.task.id)?.is_empty());
        assert!(p.store.workflow(p.task.id)?.unwrap().verification.is_none());
        assert_eq!(
            models.advance(&mut p, &mut host)?,
            flow::Status::Interrupted
        );
        p.store.resume_task(p.task.id)?;
        assert!(models.advance(&mut p, &mut host).is_err());
        p.store
            .replan_workflow(p.task.id, initial, "user resumed with a new plan")?;
        assert!(p.store.workflow(p.task.id)?.unwrap().active.is_none());
    }
    Ok(())
}

#[test]
fn development_checks_handoff_to_the_configured_independent_reviewer() -> Result<()> {
    for (index, reviewer) in PROVIDERS.into_iter().enumerate() {
        let writer = PROVIDERS[(index + 1) % PROVIDERS.len()];
        let mut p = Project::new()?;
        let models = setup(&mut p, &[writer, reviewer])?;
        let initial = request(&models.catalog, writer, "orchestrator", flow::Purpose::Work);
        let implementation = request(
            &models.catalog,
            writer,
            "implementation",
            flow::Purpose::Work,
        );
        let review = request(
            &models.catalog,
            reviewer,
            "verification",
            flow::Purpose::Review,
        );
        start(&mut p, initial, &[implementation.clone(), review.clone()])?;
        let mut host = Host::new();
        response(
            &p,
            writer,
            &decision(
                &p,
                flow::Action::Model {
                    request: implementation.clone(),
                },
            ),
            None,
        )?;
        assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Advanced);
        response(
            &p,
            writer,
            &decision(
                &p,
                flow::Action::Check {
                    commands: vec![check()],
                    on_failure: implementation,
                    on_success: Some(Box::new(review.clone())),
                },
            ),
            Some(GOOD),
        )?;
        assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Advanced);
        assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Advanced);
        let saved = p.store.workflow(p.task.id)?.unwrap();
        let checks = saved.verification.unwrap();
        assert_eq!(
            p.store.verification(p.task.id, checks)?.checks[0].exit_code,
            0
        );
        assert!(p.store.complete_task(p.task.id, checks).is_err());
        assert_eq!(lead_supervision::next_role(&p), "orchestrator");
        assert_eq!(p.store.task(p.task.id)?.state, TaskState::Waiting);
        assert_eq!(p.store.task_plan(p.task.id)?.unwrap().evidence.len(), 2);
        p.reopen()?;
        response(
            &p,
            writer,
            &decision(
                &p,
                flow::Action::Model {
                    request: review.clone(),
                },
            ),
            None,
        )?;
        assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Advanced);
        response(&p, reviewer, &decision(&p, flow::Action::Complete { assessment: Assessment {
            summary: "Verified API change".into(), evidence: "Inspected API source against the greeting requirement and the saved passing check".into(), limitations: vec![],
        } }), None)?;
        if reviewer == Provider::Claude {
            let path = p.root.path().join("claude/workflow.json");
            let mut payload: serde_json::Value = serde_json::from_slice(&fs::read(&path)?)?;
            payload["expected_input_fragments"] = json!(["commands", "exit_code"]);
            fs::write(path, serde_json::to_vec(&payload)?)?;
        }
        assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Advanced);
        let plan = p.store.task_plan(p.task.id)?.unwrap();
        let evidence = plan
            .evidence
            .iter()
            .find(|e| e.role == "verification")
            .unwrap();
        let actual = p.store.attempt(evidence.attempt_id)?;
        assert_eq!(actual.assignment.model, review.model);
        assert_eq!(actual.assignment.selection.unwrap().effort, review.effort);
        assert!(!actual.assignment.writes_workspace);
        if reviewer == Provider::Codex {
            let submitted = fs::read_to_string(p.root.path().join("codex/turn-params"))?;
            assert!(submitted.contains("commands") && submitted.contains("exit_code"));
        }
        response(
            &p,
            writer,
            &decision(&p, lead_supervision::complete()),
            None,
        )?;
        assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Advanced);
        assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Completed);
        assert_eq!(p.store.report(p.task.id)?.attempts.len(), 5);
        assert_eq!(p.store.commands(p.task.id)?.len(), 1);
        assert_eq!(fs::read_to_string(p.workspace.join("api.py"))?, GOOD);
    }
    Ok(())
}

#[test]
fn implementation_cannot_reassign_skip_or_override_team_roles() -> Result<()> {
    for mode in ["replan", "finish", "model", "effort", "speed", "unassigned"] {
        let mut p = Project::new()?;
        let models = setup(&mut p, &[Provider::Codex, Provider::Claude])?;
        let initial = request(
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
        let review = request(
            &models.catalog,
            Provider::Claude,
            "verification",
            flow::Purpose::Review,
        );
        start(
            &mut p,
            initial.clone(),
            &[implementation.clone(), review.clone()],
        )?;
        let mut host = Host::new();
        response(
            &p,
            Provider::Codex,
            &decision(
                &p,
                flow::Action::Model {
                    request: implementation,
                },
            ),
            None,
        )?;
        assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Advanced);
        let before = p.store.task_plan(p.task.id)?.unwrap();
        let mut invalid: serde_json::Value = serde_json::from_str(&decision(
            &p,
            flow::Action::Model {
                request: review.clone(),
            },
        ))?;
        // Resumed old conversations may still emit a full execution request.
        // Compatibility cannot turn a model-authored override into authority.
        if matches!(mode, "model" | "effort" | "speed") {
            invalid["action"]["request"] = serde_json::to_value(&review)?;
        }
        match mode {
            "replan" => {
                invalid["plan"] = serde_json::to_value(&before.plan)?;
            }
            "finish" => {
                invalid["action"] = json!({"kind":"complete","assessment":{"summary":"Done","evidence":"My own tests passed","limitations":[]}});
            }
            "model" => {
                invalid["action"]["request"]["model"] = serde_json::to_value(&initial.model)?;
            }
            "effort" => {
                invalid["action"]["request"]["effort"] = json!({"kind":"level","value":"low"});
            }
            "speed" => {
                invalid["action"]["request"]["speed"] = json!("fast");
            }
            _ => {
                let mut unused = initial;
                unused.role = "explore".into();
                invalid["action"]["request"] = serde_json::to_value(unused)?;
            }
        }
        response(&p, Provider::Codex, &invalid.to_string(), Some(GOOD))?;
        let status = models.advance(&mut p, &mut host)?;
        if mode == "finish" {
            assert_eq!(status, flow::Status::Advanced);
            assert_eq!(lead_supervision::next_role(&p), "orchestrator");
            assert!(p
                .store
                .workflow(p.task.id)?
                .unwrap()
                .decision_repair
                .is_none());
        } else {
            assert!(
                matches!(status, flow::Status::Paused(_)),
                "{mode}: {status:?}"
            );
        }
        let after = p.store.task_plan(p.task.id)?.unwrap();
        assert_eq!(before.plan, after.plan);
        assert_eq!(before.revision, after.revision);
        assert!(!after.evidence.iter().any(|e| e.role == "verification"));
        assert_ne!(p.store.task(p.task.id)?.state, TaskState::Completed);
        assert!(p.store.commands(p.task.id)?.is_empty());
    }
    Ok(())
}

fn independent_command(p: &mut Project, program: &str) -> Result<CommandRun> {
    let mut running = sitta_core::commands::RunningCommand::start(
        &mut p.store,
        p.task.id,
        CommandRequest {
            program: program.into(),
            args: vec![],
            directory: ".".into(),
        },
        &CommandPermission {
            allowed: true,
            policy_revision: "fixture".into(),
            reason: "fixed test executable".into(),
        },
    )?;
    while !running.poll(&mut p.store, std::time::Duration::from_millis(10))? {}
    let id = running.id();
    running.finish(
        &mut p.store,
        CommandStop {
            scope: sitta_core::StopScope::AllWriters,
            command_id: Some(id),
            external_writers_stopped: true,
            detail: "true/false creates no detached or remote work".into(),
        },
    )
}

#[test]
fn assigned_review_must_be_renewed_after_repairs_or_later_checks() -> Result<()> {
    for mode in ["files", "failed-check", "native-command"] {
        let mut p = Project::new()?;
        let models = setup(&mut p, &[Provider::Codex, Provider::Claude])?;
        let initial = request(
            &models.catalog,
            Provider::Codex,
            "orchestrator",
            flow::Purpose::Work,
        );
        let review = request(
            &models.catalog,
            Provider::Claude,
            "verification",
            flow::Purpose::Review,
        );
        start(&mut p, initial.clone(), std::slice::from_ref(&review))?;
        let mut host = Host::new();
        response(
            &p,
            Provider::Codex,
            &decision(
                &p,
                flow::Action::Model {
                    request: review.clone(),
                },
            ),
            Some(GOOD),
        )?;
        assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Advanced);
        let completion = flow::Action::Complete {
            assessment: Assessment {
                summary: "Reviewed fixture source".into(),
                evidence: "Inspected the saved API and requirement".into(),
                limitations: vec![],
            },
        };
        response(
            &p,
            Provider::Claude,
            &decision(&p, completion.clone()),
            None,
        )?;
        assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Advanced);
        let old_review = p
            .store
            .task_plan(p.task.id)?
            .unwrap()
            .evidence
            .into_iter()
            .find(|e| e.role == "verification")
            .unwrap()
            .attempt_id;
        if mode == "files" {
            fs::write(
                p.workspace.join("api.py"),
                format!("{GOOD}\n# later change\n"),
            )?;
            p.store
                .reconcile_workspace(p.task.id, Progress::default())?;
        } else if mode == "native-command" {
            p.store
                .replan_workflow(p.task.id, initial.clone(), "run another native command")?;
            fs::write(
                p.root.path().join("codex/workflow.json"),
                serde_json::to_vec(&json!({
                    "text":decision(&p, flow::Action::Ask { options: Vec::new(), question:"native command settled".into() }),
                    "native_commands":[["/usr/bin/false"]]
                }))?,
            )?;
            assert_eq!(
                models.advance(&mut p, &mut host)?,
                flow::Status::AwaitingInput("native command settled".into())
            );
        } else {
            assert_eq!(
                independent_command(&mut p, "/usr/bin/false")?.outcome,
                Some(Outcome::Failed)
            );
        }
        let checked = independent_command(&mut p, "/usr/bin/true")?;
        let verified = p.store.record_command_verification(
            p.task.id,
            &[checked.id],
            "independent fixture command",
        )?;
        p.reopen()?;
        assert!(
            p.store.complete_task(p.task.id, verified).is_err(),
            "{mode}"
        );
        p.store
            .replan_workflow(p.task.id, initial, "lead inspects the changed evidence")?;
        response(&p, Provider::Codex, &decision(&p, completion.clone()), None)?;
        let status = models.advance(&mut p, &mut host)?;
        assert!(
            matches!(status, flow::Status::Paused(ref reason) if reason.contains("review")),
            "{mode}: {status:?}"
        );
        assert_ne!(p.store.task(p.task.id)?.state, TaskState::Completed);
        p.store.replan_workflow(
            p.task.id,
            review,
            "review the current files and all later check results",
        )?;
        response(
            &p,
            Provider::Claude,
            &decision(&p, completion.clone()),
            None,
        )?;
        assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Advanced);
        let new_review = p
            .store
            .task_plan(p.task.id)?
            .unwrap()
            .evidence
            .into_iter()
            .find(|e| e.role == "verification")
            .unwrap()
            .attempt_id;
        assert_ne!(old_review, new_review);
        response(&p, Provider::Codex, &decision(&p, completion), None)?;
        assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Advanced);
        assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Completed);
    }
    Ok(())
}

#[test]
fn unresolved_team_settings_and_legacy_workflows_require_explicit_configuration_and_replanning(
) -> Result<()> {
    let mut p = Project::new()?;
    let models = setup(&mut p, &[Provider::Codex])?;
    let first = request(
        &models.catalog,
        Provider::Codex,
        "orchestrator",
        flow::Purpose::Work,
    );
    assert!(p.store.start_workflow(p.task.id, first.clone()).is_err());
    assert!(p.store.report(p.task.id)?.attempts.is_empty());
    start(&mut p, first.clone(), &[])?;
    let original_team = p.store.task(p.task.id)?.team.unwrap();
    let db = rusqlite::Connection::open(&p.db)?;
    p.materialize_legacy_teams()?;
    db.execute_batch("ALTER TABLE tasks DROP COLUMN observed_cleanup; ALTER TABLE tasks DROP COLUMN initial_delivery; DROP TABLE IF EXISTS task_model_changes; DROP TABLE IF EXISTS task_limits; DROP TABLE IF EXISTS team_roles; DROP TABLE IF EXISTS role_revisions; DROP TABLE IF EXISTS roles; UPDATE orchestrations SET data=json_remove(data,'$.contract'); DROP TABLE agent_tools; DROP TABLE task_plans; DROP TABLE task_trash; DROP TRIGGER task_sequence_insert; DROP TABLE task_sequence; DROP TABLE timeline_entries; DROP TABLE timeline_heads; DROP TABLE timeline_meta; DROP TABLE user_messages; DROP TABLE publications; DROP TABLE IF EXISTS workspace_files; DROP TABLE IF EXISTS workspace_texts; DROP TABLE IF EXISTS workspace_baselines; PRAGMA user_version=11;")?;
    let before: String = db.query_row(
        "SELECT data FROM orchestrations WHERE task_id=?1",
        [p.task.id],
        |r| r.get(0),
    )?;
    p.reopen()?;
    assert_eq!(p.store.task(p.task.id)?.team, Some(original_team));
    assert_eq!(p.store.workflow(p.task.id)?.unwrap().contract, 0);
    assert!(models.advance(&mut p, &mut Host::new()).is_err());
    assert_eq!(
        db.query_row(
            "SELECT data FROM orchestrations WHERE task_id=?1",
            [p.task.id],
            |r| r.get::<_, String>(0)
        )?,
        before
    );
    assert!(p.store.report(p.task.id)?.attempts.is_empty());
    p.store
        .replan_workflow(p.task.id, first, "explicitly adopt role responsibilities")?;
    let pinned = p.store.execution_snapshot(original_team)?;
    let from_team =
        flow::ModelRequest::configured(&pinned, "orchestrator", None, "inspect", "saved settings")?;
    assert_eq!(
        from_team.model,
        p.store.workflow(p.task.id)?.unwrap().source.model
    );
    assert_eq!(
        from_team.effort,
        p.store.workflow(p.task.id)?.unwrap().source.effort
    );
    response(
        &p,
        Provider::Codex,
        &decision(
            &p,
            flow::Action::Ask {
                options: Vec::new(),
                question: "Which endpoint?".into(),
            },
        ),
        None,
    )?;
    assert_eq!(
        models.advance(&mut p, &mut Host::new())?,
        flow::Status::AwaitingInput("Which endpoint?".into())
    );
    assert_eq!(p.store.workflow(p.task.id)?.unwrap().contract, 3);
    Ok(())
}

#[test]
fn native_continuations_keep_one_connection_and_resume_after_host_checks() -> Result<()> {
    let mut p = Project::new()?;
    let models = setup(&mut p, &[Provider::Codex])?;
    let first = request(
        &models.catalog,
        Provider::Codex,
        "orchestrator",
        flow::Purpose::Work,
    );
    start(&mut p, first.clone(), &[])?;
    let first_decision = decision(
        &p,
        flow::Action::Model {
            request: first.clone(),
        },
    );
    let mut second: flow::DecisionData<flow::RoleRequest> = serde_json::from_str(&decision(
        &p,
        flow::Action::Check {
            commands: vec![check()],
            on_failure: first.clone(),
            on_success: Some(Box::new(first.clone())),
        },
    ))?;
    second.plan = None;
    p.mode(Provider::Codex, "workflow")?;
    let root = p.root.path().join("codex");
    let command = std::iter::once(check().program.to_string_lossy().into_owned())
        .chain(check().args)
        .collect::<Vec<_>>();
    fs::write(
        root.join("workflow.json"),
        serde_json::to_vec(&json!([
            {"text":first_decision,"progress":true,"write":{"path":"api.py","content":BAD},"native_commands":[command]},
            {"text":serde_json::to_string(&second)?,"write":{"path":"api.py","content":GOOD},"native_commands":[command]}
        ]))?,
    )?;
    let mut host = Host::new();
    assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Advanced);
    let decisions: Vec<_> = host
        .activity
        .iter()
        .filter(|e| e.starts_with("decision:"))
        .collect();
    assert_eq!(decisions.len(), 2);
    assert!(decisions[0].ends_with(":true"));
    assert!(decisions[1].ends_with(":false"));
    let turns = fs::read_to_string(root.join("native-turns"))?
        .lines()
        .map(serde_json::from_str::<serde_json::Value>)
        .collect::<std::result::Result<Vec<_>, _>>()?;
    assert_eq!(turns.len(), 2);
    assert_eq!(turns[0]["thread"], turns[1]["thread"]);
    assert_eq!(turns[0]["pid"], turns[1]["pid"]);
    assert!(turns[1]["params"]["input"][0]["text"]
        .as_str()
        .unwrap()
        .contains("same conversation"));
    let report = p.store.report(p.task.id)?;
    assert_eq!(report.attempts.len(), 1);
    assert_eq!(report.tokens[0].tokens.input_tokens, Some(200));
    let tools = p.store.agent_tools(p.task.id, 0, 100)?;
    assert_eq!(tools.len(), 4);
    assert_eq!(tools[1].status, AgentToolStatus::Failed);
    assert_eq!(tools[3].status, AgentToolStatus::Completed);
    assert!(matches!(
        tools[3].tool,
        AgentTool::Command {
            exit_code: Some(0),
            ..
        }
    ));
    let plan = p.store.task_plan(p.task.id)?.unwrap();
    assert_eq!(plan.revision, 1);
    assert_eq!(plan.evidence.len(), 1);
    assert_eq!(plan.evidence[0].last_tool, Some(tools[3].id));
    let state =
        sitta_core::codex::CodexAttempt::saved(&p.store, report.attempts[0].attempt.id)?.unwrap();
    assert_eq!(state.turns_started, 2);
    assert_eq!(report.attempts[0].submitted_turns, Some(2));
    assert!(state.native_tools);
    assert!(report.attempts[0]
        .attempt
        .stop
        .as_ref()
        .unwrap()
        .confirmed());

    // A host command temporarily needs the workspace; the next role call resumes
    // the same conversation while creating a new, separately attributed attempt.
    assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Advanced);
    let check_start = host
        .activity
        .iter()
        .position(|e| e.starts_with("check-start:"))
        .unwrap();
    let check_finish = host
        .activity
        .iter()
        .position(|e| e.starts_with("check-finish:"))
        .unwrap();
    assert!(check_start < check_finish);
    p.reopen()?;
    response(
        &p,
        Provider::Codex,
        &decision(
            &p,
            flow::Action::Complete {
                assessment: Assessment {
                    summary: "Greeting repaired".into(),
                    evidence: "Native and host checks passed".into(),
                    limitations: vec![],
                },
            },
        ),
        None,
    )?;
    assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Advanced);
    assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Completed);
    let starts = fs::read_to_string(root.join("thread-requests"))?
        .lines()
        .map(serde_json::from_str::<serde_json::Value>)
        .collect::<std::result::Result<Vec<_>, _>>()?;
    assert_eq!(starts.len(), 2);
    assert_eq!(starts[1]["method"], "thread/resume");
    assert_eq!(starts[0]["thread"], starts[1]["thread"]);
    assert_eq!(starts[0]["ephemeral"], false);
    for start in &starts {
        assert_eq!(start["threadSource"], "chatgpt_hidden");
    }
    let report = p.store.report(p.task.id)?;
    assert_eq!(report.attempts.len(), 2);
    assert_eq!(report.tokens[0].tokens.input_tokens, Some(300));
    assert!(!report.tokens[0].tokens.incomplete);
    assert_eq!(report.attempts[1].usage[0].input_tokens, Some(100));
    assert_eq!(fs::read_to_string(p.workspace.join("api.py"))?, GOOD);
    let page = p.store.timeline(p.task.id, None, 200)?;
    assert!(page
        .entries
        .iter()
        .any(|e| e.kind == timeline::TimelineKind::Result));
    assert!(page
        .entries
        .iter()
        .any(|e| e.kind == timeline::TimelineKind::Tool));
    assert!(!page.capture_unfinished);
    // Optional export of this real protocol-fixture run for manual viewer QA.
    if let Some(path) = std::env::var_os("SITTA_TIMELINE_TEST_OUTPUT") {
        let db = rusqlite::Connection::open(&p.db)?;
        db.execute("VACUUM INTO ?1", [path.to_string_lossy().as_ref()])?;
    }
    Ok(())
}

/// Provider turns started in the first attempt, read from each fixture's log.
fn provider_turns(p: &Project, which: Provider) -> Result<usize> {
    Ok(match which {
        Provider::Gemini => {
            let attempt = p.store.report(p.task.id)?.attempts[0].attempt.id;
            usize::try_from(
                gemini::GeminiAttempt::saved(&p.store, attempt)?
                    .unwrap()
                    .turns_started,
            )?
        }
        _ => fs::read_to_string(p.root.path().join(which.name()).join(
            if which == Provider::Codex {
                "native-turns"
            } else {
                "session-turns"
            },
        ))?
        .lines()
        .count(),
    })
}

/// Two-turn fixture plans: a continuation decision, then `last`. Only the
/// first turn runs `/usr/bin/true` unless `second_command` is set.
fn continuation_plan(
    p: &Project,
    which: Provider,
    first: flow::ModelRequest,
    last: Option<&flow::Decision>,
    second_command: bool,
) -> Result<()> {
    let root = p.root.path().join(which.name());
    let continuing = decision(p, flow::Action::Model { request: first });
    let mut rows = vec![
        json!({"text":continuing,"summary":continuing,"native_commands":[["/usr/bin/true"]],"native_command":"/usr/bin/true","command":"/usr/bin/true"}),
    ];
    if let Some(last) = last {
        let text = serde_json::to_string(last)?;
        let mut row = json!({"text":text,"summary":text,"command":""});
        if second_command {
            row["native_commands"] = json!([["/usr/bin/true"]]);
            row["native_command"] = json!("/usr/bin/true");
            row["command"] = json!("/usr/bin/true");
        }
        rows.push(row);
    }
    let file = if which == Provider::Gemini {
        "workflow-native.json"
    } else {
        "workflow.json"
    };
    fs::write(root.join(file), serde_json::to_vec(&rows)?)?;
    Ok(())
}

#[test]
fn native_continuation_preserves_owned_cleanup_at_the_handoff() -> Result<()> {
    struct BoundaryHost {
        cancel_between_turns: bool,
        confirmed: bool,
        continuing: bool,
        receipts: Vec<usize>,
    }
    impl flow::Host for BoundaryHost {
        fn codex_approval(
            &mut self,
            request: &codex::CodexApproval,
        ) -> Result<Option<codex::ApprovalDecision>> {
            Host::new().codex_approval(request)
        }

        fn activity(&mut self, activity: flow::Activity<'_>) {
            if matches!(
                activity,
                flow::Activity::Decision {
                    continuing: true,
                    ..
                }
            ) {
                self.continuing = true;
            }
        }
        fn command_permission(&mut self, _: &CommandRequest) -> Result<Option<CommandPermission>> {
            unreachable!()
        }
        fn command_stop(&mut self, _: &CommandRun) -> Result<CommandStop> {
            unreachable!()
        }
        fn cancelled(&mut self, _: flow::Active) -> Result<bool> {
            Ok(self.cancel_between_turns && self.continuing)
        }
        fn claude_approval(
            &mut self,
            request: &claude::ClaudeApproval,
        ) -> Result<Option<codex::ApprovalDecision>> {
            ensure!(
                request.params["tool_name"] == "Bash"
                    && request.params["input"]["command"] == "/usr/bin/true",
                "unexpected fixture command"
            );
            Ok(Some(codex::ApprovalDecision::Approve))
        }
        fn gemini_approval(
            &mut self,
            _: &gemini::GeminiApproval,
        ) -> Result<Option<codex::ApprovalDecision>> {
            Ok(Some(codex::ApprovalDecision::Approve))
        }
        fn agent_stop(
            &mut self,
            attempt: &Attempt,
            turn: &str,
            tools: &[AgentToolRun],
        ) -> Result<Option<AgentStop>> {
            self.receipts.push(
                tools
                    .iter()
                    .filter(|r| matches!(r.tool, AgentTool::Command { .. }))
                    .count(),
            );
            Ok(Some(AgentStop {
                scope: sitta_core::StopScope::AllWriters,
                attempt_id: attempt.id,
                turn_id: turn.into(),
                external_writers_stopped: self.confirmed,
                detail: "fixture process receipt".into(),
            }))
        }
    }
    for which in PROVIDERS {
        // The last case runs a command only in the first turn: a quiet final
        // turn must not confirm the earlier command by itself.
        for (cancel, confirmed, second_command) in [
            (true, true, true),
            (false, true, true),
            (false, false, true),
            (false, true, false),
        ] {
            let mut p = Project::new()?;
            p.use_legacy_cleanup()?;
            let models = setup(&mut p, &[which])?;
            let first = request(&models.catalog, which, "orchestrator", flow::Purpose::Work);
            start(&mut p, first.clone(), &[])?;
            p.mode(which, "workflow")?;
            let mut ask: flow::Decision = serde_json::from_str(&decision(
                &p,
                flow::Action::Ask {
                    options: Vec::new(),
                    question: "Next?".into(),
                },
            ))?;
            ask.plan = None;
            continuation_plan(&p, which, first, Some(&ask), second_command)?;
            let mut host = BoundaryHost {
                cancel_between_turns: cancel,
                confirmed,
                continuing: false,
                receipts: Vec::new(),
            };
            let status = models.advance(&mut p, &mut host)?;
            let turns = provider_turns(&p, which)?;
            assert_eq!(turns, if cancel { 1 } else { 2 });
            assert!(host.receipts.is_empty());
            if cancel {
                assert_eq!(status, flow::Status::Interrupted);
            } else {
                assert_eq!(status, flow::Status::AwaitingInput("Next?".into()));
            }
            let proof = p.store.report(p.task.id)?.attempts[0]
                .attempt
                .stop
                .clone()
                .unwrap();
            assert!(proof.confirmed());
            assert_eq!(proof.scope, sitta_core::StopScope::OwnedProcesses);
            assert!(!proof.external_writers_stopped);
            assert_eq!(p.store.report(p.task.id)?.attempts.len(), 1);
        }
    }
    Ok(())
}

#[test]
fn message_between_native_turns_settles_owned_execution_before_closing() -> Result<()> {
    struct MessageHost {
        db: std::path::PathBuf,
        task: i64,
        receipts: Vec<usize>,
        delete_pending: bool,
    }
    impl flow::Host for MessageHost {
        fn codex_approval(
            &mut self,
            request: &codex::CodexApproval,
        ) -> Result<Option<codex::ApprovalDecision>> {
            Host::new().codex_approval(request)
        }

        fn activity(&mut self, activity: flow::Activity<'_>) {
            if matches!(
                activity,
                flow::Activity::Decision {
                    continuing: true,
                    ..
                }
            ) {
                Store::open(&self.db)
                    .and_then(|mut s| s.send_message(self.task, "between-turns", "Stop and ask me"))
                    .unwrap();
            }
            if self.delete_pending && matches!(activity, flow::Activity::Stopped { .. }) {
                let mut store = Store::open(&self.db).unwrap();
                let message = store.user_messages(self.task, 0, 10).unwrap()[0].id;
                store
                    .change_pending_message(self.task, message, "Stop and ask me", None)
                    .unwrap();
                self.delete_pending = false;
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
        fn claude_approval(
            &mut self,
            _: &claude::ClaudeApproval,
        ) -> Result<Option<codex::ApprovalDecision>> {
            Ok(Some(codex::ApprovalDecision::Approve))
        }
        fn gemini_approval(
            &mut self,
            _: &gemini::GeminiApproval,
        ) -> Result<Option<codex::ApprovalDecision>> {
            Ok(Some(codex::ApprovalDecision::Approve))
        }
        fn agent_stop(
            &mut self,
            attempt: &Attempt,
            turn: &str,
            tools: &[AgentToolRun],
        ) -> Result<Option<AgentStop>> {
            self.receipts.push(
                tools
                    .iter()
                    .filter(|r| matches!(r.tool, AgentTool::Command { .. }))
                    .count(),
            );
            Ok(Some(AgentStop {
                scope: sitta_core::StopScope::AllWriters,
                attempt_id: attempt.id,
                turn_id: turn.into(),
                external_writers_stopped: true,
                detail: "fixture process receipt".into(),
            }))
        }
    }
    for (which, delete) in PROVIDERS
        .map(|provider| (provider, false))
        .into_iter()
        .chain([(Provider::Codex, true)])
    {
        let mut p = Project::new()?;
        p.use_legacy_cleanup()?;
        let models = setup(&mut p, &[which])?;
        let first = request(&models.catalog, which, "orchestrator", flow::Purpose::Work);
        start(&mut p, first.clone(), &[])?;
        p.mode(which, "workflow")?;
        continuation_plan(&p, which, first, None, false)?;
        let mut host = MessageHost {
            db: p.db.clone(),
            task: p.task.id,
            receipts: Vec::new(),
            delete_pending: delete,
        };
        assert_eq!(
            models.advance(&mut p, &mut host)?,
            flow::Status::Advanced,
            "{which:?}"
        );
        assert!(host.receipts.is_empty(), "{which:?}");
        assert_eq!(provider_turns(&p, which)?, 1, "{which:?}");
        let attempt = &p.store.report(p.task.id)?.attempts[0].attempt;
        assert!(attempt.stop.as_ref().unwrap().confirmed(), "{which:?}");
        assert_eq!(
            p.store.workflow(p.task.id)?.unwrap().user_message.is_some(),
            !delete
        );
        if delete {
            response(
                &p,
                which,
                &decision(
                    &p,
                    flow::Action::Ask {
                        options: Vec::new(),
                        question: "Original request continued".into(),
                    },
                ),
                None,
            )?;
            assert_eq!(
                models.advance(&mut p, &mut host)?,
                flow::Status::AwaitingInput("Original request continued".into())
            );
            let next = fs::read_to_string(p.root.path().join("codex/turn-params"))?;
            assert!(!next.contains("Stop and ask me"));
            assert!(next.contains("queued follow-up was withdrawn"));
            assert!(next.contains(&p.store.task(p.task.id)?.request));
            assert!(next.contains("/usr/bin/true"));
        }
    }
    Ok(())
}

#[test]
fn native_continuation_plan_rolls_back_when_workflow_save_fails() -> Result<()> {
    let mut p = Project::new()?;
    let models = setup(&mut p, &[Provider::Codex])?;
    let first = request(
        &models.catalog,
        Provider::Codex,
        "orchestrator",
        flow::Purpose::Work,
    );
    start(&mut p, first.clone(), &[])?;
    let mut next = first;
    next.instructions = "continuation rollback marker".into();
    response(
        &p,
        Provider::Codex,
        &decision(&p, flow::Action::Model { request: next }),
        None,
    )?;
    let db = rusqlite::Connection::open(&p.db)?;
    db.execute_batch("CREATE TRIGGER reject_continuation BEFORE UPDATE ON orchestrations WHEN json_extract(NEW.data,'$.source.instructions')='continuation rollback marker' BEGIN SELECT RAISE(FAIL,'injected continuation failure'); END;")?;
    let mut host = Host::new();
    assert!(matches!(
        models.advance(&mut p, &mut host)?,
        flow::Status::Paused(_)
    ));
    assert!(!host.activity.iter().any(|e| e.starts_with("decision:")));
    assert!(!p
        .store
        .timeline(p.task.id, None, 200)?
        .entries
        .iter()
        .any(|e| matches!(
            e.kind,
            timeline::TimelineKind::Handoff | timeline::TimelineKind::Answer
        )));
    p.reopen()?;
    assert!(p.store.task_plan(p.task.id)?.is_none());
    assert_ne!(
        p.store.workflow(p.task.id)?.unwrap().source.instructions,
        "continuation rollback marker"
    );
    assert_eq!(
        fs::read_to_string(p.root.path().join("codex/native-turns"))?
            .lines()
            .count(),
        1
    );
    assert!(p.store.report(p.task.id)?.attempts[0]
        .attempt
        .stop
        .as_ref()
        .unwrap()
        .confirmed());
    Ok(())
}

#[test]
fn provider_activity_reaches_host_before_committed_decisions() -> Result<()> {
    for which in PROVIDERS {
        let mut p = Project::new()?;
        let models = setup(&mut p, &[which])?;
        let first = request(&models.catalog, which, "orchestrator", flow::Purpose::Work);
        start(&mut p, first, &[])?;
        let answer = decision(
            &p,
            flow::Action::Ask {
                options: Vec::new(),
                question: "fixture question".into(),
            },
        );
        response(&p, which, &answer, None)?;
        if matches!(which, Provider::Codex) {
            fs::write(
                p.root.path().join("codex/workflow.json"),
                serde_json::to_vec(&json!({
                    "text": answer, "progress": true,
                    "native_commands": [["/usr/bin/printf", "native-progress"]]
                }))?,
            )?;
        }
        if matches!(which, Provider::Claude) {
            fs::write(
                p.root.path().join("claude/workflow.json"),
                serde_json::to_vec(&json!({"text": answer, "progress": true}))?,
            )?;
        }
        let mut host = Host::new();
        assert_eq!(
            models.advance(&mut p, &mut host)?,
            flow::Status::AwaitingInput("fixture question".into())
        );
        let id = p.store.report(p.task.id)?.attempts[0].attempt.id;
        let position = |prefix: &str| {
            host.activity
                .iter()
                .position(|e| e.starts_with(prefix))
                .unwrap()
        };
        assert!(position("preparing:") < position("assigned:"));
        assert!(position("assigned:") < position("provider:"));
        assert!(position("provider:") < position("settling:"));
        assert!(position("settling:") < position("stopped:"));
        assert!(position("stopped:") < position("decision:"));
        assert!(position("decision:") < position("status:"));
        assert!(!host
            .activity
            .iter()
            .any(|e| e.contains("must not reach host")));
        assert!(host.activity.contains(&format!("stopped:{id}:true")));
        assert!(host.activity.contains(&format!("decision:{id}:false")));
        let page = p.store.timeline(p.task.id, None, 200)?;
        assert!(page
            .entries
            .iter()
            .any(|e| e.kind == timeline::TimelineKind::Waiting && e.text == "fixture question"));
        assert!(!page
            .entries
            .iter()
            .any(|e| e.text.contains("\"progress\"") || e.text.contains("must not reach host")));
        assert!(!page.capture_unfinished);
        assert!(page
            .entries
            .iter()
            .any(|e| e.kind == timeline::TimelineKind::Answer
                && e.text == "사용자에게 전달할 응답입니다."));
        if matches!(which, Provider::Claude) {
            let thinking = page
                .entries
                .iter()
                .find(|e| e.kind == timeline::TimelineKind::Thinking && !e.text.is_empty())
                .unwrap();
            assert!(thinking.text.contains("요청한 변경"));
            assert!(
                thinking.seq
                    < page
                        .entries
                        .iter()
                        .find(|e| e.kind == timeline::TimelineKind::Answer)
                        .unwrap()
                        .seq
            );
            assert!(page.entries.iter().any(|e| e
                .stream
                .as_ref()
                .is_some_and(|s| s.status == content::ContentStatus::Complete)));
        }
        if matches!(which, Provider::Codex) {
            assert!(page
                .entries
                .iter()
                .any(|e| e.kind == timeline::TimelineKind::Thinking
                    && e.text.contains("fixture public summary")));
            assert!(page
                .entries
                .iter()
                .any(|e| e.kind == timeline::TimelineKind::Output && e.text == "native-progress"));
            assert!(page
                .entries
                .iter()
                .any(|e| e.kind == timeline::TimelineKind::Output
                    && e.stream
                        .as_ref()
                        .is_some_and(|s| s.operation == content::ContentOperation::Start)));
        }

        assert!(host
            .activity
            .contains(&format!("provider:{id}:{}", which.name())));
        if matches!(which, Provider::Codex) {
            assert!(host
                .activity
                .contains(&format!("provider:{id}:summary:fixture public summary")));
            assert!(host
                .activity
                .contains(&format!("provider:{id}:output:native-progress")));
        }
    }
    Ok(())
}

#[test]
fn independent_native_reviewers_preserve_evidence_but_failed_checks_invalidate_it() -> Result<()> {
    for (provider, succeeds) in [
        (Provider::Codex, true),
        (Provider::Codex, false),
        (Provider::Claude, true),
    ] {
        let mut p = Project::new()?;
        fs::write(p.workspace.join("api.py"), GOOD)?;
        let models = setup(&mut p, &[provider])?;
        let team = p.store.default_team()?;
        let mut config = team.config;
        config.roles.push(ExecutionRole {
            requires_computer_use: false,
            conversation: None,

            symbol: RoleSymbol::Sparkles,

            effort_requires_selection: false,
            definition: None,

            id: "security".into(),
            name: "Security".into(),
            kind: None,
            required: true,
            instructions: "Inspect security independently".into(),
            execution: ExecutionOverrides::default(),
            functions: vec![],
        });
        p.store.update_team(team.reference, config)?;
        let first = request(
            &models.catalog,
            provider,
            "orchestrator",
            flow::Purpose::Work,
        );
        let review = request(
            &models.catalog,
            provider,
            "verification",
            flow::Purpose::Review,
        );
        let security = request(&models.catalog, provider, "security", flow::Purpose::Review);
        start(&mut p, first, &[review.clone(), security.clone()])?;
        let mut host = Host::new();
        host.allow_children = true;
        response(
            &p,
            provider,
            &decision(&p, flow::Action::Model { request: review }),
            None,
        )?;
        assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Advanced);
        let complete = flow::Action::Complete {
            assessment: Assessment {
                summary: "Both reviews passed".into(),
                evidence: "Both reviewers inspected api.py".into(),
                limitations: vec![],
            },
        };
        let root = p.root.path().join(if provider == Provider::Claude {
            "claude"
        } else {
            "codex"
        });
        fs::write(
            root.join("workflow.json"),
            serde_json::to_vec(&json!({
                "text": decision(&p, flow::Action::Model { request: security.clone() }),
                "native_commands": [["/bin/cat", "api.py"]]
            }))?,
        )?;
        assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Advanced);
        response(
            &p,
            provider,
            &decision(&p, flow::Action::Model { request: security }),
            None,
        )?;
        assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Advanced);
        let before = p
            .store
            .handoff(p.task.id)?
            .checkpoint
            .unwrap()
            .workspace_revision;
        fs::write(
            root.join("workflow.json"),
            serde_json::to_vec(&json!({
                "text": decision(&p, complete.clone()), "native_child": provider == Provider::Claude, "native_commands": if succeeds { vec![vec!["/bin/cat", "api.py"]] } else { vec![vec!["/usr/bin/false"]] }
            }))?,
        )?;
        let status = models.advance(&mut p, &mut host)?;
        assert_eq!(
            p.store
                .handoff(p.task.id)?
                .checkpoint
                .unwrap()
                .workspace_revision,
            before
        );
        assert_eq!(status, flow::Status::Advanced);
        response(&p, provider, &decision(&p, complete), None)?;
        let status = models.advance(&mut p, &mut host)?;
        if succeeds {
            assert_eq!(
                status,
                flow::Status::Advanced,
                "read-only reviews of unchanged files should coexist"
            );
            p.reopen()?;
            assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Completed);
        } else {
            assert!(
                matches!(status, flow::Status::Paused(ref reason) if reason.contains("later native agent tools require renewed review")),
                "{status:?}"
            );
        }
    }
    Ok(())
}

#[path = "interactive/mod.rs"]
mod interactive;

#[test]
fn accepted_native_approval_processes_queued_policy_events_before_submission() -> Result<()> {
    struct ApprovalHost {
        root: std::path::PathBuf,
        calls: usize,
        delay: bool,
    }
    impl flow::Host for ApprovalHost {
        fn command_permission(&mut self, _: &CommandRequest) -> Result<Option<CommandPermission>> {
            unreachable!()
        }
        fn command_stop(&mut self, _: &CommandRun) -> Result<CommandStop> {
            unreachable!()
        }
        fn cancelled(&mut self, _: flow::Active) -> Result<bool> {
            Ok(false)
        }
        fn codex_approval(
            &mut self,
            _: &codex::CodexApproval,
        ) -> Result<Option<codex::ApprovalDecision>> {
            self.calls += 1;
            if self.delay && self.calls == 1 {
                return Ok(None);
            }
            fs::write(self.root.join("release-approval-event"), "release")?;
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while !self.root.join("approval-event-sent").exists() {
                ensure!(
                    std::time::Instant::now() < deadline,
                    "fixture did not emit quota event"
                );
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            Ok(Some(codex::ApprovalDecision::Approve))
        }
    }
    for delay in [false, true] {
        for (event, ignored_prefix) in [("quota", false), ("quota", true), ("partial_quota", false)]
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
            response(
                &p,
                Provider::Codex,
                &decision(
                    &p,
                    flow::Action::Ask {
                        options: Vec::new(),
                        question: "Next?".into(),
                    },
                ),
                None,
            )?;
            let root = p.root.path().join("codex");
            let path = root.join("workflow.json");
            let mut plan: serde_json::Value = serde_json::from_slice(&fs::read(&path)?)?;
            plan["native_commands"] = json!([["/usr/bin/touch", "over-quota-command"]]);
            plan["approval"] = json!({"method":"item/commandExecution/requestApproval"});
            plan["during_approval"] = json!(event);
            plan["ignored_before_approval_event"] = json!(ignored_prefix);
            fs::write(path, serde_json::to_vec(&plan)?)?;
            let mut host = ApprovalHost {
                root,
                calls: 0,
                delay,
            };
            let _ = models.advance(&mut p, &mut host)?;
            assert_eq!(host.calls, if delay { 2 } else { 1 });
            assert!(!p.workspace.join("over-quota-command").exists());
            let report = p.store.report(p.task.id)?;
            assert_eq!(
                report.attempts[0].attempt.stop_requested,
                Some(Outcome::Fallback)
            );
            assert!(
                report.attempts[0]
                    .attempt
                    .stop
                    .as_ref()
                    .unwrap()
                    .owned_processes_stopped
            );
        }
    }
    Ok(())
}

#[test]
fn approval_metadata_tail_preserves_the_host_decision_and_delivers_progress() -> Result<()> {
    struct ApprovalHost {
        root: std::path::PathBuf,
        calls: usize,
        saw_plan: bool,
    }
    impl flow::Host for ApprovalHost {
        fn command_permission(&mut self, _: &CommandRequest) -> Result<Option<CommandPermission>> {
            unreachable!()
        }
        fn command_stop(&mut self, _: &CommandRun) -> Result<CommandStop> {
            unreachable!()
        }
        fn codex_approval(
            &mut self,
            _: &codex::CodexApproval,
        ) -> Result<Option<codex::ApprovalDecision>> {
            self.calls += 1;
            // Expire the configured one-second evidence while the host is deciding.
            std::thread::sleep(std::time::Duration::from_millis(1100));
            fs::write(self.root.join("mode"), "approval-refresh-tail-partial")?;
            Ok(Some(codex::ApprovalDecision::Approve))
        }
        fn cancelled(&mut self, _: flow::Active) -> Result<bool> {
            if self.root.join("approval-tail-ready").exists() {
                fs::write(self.root.join("approval-tail-release"), "release")?;
            }
            Ok(false)
        }
        fn activity(&mut self, event: flow::Activity<'_>) {
            if let flow::Activity::Provider {
                event: flow::ProviderEvent::Codex(codex::CodexEvent::Plan(plan)),
                ..
            } = event
            {
                self.saw_plan |= plan.iter().any(|(step, _)| step == "observe metadata tail");
            }
        }
        fn agent_stop(
            &mut self,
            attempt: &Attempt,
            turn_id: &str,
            _: &[AgentToolRun],
        ) -> Result<Option<AgentStop>> {
            Ok(Some(AgentStop {
                scope: sitta_core::StopScope::AllWriters,
                attempt_id: attempt.id,
                turn_id: turn_id.into(),
                external_writers_stopped: true,
                detail: "the fixed touch command creates no detached or remote writers".into(),
            }))
        }
    }
    let mut p = Project::new()?;
    let mut models = setup(&mut p, &[Provider::Codex])?;
    for rule in &mut models.policy.models {
        for limit in &mut rule.limits {
            limit.max_age_ms = 1000;
        }
    }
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
            flow::Action::Ask {
                options: Vec::new(),
                question: "Next?".into(),
            },
        ),
        None,
    )?;
    let root = p.root.path().join("codex");
    let path = root.join("workflow.json");
    let mut plan: serde_json::Value = serde_json::from_slice(&fs::read(&path)?)?;
    plan["native_commands"] = json!([["/usr/bin/touch", "approved.txt"]]);
    plan["approval"] = json!({"method":"item/commandExecution/requestApproval"});
    fs::write(path, serde_json::to_vec(&plan)?)?;
    let mut host = ApprovalHost {
        root,
        calls: 0,
        saw_plan: false,
    };
    models.advance(&mut p, &mut host)?;
    assert_eq!(host.calls, 1);
    assert!(host.saw_plan);
    assert!(p.workspace.join("approved.txt").exists());
    Ok(())
}

#[test]
fn codex_followup_finishes_the_running_command_and_blocks_the_next_command() -> Result<()> {
    const ORIGINAL: &str = "Do not run the next command. Inspect the completed command instead.";
    const EDITED: &str = "Explain the completed command and its artifacts before making changes.";
    #[derive(Clone, Copy, PartialEq)]
    enum MessageChange {
        Keep,
        Edit,
        Delete,
        DeleteWhileRunning,
        DeleteBackgroundOnly,
    }
    struct FollowupHost {
        base: Host,
        db: std::path::PathBuf,
        workspace: std::path::PathBuf,
        task: i64,
        queued: bool,
        approvals: usize,
        parallel: bool,
        finish_after_turn: bool,
        boundary_polls: usize,
        change: MessageChange,
        changed: bool,
        changed_boundary_polls: usize,
    }
    impl FollowupHost {
        fn change_message(&mut self) -> Result<()> {
            if self.changed || self.change == MessageChange::Keep {
                return Ok(());
            }
            let mut store = Store::open(&self.db)?;
            let message = store.user_messages(self.task, 0, 10)?[0].id;
            store.change_pending_message(
                self.task,
                message,
                ORIGINAL,
                (self.change == MessageChange::Edit).then_some(EDITED),
            )?;
            self.changed = true;
            Ok(())
        }
    }
    impl flow::Host for FollowupHost {
        fn activity(&mut self, event: flow::Activity<'_>) {
            let interrupted = matches!(
                event,
                flow::Activity::Provider {
                    event: flow::ProviderEvent::Codex(codex::CodexEvent::Turn {
                        status: codex::TurnStatus::Interrupted,
                        ..
                    }),
                    ..
                }
            );
            let declined = matches!(
                event,
                flow::Activity::Provider {
                    event: flow::ProviderEvent::Codex(codex::CodexEvent::Tool(run)),
                    ..
                } if run.status == AgentToolStatus::Declined
            );
            if interrupted || (declined && self.change == MessageChange::DeleteWhileRunning) {
                // This message is still editable after the old turn has been
                // interrupted, because no subsequent turn received it yet.
                self.change_message().unwrap();
            }
        }
        fn codex_approval(
            &mut self,
            _: &codex::CodexApproval,
        ) -> Result<Option<codex::ApprovalDecision>> {
            self.approvals += 1;
            Ok(Some(codex::ApprovalDecision::Approve))
        }
        fn cancelled(&mut self, _: flow::Active) -> Result<bool> {
            if !self.queued && self.workspace.join("current-started").exists() {
                Store::open(&self.db)?.send_message(self.task, "while-command-runs", ORIGINAL)?;
                self.queued = true;
                fs::write(self.workspace.join("finish-current"), "release")?;
            }
            if self.parallel
                && (self.workspace.join("next-approval-ready").exists()
                    || self.change == MessageChange::DeleteBackgroundOnly)
            {
                self.boundary_polls += 1;
                if self.workspace.join("background-observed").exists() {
                    self.change_message()?;
                    if self.changed {
                        self.changed_boundary_polls += 1;
                    }
                }
                if self.boundary_polls >= 2
                    && (!self.finish_after_turn
                        || self.workspace.join("background-observed").exists())
                    && (!self.changed || self.changed_boundary_polls >= 2)
                {
                    fs::write(self.workspace.join("let-current-finish"), "release")?;
                }
            }
            if self
                .workspace
                .join("background-empty-before-result")
                .exists()
            {
                fs::write(self.workspace.join("publish-background-result"), "release")?;
            }
            Ok(false)
        }
        fn command_permission(&mut self, _: &CommandRequest) -> Result<Option<CommandPermission>> {
            unreachable!("this case uses native commands")
        }
        fn command_stop(&mut self, _: &CommandRun) -> Result<CommandStop> {
            unreachable!("this case uses native commands")
        }
        fn agent_stop(
            &mut self,
            attempt: &Attempt,
            turn: &str,
            tools: &[AgentToolRun],
        ) -> Result<Option<AgentStop>> {
            self.base.agent_stop(attempt, turn, tools)
        }
    }
    for (parallel, finish_after_turn, delay_background_result, change) in [
        (false, false, false, MessageChange::Keep),
        (true, false, false, MessageChange::Keep),
        (true, true, false, MessageChange::Keep),
        (true, true, true, MessageChange::Keep),
        (false, false, false, MessageChange::Delete),
        (true, true, true, MessageChange::Edit),
        (true, true, true, MessageChange::Delete),
        (true, true, true, MessageChange::DeleteWhileRunning),
        (true, true, true, MessageChange::DeleteBackgroundOnly),
    ] {
        let mut p = Project::new()?;
        let models = setup(&mut p, &[Provider::Codex])?;
        p.mode(Provider::Codex, "workflow")?;
        let first = request(
            &models.catalog,
            Provider::Codex,
            "orchestrator",
            flow::Purpose::Work,
        );
        start(&mut p, first, &[])?;
        let mut command = "from pathlib import Path\nimport time\nPath('current-started').touch()\ndeadline=time.monotonic()+10\nwhile not Path('finish-current').exists():\n if time.monotonic()>deadline: raise RuntimeError('host did not enqueue follow-up')\n time.sleep(.005)\n".to_string();
        if parallel {
            command.push_str("while not Path('let-current-finish').exists():\n if time.monotonic()>deadline: raise RuntimeError('current command was not allowed to finish')\n time.sleep(.005)\n");
        }
        command.push_str("Path('current-finished').touch()");
        let background_only = change == MessageChange::DeleteBackgroundOnly;
        let mut native_commands = vec![json!(["/usr/bin/python3", "-c", command])];
        if !background_only {
            native_commands.push(json!(["/usr/bin/touch", "stale-next.txt"]));
        }
        if change == MessageChange::DeleteWhileRunning {
            native_commands.push(json!(["/usr/bin/touch", "stale-after-deletion.txt"]));
        }
        fs::write(
            p.root.path().join("codex/workflow.json"),
            serde_json::to_vec(&json!({
                "text":decision(&p, flow::Action::Ask { options: Vec::new(), question:if background_only { "Original request handled" } else { "Obsolete question" }.into() }),
                // No fixture-only approval flag: ordinary commands must be gated by
                // the policy the adapter actually sends to the CLI.
                "parallel_commands": parallel,
                "finish_after_turn": finish_after_turn,
                "delay_background_result": delay_background_result,
                "native_commands":native_commands
            }))?,
        )?;
        let mut host = FollowupHost {
            base: Host::new(),
            db: p.db.clone(),
            workspace: p.workspace.clone(),
            task: p.task.id,
            queued: false,
            approvals: 0,
            parallel,
            finish_after_turn,
            boundary_polls: 0,
            change,
            changed: false,
            changed_boundary_polls: 0,
        };
        assert_eq!(
            models.advance(&mut p, &mut host)?,
            if background_only {
                flow::Status::AwaitingInput("Original request handled".into())
            } else {
                flow::Status::Advanced
            }
        );
        assert!(host.queued);
        assert_eq!(host.changed, change != MessageChange::Keep);
        assert!(p.workspace.join("current-finished").exists());
        assert!(!p.workspace.join("background-killed").exists());
        if delay_background_result {
            assert!(p.workspace.join("background-empty-before-result").exists());
        }
        if finish_after_turn {
            assert!(p.workspace.join("background-observed").exists());
        }
        assert!(!p.workspace.join("stale-next.txt").exists());
        assert!(!p.workspace.join("stale-after-deletion.txt").exists());
        assert_eq!(host.approvals, 1, "superseded command reached the host");
        assert_eq!(p.store.pending_messages(p.task.id)?, 0);
        let report = p.store.report(p.task.id)?;
        assert_eq!(report.attempts.len(), 1);
        assert!(report.attempts[0]
            .attempt
            .stop
            .as_ref()
            .unwrap()
            .confirmed());
        assert_eq!(
            report.attempts[0].attempt.outcome,
            Some(if background_only {
                Outcome::Succeeded
            } else {
                Outcome::Fallback
            })
        );
        let tools = p.store.agent_tools(p.task.id, 0, 100)?;
        assert_eq!(tools.len(), native_commands.len());
        assert_eq!(tools[0].status, AgentToolStatus::Completed);
        assert!(tools[1..]
            .iter()
            .all(|tool| tool.status == AgentToolStatus::Declined));
        if background_only {
            continue;
        }
        response(
            &p,
            Provider::Codex,
            &decision(
                &p,
                flow::Action::Ask {
                    options: Vec::new(),
                    question: "Follow-up handled".into(),
                },
            ),
            None,
        )?;
        assert_eq!(
            models.advance(&mut p, &mut host)?,
            flow::Status::AwaitingInput("Follow-up handled".into())
        );
        let next = fs::read_to_string(p.root.path().join("codex/turn-params"))?;
        match change {
            MessageChange::Keep => assert!(next.contains(ORIGINAL)),
            MessageChange::Edit => {
                assert!(!next.contains(ORIGINAL));
                assert!(next.contains(EDITED));
            }
            MessageChange::Delete
            | MessageChange::DeleteWhileRunning
            | MessageChange::DeleteBackgroundOnly => {
                assert!(!next.contains(ORIGINAL));
                assert!(!next.contains(EDITED));
                assert!(next.contains(&p.store.task(p.task.id)?.request));
                assert!(next.contains("queued follow-up was withdrawn"));
            }
        }
        assert!(next.contains("current-finished"));
    }
    Ok(())
}

#[test]
fn codex_followup_blocks_a_file_change_before_its_old_answer() -> Result<()> {
    struct Followup {
        db: std::path::PathBuf,
        task: i64,
        queued: bool,
    }
    impl flow::Host for Followup {
        fn activity(&mut self, event: flow::Activity<'_>) {
            if !self.queued
                && matches!(
                    event,
                    flow::Activity::Provider {
                        event: flow::ProviderEvent::Codex(
                            codex::CodexEvent::ReasoningSummaryDelta { .. }
                        ),
                        ..
                    }
                )
            {
                Store::open(&self.db)
                    .unwrap()
                    .send_message(
                        self.task,
                        "before-edit",
                        "Keep api.py unchanged and explain it first",
                    )
                    .unwrap();
                self.queued = true;
            }
        }
        fn codex_approval(
            &mut self,
            _: &codex::CodexApproval,
        ) -> Result<Option<codex::ApprovalDecision>> {
            unreachable!("superseded edit must not reach the host")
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
    }
    let mut p = Project::new()?;
    fs::write(p.workspace.join("api.py"), BAD)?;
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
            flow::Action::Ask {
                options: Vec::new(),
                question: "Obsolete answer".into(),
            },
        ),
        Some(GOOD),
    )?;
    let path = p.root.path().join("codex/workflow.json");
    let mut plan: serde_json::Value = serde_json::from_slice(&fs::read(&path)?)?;
    plan["progress"] = json!(true);
    fs::write(path, serde_json::to_vec(&plan)?)?;
    let mut host = Followup {
        db: p.db.clone(),
        task: p.task.id,
        queued: false,
    };
    assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Advanced);
    assert!(host.queued);
    assert_eq!(fs::read_to_string(p.workspace.join("api.py"))?, BAD);
    let tools = p.store.agent_tools(p.task.id, 0, 100)?;
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].status, AgentToolStatus::Declined);
    assert_eq!(p.store.pending_messages(p.task.id)?, 0);
    let report = p.store.report(p.task.id)?;
    assert_eq!(report.attempts[0].attempt.outcome, Some(Outcome::Fallback));
    assert!(report.attempts[0]
        .attempt
        .stop
        .as_ref()
        .unwrap()
        .confirmed());
    Ok(())
}

#[test]
fn followup_messages_reach_each_provider_after_completion() -> Result<()> {
    for provider in PROVIDERS {
        let mut p = Project::new()?;
        fs::write(p.workspace.join("api.py"), GOOD)?;
        let models = setup(&mut p, &[provider])?;
        let initial = request(
            &models.catalog,
            provider,
            "orchestrator",
            flow::Purpose::Work,
        );
        start(&mut p, initial, &[])?;
        for round in 0..2 {
            if round == 1 {
                p.store
                    .send_message(p.task.id, "next-message", "Explain the completed result")?;
                p.reopen()?;
            }
            response(
                &p,
                provider,
                &decision(
                    &p,
                    flow::Action::Complete {
                        assessment: Assessment {
                            summary: format!("Handled round {round}"),
                            evidence: "Inspected fixture API".into(),
                            limitations: vec![],
                        },
                    },
                ),
                None,
            )?;
            if round == 1 {
                response(
                    &p,
                    provider,
                    &serde_json::to_string(&flow::Decision {
                        next_instruction: None,
                        notes: vec![],
                        pull_request: None,
                        response: Some("Completed result explained".into()),
                        plan: None,
                        contribution: None,
                        progress: Progress::default(),
                        action: flow::Action::Reply,
                    })?,
                    None,
                )?;
            }
            assert_eq!(
                models.advance(&mut p, &mut Host::new())?,
                flow::Status::Advanced
            );
            assert_eq!(
                models.advance(&mut p, &mut Host::new())?,
                flow::Status::Completed
            );
        }
        let receipt = p
            .store
            .timeline(p.task.id, None, 100)?
            .task
            .initial_delivery
            .unwrap();
        assert_eq!(
            receipt.state,
            Some(sitta_core::timeline::MessageDeliveryState::Delivered)
        );
        assert_eq!(
            receipt.attempt_id,
            Some(p.store.report(p.task.id)?.attempts[0].attempt.id)
        );
        assert!(receipt.delivered_ms.is_some());
        assert_eq!(p.store.report(p.task.id)?.attempts.len(), 2);
        assert_eq!(
            p.store.user_messages(p.task.id, 0, 10)?[0].status,
            "applied"
        );
        assert_eq!(p.store.pending_messages(p.task.id)?, 0);
    }
    Ok(())
}

#[test]
fn followup_during_model_turn_preempts_the_old_continuation_and_resumes_context() -> Result<()> {
    struct QueueMessage {
        base: Host,
        db: std::path::PathBuf,
        task: i64,
        plan: std::path::PathBuf,
        next: Vec<u8>,
        queued: bool,
    }
    impl flow::Host for QueueMessage {
        fn activity(&mut self, event: flow::Activity<'_>) {
            if !self.queued
                && matches!(
                    &event,
                    flow::Activity::Provider {
                        event: flow::ProviderEvent::Codex(
                            codex::CodexEvent::ReasoningSummaryDelta { .. }
                        ),
                        ..
                    }
                )
            {
                fs::write(&self.plan, &self.next).unwrap();
                Store::open(&self.db)
                    .unwrap()
                    .send_message(
                        self.task,
                        "while-model-runs",
                        "Change the next step to inspect the edge case",
                    )
                    .unwrap();
                self.queued = true;
            }
            flow::Host::activity(&mut self.base, event);
        }
        fn command_permission(
            &mut self,
            request: &CommandRequest,
        ) -> Result<Option<CommandPermission>> {
            flow::Host::command_permission(&mut self.base, request)
        }
        fn command_stop(&mut self, run: &CommandRun) -> Result<CommandStop> {
            flow::Host::command_stop(&mut self.base, run)
        }
        fn cancelled(&mut self, active: flow::Active) -> Result<bool> {
            flow::Host::cancelled(&mut self.base, active)
        }
        fn agent_stop(
            &mut self,
            attempt: &Attempt,
            turn: &str,
            tools: &[AgentToolRun],
        ) -> Result<Option<AgentStop>> {
            flow::Host::agent_stop(&mut self.base, attempt, turn, tools)
        }
    }
    let mut p = Project::new()?;
    fs::write(p.workspace.join("api.py"), GOOD)?;
    let models = setup(&mut p, &[Provider::Codex])?;
    let initial = request(
        &models.catalog,
        Provider::Codex,
        "orchestrator",
        flow::Purpose::Work,
    );
    start(&mut p, initial.clone(), &[])?;
    let mut old: flow::DecisionData<flow::RoleRequest> =
        serde_json::from_str(&decision(&p, flow::Action::Model { request: initial }))?;
    old.response = Some("Obsolete next-step proposal".into());
    let next = decision(
        &p,
        flow::Action::Complete {
            assessment: Assessment {
                summary: "Handled the follow-up".into(),
                evidence: "Inspected the edge case".into(),
                limitations: vec![],
            },
        },
    );
    response(&p, Provider::Codex, &serde_json::to_string(&old)?, None)?;
    let plan = p.root.path().join("codex/workflow.json");
    fs::write(
        &plan,
        serde_json::to_vec(&json!({"text":serde_json::to_string(&old)?,"progress":true}))?,
    )?;
    let mut host = QueueMessage {
        base: Host::new(),
        db: p.db.clone(),
        task: p.task.id,
        plan,
        next: serde_json::to_vec(&json!({"text":next}))?,
        queued: false,
    };
    assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Advanced);
    assert!(host.queued);
    assert!(p.store.task_plan(p.task.id)?.is_none()); // Old proposal never acquired authority.
    assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Advanced);
    assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Completed);
    assert_eq!(p.store.report(p.task.id)?.attempts.len(), 2);
    let requests = fs::read_to_string(p.root.path().join("codex/thread-requests"))?;
    assert!(requests.contains("thread/resume"));
    let prompt = fs::read_to_string(p.root.path().join("codex/turn-params"))?;
    assert!(prompt.contains("Change the next step to inspect the edge case"));
    let page = timeline::TimelineReader::open(&p.db)?.page(p.task.id, None, 200)?;
    assert!(!page
        .entries
        .iter()
        .any(|entry| entry.text.contains("Obsolete next-step proposal")));
    Ok(())
}

#[test]
fn followup_backlog_retains_unseen_messages_until_an_accepted_decision() -> Result<()> {
    let mut p = Project::new()?;
    let models = setup(&mut p, &[Provider::Codex])?;
    let first = request(
        &models.catalog,
        Provider::Codex,
        "orchestrator",
        flow::Purpose::Work,
    );
    start(&mut p, first, &[])?;
    for id in ["FIRST_UNSEEN_A", "FIRST_UNSEEN_B", "FIRST_UNSEEN_C"] {
        p.store
            .send_message(p.task.id, id, &format!("{id}:{}", "x".repeat(16_000)))?;
    }
    let status = flow::advance(
        &mut p.store,
        p.task.id,
        &[],
        &models.catalog,
        &models.policy,
        &mut Host::new(),
    )?;
    assert!(matches!(status, flow::Status::Paused(_)), "{status:?}");
    assert!(p.store.report(p.task.id)?.attempts.is_empty());
    assert_eq!(p.store.pending_messages(p.task.id)?, 0);
    p.reopen()?;
    p.store.send_message(
        p.task.id,
        "SECOND_UNSEEN_A",
        &format!("SECOND_UNSEEN_A:{}", "y".repeat(16_000)),
    )?;
    assert!(p
        .store
        .send_message(p.task.id, "overflow", &"z".repeat(16_000))
        .is_err());
    response(
        &p,
        Provider::Codex,
        &decision(
            &p,
            flow::Action::Ask {
                options: Vec::new(),
                question: "Next requirement?".into(),
            },
        ),
        None,
    )?;
    assert!(matches!(
        models.advance(&mut p, &mut Host::new())?,
        flow::Status::AwaitingInput(_)
    ));
    let prompt = fs::read_to_string(p.root.path().join("codex/turn-params"))?;
    for id in [
        "FIRST_UNSEEN_A",
        "FIRST_UNSEEN_B",
        "FIRST_UNSEEN_C",
        "SECOND_UNSEEN_A",
    ] {
        assert!(prompt.contains(id), "accepted unseen message missing: {id}");
    }
    let flow = p.store.workflow(p.task.id)?.unwrap();
    assert_eq!(flow.consumed_user_message, flow.user_message);
    for id in ["next-a", "next-b", "next-c"] {
        p.store.send_message(p.task.id, id, &"z".repeat(16_000))?;
    }
    Ok(())
}

#[test]
fn followup_at_unsent_provider_boundaries_preserves_confirmed_cleanup() -> Result<()> {
    struct QueueMessage {
        db: std::path::PathBuf,
        task: i64,
        boundary: &'static str,
        queued: bool,
    }
    impl flow::Host for QueueMessage {
        fn gemini_approval(
            &mut self,
            _: &gemini::GeminiApproval,
        ) -> Result<Option<codex::ApprovalDecision>> {
            Ok(Some(codex::ApprovalDecision::Approve))
        }
        fn activity(&mut self, event: flow::Activity<'_>) {
            let reached = match self.boundary {
                "initial" => matches!(event, flow::Activity::Assigned(_)),
                "continuation" => matches!(
                    event,
                    flow::Activity::Decision {
                        continuing: true,
                        ..
                    }
                ),
                "native_file_result" => matches!(
                    event,
                    flow::Activity::Provider {
                        event: flow::ProviderEvent::Gemini(gemini::GeminiEvent::Tool(
                            AgentToolRun {
                                display: None,
                                status: AgentToolStatus::Completed,
                                tool: AgentTool::FileChange { .. },
                                ..
                            }
                        )),
                        ..
                    }
                ),
                _ => unreachable!(),
            };
            if reached && !self.queued {
                Store::open(&self.db)
                    .unwrap()
                    .send_message(self.task, "boundary-message", "Inspect the next case")
                    .unwrap();
                self.queued = true;
            }
        }
        fn command_permission(&mut self, _: &CommandRequest) -> Result<Option<CommandPermission>> {
            unreachable!("no command should be proposed")
        }
        fn command_stop(&mut self, _: &CommandRun) -> Result<CommandStop> {
            unreachable!("no command should run")
        }
        fn cancelled(&mut self, _: flow::Active) -> Result<bool> {
            Ok(false)
        }
    }
    for (provider, boundary) in [
        (Provider::Codex, "initial"),
        (Provider::Claude, "initial"),
        (Provider::Gemini, "initial"),
        (Provider::Codex, "continuation"),
        (Provider::Gemini, "native_file_result"),
    ] {
        let mut p = Project::new()?;
        fs::write(p.workspace.join("api.py"), BAD)?;
        let models = setup(&mut p, &[provider])?;
        let first = request(
            &models.catalog,
            provider,
            "orchestrator",
            flow::Purpose::Work,
        );
        start(&mut p, first.clone(), &[])?;
        let obsolete = if boundary == "continuation" {
            flow::Action::Model { request: first }
        } else {
            flow::Action::Ask {
                options: Vec::new(),
                question: "Obsolete question".into(),
            }
        };
        response(
            &p,
            provider,
            &decision(&p, obsolete),
            (boundary == "native_file_result").then_some(GOOD),
        )?;
        let mut host = QueueMessage {
            db: p.db.clone(),
            task: p.task.id,
            boundary,
            queued: false,
        };
        assert_eq!(
            models.advance(&mut p, &mut host)?,
            flow::Status::Advanced,
            "{provider:?}: {boundary}"
        );
        if boundary == "initial" {
            assert_eq!(
                p.store
                    .timeline(p.task.id, None, 100)?
                    .task
                    .initial_delivery
                    .unwrap()
                    .state,
                Some(sitta_core::timeline::MessageDeliveryState::Pending)
            );
        }
        assert!(host.queued);
        assert_eq!(p.store.pending_messages(p.task.id)?, 0);
        assert_eq!(p.store.task(p.task.id)?.state, TaskState::Waiting);
        let report = p.store.report(p.task.id)?;
        assert_eq!(report.attempts.len(), 1);
        let attempt = &report.attempts[0].attempt;
        assert!(attempt.ended_ms.is_some());
        assert!(attempt.stop.as_ref().unwrap().confirmed());
        let (turns, protocol_failed) = match provider {
            Provider::Codex => {
                let state = codex::CodexAttempt::saved(&p.store, attempt.id)?.unwrap();
                (state.turns_started, state.protocol_failed)
            }
            Provider::Claude => {
                let state = claude::ClaudeAttempt::saved(&p.store, attempt.id)?.unwrap();
                (state.turns_started, state.protocol_failed)
            }
            Provider::Gemini => {
                let state = gemini::GeminiAttempt::saved(&p.store, attempt.id)?.unwrap();
                (state.turns_started, state.protocol_failed)
            }
        };
        assert_eq!(turns, u64::from(boundary != "initial"));
        assert!(!protocol_failed);
        if boundary == "native_file_result" {
            assert_eq!(fs::read_to_string(p.workspace.join("api.py"))?, GOOD);
        }
        response(
            &p,
            provider,
            &decision(
                &p,
                flow::Action::Complete {
                    assessment: Assessment {
                        summary: "Handled follow-up".into(),
                        evidence: "Inspected the saved fixture".into(),
                        limitations: vec![],
                    },
                },
            ),
            None,
        )?;
        assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Advanced);
        assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Completed);
        assert_eq!(p.store.report(p.task.id)?.attempts.len(), 2);
    }
    Ok(())
}

#[test]
fn claude_native_approval_drains_queued_quota_terminal_and_disconnect_events() -> Result<()> {
    struct Approver {
        ready: std::path::PathBuf,
    }
    impl flow::Host for Approver {
        fn command_permission(&mut self, _: &CommandRequest) -> Result<Option<CommandPermission>> {
            unreachable!()
        }
        fn command_stop(&mut self, _: &CommandRun) -> Result<CommandStop> {
            unreachable!()
        }
        fn cancelled(&mut self, _: flow::Active) -> Result<bool> {
            Ok(false)
        }
        fn claude_approval(
            &mut self,
            _: &claude::ClaudeApproval,
        ) -> Result<Option<codex::ApprovalDecision>> {
            // The tested boundary is an event already queued before the host
            // approves, not a future event racing an otherwise valid grant.
            Ok(self
                .ready
                .exists()
                .then_some(codex::ApprovalDecision::Approve))
        }
    }
    for event in ["quota", "terminal", "disconnect"] {
        let mut p = Project::new()?;
        let models = setup(&mut p, &[Provider::Claude])?;
        let first = request(
            &models.catalog,
            Provider::Claude,
            "orchestrator",
            flow::Purpose::Work,
        );
        start(&mut p, first, &[])?;
        response(
            &p,
            Provider::Claude,
            &decision(
                &p,
                flow::Action::Ask {
                    options: Vec::new(),
                    question: "Next?".into(),
                },
            ),
            None,
        )?;
        let path = p.root.path().join("claude/workflow.json");
        let mut payload: serde_json::Value = serde_json::from_slice(&fs::read(&path)?)?;
        payload["native_command"] = json!("touch unapproved");
        payload["approval_event"] = json!(event);
        fs::write(path, serde_json::to_vec(&payload)?)?;
        let ready = p.root.path().join("claude/approval-event-ready");
        let _ = models.advance(&mut p, &mut Approver { ready })?;
        assert!(!p.workspace.join("unapproved").exists(), "queued {event}");
        let report = p.store.report(p.task.id)?;
        assert!(
            report.attempts[0]
                .attempt
                .stop
                .as_ref()
                .unwrap()
                .owned_processes_stopped
        );
    }
    Ok(())
}

#[test]
fn claude_native_continues_and_resumes_after_host_check_and_database_reopen() -> Result<()> {
    let mut p = Project::new()?;
    let models = setup(&mut p, &[Provider::Claude])?;
    let first = request(
        &models.catalog,
        Provider::Claude,
        "orchestrator",
        flow::Purpose::Work,
    );
    start(&mut p, first.clone(), &[])?;
    let first_decision = decision(
        &p,
        flow::Action::Model {
            request: first.clone(),
        },
    );
    let mut second: flow::DecisionData<flow::RoleRequest> = serde_json::from_str(&decision(
        &p,
        flow::Action::Check {
            commands: vec![check()],
            on_failure: first.clone(),
            on_success: Some(Box::new(first.clone())),
        },
    ))?;
    second.plan = None;
    p.mode(Provider::Claude, "workflow")?;
    let root = p.root.path().join("claude");
    fs::write(
        root.join("workflow.json"),
        serde_json::to_vec(&json!([
            {"text":first_decision,"write":{"path":"api.py","content":BAD}},
            {"text":serde_json::to_string(&second)?,"write":{"path":"api.py","content":GOOD}}
        ]))?,
    )?;
    let mut host = Host::new();
    assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Advanced);
    let turns = fs::read_to_string(root.join("session-turns"))?
        .lines()
        .map(serde_json::from_str::<serde_json::Value>)
        .collect::<std::result::Result<Vec<_>, _>>()?;
    assert_eq!(turns.len(), 2);
    assert_eq!(turns[0]["pid"], turns[1]["pid"]);
    assert_eq!(turns[0]["session"], turns[1]["session"]);
    assert!(host
        .activity
        .iter()
        .any(|a| a.ends_with(":true") && a.starts_with("decision:")));
    assert_eq!(
        p.store.report(p.task.id)?.tokens[0].tokens.input_tokens,
        Some(120)
    );
    assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Advanced);
    p.reopen()?;
    response(
        &p,
        Provider::Claude,
        &decision(
            &p,
            flow::Action::Ask {
                options: Vec::new(),
                question: "ready for a follow-up".into(),
            },
        ),
        None,
    )?;
    assert_eq!(
        models.advance(&mut p, &mut host)?,
        flow::Status::AwaitingInput("ready for a follow-up".into())
    );
    let starts = fs::read_to_string(root.join("session-launches"))?
        .lines()
        .map(serde_json::from_str::<serde_json::Value>)
        .collect::<std::result::Result<Vec<_>, _>>()?;
    assert_eq!(starts.len(), 2);
    assert_eq!(starts[1]["resume"], true);
    assert_eq!(starts[0]["session"], starts[1]["session"]);
    let report = p.store.report(p.task.id)?;
    assert_eq!(report.attempts.len(), 2);
    assert_eq!(report.tokens[0].tokens.input_tokens, Some(180));
    assert_eq!(report.attempts[1].usage[0].input_tokens, Some(60));
    assert!(!report.tokens[0].tokens.incomplete);
    assert_eq!(fs::read_to_string(p.workspace.join("api.py"))?, GOOD);
    assert_eq!(p.store.agent_tools(p.task.id, 0, 100)?.len(), 2);
    Ok(())
}

#[test]
fn gemini_native_continues_and_resumes_after_host_check_and_database_reopen() -> Result<()> {
    let mut p = Project::new()?;
    let models = setup(&mut p, &[Provider::Gemini])?;
    let first = request(
        &models.catalog,
        Provider::Gemini,
        "orchestrator",
        flow::Purpose::Work,
    );
    start(&mut p, first.clone(), &[])?;
    let first_decision = decision(
        &p,
        flow::Action::Model {
            request: first.clone(),
        },
    );
    let mut second: flow::DecisionData<flow::RoleRequest> = serde_json::from_str(&decision(
        &p,
        flow::Action::Check {
            commands: vec![check()],
            on_failure: first.clone(),
            on_success: Some(Box::new(first)),
        },
    ))?;
    second.plan = None;
    p.mode(Provider::Gemini, "workflow")?;
    let root = p.root.path().join("gemini");
    fs::write(
        root.join("workflow-native.json"),
        serde_json::to_vec(&json!([
            {"summary":first_decision,"actions":[{"name":"sitta_write_file","path":"api.py","content":BAD}]},
            {"summary":serde_json::to_string(&second)?,"actions":[{"name":"sitta_write_file","path":"api.py","content":GOOD}]}
        ]))?,
    )?;
    let mut host = Host::new();
    assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Advanced);
    let report = p.store.report(p.task.id)?;
    assert_eq!(report.attempts.len(), 1);
    let before = gemini::GeminiAttempt::saved(&p.store, report.attempts[0].attempt.id)?.unwrap();
    assert_eq!(before.turns_started, 2);
    assert!(before.session_digest.is_some());
    assert_eq!(report.tokens[0].tokens.input_tokens, Some(200));
    assert!(host
        .activity
        .iter()
        .any(|a| a.ends_with(":true") && a.starts_with("decision:")));
    assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Advanced);
    p.reopen()?;
    fs::remove_file(root.join("workflow-native.json"))?;
    response(
        &p,
        Provider::Gemini,
        &decision(
            &p,
            flow::Action::Ask {
                options: Vec::new(),
                question: "ready for a follow-up".into(),
            },
        ),
        None,
    )?;
    assert_eq!(
        models.advance(&mut p, &mut host)?,
        flow::Status::AwaitingInput("ready for a follow-up".into())
    );
    let report = p.store.report(p.task.id)?;
    assert_eq!(report.attempts.len(), 2);
    let after = gemini::GeminiAttempt::saved(&p.store, report.attempts[1].attempt.id)?.unwrap();
    assert_eq!(before.session_id, after.session_id);
    assert_eq!((after.turns_started, after.reported_turns), (1, 3));
    assert_eq!(report.tokens[0].tokens.input_tokens, Some(300));
    assert_eq!(report.attempts[1].usage[0].input_tokens, Some(100));
    assert!(!report.tokens[0].tokens.incomplete);
    assert_eq!(fs::read_to_string(p.workspace.join("api.py"))?, GOOD);
    assert_eq!(p.store.agent_tools(p.task.id, 0, 100)?.len(), 2);
    let snapshot: serde_json::Value = serde_json::from_slice(&fs::read(
        p.db.with_file_name("tasks.sqlite.gemini")
            .join(format!("{}.db", after.session_id)),
    )?)?;
    assert_eq!(snapshot["history"][0]["pid"], snapshot["history"][1]["pid"]);
    assert_ne!(snapshot["history"][1]["pid"], snapshot["history"][2]["pid"]);
    Ok(())
}

#[test]
fn usage_refusal_waits_for_the_reset_before_any_model_change() -> Result<()> {
    let mut p = Project::new()?;
    let models = setup(&mut p, &[Provider::Codex, Provider::Claude])?;
    let first = request(
        &models.catalog,
        Provider::Codex,
        "orchestrator",
        flow::Purpose::Work,
    );
    start(&mut p, first.clone(), &[])?;
    p.mode(Provider::Codex, "quota-high")?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_millis() as i64;
    assert!(matches!(
        models.advance(&mut p, &mut Host::new())?,
        flow::Status::QuotaWait { .. }
    ));
    let question = p.store.limit_question(p.task.id)?.unwrap();
    assert!(question.resets_ms > now);
    assert_eq!(question.reason, "The Sitta usage cap has been reached.");
    assert!(question.waiting);
    assert!(!question.models.is_empty());
    let page = p.store.timeline(p.task.id, None, 100)?;
    let text = page
        .entries
        .iter()
        .map(|e| format!("{} {}", e.text, e.detail))
        .collect::<Vec<_>>()
        .join("\n");
    for account in std::iter::once(&question.model.account)
        .chain(question.models.iter().map(|m| &m.model.account))
    {
        assert!(!text.contains(account), "{text}");
    }
    for forbidden in ["모델 1:", "모델 번호", "답변:", " / effort "] {
        assert!(!text.contains(forbidden), "{text}");
    }
    assert!(text.contains(&question.role));
    assert!(text.contains(question.window.as_deref().unwrap()));
    let bypass = Assignment {
        purpose: None,
        model: first.model.clone(),
        role: first.role.clone(),
        team: None,
        selection: Some(ExecutionSelection {
            preferences: ExecutionPreferences::default(),
            effort: first.effort.clone(),
            reason: "attempted direct admission".into(),
        }),
        billing: Billing::Subscription,
        writes_workspace: true,
    };
    let error = p
        .store
        .resolve_team_assignment(p.task.id, bypass, None, &models.catalog)
        .unwrap_err();
    assert!(error.to_string().contains("usage-limit question"));

    assert!(p.store.report(p.task.id)?.attempts.is_empty());
    assert!(p.store.workflow(p.task.id)?.unwrap().active.is_none());
    let revision = p.store.workflow(p.task.id)?.unwrap().revision;
    p.mode(Provider::Codex, "workflow")?;
    assert!(matches!(
        models.advance(&mut p, &mut Host::new())?,
        flow::Status::QuotaWait { .. }
    ));
    assert_eq!(p.store.workflow(p.task.id)?.unwrap().revision, revision);
    p.store
        .answer_limit(p.task.id, revision, LimitChoice::Wait)?;
    assert!(p
        .store
        .answer_limit(p.task.id, revision, LimitChoice::Stop)
        .is_err());
    assert!(matches!(
        models.advance(&mut p, &mut Host::new())?,
        flow::Status::QuotaWait { .. }
    ));
    Ok(())
}

#[test]
fn a_limit_unchanged_after_its_wait_is_left_to_the_user() -> Result<()> {
    let mut p = Project::new()?;
    let models = setup(&mut p, &[Provider::Codex, Provider::Claude])?;
    let first = request(
        &models.catalog,
        Provider::Codex,
        "orchestrator",
        flow::Purpose::Work,
    );
    start(&mut p, first, &[])?;
    p.mode(Provider::Codex, "quota-high")?;
    assert!(matches!(
        models.advance(&mut p, &mut Host::new())?,
        flow::Status::QuotaWait { .. }
    ));
    let waited = p.store.limit_question(p.task.id)?.unwrap();
    // End the wait while the reading still reports the same window and reset.
    rusqlite::Connection::open(&p.db)?.execute(
        "UPDATE task_limits SET data=json_set(data,'$.resets_ms',0) WHERE task_id=?1",
        [p.task.id],
    )?;
    assert!(matches!(
        models.advance(&mut p, &mut Host::new())?,
        flow::Status::AwaitingInput(_)
    ));
    let question = p.store.limit_question(p.task.id)?.unwrap();
    assert!(!question.waiting);
    assert_eq!(question.resets_ms, waited.resets_ms);
    assert!(p.store.report(p.task.id)?.attempts.is_empty());
    // Usage is back: retrying admits the same model.
    p.mode(Provider::Codex, "workflow")?;
    let revision = p.store.workflow(p.task.id)?.unwrap().revision;
    p.store
        .answer_limit(p.task.id, revision, LimitChoice::Retry)?;
    assert!(p.store.limit_question(p.task.id)?.is_none());
    Ok(())
}

#[test]
fn quota_rejected_before_launch_remains_an_awaiting_response_chapter() -> Result<()> {
    struct RaiseQuota(std::path::PathBuf);
    impl flow::Host for RaiseQuota {
        fn activity(&mut self, event: flow::Activity<'_>) {
            if matches!(event, flow::Activity::Assigned(_)) {
                fs::write(self.0.join("gemini/mode"), "high").unwrap();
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
    }
    let mut p = Project::new()?;
    let models = setup(&mut p, &[Provider::Gemini])?;
    let first = request(
        &models.catalog,
        Provider::Gemini,
        "orchestrator",
        flow::Purpose::Work,
    );
    start(&mut p, first, &[])?;
    let root = p.root.path().to_path_buf();
    assert!(matches!(
        models.advance(&mut p, &mut RaiseQuota(root))?,
        flow::Status::QuotaWait { .. }
    ));
    let page = p.store.timeline(p.task.id, None, 100)?;
    assert_eq!(
        page.chapters[0].end_reason,
        Some(sitta_core::timeline::AttemptEndReason::AwaitingResponse)
    );
    assert_eq!(
        page.task.initial_delivery.unwrap().state,
        Some(sitta_core::timeline::MessageDeliveryState::Pending)
    );
    let attempt = p.store.report(p.task.id)?.attempts.remove(0).attempt;
    assert_eq!(attempt.outcome, Some(Outcome::Failed));
    assert!(p.store.process(attempt.id)?.is_none());
    Ok(())
}

#[test]
fn remote_command_names_do_not_block_scoped_continuation_cleanup() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    struct Handoff {
        db: std::path::PathBuf,
        task: i64,
        boundary: &'static str,
        cleanup_requests: usize,
    }
    impl flow::Host for Handoff {
        fn codex_approval(
            &mut self,
            request: &codex::CodexApproval,
        ) -> Result<Option<codex::ApprovalDecision>> {
            Host::new().codex_approval(request)
        }

        fn activity(&mut self, event: flow::Activity<'_>) {
            if matches!(
                event,
                flow::Activity::Decision {
                    continuing: true,
                    ..
                }
            ) {
                let mut store = Store::open(&self.db).unwrap();
                match self.boundary {
                    "message" => {
                        store
                            .send_message(self.task, "handoff-message", "Inspect the next case")
                            .unwrap();
                    }
                    "cancel" => store.cancel_task(self.task).unwrap(),
                    _ => {}
                }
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
            assert_eq!(tools.len(), 1);
            assert_eq!(tools[0].status, AgentToolStatus::Completed);
            Ok(Some(AgentStop {
                scope: sitta_core::StopScope::AllWriters,
                attempt_id: attempt.id,
                turn_id: turn_id.into(),
                external_writers_stopped: true,
                detail: "fixture observed completed command and stopped writers".into(),
            }))
        }
    }
    for boundary in ["quota", "message", "cancel"] {
        let mut p = Project::new()?;
        let models = setup(&mut p, &[Provider::Codex])?;
        let first = request(
            &models.catalog,
            Provider::Codex,
            "orchestrator",
            flow::Purpose::Work,
        );
        start(&mut p, first.clone(), &[])?;
        p.mode(Provider::Codex, "workflow")?;
        // A harmless executable peer for a remote client, never a real connection.
        let remote_client = p.root.path().join("ssh");
        fs::write(&remote_client, "#!/bin/sh\nexit 0\n")?;
        fs::set_permissions(&remote_client, fs::Permissions::from_mode(0o700))?;
        fs::write(
            p.root.path().join("codex/workflow.json"),
            serde_json::to_vec(&json!({
                "text": decision(&p, flow::Action::Model { request: first }),
                "next_quota": if boundary == "quota" { 95 } else { 10 },
                "native_commands": [[remote_client]]
            }))?,
        )?;
        let mut host = Handoff {
            db: p.db.clone(),
            task: p.task.id,
            boundary,
            cleanup_requests: 0,
        };
        let status = models.advance(&mut p, &mut host)?;
        assert_eq!(host.cleanup_requests, 0);
        let attempt = &p.store.report(p.task.id)?.attempts[0].attempt;
        let proof = attempt.stop.as_ref().unwrap();
        assert!(proof.confirmed());
        assert!(!proof.external_writers_stopped);
        if boundary == "cancel" {
            assert_eq!(status, flow::Status::Interrupted);
            assert_eq!(attempt.stop_requested, Some(Outcome::Cancelled));
        } else if boundary == "quota" {
            assert!(
                matches!(status, flow::Status::QuotaWait { .. }),
                "{status:?}"
            );
        } else {
            assert_eq!(status, flow::Status::Advanced);
            assert_eq!(p.store.pending_messages(p.task.id)?, 0);
        }
    }
    Ok(())
}

#[test]
fn quota_on_continuation_waits_only_after_confirmed_cleanup() -> Result<()> {
    for (confirmed, next_quota) in [(true, 95), (false, 95), (true, 101)] {
        struct Cleanup {
            confirmed: bool,
        }
        impl flow::Host for Cleanup {
            fn codex_approval(
                &mut self,
                request: &codex::CodexApproval,
            ) -> Result<Option<codex::ApprovalDecision>> {
                Host::new().codex_approval(request)
            }

            fn command_permission(
                &mut self,
                _: &CommandRequest,
            ) -> Result<Option<CommandPermission>> {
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
                turn_id: &str,
                _: &[AgentToolRun],
            ) -> Result<Option<AgentStop>> {
                Ok(Some(AgentStop {
                    scope: sitta_core::StopScope::AllWriters,
                    attempt_id: attempt.id,
                    turn_id: turn_id.into(),
                    external_writers_stopped: self.confirmed,
                    detail: "fixture command and writers observed".into(),
                }))
            }
        }
        let mut p = Project::new()?;
        p.use_legacy_cleanup()?;
        let models = setup(&mut p, &[Provider::Codex])?;
        let first = request(
            &models.catalog,
            Provider::Codex,
            "orchestrator",
            flow::Purpose::Work,
        );
        start(&mut p, first.clone(), &[])?;
        p.mode(Provider::Codex, "workflow")?;
        fs::write(
            p.root.path().join("codex/workflow.json"),
            serde_json::to_vec(&json!({
                "text": decision(&p, flow::Action::Model { request: first }), "next_quota": next_quota,
                "native_commands": [["/usr/bin/true"]]
            }))?,
        )?;
        let result = models.advance(&mut p, &mut Cleanup { confirmed });
        if next_quota > 100 {
            assert!(matches!(result?, flow::Status::Paused(_)));
            assert_eq!(
                p.store.timeline(p.task.id, None, 100)?.chapters[0].end_reason,
                Some(sitta_core::timeline::AttemptEndReason::Error)
            );
            continue;
        }
        let status = result?;
        assert!(
            matches!(status, flow::Status::QuotaWait { .. }),
            "{status:?}"
        );
        assert_eq!(
            p.store.timeline(p.task.id, None, 100)?.chapters[0].end_reason,
            Some(sitta_core::timeline::AttemptEndReason::AwaitingResponse)
        );
        assert!(p.store.workflow(p.task.id)?.unwrap().active.is_none());
    }
    Ok(())
}

#[test]
fn explicit_limit_model_change_preserves_snapshot_and_completes_with_fresh_admission() -> Result<()>
{
    let mut p = Project::new()?;
    let models = setup(&mut p, &[Provider::Codex, Provider::Gemini])?;
    let first = request(
        &models.catalog,
        Provider::Codex,
        "orchestrator",
        flow::Purpose::Work,
    );
    start(&mut p, first.clone(), &[])?;
    let snapshot = p.store.execution_snapshot(p.task.team.unwrap())?;
    p.mode(Provider::Codex, "quota-high")?;
    assert!(matches!(
        models.advance(&mut p, &mut Host::new())?,
        flow::Status::QuotaWait { .. }
    ));
    let revision = p.store.workflow(p.task.id)?.unwrap().revision;
    let other = request(
        &models.catalog,
        Provider::Gemini,
        "orchestrator",
        flow::Purpose::Work,
    )
    .model;
    let mut unknown = other.clone();
    unknown.model = "unavailable".into();
    assert!(p
        .store
        .answer_limit(
            p.task.id,
            revision,
            LimitChoice::Switch {
                effort: None,
                model: unknown
            }
        )
        .is_err());
    assert_eq!(p.store.workflow(p.task.id)?.unwrap().revision, revision);
    let question_before = serde_json::to_value(p.store.limit_question(p.task.id)?)?;
    for effort in [None, Some(Effort::from("high"))] {
        assert!(p
            .store
            .answer_limit(
                p.task.id,
                revision,
                LimitChoice::Switch {
                    model: other.clone(),
                    effort,
                }
            )
            .is_err());
        assert_eq!(p.store.workflow(p.task.id)?.unwrap().revision, revision);
        assert_eq!(
            serde_json::to_value(p.store.limit_question(p.task.id)?)?,
            question_before
        );
        assert!(p.store.task_model_changes(p.task.id)?.is_empty());
    }
    let question = p.store.limit_question(p.task.id)?.unwrap();
    let index = question
        .models
        .iter()
        .position(|candidate| candidate.model == other)
        .unwrap()
        + 1;
    assert!(p
        .store
        .send_message_at(
            p.task.id,
            "invalid-effort",
            &format!("모델 {index} / effort high"),
            Some(revision)
        )
        .is_err());
    assert_eq!(p.store.workflow(p.task.id)?.unwrap().revision, revision);
    assert!(p.store.send_message_at(
        p.task.id,
        "selected-effort",
        &format!("모델 {index} / effort model_defined"),
        Some(revision)
    )?);
    assert!(p
        .store
        .answer_limit(p.task.id, revision, LimitChoice::Wait)
        .is_err());
    assert!(p.store.limit_question(p.task.id)?.is_none());
    p.reopen()?;
    assert_eq!(p.store.execution_snapshot(p.task.team.unwrap())?, snapshot);
    let changes = p.store.task_model_changes(p.task.id)?;
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].previous, first.model);
    assert_eq!(changes[0].model, other);
    response(
        &p,
        Provider::Gemini,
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
    Ok(())
}

#[test]
fn another_limited_model_asks_again_and_stop_never_runs_a_candidate() -> Result<()> {
    let mut p = Project::new()?;
    let models = setup(&mut p, &[Provider::Codex, Provider::Claude])?;
    let first = request(
        &models.catalog,
        Provider::Codex,
        "orchestrator",
        flow::Purpose::Work,
    );
    let original_effort = first.effort.clone();
    start(&mut p, first, &[])?;
    p.mode(Provider::Codex, "quota-high")?;
    assert!(matches!(
        models.advance(&mut p, &mut Host::new())?,
        flow::Status::QuotaWait { .. }
    ));
    let saved = p.store.workflow(p.task.id)?.unwrap();
    let other = request(
        &models.catalog,
        Provider::Claude,
        "orchestrator",
        flow::Purpose::Work,
    )
    .model;
    p.store.answer_limit(
        p.task.id,
        saved.revision,
        LimitChoice::Switch {
            effort: None,
            model: other,
        },
    )?;
    assert_eq!(
        p.store.task_model_changes(p.task.id)?[0].effort,
        original_effort
    );
    p.mode(Provider::Claude, "high")?;
    assert!(matches!(
        models.advance(&mut p, &mut Host::new())?,
        flow::Status::QuotaWait { .. }
    ));
    let saved = p.store.workflow(p.task.id)?.unwrap();
    p.store
        .answer_limit(p.task.id, saved.revision, LimitChoice::Stop)?;
    assert_eq!(
        models.advance(&mut p, &mut Host::new())?,
        flow::Status::Interrupted
    );
    assert!(p.store.report(p.task.id)?.attempts.is_empty());
    assert!(p.store.limit_question(p.task.id)?.is_none());
    Ok(())
}

#[test]
fn v18_workflows_keep_executed_models_but_retire_unexecuted_fallback_proposals() -> Result<()> {
    for dispatched in [false, true] {
        let mut p = Project::new()?;
        let models = setup(&mut p, &[Provider::Codex, Provider::Gemini])?;
        let first = request(
            &models.catalog,
            Provider::Codex,
            "orchestrator",
            flow::Purpose::Work,
        );
        start(&mut p, first.clone(), &[])?;
        let replacement = request(
            &models.catalog,
            Provider::Gemini,
            "orchestrator",
            flow::Purpose::Work,
        );
        if dispatched {
            p.mode(Provider::Codex, "quota-high")?;
            models.advance(&mut p, &mut Host::new())?;
            let revision = p.store.workflow(p.task.id)?.unwrap().revision;
            p.store.answer_limit(
                p.task.id,
                revision,
                LimitChoice::Switch {
                    effort: Some(replacement.effort.clone()),
                    model: replacement.model.clone(),
                },
            )?;
            response(
                &p,
                Provider::Gemini,
                &decision(
                    &p,
                    flow::Action::Complete {
                        assessment: Assessment {
                            summary: "Done".into(),
                            evidence: "Read fixture".into(),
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
        }
        let db = rusqlite::Connection::open(&p.db)?;
        let mut value = serde_json::to_value(p.store.workflow(p.task.id)?.unwrap())?;
        if dispatched {
            value["source"]["fallback"] = json!("legacy");
            // v18 kept the original planning request when its fallback ran.
            value["orchestration_request"] = serde_json::to_value(&first)?;
            value["orchestration_request"]["fallback"] = serde_json::Value::Null;
        } else {
            value["action"]["request"] = serde_json::to_value(&replacement)?;
            value["action"]["request"]["fallback"] = json!("legacy");
            value["action"]["request"]["alternatives"] = json!([]);
            value["source"]["fallback"] = serde_json::Value::Null;
        }
        let raw = value.to_string();
        db.execute(
            "UPDATE orchestrations SET data=?2 WHERE task_id=?1",
            rusqlite::params![p.task.id, raw],
        )?;
        p.materialize_legacy_teams()?;
        db.execute_batch("ALTER TABLE tasks DROP COLUMN observed_cleanup; ALTER TABLE tasks DROP COLUMN initial_delivery; DROP INDEX IF EXISTS timeline_chapters; ALTER TABLE user_messages DROP COLUMN delivery; ALTER TABLE user_messages DROP COLUMN delivered_ms; ALTER TABLE user_messages DROP COLUMN delivered_attempt_id; DROP TABLE task_model_changes; DROP TABLE task_limits; DROP TABLE team_roles; DROP TABLE role_revisions; DROP TABLE roles; ALTER TABLE teams DROP COLUMN ad_hoc; DROP TABLE IF EXISTS workspace_files; DROP TABLE IF EXISTS workspace_texts; DROP TABLE IF EXISTS workspace_baselines; PRAGMA user_version=18;")?;
        p.reopen()?;
        assert_eq!(
            db.query_row(
                "SELECT data FROM orchestrations WHERE task_id=?1",
                [p.task.id],
                |r| r.get::<_, String>(0)
            )?,
            raw
        );
        let flow = p.store.workflow(p.task.id)?.unwrap();
        if dispatched {
            assert_eq!(flow.source.model, replacement.model);
            assert_eq!(p.store.task_model_changes(p.task.id)?.len(), 1);
            assert_eq!(
                models.advance(&mut p, &mut Host::new())?,
                flow::Status::Completed
            );
            p.store
                .send_message(p.task.id, "after-upgrade", "Explain the result")?;
            response(
                &p,
                Provider::Gemini,
                &serde_json::to_string(&flow::Decision {
                    next_instruction: None,
                    notes: vec![],
                    pull_request: None,
                    response: Some("Completed result explained".into()),
                    plan: None,
                    contribution: None,
                    progress: Progress::default(),
                    action: flow::Action::Reply,
                })?,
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
            assert_eq!(
                p.store
                    .workflow(p.task.id)?
                    .unwrap()
                    .orchestration_request
                    .unwrap()
                    .model,
                replacement.model
            );
        } else {
            let flow::Action::Model { request } = flow.action else {
                panic!("missing action")
            };
            assert_eq!(request.model, first.model);
            assert!(p.store.task_model_changes(p.task.id)?.is_empty());
            assert!(p.store.report(p.task.id)?.attempts.is_empty());
        }
        let mut obsolete = serde_json::to_value(&replacement)?;
        obsolete["fallback"] = json!("legacy");
        assert!(serde_json::from_value::<flow::ModelRequest>(obsolete).is_err());
    }
    Ok(())
}

#[test]
fn v18_unexecuted_fallback_with_unresolved_primary_remains_readable_without_authorizing_it(
) -> Result<()> {
    let mut p = Project::new()?;
    let models = setup(&mut p, &[Provider::Codex])?;
    let first = request(
        &models.catalog,
        Provider::Codex,
        "orchestrator",
        flow::Purpose::Work,
    );
    start(&mut p, first.clone(), &[])?;
    let team = p.store.task(p.task.id)?.team.unwrap();
    let mut config = p.store.execution_snapshot(team)?.config;
    config.preferences = ExecutionPreferences::default();
    for role in &mut config.roles {
        role.execution = ExecutionOverrides::default();
    }
    let db = rusqlite::Connection::open(&p.db)?;
    let mut legacy_team = serde_json::to_value(config)?;
    legacy_team["fallbacks"] = json!([{"id":"explicit", "model":first.model, "effort":Preference::Fixed(first.effort.clone())}]);
    db.execute(
        "UPDATE team_revisions SET data=?3 WHERE team_id=?1 AND revision=?2",
        rusqlite::params![team.id, team.revision, legacy_team.to_string()],
    )?;
    let mut workflow = serde_json::to_value(p.store.workflow(p.task.id)?.unwrap())?;
    workflow["source"]["fallback"] = json!("explicit");
    workflow["orchestration_request"]["fallback"] = json!("explicit");
    workflow["action"]["request"]["fallback"] = json!("explicit");
    let raw = workflow.to_string();
    db.execute(
        "UPDATE orchestrations SET data=?2 WHERE task_id=?1",
        rusqlite::params![p.task.id, raw],
    )?;
    p.materialize_legacy_teams()?;
    db.execute_batch("ALTER TABLE tasks DROP COLUMN observed_cleanup; ALTER TABLE tasks DROP COLUMN initial_delivery; DROP INDEX IF EXISTS timeline_chapters; ALTER TABLE user_messages DROP COLUMN delivery; ALTER TABLE user_messages DROP COLUMN delivered_ms; ALTER TABLE user_messages DROP COLUMN delivered_attempt_id; DROP TABLE task_model_changes; DROP TABLE task_limits; DROP TABLE team_roles; DROP TABLE role_revisions; DROP TABLE roles; ALTER TABLE teams DROP COLUMN ad_hoc; DROP TABLE IF EXISTS workspace_files; DROP TABLE IF EXISTS workspace_texts; DROP TABLE IF EXISTS workspace_baselines; PRAGMA user_version=18;")?;
    p.reopen()?;
    let restored = p
        .store
        .workflow(p.task.id)?
        .expect("historical workflow missing");
    assert_eq!(restored.source.model, first.model);
    assert!(p.store.task_model_changes(p.task.id)?.is_empty());
    assert_eq!(
        db.query_row(
            "SELECT data FROM orchestrations WHERE task_id=?1",
            [p.task.id],
            |r| r.get::<_, String>(0)
        )?,
        raw
    );
    assert!(models
        .advance(&mut p, &mut Host::new())
        .is_ok_and(|status| matches!(status, flow::Status::Paused(_))));
    assert!(p.store.report(p.task.id)?.attempts.is_empty());
    Ok(())
}

#[test]
fn handled_limit_receipts_do_not_consume_or_cancel_older_unseen_instructions() -> Result<()> {
    for cancel in [false, true] {
        let mut p = Project::new()?;
        let models = setup(&mut p, &[Provider::Codex, Provider::Claude])?;
        let first = request(
            &models.catalog,
            Provider::Codex,
            "orchestrator",
            flow::Purpose::Work,
        );
        start(&mut p, first, &[])?;
        for id in ["unseen-a", "unseen-b", "unseen-c", "unseen-d"] {
            p.store
                .send_message(p.task.id, id, &format!("{id}:{}", "x".repeat(16_000)))?;
        }
        p.mode(Provider::Codex, "quota-high")?;
        assert!(matches!(
            models.advance(&mut p, &mut Host::new())?,
            flow::Status::QuotaWait { .. }
        ));
        let before = p.store.workflow(p.task.id)?.unwrap();
        assert_eq!(p.store.outstanding_messages(p.task.id)?, 4);
        p.store
            .send_message_at(p.task.id, "handled-wait", "기다리기", Some(before.revision))?;
        let revision = p.store.workflow(p.task.id)?.unwrap().revision;
        p.store
            .send_message_at(p.task.id, "handled-switch", "모델 1", Some(revision))?;
        let after = p.store.workflow(p.task.id)?.unwrap();
        assert_eq!(after.consumed_user_message, before.consumed_user_message);
        assert_eq!(after.user_message, before.user_message);
        assert_eq!(p.store.outstanding_messages(p.task.id)?, 4);
        if cancel {
            p.store.cancel_task(p.task.id)?;
            let receipts = p.store.user_messages(p.task.id, 0, 100)?;
            assert!(receipts[..4].iter().all(|m| m.status == "cancelled"));
            assert!(receipts[4..].iter().all(|m| m.status == "applied"));
        } else {
            response(
                &p,
                Provider::Claude,
                &decision(
                    &p,
                    flow::Action::Ask {
                        options: Vec::new(),
                        question: "Next?".into(),
                    },
                ),
                None,
            )?;
            assert!(matches!(
                models.advance(&mut p, &mut Host::new())?,
                flow::Status::AwaitingInput(_)
            ));
            let submitted: serde_json::Value =
                serde_json::from_slice(&fs::read(p.root.path().join("claude/submitted"))?)?;
            let prompt = submitted
                .pointer("/message/content/0/text")
                .unwrap()
                .as_str()
                .unwrap();
            let context: serde_json::Value =
                serde_json::from_str(prompt.split_once("Task data:\n").unwrap().1)?;
            let messages = context["user_messages"]["messages"].as_array().unwrap();
            assert_eq!(messages.len(), 4);
            assert!(messages
                .iter()
                .all(|m| m["client_id"].as_str().unwrap().starts_with("unseen-")));
        }
        assert_eq!(p.store.outstanding_messages(p.task.id)?, 0);
    }
    Ok(())
}

#[test]
fn role_model_edits_preserve_pending_limits_task_switches_and_completed_snapshots() -> Result<()> {
    let mut p = Project::new()?;
    let models = setup(
        &mut p,
        &[Provider::Codex, Provider::Gemini, Provider::Claude],
    )?;
    let original_model = request(
        &models.catalog,
        Provider::Codex,
        "unused",
        flow::Purpose::Work,
    )
    .model;
    let switched_model = request(
        &models.catalog,
        Provider::Gemini,
        "unused",
        flow::Purpose::Work,
    )
    .model;
    let future_model = request(
        &models.catalog,
        Provider::Claude,
        "unused",
        flow::Purpose::Work,
    )
    .model;
    let lead = p
        .store
        .roles()?
        .into_iter()
        .find(|r| r.definition.name == "Lead")
        .unwrap();
    let mut definition = lead.definition;
    definition.model = Some(original_model.clone());
    definition.effort = Some(Effort::Level("low".into()));
    let role = p
        .store
        .update_role(lead.reference, definition, &models.catalog)?;
    let team = p.store.create_role_team(
        "Inherited",
        &[RoleBinding {
            role: role.reference,
            required: false,
        }],
        Some(role.reference.id),
        &models.catalog,
    )?;
    p.pin_fixture_team(team.reference)?;
    let first = flow::ModelRequest::configured(
        &team,
        &team.config.roles[0].id,
        None,
        "Inspect the fixture",
        "User request",
    )?;
    p.store.start_workflow(p.task.id, first)?;
    p.mode(Provider::Codex, "quota-high")?;
    assert!(matches!(
        models.advance(&mut p, &mut Host::new())?,
        flow::Status::QuotaWait { .. }
    ));
    let question = p.store.limit_question(p.task.id)?.unwrap();
    let revision = p.store.workflow(p.task.id)?.unwrap().revision;
    let mut definition = role.definition.clone();
    definition.model = Some(future_model.clone());
    let updated = p
        .store
        .update_role(role.reference, definition, &models.catalog)?;
    assert_eq!(
        p.store.limit_question(p.task.id)?.unwrap().model,
        question.model
    );
    assert_eq!(p.store.workflow(p.task.id)?.unwrap().revision, revision);
    assert_eq!(p.store.task_execution_snapshot(p.task.id)?, team);
    p.store.answer_limit(
        p.task.id,
        revision,
        LimitChoice::Switch {
            effort: Some(Effort::ModelDefined),
            model: switched_model.clone(),
        },
    )?;
    let change = serde_json::to_value(p.store.task_model_changes(p.task.id)?)?;
    response(
        &p,
        Provider::Gemini,
        &decision(
            &p,
            flow::Action::Complete {
                assessment: Assessment {
                    summary: "Done".into(),
                    evidence: "Read fixture".into(),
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
    let next_workspace = p.root.path().join("future-role-work");
    fs::create_dir(&next_workspace)?;
    let future = p.store.create_task_with_team(
        "Use updated role",
        &next_workspace,
        Some(team.reference.id),
    )?;
    assert_eq!(
        p.store
            .task_execution_snapshot(future.id)?
            .config
            .configured_execution(&team.config.roles[0].id, None)?
            .0,
        future_model
    );
    let mut definition = updated.definition;
    definition.model = Some(original_model);
    p.store
        .update_role(updated.reference, definition, &models.catalog)?;
    p.reopen()?;
    assert_eq!(p.store.task(p.task.id)?.state, TaskState::Completed);
    assert_eq!(p.store.execution_snapshot(team.reference)?, team);
    assert_eq!(
        p.store
            .task_execution_snapshot(p.task.id)?
            .config
            .configured_execution(&team.config.roles[0].id, None)?
            .0,
        switched_model
    );
    assert_eq!(
        serde_json::to_value(p.store.task_model_changes(p.task.id)?)?,
        change
    );
    assert_eq!(
        p.store
            .task_execution_snapshot(future.id)?
            .config
            .configured_execution(&team.config.roles[0].id, None)?
            .0,
        future_model
    );
    Ok(())
}

#[test]
fn task_limit_exception_reaches_100_and_asks_again_without_changing_settings() -> Result<()> {
    let mut p = Project::new()?;
    let models = setup(&mut p, &[Provider::Codex])?;
    let original_policy = serde_json::to_value(&models.policy)?;
    let first = request(
        &models.catalog,
        Provider::Codex,
        "orchestrator",
        flow::Purpose::Work,
    );
    start(&mut p, first.clone(), &[])?;
    let pinned = p.store.execution_snapshot(p.task.team.unwrap())?;
    p.mode(Provider::Codex, "quota-high")?;
    assert!(matches!(
        models.advance(&mut p, &mut Host::new())?,
        flow::Status::QuotaWait { .. }
    ));
    let question = p.store.limit_question(p.task.id)?.unwrap();
    assert!(question.can_continue && question.window.is_some());
    let revision = p.store.workflow(p.task.id)?.unwrap().revision;
    assert!(p
        .store
        .answer_limit(p.task.id, revision + 1, LimitChoice::ContinueTo100)
        .is_err());
    p.store
        .answer_limit(p.task.id, revision, LimitChoice::ContinueTo100)?;
    assert!(p.store.limit_question(p.task.id)?.is_none());
    assert!(p
        .store
        .answer_limit(p.task.id, revision, LimitChoice::ContinueTo100)
        .is_err());
    response(
        &p,
        Provider::Codex,
        &decision(&p, flow::Action::Model { request: first }),
        None,
    )?;
    fs::write(p.root.path().join("codex/native-quota"), "95")?;
    let path = p.root.path().join("codex/workflow.json");
    let mut data: serde_json::Value = serde_json::from_slice(&fs::read(&path)?)?;
    data["next_quota"] = json!(100);
    fs::write(path, serde_json::to_vec(&data)?)?;
    assert!(matches!(
        models.advance(&mut p, &mut Host::new())?,
        flow::Status::AwaitingInput(_)
    ));
    let next = p.store.limit_question(p.task.id)?.unwrap();
    assert_eq!(next.window, question.window);
    assert_eq!(next.reason, "The provider's usage limit has been reached.");
    assert!(!next.can_continue);
    let flow = p.store.workflow(p.task.id)?.unwrap();
    assert!(p
        .store
        .answer_limit(p.task.id, flow.revision, LimitChoice::ContinueTo100)
        .is_err());
    let report = p.store.report(p.task.id)?;
    assert_eq!(report.attempts.len(), 1);
    assert!(report.attempts[0]
        .attempt
        .stop
        .as_ref()
        .unwrap()
        .confirmed());
    assert_eq!(serde_json::to_value(&models.policy)?, original_policy);
    assert_eq!(p.store.execution_snapshot(p.task.team.unwrap())?, pinned);
    Ok(())
}

#[test]
fn a_role_can_change_purpose_but_work_cannot_satisfy_required_review() -> Result<()> {
    for purpose in [flow::Purpose::Work, flow::Purpose::ReadOnly] {
        let mut p = Project::new()?;
        let models = setup(&mut p, &[Provider::Codex])?;
        let first = request(&models.catalog, Provider::Codex, "orchestrator", purpose);
        let mut review = first.clone();
        review.purpose = flow::Purpose::Review;
        start(&mut p, first, std::slice::from_ref(&review))?;
        let mut host = Host::new();
        let complete = flow::Action::Complete {
            assessment: Assessment {
                summary: "Fixture complete".into(),
                evidence: "Inspected fixture source".into(),
                limitations: vec![],
            },
        };
        response(&p, Provider::Codex, &decision(&p, complete.clone()), None)?;
        assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Advanced);
        assert!(p
            .store
            .workflow(p.task.id)?
            .unwrap()
            .decision_repair
            .is_some());
        assert_ne!(p.store.task(p.task.id)?.state, TaskState::Completed);
        response(
            &p,
            Provider::Codex,
            &decision(&p, flow::Action::Model { request: review }),
            None,
        )?;
        assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Advanced);
        response(&p, Provider::Codex, &decision(&p, complete), None)?;
        assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Advanced);
        assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Completed);
        let plan = p.store.task_plan(p.task.id)?.unwrap();
        assert_eq!(plan.evidence.len(), 1);
        assert_eq!(plan.evidence[0].purpose, Some(Purpose::Review));
        let report = p.store.report(p.task.id)?;
        let first = &report.attempts.first().unwrap().attempt;
        let last = &report.attempts.last().unwrap().attempt;
        assert_eq!(first.assignment.purpose, Some(purpose));
        assert_eq!(last.assignment.purpose, Some(Purpose::Review));
        assert_ne!(first.id, last.id);
        assert!(!last.assignment.writes_workspace);
    }
    Ok(())
}
