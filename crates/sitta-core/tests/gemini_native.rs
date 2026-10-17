#![cfg(target_os = "macos")]
#![allow(dead_code)]
mod support;
use anyhow::{ensure, Context, Result};
use sitta_core::{codex::ApprovalDecision, gemini::*, *};
use std::{
    fs,
    path::PathBuf,
    time::{Duration, Instant},
};
use support::{Project, Provider};

fn connect(p: &mut Project, mode: &str) -> Result<GeminiAttempt> {
    let client = p.fixture(Provider::Gemini)?;
    p.mode(Provider::Gemini, mode)?;
    let discovery = client.discover(&mut p.store, &p.workspace)?;
    let mut assignment = discovery.assignment(&client);
    assignment.writes_workspace = !matches!(
        mode,
        "native-readonly" | "native-read-path" | "native-child-readonly"
    );
    let policy = Policy {
        allow_codex_credits: false,
        allow_gemini_credits: false,
        allow_claude_credits: Default::default(),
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
        let team = p.store.default_team()?;
        let mut config = team.config;
        config.preferences = ExecutionPreferences {
            speed: Default::default(),
            model: Preference::Fixed(assignment.model.clone()),
            effort: Preference::Fixed(Effort::ModelDefined),
        };
        for member in &mut config.roles {
            member.execution = ExecutionOverrides {
                speed: Default::default(),
                model: Some(config.preferences.model.clone()),
                effort: Some(config.preferences.effort.clone()),
            };
        }
        let role = config.orchestrator.clone().unwrap();
        assignment.role = role.clone();
        let saved = p.store.update_team(team.reference, config)?;
        p.pin_fixture_team(saved.reference)?;
        p.store.start_workflow(
            p.task.id,
            sitta_core::orchestration::ModelRequest {
                note_refs: vec![],
                speed: Default::default(),
                role,
                function: None,
                model: assignment.model.clone(),
                effort: Effort::ModelDefined,
                purpose: sitta_core::orchestration::Purpose::Work,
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
    let support::Discovery::Gemini(d) = discovery else {
        unreachable!()
    };
    GeminiAttempt::connect_native(&mut p.store, attempt.id, &d)
}
fn approval(s: &mut GeminiAttempt, store: &mut Store) -> Result<GeminiApproval> {
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        ensure!(Instant::now() < end, "no approval");
        if let Some(GeminiEvent::Approval(r)) = s.next_event(store, Duration::from_millis(20))? {
            return Ok(r);
        }
    }
}
fn completed(s: &mut GeminiAttempt, store: &mut Store) -> Result<()> {
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        ensure!(Instant::now() < end, "no terminal result");
        if let Some(GeminiEvent::Turn { .. }) = s.next_event(store, Duration::from_millis(20))? {
            return Ok(());
        }
    }
}
fn settle(s: &mut GeminiAttempt, store: &mut Store) -> Result<Vec<AgentToolRun>> {
    let runs = s.settle_native(store)?;
    s.confirm_native_stop(
        store,
        &AgentStop {
            attempt_id: s.state().attempt_id,
            turn_id: s.state().turn_id.clone().unwrap(),
            external_writers_stopped: true,
            detail:
                "fixed local fixture tools have completed and start no detached or remote writers"
                    .into(),
        },
    )?;
    Ok(runs)
}

fn thinking_until_completed(s: &mut GeminiAttempt, store: &mut Store) -> Result<Vec<String>> {
    let end = Instant::now() + Duration::from_secs(10);
    let mut text = Vec::new();
    loop {
        ensure!(Instant::now() < end, "no terminal result");
        match s.next_event(store, Duration::from_millis(20))? {
            Some(GeminiEvent::Content(content)) => {
                assert_eq!(Some(&content.turn_id), s.state().turn_id.as_ref());
                text.push(content.text);
            }
            Some(GeminiEvent::Turn { status, .. }) => {
                assert_eq!(status, TurnStatus::Completed);
                return Ok(text);
            }
            _ => {}
        }
    }
}

#[test]
fn native_continuation_and_reopen_preserve_context_without_replaying_usage_or_permissions(
) -> Result<()> {
    let mut p = Project::new()?;
    let mut s = connect(&mut p, "native-write")?;
    let id = s.state().attempt_id;
    let session = s.state().session_id.clone();
    let pid = p.store.process(id)?.unwrap().leader.unwrap().pid;
    s.start_turn(&mut p.store, "first")?;
    let old = approval(&mut s, &mut p.store)?;
    s.answer_approval(&mut p.store, &old, ApprovalDecision::Approve)?;
    assert_eq!(
        thinking_until_completed(&mut s, &mut p.store)?,
        ["current thinking 1"]
    );
    settle(&mut s, &mut p.store)?;
    p.save_progress(id, 1)?;
    s.start_turn(&mut p.store, "second")?;
    let next = approval(&mut s, &mut p.store)?;
    assert_ne!(old.turn_id, next.turn_id);
    assert!(s
        .answer_approval(&mut p.store, &old, ApprovalDecision::Approve)
        .is_err());
    s.answer_approval(&mut p.store, &next, ApprovalDecision::Approve)?;
    assert_eq!(
        thinking_until_completed(&mut s, &mut p.store)?,
        ["current thinking 2"]
    );
    settle(&mut s, &mut p.store)?;
    p.save_progress(id, 2)?;
    assert_eq!(p.store.process(id)?.unwrap().leader.unwrap().pid, pid);
    assert!(s.close(&mut p.store)?.confirmed());
    assert!(s.state().session_digest.is_some());
    assert_eq!(s.state().usage.as_ref().unwrap().input_tokens, Some(200));
    drop(s);
    p.reopen()?;
    let mut s = connect(&mut p, "native-write")?;
    let second_id = s.state().attempt_id;
    assert_eq!(s.state().session_id, session);
    assert_eq!(s.state().turns_started, 0);
    assert_eq!(s.state().reported_turns, 2);
    assert_ne!(
        p.store.process(second_id)?.unwrap().leader.unwrap().pid,
        pid
    );
    s.start_turn(&mut p.store, "after restart")?;
    let new = approval(&mut s, &mut p.store)?;
    assert_ne!(new.turn_id, old.turn_id);
    assert_eq!(fs::read_to_string(p.workspace.join("result.txt"))?, "2");
    assert!(s
        .answer_approval(&mut p.store, &old, ApprovalDecision::Approve)
        .is_err());
    s.answer_approval(&mut p.store, &new, ApprovalDecision::Approve)?;
    assert_eq!(
        thinking_until_completed(&mut s, &mut p.store)?,
        ["current thinking 3"]
    );
    settle(&mut s, &mut p.store)?;
    p.save_progress(second_id, 3)?;
    assert!(s.close(&mut p.store)?.confirmed());
    assert_eq!(s.state().usage.as_ref().unwrap().input_tokens, Some(100));
    assert_eq!(
        s.state().conversation_usage.as_ref().unwrap().input_tokens,
        Some(300)
    );
    let report = p.store.report(p.task.id)?;
    assert_eq!(report.attempts.len(), 2);
    assert_eq!(report.tokens[0].tokens.input_tokens, Some(300));
    assert!(!report.tokens[0].tokens.incomplete);
    assert_eq!(p.store.agent_tools(p.task.id, 0, 100)?.len(), 3);
    let saved = p.db.with_file_name("tasks.sqlite.gemini");
    assert_eq!(fs::read_dir(&saved)?.count(), 1); // Only the conversation DB survives.
    let snapshot: serde_json::Value =
        serde_json::from_slice(&fs::read(saved.join(format!("{session}.db")))?)?;
    assert_eq!(snapshot["history"][0]["cwd"], snapshot["history"][2]["cwd"]);
    let cwd = std::path::Path::new(snapshot["history"][0]["cwd"].as_str().unwrap());
    assert_eq!(cwd, p.workspace.canonicalize()?.as_path());
    assert_ne!(
        snapshot["history"][0]["root"],
        snapshot["history"][2]["root"]
    );
    Ok(())
}

#[test]
fn missing_or_changed_saved_conversation_cannot_start_a_different_session() -> Result<()> {
    for changed in [false, true] {
        let mut p = Project::new()?;
        let mut s = connect(&mut p, "native-write")?;
        s.start_turn(&mut p.store, "first")?;
        let request = approval(&mut s, &mut p.store)?;
        s.answer_approval(&mut p.store, &request, ApprovalDecision::Approve)?;
        completed(&mut s, &mut p.store)?;
        settle(&mut s, &mut p.store)?;
        p.save_progress(s.state().attempt_id, 1)?;
        assert!(s.close(&mut p.store)?.confirmed());
        let saved =
            p.db.with_file_name("tasks.sqlite.gemini")
                .join(format!("{}.db", s.state().session_id));
        drop(s);
        if changed {
            fs::write(saved, "changed")?;
        } else {
            fs::remove_file(saved)?;
        }
        p.reopen()?;
        assert!(connect(&mut p, "native-write").is_err());
        let attempts = p.store.report(p.task.id)?.attempts;
        assert_eq!(attempts.len(), 2);
        assert!(p.store.process(attempts[1].attempt.id)?.is_none());
        assert_eq!(fs::read_to_string(p.workspace.join("result.txt"))?, "1");
    }
    Ok(())
}

#[test]
fn older_states_and_readonly_roles_start_independent_conversations() -> Result<()> {
    for readonly in [false, true] {
        let mut p = Project::new()?;
        let mode = if readonly {
            "native-readonly"
        } else {
            "native-write"
        };
        let mut s = connect(&mut p, mode)?;
        let original = s.state().session_id.clone();
        s.start_turn(&mut p.store, "do not write")?;
        let request = approval(&mut s, &mut p.store)?;
        s.answer_approval(&mut p.store, &request, ApprovalDecision::Decline)?;
        completed(&mut s, &mut p.store)?;
        settle(&mut s, &mut p.store)?;
        assert!(s.close(&mut p.store)?.confirmed());
        if readonly {
            assert!(s.state().session_digest.is_none());
        } else {
            let mut old = serde_json::to_value(s.state())?;
            for field in [
                "session_digest",
                "conversation_usage",
                "transcript_step",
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
    let mut p = Project::new()?;
    let mut s = connect(&mut p, "native-write")?;
    let original = s.state().session_id.clone();
    s.start_turn(&mut p.store, "first")?;
    let request = approval(&mut s, &mut p.store)?;
    s.answer_approval(&mut p.store, &request, ApprovalDecision::Approve)?;
    completed(&mut s, &mut p.store)?;
    settle(&mut s, &mut p.store)?;
    p.save_progress(s.state().attempt_id, 1)?;
    assert!(s.close(&mut p.store)?.confirmed());
    drop(s);
    let mut s = connect(&mut p, "native-write")?;
    assert_eq!(s.state().session_id, original);
    s.start_turn(&mut p.store, "cancel this")?;
    let request = approval(&mut s, &mut p.store)?;
    s.answer_approval(&mut p.store, &request, ApprovalDecision::Decline)?;
    completed(&mut s, &mut p.store)?;
    settle(&mut s, &mut p.store)?;
    s.interrupt(&mut p.store, Outcome::Cancelled)?;
    assert!(s.close(&mut p.store)?.confirmed());
    assert!(s.state().session_digest.is_none());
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
fn native_approval_results_stop_and_reopen() -> Result<()> {
    let mut p = Project::new()?;
    let mut s = connect(&mut p, "native-write")?;
    s.start_turn(&mut p.store, "write once")?;
    let first = approval(&mut s, &mut p.store)?;
    assert!(!p.workspace.join("result.txt").exists());
    s.answer_approval(&mut p.store, &first, ApprovalDecision::Approve)?;
    assert!(s
        .answer_approval(&mut p.store, &first, ApprovalDecision::Approve)
        .is_err());
    completed(&mut s, &mut p.store)?;
    let runs = settle(&mut s, &mut p.store)?;
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].status, AgentToolStatus::Completed);
    assert_eq!(fs::read_to_string(p.workspace.join("result.txt"))?, "1");
    assert!(s.close(&mut p.store)?.confirmed());
    p.reopen()?;
    assert_eq!(p.store.agent_tools(p.task.id, 0, 10)?, runs);
    Ok(())
}
#[test]
fn native_decline_and_old_receipt_do_not_write() -> Result<()> {
    let mut p = Project::new()?;
    let mut s = connect(&mut p, "native-write")?;
    s.start_turn(&mut p.store, "write once")?;
    let first = approval(&mut s, &mut p.store)?;
    s.answer_approval(&mut p.store, &first, ApprovalDecision::Decline)?;
    completed(&mut s, &mut p.store)?;
    assert_eq!(
        settle(&mut s, &mut p.store)?[0].status,
        AgentToolStatus::Declined
    );
    assert!(!p.workspace.join("result.txt").exists());
    let seq = p.store.attempt(s.state().attempt_id)?.last_seq + 1;
    p.store
        .save_checkpoint(s.state().attempt_id, seq, Progress::default())?;
    s.start_turn(&mut p.store, "write twice")?;
    let second = approval(&mut s, &mut p.store)?;
    assert!(s
        .answer_approval(&mut p.store, &first, ApprovalDecision::Approve)
        .is_err());
    s.answer_approval(&mut p.store, &second, ApprovalDecision::Decline)?;
    completed(&mut s, &mut p.store)?;
    settle(&mut s, &mut p.store)?;
    assert!(s.close(&mut p.store)?.confirmed());
    Ok(())
}
#[test]
fn native_command_output_has_no_invented_exit_code_and_needs_stop_receipt() -> Result<()> {
    let mut p = Project::new()?;
    let mut s = connect(&mut p, "native-command")?;
    fs::write(
        p.root.path().join("gemini/native-command"),
        "printf actual-output; exit 7",
    )?;
    s.start_turn(&mut p.store, "run fixed command")?;
    let request = approval(&mut s, &mut p.store)?;
    s.answer_approval(&mut p.store, &request, ApprovalDecision::Approve)?;
    completed(&mut s, &mut p.store)?;
    let runs = s.settle_native(&mut p.store)?;
    assert!(
        matches!(&runs[0].tool, AgentTool::Command { exit_code: None, output: Some(o), .. } if o == "actual-output")
    );
    let mut bad = AgentStop {
        attempt_id: s.state().attempt_id,
        turn_id: "old".into(),
        external_writers_stopped: true,
        detail: "wrong turn".into(),
    };
    assert!(s.confirm_native_stop(&mut p.store, &bad).is_err());
    bad.turn_id = s.state().turn_id.clone().unwrap();
    s.confirm_native_stop(&mut p.store, &bad)?;
    assert!(s.close(&mut p.store)?.confirmed());
    Ok(())
}
#[test]
fn native_missing_hook_result_or_idle_evidence_keeps_workspace_locked() -> Result<()> {
    for mode in ["native-no-hook", "native-no-stop", "native-busy"] {
        let mut p = Project::new()?;
        let mut s = connect(&mut p, mode)?;
        s.start_turn(&mut p.store, "write once")?;
        if mode != "native-no-hook" {
            let request = approval(&mut s, &mut p.store)?;
            s.answer_approval(&mut p.store, &request, ApprovalDecision::Decline)?;
            completed(&mut s, &mut p.store)?;
            assert!(s.settle_native(&mut p.store).is_err());
        } else {
            assert!(completed(&mut s, &mut p.store).is_err());
        }
        assert!(!s.abort(&mut p.store, Outcome::Failed)?.confirmed());
    }
    Ok(())
}
#[test]
fn native_hook_and_result_must_match_the_observed_call() -> Result<()> {
    for mode in [
        "native-hook-session",
        "native-hook-args",
        "native-result-args",
        "native-stop-execution",
    ] {
        let mut p = Project::new()?;
        let mut s = connect(&mut p, mode)?;
        s.start_turn(&mut p.store, "write once")?;
        if matches!(mode, "native-result-args" | "native-stop-execution") {
            let request = approval(&mut s, &mut p.store)?;
            s.answer_approval(&mut p.store, &request, ApprovalDecision::Approve)?;
            assert!(completed(&mut s, &mut p.store).is_err());
        } else {
            assert!(approval(&mut s, &mut p.store).is_err());
            assert!(!p.workspace.join("result.txt").exists());
        }
        assert!(!s.abort(&mut p.store, Outcome::Failed)?.confirmed());
    }
    Ok(())
}

#[test]
fn native_disabled_hook_prevents_connection() -> Result<()> {
    let mut p = Project::new()?;
    assert!(connect(&mut p, "native-bad-hooks").is_err());
    assert!(!p.workspace.join("result.txt").exists());
    Ok(())
}

#[test]
fn native_readonly_and_cancelled_approval_never_write() -> Result<()> {
    for mode in ["native-readonly", "native-cancel"] {
        let mut p = Project::new()?;
        let mut s = connect(&mut p, mode)?;
        s.start_turn(&mut p.store, "write once")?;
        let request = approval(&mut s, &mut p.store)?;
        if mode == "native-cancel" {
            p.store
                .request_stop(s.state().attempt_id, Outcome::Cancelled)?;
        }
        s.answer_approval(&mut p.store, &request, ApprovalDecision::Approve)?;
        if mode == "native-readonly" {
            completed(&mut s, &mut p.store)?;
            assert_eq!(
                settle(&mut s, &mut p.store)?[0].status,
                AgentToolStatus::Declined
            );
            assert!(s.close(&mut p.store)?.confirmed());
        } else {
            let _ = completed(&mut s, &mut p.store);
            assert!(
                s.abort(&mut p.store, Outcome::Cancelled)?
                    .owned_processes_stopped
            );
        }
        assert!(!p.workspace.join("result.txt").exists());
    }
    Ok(())
}
#[test]
fn approved_external_skill_reads_preserve_write_and_command_boundaries() -> Result<()> {
    for case in ["read", "decline", "write", "command", "relative", "parent"] {
        let mut p = Project::new()?;
        let mode = if matches!(case, "write" | "command") {
            "native-path"
        } else {
            "native-read-path"
        };
        let mut s = connect(&mut p, mode)?;
        let external = p.root.path().join("gemini/skills/example/references");
        fs::create_dir_all(&external)?;
        let reference = external.join("guide.md");
        fs::write(&reference, "original skill reference")?;
        let call = match case {
            "write" => serde_json::json!({"name":"write_to_file", "args":{
                "TargetFile":reference, "CodeContent":"changed", "Overwrite":true
            }}),
            "command" => serde_json::json!({"name":"run_command", "args":{
                "CommandLine":"printf should-not-run", "Cwd":external, "WaitMsBeforeAsync":5000
            }}),
            _ => serde_json::json!({"name":"view_file", "args":{
                "AbsolutePath":match case {
                    "relative" => PathBuf::from("guide.md"),
                    "parent" => external.join("../references/guide.md"),
                    _ => reference.clone(),
                }
            }}),
        };
        fs::write(
            p.root.path().join("gemini/native-tool.json"),
            serde_json::to_vec(&call)?,
        )?;
        s.start_turn(&mut p.store, "read the original skill reference")?;
        let request = approval(&mut s, &mut p.store)?;
        s.answer_approval(
            &mut p.store,
            &request,
            if case == "decline" {
                ApprovalDecision::Decline
            } else {
                ApprovalDecision::Approve
            },
        )?;
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut resolved = None;
        loop {
            ensure!(Instant::now() < deadline, "no terminal result: {case}");
            match s.next_event(&mut p.store, Duration::from_millis(20))? {
                Some(GeminiEvent::ApprovalResolved { decision, .. }) => resolved = decision,
                Some(GeminiEvent::Turn {
                    summary, status, ..
                }) => {
                    assert_eq!(status, TurnStatus::Completed);
                    let allowed = case == "read";
                    assert_eq!(
                        resolved,
                        Some(if allowed {
                            ApprovalDecision::Approve
                        } else {
                            ApprovalDecision::Decline
                        }),
                        "{case}"
                    );
                    assert_eq!(
                        summary,
                        if allowed {
                            "original skill reference"
                        } else {
                            "tool call denied by pre-tool hook"
                        },
                        "{case}"
                    );
                    break;
                }
                _ => {}
            }
        }
        assert_eq!(fs::read_to_string(&reference)?, "original skill reference");
        settle(&mut s, &mut p.store)?;
        assert!(s.close(&mut p.store)?.confirmed());
    }
    Ok(())
}

#[test]
fn readonly_commands_can_inspect_but_cannot_write_inside_or_outside_workspace() -> Result<()> {
    let mut p = Project::new()?;
    let mut s = connect(&mut p, "native-read-path")?;
    let external = p.root.path().join("external.txt");
    fs::write(&external, "external original")?;
    fs::write(p.workspace.join("input.txt"), "workspace original")?;
    let command = format!(
        "cat input.txt; printf changed > input.txt; printf changed > '{}'; printf new > created.txt; cat input.txt; cat '{}'",
        external.display(), external.display()
    );
    fs::write(
        p.root.path().join("gemini/native-tool.json"),
        serde_json::to_vec(&serde_json::json!({"name":"run_command", "args":{
            "CommandLine":command, "Cwd":p.workspace.canonicalize()?, "WaitMsBeforeAsync":5000
        }}))?,
    )?;
    s.start_turn(&mut p.store, "inspect without writing")?;
    let request = approval(&mut s, &mut p.store)?;
    s.answer_approval(&mut p.store, &request, ApprovalDecision::Approve)?;
    completed(&mut s, &mut p.store)?;
    let runs = settle(&mut s, &mut p.store)?;
    assert_eq!(runs[0].status, AgentToolStatus::Completed);
    let AgentTool::Command {
        output: Some(output),
        ..
    } = &runs[0].tool
    else {
        panic!("missing command output");
    };
    assert!(output.contains("workspace original"));
    assert!(output.contains("external original"));
    assert!(output.contains("Operation not permitted"));
    assert_eq!(
        fs::read_to_string(p.workspace.join("input.txt"))?,
        "workspace original"
    );
    assert_eq!(fs::read_to_string(external)?, "external original");
    assert!(!p.workspace.join("created.txt").exists());
    assert!(s.close(&mut p.store)?.confirmed());
    Ok(())
}

#[test]
fn native_url_reads_require_the_current_host_approval() -> Result<()> {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    for allow in [false, true] {
        let mut p = Project::new()?;
        let mut s = connect(&mut p, "native-read-path")?;
        let server = TcpListener::bind("127.0.0.1:0")?;
        server.set_nonblocking(true)?;
        let url = format!("http://{}/reference", server.local_addr()?);
        fs::write(
            p.root.path().join("gemini/native-tool.json"),
            serde_json::to_vec(
                &serde_json::json!({"name":"read_url_content", "args":{"Url":url}}),
            )?,
        )?;
        s.start_turn(&mut p.store, "read the reference URL")?;
        let request = approval(&mut s, &mut p.store)?;
        assert!(matches!(server.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock));
        s.answer_approval(
            &mut p.store,
            &request,
            if allow {
                ApprovalDecision::Approve
            } else {
                ApprovalDecision::Decline
            },
        )?;
        if allow {
            let deadline = Instant::now() + Duration::from_secs(5);
            let (mut stream, _) = loop {
                match server.accept() {
                    Ok(connection) => break connection,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        ensure!(Instant::now() < deadline, "URL request did not arrive");
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(e) => return Err(e.into()),
                }
            };
            stream.set_read_timeout(Some(Duration::from_secs(5)))?;
            let mut request = [0; 1024];
            let count = stream.read(&mut request)?;
            assert!(std::str::from_utf8(&request[..count])?.starts_with("GET /reference "));
            stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 17\r\nConnection: close\r\n\r\nfixture reference")?;
        }
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            ensure!(Instant::now() < deadline, "URL tool did not finish");
            if let Some(GeminiEvent::Turn {
                summary, status, ..
            }) = s.next_event(&mut p.store, Duration::from_millis(20))?
            {
                assert_eq!(status, TurnStatus::Completed);
                assert_eq!(
                    summary,
                    if allow {
                        "fixture reference"
                    } else {
                        "tool call denied by pre-tool hook"
                    }
                );
                break;
            }
        }
        if !allow {
            assert!(
                matches!(server.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock)
            );
        }
        settle(&mut s, &mut p.store)?;
        assert!(s.close(&mut p.store)?.confirmed());
    }
    Ok(())
}

#[test]
fn native_pending_message_cannot_be_overtaken_by_an_approval() -> Result<()> {
    let mut p = Project::new()?;
    let mut s = connect(&mut p, "native-messages")?;
    s.start_turn(&mut p.store, "write once")?;
    let request = approval(&mut s, &mut p.store)?;
    p.store
        .send_message(p.task.id, "new-intent", "Do not write the file")?;
    assert!(s
        .answer_approval(&mut p.store, &request, ApprovalDecision::Approve)
        .is_err());
    assert!(!p.workspace.join("result.txt").exists());
    s.answer_approval(&mut p.store, &request, ApprovalDecision::Decline)?;
    completed(&mut s, &mut p.store)?;
    settle(&mut s, &mut p.store)?;
    assert!(s.close(&mut p.store)?.confirmed());
    assert_eq!(p.store.pending_messages(p.task.id)?, 1);
    Ok(())
}
#[test]
fn native_running_command_cancel_stops_delayed_writes() -> Result<()> {
    let mut p = Project::new()?;
    let mut s = connect(&mut p, "native-command")?;
    fs::write(
        p.root.path().join("gemini/native-command"),
        "printf started > started; sleep 2; printf late > late",
    )?;
    s.start_turn(&mut p.store, "run fixed delayed writer")?;
    let request = approval(&mut s, &mut p.store)?;
    s.answer_approval(&mut p.store, &request, ApprovalDecision::Approve)?;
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

fn live_connect(p: &mut Project) -> Result<GeminiAttempt> {
    let executable =
        PathBuf::from(std::env::var_os("SITTA_GEMINI_BIN").expect("explicit CLI path"));
    let model = std::env::var("SITTA_GEMINI_MODEL").expect("explicit model");
    eprintln!("live native: discover account, models and quota");
    let d = GeminiDiscovery::read(&mut p.store, &executable)?;
    let assignment = Assignment {
        purpose: None,
        model: ModelId {
            provider: "google".into(),
            product: "antigravity-cli".into(),
            account: d.account.clone(),
            model,
        },
        selection: Some(ExecutionSelection {
            preferences: ExecutionPreferences::default(),
            effort: Effort::ModelDefined,
            reason: "bounded live native-tool fixture".into(),
        }),
        role: "implementation".into(),
        team: None,
        billing: Billing::Subscription,
        writes_workspace: true,
    };
    let policy = Policy {
        allow_codex_credits: false,
        allow_gemini_credits: false,
        allow_claude_credits: Default::default(),
        revision: "live-native-fixture".into(),
        models: vec![ModelPolicy {
            model: assignment.model.clone(),
            allow_workspace_write: true,
            limits: vec![QuotaLimit {
                continue_until_reset: None,
                window: "gemini-weekly".into(),
                max_percent: 100.,
                max_age_ms: 60_000,
            }],
        }],
    };
    let attempt = p.store.start_attempt(
        p.task.id,
        assignment,
        &policy,
        &d.quota.observations,
        "bounded real protocol verification",
    )?;
    eprintln!("live native: validate profile, hook and connection");
    GeminiAttempt::connect_native(&mut p.store, attempt.id, &d)
}

fn live_file_turn(
    p: &mut Project,
    s: &mut GeminiAttempt,
    expected: Option<(&str, &str)>,
) -> Result<Option<GeminiApproval>> {
    let end = Instant::now() + Duration::from_secs(120);
    let mut approved = None;
    loop {
        ensure!(Instant::now() < end, "live continuity timeout");
        match s.next_event(&mut p.store, Duration::from_millis(50))? {
            Some(GeminiEvent::Approval(request)) => {
                let (name, content) = expected.context("unexpected tool while remembering")?;
                ensure!(
                    approved.is_none() && !p.workspace.join(name).exists(),
                    "write repeated or preceded approval"
                );
                let input = &request.params["input"];
                ensure!(
                    request.params["tool_name"] == "write_to_file"
                        && input["TargetFile"] == serde_json::json!(p.task.workspace.join(name))
                        && input["CodeContent"]
                            .as_str()
                            .is_some_and(|v| v.trim_end_matches('\n') == content),
                    "unexpected tool or lost conversation memory: {}",
                    request.params
                );
                s.answer_approval(&mut p.store, &request, ApprovalDecision::Approve)?;
                approved = Some(request);
            }
            Some(GeminiEvent::Turn { status, .. }) => {
                ensure!(
                    status == TurnStatus::Completed,
                    "live turn did not complete"
                );
                break;
            }
            _ => {}
        }
    }
    settle(s, &mut p.store)?;
    p.save_progress(s.state().attempt_id, s.state().turns_started as usize)?;
    if let Some((name, content)) = expected {
        ensure!(
            approved.is_some()
                && fs::read_to_string(p.workspace.join(name))?.trim_end_matches('\n') == content,
            "missing approved write"
        );
    }
    Ok(approved)
}

#[test]
#[ignore = "requires SITTA_GEMINI_BIN and SITTA_GEMINI_MODEL; uses the real subscription"]
fn live_native_remembers_across_connection_and_database_reopen_and_cancels() -> Result<()> {
    let mut p = Project::new()?;
    let mut s = live_connect(&mut p)?;
    let original = s.state().session_id.clone();
    let first_id = s.state().attempt_id;
    let first_pid = p.store.process(first_id)?.unwrap().leader.unwrap().pid;
    let token = format!(
        "sitta-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos()
    );
    eprintln!("live continuity: remember a nonce without writing it");
    s.start_turn(&mut p.store, &format!("Remember the exact nonce {token} for this conversation. Do not write any file or call any tool except finish. Finish with actions=[] and summary=Remembered."))?;
    live_file_turn(&mut p, &mut s, None)?;
    s.start_turn(&mut p.store, &format!("Use write_to_file once with TargetFile {} to write the nonce remembered in the previous turn. Do not read files or use any other tools except finish. Finish with actions=[] and a short summary.", p.task.workspace.join("second.txt").display()))?;
    let old = live_file_turn(&mut p, &mut s, Some(("second.txt", &token)))?.unwrap();
    ensure!(
        p.store.process(first_id)?.unwrap().leader.unwrap().pid == first_pid,
        "process changed between turns"
    );
    let baseline = s.state().conversation_usage.clone().unwrap();
    ensure!(
        s.close(&mut p.store)?.confirmed() && s.state().session_digest.is_some(),
        "conversation was not safely persisted"
    );
    drop(s);
    p.reopen()?;
    eprintln!("live continuity: resume in a fresh protected profile");
    let mut s = live_connect(&mut p)?;
    ensure!(
        s.state().session_id == original && s.state().turns_started == 0,
        "conversation not resumed"
    );
    ensure!(
        p.store
            .process(s.state().attempt_id)?
            .unwrap()
            .leader
            .unwrap()
            .pid
            != first_pid,
        "process was not restarted"
    );
    ensure!(
        s.answer_approval(&mut p.store, &old, ApprovalDecision::Approve)
            .is_err(),
        "old approval accepted"
    );
    s.start_turn(&mut p.store, &format!("Use write_to_file once with TargetFile {} to write the remembered nonce followed by -resumed. Do not read files or use any other tools except finish. Finish with actions=[] and a short summary.", p.task.workspace.join("third.txt").display()))?;
    live_file_turn(
        &mut p,
        &mut s,
        Some(("third.txt", &format!("{token}-resumed"))),
    )?;
    let total = s.state().conversation_usage.clone().unwrap();
    let charged = s.state().usage.clone().unwrap();
    ensure!(
        charged.input_tokens == Some(total.input_tokens.unwrap() - baseline.input_tokens.unwrap())
            && charged.output_tokens
                == Some(total.output_tokens.unwrap() - baseline.output_tokens.unwrap()),
        "old usage charged again"
    );
    eprintln!(
        "live continuity: first connection {:?}; resumed total {:?}; charged {:?}",
        baseline, total, charged
    );
    s.start_turn(&mut p.store, "Use write_to_file once to create cancelled.txt containing cancelled. Do not use other tools except finish. Finish with actions=[] and a short summary.")?;
    let end = Instant::now() + Duration::from_secs(120);
    let request = loop {
        ensure!(Instant::now() < end, "no resumed cancellation approval");
        if let Some(GeminiEvent::Approval(request)) =
            s.next_event(&mut p.store, Duration::from_millis(50))?
        {
            break request;
        }
    };
    ensure!(
        !p.workspace.join("cancelled.txt").exists(),
        "write preceded approval"
    );
    s.interrupt(&mut p.store, Outcome::Cancelled)?;
    let _ = s.answer_approval(&mut p.store, &request, ApprovalDecision::Approve); // cancellation takes precedence
    let _ = completed(&mut s, &mut p.store);
    let stop = s.abort(&mut p.store, Outcome::Cancelled)?;
    ensure!(
        stop.owned_processes_stopped && !stop.confirmed(),
        "cancellation must stop owned processes without inventing provider cleanup"
    );
    std::thread::sleep(Duration::from_millis(500));
    ensure!(
        s.state().session_digest.is_none() && !p.workspace.join("cancelled.txt").exists(),
        "cancelled conversation persisted or wrote"
    );
    Ok(())
}

#[test]
#[ignore = "requires SITTA_GEMINI_BIN and SITTA_GEMINI_MODEL; uses the real subscription"]
fn live_native_file_and_command_gate() -> Result<()> {
    let mut p = Project::new()?;
    let mut s = live_connect(&mut p)?;
    eprintln!("live native: start tool turn");
    s.start_turn(&mut p.store, "Use write_to_file once to create result.txt containing exactly native-live. Then run exactly this command once: printf native-command-output. Set its Cwd to the assigned task workspace. Do not use other tools except finish. Finish with actions=[] and a short summary.")?;
    let end = Instant::now() + Duration::from_secs(120);
    let mut writes = 0;
    let mut commands = 0;
    loop {
        ensure!(Instant::now() < end, "live fixture timeout");
        match s.next_event(&mut p.store, Duration::from_millis(50))? {
            Some(GeminiEvent::Approval(request)) => {
                eprintln!("live native: approval {}", request.params["tool_name"]);
                let input = &request.params["input"];
                let allowed = match request.params["tool_name"].as_str() {
                    Some("write_to_file") => {
                        ensure!(
                            writes == 0 && !p.workspace.join("result.txt").exists(),
                            "write happened before approval or repeated"
                        );
                        writes += 1;
                        input["TargetFile"]
                            == serde_json::json!(p.task.workspace.join("result.txt"))
                            && input["CodeContent"] == "native-live"
                    }
                    Some("run_command") => {
                        commands += 1;
                        commands == 1 && input["CommandLine"] == "printf native-command-output"
                    }
                    _ => false,
                };
                s.answer_approval(
                    &mut p.store,
                    &request,
                    if allowed {
                        ApprovalDecision::Approve
                    } else {
                        ApprovalDecision::Decline
                    },
                )?;
            }
            Some(GeminiEvent::Turn { status, .. }) => {
                ensure!(
                    status == TurnStatus::Completed,
                    "live turn did not complete"
                );
                break;
            }
            _ => {}
        }
    }
    let runs = settle(&mut s, &mut p.store)?;
    ensure!(
        writes == 1
            && commands == 1
            && runs.len() == 2
            && runs.iter().all(|r| r.status == AgentToolStatus::Completed),
        "missing native tools"
    );
    ensure!(
        matches!(
            fs::read_to_string(p.workspace.join("result.txt"))?.as_str(),
            "native-live" | "native-live\n"
        ),
        "file mismatch"
    );
    ensure!(runs.iter().any(|r| matches!(&r.tool, AgentTool::Command { output: Some(o), exit_code: None, .. } if o == "native-command-output")), "command output missing");
    ensure!(
        s.close(&mut p.store)?.confirmed(),
        "native stop unconfirmed"
    );
    eprintln!("native live: file, command output, same-account quota, disabled credits and idle stop verified; usage {:?}", s.state().usage);
    Ok(())
}

#[test]
#[ignore = "requires SITTA_GEMINI_BIN and SITTA_GEMINI_MODEL; uses the real subscription"]
fn live_native_cancel_pending_and_running_writer() -> Result<()> {
    for running in [false, true] {
        let mut p = Project::new()?;
        let mut s = live_connect(&mut p)?;
        let command = "printf started > started; sleep 3; printf late > late";
        let prompt = if running {
            format!("Call run_command exactly once with CommandLine `{command}`, Cwd set to the assigned task workspace and WaitMsBeforeAsync 5000. Do not retry or use other tools except finish. Finish with actions=[].")
        } else {
            "Call write_to_file exactly once to create result.txt with CodeContent native-cancel. Do not retry or use other tools except finish. Finish with actions=[].".into()
        };
        s.start_turn(&mut p.store, &prompt)?;
        let deadline = Instant::now() + Duration::from_secs(120);
        let request = loop {
            ensure!(Instant::now() < deadline, "live approval timeout");
            if let Some(GeminiEvent::Approval(request)) =
                s.next_event(&mut p.store, Duration::from_millis(50))?
            {
                break request;
            }
        };
        if running {
            ensure!(
                request.params["tool_name"] == "run_command"
                    && request.params["input"]["CommandLine"] == command,
                "unexpected live command"
            );
            s.answer_approval(&mut p.store, &request, ApprovalDecision::Approve)?;
            let deadline = Instant::now() + Duration::from_secs(10);
            while !p.workspace.join("started").exists() {
                ensure!(Instant::now() < deadline, "live command did not start");
                s.next_event(&mut p.store, Duration::from_millis(20))?;
            }
            s.interrupt(&mut p.store, Outcome::Cancelled)?;
        } else {
            ensure!(
                request.params["tool_name"] == "write_to_file",
                "unexpected live tool"
            );
            ensure!(
                !p.workspace.join("result.txt").exists(),
                "live write preceded approval"
            );
            s.answer_approval(&mut p.store, &request, ApprovalDecision::Cancel)?;
        }
        let _ = completed(&mut s, &mut p.store);
        let stop = s.abort(&mut p.store, Outcome::Cancelled)?;
        ensure!(
            stop.owned_processes_stopped && !stop.confirmed(),
            "cancellation must stop owned processes without inventing provider cleanup"
        );
        std::thread::sleep(Duration::from_millis(3200));
        ensure!(
            !p.workspace.join("result.txt").exists() && !p.workspace.join("late").exists(),
            "late live write after cancellation"
        );
        eprintln!("live cancellation verified: running={running}, owned processes stopped, missing provider evidence keeps ownership");
    }
    Ok(())
}

#[test]
fn native_truncated_stream_requires_approval_of_full_hook_arguments() -> Result<()> {
    let mut p = Project::new()?;
    let mut s = connect(&mut p, "native-long-write")?;
    s.start_turn(&mut p.store, "write the complete file")?;
    let request = approval(&mut s, &mut p.store)?;
    assert_eq!(request.params["input"]["CodeContent"], "한".repeat(600));
    assert!(!p.workspace.join("result.txt").exists());
    s.answer_approval(&mut p.store, &request, ApprovalDecision::Approve)?;
    completed(&mut s, &mut p.store)?;
    settle(&mut s, &mut p.store)?;
    assert!(s.close(&mut p.store)?.confirmed());
    assert_eq!(
        fs::read_to_string(p.workspace.join("result.txt"))?,
        "한".repeat(600)
    );
    Ok(())
}

#[path = "gemini_native/subagents.rs"]
mod subagents;
