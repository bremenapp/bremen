#![cfg(target_os = "macos")]
//! Opt-in subscription probes, one short turn per invocation in a temporary workspace.
//! Set `APP_ANTIGRAVITY_BIN`, `APP_ANTIGRAVITY_MODEL` and `APP_ANTIGRAVITY_CASE`
//! (denial or mcp). Evidence and private CLI state are retained in the printed
//! temporary directory. Never run this target without explicit subscription approval.
use anyhow::{ensure, Context, Result};
use app_core::conversations::{ConversationPhase, ConversationRuntime, ConversationSettings};
use app_core::providers::{Client, Provider};
use app_core::work::{TaskDetails, TeamDefinition, TeamRole, TeamVersion};
use app_core::{Billing, Effort, EffortSupport, ExecutionPreferences, ExecutionSelection};
use app_core::{ModelPolicy, Outcome, Policy, QuotaLimit, Store};
use serde_json::json;
use std::fs;
use std::time::{Duration, Instant};

#[test]
#[ignore = "requires explicit Antigravity CLI/model/case; consumes one real subscription turn"]
fn subscription_approval_and_work_tools() -> Result<()> {
    let executable = std::env::var_os("APP_ANTIGRAVITY_BIN").context("set APP_ANTIGRAVITY_BIN")?;
    let model = std::env::var("APP_ANTIGRAVITY_MODEL")?;
    let case = std::env::var("APP_ANTIGRAVITY_CASE")?;
    ensure!(matches!(case.as_str(), "denial" | "mcp"), "unknown case");
    ensure!(
        model.starts_with("gemini-"),
        "use an Antigravity Gemini model"
    );
    let root = tempfile::tempdir()?.keep().canonicalize()?;
    eprintln!("Evidence directory: {}", root.display());
    let workspace = root.join("workspace");
    fs::create_dir(&workspace)?;
    let database = root.join("probe.sqlite");
    let mut store = Store::open(&database)?;
    let mut client = Client::new(Provider::Antigravity, executable.into());
    let discovery = client.discover(&mut store, &workspace)?;
    client.accept_discovery(&discovery)?;
    let capability = discovery
        .capabilities()
        .into_iter()
        .find(|c| c.model.model == model)
        .context("model absent from current catalog")?;
    let effort = match &capability.effort {
        EffortSupport::Levels(levels) => levels[0].as_str().into(),
        EffortSupport::ModelDefined => Effort::ModelDefined,
    };
    let settings = ConversationSettings {
        model: capability.model.clone(),
        billing: Billing::Subscription,
        selection: ExecutionSelection::resolve(
            ExecutionPreferences::default(), &capability.model, effort,
            "Explicit subscription validation".into(), std::slice::from_ref(&capability),
        )?,
        instructions: "Use only the requested tools. Do not delegate or retry a denied action. Keep the final response to one sentence.".into(),
        writes_workspace: true,
    };
    let policy = Policy {
        revision: "antigravity-approval-probe".into(),
        account_credits: Default::default(),
        models: vec![ModelPolicy {
            model: settings.model.clone(),
            allow_workspace_write: true,
            limits: discovery
                .observations()
                .iter()
                .filter(|o| o.bucket.product == settings.model.product)
                .map(|o| QuotaLimit {
                    continue_until_reset: None,
                    window: o.bucket.window.clone(),
                    max_percent: 80.,
                    max_age_ms: 120_000,
                })
                .collect(),
        }],
    };
    let mut runtime = ConversationRuntime::new();
    let mut work_task = None;
    let id = if case == "denial" {
        let conversation = store.create_conversation(&workspace, settings)?;
        store.send_conversation_message(conversation.id, "probe",
            "In the assigned temporary workspace, use run_command exactly once with CommandLine `printf bremen-approval-probe` and Cwd set to the workspace. Do not use other tools, create files, or retry if denied. Then stop.", None)?;
        eprintln!("Submitting one Antigravity turn: {case}, {model}");
        runtime.start(Store::open(&database)?, conversation.id, client, policy)?;
        conversation.id
    } else {
        let team = store.create_work_team(TeamDefinition {
            name: "Subscription probe".into(),
            coordinator_role_id: "probe".into(),
            roles: vec![TeamRole {
                id: "probe".into(),
                name: "Probe".into(),
                settings,
            }],
        })?;
        let task = store.create_work_task(
            TaskDetails {
                title: "MCP probe".into(),
                goal: "Verify a local report".into(),
            },
            &workspace,
            TeamVersion {
                id: team.id,
                revision: team.revision,
            },
        )?;
        work_task = Some(task.id);
        let (start, created) = store.prepare_work_job_start(task.id, "probe", "probe",
            "Call work_report exactly once with request_id=probe-report and report={kind:result,text:bremen-mcp-probe}. Do not use shell, file tools or subagents. Then stop with one sentence.")?;
        ensure!(created, "probe start was duplicated");
        eprintln!("Submitting one Antigravity turn: {case}, {model}");
        runtime.start_work_job(Store::open(&database)?, &start, client, policy)?;
        start.conversation_id
    };
    let began = Instant::now();
    let mut phases = Vec::new();
    let mut approvals = Vec::new();
    let observed = (|| -> Result<_> {
        loop {
            let execution = runtime.execution(&store, id)?;
            let phase = format!("{:?}", execution.phase);
            if phases
                .last()
                .and_then(|v: &serde_json::Value| v["phase"].as_str())
                != Some(&phase)
            {
                eprintln!(
                    "{} ms: {phase}; error={:?}",
                    began.elapsed().as_millis(),
                    execution.error
                );
                phases.push(json!({"ms":began.elapsed().as_millis(),"phase":phase}));
            }
            approvals.extend(runtime.pending_approvals()?);
            if !approvals.is_empty()
                || !execution.active
                || execution.phase == ConversationPhase::CleanupRequired
            {
                return Ok(execution);
            }
            ensure!(began.elapsed() < Duration::from_secs(120), "probe deadline");
            std::thread::sleep(Duration::from_millis(20));
        }
    })();
    let shutdown = runtime.shutdown();
    let final_state = runtime.execution(&store, id)?;
    let attempt = final_state.attempt.as_ref();
    let provider_state = attempt
        .map(|a| app_core::antigravity::AntigravityAttempt::saved(&store, a.id))
        .transpose()?;
    let tools = attempt
        .map(|a| store.agent_tools(a.task_id, 0, 100))
        .transpose()?;
    let events = attempt.map(|a| store.events(a.task_id)).transpose()?;
    let reports = work_task.map(|task| store.work_reports(task)).transpose()?;
    let messages = store.conversation_messages(id)?;
    drop(runtime);
    drop(store);
    let reopened = Store::open(&database)?;
    let mut restored = ConversationRuntime::new();
    let after_reopen = restored.execution(&reopened, id)?;
    let evidence = json!({
        "case":case,"model":model,"start_requests":1,"phases":phases,
        "approvals":approvals,"observed_error":observed.as_ref().err().map(|e| format!("{e:#}")),
        "shutdown_error":shutdown.as_ref().err().map(|e| format!("{e:#}")),
        "execution":final_state,"provider_state":provider_state,"tools":tools,"events":events,"reports":reports,
        "messages":messages,"after_reopen":after_reopen,
        "reopened_approvals":restored.pending_approvals()?,
    });
    fs::write(
        root.join("evidence.json"),
        serde_json::to_vec_pretty(&evidence)?,
    )?;
    eprintln!(
        "Final phase: {:?}; approvals: {}; outcome: {:?}; evidence: {}",
        final_state.phase,
        approvals.len(),
        attempt.and_then(|a| a.outcome),
        root.join("evidence.json").display()
    );
    observed?;
    shutdown?;
    ensure!(
        !after_reopen.active && restored.pending_approvals()?.is_empty(),
        "reopen started work"
    );
    if case == "denial" {
        ensure!(
            tools.as_ref().is_some_and(|runs| runs
                .iter()
                .any(|r| r.status == app_core::AgentToolStatus::Declined)),
            "no declined tool observed"
        );
        ensure!(
            attempt.and_then(|a| a.outcome) != Some(Outcome::Succeeded),
            "denied run recorded as succeeded"
        );
    } else {
        ensure!(
            final_state.phase == ConversationPhase::Completed,
            "MCP run did not complete"
        );
        ensure!(
            reports.as_ref().is_some_and(|r| r.len() == 1),
            "expected one durable work report"
        );
    }
    Ok(())
}
