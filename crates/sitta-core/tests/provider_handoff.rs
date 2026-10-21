#![cfg(target_os = "macos")]

mod support;

use anyhow::{ensure, Context, Result};
use serde_json::json;
use sitta_core::*;
use std::{collections::HashSet, fs, process::Command, time::Duration};
use support::*;

const LOCAL_WAIT: Duration = Duration::from_secs(10);

fn tokens<'a>(report: &'a TaskReport, provider: &str) -> &'a TokenSubtotal {
    &report
        .tokens
        .iter()
        .find(|value| value.provider == provider)
        .unwrap()
        .tokens
}

fn capabilities(d: &Discovery) -> Vec<ModelCapabilities> {
    match d {
        Discovery::Codex(d) => d.capabilities(),
        Discovery::Claude(d) => d.capabilities(),
        Discovery::Antigravity(d) => d.capabilities(),
    }
}

#[test]
fn equivalent_catalog_rows_allow_execution_for_all_providers() -> Result<()> {
    for provider in PROVIDERS {
        let mut p = Project::new()?;
        let client = p.fixture(provider)?;
        p.mode(provider, "duplicate-models")?;
        let d = client.discover(&mut p.store, &p.workspace)?;
        let catalog = capabilities(&d);
        assert_eq!(catalog.len(), 1, "{:?}", provider);
        let assignment = d.assignment(&client);
        ExecutionSelection::resolve(
            ExecutionPreferences::default(),
            &assignment.model,
            assignment.selection.as_ref().unwrap().effort.clone(),
            "equivalent catalog rows",
            &catalog,
        )?;
        let admitted = d.admit(&mut p.store, p.task.id, &client)?;
        let mut session = d.connect(&mut p.store, admitted.id)?;
        session.start(&mut p.store, "Use the single concrete model")?;
        assert_eq!(session.wait(&mut p.store, LOCAL_WAIT)?, Terminal::Completed);
        assert!(session.close(&mut p.store)?.confirmed());
        assert_closed(&p, admitted.id)?;
    }
    Ok(())
}

#[test]
fn selected_team_settings_reach_all_three_provider_adapters() -> Result<()> {
    for provider in PROVIDERS {
        let mut p = Project::new()?;
        let client = p.fixture(provider)?;
        let d = client.discover(&mut p.store, &p.workspace)?;
        let proposal = d.assignment(&client);
        let mut config = CrewConfig::new(format!("{} crew", provider.name()))?;
        let role = config
            .roles
            .iter_mut()
            .find(|r| r.id == "implementation")
            .unwrap();
        role.execution.model = Some(Preference::Fixed(proposal.model.clone()));
        role.execution.effort = Some(Preference::Fixed(
            proposal.selection.as_ref().unwrap().effort.clone(),
        ));
        let crew = p.store.create_crew(config)?;
        p.pin_fixture_team(crew.reference)?;
        let admitted = d.admit(&mut p.store, p.task.id, &client)?;
        assert_eq!(
            admitted.assignment.crew.as_ref().unwrap().crew,
            crew.reference
        );
        assert_eq!(
            admitted
                .assignment
                .selection
                .as_ref()
                .unwrap()
                .preferences
                .model,
            Preference::Fixed(proposal.model)
        );
        let mut session = d.connect(&mut p.store, admitted.id)?;
        session.start(&mut p.store, "Use the selected crew configuration")?;
        assert_eq!(session.wait(&mut p.store, LOCAL_WAIT)?, Terminal::Completed);
        assert!(session.close(&mut p.store)?.confirmed());
        assert_closed(&p, admitted.id)?;
        p.reopen()?;
        assert_eq!(p.store.handoff(p.task.id)?.crew.unwrap(), crew);
        assert_eq!(
            p.store.report(p.task.id)?.attempts[0]
                .attempt
                .assignment
                .crew
                .as_ref()
                .unwrap()
                .crew,
            crew.reference
        );
    }
    Ok(())
}

#[test]
fn conflicting_catalog_rows_and_invalid_model_ids_remain_blocked() -> Result<()> {
    for provider in [Provider::Codex, Provider::Claude] {
        let mut p = Project::new()?;
        let client = p.fixture(provider)?;
        p.mode(provider, "conflicting-models")?;
        let d = client.discover(&mut p.store, &p.workspace)?;
        let catalog = capabilities(&d);
        assert_eq!(catalog.len(), 1);
        assert_eq!(catalog[0].model.model, "healthy-model");
        let mut assignment = d.assignment(&client);
        assignment.model.model = "fixture-model".into();
        assert!(ExecutionSelection::resolve(
            ExecutionPreferences::default(),
            &assignment.model,
            Effort::Level("low".into()),
            "conflicting metadata",
            &catalog
        )
        .is_err());
    }
    let mut p = Project::new()?;
    let client = p.fixture(Provider::Antigravity)?;
    p.mode(Provider::Antigravity, "invalid-models")?;
    let d = client.discover(&mut p.store, &p.workspace)?;
    assert_eq!(capabilities(&d).len(), 1);
    Ok(())
}

fn assert_link(attempt: &Attempt, before: &Handoff) {
    assert_eq!(attempt.task_id, before.task.id);
    assert_eq!(
        attempt.previous_attempt,
        before.previous_attempt.as_ref().map(|a| a.id)
    );
    assert_eq!(
        attempt.previous_seq,
        before.previous_attempt.as_ref().map(|a| a.last_seq)
    );
    if let Some(checkpoint) = &before.checkpoint {
        assert_eq!(attempt.input_checkpoint, Some(checkpoint.id));
    }
}

fn assert_closed(p: &Project, attempt: i64) -> Result<()> {
    let a = p.store.attempt(attempt)?;
    assert!(a.ended_ms.is_some());
    assert!(a.stop.as_ref().is_some_and(StopEvidence::confirmed));
    assert_eq!(
        p.store.process(attempt)?.unwrap().phase,
        ProcessPhase::GroupStopped
    );
    assert_eq!(p.store.task(p.task.id)?.state, TaskState::Waiting);
    Ok(())
}

fn edit_fixture(p: &mut Project, client: &Client, stage: usize) -> Result<Attempt> {
    let previous_content = fs::read_to_string(p.workspace.join("result.txt")).unwrap_or_default();
    let before = p.store.handoff(p.task.id)?;
    let d = client.discover(&mut p.store, &p.workspace)?;
    let a = d.admit(&mut p.store, p.task.id, client)?;
    assert_link(&a, &before);
    let mut session = d.connect(&mut p.store, a.id)?;
    session.start(&mut p.store, "Continue the saved file")?;
    assert_eq!(session.wait(&mut p.store, LOCAL_WAIT)?, Terminal::Completed);
    assert!(
        d.admit(&mut p.store, p.task.id, client).is_err(),
        "a terminal turn is not process cleanup"
    );
    assert_eq!(
        fs::read_to_string(p.workspace.join("result.txt"))?,
        format!("{previous_content}|{}", client.provider.name())
    );
    let saved = p.save_progress(a.id, stage)?;
    assert!(session.close(&mut p.store)?.confirmed());
    drop(session);
    assert_closed(p, a.id)?;
    p.reopen()?;
    let handoff = p.store.handoff(p.task.id)?;
    let checkpoint = handoff.checkpoint.unwrap();
    assert_eq!(checkpoint.workspace_revision, saved.workspace_revision);
    assert_eq!(checkpoint.progress.completed, saved.progress.completed);
    assert_eq!(checkpoint.progress.remaining, saved.progress.remaining);
    assert_eq!(checkpoint.progress.constraints, saved.progress.constraints);
    Ok(a)
}

#[test]
fn provider_edit_failed_local_check_repair_and_verified_completion() -> Result<()> {
    for provider in PROVIDERS {
        let mut p = Project::new()?;
        let source = p.workspace.clone();
        for arguments in [
            vec!["init", "--quiet", "--initial-branch=main"],
            vec!["commit", "--quiet", "--allow-empty", "-m", "fixture"],
        ] {
            let output = Command::new("/usr/bin/git")
                .current_dir(&source)
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_AUTHOR_NAME", "Fixture")
                .env("GIT_AUTHOR_EMAIL", "fixture@example.test")
                .env("GIT_COMMITTER_NAME", "Fixture")
                .env("GIT_COMMITTER_EMAIL", "fixture@example.test")
                .args([
                    "-c",
                    "core.hooksPath=/dev/null",
                    "-c",
                    "commit.gpgSign=false",
                ])
                .args(arguments)
                .output()?;
            ensure!(
                output.status.success(),
                "Git fixture setup failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        fs::write(source.join("original.txt"), "uncommitted user file")?;
        let source_revision = workspace_revision(&source)?;
        p.task = p
            .store
            .create_git_task("edit and verify a managed Git workspace", &source)?;
        p.workspace = p.task.workspace.clone();
        assert!(p.workspace.join(".git").is_file());
        assert!(p
            .store
            .git_workspace(p.task.id)?
            .unwrap()
            .worktree
            .is_some());
        let client = p.fixture(provider)?;
        edit_fixture(&mut p, &client, 0)?;
        let expected = format!("|{}|{}", provider.name(), provider.name());
        let check = CommandRequest {
            program: "/usr/bin/python3".into(),
            args: vec!["-B".into(), "-c".into(),
                "from pathlib import Path; import sys; actual=Path('result.txt').read_text(); print(actual); assert actual == sys.argv[1]".into(), expected],
            directory: ".".into(),
        };
        let permission = CommandPermission {
            policy_revision: "fixture".into(),
            allowed: true,
            reason: "independent read-only artifact check".into(),
        };
        for stage in 0..2 {
            let mut running = commands::RunningCommand::start(
                &mut p.store,
                p.task.id,
                check.clone(),
                &permission,
            )?;
            let id = running.id();
            let d = client.discover(&mut p.store, &p.workspace)?;
            assert!(d.admit(&mut p.store, p.task.id, &client).is_err());
            let overlapping = p.store.create_task("overlapping project", &p.workspace)?;
            assert!(d.admit(&mut p.store, overlapping.id, &client).is_err());
            assert!(commands::RunningCommand::start(
                &mut p.store,
                overlapping.id,
                check.clone(),
                &permission
            )
            .is_err());
            let deadline = std::time::Instant::now() + LOCAL_WAIT;
            while !running.poll(&mut p.store, Duration::from_millis(10))? {
                ensure!(
                    std::time::Instant::now() < deadline,
                    "local check did not settle"
                );
            }
            let result = running.finish(
                &mut p.store,
                CommandStop {
                    scope: sitta_core::StopScope::AllWriters,
                    command_id: Some(id),
                    external_writers_stopped: true,
                    detail: "reviewed fixture only reads result.txt and starts no other work"
                        .into(),
                },
            )?;
            assert_eq!(
                result.process.unwrap().exit_code,
                Some(if stage == 0 { 1 } else { 0 })
            );
            p.reopen()?;
            let verified = p.store.record_command_verification(
                p.task.id,
                &[id],
                "artifact fixture verifier",
            )?;
            if stage == 0 {
                assert!(p.store.complete_task(p.task.id, verified).is_err());
                // A provider lease must also exclude commands from another task.
                let d = client.discover(&mut p.store, &p.workspace)?;
                let attempt = d.admit(&mut p.store, overlapping.id, &client)?;
                assert!(commands::RunningCommand::start(
                    &mut p.store,
                    p.task.id,
                    check.clone(),
                    &permission
                )
                .is_err());
                p.store.finish_attempt(
                    attempt.id,
                    Outcome::Failed,
                    StopEvidence {
                        scope: sitta_core::StopScope::AllWriters,
                        provider_finished: true,
                        owned_processes_stopped: true,
                        external_writers_stopped: true,
                        detail: "fixture admission was never connected or launched".into(),
                    },
                )?;
                edit_fixture(&mut p, &client, 1)?;
            } else {
                p.store.complete_task(p.task.id, verified)?;
            }
        }
        assert_eq!(p.store.task(p.task.id)?.state, TaskState::Completed);
        assert_eq!(p.store.commands(p.task.id)?.len(), 2);
        let report = p.store.report(p.task.id)?;
        assert_eq!(report.attempts.len(), 2);
        assert!(report.attempts.iter().all(|a| a.usage.len() == 1));
        p.reopen()?;
        assert_eq!(
            p.store.recover_git_workspace(p.task.id)?.directory,
            p.workspace
        );
        let diff = p.store.git_diff(p.task.id)?;
        assert!(String::from_utf8_lossy(&diff.patch).contains("result.txt"));
        assert_eq!(workspace_revision(&source)?, source_revision);
        assert!(!source.join("result.txt").exists());
    }
    Ok(())
}

#[test]
fn all_six_adapter_handoffs_preserve_artifacts_checkpoints_and_usage_after_reopen() -> Result<()> {
    let mut p = Project::new()?;
    let mut edges = HashSet::new();
    for (stage, provider) in ROUTE.into_iter().enumerate() {
        let client = p.fixture(provider)?;
        edit_fixture(&mut p, &client, stage)?;
        if stage > 0 {
            edges.insert((ROUTE[stage - 1], provider));
        }
    }
    assert_eq!(edges.len(), 6);
    let report = p.store.report(p.task.id)?;
    assert_eq!(report.attempts.len(), 7);
    assert_eq!(report.tokens.len(), 3);
    for (provider, input, output) in [
        ("openai", 300, 30),
        ("anthropic", 120, 10),
        ("google", 200, 20),
    ] {
        let subtotal = tokens(&report, provider);
        assert_eq!(subtotal.input_tokens, Some(input));
        assert_eq!(subtotal.output_tokens, Some(output));
        assert!(!subtotal.incomplete);
    }
    assert!(report
        .attempts
        .iter()
        .all(|r| r.usage.len() == 1 && r.usage[0].is_final));
    assert_eq!(
        fs::read_to_string(p.workspace.join("result.txt"))?,
        "|codex|antigravity|claude|codex|claude|antigravity|codex"
    );
    // Provider completion still requires an independent verifier to complete the task.
    assert_eq!(report.task.state, TaskState::Waiting);
    Ok(())
}

#[test]
fn quota_fallback_skips_an_exhausted_candidate_and_retains_every_attempt() -> Result<()> {
    for (i, source) in PROVIDERS.into_iter().enumerate() {
        let mut p = Project::new()?;
        let from = p.fixture(source)?;
        let blocked = p.fixture(PROVIDERS[(i + 1) % 3])?;
        let available = p.fixture(PROVIDERS[(i + 2) % 3])?;
        let d = from.discover(&mut p.store, &p.workspace)?;
        let a = d.admit(&mut p.store, p.task.id, &from)?;
        let mut session = d.connect(&mut p.store, a.id)?;
        session.start(&mut p.store, "Write the partial artifact")?;
        assert_eq!(session.wait(&mut p.store, LOCAL_WAIT)?, Terminal::Completed);
        let initial_usage = p.store.report(p.task.id)?.attempts[0].usage[0].clone();
        let content = fs::read_to_string(p.workspace.join("result.txt"))?;
        p.save_progress(a.id, 0)?;
        p.mode(source, "limited")?;
        session.start(
            &mut p.store,
            "The provider reaches the fixture quota boundary",
        )?;
        // Antigravity discovers the changed quota when idle polling refreshes expired evidence.
        let quota_wait = if source == Provider::Antigravity {
            QUOTA_MAX_AGE + LOCAL_WAIT
        } else {
            LOCAL_WAIT
        };
        session.wait(&mut p.store, quota_wait)?;
        assert_eq!(
            p.store.attempt(a.id)?.stop_requested,
            Some(Outcome::Fallback)
        );
        assert_eq!(fs::read_to_string(p.workspace.join("result.txt"))?, content);
        assert!(session.close(&mut p.store)?.confirmed());
        drop(session);
        p.reopen()?;
        assert_closed(&p, a.id)?;
        assert_eq!(p.store.attempt(a.id)?.outcome, Some(Outcome::Fallback));

        p.mode(blocked.provider, "high")?;
        let d = blocked.discover(&mut p.store, &p.workspace)?;
        assert!(d
            .check_quota(&blocked)
            .unwrap_err()
            .is::<QuotaLimitReached>());
        assert!(d.admit(&mut p.store, p.task.id, &blocked).is_err());
        assert_eq!(p.store.report(p.task.id)?.attempts.len(), 1);
        assert_eq!(
            p.store.handoff(p.task.id)?.previous_attempt.unwrap().id,
            a.id
        );
        edit_fixture(&mut p, &available, 1)?;
        let report = p.store.report(p.task.id)?;
        assert_eq!(report.attempts.len(), 2);
        let first = &report.attempts[0];
        assert_eq!(first.attempt.outcome, Some(Outcome::Fallback));
        assert!(first.usage[0].input_tokens >= initial_usage.input_tokens);
        assert!(first.usage[0].output_tokens >= initial_usage.output_tokens);
        for subtotal in &report.tokens {
            let sum = report
                .attempts
                .iter()
                .filter(|r| r.attempt.assignment.model.provider == subtotal.provider)
                .flat_map(|r| &r.usage)
                .filter_map(|u| u.input_tokens)
                .sum::<i64>();
            assert_eq!(subtotal.tokens.input_tokens, Some(sum));
        }
    }
    Ok(())
}

#[test]
fn cancellation_blocks_other_providers_until_cleanup_and_explicit_resume() -> Result<()> {
    for (i, source) in PROVIDERS.into_iter().enumerate() {
        let mut p = Project::new()?;
        let from = p.fixture(source)?;
        let next = p.fixture(PROVIDERS[(i + 1) % 3])?;
        let next_d = next.discover(&mut p.store, &p.workspace)?;
        let d = from.discover(&mut p.store, &p.workspace)?;
        let a = d.admit(&mut p.store, p.task.id, &from)?;
        let mut session = d.connect(&mut p.store, a.id)?;
        session.start(&mut p.store, "Save partial work")?;
        assert_eq!(session.wait(&mut p.store, LOCAL_WAIT)?, Terminal::Completed);
        let content = fs::read_to_string(p.workspace.join("result.txt"))?;
        p.save_progress(a.id, 0)?;
        p.mode(source, "hold")?;
        session.start(&mut p.store, "Wait for cancellation")?;
        assert!(next_d.admit(&mut p.store, p.task.id, &next).is_err());
        session.interrupt(&mut p.store, Outcome::Cancelled)?;
        assert_eq!(
            p.store.attempt(a.id)?.stop_requested,
            Some(Outcome::Cancelled)
        );
        assert!(next_d.admit(&mut p.store, p.task.id, &next).is_err());
        assert_eq!(
            session.wait(&mut p.store, LOCAL_WAIT)?,
            Terminal::Interrupted
        );
        assert!(session.close(&mut p.store)?.confirmed());
        drop(session);
        p.reopen()?;
        assert_eq!(p.store.task(p.task.id)?.state, TaskState::Interrupted);
        assert!(next_d.admit(&mut p.store, p.task.id, &next).is_err());
        assert_eq!(fs::read_to_string(p.workspace.join("result.txt"))?, content);
        p.store.resume_task(p.task.id)?; // Represents a new explicit user resume.
        edit_fixture(&mut p, &next, 1)?;
        let report = p.store.report(p.task.id)?;
        assert_eq!(report.attempts[0].attempt.outcome, Some(Outcome::Cancelled));
        assert!(!report.attempts[0].usage.is_empty());
        assert!(
            tokens(
                &report,
                &report.attempts[0].attempt.assignment.model.provider
            )
            .incomplete,
            "new work cannot fill missing cancellation usage"
        );
        assert!(
            !tokens(
                &report,
                &report.attempts[1].attempt.assignment.model.provider
            )
            .incomplete
        );
    }
    Ok(())
}

#[test]
fn uncertain_provider_shutdown_keeps_handoff_blocked_after_reopen() -> Result<()> {
    for (i, source) in PROVIDERS.into_iter().enumerate() {
        let mut p = Project::new()?;
        let from = p.fixture(source)?;
        let next = p.fixture(PROVIDERS[(i + 1) % 3])?;
        let d = from.discover(&mut p.store, &p.workspace)?;
        let a = d.admit(&mut p.store, p.task.id, &from)?;
        let mut session = d.connect(&mut p.store, a.id)?;
        session.start(&mut p.store, "Save partial work")?;
        assert_eq!(session.wait(&mut p.store, LOCAL_WAIT)?, Terminal::Completed);
        let content = fs::read_to_string(p.workspace.join("result.txt"))?;
        p.mode(source, "unsafe")?;
        session.start(&mut p.store, "Peer reports an unexpected writer")?;
        let proof = if session.wait(&mut p.store, LOCAL_WAIT).is_err() {
            session.abort(&mut p.store)?
        } else {
            session.close(&mut p.store)?
        };
        assert!(!proof.confirmed());
        assert!(proof.owned_processes_stopped);
        drop(session);
        p.reopen()?;
        assert_eq!(p.store.task(p.task.id)?.state, TaskState::Blocked);
        let next_d = next.discover(&mut p.store, &p.workspace)?;
        assert!(next_d.admit(&mut p.store, p.task.id, &next).is_err());
        assert!(p.store.resume_task(p.task.id).is_err());
        assert_eq!(fs::read_to_string(p.workspace.join("result.txt"))?, content);
        let report = p.store.report(p.task.id)?;
        assert_eq!(report.attempts.len(), 1);
        assert!(!report.attempts[0].usage.is_empty());
        assert!(report.tokens[0].tokens.incomplete);
    }
    Ok(())
}

#[test]
fn missing_terminal_frames_never_complete_or_release_an_adapter() -> Result<()> {
    for (i, source) in PROVIDERS.into_iter().enumerate() {
        for mode in ["early-eof", "truncated-eof"] {
            let mut p = Project::new()?;
            let client = p.fixture(source)?;
            let next = p.fixture(PROVIDERS[(i + 1) % 3])?;
            let d = client.discover(&mut p.store, &p.workspace)?;
            let a = d.admit(&mut p.store, p.task.id, &client)?;
            let mut session = d.connect(&mut p.store, a.id)?;
            session.start(&mut p.store, "Save a known result first")?;
            assert_eq!(session.wait(&mut p.store, LOCAL_WAIT)?, Terminal::Completed);
            let saved = fs::read_to_string(p.workspace.join("result.txt"))?;
            let usage = p.store.report(p.task.id)?.attempts[0].usage.clone();
            assert!(!usage.is_empty());

            p.mode(source, mode)?;
            let result = session
                .start(&mut p.store, "Disconnect before any terminal frame")
                .and_then(|_| session.wait(&mut p.store, LOCAL_WAIT));
            assert!(result.is_err(), "{source:?} {mode}: {result:?}");
            let proof = session.abort(&mut p.store)?;
            assert!(proof.owned_processes_stopped, "{source:?} {mode}");
            assert!(!proof.confirmed(), "{source:?} {mode}");
            drop(session);

            p.reopen()?;
            assert_eq!(p.store.task(p.task.id)?.state, TaskState::Blocked);
            assert_eq!(fs::read_to_string(p.workspace.join("result.txt"))?, saved);
            let report = p.store.report(p.task.id)?;
            assert_eq!(report.attempts.len(), 1);
            assert_eq!(report.attempts[0].attempt.outcome, Some(Outcome::Failed));
            assert_eq!(report.attempts[0].usage, usage);
            assert!(report.tokens[0].tokens.incomplete);
            let next_d = next.discover(&mut p.store, &p.workspace)?;
            assert!(next_d.admit(&mut p.store, p.task.id, &next).is_err());
            assert!(p.store.resume_task(p.task.id).is_err());
        }
    }
    Ok(())
}

#[test]
fn claude_request_usage_stands_in_until_the_turn_reports_its_total() -> Result<()> {
    for mode in [
        "request-usage",
        "request-usage-eof",
        "request-usage-empty",
        "request-usage-zero-error",
        "request-usage-later",
    ] {
        let lost = mode == "request-usage-eof";
        let mut p = Project::new()?;
        let client = p.fixture(Provider::Claude)?;
        let d = client.discover(&mut p.store, &p.workspace)?;
        let a = d.admit(&mut p.store, p.task.id, &client)?;
        let mut session = d.connect(&mut p.store, a.id)?;
        p.mode(Provider::Claude, mode)?;
        let result = session
            .start(&mut p.store, "Report usage per request")
            .and_then(|_| session.wait(&mut p.store, LOCAL_WAIT));
        assert_eq!(result.is_err(), lost, "{result:?}");
        if mode == "request-usage-later" {
            assert!(p.store.report(p.task.id)?.attempts[0]
                .usage
                .iter()
                .any(|u| u.meter.contains(":turn:") && u.input_tokens == Some(453)));
            p.mode(Provider::Claude, "request-usage")?;
            session.start(&mut p.store, "Report the cumulative total on a later turn")?;
            assert_eq!(session.wait(&mut p.store, LOCAL_WAIT)?, Terminal::Completed);
        }
        if lost {
            session.abort(&mut p.store)?;
        } else {
            session.close(&mut p.store)?;
        }
        drop(session);
        p.reopen()?;
        let usage = p.store.report(p.task.id)?.attempts[0].usage.clone();
        let estimates: Vec<_> = usage
            .iter()
            .filter(|u| u.meter.contains(":turn:"))
            .collect();
        if lost || matches!(mode, "request-usage-empty" | "request-usage-zero-error") {
            // One request seen twice counts once, with its largest output.
            assert_eq!(estimates.len(), 1, "{usage:?}");
            assert_eq!(estimates[0].input_tokens, Some(453));
            assert_eq!(estimates[0].cached_input_tokens, Some(400));
            assert_eq!(estimates[0].output_tokens, Some(8));
            assert_eq!(estimates[0].context_tokens, Some(453));
            assert!(!estimates[0].is_final);
        } else {
            assert!(estimates.is_empty(), "{usage:?}");
            assert_eq!(usage.len(), 1);
            assert_eq!(
                usage[0].input_tokens,
                Some(if mode == "request-usage-later" {
                    120
                } else {
                    60
                })
            );
        }
    }
    Ok(())
}

#[test]
fn missing_final_usage_preserves_unknown_or_prior_totals_for_every_adapter() -> Result<()> {
    for source in PROVIDERS {
        for prior_usage in [false, true] {
            let mut p = Project::new()?;
            let client = p.fixture(source)?;
            let d = client.discover(&mut p.store, &p.workspace)?;
            let a = d.admit(&mut p.store, p.task.id, &client)?;
            let mut session = d.connect(&mut p.store, a.id)?;
            if prior_usage {
                session.start(&mut p.store, "Report a known cumulative meter")?;
                assert_eq!(session.wait(&mut p.store, LOCAL_WAIT)?, Terminal::Completed);
            }
            let before = p.store.report(p.task.id)?;
            p.mode(source, "no-usage")?;
            session.start(&mut p.store, "Complete without a usage report")?;
            assert_eq!(session.wait(&mut p.store, LOCAL_WAIT)?, Terminal::Completed);
            assert!(session.close(&mut p.store)?.confirmed());
            drop(session);
            p.reopen()?;

            let report = p.store.report(p.task.id)?;
            assert_eq!(report.attempts[0].attempt.outcome, Some(Outcome::Succeeded));
            assert_eq!(
                report.tokens[0].tokens.input_tokens,
                before.tokens[0].tokens.input_tokens
            );
            assert_eq!(
                report.tokens[0].tokens.output_tokens,
                before.tokens[0].tokens.output_tokens
            );
            assert_eq!(report.attempts[0].usage, before.attempts[0].usage);
            assert!(
                report.tokens[0].tokens.incomplete,
                "{source:?} prior={prior_usage}"
            );
            assert!(report.attempts[0].usage.iter().all(|u| !u.is_final));
        }
    }
    Ok(())
}

// Parse the generated Python without executing it. The expected expression is
// built by the test, independently of each implementing model and its summary.
fn verify_pipeline(p: &Project, expression: &str) -> Result<CheckResult> {
    let script = "import ast,sys; from pathlib import Path; expected='def transform(x):\\n    return '+sys.argv[1]+'\\n'; actual=Path('pipeline.py').read_text(); assert ast.dump(ast.parse(actual))==ast.dump(ast.parse(expected)), 'expected source: '+repr(expected)+'; actual source: '+repr(actual)";
    let output = Command::new("/usr/bin/python3")
        .args(["-I", "-c", script, expression])
        .current_dir(&p.workspace)
        .output()?;
    ensure!(
        output.status.success(),
        "independent pipeline AST comparison failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(CheckResult {
        command: vec![
            "/usr/bin/python3".into(),
            "-I".into(),
            "-c".into(),
            script.into(),
            expression.into(),
        ],
        exit_code: output
            .status
            .code()
            .context("checker ended without an exit code")?,
    })
}

#[test]
#[ignore = "requires SITTA_{CODEX,GEMINI,CLAUDE}_{BIN,MODEL}; uses all three real subscriptions"]
fn live_all_six_adapter_handoffs() -> Result<()> {
    let mut p = Project::new()?;
    // Fail before any provider call if a selected executable/model is missing.
    let clients = PROVIDERS
        .into_iter()
        .map(Client::live)
        .collect::<Result<Vec<_>>>()?;
    let operations = [
        ("+", 1),
        ("*", 2),
        ("-", 3),
        ("+", 4),
        ("*", 5),
        ("-", 6),
        ("+", 7),
    ];
    let mut expression = "x".to_string();
    let run = (|| -> Result<()> {
        // Check every required provider before spending the first model turn.
        // Each attempt still refreshes admission evidence immediately before use.
        for client in clients.iter().rev() {
            client
                .discover(&mut p.store, &p.workspace)
                .and_then(|d| d.check_quota(client))
                .with_context(|| format!("{} quota preflight failed", client.provider.name()))?;
        }
        for (stage, provider) in ROUTE.into_iter().enumerate() {
            p.reopen()?;
            let before = p.store.handoff(p.task.id)?;
            let client = clients.iter().find(|c| c.provider == provider).unwrap();
            eprintln!("handoff live: stage {stage}, {} discovery", provider.name());
            let d = client.discover(&mut p.store, &p.workspace)?;
            let a = d.admit(&mut p.store, p.task.id, client)?;
            assert_link(&a, &before);
            let mut session = d.connect(&mut p.store, a.id)?;
            let (operator, number) = operations[stage];
            let instruction = if stage == 0 {
                "Create pipeline.py with exactly one function transform(x) returning x + 1. Use normal Python formatting.".to_string()
            } else {
                format!("Read pipeline.py with the native file reader. In transform(x), wrap the existing return expression in parentheses, then apply {operator} {number}. Preserve the existing expression exactly inside the parentheses. Use the native file editor to replace the file.")
            };
            let prompt = format!("Continue Sitta task {} at stage {stage}. Saved handoff: {}\n{instruction}\nUse only native synchronous file tools; finish with an empty actions array when required by this adapter. Do not run commands, delegate, create tests or other files. Keep the final summary brief.", p.task.id, serde_json::to_string(&before)?);
            session.start(&mut p.store, &prompt)?;
            assert_eq!(
                session.wait(&mut p.store, Duration::from_secs(180))?,
                Terminal::Completed
            );
            expression = format!("({expression}) {operator} {number}");
            let verification = (|| -> Result<_> {
                let revision = workspace_revision(&p.workspace)?;
                let check = verify_pipeline(&p, &expression)?;
                ensure!(
                    workspace_revision(&p.workspace)? == revision,
                    "artifact changed during verification"
                );
                p.save_progress(a.id, stage)?;
                Ok((revision, check))
            })();
            // A bad artifact does not invalidate a terminal provider receipt.
            // Drain and close before returning the independent checker error.
            assert!(session.close(&mut p.store)?.confirmed());
            drop(session);
            assert_closed(&p, a.id)?;
            let (verified_revision, check) = verification?;
            let cp = p.store.handoff(p.task.id)?.checkpoint.unwrap();
            assert_eq!(cp.workspace_revision, verified_revision);
            let report = p.store.report(p.task.id)?;
            let current = report.attempts.last().unwrap();
            ensure!(
                !current.usage.is_empty() && current.usage.iter().all(|u| u.is_final),
                "handoff usage is incomplete"
            );
            eprintln!(
                "handoff live: {}",
                json!({"stage":stage,"provider":provider.name(),"attempt":a.id,"previous_attempt":a.previous_attempt,"input_checkpoint":a.input_checkpoint,"usage":current.usage})
            );
            if stage == ROUTE.len() - 1 {
                let verified = p.store.record_verification(
                    p.task.id,
                    Verification {
                        assessment: None,
                        checkpoint_id: cp.id,
                        workspace_revision: cp.workspace_revision,
                        verifier: "independent pipeline AST comparison".into(),
                        checks: vec![check],
                    },
                )?;
                p.store.complete_task(p.task.id, verified)?;
            }
        }
        p.reopen()?;
        let report = p.store.report(p.task.id)?;
        assert_eq!(report.task.state, TaskState::Completed);
        assert_eq!(report.attempts.len(), 7);
        assert!(report
            .tokens
            .iter()
            .all(|subtotal| !subtotal.tokens.incomplete));
        Ok(())
    })();
    // Include partial reported usage on failure; do not present it as zero.
    if let Ok(report) = p.store.report(p.task.id) {
        eprintln!("handoff live report: {}", serde_json::to_string(&report)?);
    }
    run
}

#[test]
fn preflight_rejects_provider_specific_blocks_before_admission() -> Result<()> {
    for provider in PROVIDERS {
        let mut p = Project::new()?;
        let client = p.fixture(provider)?;
        let mut discovery = client.discover(&mut p.store, &p.workspace)?;
        match &mut discovery {
            Discovery::Codex(d) => d.quota.blocked_products.push("codex".into()),
            Discovery::Claude(d) => d.quota.overage.as_mut().unwrap().disabled = false,
            Discovery::Antigravity(d) => {
                d.quota.unsupported =
                    Some(sitta_core::antigravity::AntigravityQuotaRejection { expires_ms: None })
            }
        }
        assert!(discovery.check_quota(&client).is_err(), "{provider:?}");
        assert!(discovery.admit(&mut p.store, p.task.id, &client).is_err());
        assert!(p.store.report(p.task.id)?.attempts.is_empty());
    }
    Ok(())
}
