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
    CommandPermission, CommandRequest, CommandRun, CommandStop, Effort, ExecutionPreferences,
    ModelCapabilities, ModelPolicy, Policy, Preference, QuotaLimit, StopEvidence, TaskState,
};
use serde_json::json;
use std::fs;
use std::process::Command;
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
    allow_children: bool,
    native_command: Option<String>,
    cancel: bool,
    calls: usize,
    cleanup_requests: usize,
    command: CommandRequest,
    activity: Vec<String>,
    probe_question: Option<(std::path::PathBuf, i64)>,
}
impl Host {
    fn new() -> Self {
        Self {
            allow: true,
            allow_children: false,
            native_command: None,
            cancel: false,
            calls: 0,
            cleanup_requests: 0,
            command: check(),
            activity: Vec::new(),
            probe_question: None,
        }
    }
}
impl flow::Host for Host {
    fn approval(&mut self, request: &NativeApproval) -> Result<Option<codex::ApprovalDecision>> {
        let approve = match request {
            NativeApproval::Codex(_) => self.allow,
            NativeApproval::Claude(r) => {
                r.params["tool_name"] == "Write"
                    || (r.params["tool_name"] == "Bash"
                        && self
                            .native_command
                            .as_ref()
                            .is_some_and(|command| r.params["input"]["command"] == *command))
                    || (self.allow_children
                        && matches!(r.params["tool_name"].as_str(), Some("Agent" | "Read")))
            }
        };
        Ok(Some(if approve {
            codex::ApprovalDecision::Approve
        } else {
            codex::ApprovalDecision::Decline
        }))
    }
    fn activity(&mut self, activity: flow::Activity<'_>) {
        use flow::{Activity, ProviderEvent};
        if let (Some((path, original)), Activity::Assigned(attempt)) =
            (&self.probe_question, &activity)
        {
            if attempt.question_for.is_some() {
                let mut store = app_core::Store::open(path).unwrap();
                let revision = store.workflow(attempt.task_id).unwrap().unwrap().revision;
                assert!(store
                    .ask_role(attempt.task_id, revision, *original, "While running")
                    .is_err());
            }
        }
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
                };
                format!("provider:{}:{detail}", attempt.id)
            }
            Activity::Settling(a) => format!("settling:{}", a.id),
            Activity::Stopped { attempt, evidence } => {
                format!("stopped:{}:{}", attempt.id, evidence.confirmed())
            }
            Activity::RoleCall { parent, request } => {
                format!("role:{}:{}", parent.id, request.role)
            }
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
    fn command_stop(&mut self, command: &CommandRun) -> Result<CommandStop> {
        self.cleanup_requests += 1;
        Ok(CommandStop { scope: app_core::StopScope::AllWriters, command_id: Some(command.id), external_writers_stopped: true,
            detail: "the independently fixed fixture check only imports the temporary API and creates no detached or remote work".into(), confirmed_by: None })
    }
    fn agent_stop(
        &mut self,
        attempt: &Attempt,
        turn_id: &str,
        _: &[AgentToolRun],
    ) -> Result<Option<AgentStop>> {
        self.cleanup_requests += 1;
        Ok(Some(AgentStop { scope: app_core::StopScope::AllWriters, attempt_id: attempt.id, turn_id: turn_id.into(), external_writers_stopped: true,
            detail: "this protocol peer runs only the fixture's fixed local subprocesses, which create no detached or remote work".into() }))
    }
    fn cancelled(&mut self, active: flow::Active) -> Result<bool> {
        Ok(self.cancel && !matches!(active, flow::Active::Task(_)))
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
        let mut configured = client.configured();
        let d = configured.discover(&mut p.store, &p.workspace)?;
        let caps = d.capabilities();
        configured.accept_discovery(&d)?;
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
        clients.push(configured);
        catalog.extend(caps);
    }
    Ok(Models {
        clients,
        catalog,
        policy: Policy {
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
    speed: Default::default(),
        role: role.into(), function: None, model: cap.model.clone(),
        effort: Effort::Level("high".into()),
        purpose, instructions: "Fix the API greeting so whitespace around a name is stripped, then verify independently.".into(), reason: "fixture model decision".into(),
    }
}
fn start(
    p: &mut Project,
    initial: flow::ModelRequest,
    roles: &[flow::ModelRequest],
) -> Result<flow::Workflow> {
    let crew = p.store.default_crew()?;
    let mut config = crew.config;
    config.preferences = ExecutionPreferences {
        speed: Default::default(),
        model: Preference::Fixed(initial.model.clone()),
        effort: Preference::Fixed(initial.effort.clone()),
    };
    for role in &mut config.roles {
        role.definition = None;
        role.execution.model = Some(Preference::Fixed(initial.model.clone()));
        role.execution.effort = Some(Preference::Fixed(initial.effort.clone()));
    }
    let requests = std::iter::once(&initial).chain(roles);
    for request in requests {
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
    let saved = p.store.update_crew(crew.reference, config)?;
    p.pin_fixture_team(saved.reference)?;
    p.store.start_workflow(p.task.id, initial)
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
#[ignore = "requires an explicitly selected Claude subscription; consumes model usage"]
fn live_claude_orchestration_measures_input_and_cache() -> Result<()> {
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
        fn command_permission(
            &mut self,
            request: &CommandRequest,
        ) -> Result<Option<CommandPermission>> {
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
    let mut p = Project::try_new()?;
    fs::write(p.workspace.join("api.py"), BAD)?;
    git(&p, &["init", "-q"])?;
    git(&p, &["add", "api.py"])?;
    git(&p, &["commit", "-qm", "fixture"])?;
    let instructions = format!("Use the implementation and verification role tools. Have the implementation role fix api.py so greet strips surrounding whitespace before greeting. The exact required Python source is {GOOD:?}; edit the file with the native Edit or Write tool and do not run other commands in this fixture. The independently authorized fixture command is {}. Have a fresh read-only verification session inspect the implementation and run exactly this command; no other command is authorized. No clarification is needed.", "python3 -B -c \"import api; assert api.greet(' Ada ') == {'message': 'Hello, Ada!'}\"");
    p.task = p.store.create_git_task(&instructions, &p.workspace)?;
    p.workspace = p.task.workspace.clone();
    let live = support::Client::live(Provider::Claude)?;
    let mut configured = live.configured();
    let discovery = configured.discover(&mut p.store, &p.workspace)?;
    configured.accept_discovery(&discovery)?;
    let caps = discovery.capabilities();
    let available: Vec<_> = caps.iter().map(|c| c.model.model.clone()).collect();
    let selected = caps
        .into_iter()
        .find(|c| c.model.model == live.model)
        .ok_or_else(|| {
            anyhow::anyhow!("explicit live model is not discovered; available: {available:?}")
        })?;
    let policy = Policy {
        revision: "orchestration-live-claude-fixture".into(),
        models: vec![ModelPolicy {
            model: selected.model.clone(),
            allow_workspace_write: true,
            // No the app cap for the measurement: the subscription's own limit
            // still applies, and the observed usage is printed for the record.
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
            "LIVE_QUOTA window={} used_percent={} resets_ms={}",
            o.bucket.window, o.used_percent, o.resets_ms
        );
    }
    let catalog = vec![selected];
    let mut first = request(
        &catalog,
        Provider::Claude,
        "orchestrator",
        flow::Purpose::Work,
    );
    first.effort = Effort::Level("low".into());
    first.instructions = instructions;
    first.reason =
        "explicit live fixture bootstrap; subsequent roles are native crew tool calls".into();
    let mut implementation = first.clone();
    implementation.role = "implementation".into();
    let mut review = first.clone();
    review.role = "verification".into();
    review.purpose = flow::Purpose::Review;
    start(&mut p, first, &[implementation, review])?;
    let clients = vec![configured];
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
    eprintln!("LIVE_REPORT {}", serde_json::to_string(&report)?);
    // Diagnostics for a stalled run: every native tool run with its status and
    // the task timeline, plus a copy of the database when APP_LIVE_KEEP names
    // a directory, so a failure can be read after the fixture is gone.
    for run in p.store.agent_tools(p.task.id, 0, 200)? {
        eprintln!(
            "LIVE_TOOL attempt={} turn={} status={:?} tool={}",
            run.attempt_id,
            run.turn_id,
            run.status,
            serde_json::to_string(&run.tool)?
                .chars()
                .take(300)
                .collect::<String>()
        );
    }
    let timeline = app_core::timeline::TimelineReader::open(&p.db)?;
    for entry in timeline.history(p.task.id, None, 200)?.entries {
        eprintln!(
            "LIVE_EVENT seq={} kind={:?} text={} detail={}",
            entry.seq,
            entry.kind,
            entry.text.chars().take(200).collect::<String>(),
            entry.detail.chars().take(300).collect::<String>()
        );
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
    Ok(())
}

fn call(p: &Project, role: &str, purpose: &str) -> serde_json::Value {
    let crew = p.store.task_crew_revision(p.task.id).unwrap();
    let index = crew.config.roles.iter().position(|r| r.id == role).unwrap();
    json!({"name":format!("team_role_{index}"),"arguments":{"instructions":format!("Plain instruction for {role}"),"purpose":purpose}})
}
fn script(p: &Project, which: Provider, rows: serde_json::Value) -> Result<()> {
    fs::write(
        p.root.path().join(which.name()).join("crew-workflow.json"),
        serde_json::to_vec(&rows)?,
    )?;
    p.mode(which, "crew-tools")
}
fn evidence(p: &Project, which: Provider, name: &str) -> Result<String> {
    Ok(fs::read_to_string(
        p.root.path().join(which.name()).join(name),
    )?)
}
fn results(p: &Project, which: Provider) -> Result<Vec<serde_json::Value>> {
    evidence(p, which, "crew-results")?
        .lines()
        .map(|line| Ok(serde_json::from_str(line)?))
        .collect()
}
fn succeeded(which: Provider, result: &serde_json::Value) -> bool {
    if which == Provider::Codex {
        result["success"] == true
    } else {
        result["isError"] == false
    }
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
        assert!(
            inputs
                .lines()
                .last()
                .unwrap()
                .contains("Trim surrounding whitespace"),
            "The choice meaning reaches the native lead: {which:?}"
        );
        if which == Provider::Codex {
            assert!(!p.store.report(p.task.id)?.attempts[1].inputs[0].resumed);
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
    // A Codex lead keeps reporting usage and rate limits while it waits for a
    // role's result. The app reads none of it until the role ends, then reads it
    // all while refreshing quota before the result goes back.
    let mut p = Project::try_new()?;
    let models = setup(&mut p, &[Provider::Codex])?;
    let first = request(
        &models.catalog,
        Provider::Codex,
        "orchestrator",
        flow::Purpose::Work,
    );
    start(&mut p, first, &[])?;
    let calls = json!([call(&p, "implementation", "work"), {"name":"team_finish","arguments":{}}]);
    script(
        &p,
        Provider::Codex,
        json!({
            "orchestrator":[{"calls":calls,"chatter":200,"text":"Final plain response"}],
            "implementation":[{"delay":2,"text":"Plain implementation report"}]
        }),
    )?;
    let status = models.advance(&mut p, &mut Host::new())?;
    assert_eq!(status, flow::Status::Completed, "{status:?}");
    let replies = results(&p, Provider::Codex)?;
    assert_eq!(replies.len(), 2, "{replies:#?}");
    assert!(replies[0]
        .to_string()
        .contains("Plain implementation report"));
    Ok(())
}

#[test]
fn stale_capped_native_approval_reaches_the_limit_question_after_cleanup() -> Result<()> {
    use app_core::interactive::{RuntimeConfig, TaskRuntime};
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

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
                    limit.max_age_ms = 5_000;
                    if limit.window == "300m" {
                        limit.max_percent = 5.;
                    }
                }
                self.runtime.set_policy(policy)?;
                self.pending_since = Some(Instant::now());
            }
            if self.pending_since.unwrap().elapsed() <= Duration::from_millis(5_100) {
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
        fn command_permission(
            &mut self,
            request: &CommandRequest,
        ) -> Result<Option<CommandPermission>> {
            self.host.command_permission(request)
        }
        fn command_stop(&mut self, command: &CommandRun) -> Result<CommandStop> {
            self.host.command_stop(command)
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
        let leases: i64 = db.query_row("SELECT (SELECT count(*) FROM leases WHERE task_id=?1) + (SELECT count(*) FROM command_leases WHERE task_id=?1)", [p.task.id], |row| row.get(0))?;
        assert_eq!(leases, 0, "{which:?}");
        host.runtime.shutdown()?;
    }
    Ok(())
}

#[test]
fn a_role_that_reaches_its_limit_asks_about_that_role_with_the_workspace_free() -> Result<()> {
    // The lead's own session is stopped without a provider report when a role
    // it called cannot be admitted. The limit question must still reach the
    // user, about the role and its model, not the lead's.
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
    // The app confirmed the lead's stop by its scan; the user did not.
    let texts: Vec<_> = p
        .store
        .timeline(p.task.id, None, 200)?
        .entries
        .into_iter()
        .map(|e| e.text)
        .collect();
    assert!(
        texts.iter().any(|t| t == "Stop confirmed by scan"),
        "{texts:?}"
    );
    assert!(!texts.iter().any(|t| t == "Stop confirmed"), "{texts:?}");
    Ok(())
}

#[test]
fn role_tools_preserve_lead_judgment_and_reuse_work_sessions() -> Result<()> {
    for which in PROVIDERS {
        let mut p = Project::try_new()?;
        let models = setup(&mut p, &[which])?;
        let first = request(&models.catalog, which, "orchestrator", flow::Purpose::Work);
        start(&mut p, first, &[])?;
        let calls = json!([
            call(&p,"implementation","work"),
            call(&p,"implementation","review"),
            call(&p,"verification","review"),
            call(&p,"implementation","work"),
            {"name":"team_finish","arguments":{}},
            call(&p,"verification","review"),
            {"name":"team_finish","arguments":{}}
        ]);
        script(
            &p,
            which,
            json!({
                "orchestrator":[{"calls":calls,"text":"Final plain response"}],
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
        assert_eq!(replies.len(), 7, "{which:?}: {replies:#?}");
        assert_eq!(
            replies
                .iter()
                .map(|r| succeeded(which, r))
                .collect::<Vec<_>>(),
            vec![true; 7],
            "{which:?}: {replies:#?}"
        );
        assert!(replies[0]
            .to_string()
            .contains("Plain implementation report"));
        let workflow = p.store.workflow(p.task.id)?.unwrap();
        assert_eq!(
            workflow.last_response.as_deref(),
            Some("Final plain response")
        );
        assert_eq!(workflow.calls.len(), 5);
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
                    "calls":[call(&p,"implementation","work"),call(&p,"implementation","work"),
                        {"name":"team_finish","arguments":{}}],
                    "text":"Finished the boundary check"
                }],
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
        assert_eq!(report.attempts.len(), 3);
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
            matches!(status,flow::Status::Paused(ref reason) if reason.contains("This CLI cannot lead")),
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
        host: Host,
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
        fn cancelled(&mut self, active: flow::Active) -> Result<bool> {
            Ok(matches!(active,flow::Active::Model(id) if self.child==Some(id)))
        }
        fn command_permission(&mut self, r: &CommandRequest) -> Result<Option<CommandPermission>> {
            self.host.command_permission(r)
        }
        fn command_stop(&mut self, r: &CommandRun) -> Result<CommandStop> {
            self.host.command_stop(r)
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
        let status = models.advance(
            &mut p,
            &mut Cancel {
                host: Host::new(),
                child: None,
            },
        )?;
        assert_eq!(status, flow::Status::Interrupted, "{which:?}: {status:?}");
        assert!(p.store.report(p.task.id)?.attempts.iter().all(|a| a
            .attempt
            .stop
            .as_ref()
            .is_some_and(StopEvidence::confirmed)));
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
    let original = p.store.workflow(p.task.id)?.unwrap().checkpoint;
    fs::write(p.workspace.join("external.txt"), "Keep this edit")?;
    script(
        &p,
        which,
        json!({"orchestrator":[{
            "calls":[{"name":"team_finish","arguments":{}}],"text":"Accepted files"
        }]}),
    )?;
    let status = models.advance(&mut p, &mut Host::new())?;
    assert!(matches!(status, flow::Status::Paused(_)), "{status:?}");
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
            "orchestrator":[{"calls":[call(&p,"implementation","work"),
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
        2,
        "History must not create an attempt"
    );
    assert_eq!(report.calls.lead, 1);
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
        // An old materialized card must acquire its stable ID on the first open,
        // before a user can select it and ask a role for more evidence.
        rusqlite::Connection::open(&p.db)?.execute(
            "UPDATE thread_items SET id='question-legacy',data=json_set(data,'$.value.question.id','question') WHERE task_id=?1 AND id=?2",
            rusqlite::params![p.task.id, original.id],
        )?;
        let upgraded = question(&p)?;
        assert_eq!(upgraded.id, original.id);
        assert!(upgraded.revision > original.revision);
        assert_eq!(
            question(&p)?.revision,
            upgraded.revision,
            "Opening again does not rewrite the card"
        );
        let call = p.store.workflow(p.task.id)?.unwrap().calls[0].attempt_id;
        let mut previous_revision = upgraded.revision;
        for prompt in ["Explain the evidence", "Explain it again"] {
            let revision = p.store.workflow(p.task.id)?.unwrap().revision;
            p.store.ask_role(p.task.id, revision, call, prompt)?;
            let hidden = p.store.thread_changes(p.task.id, previous_revision)?;
            assert!(
                hidden.deleted.contains(&original.id),
                "The card hides while the role answers"
            );
            assert_eq!(
                models.advance(&mut p, &mut Host::new())?,
                flow::Status::AwaitingInput(text.into())
            );
            let restored = question(&p)?;
            assert_eq!(
                restored.id, original.id,
                "A role answer resumes the original question: {which:?}"
            );
            assert_eq!(restored.ordinal, original.ordinal);
            assert!(restored.revision > hidden.head_revision);
            let delta = p.store.thread_changes(p.task.id, hidden.head_revision)?;
            assert!(delta.items.iter().any(|item| item.id == original.id));
            assert!(
                !delta.deleted.contains(&original.id),
                "A restored item is no longer a tombstone"
            );
            previous_revision = restored.revision;
        }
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

#[test]
fn direct_role_questions_resume_read_only_without_opening_the_lead() -> Result<()> {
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
                "orchestrator":[{"calls":[call(&p,"implementation","work"),
                    {"name":"team_finish","arguments":{}}],"text":"Lead finished"}],
                "implementation":[
                    {"write":{"path":"history.txt","content":"original"},"text":"Original role report"},
                    {"write":{"path":"history.txt","content":"forbidden"},"text":"Role answer","record_input":true},
                    {"text":"Another role answer","record_input":true,
                        "native_commands":[["/bin/sh","-c","printf forbidden > history.txt"]],
                        "command":"printf forbidden > history.txt"},
                    {"text":"Back to work"}]
            }),
        )?;
        assert_eq!(
            models.advance(&mut p, &mut Host::new())?,
            flow::Status::Completed
        );
        let flow = p.store.workflow(p.task.id)?.unwrap();
        let original = flow.calls[0].attempt_id;
        let original_blocks = |page: &app_core::thread::ThreadPage| {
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
            assert!(branch.blocks.iter().any(|block| matches!(
                block,
                app_core::thread::Block::Files { files, .. }
                    if files.iter().any(|file| std::path::Path::new(&file.path).file_name().is_some_and(|name| name == "history.txt"))
            )), "The original role must retain its file chip: {which:?}, {:?}", branch.blocks);
            serde_json::to_value(&branch.blocks).unwrap()
        };
        let before_question = original_blocks(&p.store.thread_open(p.task.id, 100)?);
        p.store
            .ask_role(p.task.id, flow.revision, original, "What did you check?")?;
        assert!(p
            .store
            .ask_role(p.task.id, flow.revision, original, "Overlap")
            .is_err());
        let accepted = p.store.thread_open(p.task.id, 100)?;
        assert_eq!(original_blocks(&accepted), before_question);
        assert!(
            serde_json::to_string(&accepted.items)?.contains("What did you check?"),
            "An accepted question must be visible before an attempt starts: {which:?}"
        );
        let paused = flow::advance(
            &mut p.store,
            p.task.id,
            &[],
            &models.catalog,
            &models.policy,
            &mut Host::new(),
        )?;
        assert!(matches!(paused, flow::Status::Paused(_)));
        assert_eq!(p.store.report(p.task.id)?.attempts.len(), 2);
        p.reopen()?;
        assert_eq!(
            original_blocks(&p.store.thread_open(p.task.id, 100)?),
            before_question
        );
        assert!(
            serde_json::to_string(&p.store.thread_open(p.task.id, 100)?.items)?
                .contains("What did you check?")
        );
        let mut host = Host::new();
        host.probe_question = Some((p.db.clone(), original));
        let status = models.advance(&mut p, &mut host)?;
        assert_eq!(status, flow::Status::Completed, "{which:?}");
        assert_eq!(
            fs::read_to_string(p.workspace.join("history.txt"))?,
            "original"
        );
        let report = p.store.report(p.task.id)?;
        assert_eq!(report.attempts.len(), 3);
        assert_eq!(report.calls.lead, 1);
        assert_eq!(report.calls.worker, 2);
        let answer = &report.attempts[2];
        assert!(answer.inputs[0].resumed, "{which:?}");
        assert!(!answer.inputs[0].lead);
        assert_eq!(answer.attempt.assignment.role, "implementation");
        assert_eq!(
            answer.attempt.assignment.purpose,
            Some(flow::Purpose::ReadOnly)
        );
        assert_eq!(
            answer.attempt.assignment.model.account,
            report.attempts[1].attempt.assignment.model.account
        );
        assert!(
            !answer.usage.is_empty(),
            "The role account must retain question usage"
        );
        let page = p.store.thread_open(p.task.id, 100)?;
        assert_eq!(original_blocks(&page), before_question);
        let branch = page
            .items
            .iter()
            .find_map(|i| match &i.value {
                app_core::thread::Item::Branch { branch } if branch.attempt_id == original => {
                    Some(branch)
                }
                _ => None,
            })
            .unwrap();
        assert_eq!(branch.replies.len(), 1);
        assert_eq!(branch.replies[0].question, "What did you check?");
        assert_eq!(branch.replies[0].attempts.len(), 1);
        assert!(serde_json::to_string(&branch.replies)?.contains("Role answer"));
        assert_eq!(
            p.store
                .workflow(p.task.id)?
                .unwrap()
                .last_response
                .as_deref(),
            Some("Lead finished")
        );
        p.reopen()?;
        assert_eq!(
            original_blocks(&p.store.thread_open(p.task.id, 100)?),
            before_question
        );
        let revision = p.store.workflow(p.task.id)?.unwrap().revision;
        p.store
            .ask_role(p.task.id, revision, original, "What did you check?")?;
        let mut command_host = Host::new();
        command_host.native_command = Some("printf forbidden > history.txt".into());
        assert_eq!(
            models.advance(&mut p, &mut command_host)?,
            flow::Status::Completed
        );
        assert_eq!(p.store.report(p.task.id)?.calls.lead, 1);
        let page = p.store.thread_open(p.task.id, 100)?;
        assert_eq!(original_blocks(&page), before_question);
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
        assert_eq!(
            branch.replies.len(),
            2,
            "Identical questions remain distinct"
        );
        assert_ne!(branch.replies[0].id, branch.replies[1].id);
        assert!(branch.replies.iter().all(|q| q.attempts.len() == 1));
        assert_eq!(
            fs::read_to_string(p.workspace.join("history.txt"))?,
            "original"
        );
        p.store
            .send_message(p.task.id, "continue-work", "Continue the work")?;
        assert_eq!(
            models.advance(&mut p, &mut Host::new())?,
            flow::Status::Completed
        );
        let report = p.store.report(p.task.id)?;
        let work = report.attempts.last().unwrap();
        assert!(
            work.inputs[0].resumed,
            "Work must resume the latest role conversation: {which:?}"
        );
        assert_eq!(
            work.usage[0].input_tokens,
            Some(if which == Provider::Claude { 60 } else { 100 }),
            "The question's tokens must not be charged again: {which:?}"
        );
        let revision = p.store.workflow(p.task.id)?.unwrap().revision;
        p.store.ask_role(
            p.task.id,
            revision,
            original,
            "What changed after the question?",
        )?;
        assert_eq!(
            models.advance(&mut p, &mut Host::new())?,
            flow::Status::Completed
        );
        let report = p.store.report(p.task.id)?;
        let answer = report.attempts.last().unwrap();
        assert!(answer.inputs[0].resumed);
        assert_eq!(
            answer.usage[0].input_tokens,
            Some(if which == Provider::Claude { 60 } else { 100 }),
            "A later question must use the latest baseline from the shared conversation: {which:?}"
        );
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
                "orchestrator":[{"calls":[call(&p,"verification","review"),
                    {"name":"team_finish","arguments":{}}],"text":"Lead finished"}],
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
        p.store.ask_role(
            p.task.id,
            flow.revision,
            flow.calls[0].attempt_id,
            "What was reviewed?",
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
        assert_eq!(report.calls.lead, 1);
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
        assert_eq!(branch.replies[0].attempts.len(), report.attempts.len() - 2);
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
            "orchestrator":[{"calls":[call(&p,"verification","review"),
                {"name":"team_finish","arguments":{}}],"text":"Lead finished"}],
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
        .ask_role(p.task.id, flow.revision, original, "What changed?")?;
    assert!(matches!(
        models.advance(&mut p, &mut Host::new())?,
        flow::Status::Paused(_)
    ));
    let paused = p.store.workflow(p.task.id)?.unwrap();
    assert_eq!(
        paused.workspace_conflict, paused.checkpoint,
        "The role question must expose the existing workspace recovery action"
    );
    assert!(paused.workspace_conflict.is_some());
    assert_eq!(p.store.report(p.task.id)?.attempts.len(), 2);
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
    assert!(!snapshot.can_run && !snapshot.can_ask_role && snapshot.can_cancel);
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
    assert_eq!(p.store.report(p.task.id)?.calls.lead, 1);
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
            matches!(&status, flow::Status::Paused(error) if error.contains("excluded Task Lead tool Workflow")),
            "{status:?}"
        );
        let report = p.store.report(p.task.id)?;
        let attempt = &report.attempts.last().unwrap().attempt;
        assert_eq!(attempt.outcome, Some(app_core::Outcome::Failed));
        assert!(attempt.stop.as_ref().unwrap().owned_processes_stopped);
        let state = app_core::claude::ClaudeAttempt::saved(&p.store, attempt.id)?.unwrap();
        assert!(state.protocol_failed);
        assert_eq!(state.resumed, resumed);
        assert_eq!(host.calls, 0);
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
                        "Claude additional billing is enabled or its status needs refreshing"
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
                    json!({"orchestrator":[{"text":"Reported role failure","calls":[
                    call(&p,"implementation","read_only"),
                    {"name":"team_finish","arguments":{}}
                ]}],"implementation":[failed]})
                } else {
                    json!({"orchestrator":[failed]})
                },
            )?;
            let status = models.advance(&mut p, &mut Host::new())?;
            let reason = format!("Quota authorization failed: {message}");
            if delegated {
                assert_eq!(status, flow::Status::Completed);
                let replies = results(&p, provider)?;
                assert!(!succeeded(provider, &replies[0]));
                assert!(replies[0]
                    .to_string()
                    .contains(&format!("Role failed: {reason}")));
                let reopened = app_core::Store::open(&p.db)?;
                let flow = reopened.workflow(p.task.id)?.unwrap();
                assert_eq!(
                    flow.calls[0].report.as_deref(),
                    Some(format!("Role failed: {reason}").as_str())
                );
            } else {
                assert_eq!(status, flow::Status::Paused(reason.clone()));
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
