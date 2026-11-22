//! A scripted Lead and its roles through each provider's host-tool protocol.
#![allow(
    clippy::unwrap_used,
    reason = "Test fixtures fail immediately when setup fails."
)]
use super::{Project, Provider};
use anyhow::{ensure, Result};
use app_core::providers::NativeApproval;
use app_core::{
    codex, orchestration as flow, AgentStop, AgentToolRun, Attempt, CommandPermission,
    CommandRequest, CommandRun, CommandStop, Effort, ExecutionPreferences, ModelCapabilities,
    ModelPolicy, Policy, Preference, QuotaLimit,
};
use serde_json::json;
use std::fs;
use std::process::Command;

pub const BAD: &str = "def greet(name):\n    return {'message': 'Hello, ' + name + '!'}\n";
pub const GOOD: &str = "def greet(name):\n    return {'message': 'Hello, ' + name.strip() + '!'}\n";
pub fn check() -> CommandRequest {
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
/// A point inside a run where a test acts as the app's other threads would.
pub enum Moment {
    /// A run is being prepared and no execution exists for it yet.
    Preparing,
    /// A role call was admitted.
    RoleAssigned,
    /// The core asks whether the user stopped, once per poll of an execution.
    Poll,
}
pub struct Host {
    pub watch: Option<Box<dyn FnMut(Moment)>>,
    pub allow: bool,
    pub allow_children: bool,
    pub native_command: Option<String>,
    pub cancel: bool,
    /// Reports the user's Stop once set, from another thread.
    pub stop: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    pub calls: usize,
    pub cleanup_requests: usize,
    pub command: CommandRequest,
    pub activity: Vec<String>,
    pub probe_question: Option<(std::path::PathBuf, i64)>,
    /// Writes once to the first role call while it runs.
    pub queue_to_role: Option<std::path::PathBuf>,
    /// Sends the Lead a message just before that direct message.
    pub queue_lead_first: bool,
    /// Sends the Lead a message once, while its first turn runs.
    pub queue_to_lead: Option<std::path::PathBuf>,
    /// Sends the Lead a message once, after its run is prepared and before it starts.
    pub queue_before_lead: Option<std::path::PathBuf>,
    /// Sends the Lead a message once, after its attempt is saved and before its first turn.
    pub queue_before_turn: Option<std::path::PathBuf>,
    /// Sends a message once while a direct turn is prepared: to the role call
    /// the user is talking to when true, to the Lead otherwise.
    pub queue_before_direct: Option<(std::path::PathBuf, bool)>,
    /// Once the second role call starts, writes to the first, which has
    /// ended, and then to the Lead.
    pub queue_behind_writer: Option<std::path::PathBuf>,
}
impl Host {
    pub fn new() -> Self {
        Self {
            watch: None,
            allow: true,
            allow_children: false,
            native_command: None,
            cancel: false,
            stop: None,
            calls: 0,
            cleanup_requests: 0,
            command: check(),
            activity: Vec::new(),
            probe_question: None,
            queue_to_role: None,
            queue_lead_first: false,
            queue_to_lead: None,
            queue_before_lead: None,
            queue_before_turn: None,
            queue_before_direct: None,
            queue_behind_writer: None,
        }
    }
}
/// Sends the Lead the message the queue tests look for in its input.
fn queue_lead_message(path: &std::path::Path, task_id: i64, client_id: &str) {
    let mut store = app_core::Store::open(path).unwrap();
    assert!(store
        .send_message(task_id, client_id, "Also mention the prices")
        .unwrap());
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
        if let Some(watch) = self.watch.as_mut() {
            match &activity {
                Activity::Preparing { .. } => watch(Moment::Preparing),
                Activity::Assigned(a) if a.parent_attempt.is_some() => watch(Moment::RoleAssigned),
                _ => {}
            }
        }
        if let Activity::Preparing { task_id, .. } = &activity {
            if let Some(path) = self.queue_before_lead.take() {
                queue_lead_message(&path, *task_id, "lead-before-start");
            }
            if let Some((path, to_role)) = self.queue_before_direct.clone() {
                let mut store = app_core::Store::open(&path).unwrap();
                if let Some(direct) = store.workflow(*task_id).unwrap().and_then(|f| f.direct) {
                    self.queue_before_direct = None;
                    if to_role {
                        assert!(store
                            .send_message_to(
                                *task_id,
                                "direct-before-start",
                                "And the border",
                                direct.call
                            )
                            .unwrap());
                    } else {
                        queue_lead_message(&path, *task_id, "lead-before-direct");
                    }
                }
            }
        }
        // After the turn was submitted, so the message waits for the next turn.
        let lead = match &activity {
            Activity::Assigned(a) | Activity::Provider { attempt: a, .. }
                if a.parent_attempt.is_none() && a.question_for.is_none() =>
            {
                Some(a.task_id)
            }
            _ => None,
        };
        if let (Some(task_id), Activity::Assigned(_)) = (lead, &activity) {
            if let Some(path) = self.queue_before_turn.take() {
                queue_lead_message(&path, task_id, "lead-before-turn");
            }
        }
        if let (Some(task_id), Activity::Provider { .. }) = (lead, &activity) {
            if let Some(path) = self.queue_to_lead.take() {
                queue_lead_message(&path, task_id, "lead-mid-turn");
            }
        }
        if let (Some((path, original)), Activity::Assigned(attempt)) =
            (self.probe_question.clone(), &activity)
        {
            if attempt.question_for.is_some() {
                self.probe_question = None;
                // A second message during a direct turn waits for it.
                let mut store = app_core::Store::open(&path).unwrap();
                assert!(store
                    .send_message_to(attempt.task_id, "while-running", "While running", original)
                    .unwrap());
            }
        }
        if let Activity::Assigned(attempt) = &activity {
            if attempt.parent_attempt.is_some() {
                if let Some(path) = self.queue_behind_writer.clone() {
                    let mut store = app_core::Store::open(&path).unwrap();
                    let calls = store.workflow(attempt.task_id).unwrap().unwrap().calls;
                    if let [first, second, ..] = calls.as_slice() {
                        assert_eq!(second.attempt_id, attempt.id);
                        self.queue_behind_writer = None;
                        assert!(store
                            .send_message_to(
                                attempt.task_id,
                                "behind-writer",
                                "Use ink",
                                first.attempt_id
                            )
                            .unwrap());
                        queue_lead_message(&path, attempt.task_id, "lead-behind-direct");
                    }
                }
                if let Some(path) = self.queue_to_role.take() {
                    let mut store = app_core::Store::open(&path).unwrap();
                    if self.queue_lead_first {
                        assert!(store
                            .send_message(attempt.task_id, "to-lead", "Also make the text Save")
                            .unwrap());
                    }
                    assert!(store
                        .send_message_to(
                            attempt.task_id,
                            "to-role",
                            "Change the design",
                            attempt.id
                        )
                        .unwrap());
                }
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
        if let Some(watch) = self.watch.as_mut() {
            watch(Moment::Poll);
        }
        let stopped = self
            .stop
            .as_ref()
            .is_some_and(|stop| stop.load(std::sync::atomic::Ordering::SeqCst));
        Ok((self.cancel || stopped) && !matches!(active, flow::Active::Task(_)))
    }
}
pub struct Models {
    pub clients: Vec<flow::Client>,
    pub catalog: Vec<ModelCapabilities>,
    pub policy: Policy,
}
impl Models {
    pub fn advance(&self, p: &mut Project, host: &mut impl flow::Host) -> Result<flow::Status> {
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
pub fn setup(p: &mut Project, providers: &[Provider]) -> Result<Models> {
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
pub fn request(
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
pub fn start(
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

pub fn git(p: &Project, args: &[&str]) -> Result<()> {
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

pub fn call(p: &Project, role: &str, purpose: &str) -> serde_json::Value {
    call_with(p, role, purpose, &format!("Plain instruction for {role}"))
}
pub fn call_with(p: &Project, role: &str, purpose: &str, instructions: &str) -> serde_json::Value {
    let crew = p.store.task_crew_revision(p.task.id).unwrap();
    assert!(crew.config.roles.iter().any(|r| r.id == role));
    json!({"name":"team_call","arguments":{"role":role,"instructions":instructions,"purpose":purpose}})
}
pub fn script(p: &Project, which: Provider, rows: serde_json::Value) -> Result<()> {
    fs::write(
        p.root.path().join(which.name()).join("crew-workflow.json"),
        serde_json::to_vec(&rows)?,
    )?;
    p.mode(which, "crew-tools")
}
pub fn evidence(p: &Project, which: Provider, name: &str) -> Result<String> {
    Ok(fs::read_to_string(
        p.root.path().join(which.name()).join(name),
    )?)
}
pub fn results(p: &Project, which: Provider) -> Result<Vec<serde_json::Value>> {
    evidence(p, which, "crew-results")?
        .lines()
        .map(|line| Ok(serde_json::from_str(line)?))
        .collect()
}
pub fn succeeded(which: Provider, result: &serde_json::Value) -> bool {
    if which == Provider::Codex {
        result["success"] == true
    } else {
        result["isError"] == false
    }
}
