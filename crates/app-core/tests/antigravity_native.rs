#![allow(
    clippy::unwrap_used,
    reason = "Test fixtures fail immediately when setup fails."
)]
#![cfg(target_os = "macos")]
#![allow(
    dead_code,
    reason = "This integration target uses only part of the shared fixtures."
)]
#[path = "support/antigravity_profile.rs"]
mod antigravity_profile;
mod support;
use anyhow::{ensure, Context, Result};
use app_core::antigravity::{AntigravityAttempt, AntigravityEvent};
use app_core::{
    AgentStop, AgentTool, AgentToolRun, AgentToolStatus, Effort, ModelPolicy, Outcome, Policy,
    QuotaLimit, StopScope, Store,
};
use std::fs;
use std::time::{Duration, Instant};
use support::{Project, Provider};

fn connect(p: &mut Project, mode: &str) -> Result<AntigravityAttempt> {
    let client = p.fixture(Provider::Antigravity)?;
    p.mode(Provider::Antigravity, mode)?;
    let discovery = client.discover(&mut p.store, &p.workspace)?;
    let mut assignment = discovery.assignment(&client);
    assignment.writes_workspace = !matches!(
        mode,
        "native-readonly" | "native-read-path" | "native-child-readonly"
    );
    let policy = Policy {
        account_credits: Default::default(),
        revision: "native-boundary-fixture".into(),
        models: vec![ModelPolicy {
            model: assignment.model.clone(),
            allow_workspace_write: true,
            limits: vec![QuotaLimit {
                continue_until_reset: None,
                window: "gemini-weekly".into(),
                max_percent: 80.,
                max_age_ms: 60_000,
            }],
        }],
    };
    if matches!(mode, "native-messages" | "native-child-messages") {
        let support::Discovery::Antigravity(d) = &discovery else {
            unreachable!()
        };
        for role in p.store.roles()? {
            let mut definition = role.definition;
            definition.model = Some(assignment.model.clone());
            definition.effort = Some(Effort::ModelDefined);
            p.store
                .update_role(role.reference, definition, &d.capabilities())?;
        }
        let saved = p.store.default_crew()?;
        let role = saved.config.orchestrator.clone().unwrap();
        assignment.role = role.clone();
        p.pin_fixture_team(saved.reference)?;
        p.store.start_workflow(
            p.task.id,
            app_core::orchestration::ModelRequest {
                speed: Default::default(),
                role,
                function: None,
                model: assignment.model.clone(),
                effort: Effort::ModelDefined,
                purpose: app_core::orchestration::Purpose::Work,
                instructions: "write within the fixture".into(),
                reason: "native approval boundary fixture".into(),
            },
        )?;
    }
    let attempt = p.store.start_attempt(
        p.task.id,
        assignment,
        &policy,
        discovery.observations(),
        "native protocol fixture",
    )?;
    let support::Discovery::Antigravity(d) = discovery else {
        unreachable!()
    };
    AntigravityAttempt::connect_native(&mut p.store, attempt.id, &d)
}
fn completed(s: &mut AntigravityAttempt, store: &mut Store) -> Result<()> {
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        ensure!(Instant::now() < end, "no terminal result");
        match s.next_event(store, Duration::from_millis(20))? {
            Some(AntigravityEvent::Approval(_)) => {
                anyhow::bail!("The app duplicated platform authorization")
            }
            Some(AntigravityEvent::Turn { .. }) => return Ok(()),
            _ => {}
        }
    }
}
fn settle(s: &mut AntigravityAttempt, store: &mut Store) -> Result<Vec<AgentToolRun>> {
    let runs = s.settle_native(store)?;
    s.confirm_native_stop(
        store,
        &AgentStop {
            scope: StopScope::OwnedProcesses,
            attempt_id: s.state().attempt_id,
            turn_id: s.state().turn_id.clone().context("missing turn")?,
            external_writers_stopped: false,
            detail: "Fixture platform terminal state observed; process cleanup follows in close"
                .into(),
        },
    )?;
    Ok(runs)
}

#[test]
fn platform_permissions_are_used_without_an_extra_host_prompt() -> Result<()> {
    let mut p = Project::try_new()?;
    let mut s = connect(&mut p, "native")?;
    s.start_turn(&mut p.store, "write fixture")?;
    completed(&mut s, &mut p.store)?;
    let runs = settle(&mut s, &mut p.store)?;
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].status, AgentToolStatus::Completed);
    assert_eq!(fs::read_to_string(p.workspace.join("result.txt"))?, "1");
    let proof = s.close(&mut p.store)?;
    assert!(proof.confirmed());
    assert_eq!(proof.scope, StopScope::OwnedProcesses);
    assert!(!proof.external_writers_stopped);
    Ok(())
}

#[test]
fn native_turns_and_reopen_preserve_context_and_usage() -> Result<()> {
    let mut p = Project::try_new()?;
    let mut s = connect(&mut p, "native")?;
    let session = s.state().session_id.clone();
    for _ in 0..2 {
        s.start_turn(&mut p.store, "write fixture")?;
        completed(&mut s, &mut p.store)?;
        settle(&mut s, &mut p.store)?;
    }
    assert!(s.close(&mut p.store)?.confirmed());
    p.reopen()?;
    let mut resumed = connect(&mut p, "native")?;
    assert_eq!(resumed.state().session_id, session);
    resumed.start_turn(&mut p.store, "continue fixture")?;
    completed(&mut resumed, &mut p.store)?;
    settle(&mut resumed, &mut p.store)?;
    assert!(resumed.close(&mut p.store)?.confirmed());
    assert_eq!(p.store.report(p.task.id)?.attempts.len(), 2);
    assert_eq!(p.store.agent_tools(p.task.id, 0, 100)?.len(), 3);
    Ok(())
}

#[test]
fn a_platform_tool_result_does_not_require_a_app_preapproval_hook() -> Result<()> {
    let mut p = Project::try_new()?;
    let mut s = connect(&mut p, "native-no-hook")?;
    s.start_turn(&mut p.store, "write fixture")?;
    completed(&mut s, &mut p.store)?;
    assert_eq!(
        settle(&mut s, &mut p.store)?[0].status,
        AgentToolStatus::Completed
    );
    assert!(s.close(&mut p.store)?.confirmed());
    Ok(())
}

#[test]
fn provider_policy_denial_does_not_write() -> Result<()> {
    let mut p = Project::try_new()?;
    let mut s = connect(&mut p, "native-policy-deny")?;
    s.start_turn(&mut p.store, "write fixture")?;
    completed(&mut s, &mut p.store)?;
    assert!(settle(&mut s, &mut p.store)?
        .iter()
        .all(|r| r.status != AgentToolStatus::Completed));
    assert!(!p.workspace.join("result.txt").exists());
    assert!(s.close(&mut p.store)?.confirmed());
    Ok(())
}

#[test]
fn read_only_roles_preserve_the_filesystem_boundary() -> Result<()> {
    for mode in ["native-readonly", "native-read-path"] {
        let mut p = Project::try_new()?;
        p.fixture(Provider::Antigravity)?;
        if mode == "native-read-path" {
            fs::write(
                p.root.path().join("antigravity/native-tool.json"),
                serde_json::to_vec(&serde_json::json!({
                    "name":"run_command", "args":{"CommandLine":"touch forbidden; printf inspected", "Cwd":p.workspace,"WaitMsBeforeAsync":1000}
                }))?,
            )?;
        }
        let mut s = connect(&mut p, mode)?;
        s.start_turn(&mut p.store, "inspect fixture")?;
        completed(&mut s, &mut p.store)?;
        settle(&mut s, &mut p.store)?;
        assert!(s.close(&mut p.store)?.confirmed());
        assert!(!p.workspace.join("result.txt").exists());
        assert!(!p.workspace.join("forbidden").exists());
    }
    Ok(())
}

#[test]
fn native_command_records_actual_output_without_an_invented_exit_code() -> Result<()> {
    let mut p = Project::try_new()?;
    p.fixture(Provider::Antigravity)?;
    fs::write(
        p.root.path().join("antigravity/native-command"),
        "printf observed",
    )?;
    let mut s = connect(&mut p, "native-command")?;
    s.start_turn(&mut p.store, "run fixture")?;
    completed(&mut s, &mut p.store)?;
    let runs = settle(&mut s, &mut p.store)?;
    assert!(
        matches!(&runs[0].tool, AgentTool::Command { exit_code: None, output: Some(output), .. } if output.contains("observed"))
    );
    assert!(s.close(&mut p.store)?.confirmed());
    Ok(())
}

fn report(s: &mut AntigravityAttempt, store: &mut Store) -> Result<String> {
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        ensure!(Instant::now() < end, "no terminal result");
        if let Some(AntigravityEvent::Turn { summary, .. }) =
            s.next_event(store, Duration::from_millis(20))?
        {
            return Ok(summary);
        }
    }
}

#[test]
fn a_saved_permission_denial_is_reported_instead_of_an_empty_success() -> Result<()> {
    let denial = "Antigravity denied a command outside the saved permissions: `touch marker.txt`. \
                  Allow it in Antigravity's permissions or change the approach.";
    for (mode, expected) in [
        ("native-permission-deny", denial.to_owned()),
        (
            "native-permission-deny-text",
            format!("fixture\n\n{denial}"),
        ),
        ("native-command", "fixture".to_owned()),
    ] {
        let mut p = Project::try_new()?;
        p.fixture(Provider::Antigravity)?;
        fs::write(
            p.root.path().join("antigravity/native-command"),
            "touch marker.txt",
        )?;
        let mut s = connect(&mut p, mode)?;
        s.start_turn(&mut p.store, "run fixture")?;
        assert_eq!(report(&mut s, &mut p.store)?, expected, "{mode}");
        let runs = settle(&mut s, &mut p.store)?;
        let denied = mode != "native-command";
        assert_eq!(
            runs[0].status,
            if denied {
                AgentToolStatus::Declined
            } else {
                AgentToolStatus::Completed
            },
            "{mode}"
        );
        assert_eq!(p.workspace.join("marker.txt").exists(), !denied, "{mode}");
        assert_eq!(
            s.state().turn_status,
            Some(if denied {
                app_core::antigravity::TurnStatus::Failed
            } else {
                app_core::antigravity::TurnStatus::Completed
            })
        );
        let attempt_id = s.state().attempt_id;
        assert!(s.close(&mut p.store)?.confirmed());
        assert_eq!(
            p.store.attempt(attempt_id)?.outcome,
            Some(if denied {
                Outcome::Failed
            } else {
                Outcome::Succeeded
            })
        );
    }
    Ok(())
}

#[test]
fn inconsistent_results_or_missing_terminal_evidence_keep_the_lease() -> Result<()> {
    for mode in [
        "native-no-stop",
        "native-busy",
        "native-hook-args",
        "native-result-args",
    ] {
        let mut p = Project::try_new()?;
        let mut s = connect(&mut p, mode)?;
        s.start_turn(&mut p.store, "write fixture")?;
        if completed(&mut s, &mut p.store).is_ok() {
            assert!(s.settle_native(&mut p.store).is_err(), "{mode}");
        }
        assert!(!s.abort(&mut p.store, Outcome::Failed)?.confirmed());
    }
    Ok(())
}

#[test]
fn a_disabled_required_lifecycle_observer_is_a_specific_connection_error() -> Result<()> {
    let mut p = Project::try_new()?;
    assert!(connect(&mut p, "native-bad-hooks").is_err());
    Ok(())
}

#[test]
fn subagents_keep_platform_models_tools_and_optional_report_data() -> Result<()> {
    for mode in [
        "native-child",
        "native-child-model",
        "native-child-command",
        "native-child-normalized-tool",
        "native-child-report-malformed",
        "native-child-report-partial",
    ] {
        let mut p = Project::try_new()?;
        fs::write(p.workspace.join("fixture.txt"), "child observation")?;
        let mut s = connect(&mut p, mode)?;
        s.start_turn(&mut p.store, "delegate fixture")?;
        completed(&mut s, &mut p.store).with_context(|| format!("mode {mode}"))?;
        let runs = settle(&mut s, &mut p.store)?;
        assert!(runs
            .iter()
            .any(|r| matches!(r.tool, AgentTool::Subagent { .. })));
        assert!(runs.iter().all(|r| r.status != AgentToolStatus::Running));
        assert!(s.close(&mut p.store)?.confirmed());
    }
    Ok(())
}

#[test]
fn an_observed_child_requires_a_matching_tool_result_to_certify_cleanup() -> Result<()> {
    for mode in ["native-child-no-post", "native-child-post-name"] {
        let mut p = Project::try_new()?;
        fs::write(p.workspace.join("fixture.txt"), "child observation")?;
        let mut s = connect(&mut p, mode)?;
        s.start_turn(&mut p.store, "delegate fixture")?;
        assert!(completed(&mut s, &mut p.store).is_err(), "{mode}");
        assert!(!s.abort(&mut p.store, Outcome::Failed)?.confirmed());
    }
    Ok(())
}

#[test]
fn terminal_parent_waits_for_child_cleanup_and_requires_a_closed_connection() -> Result<()> {
    for mode in ["native-child-terminal", "native-child-terminal-no-post"] {
        let mut p = Project::try_new()?;
        fs::write(p.workspace.join("fixture.txt"), "child observation")?;
        let mut s = connect(&mut p, mode)?;
        s.start_turn(&mut p.store, "delegate fixture")?;
        completed(&mut s, &mut p.store)?;
        assert!(!s.state().fully_idle);
        if mode.ends_with("no-post") {
            assert!(s.settle_native(&mut p.store).is_err());
            assert!(!s.abort(&mut p.store, Outcome::Failed)?.confirmed());
            continue;
        }
        assert!(s
            .settle_native(&mut p.store)?
            .iter()
            .all(|run| run.status == AgentToolStatus::Completed));
        assert!(s.defer_native_stop(&mut p.store).is_err());
        settle(&mut s, &mut p.store)?;
        assert!(!s.state().fully_idle);
        assert!(s
            .start_turn(&mut p.store, "do not reuse this connection")
            .is_err());
        let stop = s.close(&mut p.store)?;
        assert!(stop.confirmed());
        assert!(stop.owned_processes_stopped);
        assert!(!stop.external_writers_stopped);
    }
    Ok(())
}

#[test]
fn missing_profile_or_provider_conversation_cannot_start_a_different_session() -> Result<()> {
    for changed in [false, true] {
        let mut p = Project::try_new()?;
        let mut s = connect(&mut p, "native-write")?;
        s.start_turn(&mut p.store, "first")?;
        completed(&mut s, &mut p.store)?;
        settle(&mut s, &mut p.store)?;
        p.save_progress(s.state().attempt_id, 1)?;
        assert!(s.close(&mut p.store)?.confirmed());
        let profile = p.antigravity_profile(s.state());
        let saved = profile
            .join("peer-storage")
            .join(format!("{}.json", s.state().session_id));
        drop(s);
        if changed {
            fs::remove_file(saved)?;
        } else {
            fs::remove_dir_all(profile)?;
        }
        p.reopen()?;
        assert!(connect(&mut p, "native-write").is_err());
        let attempts = p.store.report(p.task.id)?.attempts;
        assert_eq!(attempts.len(), 2);
        if !changed {
            assert!(p.store.process(attempts[1].attempt.id)?.is_none());
        }
        assert_eq!(fs::read_to_string(p.workspace.join("result.txt"))?, "1");
    }
    Ok(())
}

#[test]
fn older_states_and_readonly_roles_start_independent_conversations() -> Result<()> {
    for readonly in [false, true] {
        let mut p = Project::try_new()?;
        let mode = if readonly {
            "native-readonly"
        } else {
            "native-policy-deny"
        };
        let mut s = connect(&mut p, mode)?;
        let original = s.state().session_id.clone();
        s.start_turn(&mut p.store, "do not write")?;
        completed(&mut s, &mut p.store)?;
        settle(&mut s, &mut p.store)?;
        assert!(s.close(&mut p.store)?.confirmed());
        if readonly {
            assert!(!s.state().session_ready);
        } else {
            let mut old = serde_json::to_value(s.state())?;
            for field in [
                "profile_id",
                "session_ready",
                "conversation_usage",
                "last_tool_step",
            ] {
                old.as_object_mut().unwrap().remove(field);
            }
            let db = rusqlite::Connection::open(&p.db)?;
            db.execute(
                "UPDATE provider_states SET data=?2 WHERE attempt_id=?1",
                rusqlite::params![s.state().attempt_id, old.to_string()],
            )?;
        }
        drop(s);
        p.reopen()?;
        let mut s = connect(&mut p, mode)?;
        assert_ne!(s.state().session_id, original);
        assert_eq!(s.state().reported_turns, 0);
        assert!(s.close(&mut p.store)?.confirmed());
        assert!(!p.workspace.join("result.txt").exists());
    }
    Ok(())
}

#[test]
fn cancelled_resumed_attempt_does_not_recover_an_older_successful_conversation() -> Result<()> {
    let mut p = Project::try_new()?;
    let mut s = connect(&mut p, "native-write")?;
    let original = s.state().session_id.clone();
    s.start_turn(&mut p.store, "first")?;
    completed(&mut s, &mut p.store)?;
    settle(&mut s, &mut p.store)?;
    p.save_progress(s.state().attempt_id, 1)?;
    assert!(s.close(&mut p.store)?.confirmed());
    drop(s);
    let mut s = connect(&mut p, "native-policy-deny")?;
    assert_eq!(s.state().session_id, original);
    s.start_turn(&mut p.store, "cancel this")?;
    completed(&mut s, &mut p.store)?;
    settle(&mut s, &mut p.store)?;
    s.interrupt(&mut p.store, Outcome::Cancelled)?;
    assert!(s.close(&mut p.store)?.confirmed());
    assert!(!s.state().session_ready);
    assert_eq!(fs::read_to_string(p.workspace.join("result.txt"))?, "1");
    drop(s);
    p.reopen()?;
    p.store.resume_task(p.task.id)?;
    let mut s = connect(&mut p, "native-write")?;
    assert_ne!(s.state().session_id, original);
    assert_eq!(s.state().reported_turns, 0);
    assert!(s.close(&mut p.store)?.confirmed());
    Ok(())
}

#[test]
fn native_running_command_cancel_stops_delayed_writes() -> Result<()> {
    let mut p = Project::try_new()?;
    let mut s = connect(&mut p, "native-command")?;
    fs::write(
        p.root.path().join("antigravity/native-command"),
        "printf started > started; sleep 2; printf late > late",
    )?;
    s.start_turn(&mut p.store, "run fixed delayed writer")?;
    let end = Instant::now() + Duration::from_secs(5);
    while !p.workspace.join("started").exists() {
        ensure!(Instant::now() < end, "command did not start");
        s.next_event(&mut p.store, Duration::from_millis(20))?;
    }
    s.interrupt(&mut p.store, Outcome::Cancelled)?;
    let _ = completed(&mut s, &mut p.store);
    assert!(
        s.abort(&mut p.store, Outcome::Cancelled)?
            .owned_processes_stopped
    );
    std::thread::sleep(Duration::from_millis(2100));
    assert!(!p.workspace.join("late").exists());
    Ok(())
}

#[test]
fn native_truncated_stream_retains_full_hook_arguments_and_file_content() -> Result<()> {
    let mut p = Project::try_new()?;
    let mut s = connect(&mut p, "native-long-write")?;
    s.start_turn(&mut p.store, "write the complete file")?;
    completed(&mut s, &mut p.store)?;
    settle(&mut s, &mut p.store)?;
    assert!(s.close(&mut p.store)?.confirmed());
    assert_eq!(
        fs::read_to_string(p.workspace.join("result.txt"))?,
        "한".repeat(600)
    );
    Ok(())
}

#[test]
fn durable_profile_writes_cannot_replace_settings_socket_or_other_profiles() -> Result<()> {
    let mut p = Project::try_new()?;
    let mut s = connect(&mut p, "native-command")?;
    let profile = p.antigravity_profile(s.state());
    let other = profile.parent().unwrap().join("other");
    fs::create_dir(&other)?;
    let other_data = other.join("data");
    fs::write(&other_data, "original")?;
    let settings = profile.join("antigravity-cli/settings.json");
    let gate = profile.join("config/gate.sh");
    let settings_before = fs::read(&settings)?;
    let gate_before = fs::read(&gate)?;
    // The gate contains a short per-run socket path, even with a long store path.
    let gate_script = fs::read_to_string(&gate)?;
    let socket = gate_script
        .split("nc -U '")
        .nth(1)
        .unwrap()
        .split('\'')
        .next()
        .unwrap();
    let quote =
        |path: &std::path::Path| format!("'{}'", path.display().to_string().replace('\'', "'\\''"));
    let command = format!(
        "for p in {} {} {} {}; do printf changed > \"$p\"; /bin/rm -f \"$p\"; done; /bin/mv {} {}; /usr/bin/true",
        quote(&settings), quote(&gate), quote(std::path::Path::new(socket)), quote(&other_data),
        quote(&profile), quote(&profile.with_extension("moved"))
    );
    fs::write(p.root.path().join("antigravity/native-command"), command)?;
    s.start_turn(&mut p.store, "probe owned profile write boundaries")?;
    completed(&mut s, &mut p.store)?;
    settle(&mut s, &mut p.store)?;
    assert!(s.close(&mut p.store)?.confirmed());
    assert_eq!(fs::read(settings)?, settings_before);
    assert_eq!(fs::read(gate)?, gate_before);
    assert_eq!(fs::read_to_string(other_data)?, "original");
    assert!(std::path::Path::new(socket).exists());
    assert!(profile.join("peer-storage").is_dir());
    Ok(())
}

#[test]
fn concurrent_tasks_on_one_account_keep_profiles_and_hooks_separate() -> Result<()> {
    let mut p = Project::try_new()?;
    let first_workspace = p.workspace.clone();
    let mut first = connect(&mut p, "native")?;
    let first_profile = p.antigravity_profile(first.state());
    let first_gate = fs::read(first_profile.join("config/gate.sh"))?;
    p.workspace = p.root.path().join("second-workspace");
    fs::create_dir(&p.workspace)?;
    p.task = p.store.create_task("second", &p.workspace)?;
    let mut second = connect(&mut p, "native")?;
    let second_profile = p.antigravity_profile(second.state());
    assert_eq!(first.state().account, second.state().account);
    assert_ne!(first_profile, second_profile);
    assert_eq!(fs::read(first_profile.join("config/gate.sh"))?, first_gate);
    assert_ne!(fs::read(second_profile.join("config/gate.sh"))?, first_gate);
    for session in [&mut first, &mut second] {
        session.start_turn(&mut p.store, "write in this task's workspace")?;
        completed(session, &mut p.store)?;
        settle(session, &mut p.store)?;
        assert!(session.close(&mut p.store)?.confirmed());
    }
    assert_eq!(fs::read_to_string(first_workspace.join("result.txt"))?, "1");
    assert_eq!(fs::read_to_string(p.workspace.join("result.txt"))?, "1");
    Ok(())
}
