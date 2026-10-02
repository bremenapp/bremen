#![cfg(target_os = "macos")]
#[allow(dead_code)]
mod support;
use anyhow::{ensure, Result};
use serde_json::json;
use sha2::{Digest, Sha256};
use sitta_core::{orchestration as flow, *};
use std::{fs, process::Command};
use support::{Project, Provider, PROVIDERS};

const BAD: &str = "def greet(name):\n    return {'message': 'Hello, ' + name + '!'}\n";
const GOOD: &str = "def greet(name):\n    return {'message': 'Hello, ' + name.strip() + '!'}\n";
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
    cancel: bool,
    calls: usize,
    command: CommandRequest,
}
impl Host {
    fn new() -> Self {
        Self {
            allow: true,
            cancel: false,
            calls: 0,
            command: check(),
        }
    }
}
impl flow::Host for Host {
    fn command_permission(&mut self, request: &CommandRequest) -> Result<CommandPermission> {
        self.calls += 1;
        Ok(CommandPermission {
            policy_revision: "fixture".into(),
            allowed: self.allow && *request == self.command,
            reason: "independent fixture invocation".into(),
        })
    }
    fn command_stop(&mut self, command: &CommandRun) -> Result<CommandStop> {
        Ok(CommandStop { command_id: Some(command.id), external_writers_stopped: true,
            detail: "the independently fixed fixture check only imports the temporary API and creates no detached or remote work".into() })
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
fn setup(p: &mut Project) -> Result<(Vec<flow::Client>, Vec<ModelCapabilities>, Policy)> {
    let mut clients = Vec::new();
    let mut catalog = Vec::new();
    let mut policies = Vec::new();
    for provider_id in PROVIDERS {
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
                        window: o.bucket.window.clone(),
                        max_percent: 80.,
                        max_age_ms: 60_000,
                    })
                    .collect(),
            });
        }
        clients.push(flow::Client {
            provider: provider(provider_id),
            executable: client.executable,
        });
        catalog.extend(caps);
    }
    Ok((
        clients,
        catalog,
        Policy {
            revision: "fixture".into(),
            models: policies,
        },
    ))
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
        role: role.into(), function: None, fallback: None, alternatives: vec![], model: cap.model.clone(),
        effort: if which == Provider::Gemini { Effort::ModelDefined } else { Effort::Level("high".into()) },
        purpose, instructions: "Fix the API greeting so whitespace around a name is stripped, then verify independently.".into(), reason: "fixture model decision".into(),
    }
}
fn decision(action: flow::Action) -> String {
    serde_json::to_string(&flow::Decision {
        progress: Progress {
            completed: vec!["inspected API".into()],
            remaining: vec!["independent verification".into()],
            constraints: vec!["retain API response shape".into()],
        },
        action,
    })
    .unwrap()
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
        let (clients, catalog, policy) = setup(&mut p)?;
        let initial = request(&catalog, writer, "orchestrator", flow::Purpose::Work);
        let repair = request(&catalog, writer, "implementation", flow::Purpose::Work);
        let review = request(&catalog, reviewer, "verification", flow::Purpose::Review);
        p.store.start_workflow(p.task.id, initial)?;
        let mut host = Host::new();
        for contents in [BAD, GOOD] {
            response(
                &p,
                writer,
                &decision(flow::Action::Model {
                    request: review.clone(),
                }),
                Some(contents),
            )?;
            assert_eq!(
                flow::advance(
                    &mut p.store,
                    p.task.id,
                    &clients,
                    &catalog,
                    &policy,
                    &mut host
                )?,
                flow::Status::Advanced
            );
            p.reopen()?;
            response(
                &p,
                reviewer,
                &decision(flow::Action::Check {
                    commands: if contents == GOOD {
                        vec![check(), check()]
                    } else {
                        vec![check()]
                    },
                    on_failure: repair.clone(),
                }),
                None,
            )?;
            assert_eq!(
                flow::advance(
                    &mut p.store,
                    p.task.id,
                    &clients,
                    &catalog,
                    &policy,
                    &mut host
                )?,
                flow::Status::Advanced
            );
            p.reopen()?;
            let status = flow::advance(
                &mut p.store,
                p.task.id,
                &clients,
                &catalog,
                &policy,
                &mut host,
            )?;
            assert_eq!(
                status,
                if contents == GOOD {
                    flow::Status::Completed
                } else {
                    flow::Status::Advanced
                }
            );
            p.reopen()?;
        }
        assert_eq!(host.calls, 3);
        let report = p.store.report(p.task.id)?;
        assert_eq!(report.task.state, TaskState::Completed);
        assert_eq!(report.attempts.len(), 4);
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
            [true, false, true, false]
        );
        assert!(report.tokens.input_tokens.unwrap() > 0);
        assert_eq!(fs::read_to_string(p.workspace.join("api.py"))?, GOOD);
        assert!(!fs::read_to_string(source.join("api.py"))?.contains("strip"));
        let diff = p.store.git_diff(p.task.id)?;
        assert!(String::from_utf8_lossy(&diff.patch).contains("name.strip()"));
        let commands = p.store.commands(p.task.id)?;
        assert_eq!(commands[0].process.as_ref().unwrap().exit_code, Some(1));
        assert_eq!(commands[1].process.as_ref().unwrap().exit_code, Some(0));
        assert_eq!(commands[2].process.as_ref().unwrap().exit_code, Some(0));
    }
    Ok(())
}

#[test]
fn all_providers_can_complete_with_attributed_assessment_without_review_or_commands() -> Result<()>
{
    for provider in PROVIDERS {
        let mut p = Project::new()?;
        let (clients, catalog, policy) = setup(&mut p)?;
        let initial = request(&catalog, provider, "orchestrator", flow::Purpose::Work);
        p.store.start_workflow(p.task.id, initial)?;
        let assessment = Assessment {
            summary: "Updated the API example".into(),
            evidence: "Compared api.py with the requested greeting example; the dictionary shape and whitespace trimming match. This fixture exercises source inspection, not an API test.".into(),
            limitations: vec!["No executable or browser check was performed".into()],
        };
        response(
            &p,
            provider,
            &decision(flow::Action::Complete {
                assessment: assessment.clone(),
            }),
            Some(GOOD),
        )?;
        let mut host = Host::new();
        assert_eq!(
            flow::advance(
                &mut p.store,
                p.task.id,
                &clients,
                &catalog,
                &policy,
                &mut host
            )?,
            flow::Status::Advanced
        );
        assert_ne!(p.store.task(p.task.id)?.state, TaskState::Completed);
        p.reopen()?;
        assert_eq!(
            flow::advance(
                &mut p.store,
                p.task.id,
                &clients,
                &catalog,
                &policy,
                &mut host
            )?,
            flow::Status::Completed
        );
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
        let (clients, catalog, policy) = setup(&mut p)?;
        let initial = request(&catalog, provider, "orchestrator", flow::Purpose::Work);
        p.store.start_workflow(p.task.id, initial.clone())?;
        let mut host = Host::new();
        // Deliberately write inside the ignored cache; inherited Python settings
        // cannot turn this into a test that accidentally produces no output.
        host.command.args[2].push_str("; import pathlib; pathlib.Path('__pycache__').mkdir(exist_ok=True); pathlib.Path('__pycache__/fixture.cache').write_text('cached')");
        response(
            &p,
            provider,
            &decision(flow::Action::Check {
                commands: vec![host.command.clone()],
                on_failure: initial,
            }),
            Some(GOOD),
        )?;
        assert_eq!(
            flow::advance(
                &mut p.store,
                p.task.id,
                &clients,
                &catalog,
                &policy,
                &mut host
            )?,
            flow::Status::Advanced
        );
        assert_eq!(
            flow::advance(
                &mut p.store,
                p.task.id,
                &clients,
                &catalog,
                &policy,
                &mut host
            )?,
            flow::Status::Completed
        );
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
        let (clients, catalog, policy) = setup(&mut p)?;
        let initial = request(
            &catalog,
            Provider::Codex,
            "orchestrator",
            flow::Purpose::Work,
        );
        p.store.start_workflow(p.task.id, initial)?;
        response(
            &p,
            Provider::Codex,
            &decision(flow::Action::Complete {
                assessment: Assessment {
                    summary: "Edited source".into(),
                    evidence: "Compared api.py with the requested example".into(),
                    limitations: vec![],
                },
            }),
            Some(GOOD),
        )?;
        let mut host = Host::new();
        assert_eq!(
            flow::advance(
                &mut p.store,
                p.task.id,
                &clients,
                &catalog,
                &policy,
                &mut host
            )?,
            flow::Status::Advanced
        );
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
                let stop = CommandStop { command_id: Some(run.id()), external_writers_stopped: true, detail: "false has no background work".into() };
                assert_eq!(run.finish(&mut p.store, stop)?.outcome, Some(Outcome::Failed));
            }
            _ => db.execute_batch("CREATE TRIGGER reject_assessment BEFORE UPDATE ON orchestrations WHEN json_extract(NEW.data,'$.verification') IS NOT NULL BEGIN SELECT RAISE(FAIL,'injected completion save failure'); END;")?,
        }
        let result = flow::advance(
            &mut p.store,
            p.task.id,
            &clients,
            &catalog,
            &policy,
            &mut host,
        );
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
fn completed_decisions_use_team_context_and_partial_messages_cannot_dispatch() -> Result<()> {
    let mut p = Project::new()?;
    let team = p.store.default_team()?;
    let mut config = team.config;
    config.instructions = "TEAM-CONTEXT-MARKER".into();
    config.roles[0].instructions = "ROLE-CONTEXT-MARKER".into();
    let updated = p.store.update_team(team.reference, config)?;
    p.store.select_task_team(p.task.id, updated.reference.id)?;
    let (clients, catalog, policy) = setup(&mut p)?;
    let first = request(
        &catalog,
        Provider::Claude,
        "orchestrator",
        flow::Purpose::Work,
    );
    p.store.start_workflow(p.task.id, first)?;
    response(
        &p,
        Provider::Claude,
        &decision(flow::Action::Ask {
            question: "Which endpoint?".into(),
        }),
        None,
    )?;
    let mut host = Host::new();
    assert_eq!(
        flow::advance(
            &mut p.store,
            p.task.id,
            &clients,
            &catalog,
            &policy,
            &mut host
        )?,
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
        &decision(flow::Action::Ask {
            question: "Saved".into(),
        }),
        None,
    )?;
    flow::advance(
        &mut p.store,
        p.task.id,
        &clients,
        &catalog,
        &policy,
        &mut host,
    )?;
    assert!(fs::read_to_string(p.root.path().join("claude/submitted"))?
        .contains("Use the greeting endpoint"));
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
        let (clients, catalog, policy) = setup(&mut p)?;
        let first = request(
            &catalog,
            Provider::Codex,
            "orchestrator",
            flow::Purpose::Work,
        );
        p.store.start_workflow(p.task.id, first.clone())?;
        let text = match invalid {
            "empty-check" => decision(flow::Action::Check { commands: vec![], on_failure: first.clone() }),
            "empty-assessment" => decision(flow::Action::Complete { assessment: Assessment { summary: "Done".into(), evidence: " ".into(), limitations: vec![] } }),
            "unknown-role" => { let mut wrong = first; wrong.role = "unknown".into(); decision(flow::Action::Model { request: wrong }) },
            "forged-permission" => "{\"progress\":{\"completed\":[],\"remaining\":[],\"constraints\":[]},\"action\":{\"kind\":\"ask\",\"question\":\"ok\",\"permission\":true}}".into(),
            _ => "finished!".into(),
        };
        response(&p, Provider::Codex, &text, None)?;
        let mut host = Host::new();
        assert!(matches!(
            flow::advance(
                &mut p.store,
                p.task.id,
                &clients,
                &catalog,
                &policy,
                &mut host
            )?,
            flow::Status::Paused(_)
        ));
        assert_eq!(host.calls, 0);
        assert!(p.store.commands(p.task.id)?.is_empty());
        assert_ne!(p.store.task(p.task.id)?.state, TaskState::Completed);
    }
    let mut p = Project::new()?;
    let (clients, catalog, policy) = setup(&mut p)?;
    let first = request(
        &catalog,
        Provider::Codex,
        "orchestrator",
        flow::Purpose::Review,
    );
    p.store.start_workflow(p.task.id, first.clone())?;
    response(
        &p,
        Provider::Codex,
        &decision(flow::Action::Check {
            commands: vec![check()],
            on_failure: first,
        }),
        None,
    )?;
    let mut host = Host::new();
    assert_eq!(
        flow::advance(
            &mut p.store,
            p.task.id,
            &clients,
            &catalog,
            &policy,
            &mut host
        )?,
        flow::Status::Advanced
    );
    host.allow = false;
    assert!(matches!(
        flow::advance(
            &mut p.store,
            p.task.id,
            &clients,
            &catalog,
            &policy,
            &mut host
        )?,
        flow::Status::Paused(_)
    ));
    assert!(p.store.commands(p.task.id)?.is_empty());
    Ok(())
}

#[test]
fn only_proposed_configured_fallbacks_run_and_cancellation_never_falls_back() -> Result<()> {
    for mode in ["quota-high", "quota-event", "hold", "command"] {
        let mut p = Project::new()?;
        let (clients, catalog, policy) = setup(&mut p)?;
        let target = request(
            &catalog,
            Provider::Gemini,
            "orchestrator",
            flow::Purpose::Work,
        );
        let team = p.store.default_team()?;
        let mut config = team.config;
        config.fallbacks = vec![TeamFallback {
            id: "gemini".into(),
            model: target.model,
            effort: Preference::Sitta,
        }];
        let saved = p.store.update_team(team.reference, config)?;
        p.store.select_task_team(p.task.id, saved.reference.id)?;
        let mut first = request(
            &catalog,
            Provider::Codex,
            "orchestrator",
            flow::Purpose::Work,
        );
        first.alternatives = vec![flow::FallbackChoice {
            id: "gemini".into(),
            effort: Effort::ModelDefined,
            reason: "continue on the configured available Gemini fallback".into(),
        }];
        p.store.start_workflow(p.task.id, first.clone())?;
        p.mode(Provider::Codex, mode)?;
        response(
            &p,
            Provider::Gemini,
            &decision(flow::Action::Ask {
                question: "continued".into(),
            }),
            None,
        )?;
        let mut host = Host::new();
        host.cancel = mode == "hold";
        let status = flow::advance(
            &mut p.store,
            p.task.id,
            &clients,
            &catalog,
            &policy,
            &mut host,
        )?;
        if mode == "command" {
            assert!(matches!(status, flow::Status::Paused(_)));
            assert_eq!(p.store.report(p.task.id)?.attempts.len(), 1);
            assert_eq!(p.store.task(p.task.id)?.state, TaskState::Blocked);
        } else if mode == "hold" {
            assert_eq!(status, flow::Status::Interrupted);
            assert_eq!(p.store.report(p.task.id)?.attempts.len(), 1);
            assert!(p
                .store
                .replan_workflow(p.task.id, first.clone(), "retry")
                .is_err());
            p.reopen()?;
            assert_eq!(
                flow::advance(
                    &mut p.store,
                    p.task.id,
                    &clients,
                    &catalog,
                    &policy,
                    &mut host
                )?,
                flow::Status::Interrupted
            );
            p.store.resume_task(p.task.id)?;
            p.store
                .replan_workflow(p.task.id, first, "user explicitly resumed")?;
        } else {
            assert_eq!(status, flow::Status::AwaitingInput("continued".into()));
            let report = p.store.report(p.task.id)?;
            let last = &report.attempts.last().unwrap().attempt.assignment;
            assert_eq!(last.model.provider, "google");
            assert_eq!(
                last.team.as_ref().unwrap().fallback.as_deref(),
                Some("gemini")
            );
            if mode == "quota-event" {
                assert_eq!(report.attempts.len(), 2);
            }
        }
    }
    Ok(())
}

#[test]
fn stale_decisions_and_interrupted_command_dispatch_are_not_replayed() -> Result<()> {
    let mut p = Project::new()?;
    fs::write(p.workspace.join("api.py"), GOOD)?;
    let (clients, catalog, policy) = setup(&mut p)?;
    let review = request(
        &catalog,
        Provider::Codex,
        "orchestrator",
        flow::Purpose::Review,
    );
    p.store.start_workflow(p.task.id, review.clone())?;
    let proposal = decision(flow::Action::Check {
        commands: vec![check()],
        on_failure: review.clone(),
    });
    response(&p, Provider::Codex, &proposal, None)?;
    let mut host = Host::new();
    flow::advance(
        &mut p.store,
        p.task.id,
        &clients,
        &catalog,
        &policy,
        &mut host,
    )?;
    p.store
        .reconcile_workspace(p.task.id, Progress::default())?;
    assert!(flow::advance(
        &mut p.store,
        p.task.id,
        &clients,
        &catalog,
        &policy,
        &mut host
    )
    .is_err());
    assert_eq!(host.calls, 0);
    p.store
        .replan_workflow(p.task.id, review.clone(), "accept new checkpoint")?;
    flow::advance(
        &mut p.store,
        p.task.id,
        &clients,
        &catalog,
        &policy,
        &mut host,
    )?;
    let db = rusqlite::Connection::open(&p.db)?;
    db.execute_batch("CREATE TRIGGER reject_workflow_command BEFORE UPDATE ON orchestrations WHEN json_extract(NEW.data,'$.active.Command') IS NOT NULL BEGIN SELECT RAISE(FAIL,'injected workflow save failure'); END;")?;
    assert!(matches!(
        flow::advance(
            &mut p.store,
            p.task.id,
            &clients,
            &catalog,
            &policy,
            &mut host
        )?,
        flow::Status::Paused(_)
    ));
    db.execute_batch("DROP TRIGGER reject_workflow_command;")?;
    p.reopen()?;
    assert!(flow::advance(
        &mut p.store,
        p.task.id,
        &clients,
        &catalog,
        &policy,
        &mut host
    )
    .is_err());
    let runs = p.store.commands(p.task.id)?;
    assert_eq!(runs.len(), 1);
    let id = runs[0].id;
    sitta_core::commands::recover(
        &mut p.store,
        id,
        CommandStop {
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
        &decision(flow::Action::Ask {
            question: "replanned".into(),
        }),
        None,
    )?;
    assert_eq!(
        flow::advance(
            &mut p.store,
            p.task.id,
            &clients,
            &catalog,
            &policy,
            &mut host
        )?,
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
        let (clients, catalog, policy) = setup(&mut p)?;
        let review = request(&catalog, which, "orchestrator", flow::Purpose::Review);
        p.store.start_workflow(p.task.id, review)?;
        response(
            &p,
            which,
            &decision(flow::Action::Ask {
                question: "inspected".into(),
            }),
            Some(BAD),
        )?;
        let _ = flow::advance(
            &mut p.store,
            p.task.id,
            &clients,
            &catalog,
            &policy,
            &mut Host::new(),
        )?;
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
        fn command_permission(&mut self, request: &CommandRequest) -> Result<CommandPermission> {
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
        let (clients, catalog, policy) = setup(&mut p)?;
        let review = request(
            &catalog,
            Provider::Codex,
            "orchestrator",
            flow::Purpose::Review,
        );
        p.store.start_workflow(p.task.id, review.clone())?;
        response(
            &p,
            Provider::Codex,
            &decision(flow::Action::Check {
                commands: vec![check()],
                on_failure: review,
            }),
            None,
        )?;
        flow::advance(
            &mut p.store,
            p.task.id,
            &clients,
            &catalog,
            &policy,
            &mut Host::new(),
        )?;
        let mut host = RacingHost {
            db: p.db.clone(),
            task: p.task.id,
            replan,
        };
        assert!(matches!(
            flow::advance(
                &mut p.store,
                p.task.id,
                &clients,
                &catalog,
                &policy,
                &mut host
            )?,
            flow::Status::Paused(_)
        ));
        assert!(p.store.commands(p.task.id)?.is_empty());
    }
    Ok(())
}

#[test]
fn cancelled_command_with_unknown_cleanup_stays_blocked() -> Result<()> {
    struct UncertainHost;
    impl flow::Host for UncertainHost {
        fn command_permission(&mut self, request: &CommandRequest) -> Result<CommandPermission> {
            Host::new().command_permission(request)
        }
        fn command_stop(&mut self, command: &CommandRun) -> Result<CommandStop> {
            Ok(CommandStop {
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
    fs::write(p.workspace.join("api.py"), GOOD)?;
    let (clients, catalog, policy) = setup(&mut p)?;
    let review = request(
        &catalog,
        Provider::Codex,
        "orchestrator",
        flow::Purpose::Review,
    );
    p.store.start_workflow(p.task.id, review.clone())?;
    response(
        &p,
        Provider::Codex,
        &decision(flow::Action::Check {
            commands: vec![check()],
            on_failure: review.clone(),
        }),
        None,
    )?;
    flow::advance(
        &mut p.store,
        p.task.id,
        &clients,
        &catalog,
        &policy,
        &mut UncertainHost,
    )?;
    assert!(matches!(
        flow::advance(
            &mut p.store,
            p.task.id,
            &clients,
            &catalog,
            &policy,
            &mut UncertainHost
        )?,
        flow::Status::Paused(_)
    ));
    assert_eq!(p.store.task(p.task.id)?.state, TaskState::Blocked);
    assert!(p
        .store
        .replan_workflow(p.task.id, review, "cannot bypass cleanup")
        .is_err());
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
    db.execute_batch("DROP TABLE orchestrations; PRAGMA user_version=9;")?;
    p.reopen()?;
    let after: String = db.query_row(
        "SELECT data FROM checkpoints WHERE task_id=?1 ORDER BY id DESC LIMIT 1",
        [p.task.id],
        |r| r.get(0),
    )?;
    assert_eq!(before, after);
    assert_eq!(p.store.default_team()?.reference, team.reference);
    assert_eq!(p.store.task(p.task.id)?.team, Some(team.reference));
    assert!(p.store.workflow(p.task.id)?.is_none());
    assert!(p.store.report(p.task.id)?.attempts.is_empty());
    assert!(p.store.commands(p.task.id)?.is_empty());
    assert_eq!(
        db.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))?,
        11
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
        fn command_permission(&mut self, request: &CommandRequest) -> Result<CommandPermission> {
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
    let instructions = format!("Fix api.py so greet strips surrounding whitespace before greeting. Preserve the existing single-function shape and dictionary response. The independently authorized fixture command is {}. Have a fresh read-only verification session inspect the implementation and propose exactly this command; no other command is authorized. No clarification is needed.", serde_json::to_string(&check())?);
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
        revision: "orchestration-live-fixture".into(),
        models: vec![ModelPolicy {
            model: selected.model.clone(),
            allow_workspace_write: true,
            limits: discovery
                .observations()
                .iter()
                .map(|o| QuotaLimit {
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
    p.store.start_workflow(p.task.id, first)?;
    let clients = vec![flow::Client {
        provider: flow::Provider::Codex,
        executable: live.executable,
    }];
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
    println!(
        "completed: attempts={}, commands={}, tokens={:?}",
        report.attempts.len(),
        p.store.commands(p.task.id)?.len(),
        report.tokens
    );
    Ok(())
}

#[test]
fn fallback_receives_user_answer_and_failure_context() -> Result<()> {
    for failure in ["quota-high", "quota-event"] {
        let mut p = Project::new()?;
        let (clients, catalog, policy) = setup(&mut p)?;
        let fallback = request(
            &catalog,
            Provider::Claude,
            "orchestrator",
            flow::Purpose::Work,
        );
        let team = p.store.default_team()?;
        let mut config = team.config;
        config.fallbacks = vec![TeamFallback {
            id: "claude".into(),
            model: fallback.model.clone(),
            effort: Preference::Sitta,
        }];
        let saved = p.store.update_team(team.reference, config)?;
        p.store.select_task_team(p.task.id, saved.reference.id)?;
        let mut first = request(
            &catalog,
            Provider::Codex,
            "orchestrator",
            flow::Purpose::Work,
        );
        first.alternatives = vec![flow::FallbackChoice {
            id: "claude".into(),
            effort: fallback.effort,
            reason: "configured fallback".into(),
        }];
        p.store.start_workflow(p.task.id, first)?;
        response(
            &p,
            Provider::Codex,
            &decision(flow::Action::Ask {
                question: "Which endpoint should be changed?".into(),
            }),
            None,
        )?;
        let mut host = Host::new();
        assert!(matches!(
            flow::advance(
                &mut p.store,
                p.task.id,
                &clients,
                &catalog,
                &policy,
                &mut host
            )?,
            flow::Status::AwaitingInput(_)
        ));
        p.store.answer_workflow(
            p.task.id,
            "ANSWER-MARKER: change /v2/greeting only; leave /v1 unchanged",
        )?;
        p.mode(Provider::Codex, failure)?;
        response(
            &p,
            Provider::Claude,
            &decision(flow::Action::Ask {
                question: "continued".into(),
            }),
            None,
        )?;
        assert!(matches!(
            flow::advance(
                &mut p.store,
                p.task.id,
                &clients,
                &catalog,
                &policy,
                &mut host
            )?,
            flow::Status::AwaitingInput(_)
        ));
        let submitted: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(p.root.path().join("claude/submitted"))?)?;
        let prompt = submitted
            .pointer("/message/content/0/text")
            .unwrap()
            .as_str()
            .unwrap();
        let context: serde_json::Value =
            serde_json::from_str(prompt.split_once("Task data:\n").unwrap().1)?;
        let failures = context["candidate_failures"].as_array().unwrap();
        assert_eq!(failures.len(), 1);
        assert!(failures[0].as_str().unwrap().contains("fixture-model"));
        let feedback = context["feedback"].as_str().unwrap();
        assert!(feedback.contains("Which endpoint should be changed?"));
        assert!(
            feedback.contains("ANSWER-MARKER"),
            "fallback never received the user's answer"
        );
    }
    Ok(())
}

#[test]
fn crashed_check_returns_saved_signal_evidence_to_repair_model() -> Result<()> {
    let mut p = Project::new()?;
    fs::write(
        p.workspace.join("api.py"),
        "import os, signal\nos.kill(os.getpid(), signal.SIGKILL)\n",
    )?;
    let (clients, catalog, policy) = setup(&mut p)?;
    let review = request(
        &catalog,
        Provider::Codex,
        "orchestrator",
        flow::Purpose::Review,
    );
    let repair = request(
        &catalog,
        Provider::Claude,
        "implementation",
        flow::Purpose::Work,
    );
    p.store.start_workflow(p.task.id, review)?;
    response(
        &p,
        Provider::Codex,
        &decision(flow::Action::Check {
            commands: vec![check()],
            on_failure: repair,
        }),
        None,
    )?;
    let mut host = Host::new();
    assert_eq!(
        flow::advance(
            &mut p.store,
            p.task.id,
            &clients,
            &catalog,
            &policy,
            &mut host
        )?,
        flow::Status::Advanced
    );
    assert_eq!(
        flow::advance(
            &mut p.store,
            p.task.id,
            &clients,
            &catalog,
            &policy,
            &mut host
        )?,
        flow::Status::Advanced
    );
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
        &decision(flow::Action::Ask {
            question: "repaired".into(),
        }),
        Some(GOOD),
    )?;
    assert_eq!(
        flow::advance(
            &mut p.store,
            p.task.id,
            &clients,
            &catalog,
            &policy,
            &mut host
        )?,
        flow::Status::AwaitingInput("repaired".into())
    );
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
        fn command_permission(&mut self, _: &CommandRequest) -> Result<CommandPermission> {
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
        let (clients, catalog, policy) = setup(&mut p)?;
        let initial = request(
            &catalog,
            Provider::Codex,
            "orchestrator",
            flow::Purpose::Work,
        );
        p.store.start_workflow(p.task.id, initial.clone())?;
        let proposed = match action {
            "complete" => flow::Action::Complete {
                assessment: Assessment {
                    summary: "Updated example".into(),
                    evidence: "Inspected saved source".into(),
                    limitations: vec![],
                },
            },
            "check" => flow::Action::Check {
                commands: vec![check()],
                on_failure: initial.clone(),
            },
            "ask" => flow::Action::Ask {
                question: "Continue?".into(),
            },
            _ => flow::Action::Model {
                request: initial.clone(),
            },
        };
        response(&p, Provider::Codex, &decision(proposed), Some(GOOD))?;
        let mut host = Host::new();
        let status = flow::advance(
            &mut p.store,
            p.task.id,
            &clients,
            &catalog,
            &policy,
            &mut host,
        )?;
        assert!(matches!(
            status,
            flow::Status::Advanced | flow::Status::AwaitingInput(_)
        ));
        assert_eq!(
            flow::advance(
                &mut p.store,
                p.task.id,
                &clients,
                &catalog,
                &policy,
                &mut CancelTask
            )?,
            flow::Status::Interrupted
        );
        p.reopen()?;
        assert_eq!(p.store.task(p.task.id)?.state, TaskState::Interrupted);
        assert_eq!(p.store.report(p.task.id)?.attempts.len(), 1);
        assert!(p.store.commands(p.task.id)?.is_empty());
        assert!(p.store.workflow(p.task.id)?.unwrap().verification.is_none());
        assert_eq!(
            flow::advance(
                &mut p.store,
                p.task.id,
                &clients,
                &catalog,
                &policy,
                &mut host
            )?,
            flow::Status::Interrupted
        );
        p.store.resume_task(p.task.id)?;
        assert!(flow::advance(
            &mut p.store,
            p.task.id,
            &clients,
            &catalog,
            &policy,
            &mut host
        )
        .is_err());
        p.store
            .replan_workflow(p.task.id, initial, "user resumed with a new plan")?;
        assert!(p.store.workflow(p.task.id)?.unwrap().active.is_none());
    }
    Ok(())
}
