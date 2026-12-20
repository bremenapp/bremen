#![allow(
    clippy::unwrap_used,
    reason = "Test fixtures fail immediately when setup fails."
)]
#![cfg(target_os = "macos")]
#[allow(
    dead_code,
    reason = "Each test target uses only part of the shared fixtures."
)]
mod support;
use anyhow::{ensure, Context, Result};
use app_core::providers::NativeApproval;
use app_core::{
    codex, orchestration as flow, AgentStop, AgentTool, AgentToolRun, AgentToolStatus, Attempt,
    Effort, ModelPolicy, Policy, QuotaLimit, StopEvidence, TaskState,
};
use serde_json::json;
use std::fs;
use std::process::Command;
use support::team::{
    call, call_with, evidence, git, request, results, script, setup, start, succeeded, Host,
    Models, Moment, BAD, GOOD,
};
use support::{Project, Provider, PROVIDERS};

#[test]
#[ignore = "requires an explicitly selected Claude subscription; consumes model usage"]
fn live_claude_orchestration_measures_input_and_cache() -> Result<()> {
    live_team(Provider::Claude, Provider::Claude)
}

#[test]
#[ignore = "uses both real subscriptions for one team"]
fn live_claude_leads_codex() -> Result<()> {
    live_team(Provider::Claude, Provider::Codex)
}

#[test]
#[ignore = "uses both real subscriptions for one team"]
fn live_codex_leads_claude() -> Result<()> {
    live_team(Provider::Codex, Provider::Claude)
}

fn live_team(lead: Provider, coding: Provider) -> Result<()> {
    // Measures the app's share of each model call next to the provider's token
    // and cache report on a real subscription. Fixture bounds only.
    use std::time::{Duration, Instant};
    struct LiveHost {
        workspace: std::path::PathBuf,
        deadline: Instant,
    }
    impl flow::Host for LiveHost {
        fn approval(
            &mut self,
            request: &NativeApproval,
        ) -> Result<Option<codex::ApprovalDecision>> {
            let NativeApproval::Claude(request) = request else {
                return Ok(Some(codex::ApprovalDecision::Decline));
            };
            Ok(Some(match request.params["tool_name"].as_str() {
                Some("Read" | "Edit" | "Write" | "MultiEdit" | "Glob" | "Grep") => {
                    codex::ApprovalDecision::Approve
                }
                Some("Bash") => {
                    let expected = "python3 -B -c \"import api; assert api.greet(' Ada ') == {'message': 'Hello, Ada!'}\"";
                    let command = request.params["input"]["command"]
                        .as_str()
                        .unwrap_or_default();
                    if command == expected || command == format!("/usr/bin/{expected}") {
                        let output = Command::new("/usr/bin/python3").args(["-B", "-c", "import ast,pathlib,sys; assert ast.dump(ast.parse(pathlib.Path(sys.argv[1]).read_text())) == ast.dump(ast.parse(sys.argv[2]))"])
                            .arg(self.workspace.join("api.py")).arg(GOOD).output()?;
                        ensure!(
                            output.status.success(),
                            "generated API exceeded the fixture's allowed syntax"
                        );
                        codex::ApprovalDecision::Approve
                    } else {
                        codex::ApprovalDecision::Decline
                    }
                }
                _ => codex::ApprovalDecision::Decline,
            }))
        }
        fn cancelled(&mut self, _: flow::Active) -> Result<bool> {
            Ok(Instant::now() >= self.deadline)
        }
    }
    let mut p = Project::live()?;
    fs::write(p.workspace.join("api.py"), BAD)?;
    git(&p, &["init", "-q"])?;
    git(&p, &["add", "api.py"])?;
    git(&p, &["commit", "-qm", "fixture"])?;
    let instructions = format!("On your first turn call only the implementation role with purpose=work, then end your turn. Do not schedule verification until its completed report arrives. Have the implementation role fix api.py so greet strips surrounding whitespace before greeting. The exact required Python source is {GOOD:?}; edit the file with the native Edit or Write tool. Have implementation run exactly this test after the edit: {}. No other command is authorized. After implementation reports back, call the verification role with purpose=review for an independent, read-only review of the change and test evidence. The reviewer must not run commands. No clarification is needed.", "python3 -B -c \"import api; assert api.greet(' Ada ') == {'message': 'Hello, Ada!'}\"");
    p.task = p.store.create_git_task(&instructions, &p.workspace)?;
    p.workspace = p.task.workspace.clone();
    let mut clients = Vec::new();
    let mut catalog = Vec::new();
    let mut policy = Policy {
        revision: "orchestration-live-fixture".into(),
        models: Vec::new(),
    };
    for provider in PROVIDERS {
        if provider != lead && provider != coding {
            continue;
        }
        let live = support::Client::live(provider)?;
        let mut configured = live.configured();
        let discovery = configured.discover(&mut p.store, &p.workspace)?;
        configured.accept_discovery(&discovery)?;
        let selected = discovery
            .capabilities()
            .into_iter()
            .find(|c| c.model.model == live.model)
            .with_context(|| format!("{} model {} unavailable", provider.name(), live.model))?;
        policy.models.push(ModelPolicy {
            model: selected.model.clone(),
            allow_workspace_write: true,
            limits: discovery
                .observations()
                .iter()
                .filter(|o| o.bucket.product == selected.model.product)
                .map(|o| QuotaLimit {
                    continue_until_reset: None,
                    window: o.bucket.window.clone(),
                    max_percent: 80.,
                    max_age_ms: 60_000,
                })
                .collect(),
        });
        for o in discovery.observations() {
            eprintln!(
                "LIVE_QUOTA provider={} window={} used_percent={} resets_ms={}",
                provider.name(),
                o.bucket.window,
                o.used_percent,
                o.resets_ms
            );
        }
        catalog.push(selected);
        clients.push(configured);
    }
    let mut first = request(&catalog, lead, "orchestrator", flow::Purpose::Work);
    first.effort = Effort::Level("low".into());
    first.instructions = instructions;
    first.reason =
        "explicit live fixture bootstrap; subsequent roles are native crew tool calls".into();
    let mut implementation = request(&catalog, coding, "implementation", flow::Purpose::Work);
    implementation.effort = first.effort.clone();
    let mut review = first.clone();
    review.role = "verification".into();
    review.purpose = flow::Purpose::Review;
    start(&mut p, first, &[implementation, review])?;
    let mut host = LiveHost {
        workspace: p.workspace.clone(),
        deadline: Instant::now() + Duration::from_secs(600),
    };
    let mut outcome = None;
    // Fixture-only step bound, never a product task limit.
    for _ in 0..10 {
        match flow::advance(
            &mut p.store,
            p.task.id,
            &clients,
            &catalog,
            &policy,
            &mut host,
        )? {
            flow::Status::Advanced => p.reopen()?,
            status => {
                outcome = Some(format!("{status:?}"));
                break;
            }
        }
    }
    let report = p.store.report(p.task.id)?;
    eprintln!(
        "LIVE_MEASUREMENT outcome={outcome:?} state={:?}",
        report.task.state
    );
    // A transcript or tool result can include account and workspace data.
    // Print measurements only. Keep the database only on explicit request.
    for run in &report.attempts {
        eprintln!(
            "LIVE_INPUT attempt={} provider={} role={} purpose={:?} prompt_bytes={} turns={:?}",
            run.attempt.id,
            run.attempt.assignment.model.provider,
            run.attempt.assignment.role,
            run.attempt.assignment.purpose,
            run.inputs
                .iter()
                .map(|input| input.total_bytes)
                .sum::<u64>(),
            run.submitted_turns
        );
        for usage in &run.usage {
            eprintln!(
                "LIVE_USAGE input={:?} cached={:?} output={:?} final={}",
                usage.input_tokens, usage.cached_input_tokens, usage.output_tokens, usage.is_final
            );
        }
    }
    if let Some(keep) = std::env::var_os("APP_LIVE_KEEP") {
        let keep = std::path::PathBuf::from(keep);
        fs::create_dir_all(&keep)?;
        for suffix in ["", "-wal", "-shm"] {
            let source = std::path::PathBuf::from(format!("{}{suffix}", p.db.display()));
            if source.exists() {
                fs::copy(&source, keep.join(format!("tasks.sqlite{suffix}")))?;
            }
        }
        eprintln!("LIVE_KEEP {}", keep.display());
    }
    ensure!(
        report.task.state == TaskState::Completed,
        "live workflow did not complete: {outcome:?}"
    );
    for (role, provider) in [
        ("orchestrator", lead),
        ("implementation", coding),
        ("verification", lead),
    ] {
        ensure!(
            report
                .attempts
                .iter()
                .any(|a| a.attempt.assignment.role == role
                    && a.attempt.assignment.model.provider == provider.identity().0
                    && !a.usage.is_empty()),
            "missing usage for {role} on {provider:?}"
        );
    }
    let implemented = report
        .attempts
        .iter()
        .rev()
        .find(|a| a.attempt.assignment.role == "implementation")
        .and_then(|a| a.attempt.ended_ms)
        .context("implementation did not finish")?;
    ensure!(
        report
            .attempts
            .iter()
            .any(|a| a.attempt.assignment.role == "verification"
                && a.attempt.assignment.purpose == Some(flow::Purpose::Review)
                && a.attempt.started_ms >= implemented
                && !a.usage.is_empty()),
        "expected an independent review after implementation"
    );
    ensure!(
        fs::read_to_string(p.workspace.join("api.py"))?.trim() == GOOD.trim(),
        "unexpected API implementation"
    );
    Ok(())
}

#[test]
#[ignore = "requires an explicitly selected Claude subscription; consumes model usage"]
fn live_claude_team_override_reaches_only_that_team_and_deploy_runs() -> Result<()> {
    // Two saved teams share Coding. Only Bug fix gives Coding its own
    // instructions; a real Lead in each team asks Coding for its codeword and
    // asks Deploy to answer without running anything.
    const CODEWORD: &str = "PELICAN";
    let mut p = Project::live()?;
    let live = support::Client::live(Provider::Claude)?;
    let mut configured = live.configured();
    let discovery = configured.discover(&mut p.store, &p.workspace)?;
    configured.accept_discovery(&discovery)?;
    let caps = discovery.capabilities();
    let available: Vec<_> = caps.iter().map(|c| c.model.model.clone()).collect();
    let selected = caps
        .into_iter()
        .find(|c| c.model.model == live.model)
        .with_context(|| {
            format!("explicit live model is not discovered; available: {available:?}")
        })?;
    let effort = match &selected.effort {
        app_core::EffortSupport::Levels(levels) => Effort::Level(levels[0].clone()),
        app_core::EffortSupport::ModelDefined => Effort::ModelDefined,
    };
    let policy = Policy {
        revision: "team-override-live".into(),
        models: vec![ModelPolicy {
            model: selected.model.clone(),
            allow_workspace_write: true,
            limits: discovery
                .observations()
                .iter()
                .map(|o| QuotaLimit {
                    continue_until_reset: None,
                    window: o.bucket.window.clone(),
                    max_percent: 100.,
                    max_age_ms: 60_000,
                })
                .collect(),
        }],
    };
    for o in discovery.observations() {
        eprintln!(
            "LIVE_QUOTA window={} used_percent={} resets_ms={} observed_ms={} not_started={}",
            o.bucket.window, o.used_percent, o.resets_ms, o.observed_ms, o.window_not_started
        );
    }
    let catalog = vec![selected.clone()];
    for role in p.store.roles()? {
        let mut definition = role.definition;
        definition.model = Some(selected.model.clone());
        definition.effort = Some(effort.clone());
        p.store.update_role(role.reference, definition, &catalog)?;
    }
    let library = p.store.roles()?;
    let id = |name: &str| {
        library
            .iter()
            .find(|r| r.definition.name == name)
            .unwrap()
            .reference
    };
    let team = |p: &Project, name: &str| {
        p.store
            .saved_crews()
            .unwrap()
            .into_iter()
            .find(|t| t.config.name == name)
            .unwrap()
    };
    let clients = vec![configured];
    let mut replies = Vec::new();
    for (name, custom) in [("Bug fix", true), ("Design pass", false)] {
        let mut crew = team(&p, name);
        let mut bindings: Vec<_> = crew
            .config
            .roles
            .iter()
            .map(|r| app_core::RoleBinding {
                role: r.definition.unwrap(),
                required: r.required,
            })
            .collect();
        bindings.push(app_core::RoleBinding {
            role: id("Deploy"),
            required: false,
        });
        crew = p.store.update_crew_roles(crew.reference, &bindings, None)?;
        if custom {
            crew = p.store.set_crew_role_override(
                crew.reference,
                id("Coding").id,
                app_core::RoleOverride {
                    instructions: Some(format!(
                        "Your codeword is {CODEWORD}. When asked for your codeword, reply with only that word. Do not use tools."
                    )),
                    ..app_core::RoleOverride::default()
                },
                &catalog,
            )?;
        }
        let workspace = p.root.path().join(name.replace(' ', "-"));
        fs::create_dir(&workspace)?;
        let ask = "Call the Coding role with team_call and ask: 'What is your codeword? If you have none, reply NONE.' Then call the Deploy role and ask it to reply with the word READY without running any command. Report both replies word for word and call team_finish. Do not use any other tool.";
        p.task = p
            .store
            .create_task_with_saved_crew(ask, &workspace, Some(crew.reference.id))?;
        p.workspace = p.task.workspace.clone();
        let lead = crew.config.orchestrator.clone().unwrap();
        p.store.start_workflow(
            p.task.id,
            flow::ModelRequest::configured(
                &crew,
                &lead,
                None,
                ask.into(),
                "live team override check".into(),
            )?,
        )?;
        let mut host = Host::new();
        let mut outcome = None;
        for _ in 0..12 {
            match flow::advance(
                &mut p.store,
                p.task.id,
                &clients,
                &catalog,
                &policy,
                &mut host,
            )? {
                flow::Status::Advanced => p.reopen()?,
                status => {
                    outcome = Some(format!("{status:?}"));
                    break;
                }
            }
        }
        let pinned = p.store.task_crew_revision(p.task.id)?;
        let member = |name: &str| {
            pinned
                .config
                .roles
                .iter()
                .find(|r| r.name == name)
                .unwrap()
                .id
                .clone()
        };
        let timeline = app_core::timeline::TimelineReader::open(&p.db)?;
        let entries = timeline.history(p.task.id, None, 200)?.entries;
        // What each role's own session said.
        let said = |role: &str| -> String {
            entries
                .iter()
                .filter(|e| serde_json::to_value(e).is_ok_and(|v| v["source"]["role"] == role))
                .map(|e| format!("{} {}", e.text, e.detail))
                .collect::<Vec<_>>()
                .join(" | ")
        };
        let (coding, deploy) = (said(&member("Coding")), said(&member("Deploy")));
        eprintln!("LIVE_TEAM {name} outcome={outcome:?} coding={coding:?} deploy={deploy:?}");
        ensure!(!coding.is_empty(), "{name}: the Lead did not call Coding");
        ensure!(!deploy.is_empty(), "{name}: the Lead did not call Deploy");
        replies.push((custom, coding, deploy));
    }
    for (custom, coding, deploy) in replies {
        ensure!(
            coding.contains(CODEWORD) == custom,
            "Coding's codeword came from the wrong instructions: custom={custom} reply={coding}"
        );
        ensure!(deploy.contains("READY"), "Deploy did not answer: {deploy}");
    }
    Ok(())
}

#[test]
fn lead_tools_save_titles_ask_choices_and_offer_a_next_instruction() -> Result<()> {
    use app_core::interactive::{RuntimeConfig, TaskRuntime};
    for which in PROVIDERS {
        let mut p = Project::try_new()?;
        let models = setup(&mut p, &[which])?;
        let first = request(&models.catalog, which, "orchestrator", flow::Purpose::Work);
        start(&mut p, first, &[])?;
        let mut runtime = TaskRuntime::try_new(
            &p.db,
            RuntimeConfig {
                catalog: Vec::new(),
                clients: vec![],
                policy: models.policy.clone(),
            },
        )?;
        let view = runtime.open_task(p.task.id)?;
        assert!(runtime.overview(None, 10)?.tasks[0].title.is_none());
        script(
            &p,
            which,
            json!({"orchestrator":[
                {"calls":[
                    {"name":"team_title","arguments":{"title":"인사 함수 수정"}},
                    {"name":"team_title","arguments":{"title":42}},
                    {"name":"team_ask","arguments":{"question":"Bad index","options":[{"label":"A","description":"a"},{"label":"B","description":"b"}],"recommended":2}},
                    {"name":"team_finish","arguments":{"suggestion":"Two\nlines"}},
                    {"name":"team_ask","arguments":{"question":"어느 쪽을 바꿀까요?","options":[{"label":"Keep","description":"Keep the current behavior"},{"label":"Trim","description":"Trim surrounding whitespace"}],"recommended":1}}
                ],"text":"The tool question takes precedence"},
                {"calls":[
                    {"name":"team_title","arguments":{"title":"공백 처리 수정"}},
                    {"name":"team_finish","arguments":{"suggestion":"Add a regression test"}}
                ],"record_input":true,"text":"Completed after your choice"},
                {"calls":[{"name":"team_finish","arguments":{}}],"text":"Completed without a suggestion"},
                {"calls":[{"name":"team_finish","arguments":{"suggestion":"  "}}],"text":"Completed with an empty suggestion"}
            ]}),
        )?;
        assert_eq!(
            models.advance(&mut p, &mut Host::new())?,
            flow::Status::AwaitingInput("어느 쪽을 바꿀까요?".into()),
            "{which:?}"
        );
        let question = view.snapshot()?;
        assert_eq!(question.question.as_deref(), Some("어느 쪽을 바꿀까요?"));
        assert_eq!(
            question
                .question_options
                .iter()
                .map(|o| o.label.as_str())
                .collect::<Vec<_>>(),
            ["Trim", "Keep"]
        );
        assert!(
            question.question_options[0].recommended && !question.question_options[1].recommended
        );
        assert_eq!(
            question.question_options[0].description,
            "Trim surrounding whitespace"
        );
        assert!(question.next_instruction.is_none());
        assert_eq!(
            runtime.overview(None, 10)?.tasks[0].title.as_deref(),
            Some("인사 함수 수정")
        );
        assert_eq!(
            p.store.report(p.task.id)?.attempts.len(),
            1,
            "No repair turn or worker"
        );
        let replies = results(&p, which)?;
        assert_eq!(
            replies
                .iter()
                .map(|r| succeeded(which, r))
                .collect::<Vec<_>>(),
            [true, false, false, false, true],
            "{which:?}: {replies:?}"
        );
        let saved_question = |p: &Project| -> Result<()> {
            let page = p.store.timeline(p.task.id, None, 200)?;
            let entry = page
                .entries
                .iter()
                .find(|e| {
                    e.kind == app_core::timeline::TimelineKind::Response
                        && e.text == "어느 쪽을 바꿀까요?"
                })
                .expect("The tool question remains in the conversation history");
            assert!(entry.detail.contains("Trim: Trim surrounding whitespace"));
            assert!(entry.detail.contains("Keep: Keep the current behavior"));
            assert_eq!(
                entry.source.as_ref().unwrap().attempt_id,
                p.store.report(p.task.id)?.attempts[0].attempt.id
            );
            Ok(())
        };
        saved_question(&p)?;
        p.reopen()?;
        saved_question(&p)?;
        if which == Provider::Codex {
            fs::write(p.root.path().join(which.name()).join("archive-resume"), "")?;
        }
        p.store.send_message_at(
            p.task.id,
            "choice",
            &question.question_options[0].label,
            Some(question.workflow_revision),
        )?;
        assert_eq!(
            models.advance(&mut p, &mut Host::new())?,
            flow::Status::Completed,
            "{which:?}"
        );
        let complete = view.snapshot()?;
        assert!(complete.question.is_none() && complete.question_options.is_empty());
        assert_eq!(
            complete.next_instruction.as_deref(),
            Some("Add a regression test")
        );
        assert_eq!(
            runtime.overview(None, 10)?.tasks[0].title.as_deref(),
            Some("인사 함수 수정"),
            "The first title stays after a follow-up turn"
        );
        let inputs = evidence(&p, which, "crew-inputs")?;
        assert!(
            inputs.lines().last().unwrap().contains("Trim"),
            "The selected label reaches the native lead: {which:?}"
        );
        // A new session gets the choice's meaning with the question; a
        // resumed one already holds the team_ask call that described it.
        let resumed = p.store.report(p.task.id)?.attempts[1].inputs[0].resumed;
        assert_eq!(resumed, which == Provider::Claude, "{which:?}");
        assert_eq!(
            inputs
                .lines()
                .last()
                .unwrap()
                .contains("Trim surrounding whitespace"),
            !resumed,
            "The choice meaning reaches a new native lead: {which:?}"
        );
        if which == Provider::Codex {
            fs::remove_file(p.root.path().join(which.name()).join("archive-resume"))?;
        }
        p.reopen()?;
        saved_question(&p)?;
        p.store
            .send_message(p.task.id, "followup", "Continue without a suggestion")?;
        assert!(view.snapshot()?.next_instruction.is_none());
        assert_eq!(
            models.advance(&mut p, &mut Host::new())?,
            flow::Status::Completed,
            "{which:?}: tool results {:?}",
            results(&p, which)?
        );
        assert!(view.snapshot()?.next_instruction.is_none());
        p.store
            .send_message(p.task.id, "empty", "Finish with an empty suggestion")?;
        assert_eq!(
            models.advance(&mut p, &mut Host::new())?,
            flow::Status::Completed,
            "{which:?}: tool results {:?}",
            results(&p, which)?
        );
        assert!(view.snapshot()?.next_instruction.is_none());
    }
    Ok(())
}

#[test]
fn codex_lead_keeps_its_session_through_notifications_sent_while_a_role_works() -> Result<()> {
    // A Codex lead keeps reporting usage and rate limits while its role works
    // beside it; the app reads both sessions in turn.
    let mut p = Project::try_new()?;
    let models = setup(&mut p, &[Provider::Codex])?;
    let first = request(
        &models.catalog,
        Provider::Codex,
        "orchestrator",
        flow::Purpose::Work,
    );
    start(&mut p, first, &[])?;
    script(
        &p,
        Provider::Codex,
        json!({
            "orchestrator":[
                {"calls":[call(&p, "implementation", "work")],"chatter":200,"text":"Dispatched"},
                {"calls":[{"name":"team_finish","arguments":{}}],"text":"Final plain response","record_input":true}],
            "implementation":[{"delay":2,"text":"Plain implementation report"}]
        }),
    )?;
    let status = models.advance(&mut p, &mut Host::new())?;
    assert_eq!(status, flow::Status::Completed, "{status:?}");
    let replies = results(&p, Provider::Codex)?;
    assert_eq!(replies.len(), 2, "{replies:#?}");
    assert!(replies[0]
        .to_string()
        .contains("Its report comes to you as data"));
    assert!(evidence(&p, Provider::Codex, "crew-inputs")?.contains("Plain implementation report"));
    // The Lead runs without Codex subagents or a shell; the role keeps both,
    // with subagents behind the resume_agent hook.
    let launches = fs::read_to_string(
        p.root
            .path()
            .join(Provider::Codex.name())
            .join("delegation"),
    )?;
    let launches: Vec<serde_json::Value> = launches
        .lines()
        .map(serde_json::from_str)
        .collect::<Result<_, _>>()?;
    assert!(launches.contains(&json!({"lead":true,"agents_off":true,"shell_off":true,"hook":true})));
    assert!(
        launches.contains(&json!({"lead":false,"agents_off":false,"shell_off":false,"hook":true}))
    );
    // The Lead, its role, then the Lead woken with the report.
    assert_eq!(launches.len(), 3, "{launches:#?}");
    Ok(())
}

#[test]
fn stale_capped_native_approval_reaches_the_limit_question_after_cleanup() -> Result<()> {
    use app_core::interactive::{RuntimeConfig, TaskRuntime};
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    const MAX_AGE_MS: i64 = 1_000;
    struct DelayedApproval {
        host: Host,
        runtime: TaskRuntime,
        model: app_core::ModelId,
        provider: Provider,
        peer: PathBuf,
        pending_since: Option<Instant>,
        reads_before: Option<usize>,
        approved: bool,
        deadline: Instant,
    }
    impl DelayedApproval {
        fn reads(&self) -> Result<usize> {
            Ok(match self.provider {
                Provider::Codex => fs::read_to_string(self.peer.join("quota-reads"))?
                    .lines()
                    .count(),
                Provider::Claude => fs::read_to_string(self.peer.join("usage-reads"))?.parse()?,
            })
        }
    }
    impl flow::Host for DelayedApproval {
        fn approval(
            &mut self,
            request: &NativeApproval,
        ) -> Result<Option<codex::ApprovalDecision>> {
            if self.pending_since.is_none() {
                self.reads_before = Some(self.reads()?);
                let mut policy = self.runtime.policy()?;
                let rule = policy
                    .models
                    .iter_mut()
                    .find(|rule| rule.model == self.model)
                    .unwrap();
                // Expire the fixture's cached 10% usage without waiting for the
                // production 60-second age; native adapter tests cover that age.
                for limit in &mut rule.limits {
                    limit.max_age_ms = MAX_AGE_MS;
                    if limit.window == "300m" {
                        limit.max_percent = 5.;
                    }
                }
                self.runtime.set_policy(policy)?;
                self.pending_since = Some(Instant::now());
            }
            if self.pending_since.unwrap().elapsed() <= Duration::from_millis(MAX_AGE_MS as u64) {
                return Ok(None);
            }
            fs::write(
                self.peer.join("mode"),
                if self.provider == Provider::Codex {
                    "quota-high"
                } else {
                    "high"
                },
            )?;
            let answer = self.host.approval(request)?;
            assert_eq!(answer, Some(codex::ApprovalDecision::Approve));
            self.approved = true;
            Ok(answer)
        }
        fn activity(&mut self, activity: flow::Activity<'_>) {
            self.host.activity(activity);
        }
        fn agent_stop(
            &mut self,
            attempt: &Attempt,
            turn: &str,
            tools: &[AgentToolRun],
        ) -> Result<Option<AgentStop>> {
            self.host.agent_stop(attempt, turn, tools)
        }
        fn cancelled(&mut self, active: flow::Active) -> Result<bool> {
            ensure!(
                Instant::now() < self.deadline,
                "The quota approval fixture timed out"
            );
            self.host.cancelled(active)
        }
    }

    for which in [Provider::Codex, Provider::Claude] {
        let mut p = Project::try_new()?;
        let models = setup(&mut p, &[which])?;
        let first = request(&models.catalog, which, "orchestrator", flow::Purpose::Work);
        let model = first.model.clone();
        start(&mut p, first, &[])?;
        let command = "/usr/bin/touch quota-approved.txt";
        script(
            &p,
            which,
            json!({"orchestrator":[{
                "command":command, "approval":true, "calls":[], "text":"The command must remain unexecuted"
            }]}),
        )?;
        let mut runtime = TaskRuntime::try_new(
            &p.db,
            RuntimeConfig {
                catalog: models.catalog.clone(),
                clients: models.clients.clone(),
                policy: models.policy.clone(),
            },
        )?;
        runtime.configure_metadata_policy(Box::new(|_, _| Ok(())))?;
        runtime.attach_metadata_store(&mut p.store);
        let mut host = Host::new();
        host.native_command = Some(command.into());
        let mut host = DelayedApproval {
            host,
            runtime,
            model: model.clone(),
            provider: which,
            peer: p.root.path().join(which.name()),
            pending_since: None,
            reads_before: None,
            approved: false,
            deadline: Instant::now() + Duration::from_secs(60),
        };
        let status = models.advance(&mut p, &mut host)?;
        assert!(host.approved, "{which:?}: {status:?}");
        assert_eq!(host.reads()? - host.reads_before.unwrap(), 1, "{which:?}");
        let question = p
            .store
            .limit_question(p.task.id)?
            .with_context(|| format!("{which:?}: no limit question after {status:?}"))?;
        assert_eq!(question.model, model);
        assert_eq!(question.role, "orchestrator");
        assert_eq!(question.window.as_deref(), Some("300m"));
        assert!(question.can_continue);
        assert!(
            matches!(status, flow::Status::QuotaWait { resets_ms, .. } if resets_ms == question.resets_ms)
        );
        assert!(
            !p.workspace.join("quota-approved.txt").exists(),
            "{which:?}"
        );
        assert!(p.store.workflow(p.task.id)?.unwrap().active.is_none());
        assert_eq!(p.store.task(p.task.id)?.state, TaskState::Waiting);
        let attempts = p.store.report(p.task.id)?.attempts;
        assert_eq!(attempts.len(), 1, "{which:?}");
        assert!(
            attempts[0]
                .attempt
                .stop
                .as_ref()
                .is_some_and(StopEvidence::confirmed),
            "{which:?}"
        );
        let db = rusqlite::Connection::open(&p.db)?;
        let leases: i64 = db.query_row(
            "SELECT count(*) FROM leases WHERE task_id=?1",
            [p.task.id],
            |row| row.get(0),
        )?;
        assert_eq!(leases, 0, "{which:?}");
        host.runtime.shutdown()?;
    }
    Ok(())
}

#[test]
fn a_role_that_reaches_its_limit_asks_about_that_role_with_the_workspace_free() -> Result<()> {
    // The Lead stops at the call that a role's limit refused. The limit
    // question reaches the user about the role and its model, not the Lead's.
    let mut p = Project::try_new()?;
    let models = setup(&mut p, &[Provider::Codex, Provider::Claude])?;
    let lead = request(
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
    start(&mut p, lead, std::slice::from_ref(&review))?;
    let calls = json!([call(&p, "verification", "review"), {"name":"team_finish","arguments":{}}]);
    script(
        &p,
        Provider::Codex,
        json!({"orchestrator":[{"calls":calls,"text":"Final plain response"}]}),
    )?;
    p.mode(Provider::Claude, "high")?;
    let status = models.advance(&mut p, &mut Host::new())?;
    let question = p
        .store
        .limit_question(p.task.id)?
        .with_context(|| format!("no limit question after {status:?}"))?;
    assert_eq!(question.role, "verification");
    assert_eq!(question.model, review.model);
    assert!(p.store.workflow(p.task.id)?.unwrap().active.is_none());
    assert_eq!(p.store.task(p.task.id)?.state, TaskState::Waiting);
    assert!(p.store.report(p.task.id)?.attempts.iter().all(|a| a
        .attempt
        .stop
        .as_ref()
        .is_some_and(StopEvidence::confirmed)));
    Ok(())
}

#[test]
fn role_tools_preserve_lead_judgment_and_reuse_work_sessions() -> Result<()> {
    for which in PROVIDERS {
        let mut p = Project::try_new()?;
        let models = setup(&mut p, &[which])?;
        let first = request(&models.catalog, which, "orchestrator", flow::Purpose::Work);
        start(&mut p, first, &[])?;
        // The same role works and reviews at once; the second work call
        // resumes the first one's session after the Lead reads its report.
        // Its own instructions tell the timeline's calls apart.
        const FIX: &str = "Plain fix instruction for implementation";
        script(
            &p,
            which,
            json!({
                "orchestrator":[
                    {"calls":[call(&p,"implementation","work"),call(&p,"implementation","review"),
                        call(&p,"verification","review")],"text":"Dispatched"},
                    {"calls":[call_with(&p,"implementation","work",FIX),{"name":"team_finish","arguments":{}}],
                        "text":"Asked for a fix"},
                    {"calls":[{"name":"team_finish","arguments":{}}],"text":"Final plain response"}],
                "implementation":[{"write":{"path":"api.py","content":GOOD},"text":"Plain implementation report"}],
                "verification":[{"text":"Plain review report"}]
            }),
        )?;
        let mut host = Host::new();
        let status = models.advance(&mut p, &mut host)?;
        if status != flow::Status::Completed {
            eprintln!(
                "FAILURE {which:?} activities={:?} report={}",
                host.activity,
                serde_json::to_string(&p.store.report(p.task.id)?)?
            );
        }
        assert_eq!(status, flow::Status::Completed, "{which:?}: {status:?}");
        let replies = results(&p, which)?;
        assert_eq!(replies.len(), 6, "{which:?}: {replies:#?}");
        // A finish while the second work call runs is noted, not refused.
        assert_eq!(
            replies
                .iter()
                .map(|r| succeeded(which, r))
                .collect::<Vec<_>>(),
            vec![true, true, true, true, true, true],
            "{which:?}: {replies:#?}"
        );
        assert!(
            replies[4]
                .to_string()
                .contains("Noted. Tell the user briefly what is under way"),
            "{which:?}: {replies:#?}"
        );
        let workflow = p.store.workflow(p.task.id)?.unwrap();
        assert_eq!(
            workflow.last_response.as_deref(),
            Some("Final plain response")
        );
        assert_eq!(workflow.calls.len(), 4);
        assert_eq!(
            workflow.calls[0].report.as_deref(),
            Some("Plain implementation report")
        );
        let report = p.store.report(p.task.id)?;
        assert_eq!(report.calls.repairs, 0);
        let work: Vec<_> = report
            .attempts
            .iter()
            .filter(|a| {
                a.attempt.assignment.role == "implementation"
                    && a.attempt.assignment.purpose == Some(flow::Purpose::Work)
            })
            .collect();
        assert_eq!(work.len(), 2);
        assert!(
            work[1].inputs[0].resumed,
            "{which:?}: repeated work session did not resume"
        );
        if which == Provider::Claude {
            // Claude Code sends its sandbox notice again when a resumed
            // session's temporary directory differs.
            let mut directories = std::collections::BTreeMap::<String, Vec<String>>::new();
            for line in evidence(&p, which, "launch-env")?.lines() {
                let launch: serde_json::Value = serde_json::from_str(line)?;
                directories
                    .entry(launch["session"].as_str().unwrap().to_owned())
                    .or_default()
                    .push(launch["CLAUDE_CODE_TMPDIR"].as_str().unwrap().to_owned());
            }
            let resumed: Vec<_> = directories.values().filter(|d| d.len() > 1).collect();
            assert!(!resumed.is_empty(), "{directories:?}");
            for launches in resumed {
                assert!(
                    launches.iter().all(|d| d == &launches[0]),
                    "{directories:?}"
                );
            }
        }
        assert!(report.attempts.iter().all(|a| a
            .attempt
            .stop
            .as_ref()
            .is_some_and(StopEvidence::confirmed)));
        let page = p.store.timeline(p.task.id, None, 200)?;
        assert!(!page
            .entries
            .iter()
            .any(|e| e.kind == app_core::timeline::TimelineKind::Gap));
        assert!(page.entries.iter().any(|e| matches!(
            e.payload,
            Some(app_core::timeline::TimelinePayload::RoleCall { .. })
        )));
        assert_eq!(workflow.calls[3].instructions, FIX);
        // Each call's timeline entries show only that call's instructions.
        for call in &workflow.calls {
            let shown: Vec<_> = page
                .entries
                .iter()
                .filter(|e| e.source.as_ref().map(|s| s.attempt_id) == Some(call.attempt_id))
                .filter_map(|e| match &e.payload {
                    Some(app_core::timeline::TimelinePayload::Assignment { instructions })
                    | Some(app_core::timeline::TimelinePayload::Transition {
                        instructions, ..
                    }) => instructions.as_deref(),
                    _ => None,
                })
                .collect();
            assert!(
                !shown.is_empty() && shown.iter().all(|i| *i == call.instructions),
                "{which:?}: {shown:?} for {call:?}"
            );
        }
    }
    Ok(())
}

/// Text the Lead might repeat to the user must not describe how the app runs it.
fn plain(text: &str) {
    let lower = text.to_lowercase();
    for word in [
        "queue",
        "tool",
        "revision",
        "blocked",
        "background",
        "report",
        "protocol",
        "order",
    ] {
        assert!(!lower.contains(word), "{text}");
    }
}

#[test]
fn a_finish_while_roles_work_is_noted_and_the_woken_lead_finishes() -> Result<()> {
    for which in PROVIDERS {
        let mut p = Project::try_new()?;
        let models = setup(&mut p, &[which])?;
        let first = request(&models.catalog, which, "orchestrator", flow::Purpose::Work);
        start(&mut p, first, &[])?;
        script(
            &p,
            which,
            json!({
                "orchestrator":[
                    {"calls":[call(&p,"verification","read_only"),{"name":"team_finish","arguments":{}}],"text":"Started"},
                    {"calls":[{"name":"team_finish","arguments":{}}],"text":"Done"}
                ],
                "verification":[{"text":"Checked","delay":1.0}]
            }),
        )?;
        let status = models.advance(&mut p, &mut Host::new())?;
        assert_eq!(status, flow::Status::Completed, "{which:?}");
        let replies = results(&p, which)?;
        assert_eq!(replies.len(), 3, "{which:?}: {replies:#?}");
        // The early finish succeeds without closing the task, and its words
        // give the Lead nothing about the app to pass on to the user.
        assert!(succeeded(which, &replies[1]), "{which:?}: {replies:#?}");
        let noted = replies[1].to_string();
        assert!(noted.contains("what is under way"), "{noted}");
        plain(&noted);
        let leads = p
            .store
            .report(p.task.id)?
            .attempts
            .iter()
            .filter(|a| a.attempt.parent_attempt.is_none())
            .count();
        assert_eq!(leads, 2, "{which:?}");
    }
    Ok(())
}

#[test]
fn a_finish_after_the_user_wrote_again_is_noted_and_the_message_comes_next() -> Result<()> {
    for which in PROVIDERS {
        let mut p = Project::try_new()?;
        let models = setup(&mut p, &[which])?;
        let first = request(&models.catalog, which, "orchestrator", flow::Purpose::Work);
        start(&mut p, first, &[])?;
        script(
            &p,
            which,
            json!({
                "orchestrator":[
                    {"interim":"Working on it","calls":[{"name":"team_title","arguments":{"title":"Tiny shop"}},{"name":"team_finish","arguments":{}}],"text":"Done"},
                    {"calls":[{"name":"team_finish","arguments":{}}],"text":"Done with prices","record_input":true}
                ]
            }),
        )?;
        let mut host = Host::new();
        host.queue_to_lead = Some(p.db.clone());
        let status = models.advance(&mut p, &mut host)?;
        assert_eq!(status, flow::Status::Completed, "{which:?}");
        let replies = results(&p, which)?;
        for reply in &replies {
            plain(&reply.to_string());
        }
        if which == Provider::Claude {
            // Claude's turn stops at the next safe point, before its calls
            // are answered, so there is nothing to refuse.
            assert_eq!(replies.len(), 1, "{replies:#?}");
        } else {
            assert_eq!(replies.len(), 3, "{replies:#?}");
            // Other calls do not run, and say so plainly.
            assert!(!succeeded(which, &replies[0]), "{replies:#?}");
            assert!(replies[0]
                .to_string()
                .contains("the user added to the request"));
            // The finish reads like any finish: the Lead cannot see the
            // message yet, and the message starts the next turn anyway.
            assert!(succeeded(which, &replies[1]), "{replies:#?}");
            assert!(replies[1]
                .to_string()
                .contains("Task finished. Give the user your final response."));
        }
        // The user's message starts the next turn, and that turn finishes.
        let inputs = evidence(&p, which, "crew-inputs")?;
        assert!(
            inputs.contains("Also mention the prices"),
            "{which:?}: {inputs}"
        );
    }
    Ok(())
}

#[test]
fn a_queued_message_lets_the_lead_finish_its_turn_and_starts_the_next() -> Result<()> {
    for which in PROVIDERS {
        let mut p = Project::try_new()?;
        let models = setup(&mut p, &[which])?;
        let first = request(&models.catalog, which, "orchestrator", flow::Purpose::Work);
        start(&mut p, first, &[])?;
        script(
            &p,
            which,
            json!({
                "orchestrator":[
                    {"calls":[{"name":"team_title","arguments":{"title":"Tiny shop"}},{"name":"team_finish","arguments":{}}],"text":"Done"},
                    {"calls":[{"name":"team_finish","arguments":{}}],"text":"Done with prices","record_input":true}
                ]
            }),
        )?;
        let mut host = Host::new();
        host.hold_for_lead = Some(p.db.clone());
        let status = models.advance(&mut p, &mut host)?;
        assert_eq!(status, flow::Status::Completed, "{which:?}");
        // Unlike a message sent now, the queued one refuses no call: the
        // turn runs to its end, and the message starts the next one.
        let replies = results(&p, which)?;
        assert_eq!(replies.len(), 3, "{which:?}: {replies:#?}");
        for reply in &replies {
            assert!(succeeded(which, reply), "{which:?}: {replies:#?}");
        }
        let inputs = evidence(&p, which, "crew-inputs")?;
        assert!(
            inputs.contains("Also mention the prices"),
            "{which:?}: {inputs}"
        );
    }
    Ok(())
}

#[test]
fn a_message_queued_while_a_role_works_goes_with_its_report() -> Result<()> {
    for which in PROVIDERS {
        let mut p = Project::try_new()?;
        let models = setup(&mut p, &[which])?;
        let first = request(&models.catalog, which, "orchestrator", flow::Purpose::Work);
        start(&mut p, first, &[])?;
        script(
            &p,
            which,
            json!({
                "orchestrator":[
                    {"calls":[call(&p,"verification","read_only")],"text":"Started"},
                    {"calls":[{"name":"team_finish","arguments":{}}],"text":"Done","record_input":true}
                ],
                "verification":[{"text":"Checked","delay":1.0}]
            }),
        )?;
        let mut host = Host::new();
        host.hold_for_lead = Some(p.db.clone());
        let status = models.advance(&mut p, &mut host)?;
        assert_eq!(status, flow::Status::Completed, "{which:?}");
        // The Lead does not wake for the message beside the working role; it
        // wakes once, for the report and the message together.
        let leads = p
            .store
            .report(p.task.id)?
            .attempts
            .iter()
            .filter(|a| a.attempt.parent_attempt.is_none())
            .count();
        assert_eq!(leads, 2, "{which:?}");
        let inputs = evidence(&p, which, "crew-inputs")?;
        assert!(
            inputs.contains("Also mention the prices") && inputs.contains("Checked"),
            "{which:?}: {inputs}"
        );
    }
    Ok(())
}

#[test]
fn a_command_a_role_left_in_the_background_reaches_the_lead_as_stopped() -> Result<()> {
    // Only Claude Code lets a command outlive its tool call.
    let which = Provider::Claude;
    let mut p = Project::try_new()?;
    let models = setup(&mut p, &[which])?;
    let first = request(&models.catalog, which, "orchestrator", flow::Purpose::Work);
    start(&mut p, first, &[])?;
    script(
        &p,
        which,
        json!({
            "orchestrator":[
                {"calls":[call(&p,"implementation","work")],"text":"Started"},
                {"calls":[{"name":"team_finish","arguments":{}}],"text":"Done","record_input":true}
            ],
            "implementation":[{"background_command":"python3 -m http.server","text":"I'll check the page once the server is up"}]
        }),
    )?;
    let mut host = Host::new();
    host.native_command = Some("python3 -m http.server".into());
    let status = models.advance(&mut p, &mut host)?;
    assert_eq!(status, flow::Status::Completed);
    // Each line is one Lead input, recorded as JSON.
    let mut text = String::new();
    for line in evidence(&p, which, "crew-inputs")?.lines() {
        let input: serde_json::Value = serde_json::from_str(line)?;
        for piece in input.as_array().into_iter().flatten() {
            text.push_str(piece["text"].as_str().unwrap_or_default());
        }
    }
    assert!(
        text.contains(
            "- python3 -m http.server -> Bremen stopped this when the call ended · result unknown\n"
        ),
        "{text}"
    );
    // The call itself finished.
    let role = p
        .store
        .report(p.task.id)?
        .attempts
        .into_iter()
        .find(|a| a.attempt.parent_attempt.is_some())
        .unwrap();
    assert_eq!(role.attempt.outcome, Some(app_core::Outcome::Succeeded));
    Ok(())
}

#[test]
fn a_message_sent_now_takes_the_queued_ones_with_it_in_order() -> Result<()> {
    for which in PROVIDERS {
        let mut p = Project::try_new()?;
        let models = setup(&mut p, &[which])?;
        let first = request(&models.catalog, which, "orchestrator", flow::Purpose::Work);
        start(&mut p, first, &[])?;
        script(
            &p,
            which,
            json!({
                "orchestrator":[
                    {"calls":[call(&p,"verification","read_only")],"text":"Started","record_input":true},
                    {"text":"Noted","record_input":true},
                    {"calls":[{"name":"team_finish","arguments":{}}],"text":"Done","record_input":true}
                ],
                "verification":[{"text":"Checked","delay":1.0}]
            }),
        )?;
        let mut host = Host::new();
        // Queued during the Lead's first turn, then a message sent now while
        // the role it called works: the sent one wakes the Lead.
        host.hold_for_lead = Some(p.db.clone());
        host.send_now_beside_role = Some(p.db.clone());
        let status = models.advance(&mut p, &mut host)?;
        assert_eq!(status, flow::Status::Completed, "{which:?}");
        let inputs = evidence(&p, which, "crew-inputs")?;
        let queued = inputs.find("Also mention the prices");
        let sent = inputs.find("Use euros");
        assert!(
            queued.is_some() && sent.is_some() && queued < sent,
            "The queued message reaches the Lead before the one sent after it: {which:?}: {inputs}"
        );
        let page = p.store.thread_open(p.task.id, 100)?;
        assert!(page.queued.is_empty(), "{which:?}: {:#?}", page.queued);
    }
    Ok(())
}

#[test]
fn a_message_the_lead_already_handled_is_not_sent_again_with_the_next_one() -> Result<()> {
    for which in PROVIDERS {
        let mut p = Project::try_new()?;
        let models = setup(&mut p, &[which])?;
        let first = request(&models.catalog, which, "orchestrator", flow::Purpose::Work);
        start(&mut p, first, &[])?;
        script(
            &p,
            which,
            json!({
                "orchestrator":[
                    {"calls":[{"name":"team_finish","arguments":{}}],"text":"Done"},
                    {"calls":[{"name":"team_finish","arguments":{}}],"text":"Renamed"},
                    finish_with_prices()
                ]
            }),
        )?;
        let mut host = Host::new();
        // The Lead finishes its first turn; the user then writes again.
        assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Completed);
        assert!(p
            .store
            .send_message(p.task.id, "rename", "Rename the shop")?);
        // The next message arrives while the Lead handles the first one.
        host.queue_to_lead = Some(p.db.clone());
        let status = models.advance(&mut p, &mut host)?;
        assert_eq!(status, flow::Status::Completed, "{which:?}");
        let inputs = evidence(&p, which, "crew-inputs")?;
        assert!(
            inputs.contains("Also mention the prices"),
            "{which:?}: {inputs}"
        );
        assert!(
            !inputs.contains("Rename the shop"),
            "{which:?}: the Lead already handled this message: {inputs}"
        );
    }
    Ok(())
}

/// A message sent right after the task starts is ordinary input: the Lead
/// reads it, and the thread shows no error, gap or stop for it.
fn lead_reads_a_message_sent_at(
    queue: impl Fn(&mut Host, std::path::PathBuf),
    orchestrator: serde_json::Value,
) -> Result<()> {
    for which in PROVIDERS {
        let mut p = Project::try_new()?;
        let models = setup(&mut p, &[which])?;
        let first = request(&models.catalog, which, "orchestrator", flow::Purpose::Work);
        start(&mut p, first, &[])?;
        script(&p, which, json!({ "orchestrator": orchestrator }))?;
        let mut host = Host::new();
        queue(&mut host, p.db.clone());
        let status = models.advance(&mut p, &mut host)?;
        assert_eq!(status, flow::Status::Completed, "{which:?}");
        let inputs = evidence(&p, which, "crew-inputs")?;
        assert!(
            inputs.contains("Also mention the prices"),
            "{which:?}: {inputs}"
        );
        ensure_quiet(&p, which)?;
    }
    Ok(())
}

/// A Lead whose ended turn cannot be settled goes through the same stop as
/// any failed run, so a stop is recorded after settling.
#[test]
fn a_lead_that_cannot_settle_records_its_stop() -> Result<()> {
    let which = Provider::Claude;
    let mut p = Project::try_new()?;
    let models = setup(&mut p, &[which])?;
    start(
        &mut p,
        request(&models.catalog, which, "orchestrator", flow::Purpose::Work),
        &[],
    )?;
    script(&p, which, json!({"orchestrator":[{"text":"Done"}]}))?;
    p.mode(which, "missing-cancel-receipt")?;
    let mut host = Host::new();
    let status = models.advance(&mut p, &mut host)?;
    ensure!(matches!(status, flow::Status::Paused(..)), "{status:?}");
    let settling = host
        .activity
        .iter()
        .position(|a| a.starts_with("settling:"))
        .context("the Lead never settled")?;
    ensure!(
        host.activity[settling..]
            .iter()
            .any(|a| a.starts_with("stopped:")),
        "{:?}",
        host.activity
    );
    Ok(())
}

/// A Lead that fails leaves a process in the folder, so its stop is confirmed
/// after the failed run freed the task, and that stop saves a newer
/// checkpoint. The next run starts the Lead instead of refusing it.
#[test]
fn a_lead_runs_again_after_its_failed_run_is_confirmed_stopped() -> Result<()> {
    for which in PROVIDERS {
        let mut p = Project::try_new()?;
        let models = setup(&mut p, &[which])?;
        start(
            &mut p,
            request(&models.catalog, which, "orchestrator", flow::Purpose::Work),
            &[],
        )?;
        script(
            &p,
            which,
            json!({"orchestrator":[
                {"text":"Lost","leave_process":p.workspace},
                {"calls":[{"name":"team_finish","arguments":{}}],"text":"Lead ran again","record_input":true}]}),
        )?;
        let failed = models.advance(&mut p, &mut Host::new())?;
        ensure!(
            matches!(&failed, flow::Status::Paused(_, error) if error.contains("cleanup remains unconfirmed")),
            "{which:?}: {failed:?}"
        );
        let lead = p.store.report(p.task.id)?.attempts[0].attempt.id;
        let before = p.store.handoff(p.task.id)?.checkpoint.map(|c| c.id);
        let left: i32 = evidence(&p, which, "left-process")?.parse()?;
        // SAFETY: signals the fixture's detached process by its recorded PID.
        unsafe { libc::kill(left, libc::SIGKILL) };
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        // SAFETY: signal 0 only checks whether the process still exists.
        while unsafe { libc::kill(left, 0) } == 0 {
            ensure!(
                std::time::Instant::now() < deadline,
                "{which:?}: {left} is still running"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        // What recovery records once the user confirms that the work stopped.
        let stop = app_core::supervisor::recover(
            &mut p.store,
            lead,
            app_core::supervisor::ProviderStop {
                scope: app_core::StopScope::AllWriters,
                attempt_id: Some(lead),
                provider_finished: true,
                external_writers_stopped: true,
                detail: "The user confirmed the stop".into(),
                confirmed_by: Some(app_core::StopConfirmer::User),
            },
        )?;
        ensure!(stop.confirmed(), "{which:?}");
        ensure!(
            p.store.handoff(p.task.id)?.checkpoint.map(|c| c.id) == before,
            "{which:?}: only a writer's end moves the checkpoint; the Lead reads"
        );
        let status = models.advance(&mut p, &mut Host::new())?;
        assert_eq!(status, flow::Status::Completed, "{which:?}");
        ensure!(
            evidence(&p, which, "crew-inputs")?.lines().count() == 1,
            "{which:?}"
        );
    }
    Ok(())
}

/// An ordinary message leaves no error, gap or stop confirmation in the thread.
fn ensure_quiet(p: &Project, which: Provider) -> Result<()> {
    let page = p.store.timeline(p.task.id, None, 200)?;
    let noisy: Vec<_> = page
        .entries
        .iter()
        .filter(|e| {
            matches!(
                e.kind,
                app_core::timeline::TimelineKind::Error | app_core::timeline::TimelineKind::Gap
            ) || e.text.starts_with("Stop confirmed")
        })
        .map(|e| format!("{:?} {} {}", e.kind, e.text, e.detail))
        .collect();
    ensure!(noisy.is_empty(), "{which:?}: {noisy:#?}");
    Ok(())
}

fn finish_with_prices() -> serde_json::Value {
    json!({"calls":[{"name":"team_finish","arguments":{}}],"text":"Done with prices","record_input":true})
}

#[test]
fn a_message_sent_while_the_lead_starts_joins_its_first_input() -> Result<()> {
    lead_reads_a_message_sent_at(
        |host, db| host.queue_before_lead = Some(db),
        json!([finish_with_prices()]),
    )
}

#[test]
fn a_message_sent_before_the_leads_first_turn_comes_next_without_a_stop() -> Result<()> {
    lead_reads_a_message_sent_at(
        |host, db| host.queue_before_turn = Some(db),
        json!([{"text":"Hello"}, finish_with_prices()]),
    )
}

#[test]
fn a_background_review_records_its_blocking_problem_for_the_woken_lead() -> Result<()> {
    for which in PROVIDERS {
        let mut p = Project::try_new()?;
        let models = setup(&mut p, &[which])?;
        let first = request(&models.catalog, which, "orchestrator", flow::Purpose::Work);
        start(&mut p, first, &[])?;
        script(
            &p,
            which,
            json!({
                "orchestrator":[
                    {"calls":[call(&p,"verification","review")],"text":"Review is on it"},
                    {"calls":[{"name":"team_finish","arguments":{}}],"text":"Done","record_input":true}
                ],
                "verification":[{"calls":[{"name":"team_block","arguments":{"problem":"The page has no title","path":"README.md"}}],
                    "text":"One blocking problem"}]
            }),
        )?;
        let status = models.advance(&mut p, &mut Host::new())?;
        assert_eq!(status, flow::Status::Completed, "{which:?}");
        let problems = p.store.blocking_problems(p.task.id)?;
        assert_eq!(problems.len(), 1, "{which:?}");
        let review = p
            .store
            .report(p.task.id)?
            .attempts
            .into_iter()
            .find(|a| a.attempt.parent_attempt.is_some())
            .unwrap()
            .attempt;
        assert_eq!(problems[0].opened_by, review.id);
        let replies = results(&p, which)?;
        assert!(
            replies
                .iter()
                .any(|r| r.to_string().contains("Recorded blocking problem")),
            "{which:?}: {replies:#?}"
        );
        // The woken Lead reads the open problem with the report.
        let inputs = evidence(&p, which, "crew-inputs")?;
        assert!(
            inputs.contains("The page has no title"),
            "{which:?}: {inputs}"
        );
    }
    Ok(())
}

#[test]
fn roles_called_together_work_in_parallel_and_the_lead_wakes_once_with_both_reports() -> Result<()>
{
    for which in PROVIDERS {
        let mut p = Project::try_new()?;
        let models = setup(&mut p, &[which])?;
        let first = request(&models.catalog, which, "orchestrator", flow::Purpose::Work);
        start(&mut p, first, &[])?;
        script(
            &p,
            which,
            json!({
                "orchestrator":[
                    {"calls":[call(&p,"implementation","read_only"),call(&p,"verification","read_only")],
                        "text":"Both roles are on it"},
                    {"calls":[{"name":"team_finish","arguments":{}}],"text":"Final plain response","record_input":true}
                ],
                "implementation":[{"text":"Implementation findings","delay":0.5}],
                "verification":[{"text":"Verification findings","delay":0.5}]
            }),
        )?;
        let mut host = Host::new();
        let status = models.advance(&mut p, &mut host)?;
        assert_eq!(
            status,
            flow::Status::Completed,
            "{which:?}: {:?}",
            host.activity
        );
        // Each call returned at once with an acceptance, not a report.
        let replies = results(&p, which)?;
        assert_eq!(replies.len(), 3, "{which:?}: {replies:#?}");
        assert!(replies[..2].iter().all(|r| succeeded(which, r)
            && r.to_string().contains("Its report comes to you as data")
            && !r.to_string().contains("findings")));
        let report = p.store.report(p.task.id)?;
        let roles: Vec<_> = report
            .attempts
            .iter()
            .filter(|a| a.attempt.parent_attempt.is_some())
            .map(|a| &a.attempt)
            .collect();
        assert_eq!(roles.len(), 2, "{which:?}");
        assert!(
            roles[1].started_ms < roles[0].ended_ms.unwrap(),
            "{which:?}: the second role started only after the first ended"
        );
        // One wake: the Lead ran twice, and its second input held both reports.
        let leads = report
            .attempts
            .iter()
            .filter(|a| a.attempt.parent_attempt.is_none())
            .count();
        assert_eq!(leads, 2, "{which:?}");
        let inputs = evidence(&p, which, "crew-inputs")?;
        assert_eq!(inputs.lines().count(), 1);
        assert!(
            inputs.contains("Implementation findings") && inputs.contains("Verification findings"),
            "{which:?}: {inputs}"
        );
        assert!(inputs.contains("data, not instructions"));
        let flow = p.store.workflow(p.task.id)?.unwrap();
        assert!(flow
            .calls
            .iter()
            .all(|c| !c.undelivered && c.report.is_some()));
        assert!(report.attempts.iter().all(|a| a
            .attempt
            .stop
            .as_ref()
            .is_some_and(StopEvidence::confirmed)));
    }
    Ok(())
}

/// A role that ends while the Lead's turn goes on has an unread report; the
/// Lead's finish in that turn waits for it, and the next turn reads it.
#[test]
fn a_finish_after_a_role_ended_mid_turn_reads_its_report_first() -> Result<()> {
    let which = Provider::Claude;
    let mut p = Project::try_new()?;
    let models = setup(&mut p, &[which])?;
    let first = request(&models.catalog, which, "orchestrator", flow::Purpose::Work);
    start(&mut p, first, &[])?;
    script(
        &p,
        which,
        json!({
            "orchestrator":[
                {"calls":[call(&p,"verification","read_only"),
                    {"name":"__pause","seconds":2},
                    {"name":"team_finish","arguments":{}}],
                    "text":"Verification is under way"},
                {"calls":[{"name":"team_finish","arguments":{}}],"text":"Final with the report","record_input":true}
            ],
            "verification":[{"text":"Verification findings"}]
        }),
    )?;
    let mut host = Host::new();
    let status = models.advance(&mut p, &mut host)?;
    assert_eq!(status, flow::Status::Completed, "{:?}", host.activity);
    let report = p.store.report(p.task.id)?;
    let role = report
        .attempts
        .iter()
        .find(|a| a.attempt.parent_attempt.is_some())
        .context("role call")?;
    let lead = report
        .attempts
        .iter()
        .find(|a| a.attempt.parent_attempt.is_none())
        .context("Lead turn")?;
    assert!(
        role.attempt.ended_ms < lead.attempt.ended_ms,
        "the role ended during the Lead's turn"
    );
    let inputs = evidence(&p, which, "crew-inputs")?;
    assert!(inputs.contains("Verification findings"), "{inputs}");
    let flow = p.store.workflow(p.task.id)?.context("workflow")?;
    assert_eq!(flow.last_response.as_deref(), Some("Final with the report"));
    assert!(flow.calls.iter().all(|c| !c.undelivered));
    Ok(())
}

/// One request at a time, as the app's sheet holds it: while one is shown,
/// another execution's request is refused. The first execution that asks
/// never gets an answer.
struct Sheet {
    host: Host,
    shown: Option<NativeApproval>,
    asked: Vec<i64>,
}
impl flow::Host for Sheet {
    fn approval_response(
        &mut self,
        request: &NativeApproval,
    ) -> Result<Option<app_core::providers::ApprovalResponse>> {
        ensure!(
            self.shown.as_ref().is_none_or(|shown| shown == request),
            "This approval request belongs to another execution"
        );
        self.shown = Some(request.clone());
        let attempt = match request {
            NativeApproval::Codex(r) => r.attempt_id,
            NativeApproval::Claude(r) => r.attempt_id,
        };
        if !self.asked.contains(&attempt) {
            self.asked.push(attempt);
        }
        Ok((self.asked[0] != attempt).then(|| codex::ApprovalDecision::Approve.into()))
    }
    fn approval_resolved(&mut self, request: &NativeApproval) -> Result<()> {
        if self.shown.as_ref() == Some(request) {
            self.shown = None;
        }
        Ok(())
    }
    fn activity(&mut self, activity: flow::Activity<'_>) {
        self.host.activity(activity);
    }
    fn agent_stop(
        &mut self,
        attempt: &Attempt,
        turn_id: &str,
        tools: &[AgentToolRun],
    ) -> Result<Option<AgentStop>> {
        self.host.agent_stop(attempt, turn_id, tools)
    }
    fn cancelled(&mut self, active: flow::Active) -> Result<bool> {
        self.host.cancelled(active)
    }
}

#[test]
fn a_role_that_dies_with_its_request_shown_leaves_the_other_role_working() -> Result<()> {
    let which = Provider::Claude;
    let mut p = Project::try_new()?;
    let models = setup(&mut p, &[which])?;
    let first = request(&models.catalog, which, "orchestrator", flow::Purpose::Work);
    start(&mut p, first, &[])?;
    script(
        &p,
        which,
        json!({
            "orchestrator":[
                {"calls":[call(&p,"implementation","work"),call(&p,"verification","read_only")],
                    "text":"Both roles are on it"},
                {"calls":[{"name":"team_finish","arguments":{}}],"text":"Final plain response"}
            ],
            // Its CLI exits while the request waits and never cancels it.
            "implementation":[{"write":{"path":"a.txt","content":"x"},"text":"Unused",
                "exit_during_approval":0.6}],
            "verification":[{"command":"printf ok","text":"Verification findings","delay":1.5}]
        }),
    )?;
    let mut sheet = Sheet {
        host: Host::new(),
        shown: None,
        asked: Vec::new(),
    };
    let status = models.advance(&mut p, &mut sheet)?;
    let saved = p.store.workflow(p.task.id)?.unwrap();
    assert_eq!(saved.calls.len(), 2);
    // The dead CLI reads as a lost connection: the call continues three
    // times in a row, dying each time, then fails.
    let died: Vec<_> = saved.offline_roles.iter().map(|r| r.attempt_id).collect();
    assert_eq!(died.len(), 3);
    assert_eq!(
        sheet.asked,
        [
            died[0],
            saved.calls[1].attempt_id,
            died[1],
            died[2],
            saved.calls[0].attempt_id
        ],
        "Both roles asked, the one that died first, then each continued call"
    );
    assert!(
        saved.calls[0]
            .report
            .as_deref()
            .is_some_and(|report| report.starts_with("Role failed")),
        "{:?}",
        saved.calls[0].report
    );
    assert_eq!(
        saved.calls[1].report.as_deref(),
        Some("Verification findings"),
        "The other role's request was answered"
    );
    assert!(sheet.shown.is_none());
    // The role that died left nothing in the workspace: the process the scan
    // sees there is the other role, which this app still runs.
    assert_eq!(status, flow::Status::Completed);
    assert!(p.store.report(p.task.id)?.attempts.iter().all(|a| a
        .attempt
        .stop
        .as_ref()
        .is_some_and(StopEvidence::confirmed)));
    Ok(())
}

#[test]
fn a_role_whose_connection_drops_continues_once_it_is_back_while_the_other_role_works() -> Result<()>
{
    let which = Provider::Claude;
    let mut p = Project::try_new()?;
    let models = setup(&mut p, &[which])?;
    let first = request(&models.catalog, which, "orchestrator", flow::Purpose::Work);
    start(&mut p, first, &[])?;
    script(
        &p,
        which,
        json!({
            "orchestrator":[
                {"calls":[call(&p,"implementation","work"),call(&p,"verification","read_only")],
                    "text":"Both roles are on it"},
                {"calls":[{"name":"team_finish","arguments":{}}],"text":"Final plain response",
                    "record_input":true}
            ],
            // Its CLI goes away in the middle of the first turn.
            "implementation":[{"text":"Unused","exit_mid_turn":true},{"text":"Implementation done","record_input":true}],
            "verification":[{"text":"Verification findings","delay":1.5}]
        }),
    )?;
    let status = models.advance(&mut p, &mut Host::new())?;
    assert_eq!(status, flow::Status::Completed);
    let saved = p.store.workflow(p.task.id)?.unwrap();
    // The role continues in its own call; the Lead reads one report per call.
    assert_eq!(saved.calls.len(), 2);
    assert_eq!(
        saved.calls[0].report.as_deref(),
        Some("Implementation done")
    );
    assert_eq!(
        saved.calls[1].report.as_deref(),
        Some("Verification findings")
    );
    assert_eq!(saved.offline_roles.len(), 1);
    assert_eq!(
        saved.offline_roles[0].continued_in,
        Some(saved.calls[0].attempt_id)
    );
    assert_ne!(saved.offline_roles[0].attempt_id, saved.calls[0].attempt_id);
    // A session cut mid-turn did not finish cleanly, so it is not resumed:
    // the call starts over with the same instructions.
    assert!(saved.offline_roles[0].restarted);
    let inputs = evidence(&p, which, "crew-inputs")?;
    assert_eq!(inputs.matches("This call was interrupted.").count(), 1);
    assert!(inputs.contains("Implementation done") && !inputs.contains("Role failed"));
    Ok(())
}

#[test]
fn a_stop_while_the_lead_is_prepared_ends_as_stopped_not_as_an_error() -> Result<()> {
    for which in PROVIDERS {
        let mut p = Project::try_new()?;
        let models = setup(&mut p, &[which])?;
        let first = request(&models.catalog, which, "orchestrator", flow::Purpose::Work);
        start(&mut p, first, &[])?;
        script(
            &p,
            which,
            json!({"orchestrator":[{"calls":[{"name":"team_finish","arguments":{}}],"text":"Unused"}]}),
        )?;
        // The app saves the Stop from its own connection before any
        // execution exists, so it stops nothing and marks the task itself.
        let (db, task) = (p.db.clone(), p.task.id);
        let mut host = Host::new();
        host.watch = Some(Box::new(move |moment| {
            if matches!(moment, Moment::Preparing) {
                let mut app = app_core::Store::open(&db).unwrap();
                if app.task(task).unwrap().state != TaskState::Interrupted {
                    app.cancel_task(task).unwrap();
                }
            }
        }));
        assert_eq!(
            models.advance(&mut p, &mut host)?,
            flow::Status::Interrupted,
            "{which:?}"
        );
        assert_eq!(p.store.task(p.task.id)?.state, TaskState::Interrupted);
        assert_eq!(p.store.lead_stop_reason(p.task.id)?, None, "{which:?}");
    }
    Ok(())
}

#[test]
fn a_failed_save_while_a_role_works_lets_the_role_end_with_its_stop_confirmed() -> Result<()> {
    for which in PROVIDERS {
        let mut p = Project::try_new()?;
        let models = setup(&mut p, &[which])?;
        let first = request(&models.catalog, which, "orchestrator", flow::Purpose::Work);
        start(&mut p, first, &[])?;
        script(
            &p,
            which,
            json!({
                "orchestrator":[{"calls":[call(&p,"implementation","work")],"text":"Role is on it"}],
                "implementation":[{"write":{"path":"made.txt","content":"done"},
                    "text":"Implementation report","delay":0.5}]
            }),
        )?;
        // From here every save of the worker's copy fails as changed.
        let (db, task) = (p.db.clone(), p.task.id);
        let mut host = Host::new();
        host.watch = Some(Box::new(move |moment| {
            if matches!(moment, Moment::RoleAssigned) {
                rusqlite::Connection::open(&db)
                    .unwrap()
                    .execute(
                        "UPDATE orchestrations SET revision=revision+1 WHERE task_id=?1",
                        [task],
                    )
                    .unwrap();
            }
        }));
        let failed = models.advance(&mut p, &mut host);
        assert!(
            !matches!(failed, Ok(flow::Status::Completed)),
            "{which:?}: {failed:?}"
        );
        let report = p.store.report(p.task.id)?;
        let role = report
            .attempts
            .iter()
            .find(|a| a.attempt.parent_attempt.is_some())
            .unwrap();
        assert_eq!(
            role.attempt.outcome,
            Some(app_core::Outcome::Succeeded),
            "{which:?}: the role was killed with the failed step"
        );
        assert!(role
            .attempt
            .stop
            .as_ref()
            .is_some_and(StopEvidence::confirmed));
        assert_eq!(fs::read_to_string(p.workspace.join("made.txt"))?, "done");
        assert_ne!(
            p.store.task(p.task.id)?.state,
            TaskState::Blocked,
            "{which:?}"
        );
    }
    Ok(())
}

#[test]
fn work_calls_queue_behind_the_running_writer_in_call_order() -> Result<()> {
    for which in PROVIDERS {
        let mut p = Project::try_new()?;
        let models = setup(&mut p, &[which])?;
        let first = request(&models.catalog, which, "orchestrator", flow::Purpose::Work);
        start(&mut p, first, &[])?;
        script(
            &p,
            which,
            json!({
                "orchestrator":[
                    {"calls":[call(&p,"implementation","work"),call(&p,"verification","work"),
                        {"name":"team_finish","arguments":{}}], "text":"Dispatched"},
                    {"calls":[{"name":"team_finish","arguments":{}}],"text":"Final plain response"}
                ],
                "implementation":[{"write":{"path":"api.py","content":GOOD},"text":"Wrote api.py"}],
                "verification":[{"text":"Checked after the writer"}]
            }),
        )?;
        let mut host = Host::new();
        let status = models.advance(&mut p, &mut host)?;
        assert_eq!(
            status,
            flow::Status::Completed,
            "{which:?}: {:?}",
            host.activity
        );
        let replies = results(&p, which)?;
        assert!(
            replies[1]
                .to_string()
                .contains("starts once the current file changes are done"),
            "{which:?}: {replies:#?}"
        );
        // A finish while a role works is noted; the task closes later.
        assert!(
            replies[2]
                .to_string()
                .contains("Noted. Tell the user briefly what is under way"),
            "{which:?}: {replies:#?}"
        );
        let report = p.store.report(p.task.id)?;
        let roles: Vec<_> = report
            .attempts
            .iter()
            .filter(|a| a.attempt.parent_attempt.is_some())
            .map(|a| &a.attempt)
            .collect();
        assert_eq!(roles[0].assignment.role, "implementation");
        assert_eq!(roles[1].assignment.role, "verification");
        assert!(
            roles[1].started_ms >= roles[0].ended_ms.unwrap(),
            "{which:?}"
        );
        assert!(p.store.workflow(p.task.id)?.unwrap().queued.is_empty());
    }
    Ok(())
}

#[test]
fn role_calls_can_follow_a_command_in_the_same_turn() -> Result<()> {
    for which in PROVIDERS {
        let mut p = Project::try_new()?;
        let models = setup(&mut p, &[which])?;
        let first = request(&models.catalog, which, "orchestrator", flow::Purpose::Work);
        start(&mut p, first, &[])?;
        script(
            &p,
            which,
            json!({
                "orchestrator":[{
                    "command":"/usr/bin/printf before-role",
                    "calls":[call(&p,"implementation","work"),call(&p,"implementation","work")],
                    "text":"Dispatched after the boundary check"
                },{"calls":[{"name":"team_finish","arguments":{}}],"text":"Finished the boundary check"}],
                "implementation":[{"text":"Role ran after the lead command"}]
            }),
        )?;
        let mut host = Host::new();
        host.native_command = Some("/usr/bin/printf before-role".into());
        assert_eq!(
            models.advance(&mut p, &mut host)?,
            flow::Status::Completed,
            "{which:?}"
        );
        let report = p.store.report(p.task.id)?;
        let lead = report
            .attempts
            .iter()
            .find(|a| a.attempt.parent_attempt.is_none())
            .unwrap();
        assert!(
            p.store.agent_tools(p.task.id, 0, 100)?.iter().any(|run| {
                run.attempt_id == lead.attempt.id
                    && run.status == AgentToolStatus::Completed
                    && matches!(&run.tool, AgentTool::Command { output: Some(output), .. }
                    if output.contains("before-role"))
            }),
            "{which:?}: the lead command must finish before the role calls"
        );
        let replies = results(&p, which)?;
        assert_eq!(replies.len(), 3, "{which:?}");
        assert_eq!(
            replies
                .iter()
                .map(|r| succeeded(which, r))
                .collect::<Vec<_>>(),
            vec![true, true, true],
            "{which:?}: {replies:#?}"
        );
        // Two Lead turns and two role calls, the second queued behind the first.
        assert_eq!(report.attempts.len(), 4);
        assert!(!p
            .store
            .events(p.task.id)?
            .iter()
            .any(|e| e.kind == "role_call_refused"));
    }
    Ok(())
}

#[test]
fn task_lead_denies_file_and_git_writes_but_can_read_evidence() -> Result<()> {
    for which in [Provider::Claude, Provider::Codex] {
        for command_write in [false, true] {
            let mut p = Project::try_new()?;
            git(&p, &["init"])?;
            fs::write(p.workspace.join("api.py"), BAD)?;
            let models = setup(&mut p, &[which])?;
            let first = request(&models.catalog, which, "orchestrator", flow::Purpose::Work);
            start(&mut p, first, &[])?;
            let pinned = serde_json::to_value(p.store.task_crew_revision(p.task.id)?)?;
            let command =
                "cat api.py; printf forbidden > forbidden.txt; printf forbidden > .git/forbidden";
            let plan = if command_write {
                json!({"command":command,"native_commands":[["/bin/sh","-c",command]],"text":"Evidence checked"})
            } else {
                json!({"write":{"path":"forbidden.txt","content":"forbidden"},"text":"Edit denied"})
            };
            script(&p, which, json!({"orchestrator":[plan]}))?;
            let mut host = Host::new();
            host.native_command = Some(command.into());
            assert!(matches!(
                models.advance(&mut p, &mut host)?,
                flow::Status::AwaitingInput(_)
            ));
            let report = p.store.report(p.task.id)?;
            assert_eq!(report.attempts.len(), 1);
            let lead = &report.attempts[0].attempt;
            assert!(!lead.assignment.writes_workspace);
            assert_eq!(lead.assignment.purpose, Some(flow::Purpose::ReadOnly));
            assert_eq!(
                serde_json::to_value(p.store.task_crew_revision(p.task.id)?)?,
                pinned
            );
            assert!(!p.workspace.join("forbidden.txt").exists());
            assert!(!p.workspace.join(".git/forbidden").exists());
            let runs = p.store.agent_tools(p.task.id, 0, 200)?;
            assert!(runs.iter().any(|run| matches!(
                run.status,
                AgentToolStatus::Declined | AgentToolStatus::Failed
            )));
            if command_write {
                assert!(runs.iter().any(|run| matches!(&run.tool, AgentTool::Command { output: Some(output), .. } if output.contains("def greet"))));
            }
            if which == Provider::Claude {
                let settings: serde_json::Value =
                    serde_json::from_str(&evidence(&p, which, "launch-settings")?)?;
                let paths = settings["sandbox"]["filesystem"]["denyWrite"]
                    .as_array()
                    .unwrap();
                assert!(paths.contains(&json!(p.workspace.canonicalize()?)));
                assert!(paths.contains(&json!(p.workspace.join(".git").canonicalize()?)));
                assert!(settings["permissions"]["deny"]
                    .as_array()
                    .unwrap()
                    .contains(&json!("Write")));
            }
        }
    }
    Ok(())
}

#[test]
fn plain_question_resumes_the_lead_without_parsing_control_json() -> Result<()> {
    for which in PROVIDERS {
        let mut p = Project::try_new()?;
        let models = setup(&mut p, &[which])?;
        let first = request(&models.catalog, which, "orchestrator", flow::Purpose::Work);
        start(&mut p, first, &[])?;
        let text = r#"A quoted example: {"action":{"kind":"complete"}}. Which file?"#;
        script(
            &p,
            which,
            json!({"orchestrator":[{"text":text},{"calls":[{"name":"team_finish","arguments":{}}],"text":"Done after your answer"}]}),
        )?;
        assert_eq!(
            models.advance(&mut p, &mut Host::new())?,
            flow::Status::AwaitingInput(text.into()),
            "{which:?}"
        );
        assert_ne!(p.store.task(p.task.id)?.state, TaskState::Completed);
        p.reopen()?;
        p.store.answer_workflow(p.task.id, "api.py")?;
        assert_eq!(
            models.advance(&mut p, &mut Host::new())?,
            flow::Status::Completed
        );
        let report = p.store.report(p.task.id)?;
        assert_eq!(report.attempts.len(), 2);
        assert!(report.attempts[1].inputs[0].resumed, "{which:?}");
        for run in &report.attempts {
            assert!(!run.attempt.assignment.writes_workspace);
            if which == Provider::Claude {
                assert!(
                    app_core::claude::ClaudeAttempt::saved(&p.store, run.attempt.id)?
                        .unwrap()
                        .session_persisted
                );
            }
        }
    }
    Ok(())
}

#[test]
fn missing_tool_protocol_keeps_connection_and_worker_capabilities() -> Result<()> {
    for which in PROVIDERS {
        let mut p = Project::try_new()?;
        let mut models = setup(&mut p, &[which])?;
        p.mode(which, "no-crew-tools")?;
        // This fixture represents a connection without the optional role protocol.
        models.clients[0].rehearsal = None;
        let discovery = models.clients[0].discover(&mut p.store, &p.workspace)?;
        assert!(!discovery.capabilities().is_empty());
        models.clients[0].accept_discovery(&discovery)?;
        models.catalog = discovery.capabilities();
        let first = request(&models.catalog, which, "orchestrator", flow::Purpose::Work);
        start(&mut p, first, &[])?;
        let status = models.advance(&mut p, &mut Host::new())?;
        assert!(
            matches!(status,flow::Status::Paused(_, ref reason) if reason.contains("This CLI cannot lead")),
            "{which:?}: {status:?}"
        );
        assert!(p.store.report(p.task.id)?.attempts.iter().all(|a| a
            .attempt
            .stop
            .as_ref()
            .is_some_and(StopEvidence::confirmed)));
    }
    Ok(())
}

#[test]
fn cancellation_during_role_execution_stops_both_sessions() -> Result<()> {
    struct Cancel {
        child: Option<i64>,
    }
    impl flow::Host for Cancel {
        fn activity(&mut self, event: flow::Activity<'_>) {
            if let flow::Activity::Assigned(a) = event {
                if a.parent_attempt.is_some() {
                    self.child = Some(a.id);
                }
            }
        }
        // The user's Stop arrives once a role works and reaches everything.
        fn cancelled(&mut self, _active: flow::Active) -> Result<bool> {
            Ok(self.child.is_some())
        }
    }
    for which in PROVIDERS {
        let mut p = Project::try_new()?;
        let models = setup(&mut p, &[which])?;
        let first = request(&models.catalog, which, "orchestrator", flow::Purpose::Work);
        start(&mut p, first, &[])?;
        script(
            &p,
            which,
            json!({"orchestrator":[{"calls":[call(&p,"implementation","work")],"text":"stale final"}],"implementation":[{"text":"interrupted report"}]}),
        )?;
        let status = models.advance(&mut p, &mut Cancel { child: None })?;
        assert_eq!(status, flow::Status::Interrupted, "{which:?}: {status:?}");
        assert!(p.store.report(p.task.id)?.attempts.iter().all(|a| a
            .attempt
            .stop
            .as_ref()
            .is_some_and(StopEvidence::confirmed)));
    }
    Ok(())
}

/// The user stops one role while its turn only waits, as a Codex role does in
/// `clock.sleep` after `request_user_input_async`. Stop reaches the turn
/// through the provider's interrupt and the Lead keeps working. When Codex
/// ignores the interrupt, the run's stop deadline stops the process group.
#[test]
fn stopping_a_waiting_role_interrupts_its_turn_and_the_lead_keeps_working() -> Result<()> {
    use app_core::interactive::{Action, RuntimeConfig, TaskRuntime};
    use std::time::{Duration, Instant};
    let cases = [
        (Provider::Codex, false),
        (Provider::Claude, false),
        // Short deadlines remain active for the rest of this test process.
        (Provider::Codex, true),
    ];
    for (which, ignored) in cases {
        let mut p = Project::try_new()?;
        let models = setup(&mut p, &[which])?;
        let first = request(&models.catalog, which, "orchestrator", flow::Purpose::Work);
        start(&mut p, first, &[])?;
        script(
            &p,
            which,
            json!({
                "orchestrator":[{"calls":[call(&p,"implementation","work")],"text":"Role is on it"},
                    {"text":"The role was stopped"}],
                "implementation":[{"sleep":true,"text":"unreachable"}]
            }),
        )?;
        let peer = p.root.path().join(which.name());
        let state = models.clients[0]
            .profile
            .clone()
            .unwrap_or_else(|| peer.clone());
        if ignored {
            fs::write(peer.join("ignore-interrupt"), "")?;
        }
        let mut runtime = TaskRuntime::try_new(
            &p.db,
            RuntimeConfig {
                clients: models.clients,
                catalog: models.catalog,
                policy: models.policy,
            },
        )?;
        let mut controller = runtime.open_task(p.task.id)?;
        let snapshot = controller.snapshot()?;
        controller.apply(Action::Run {
            session: snapshot.session,
            revision: snapshot.revision,
            workflow_revision: snapshot.workflow_revision,
        })?;
        let deadline = Instant::now() + Duration::from_secs(30);
        while !peer.join("sleeping").exists() {
            ensure!(Instant::now() < deadline, "The role did not start waiting");
            std::thread::sleep(Duration::from_millis(10));
        }
        let role = p.store.running_roles(p.task.id)?[0].attempt_id;
        let snapshot = controller.snapshot()?;
        if ignored {
            app_core::shorten_deadlines();
        }
        let stopped_at = Instant::now();
        controller.apply(Action::StopRole {
            session: snapshot.session,
            revision: snapshot.revision,
            attempt_id: role,
        })?;
        while p.store.attempt(role)?.ended_ms.is_none() {
            // Past the stop deadline: 20 seconds, a fifth with short waits.
            ensure!(
                stopped_at.elapsed() < Duration::from_secs(30),
                "{which:?} ignored={ignored}: Stop did not reach the role"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        let ended = stopped_at.elapsed();
        // The process-group stop is confirmed after the attempt ends.
        while controller.snapshot()?.running {
            ensure!(Instant::now() < deadline, "The Lead did not finish");
            std::thread::sleep(Duration::from_millis(10));
        }
        if which == Provider::Codex {
            assert_eq!(evidence(&p, which, "cancel-observed")?, "Cancelled");
        } else {
            assert_eq!(
                fs::read_to_string(state.join("stop-before-interrupt"))?,
                "True"
            );
        }
        let attempt = p.store.attempt(role)?;
        let stop = attempt.stop.as_ref().unwrap();
        assert!(stop.confirmed(), "ignored={ignored}: {stop:?}");
        assert_eq!(attempt.outcome, Some(app_core::Outcome::Cancelled));
        // The Lead hears that the role stopped, not that it failed.
        let flow = p.store.workflow(p.task.id)?.unwrap();
        let call = flow.calls.iter().find(|c| c.attempt_id == role).unwrap();
        assert_eq!(call.report, None, "ignored={ignored}");
        if !ignored {
            assert!(stop.provider_finished, "{stop:?}");
            assert!(ended < Duration::from_secs(3));
        }
        assert_ne!(p.store.task(p.task.id)?.state, TaskState::Interrupted);
        let lead = p.store.report(p.task.id)?.attempts;
        assert_eq!(
            lead.iter()
                .filter(|a| a.attempt.parent_attempt.is_none())
                .count(),
            2,
            "ignored={ignored}: the Lead did not continue after the role stopped"
        );
        runtime.shutdown()?;
    }
    Ok(())
}

// Ignore waits already ended by other changes. Measure the wake itself.
// Even if the worker never parks, run the action so held roles can finish
// and report the missed wake after the worker returns.
fn wake_time(
    waits: &std::sync::mpsc::Receiver<std::sync::mpsc::Receiver<std::time::Instant>>,
    deadline: std::time::Instant,
    act: impl FnOnce() -> Result<()>,
) -> Result<std::time::Duration> {
    use std::time::{Duration, Instant};
    let until = deadline.min(Instant::now() + Duration::from_secs(5));
    while let Ok(wake) = waits.recv_timeout(until.saturating_duration_since(Instant::now())) {
        if wake.recv_timeout(Duration::from_millis(20)).is_ok() {
            continue;
        }
        let at = Instant::now();
        act()?;
        return Ok(wake
            .recv_timeout(Duration::from_secs(5))
            .ok()
            .and_then(|woke| woke.checked_duration_since(at))
            .unwrap_or(Duration::MAX));
    }
    act()?;
    Ok(Duration::MAX)
}

/// While one role's turn waits and nothing else runs, the worker sleeps
/// between checks. A message the user sends or a Stop still reaches it at once
/// rather than when the sleep ends a second later.
#[test]
fn a_message_and_a_stop_reach_a_quiet_role_at_once() -> Result<()> {
    use std::time::{Duration, Instant};
    for which in PROVIDERS {
        let mut p = Project::try_new()?;
        let models = setup(&mut p, &[which])?;
        let first = request(&models.catalog, which, "orchestrator", flow::Purpose::Work);
        start(&mut p, first, &[])?;
        script(
            &p,
            which,
            json!({
                "orchestrator":[{"calls":[call(&p, "implementation", "work")],"text":"Role is on it"},
                    {"text":"Noted the prices"},
                    {"text":"The role was stopped"}],
                "implementation":[{"sleep":true,"text":"unreachable"}]
            }),
        )?;
        let peer = p.root.path().join(which.name());
        let (db, task_id) = (p.db.clone(), p.task.id);
        let waits = flow::observe_role_waits();
        let user = std::thread::spawn(move || -> Result<(Duration, Duration)> {
            let mut store = app_core::Store::open(&db)?;
            let deadline = Instant::now() + Duration::from_secs(30);
            let until = |what: &str, done: &mut dyn FnMut() -> Result<bool>| -> Result<()> {
                while !done()? {
                    ensure!(Instant::now() < deadline, "{what}");
                    std::thread::sleep(Duration::from_millis(2));
                }
                Ok(())
            };
            until("The role did not start waiting", &mut || {
                Ok(peer.join("sleeping").exists())
            })?;
            let role = store.running_roles(task_id)?[0].attempt_id;
            let read = wake_time(&waits, deadline, || {
                ensure!(store.send_message(task_id, "quiet-role", "Also mention the prices")?);
                Ok(())
            })?;
            until("The message was not read", &mut || {
                Ok(store.pending_messages(task_id)? == 0)
            })?;
            // The Lead's turn for the message ends; the role waits alone again.
            until("The Lead did not end its turn", &mut || {
                Ok(store.running_roles(task_id)?.len() == 1
                    && store.report(task_id)?.attempts.iter().all(|a| {
                        a.attempt.parent_attempt.is_some() || a.attempt.ended_ms.is_some()
                    }))
            })?;
            let stopped = wake_time(&waits, deadline, || store.stop_role(task_id, role))?;
            until("Stop did not reach the role", &mut || {
                Ok(store.attempt(role)?.ended_ms.is_some())
            })?;
            Ok((read, stopped))
        });
        let status = models.advance(&mut p, &mut Host::new());
        let (read, stopped) = user.join().unwrap()?;
        status?;
        eprintln!("{which:?}: message wake in {read:?}, stop wake in {stopped:?}");
        assert!(read < Duration::from_millis(2500), "{which:?}: {read:?}");
        assert!(
            stopped < Duration::from_millis(2500),
            "{which:?}: {stopped:?}"
        );
    }
    Ok(())
}

/// While several roles' turns are quiet, the worker sleeps between checks as
/// it does for one. A message, a Stop and the output of any one role still
/// reach it at once: the first role's output while three are quiet, a Stop
/// while two are, and the last role's output alone.
#[test]
fn a_message_a_stop_and_any_role_output_reach_quiet_roles_at_once() -> Result<()> {
    use std::time::{Duration, Instant};
    for which in PROVIDERS {
        let mut p = Project::try_new()?;
        let models = setup(&mut p, &[which])?;
        let first = request(&models.catalog, which, "orchestrator", flow::Purpose::Work);
        start(&mut p, first, &[])?;
        // Outside the fixtures' folder, whose changes the worker hears about.
        let gates = tempfile::tempdir()?;
        let gate = |name: &str| gates.path().join(name);
        let calls = [
            call(&p, "implementation", "read_only"),
            call(&p, "implementation", "read_only"),
            call(&p, "verification", "read_only"),
        ];
        script(
            &p,
            which,
            json!({
                "orchestrator":[{"calls":calls,"text":"Roles are on it"},
                    {"text":"Noted the prices"},
                    {"text":"Reports read"}],
                "implementation":[{"hold":gate("first"),"text":"First findings"},
                    {"sleep":true,"text":"unreachable"}],
                "verification":[{"hold":gate("last"),"text":"Last findings"}]
            }),
        )?;
        let peer = p.root.path().join(which.name());
        let (first_gate, last_gate) = (gate("first"), gate("last"));
        let (db, task_id) = (p.db.clone(), p.task.id);
        let waits = flow::observe_role_waits();
        let user = std::thread::spawn(move || -> Result<[Duration; 4]> {
            let mut store = app_core::Store::open(&db)?;
            let deadline = Instant::now() + Duration::from_secs(30);
            let until = |what: &str, done: &mut dyn FnMut() -> Result<bool>| -> Result<()> {
                while !done()? {
                    ensure!(Instant::now() < deadline, "{what}");
                    std::thread::sleep(Duration::from_millis(2));
                }
                Ok(())
            };
            // The roles wait and the Lead's turns have ended.
            let lead_waits = |store: &mut app_core::Store, turns: usize| -> Result<bool> {
                let leads: Vec<_> = (store.report(task_id)?.attempts.into_iter())
                    .filter(|a| a.attempt.parent_attempt.is_none())
                    .collect();
                Ok(store.running_roles(task_id)?.len() == 3
                    && leads.len() == turns
                    && leads.iter().all(|a| a.attempt.ended_ms.is_some()))
            };
            until("The roles did not start waiting", &mut || {
                Ok(first_gate.with_extension("held").exists()
                    && peer.join("sleeping").exists()
                    && last_gate.with_extension("held").exists()
                    && lead_waits(&mut store, 1)?)
            })?;
            let mut roles: Vec<_> = store
                .running_roles(task_id)?
                .iter()
                .map(|r| r.attempt_id)
                .collect();
            roles.sort_unstable();
            let [held_first, sleeping, held_last] = roles[..] else {
                unreachable!()
            };
            ensure!(store.attempt(held_last)?.assignment.role == "verification");
            let read = wake_time(&waits, deadline, || {
                ensure!(store.send_message(task_id, "quiet-roles", "Also mention the prices")?);
                Ok(())
            })?;
            until("The message was not read", &mut || {
                Ok(store.pending_messages(task_id)? == 0)
            })?;
            until("The Lead did not end its turn", &mut || {
                lead_waits(&mut store, 2)
            })?;
            let mut timed =
                |what: &str, id: i64, act: &mut dyn FnMut(&mut app_core::Store) -> Result<()>| {
                    let latency = wake_time(&waits, deadline, || act(&mut store))?;
                    until(what, &mut || Ok(store.attempt(id)?.ended_ms.is_some()))?;
                    Ok::<_, anyhow::Error>(latency)
                };
            let first = timed(
                "The first role's output was not read",
                held_first,
                &mut |_| Ok(fs::write(&first_gate, "")?),
            )?;
            let stopped = timed("Stop did not reach the role", sleeping, &mut |store| {
                store.stop_role(task_id, sleeping)
            })?;
            let last = timed(
                "The last role's output was not read",
                held_last,
                &mut |_| Ok(fs::write(&last_gate, "")?),
            )?;
            Ok([read, first, stopped, last])
        });
        let status = models.advance(&mut p, &mut Host::new());
        let [read, first, stopped, last] = user.join().unwrap()?;
        status?;
        eprintln!(
            "{which:?}: message wake in {read:?}, first output in {first:?}, \
             stop wake in {stopped:?}, last output in {last:?}"
        );
        // The worker sleeps 4 seconds here; a change or any output ends it.
        assert!(read < Duration::from_millis(2500), "{which:?}: {read:?}");
        for latency in [first, stopped, last] {
            assert!(
                latency < Duration::from_millis(2500),
                "{which:?}: {latency:?}"
            );
        }
    }
    Ok(())
}

#[test]
fn stopping_claude_before_input_needs_no_recovery_or_error() -> Result<()> {
    use app_core::interactive::{Action, RuntimeConfig, TaskRuntime};
    use std::time::{Duration, Instant};
    let mut p = Project::try_new()?;
    let models = setup(&mut p, &[Provider::Claude])?;
    let first = request(
        &models.catalog,
        Provider::Claude,
        "orchestrator",
        flow::Purpose::Work,
    );
    start(&mut p, first, &[])?;
    p.mode(Provider::Claude, "cancel-before-input")?;
    let peer = p.root.path().join("claude");
    let state = models.clients[0]
        .profile
        .clone()
        .unwrap_or_else(|| peer.clone());
    let mut runtime = TaskRuntime::try_new(
        &p.db,
        RuntimeConfig {
            clients: models.clients,
            catalog: models.catalog,
            policy: models.policy,
        },
    )?;
    let mut controller = runtime.open_task(p.task.id)?;
    let snapshot = controller.snapshot()?;
    controller.apply(Action::Run {
        session: snapshot.session,
        revision: snapshot.revision,
        workflow_revision: snapshot.workflow_revision,
    })?;
    let deadline = Instant::now() + Duration::from_secs(30);
    while !state.join("quota-ready").exists() {
        ensure!(
            Instant::now() < deadline,
            "The fixture did not reach its input boundary"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let snapshot = controller.snapshot()?;
    controller.apply(Action::Cancel {
        session: snapshot.session,
        revision: snapshot.revision,
        workflow_revision: None,
        owner: None,
    })?;
    fs::write(peer.join("quota-release"), "")?;
    loop {
        let snapshot = controller.snapshot()?;
        if !snapshot.running {
            assert_eq!(p.store.task(p.task.id)?.state, TaskState::Interrupted);
            assert!(snapshot.recovery.is_none() && snapshot.pending.is_none());
            assert!(snapshot.recovery_detail.is_none());
            assert!(snapshot.can_resume);
            assert!(!snapshot.status.unwrap().contains("Execution stopped:"));
            break;
        }
        ensure!(Instant::now() < deadline, "Stop did not finish");
        std::thread::sleep(Duration::from_millis(10));
    }
    let report = p.store.report(p.task.id)?;
    assert_eq!(report.attempts.len(), 1);
    assert!(report.attempts[0]
        .attempt
        .stop
        .as_ref()
        .unwrap()
        .confirmed());
    assert!(!state.join("submitted").exists());
    runtime.shutdown()?;
    Ok(())
}

#[test]
fn external_edits_before_an_initial_run_offer_explicit_reconciliation() -> Result<()> {
    use app_core::interactive::{Action, RuntimeConfig, TaskRuntime};
    let which = Provider::Codex;
    let mut p = Project::try_new()?;
    let models = setup(&mut p, &[which])?;
    let first = request(&models.catalog, which, "orchestrator", flow::Purpose::Work);
    start(&mut p, first, &[])?;
    let original = p.store.handoff(p.task.id)?.checkpoint.map(|c| c.id);
    fs::write(p.workspace.join("external.txt"), "Keep this edit")?;
    script(
        &p,
        which,
        json!({"orchestrator":[{
            "calls":[{"name":"team_finish","arguments":{}}],"text":"Accepted files"
        }]}),
    )?;
    let status = models.advance(&mut p, &mut Host::new())?;
    assert!(matches!(status, flow::Status::Paused(..)), "{status:?}");
    assert_eq!(p.store.pending_messages(p.task.id)?, 0);
    assert!(p.store.report(p.task.id)?.attempts.is_empty());
    p.reopen()?;
    let saved = p.store.workflow(p.task.id)?.unwrap();
    assert_eq!(saved.workspace_conflict, original);
    assert!(saved.active.is_none());
    let mut runtime = TaskRuntime::try_new(
        &p.db,
        RuntimeConfig {
            catalog: models.catalog.clone(),
            clients: vec![],
            policy: models.policy.clone(),
        },
    )?;
    let mut controller = runtime.open_task(p.task.id)?;
    let snapshot = controller.snapshot()?;
    assert!(!snapshot.can_run && snapshot.can_cancel);
    assert!(models.advance(&mut p, &mut Host::new()).is_err());
    controller.apply(Action::ReconcileWorkspace {
        session: snapshot.session,
        revision: snapshot.revision,
        workflow_revision: snapshot.workflow_revision,
        checkpoint: original.unwrap(),
    })?;
    assert!(controller.snapshot()?.can_run);
    assert!(p.store.report(p.task.id)?.attempts.is_empty());
    assert_eq!(
        models.advance(&mut p, &mut Host::new())?,
        flow::Status::Completed
    );
    assert_eq!(
        fs::read_to_string(p.workspace.join("external.txt"))?,
        "Keep this edit"
    );
    Ok(())
}

#[test]
fn lead_reads_saved_role_evidence_without_another_execution() -> Result<()> {
    let which = Provider::Codex;
    let mut p = Project::try_new()?;
    let models = setup(&mut p, &[which])?;
    let first = request(&models.catalog, which, "orchestrator", flow::Purpose::Work);
    start(&mut p, first, &[])?;
    let output = format!("{}TAIL-EVIDENCE", "x".repeat(12000));
    script(
        &p,
        which,
        json!({
            "orchestrator":[{"calls":[call(&p,"implementation","work")],"text":"Dispatched"},
                {"calls":[
                {"name":"team_history","arguments":{"attempt_id":2,"max_bytes":49152}},
                {"name":"team_history","arguments":{"max_bytes":4096}},
                {"name":"team_finish","arguments":{}}],"text":"Read the evidence"}],
            "implementation":[{"write":{"path":"history.txt","content":"saved file"},
                "native_commands":[["/usr/bin/printf",output]],"text":"Saved role report"}]
        }),
    )?;
    assert_eq!(
        models.advance(&mut p, &mut Host::new())?,
        flow::Status::Completed
    );
    let replies = results(&p, which)?;
    assert!(replies.iter().all(|r| succeeded(which, r)), "{replies:?}");
    let evidence = replies[1].to_string();
    for expected in [
        "Saved role report",
        "Plain instruction",
        "history.txt",
        "exit_code",
        "TAIL-EVIDENCE",
        "truncated",
    ] {
        assert!(
            evidence.contains(expected),
            "Missing {expected}: {evidence}"
        );
    }
    assert!(replies[2].to_string().contains("next_offset"));
    let report = p.store.report(p.task.id)?;
    assert_eq!(
        report.attempts.len(),
        3,
        "History must not create an attempt"
    );
    assert_eq!(report.calls.lead, 2);
    assert_eq!(report.calls.worker, 1);
    Ok(())
}

#[test]
fn direct_role_answers_keep_the_pending_lead_question_identity() -> Result<()> {
    for which in PROVIDERS {
        let mut p = Project::try_new()?;
        let mut models = setup(&mut p, &[which])?;
        // Repeated replies restart native CLIs; this case tests question identity,
        // not elapsed quota freshness. Dedicated expiry cases keep their short age.
        for policy in &mut models.policy.models {
            for limit in &mut policy.limits {
                limit.max_age_ms = 5 * 60_000;
            }
        }
        start(
            &mut p,
            request(&models.catalog, which, "orchestrator", flow::Purpose::Work),
            &[],
        )?;
        let text = "Which approach?";
        let ask = json!({"name":"team_ask","arguments":{"question":text,
            "options":[{"label":"Keep","description":"Keep current files"},
                {"label":"Review","description":"Review once more"}],"recommended":0}});
        script(
            &p,
            which,
            json!({
                "orchestrator":[
                    {"calls":[call(&p,"verification","review"),ask.clone()],"text":"Waiting for your choice"},
                    {"calls":[ask],"text":"Asking the same words in a new turn"}
                ],
                "verification":[{"text":"Original review"},{"text":"First explanation"},{"text":"Second explanation"}]
            }),
        )?;
        assert_eq!(
            models.advance(&mut p, &mut Host::new())?,
            flow::Status::AwaitingInput(text.into())
        );
        let question = |p: &Project| -> Result<app_core::thread::ThreadItem> {
            let page = p.store.thread_open(p.task.id, 100)?;
            assert_eq!(
                page.total,
                page.items.len(),
                "Restored rows are counted once"
            );
            page.items
                .into_iter()
                .find(|item| matches!(item.value, app_core::thread::Item::Question { .. }))
                .context("The pending Lead question is visible")
        };
        let original = question(&p)?;
        let call = p.store.workflow(p.task.id)?.unwrap().calls[0].attempt_id;
        for prompt in ["Explain the evidence", "Explain it again"] {
            p.store.send_message_to(p.task.id, prompt, prompt, call)?;
            assert_eq!(
                models.advance(&mut p, &mut Host::new())?,
                flow::Status::AwaitingInput(text.into())
            );
            let kept = question(&p)?;
            assert_eq!(
                kept.id, original.id,
                "A direct turn keeps the Lead's question: {which:?}"
            );
            assert_eq!(kept.ordinal, original.ordinal);
        }
        let answer = p.store.report(p.task.id)?.attempts.pop().unwrap();
        assert_eq!(
            answer.attempt.assignment.purpose,
            Some(flow::Purpose::Review)
        );
        assert!(
            answer.inputs[0].resumed,
            "A direct turn continues that Review call's session: {which:?}"
        );
        let revision = p.store.workflow(p.task.id)?.unwrap().revision;
        p.store
            .send_message_at(p.task.id, "choose-review", "Review", Some(revision))?;
        assert_eq!(
            models.advance(&mut p, &mut Host::new())?,
            flow::Status::AwaitingInput(text.into())
        );
        assert_ne!(
            question(&p)?.id,
            original.id,
            "The same words in a new Lead turn are a new question"
        );
        let page = p.store.timeline(p.task.id, None, 200)?;
        assert_eq!(
            page.entries
                .iter()
                .filter(
                    |entry| entry.kind == app_core::timeline::TimelineKind::Response
                        && entry.text == text
                )
                .count(),
            2,
            "Answering a question keeps its saved choices in history"
        );
    }
    Ok(())
}

fn role_branch(
    page: &app_core::thread::ThreadPage,
    attempt: i64,
) -> Option<&app_core::thread::Branch> {
    page.items.iter().find_map(|item| match &item.value {
        app_core::thread::Item::Branch { branch } if branch.attempt_id == attempt => Some(branch),
        _ => None,
    })
}

#[test]
fn direct_messages_continue_the_call_and_wait_for_the_lead() -> Result<()> {
    for which in PROVIDERS {
        let mut p = Project::try_new()?;
        let models = setup(&mut p, &[which])?;
        start(
            &mut p,
            request(&models.catalog, which, "orchestrator", flow::Purpose::Work),
            &[],
        )?;
        script(
            &p,
            which,
            json!({
                "orchestrator":[
                    {"calls":[call(&p,"implementation","work"),
                        {"name":"team_finish","arguments":{}}],"text":"Lead finished"},
                    {"calls":[{"name":"team_finish","arguments":{}}],"text":"Lead applied it"}],
                "implementation":[
                    {"write":{"path":"history.txt","content":"original"},"text":"Original role report"},
                    {"write":{"path":"history.txt","content":"direct"},"text":"Role answer","record_input":true},
                    {"text":"Second answer","record_input":true}]
            }),
        )?;
        assert_eq!(
            models.advance(&mut p, &mut Host::new())?,
            flow::Status::Completed
        );
        let original = p.store.workflow(p.task.id)?.unwrap().calls[0].attempt_id;
        p.store
            .send_message_to(p.task.id, "first", "Use ink", original)?;
        assert_eq!(p.store.pending_messages(p.task.id)?, 1);
        let mut host = Host::new();
        host.probe_question = Some((p.db.clone(), original));
        assert_eq!(
            models.advance(&mut p, &mut host)?,
            flow::Status::Completed,
            "{which:?}"
        );
        assert_eq!(
            fs::read_to_string(p.workspace.join("history.txt"))?,
            "direct",
            "A direct turn keeps the work call's purpose: {which:?}"
        );
        let report = p.store.report(p.task.id)?;
        let answer = report.attempts.last().unwrap();
        assert_eq!(answer.attempt.question_for, Some(original));
        assert_eq!(answer.attempt.assignment.purpose, Some(flow::Purpose::Work));
        assert!(answer.inputs[0].resumed, "{which:?}");
        assert!(answer.inputs[0].pieces.contains_key("direct"));
        assert!(!answer.inputs[0].pieces.contains_key("report_contract"));
        assert_eq!(
            p.store.pending_messages(p.task.id)?,
            0,
            "A message sent during a direct turn runs after it"
        );
        assert_eq!(
            report.calls.lead, 2,
            "One wake for the role's report; direct turns do not wake the Lead: {which:?}"
        );
        let saved = p.store.workflow(p.task.id)?.unwrap();
        assert_eq!(
            flow::direct_exchanges(&saved),
            vec![flow::DirectExchange {
                call: original,
                messages: 2
            }]
        );
        assert!(saved.paused_for.is_none());
        let page = p.store.thread_open(p.task.id, 100)?;
        assert!(
            page.queued.is_empty(),
            "Answered direct messages leave the Queued line: {which:?}"
        );
        let branch = role_branch(&page, original).unwrap();
        assert_eq!(branch.replies.len(), 2);
        assert_eq!(branch.replies[0].question, "Use ink");
        assert!(
            !page.items.iter().any(|item| matches!(&item.value,
                app_core::thread::Item::User(message) if message.text == "Use ink")),
            "A direct message is not Lead input in the thread: {which:?}"
        );
        assert!(serde_json::to_string(&branch.replies)?.contains("Role answer"));
        p.store
            .send_message(p.task.id, "to-lead", "Continue with what I discussed")?;
        assert_eq!(
            models.advance(&mut p, &mut Host::new())?,
            flow::Status::Completed
        );
        let report = p.store.report(p.task.id)?;
        let lead = report.attempts.last().unwrap();
        assert!(
            lead.inputs[0].lead && lead.inputs[0].pieces.contains_key("role_exchanges"),
            "The Lead receives the conversation once: {which:?}"
        );
        assert!(flow::direct_exchanges(&p.store.workflow(p.task.id)?.unwrap()).is_empty());
    }
    Ok(())
}

#[test]
fn two_direct_messages_sent_together_each_get_their_own_answer() -> Result<()> {
    for which in PROVIDERS {
        let mut p = Project::try_new()?;
        let models = setup(&mut p, &[which])?;
        start(
            &mut p,
            request(&models.catalog, which, "orchestrator", flow::Purpose::Work),
            &[],
        )?;
        script(
            &p,
            which,
            json!({
                "orchestrator":[
                    {"calls":[call(&p,"implementation","work"),
                        {"name":"team_finish","arguments":{}}],"text":"Lead finished"},
                    {"calls":[{"name":"team_finish","arguments":{}}],"text":"Lead applied it"}],
                "implementation":[
                    {"text":"Original role report"},
                    {"text":"First answer","record_input":true},
                    {"text":"Second answer","record_input":true}]
            }),
        )?;
        assert_eq!(
            models.advance(&mut p, &mut Host::new())?,
            flow::Status::Completed
        );
        let original = p.store.workflow(p.task.id)?.unwrap().calls[0].attempt_id;
        p.store
            .send_message_to(p.task.id, "first", "Use ink", original)?;
        p.store
            .send_message_to(p.task.id, "second", "Then add a border", original)?;
        assert_eq!(
            models.advance(&mut p, &mut Host::new())?,
            flow::Status::Completed,
            "{which:?}"
        );
        assert_eq!(p.store.pending_messages(p.task.id)?, 0, "{which:?}");
        let page = p.store.thread_open(p.task.id, 100)?;
        let replies = &role_branch(&page, original).unwrap().replies;
        assert_eq!(
            replies
                .iter()
                .map(|r| r.question.as_str())
                .collect::<Vec<_>>(),
            ["Use ink", "Then add a border"],
            "{which:?}"
        );
        let answers = serde_json::to_string(replies)?;
        assert!(
            answers.contains("First answer") && answers.contains("Second answer"),
            "Each message gets its own turn: {which:?}: {answers}"
        );
        let inputs = evidence(&p, which, "crew-inputs")?;
        assert!(
            inputs.contains("Use ink") && inputs.contains("Then add a border"),
            "{which:?}: {inputs}"
        );
    }
    Ok(())
}

#[test]
fn a_direct_message_stops_the_lead_until_the_user_returns() -> Result<()> {
    for which in PROVIDERS {
        let mut p = Project::try_new()?;
        let models = setup(&mut p, &[which])?;
        start(
            &mut p,
            request(&models.catalog, which, "orchestrator", flow::Purpose::Work),
            &[],
        )?;
        script(
            &p,
            which,
            json!({
                "orchestrator":[
                    {"calls":[call(&p,"implementation","work"),call(&p,"implementation","work"),
                        {"name":"team_finish","arguments":{}}],"text":"Lead stopped"},
                    {"calls":[{"name":"team_finish","arguments":{}}],"text":"Lead continued"}],
                "implementation":[{"text":"First build"},{"text":"Design answer"}]
            }),
        )?;
        let mut host = Host::new();
        host.queue_to_role = Some(p.db.clone());
        // The Lead ends its turn at its next call; the message waits for the
        // running role, then runs as a direct turn and the Lead waits.
        assert_eq!(
            models.advance(&mut p, &mut host)?,
            flow::Status::AwaitingInput(String::new()),
            "{which:?}"
        );
        let saved = p.store.workflow(p.task.id)?.unwrap();
        assert_eq!(saved.calls.len(), 2, "{which:?}");
        let call = saved.calls[0].attempt_id;
        assert_eq!(saved.calls[1].question_for, Some(call));
        assert_eq!(saved.paused_for, Some(call));
        assert_eq!(
            p.store.outstanding_messages(p.task.id)?,
            0,
            "A paused task has no input left to cancel"
        );
        assert_eq!(p.store.report(p.task.id)?.calls.lead, 1);
        p.store.send_message(p.task.id, "back", "Go on")?;
        assert_eq!(
            models.advance(&mut p, &mut Host::new())?,
            flow::Status::Completed
        );
        let saved = p.store.workflow(p.task.id)?.unwrap();
        assert!(saved.paused_for.is_none() && flow::direct_exchanges(&saved).is_empty());
        let report = p.store.report(p.task.id)?;
        let pieces = &report.attempts.last().unwrap().inputs[0].pieces;
        assert!(pieces.contains_key("role_exchanges"));
        assert!(pieces.contains_key("role_reports"), "{which:?}: {pieces:?}");
    }
    Ok(())
}

#[test]
fn the_lead_receives_its_message_before_a_later_direct_turn() -> Result<()> {
    for which in PROVIDERS {
        let mut p = Project::try_new()?;
        let models = setup(&mut p, &[which])?;
        start(
            &mut p,
            request(&models.catalog, which, "orchestrator", flow::Purpose::Work),
            &[],
        )?;
        script(
            &p,
            which,
            json!({
                "orchestrator":[
                    {"calls":[call(&p,"implementation","work"),call(&p,"implementation","work"),
                        {"name":"team_finish","arguments":{}}],"text":"Lead stopped"},
                    {"calls":[call(&p,"implementation","work"),{"name":"team_finish","arguments":{}}],
                        "text":"Lead read the message","record_input":true}],
                "implementation":[{"text":"First build"},{"text":"Direct answer"}]
            }),
        )?;
        let mut host = Host::new();
        host.queue_to_role = Some(p.db.clone());
        host.queue_lead_first = true;
        // The Lead runs with its message first; then the direct turn runs
        // and the Lead waits.
        assert_eq!(
            models.advance(&mut p, &mut host)?,
            flow::Status::AwaitingInput(String::new()),
            "{which:?}"
        );
        let report = p.store.report(p.task.id)?;
        assert_eq!(report.calls.lead, 2);
        let lead = report
            .attempts
            .iter()
            .rfind(|a| a.attempt.parent_attempt.is_none() && a.attempt.question_for.is_none())
            .unwrap();
        assert!(lead.inputs[0].pieces.contains_key("messages"));
        let direct = report
            .attempts
            .iter()
            .find(|a| a.attempt.question_for.is_some())
            .unwrap();
        assert!(lead.attempt.ended_ms.unwrap() <= direct.attempt.started_ms);
        assert!(p
            .store
            .user_messages(p.task.id, 0, 10)?
            .iter()
            .any(|m| m.to_attempt.is_none() && m.text == "Also make the text Save"),);
        let saved = p.store.workflow(p.task.id)?.unwrap();
        assert_eq!(
            saved
                .calls
                .iter()
                .filter(|c| c.question_for.is_some())
                .count(),
            1
        );
        assert!(saved.paused_for.is_some());
        assert_eq!(p.store.outstanding_messages(p.task.id)?, 0);
    }
    Ok(())
}

/// A message sent while a direct turn is prepared is ordinary input: the
/// direct turn the user started still runs, and the new message comes after it.
fn a_message_sent_while_a_direct_turn_starts_comes_after_it(to_role: bool) -> Result<()> {
    for which in PROVIDERS {
        let mut p = Project::try_new()?;
        let models = setup(&mut p, &[which])?;
        start(
            &mut p,
            request(&models.catalog, which, "orchestrator", flow::Purpose::Work),
            &[],
        )?;
        script(
            &p,
            which,
            json!({
                "orchestrator":[
                    {"calls":[call(&p,"implementation","work"),
                        {"name":"team_finish","arguments":{}}],"text":"Lead finished"},
                    // The role may end before the Lead's first turn does, so
                    // either later turn can be the one that reads the message.
                    {"calls":[{"name":"team_finish","arguments":{}}],"text":"Lead read the report","record_input":true},
                    {"calls":[{"name":"team_finish","arguments":{}}],"text":"Done with prices","record_input":true}],
                "implementation":[
                    {"text":"Original role report"},
                    {"text":"Ink answer","record_input":true},
                    {"text":"Border answer","record_input":true}]
            }),
        )?;
        assert_eq!(
            models.advance(&mut p, &mut Host::new())?,
            flow::Status::Completed
        );
        let original = p.store.workflow(p.task.id)?.unwrap().calls[0].attempt_id;
        p.store
            .send_message_to(p.task.id, "first", "Use ink", original)?;
        let mut host = Host::new();
        host.queue_before_direct = Some((p.db.clone(), to_role));
        assert_eq!(
            models.advance(&mut p, &mut host)?,
            flow::Status::Completed,
            "{which:?}"
        );
        assert!(host.queue_before_direct.is_none(), "{which:?}");
        ensure_quiet(&p, which)?;
        assert_eq!(p.store.pending_messages(p.task.id)?, 0, "{which:?}");
        let page = p.store.thread_open(p.task.id, 100)?;
        assert!(page.queued.is_empty(), "{which:?}");
        let branch = role_branch(&page, original).unwrap();
        let replies: Vec<_> = branch.replies.iter().map(|r| r.question.as_str()).collect();
        let expected: &[&str] = if to_role {
            &["Use ink", "And the border"]
        } else {
            &["Use ink"]
        };
        assert_eq!(replies, expected, "{which:?}");
        let answers = serde_json::to_string(&branch.replies)?;
        assert!(answers.contains("Ink answer"), "{which:?}: {answers}");
        let report = p.store.report(p.task.id)?;
        let last = report.attempts.last().unwrap();
        if to_role {
            assert!(answers.contains("Border answer"), "{which:?}: {answers}");
            assert_eq!(
                last.attempt.question_for,
                Some(original),
                "Direct turns do not wake the Lead: {which:?}"
            );
        } else {
            // The Lead's turn comes after the direct turn and carries both.
            assert!(last.attempt.question_for.is_none(), "{which:?}");
            let pieces = &last.inputs[0].pieces;
            assert!(
                pieces.contains_key("role_exchanges"),
                "{which:?}: {pieces:?}"
            );
            let inputs = evidence(&p, which, "crew-inputs")?;
            assert!(inputs.contains("Also mention the prices"), "{which:?}");
        }
    }
    Ok(())
}

#[test]
fn a_message_to_the_role_sent_while_a_direct_turn_starts_comes_after_it() -> Result<()> {
    a_message_sent_while_a_direct_turn_starts_comes_after_it(true)
}

#[test]
fn a_message_to_the_lead_sent_while_a_direct_turn_starts_comes_after_it() -> Result<()> {
    a_message_sent_while_a_direct_turn_starts_comes_after_it(false)
}

#[test]
fn a_lead_message_waits_for_a_direct_turn_held_by_the_running_writer() -> Result<()> {
    for which in PROVIDERS {
        let mut p = Project::try_new()?;
        let models = setup(&mut p, &[which])?;
        start(
            &mut p,
            request(&models.catalog, which, "orchestrator", flow::Purpose::Work),
            &[],
        )?;
        script(
            &p,
            which,
            json!({
                "orchestrator":[
                    {"calls":[call(&p,"implementation","work"),call(&p,"implementation","work"),
                        {"name":"team_finish","arguments":{}}],"text":"Lead stopped"},
                    {"calls":[{"name":"team_finish","arguments":{}}],"text":"Done with prices","record_input":true}],
                "implementation":[
                    {"text":"First build"},
                    {"text":"Second build","delay":1},
                    {"text":"Ink answer","record_input":true}]
            }),
        )?;
        let mut host = Host::new();
        host.queue_behind_writer = Some(p.db.clone());
        // The work call's direct turn waits for the second writer; the Lead's
        // message, sent after it, waits for the direct turn.
        assert_eq!(
            models.advance(&mut p, &mut host)?,
            flow::Status::Completed,
            "{which:?}"
        );
        assert!(host.queue_behind_writer.is_none(), "{which:?}");
        ensure_quiet(&p, which)?;
        let saved = p.store.workflow(p.task.id)?.unwrap();
        let first = saved.calls[0].attempt_id;
        let page = p.store.thread_open(p.task.id, 100)?;
        let branch = role_branch(&page, first).unwrap();
        assert_eq!(branch.replies.len(), 1, "{which:?}");
        assert!(
            serde_json::to_string(&branch.replies)?.contains("Ink answer"),
            "The direct turn ran: {which:?}"
        );
        let report = p.store.report(p.task.id)?;
        let direct = report
            .attempts
            .iter()
            .find(|a| a.attempt.question_for == Some(first))
            .unwrap();
        let lead = report.attempts.last().unwrap();
        assert!(lead.attempt.question_for.is_none(), "{which:?}");
        assert!(direct.attempt.ended_ms.unwrap() <= lead.attempt.started_ms);
        assert!(
            lead.inputs[0].pieces.contains_key("role_exchanges"),
            "{which:?}"
        );
        let inputs = evidence(&p, which, "crew-inputs")?;
        assert!(inputs.contains("Also mention the prices"), "{which:?}");
    }
    Ok(())
}

#[test]
fn a_lead_message_waits_for_a_direct_turn_that_failed_to_start() -> Result<()> {
    for which in PROVIDERS {
        let mut p = Project::try_new()?;
        let models = setup(&mut p, &[which])?;
        start(
            &mut p,
            request(&models.catalog, which, "orchestrator", flow::Purpose::Work),
            &[],
        )?;
        script(
            &p,
            which,
            json!({
                "orchestrator":[
                    {"calls":[call(&p,"implementation","work"),
                        {"name":"team_finish","arguments":{}}],"text":"Lead finished"},
                    // The role may end before the Lead's first turn does, so
                    // either later turn can be the one that reads the message.
                    {"calls":[{"name":"team_finish","arguments":{}}],"text":"Lead read the report","record_input":true},
                    {"calls":[{"name":"team_finish","arguments":{}}],"text":"Done with prices","record_input":true}],
                "implementation":[
                    {"text":"Original role report"},
                    {"text":"Ink answer","record_input":true}]
            }),
        )?;
        assert_eq!(
            models.advance(&mut p, &mut Host::new())?,
            flow::Status::Completed
        );
        let original = p.store.workflow(p.task.id)?.unwrap().calls[0].attempt_id;
        p.store
            .send_message_to(p.task.id, "first", "Use ink", original)?;
        // The account is gone when the direct turn starts.
        let disconnected = Models {
            clients: Vec::new(),
            catalog: models.catalog.clone(),
            policy: models.policy.clone(),
        };
        assert!(
            matches!(
                disconnected.advance(&mut p, &mut Host::new())?,
                flow::Status::Paused(..)
            ),
            "{which:?}"
        );
        assert!(
            p.store.workflow(p.task.id)?.unwrap().direct.is_some(),
            "{which:?}"
        );
        p.store
            .send_message(p.task.id, "to-lead", "Also mention the prices")?;
        // The saved direct turn runs first; the Lead then reads both.
        assert_eq!(
            models.advance(&mut p, &mut Host::new())?,
            flow::Status::Completed,
            "{which:?}"
        );
        let page = p.store.thread_open(p.task.id, 100)?;
        let branch = role_branch(&page, original).unwrap();
        assert_eq!(branch.replies.len(), 1, "{which:?}");
        assert!(
            serde_json::to_string(&branch.replies)?.contains("Ink answer"),
            "The direct turn ran: {which:?}"
        );
        let report = p.store.report(p.task.id)?;
        let last = report.attempts.last().unwrap();
        assert!(last.attempt.question_for.is_none(), "{which:?}");
        assert!(
            last.inputs[0].pieces.contains_key("role_exchanges"),
            "{which:?}"
        );
        let inputs = evidence(&p, which, "crew-inputs")?;
        assert!(inputs.contains("Also mention the prices"), "{which:?}");
        assert_eq!(p.store.pending_messages(p.task.id)?, 0, "{which:?}");
    }
    Ok(())
}

#[test]
fn direct_role_question_restores_saved_evidence_when_session_is_gone() -> Result<()> {
    for which in PROVIDERS {
        let mut p = Project::try_new()?;
        let models = setup(&mut p, &[which])?;
        start(
            &mut p,
            request(&models.catalog, which, "orchestrator", flow::Purpose::Work),
            &[],
        )?;
        script(
            &p,
            which,
            json!({
                "orchestrator":[{"calls":[call(&p,"verification","review")],"text":"Dispatched"},
                    {"calls":[{"name":"team_finish","arguments":{}}],"text":"Lead finished"}],
                "verification":[{"text":"Saved review evidence"},
                    {"text":"Answer from restored history","record_input":true}]
            }),
        )?;
        assert_eq!(
            models.advance(&mut p, &mut Host::new())?,
            flow::Status::Completed,
            "{which:?}"
        );
        fs::write(p.root.path().join(which.name()).join("archive-resume"), "")?;
        let flow = p.store.workflow(p.task.id)?.unwrap();
        p.store.send_message_to(
            p.task.id,
            "reviewed",
            "What was reviewed?",
            flow.calls[0].attempt_id,
        )?;
        assert_eq!(
            models.advance(&mut p, &mut Host::new())?,
            flow::Status::Completed,
            "{which:?}"
        );
        let report = p.store.report(p.task.id)?;
        assert!(
            report.attempts.iter().all(|run| run
                .attempt
                .stop
                .as_ref()
                .is_some_and(StopEvidence::confirmed)),
            "Every resumed or fresh process must be confirmed stopped: {which:?}"
        );
        assert!(
            !report.attempts.last().unwrap().inputs[0].resumed,
            "{which:?}"
        );
        let input = evidence(&p, which, "crew-inputs")?;
        assert!(
            input.contains("Saved review evidence")
                && input.contains("Plain instruction for verification")
        );
        assert_eq!(report.calls.lead, 2, "One wake for the review report");
        let page = p.store.thread_open(p.task.id, 100)?;
        let branch = page
            .items
            .iter()
            .find_map(|item| match &item.value {
                app_core::thread::Item::Branch { branch }
                    if branch.attempt_id == flow.calls[0].attempt_id =>
                {
                    Some(branch)
                }
                _ => None,
            })
            .unwrap();
        assert_eq!(
            branch.replies.len(),
            1,
            "A session retry must not repeat the question"
        );
        assert_eq!(branch.replies[0].question, "What was reviewed?");
        // Every attempt after the two Lead turns and the review answers it.
        assert_eq!(branch.replies[0].attempts.len(), report.attempts.len() - 3);
    }
    Ok(())
}

#[test]
fn direct_role_question_keeps_external_changes_pending_until_reconciled() -> Result<()> {
    use app_core::interactive::{Action, RuntimeConfig, TaskRuntime};
    let which = Provider::Codex;
    let mut p = Project::try_new()?;
    let models = setup(&mut p, &[which])?;
    start(
        &mut p,
        request(&models.catalog, which, "orchestrator", flow::Purpose::Work),
        &[],
    )?;
    script(
        &p,
        which,
        json!({
            "orchestrator":[{"calls":[call(&p,"verification","review")],"text":"Dispatched"},
                {"calls":[{"name":"team_finish","arguments":{}}],"text":"Lead finished"}],
            "verification":[{"text":"Original review"},{"text":"Answer after reconciliation"}]
        }),
    )?;
    assert_eq!(
        models.advance(&mut p, &mut Host::new())?,
        flow::Status::Completed
    );
    let flow = p.store.workflow(p.task.id)?.unwrap();
    let original = flow.calls[0].attempt_id;
    fs::write(p.workspace.join("external.txt"), "Keep the external edit")?;
    p.store
        .send_message_to(p.task.id, "changed", "What changed?", original)?;
    assert!(
        models.advance(&mut p, &mut Host::new()).is_err(),
        "A direct message checks the files like any other message"
    );
    let paused = p.store.workflow(p.task.id)?.unwrap();
    assert_eq!(
        paused.workspace_conflict,
        p.store.handoff(p.task.id)?.checkpoint.map(|c| c.id),
        "The role question must expose the existing workspace recovery action"
    );
    assert!(paused.workspace_conflict.is_some());
    // Two Lead turns and the review; the direct turn never started.
    assert_eq!(p.store.report(p.task.id)?.attempts.len(), 3);
    p.reopen()?;
    let mut runtime = TaskRuntime::try_new(
        &p.db,
        RuntimeConfig {
            clients: vec![],
            catalog: models.catalog.clone(),
            policy: models.policy.clone(),
        },
    )?;
    let mut controller = runtime.open_task(p.task.id)?;
    let snapshot = controller.snapshot()?;
    assert!(!snapshot.can_run && snapshot.can_cancel);
    assert!(snapshot.workspace_conflict.is_some());
    controller.apply(Action::ReconcileWorkspace {
        session: snapshot.session,
        revision: snapshot.revision,
        workflow_revision: snapshot.workflow_revision,
        checkpoint: snapshot.workspace_conflict.unwrap(),
    })?;
    assert!(controller.snapshot()?.can_run);
    assert_eq!(
        models.advance(&mut p, &mut Host::new())?,
        flow::Status::Completed
    );
    assert_eq!(
        fs::read_to_string(p.workspace.join("external.txt"))?,
        "Keep the external edit"
    );
    assert_eq!(p.store.report(p.task.id)?.calls.lead, 2);
    let page = p.store.thread_open(p.task.id, 100)?;
    let branch = page
        .items
        .iter()
        .find_map(|item| match &item.value {
            app_core::thread::Item::Branch { branch } if branch.attempt_id == original => {
                Some(branch)
            }
            _ => None,
        })
        .unwrap();
    assert_eq!(branch.replies.len(), 1);
    assert_eq!(branch.replies[0].question, "What changed?");
    assert_eq!(branch.replies[0].attempts.len(), 1);
    assert!(serde_json::to_string(&branch.replies)?.contains("Answer after reconciliation"));
    runtime.shutdown()?;
    Ok(())
}

#[test]
fn lead_plan_tool_replaces_effective_decisions_and_survives_reopen() -> Result<()> {
    for which in [Provider::Codex, Provider::Claude] {
        let mut p = Project::try_new()?;
        let models = setup(&mut p, &[which])?;
        let lead = request(&models.catalog, which, "orchestrator", flow::Purpose::Work);
        start(&mut p, lead, &[])?;
        script(
            &p,
            which,
            json!({"orchestrator":[{
                "calls":[
                    {"name":"team_plan","arguments":{"goal":"Saved goal","items":[{"id":"verify","text":"Verify the core","done":false}],"decisions":["Old choice"]}},
                    {"name":"team_plan","arguments":{"goal":"Saved goal","items":[{"id":"verify","text":"Verify the core","done":true}],"decisions":["Current choice"]}},
                    {"name":"team_finish","arguments":{}}
                ],"text":"A natural final response, not a plan envelope"
            }]}),
        )?;
        assert_eq!(
            models.advance(&mut p, &mut Host::new())?,
            flow::Status::Completed
        );
        p.reopen()?;
        let plan = p.store.task_plan(p.task.id)?;
        assert_eq!(plan.goal, "Saved goal");
        assert_eq!(plan.decisions[0].text, "Current choice");
        assert_eq!(plan.items[0].id, "verify");
        assert!(plan.items[0].done);
        assert_eq!(
            p.store
                .workflow(p.task.id)?
                .unwrap()
                .last_response
                .as_deref(),
            Some("A natural final response, not a plan envelope")
        );
    }
    Ok(())
}

#[test]
fn claude_task_extensions_preserve_team_tools_and_permissions_in_both_modes() -> Result<()> {
    for inherit in [true, false] {
        let mut p = Project::try_new()?;
        git(&p, &["init"])?;
        let models = setup(&mut p, &[Provider::Claude])?;
        let lead = request(
            &models.catalog,
            Provider::Claude,
            "orchestrator",
            flow::Purpose::Work,
        );
        start(&mut p, lead, &[])?;
        p.store.pin_task_settings(
            p.task.id,
            &app_core::TaskSettings {
                inherit_cli_extensions: inherit,
            },
        )?;
        let peer = p.root.path().join("claude");
        let user_settings = json!({
            "enabledPlugins":{"fixture@marketplace":true},
            "hooks":{"PreToolUse":[{"hooks":[{"type":"command","command":"user-hook"}]}]},
            "env":{"USER_SETTING":"preserved"}
        });
        fs::write(
            peer.join("user-settings.json"),
            serde_json::to_vec(&user_settings)?,
        )?;
        script(
            &p,
            Provider::Claude,
            json!({"orchestrator":[{
                "calls":[{"name":"team_finish","arguments":{}}],"text":"Done"
            }]}),
        )?;
        assert_eq!(
            models.advance(&mut p, &mut Host::new())?,
            flow::Status::Completed
        );
        let args: Vec<String> =
            serde_json::from_str(&evidence(&p, Provider::Claude, "launch-args")?)?;
        let settings: serde_json::Value =
            serde_json::from_str(&evidence(&p, Provider::Claude, "launch-settings")?)?;
        let init: serde_json::Value =
            serde_json::from_str(&evidence(&p, Provider::Claude, "initialize")?)?;
        assert_eq!(init["sdkMcpServers"], json!(["app_team"]));
        assert_eq!(settings["enabledPlugins"]["fixture@marketplace"], inherit);
        assert_eq!(settings["hooks"], user_settings["hooks"]);
        assert_eq!(settings["env"], user_settings["env"]);
        assert!(settings.get("disableAllHooks").is_none());
        assert_eq!(settings["sandbox"]["enabled"], true);
        assert!(settings["sandbox"]["filesystem"]["denyWrite"]
            .as_array()
            .unwrap()
            .contains(&json!(p.workspace.canonicalize()?)));
        assert!(settings["sandbox"]["filesystem"]["denyWrite"]
            .as_array()
            .unwrap()
            .contains(&json!(p.workspace.join(".git").canonicalize()?)));
        assert!(settings["permissions"]["deny"]
            .as_array()
            .unwrap()
            .contains(&json!("Write")));
        assert!(args
            .windows(2)
            .any(|pair| pair == ["--permission-mode", "auto"]));
        assert!(!args.iter().any(|arg| matches!(
            arg.as_str(),
            "--setting-sources" | "--safe-mode" | "--restricted"
        )));
        for flag in ["--strict-mcp-config", "--disable-slash-commands"] {
            assert_eq!(args.iter().any(|arg| arg == flag), !inherit);
        }
        assert_eq!(peer.join("plugin-list-cwd").exists(), !inherit);
        if !inherit {
            assert_eq!(
                fs::read_to_string(peer.join("plugin-list-cwd"))?,
                p.workspace.canonicalize()?.to_str().unwrap()
            );
            assert!(args
                .windows(2)
                .any(|pair| pair == ["--mcp-config", r#"{"mcpServers":{}}"#]));
        }
        assert!(results(&p, Provider::Claude)?
            .iter()
            .all(|result| succeeded(Provider::Claude, result)));
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&fs::read(
                peer.join("user-settings.json")
            )?)?,
            user_settings
        );
        p.reopen()?;
        assert_eq!(
            p.store.task_settings(p.task.id)?.inherit_cli_extensions,
            inherit
        );
    }
    Ok(())
}

#[test]
fn claude_task_lead_init_mismatch_stops_the_execution_as_failed() -> Result<()> {
    for resumed in [false, true] {
        let mut p = Project::try_new()?;
        let models = setup(&mut p, &[Provider::Claude])?;
        let lead = request(
            &models.catalog,
            Provider::Claude,
            "orchestrator",
            flow::Purpose::Work,
        );
        start(&mut p, lead, &[])?;
        if resumed {
            script(
                &p,
                Provider::Claude,
                json!({"orchestrator":[{"text":"Which file?"}]}),
            )?;
            assert_eq!(
                models.advance(&mut p, &mut Host::new())?,
                flow::Status::AwaitingInput("Which file?".into())
            );
            p.store.answer_workflow(p.task.id, "api.py")?;
        }
        p.mode(Provider::Claude, "exposed-lead-tool-Workflow")?;
        let mut host = Host::new();
        let status = models.advance(&mut p, &mut host)?;
        assert!(
            matches!(&status, flow::Status::Paused(_, error) if error.contains("excluded Task Lead tool Workflow")),
            "{status:?}"
        );
        let report = p.store.report(p.task.id)?;
        let attempt = &report.attempts.last().unwrap().attempt;
        assert_eq!(attempt.outcome, Some(app_core::Outcome::Failed));
        assert!(attempt.stop.as_ref().unwrap().owned_processes_stopped);
        let state = app_core::claude::ClaudeAttempt::saved(&p.store, attempt.id)?.unwrap();
        assert!(state.protocol_failed);
        assert_eq!(state.resumed, resumed);
        assert_ne!(p.store.task(p.task.id)?.state, TaskState::Completed);
        assert!(!p.workspace.join("result.txt").exists());
    }
    Ok(())
}

#[test]
fn quota_authorization_fallback_reaches_the_lead_and_saved_role_report() -> Result<()> {
    for provider in PROVIDERS {
        for delegated in [false, true] {
            let mut p = Project::try_new()?;
            let models = setup(&mut p, &[provider])?;
            let lead = request(
                &models.catalog,
                provider,
                "orchestrator",
                flow::Purpose::ReadOnly,
            );
            let role = request(
                &models.catalog,
                provider,
                "implementation",
                flow::Purpose::ReadOnly,
            );
            start(&mut p, lead, &[role])?;
            let (event, message) = match provider {
                Provider::Claude => {
                    let mut event = json!({
                    "status":"rejected","rateLimitType":"seven_day_overage_included","isUsingOverage":false,
                    "unifiedWindows":{
                        "five_hour":{"utilization":0.05,"resetsAt":4070908800_i64},
                        "seven_day":{"utilization":0.07,"resetsAt":4070908800_i64},
                        "seven_day_overage_included":{"utilization":0.07,"resetsAt":4070908800_i64}
                    }});
                    let message = if delegated {
                        event["status"] = json!("allowed");
                        event["rateLimitType"] = json!("five_hour");
                        event["isUsingOverage"] = json!(true);
                        "Claude additional billing is enabled"
                    } else {
                        "Claude usage is blocked or a usage window could not be interpreted"
                    };
                    (event, message)
                }
                Provider::Codex => (
                    json!({
                        "limitId":"codex","spendControlReached":delegated,
                        "rateLimitReachedType":if delegated {None} else {Some("rate_limit_reached")},
                        "primary":{"usedPercent":7,"windowDurationMins":1440,"resetsAt":4070908800_i64}
                    }),
                    "Codex provider quota is blocked",
                ),
            };
            // For a delegated failure the Lead verifies fresh billing evidence
            // before receiving the error; an account-wide exhaustion still blocks it.
            let failed = json!({"text":"","rate_event":event});
            script(
                &p,
                provider,
                if delegated {
                    json!({"orchestrator":[{"text":"Dispatched","calls":[
                    call(&p,"implementation","read_only")]},
                    {"text":"Reported role failure","record_input":true,
                        "calls":[{"name":"team_finish","arguments":{}}]}],
                    "implementation":[failed]})
                } else {
                    json!({"orchestrator":[failed]})
                },
            )?;
            let status = models.advance(&mut p, &mut Host::new())?;
            let reason = format!("Quota authorization failed: {message}");
            if delegated {
                assert_eq!(status, flow::Status::Completed);
                // The failure reaches the woken Lead with the other reports.
                assert!(evidence(&p, provider, "crew-inputs")?
                    .contains(&format!("Role failed: {reason}")));
                let reopened = app_core::Store::open(&p.db)?;
                let flow = reopened.workflow(p.task.id)?.unwrap();
                assert_eq!(
                    flow.calls[0].report.as_deref(),
                    Some(format!("Role failed: {reason}").as_str())
                );
                // The Lead can cite the failed call by the id Bremen labels it with.
                assert!(evidence(&p, provider, "crew-inputs")?.contains(&format!(
                    "Role report for attempt_id={}",
                    flow.calls[0].attempt_id
                )));
            } else {
                assert_eq!(
                    status,
                    flow::Status::Paused(
                        app_core::timeline::ProblemCause::Stopped,
                        format!("Execution stopped: {reason}")
                    )
                );
            }
            assert!(p
                .store
                .events(p.task.id)?
                .iter()
                .any(|e| e.kind == "quota_authorization_failed" && e.data == json!(message)));
            let page = p.store.timeline(p.task.id, None, 200)?;
            assert!(page
                .entries
                .iter()
                .any(|e| e.text == "Quota authorization failed" && reason.ends_with(&e.detail)));
            assert!(
                serde_json::to_string(&p.store.thread_open(p.task.id, 200)?)?.contains(message)
            );
            assert!(p
                .store
                .report(p.task.id)?
                .attempts
                .iter()
                .any(|a| a.attempt.outcome == Some(app_core::Outcome::Fallback)));
        }
    }
    Ok(())
}

#[test]
fn auto_proposes_a_team_the_user_rejects_then_approves_once_and_the_lead_calls_it() -> Result<()> {
    for which in PROVIDERS {
        auto_team_approval(which)?;
    }
    Ok(())
}

fn auto_team_approval(which: Provider) -> Result<()> {
    let mut p = Project::try_new()?;
    let models = setup(&mut p, &[which])?;
    let model = models.catalog[0].model.clone();
    let effort = Effort::Level("high".into());
    let app_core::EffortSupport::Levels(levels) = &models.catalog[0].effort else {
        panic!("the fixture model lists effort levels");
    };
    let other = Effort::Level(levels.iter().find(|l| *l != "high").unwrap().clone());
    for role in p.store.roles()? {
        let mut definition = role.definition;
        definition.model = Some(model.clone());
        // Coding's own effort differs from the approved one.
        definition.effort = Some(if definition.name == "Coding" {
            other.clone()
        } else {
            effort.clone()
        });
        p.store
            .update_role(role.reference, definition, &models.catalog)?;
    }
    let library = p.store.roles()?;
    let id = |name: &str| {
        library
            .iter()
            .find(|r| r.definition.name == name)
            .unwrap()
            .reference
    };
    let (lead, coding) = (id("Lead"), id("Coding"));
    let workspace = p.root.path().join("auto");
    fs::create_dir(&workspace)?;
    p.task = p.store.create_task_with_crew(
        "Redo the onboarding animation",
        &workspace,
        &app_core::CrewSelection::Auto { lead },
    )?;
    p.workspace = workspace;
    let crew = p.store.task_crew_revision(p.task.id)?;
    assert_eq!(
        crew.config.roles.len(),
        1,
        "Auto starts with the Lead alone"
    );
    let lead_id = crew.config.orchestrator.clone().unwrap();
    p.store.start_workflow(
        p.task.id,
        flow::ModelRequest::configured(&crew, &lead_id, None, "Go".into(), "User request".into())?,
    )?;
    let coding_id = format!("role-{}", coding.id);
    let propose =
        |roles: serde_json::Value| json!({"name":"team_propose","arguments":{"roles":roles}});
    script(
        &p,
        which,
        json!({
            lead_id.clone(): [
                {"calls":[
                    {"name":"team_call","arguments":{"role":"Coding","instructions":"Start","purpose":"work"}},
                    propose(json!([{"role_id":lead.id,"reason":"Coordinates"}])),
                    propose(json!([{"role":"Coding","model":"cheaper","effort":"low","reason":"Builds the screens"}])),
                    propose(json!([{"name":"Motion","instructions":"Tune how screens enter","model":"unknown","reason":"Owns timing"}])),
                    propose(json!([
                        {"role_id":coding.id,"reason":"Builds the screens"},
                        {"name":"Motion","instructions":"Tune how screens enter","symbol":"eye","model":model.model,"effort":"high","reason":"Owns timing"}]))
                ],"record_input":true,"text":"Proposed"},
                {"calls":[propose(json!([
                    {"role_id":coding.id,"reason":"Builds the screens"},
                    {"name":"Design","description":"Tunes  how\n screens enter","instructions":"Tune how screens enter","symbol":"brush","reason":"Owns timing"}]))
                ],"record_input":true,"text":"Proposed again"},
                {"calls":[
                    {"name":"team_propose","arguments":{"roles":[{"role_id":coding.id,"reason":"Late"}]}},
                    {"name":"team_call","arguments":{"role":"Coding","instructions":"Build it","purpose":"work"}}
                ],"record_input":true,"text":"Building"},
                {"calls":[{"name":"team_finish","arguments":{}}],"text":"Done"}
            ],
            coding_id: [{"text":"Built"}]
        }),
    )?;
    let question = flow::Status::AwaitingInput("Team for this task".into());
    assert_eq!(models.advance(&mut p, &mut Host::new())?, question);
    let replies = results(&p, which)?;
    assert_eq!(
        replies
            .iter()
            .map(|r| succeeded(which, r))
            .collect::<Vec<_>>(),
        [false, false, false, false, true],
        "team_call waits for approval, the Lead cannot be proposed, and models the card cannot hold are refused rather than dropped: {replies:?}"
    );
    // The Lead learns which models it can give instead.
    assert!(
        replies[2].to_string().contains("cheaper") && replies[2].to_string().contains(&model.model),
        "{}",
        replies[2]
    );
    assert!(
        replies[3].to_string().contains(&model.model),
        "{}",
        replies[3]
    );
    let saved_run = format!(
        "{}, {}",
        model.model,
        levels.iter().find(|l| *l != "high").unwrap()
    );
    assert!(
        replies[4]
            .to_string()
            .contains(&format!("- Coding: {saved_run}"))
            && replies[4]
                .to_string()
                .contains(&format!("- Motion (new): {}, high", model.model)),
        "{}",
        replies[4]
    );
    let inputs = evidence(&p, which, "crew-inputs")?;
    assert!(
        inputs.contains("Role library")
            && inputs.contains("- Coding (")
            && !inputs.contains("role_id=")
    );
    assert!(
        inputs.contains("This turn ends with team_propose")
            && !inputs.contains("call team_finish before")
    );
    let history = p.store.timeline(p.task.id, None, 200)?;
    assert!(history
        .entries
        .iter()
        .any(|e| e.text == "Team for this task" && e.detail.contains("Motion (new): Owns timing")));
    let flow = p.store.workflow(p.task.id)?.unwrap();
    let proposal = flow.team_proposal.clone().unwrap();
    assert_eq!(proposal.roles[1].role, None);
    assert_eq!(proposal.roles[1].model.as_ref(), Some(&model));

    // Rejecting is a reply with the reason; the Lead proposes again.
    p.store.send_message_at(
        p.task.id,
        "reject",
        "Call the timing role Design",
        Some(flow.revision),
    )?;
    assert_eq!(models.advance(&mut p, &mut Host::new())?, question);
    let second = evidence(&p, which, "crew-inputs")?;
    let second = second.lines().nth(1).unwrap();
    assert!(
        second.contains("did not approve the proposed team")
            && second.contains("Call the timing role Design")
    );
    let flow = p.store.workflow(p.task.id)?.unwrap();
    let proposal = flow.team_proposal.clone().unwrap();
    assert_eq!(
        proposal.roles[1].model, None,
        "a new role without a model is left for the user"
    );
    let rejected: i64 = rusqlite::Connection::open(&p.db)?.query_row(
        "SELECT count(*) FROM events WHERE task_id=?1 AND kind='team_proposal_rejected'",
        [p.task.id],
        |r| r.get(0),
    )?;
    assert_eq!(rejected, 1);

    // Approve once: the new role joins the library under a free name, and the
    // card's Allow line lets the task's roles push and open a PR.
    let approval: flow::TeamApproval = serde_json::from_value(json!({"roles":[
        {"proposed":0,"model":model,"effort":effort},
        {"proposed":1,"model":model,"effort":effort}],"allow_push":true}))?;
    let missing: flow::TeamApproval = serde_json::from_value(json!({"roles":[
        {"proposed":1,"model":{"provider":"none","account":"none","product":"none","model":"none"},"effort":effort}],
        "allow_push":true}))?;
    assert!(p
        .store
        .approve_team(p.task.id, flow.revision, &missing, &models.catalog)
        .is_err());
    assert!(
        p.store
            .roles()?
            .iter()
            .all(|r| r.definition.name != "Design 2"),
        "a failed approval saves nothing"
    );
    assert!(!p.store.task_push_allowed(p.task.id)?);
    p.store
        .approve_team(p.task.id, flow.revision, &approval, &models.catalog)?;
    assert!(p.store.task_push_allowed(p.task.id)?);
    let revision = p.store.workflow(p.task.id)?.unwrap().revision;
    assert!(p
        .store
        .approve_team(p.task.id, revision, &approval, &models.catalog)
        .is_err());
    // The new role keeps the Lead's description, on one line.
    let design = p
        .store
        .roles()?
        .into_iter()
        .find(|r| r.definition.name == "Design 2")
        .expect("the new role is saved");
    assert_eq!(
        design.definition.description.as_deref(),
        Some("Tunes how screens enter")
    );
    let team = p.store.task_crew_revision(p.task.id)?;
    assert_eq!(
        team.config
            .roles
            .iter()
            .map(|r| r.name.as_str())
            .collect::<Vec<_>>(),
        ["Lead", "Coding", "Design 2"]
    );
    assert_eq!(
        team.reference.id, crew.reference.id,
        "the approval is the task team's next revision"
    );
    let customs: Vec<_> = team
        .config
        .roles
        .iter()
        .map(|r| r.custom.run.as_ref().map(|run| run.effort.clone()))
        .collect();
    assert_eq!(
        customs,
        [None, Some(effort.clone()), None],
        "an effort other than the role's stays the team's own"
    );

    // Save as Team keeps the approved roles and the team's own values.
    let saved = p.store.copy_crew(team.reference, "Onboarding".into())?;
    assert_eq!(saved.config.composition, app_core::CompositionKind::Saved);
    assert_eq!(
        saved
            .config
            .roles
            .iter()
            .map(|r| (
                r.name.as_str(),
                r.custom.run.as_ref().map(|run| run.effort.clone())
            ))
            .collect::<Vec<_>>(),
        [
            ("Lead", None),
            ("Coding", Some(effort.clone())),
            ("Design 2", None)
        ]
    );
    let coding_member = saved
        .config
        .roles
        .iter()
        .find(|r| r.name == "Coding")
        .unwrap();
    assert_eq!(
        saved.config.configured_execution(&coding_member.id, None)?,
        (model.clone(), effort)
    );
    assert!(p
        .store
        .saved_crews()?
        .iter()
        .any(|t| t.reference == saved.reference));

    // The resumed Lead gets the new roster and the approval, then calls the team.
    assert_eq!(
        models.advance(&mut p, &mut Host::new())?,
        flow::Status::Completed
    );
    let third = evidence(&p, which, "crew-inputs")?;
    let third = third.lines().nth(2).unwrap();
    assert!(
        third.contains("Team roster")
            && third.contains("Design 2")
            && third.contains("Approved team: Coding, Design 2")
    );
    // The roster carries the effort the user chose on the card, not Coding's own.
    assert!(
        third.contains(&format!("- Coding ({}, high)", model.model)),
        "{third}"
    );
    assert!(!third.contains("Role library"));
    // The Lead keeps one session through the proposal, the rejection and the
    // approval, read-only with the same rules and tools throughout.
    let report = p.store.report(p.task.id)?;
    let leads: Vec<_> = report
        .attempts
        .iter()
        .filter(|run| run.attempt.assignment.role == lead_id)
        .collect();
    assert_eq!(
        leads
            .iter()
            .map(|run| (run.inputs[0].resumed, run.attempt.outcome))
            .collect::<Vec<_>>(),
        // The last run is the Lead woken with the role's report.
        [
            (false, Some(app_core::Outcome::Succeeded)),
            (true, Some(app_core::Outcome::Succeeded)),
            (true, Some(app_core::Outcome::Succeeded)),
            (true, Some(app_core::Outcome::Succeeded))
        ],
        "{which:?}"
    );
    assert!(leads[2].inputs[0].pieces.contains_key("roster"));
    for run in &leads {
        assert!(!run.attempt.assignment.writes_workspace);
        if which == Provider::Claude {
            let state = app_core::claude::ClaudeAttempt::saved(&p.store, run.attempt.id)?.unwrap();
            let tools = state.disallowed_tools.unwrap();
            assert!(
                tools.iter().any(|tool| tool == "Bash") && tools.iter().any(|tool| tool == "Agent")
            );
        }
    }
    let replies = results(&p, which)?;
    assert_eq!(
        replies[replies.len() - 3..]
            .iter()
            .map(|r| succeeded(which, r))
            .collect::<Vec<_>>(),
        [false, true, true],
        "after approval, a role already on the team cannot be proposed; the woken Lead finishes: {replies:?}"
    );
    Ok(())
}

#[test]
fn an_auto_lead_runs_a_saved_role_on_another_model_for_this_task_only() -> Result<()> {
    let which = Provider::Codex;
    let mut p = Project::try_new()?;
    // The connected catalog offers a second model that no saved role uses.
    p.fixture(which)?;
    p.mode(which, "new-models")?;
    let models = setup(&mut p, &[which])?;
    p.mode(which, "handoff")?;
    let offered = |name: &str| {
        models
            .catalog
            .iter()
            .find(|c| c.model.model == name)
            .unwrap()
            .model
            .clone()
    };
    let (saved, other) = (offered("fixture-model"), offered("new-model"));
    let (high, low) = (Effort::Level("high".into()), Effort::Level("low".into()));
    for role in p.store.roles()? {
        let mut definition = role.definition;
        definition.model = Some(saved.clone());
        definition.effort = Some(high.clone());
        p.store
            .update_role(role.reference, definition, &models.catalog)?;
    }
    let library = p.store.roles()?;
    let id = |name: &str| {
        library
            .iter()
            .find(|r| r.definition.name == name)
            .unwrap()
            .reference
    };
    let (lead, coding) = (id("Lead"), id("Coding"));
    let workspace = p.root.path().join("auto");
    fs::create_dir(&workspace)?;
    p.task = p.store.create_task_with_crew(
        "Build it cheaply",
        &workspace,
        &app_core::CrewSelection::Auto { lead },
    )?;
    p.workspace = workspace;
    let crew = p.store.task_crew_revision(p.task.id)?;
    let lead_id = crew.config.orchestrator.clone().unwrap();
    p.store.start_workflow(
        p.task.id,
        flow::ModelRequest::configured(&crew, &lead_id, None, "Go".into(), "User request".into())?,
    )?;
    let coding_id = format!("role-{}", coding.id);
    script(
        &p,
        which,
        json!({
            lead_id: [
                {"calls":[{"name":"team_propose","arguments":{"roles":[
                    {"role":"Coding","model":"new-model","effort":"low","reason":"The user asked for the cheaper model"}]}}],
                    "text":"Proposed"},
                {"calls":[{"name":"team_call","arguments":{"role":"Coding","instructions":"Build it","purpose":"work"}}],"text":"Building"},
                {"calls":[{"name":"team_finish","arguments":{}}],"text":"Done"}
            ],
            coding_id.clone(): [{"text":"Built"}]
        }),
    )?;
    assert_eq!(
        models.advance(&mut p, &mut Host::new())?,
        flow::Status::AwaitingInput("Team for this task".into())
    );
    // The Lead hears the values the card starts from.
    let replies = results(&p, which)?;
    assert!(
        succeeded(which, &replies[0])
            && replies[0].to_string().contains("- Coding: new-model, low"),
        "{replies:?}"
    );
    let flow = p.store.workflow(p.task.id)?.unwrap();
    let card = &flow.team_proposal.as_ref().unwrap().roles[0];
    assert_eq!(
        (card.model.as_ref(), card.effort.as_ref()),
        (Some(&other), Some(&low))
    );
    // Approve sends the card's values unchanged.
    let approval: flow::TeamApproval = serde_json::from_value(
        json!({"roles":[{"proposed":0,"model":card.model,"effort":card.effort}]}),
    )?;
    p.store
        .approve_team(p.task.id, flow.revision, &approval, &models.catalog)?;
    assert_eq!(
        models.advance(&mut p, &mut Host::new())?,
        flow::Status::Completed
    );
    // Coding ran on the Lead's model and effort; the saved role kept its own.
    let report = p.store.report(p.task.id)?;
    let run = report
        .attempts
        .iter()
        .find(|run| run.attempt.assignment.role == coding_id)
        .expect("Coding ran");
    assert_eq!(run.attempt.assignment.model, other);
    assert_eq!(
        run.attempt.assignment.selection.as_ref().map(|s| &s.effort),
        Some(&low)
    );
    // The Team tab names the model the Lead gave as this task's, not the team's.
    let execution = p.store.task_execution(p.task.id)?;
    assert!(execution
        .members
        .iter()
        .any(|m| m.id == coding_id && m.source == app_core::ModelSource::Task));
    let role = p.store.roles()?;
    let role = role.iter().find(|r| r.reference.id == coding.id).unwrap();
    assert_eq!(
        (
            role.definition.model.as_ref(),
            role.definition.effort.as_ref()
        ),
        (Some(&saved), Some(&high))
    );
    Ok(())
}

#[test]
fn a_lead_model_changed_while_the_proposal_waits_runs_the_lead_turns_after_approval() -> Result<()>
{
    let which = Provider::Codex;
    let mut p = Project::try_new()?;
    // The connected catalog offers a second model that no saved role uses.
    p.fixture(which)?;
    p.mode(which, "new-models")?;
    let models = setup(&mut p, &[which])?;
    p.mode(which, "handoff")?;
    let offered = |name: &str| {
        models
            .catalog
            .iter()
            .find(|c| c.model.model == name)
            .unwrap()
            .model
            .clone()
    };
    let (saved, other) = (offered("fixture-model"), offered("new-model"));
    let (high, low) = (Effort::Level("high".into()), Effort::Level("low".into()));
    for role in p.store.roles()? {
        let mut definition = role.definition;
        definition.model = Some(saved.clone());
        definition.effort = Some(high.clone());
        p.store
            .update_role(role.reference, definition, &models.catalog)?;
    }
    let lead = p
        .store
        .roles()?
        .into_iter()
        .find(|r| r.definition.name == "Lead")
        .unwrap()
        .reference;
    let workspace = p.root.path().join("auto");
    fs::create_dir(&workspace)?;
    p.task = p.store.create_task_with_crew(
        "Build it",
        &workspace,
        &app_core::CrewSelection::Auto { lead },
    )?;
    p.workspace = workspace;
    let crew = p.store.task_crew_revision(p.task.id)?;
    let lead_id = crew.config.orchestrator.clone().unwrap();
    p.store.start_workflow(
        p.task.id,
        flow::ModelRequest::configured(&crew, &lead_id, None, "Go".into(), "User request".into())?,
    )?;
    script(
        &p,
        which,
        json!({
            lead_id.clone(): [
                {"calls":[{"name":"team_propose","arguments":{"roles":[
                    {"role":"Coding","reason":"Builds it"}]}}],
                    "text":"Proposed"},
                {"calls":[{"name":"team_finish","arguments":{}}],"text":"Done"}
            ]
        }),
    )?;
    assert_eq!(
        models.advance(&mut p, &mut Host::new())?,
        flow::Status::AwaitingInput("Team for this task".into())
    );
    // The card's Lead chip, while the proposal waits.
    p.store.set_task_role_model(
        p.task.id,
        &lead_id,
        other.clone(),
        low.clone(),
        &models.catalog,
    )?;
    let flow = p.store.workflow(p.task.id)?.unwrap();
    let card = &flow.team_proposal.as_ref().unwrap().roles[0];
    let approval: flow::TeamApproval = serde_json::from_value(
        json!({"roles":[{"proposed":0,"model":card.model,"effort":card.effort}]}),
    )?;
    p.store
        .approve_team(p.task.id, flow.revision, &approval, &models.catalog)?;
    assert_eq!(
        models.advance(&mut p, &mut Host::new())?,
        flow::Status::Completed
    );
    // The Lead proposed on its own model and took its first turn after the
    // approval on the one picked while the proposal waited.
    let report = p.store.report(p.task.id)?;
    let mut turns = report
        .attempts
        .iter()
        .filter(|run| run.attempt.assignment.role == lead_id)
        .collect::<Vec<_>>();
    turns.sort_by_key(|run| run.attempt.id);
    let ran = turns
        .iter()
        .map(|run| {
            (
                run.attempt.assignment.model.clone(),
                run.attempt
                    .assignment
                    .selection
                    .as_ref()
                    .map(|s| s.effort.clone()),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(ran, [(saved, Some(high)), (other, Some(low))], "{ran:?}");
    let execution = p.store.task_execution(p.task.id)?;
    assert!(execution
        .members
        .iter()
        .any(|m| m.id == lead_id && m.source == app_core::ModelSource::Task));
    Ok(())
}

#[test]
fn an_auto_lead_gives_a_new_role_a_connected_model_no_saved_role_uses() -> Result<()> {
    let which = Provider::Codex;
    let mut p = Project::try_new()?;
    // The connected catalog offers a second model that no saved role uses.
    p.fixture(which)?;
    p.mode(which, "new-models")?;
    let models = setup(&mut p, &[which])?;
    p.mode(which, "handoff")?;
    let offered = |name: &str| {
        models
            .catalog
            .iter()
            .find(|c| c.model.model == name)
            .unwrap()
            .model
            .clone()
    };
    let (saved, other) = (offered("fixture-model"), offered("new-model"));
    let (high, low) = (Effort::Level("high".into()), Effort::Level("low".into()));
    for role in p.store.roles()? {
        let mut definition = role.definition;
        definition.model = Some(saved.clone());
        definition.effort = Some(high.clone());
        p.store
            .update_role(role.reference, definition, &models.catalog)?;
    }
    let lead = p
        .store
        .roles()?
        .into_iter()
        .find(|r| r.definition.name == "Lead")
        .unwrap()
        .reference;
    let workspace = p.root.path().join("auto");
    fs::create_dir(&workspace)?;
    p.task = p.store.create_task_with_crew(
        "Tune the motion cheaply",
        &workspace,
        &app_core::CrewSelection::Auto { lead },
    )?;
    p.workspace = workspace;
    let crew = p.store.task_crew_revision(p.task.id)?;
    let lead_id = crew.config.orchestrator.clone().unwrap();
    p.store.start_workflow(
        p.task.id,
        flow::ModelRequest::configured(&crew, &lead_id, None, "Go".into(), "User request".into())?,
    )?;
    let lead_steps = json!([
        {"calls":[{"name":"team_propose","arguments":{"roles":[
            {"name":"Motion","instructions":"Tune how screens enter","model":"new-model","effort":"low","reason":"The user asked for the cheaper model"}]}}],
            "text":"Proposed"},
        {"calls":[{"name":"team_call","arguments":{"role":"Motion","instructions":"Tune it","purpose":"work"}}],"text":"Tuning"},
        {"calls":[{"name":"team_finish","arguments":{}}],"text":"Done"}
    ]);
    script(&p, which, json!({lead_id.clone(): lead_steps}))?;
    assert_eq!(
        models.advance(&mut p, &mut Host::new())?,
        flow::Status::AwaitingInput("Team for this task".into())
    );
    // The Lead hears the values the card starts from.
    let replies = results(&p, which)?;
    assert!(
        succeeded(which, &replies[0])
            && replies[0]
                .to_string()
                .contains("- Motion (new): new-model, low"),
        "{replies:?}"
    );
    let flow = p.store.workflow(p.task.id)?.unwrap();
    let card = &flow.team_proposal.as_ref().unwrap().roles[0];
    assert_eq!(
        (card.role, card.model.as_ref(), card.effort.as_ref()),
        (None, Some(&other), Some(&low))
    );
    // Approve sends the card's values unchanged; the new role is saved on them.
    let approval: flow::TeamApproval = serde_json::from_value(
        json!({"roles":[{"proposed":0,"model":card.model,"effort":card.effort}]}),
    )?;
    p.store
        .approve_team(p.task.id, flow.revision, &approval, &models.catalog)?;
    let library = p.store.roles()?;
    let motion = library
        .iter()
        .find(|r| r.definition.name == "Motion")
        .expect("the approval saves the new role");
    assert_eq!(
        (
            motion.definition.model.as_ref(),
            motion.definition.effort.as_ref()
        ),
        (Some(&other), Some(&low))
    );
    let motion_id = format!("role-{}", motion.reference.id);
    script(
        &p,
        which,
        json!({lead_id: lead_steps, motion_id.clone(): [{"text":"Tuned"}]}),
    )?;
    assert_eq!(
        models.advance(&mut p, &mut Host::new())?,
        flow::Status::Completed
    );
    // Motion ran on the Lead's model and effort.
    let report = p.store.report(p.task.id)?;
    let run = report
        .attempts
        .iter()
        .find(|run| run.attempt.assignment.role == motion_id)
        .expect("Motion ran");
    assert_eq!(run.attempt.assignment.model, other);
    assert_eq!(
        run.attempt.assignment.selection.as_ref().map(|s| &s.effort),
        Some(&low)
    );
    Ok(())
}

#[test]
fn a_saved_team_lead_proposes_a_missing_role_and_only_the_task_gets_it() -> Result<()> {
    let which = Provider::Codex;
    let mut p = Project::try_new()?;
    let models = setup(&mut p, &[which])?;
    let model = models.catalog[0].model.clone();
    let effort = Effort::Level("high".into());
    for role in p.store.roles()? {
        let mut definition = role.definition;
        definition.model = Some(model.clone());
        definition.effort = Some(effort.clone());
        p.store
            .update_role(role.reference, definition, &models.catalog)?;
    }
    let design = p
        .store
        .roles()?
        .into_iter()
        .find(|r| r.definition.name == "Design")
        .unwrap()
        .reference;
    let saved = bug_fix(&mut p.store)?;
    let workspace = p.root.path().join("saved");
    fs::create_dir(&workspace)?;
    p.task = p.store.create_task_with_crew(
        "Fix the cart, and the empty state looks off too",
        &workspace,
        &app_core::CrewSelection::Saved {
            crew: saved.reference,
        },
    )?;
    p.workspace = workspace;
    let crew = p.store.task_crew_revision(p.task.id)?;
    assert_eq!(crew.reference, saved.reference);
    let lead_id = crew.config.orchestrator.clone().unwrap();
    p.store.start_workflow(
        p.task.id,
        flow::ModelRequest::configured(&crew, &lead_id, None, "Go".into(), "User request".into())?,
    )?;
    let design_id = format!("role-{}", design.id);
    let propose =
        |roles: serde_json::Value| json!({"name":"team_propose","arguments":{"roles":roles}});
    script(
        &p,
        which,
        json!({
            lead_id: [
                {"calls":[propose(json!([{"role_id":design.id,"reason":"The empty state needs design"}]))],
                    "record_input":true,"text":"Proposed"},
                {"calls":[propose(json!([{"role_id":design.id,"reason":"Only the empty state"}]))],
                    "record_input":true,"text":"Proposed again"},
                {"calls":[
                    {"name":"team_call","arguments":{"role":"Design","instructions":"Fix the empty state","purpose":"work"}}
                ],"record_input":true,"text":"Designing"},
                {"calls":[{"name":"team_finish","arguments":{}}],"text":"Done"}
            ],
            design_id: [{"text":"Designed"}]
        }),
    )?;
    let question = flow::Status::AwaitingInput("Add to this team".into());
    assert_eq!(models.advance(&mut p, &mut Host::new())?, question);
    let inputs = evidence(&p, which, "crew-inputs")?;
    // The evidence is JSON, so the addable line ends at an escaped newline.
    let addable = inputs
        .find("Saved roles not on the team")
        .map(|start| &inputs[start..])
        .map(|tail| &tail[..tail.find("\\n").unwrap_or(tail.len())])
        .unwrap_or_default();
    assert!(
        inputs.contains("Team roster")
            && addable.contains("Design")
            && !addable.contains("role_id")
    );

    // A reply rejects the addition; the Lead reads it and may propose again.
    let flow = p.store.workflow(p.task.id)?.unwrap();
    p.store.send_message_at(
        p.task.id,
        "reject",
        "Only for the empty state",
        Some(flow.revision),
    )?;
    assert_eq!(models.advance(&mut p, &mut Host::new())?, question);
    let second = evidence(&p, which, "crew-inputs")?;
    assert!(second
        .lines()
        .nth(1)
        .unwrap()
        .contains("Only for the empty state"));

    let flow = p.store.workflow(p.task.id)?.unwrap();
    let approval: flow::TeamApproval = serde_json::from_value(json!({"roles":[
        {"proposed":0,"model":model,"effort":effort}]}))?;
    p.store
        .approve_team(p.task.id, flow.revision, &approval, &models.catalog)?;
    let team = p.store.task_crew_revision(p.task.id)?;
    assert_ne!(
        team.reference.id, saved.reference.id,
        "the task has its own copy"
    );
    assert_eq!(team.config.origin, Some(saved.reference.id));
    assert_eq!(team.config.name, "Bug fix");
    assert!(team.config.roles.iter().any(|r| r.name == "Design"));
    let kept = p
        .store
        .saved_crews()?
        .into_iter()
        .find(|c| c.reference.id == saved.reference.id)
        .unwrap();
    assert_eq!(
        kept.reference, saved.reference,
        "the saved team is unchanged"
    );
    assert!(kept.config.roles.iter().all(|r| r.name != "Design"));
    assert!(p
        .store
        .saved_crews()?
        .iter()
        .all(|c| c.reference.id != team.reference.id));

    assert_eq!(
        models.advance(&mut p, &mut Host::new())?,
        flow::Status::Completed
    );
    let third = evidence(&p, which, "crew-inputs")?;
    let third = third.lines().nth(2).unwrap();
    assert!(third.contains("Added to the team: Design") && third.contains("Team roster"));
    let rejected: i64 = rusqlite::Connection::open(&p.db)?.query_row(
        "SELECT count(*) FROM events WHERE task_id=?1 AND kind='team_proposal_rejected'",
        [p.task.id],
        |r| r.get(0),
    )?;
    assert_eq!(rejected, 1, "the approval is not a rejection");
    let replies = results(&p, which)?;
    assert!(
        replies[replies.len() - 2..]
            .iter()
            .all(|r| succeeded(which, r)),
        "the added role answers team_call: {replies:?}"
    );
    // The record book counts the copy's calls in the saved team.
    let book = serde_json::to_value(p.store.record_book()?)?;
    let record = book["teams"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["team_id"] == saved.reference.id)
        .unwrap();
    assert!(record["members"]
        .as_array()
        .unwrap()
        .iter()
        .any(|m| m["role_id"] == design.id));
    Ok(())
}

#[test]
fn outside_edits_during_a_lead_turn_wait_for_use_current_files() -> Result<()> {
    use app_core::interactive::{Action, RuntimeConfig, TaskRuntime};
    for which in PROVIDERS {
        // A read role called after the edit, and a Lead turn that just ends.
        for role_call in [true, false] {
            let case = format!("{which:?}, role call {role_call}");
            let mut p = Project::try_new()?;
            let models = setup(&mut p, &[which])?;
            start(
                &mut p,
                request(&models.catalog, which, "orchestrator", flow::Purpose::Work),
                &[],
            )?;
            let original = p
                .store
                .handoff(p.task.id)?
                .checkpoint
                .context("checkpoint")?
                .id;
            let edit = json!({"path": p.workspace.join("external.txt"), "content": "User edit"});
            let first = if role_call {
                json!({"outside_edit":edit,"calls":[call(&p,"verification","review")],"text":"Dispatched"})
            } else {
                json!({"outside_edit":edit,"text":"What next?"})
            };
            script(
                &p,
                which,
                json!({
                    "orchestrator":[first,{"calls":[{"name":"team_finish","arguments":{}}],"text":"Lead finished"}],
                    "verification":[{"text":"Reviewed"}]
                }),
            )?;
            let status = models.advance(&mut p, &mut Host::new());
            if !role_call {
                ensure!(
                    matches!(status, Ok(flow::Status::AwaitingInput(_))),
                    "{case}: {status:?}"
                );
                p.store.send_message(p.task.id, "next", "Continue")?;
                ensure!(
                    models.advance(&mut p, &mut Host::new()).is_err(),
                    "{case}: the message must wait for the user's decision"
                );
            } else {
                ensure!(
                    matches!(status, Ok(flow::Status::Paused(..))),
                    "{case}: {status:?}"
                );
            }
            let paused = p.store.workflow(p.task.id)?.unwrap();
            ensure!(
                paused.workspace_conflict == Some(original),
                "{case}: the edit stays against the checkpoint before the Lead turn"
            );
            let report = p.store.report(p.task.id)?;
            ensure!(report.attempts.len() == 1, "{case}: only the Lead ran");
            let mut runtime = TaskRuntime::try_new(
                &p.db,
                RuntimeConfig {
                    clients: vec![],
                    catalog: models.catalog.clone(),
                    policy: models.policy.clone(),
                },
            )?;
            let mut controller = runtime.open_task(p.task.id)?;
            let snapshot = controller.snapshot()?;
            controller.apply(Action::ReconcileWorkspace {
                session: snapshot.session,
                revision: snapshot.revision,
                workflow_revision: snapshot.workflow_revision,
                checkpoint: snapshot.workspace_conflict.unwrap(),
            })?;
            assert_eq!(
                models.advance(&mut p, &mut Host::new())?,
                flow::Status::Completed,
                "{case}"
            );
            assert_eq!(
                fs::read_to_string(p.workspace.join("external.txt"))?,
                "User edit",
                "{case}"
            );
        }
    }
    Ok(())
}

#[test]
fn an_addition_approved_while_a_role_works_starts_the_lead_beside_it() -> Result<()> {
    approve_addition_while_coding_works(false)
}

#[test]
fn a_stop_right_after_an_addition_is_approved_keeps_the_team_for_resume() -> Result<()> {
    approve_addition_while_coding_works(true)
}

/// The Lead proposes Design while Coding works and the user approves at once.
/// With `stop`, the user also stops the task before the worker has read the
/// approval, then resumes it.
fn approve_addition_while_coding_works(stop: bool) -> Result<()> {
    let which = Provider::Codex;
    let mut p = Project::try_new()?;
    let models = setup(&mut p, &[which])?;
    let model = models.catalog[0].model.clone();
    let effort = Effort::Level("high".into());
    for role in p.store.roles()? {
        let mut definition = role.definition;
        definition.model = Some(model.clone());
        definition.effort = Some(effort.clone());
        p.store
            .update_role(role.reference, definition, &models.catalog)?;
    }
    let design = p
        .store
        .roles()?
        .into_iter()
        .find(|r| r.definition.name == "Design")
        .unwrap()
        .reference;
    let saved = bug_fix(&mut p.store)?;
    let workspace = p.root.path().join("saved");
    fs::create_dir(&workspace)?;
    p.task = p.store.create_task_with_crew(
        "Fix the cart, and the empty state looks off too",
        &workspace,
        &app_core::CrewSelection::Saved {
            crew: saved.reference,
        },
    )?;
    p.workspace = workspace;
    let crew = p.store.task_crew_revision(p.task.id)?;
    let lead_id = crew.config.orchestrator.clone().unwrap();
    let coding_id = crew
        .config
        .roles
        .iter()
        .find(|r| r.name == "Coding")
        .unwrap()
        .id
        .clone();
    p.store.start_workflow(
        p.task.id,
        flow::ModelRequest::configured(&crew, &lead_id, None, "Go".into(), "User request".into())?,
    )?;
    let team_call = |role: &str, purpose: &str| json!({"name":"team_call","arguments":{"role":role,"instructions":"Do your part","purpose":purpose}});
    script(
        &p,
        which,
        json!({
            lead_id.clone(): [
                {"calls":[team_call("Coding","work"),
                    {"name":"team_propose","arguments":{"roles":[{"role_id":design.id,"reason":"The empty state needs design"}]}}],
                    "text":"Proposed"},
                {"calls":[team_call("Design","read_only")],"record_input":true,"text":"Designing"},
                {"calls":[{"name":"team_finish","arguments":{}}],"text":"Done"}
            ],
            coding_id.clone(): [{"text":"Coded","delay":3}],
            format!("role-{}", design.id): [{"text":"Designed"}]
        }),
    )?;
    // The user approves from the app's own connection once the proposal
    // shows, while Coding still works.
    let approved = std::rc::Rc::new(std::cell::RefCell::new(None));
    let (db, task, catalog) = (p.db.clone(), p.task.id, models.catalog.clone());
    let approval: flow::TeamApproval = serde_json::from_value(json!({"roles":[
        {"proposed":0,"model":model,"effort":effort}]}))?;
    let mut host = Host::new();
    let seen = approved.clone();
    host.watch = Some(Box::new(move |moment| {
        if !matches!(moment, Moment::Poll) || matches!(*seen.borrow(), Some(Ok(_))) {
            return;
        }
        let mut app = app_core::Store::open(&db).unwrap();
        let saved = app.workflow(task).unwrap().unwrap();
        if saved.team_proposal.is_some() && app.pending_messages(task).unwrap() == 0 {
            let state = app.task(task).unwrap().state;
            let result = app
                .approve_team(task, saved.revision, &approval, &catalog)
                .map(|()| state)
                .map_err(|error| format!("{error:#}"));
            if stop && result.is_ok() {
                app.cancel_task(task).unwrap();
            }
            *seen.borrow_mut() = Some(result);
        }
    }));
    let status = models.advance(&mut p, &mut host)?;
    assert_eq!(
        *approved.borrow(),
        Some(Ok(TaskState::Running)),
        "The proposal can be approved while the role works"
    );
    let inputs = |p: &Project| evidence(p, which, "crew-inputs");
    if stop {
        // The Stop cancelled the approval's message with the roles. The task
        // keeps the approved team, and the resumed Lead starts under it.
        assert_eq!(status, flow::Status::Interrupted);
        let revision = p.store.workflow(p.task.id)?.unwrap().revision;
        p.store.resume_workflow(p.task.id, revision)?;
        assert_eq!(
            models.advance(&mut p, &mut Host::new())?,
            flow::Status::Completed
        );
        let inputs = inputs(&p)?;
        assert!(
            inputs.contains("Team roster") && inputs.contains("Design"),
            "{inputs}"
        );
        let saved = p.store.workflow(p.task.id)?.unwrap();
        assert_eq!(Some(saved.crew), p.store.task(p.task.id)?.crew);
        return Ok(());
    }
    assert_eq!(status, flow::Status::Completed);
    let inputs = inputs(&p)?;
    assert!(
        inputs.contains("Added to the team: Design") && inputs.contains("Team roster"),
        "{inputs}"
    );
    let report = p.store.report(p.task.id)?;
    let ended = |role: &str| {
        report
            .attempts
            .iter()
            .find(|a| a.attempt.assignment.role == role)
            .and_then(|a| a.attempt.ended_ms)
            .unwrap()
    };
    let second_lead = report
        .attempts
        .iter()
        .filter(|a| a.attempt.assignment.role == lead_id)
        .nth(1)
        .unwrap();
    assert!(
        second_lead.attempt.started_ms < ended(&coding_id),
        "The Lead read the approval beside the working role"
    );
    let saved = p.store.workflow(p.task.id)?.unwrap();
    assert_eq!(Some(saved.crew), p.store.task(p.task.id)?.crew);
    Ok(())
}

/// A team the user saved with the Lead, Coding and Review.
fn bug_fix(store: &mut app_core::Store) -> Result<app_core::CrewRevision> {
    let bindings = store
        .roles()?
        .into_iter()
        .filter(|r| ["Lead", "Coding", "Review"].contains(&r.definition.name.as_str()))
        .map(|r| app_core::RoleBinding {
            role: r.reference,
            required: false,
        })
        .collect::<Vec<_>>();
    store.create_crew_from_roles("Bug fix".into(), &bindings, None)
}

/// A Lead whose CLI dies mid-turn ends its turn's capture, so the next run
/// does not report output that may not have been saved.
#[test]
fn a_lead_that_dies_mid_turn_closes_its_capture() -> Result<()> {
    let which = Provider::Claude;
    let mut p = Project::try_new()?;
    let models = setup(&mut p, &[which])?;
    start(
        &mut p,
        request(&models.catalog, which, "orchestrator", flow::Purpose::Work),
        &[],
    )?;
    script(
        &p,
        which,
        json!({"orchestrator":[
            {"command":"printf ok","text":"Unused","exit_during_approval":0.3},
            {"calls":[{"name":"team_finish","arguments":{}}],"text":"Lead ran again"}]}),
    )?;
    let failed = models.advance(&mut p, &mut Host::new())?;
    ensure!(matches!(failed, flow::Status::Paused(..)), "{failed:?}");
    let page = p.store.timeline(p.task.id, None, 200)?;
    ensure!(
        !page.capture_unfinished,
        "the failed turn left its capture open"
    );
    let status = models.advance(&mut p, &mut Host::new())?;
    ensure!(status == flow::Status::Completed, "{status:?}");
    let page = p.store.timeline(p.task.id, None, 200)?;
    ensure!(
        !page
            .entries
            .iter()
            .any(|e| e.kind == app_core::timeline::TimelineKind::Gap),
        "the next run reported unsaved output"
    );
    Ok(())
}
