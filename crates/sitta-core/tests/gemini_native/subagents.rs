use super::*;

fn spawn(p: &mut Project, mode: &str) -> Result<GeminiAttempt> {
    fs::write(p.workspace.join("fixture.txt"), "child observation")?;
    let mut s = connect(p, mode)?;
    s.start_turn(&mut p.store, "delegate a read")?;
    let r = approval(&mut s, &mut p.store)?;
    assert_eq!(r.params["tool_name"], "invoke_subagent");
    s.answer_approval(&mut p.store, &r, ApprovalDecision::Approve)?;
    Ok(s)
}

#[test]
fn child_read_report_and_unknown_usage_survive_reopen_without_resuming_child() -> Result<()> {
    let mut p = Project::new()?;
    let mut s = spawn(&mut p, "native-child")?;
    let parent = s.state().session_id.clone();
    let first = approval(&mut s, &mut p.store)?;
    assert_eq!(first.params["tool_name"], "view_file");
    assert!(first.params["child_id"].is_string());
    s.answer_approval(&mut p.store, &first, ApprovalDecision::Approve)?;
    completed(&mut s, &mut p.store)?;
    let runs = settle(&mut s, &mut p.store)?;
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].status, AgentToolStatus::Completed);
    assert!(
        matches!(&runs[0].tool, AgentTool::Subagent { model, role, provider_id: Some(id), result: Some(result), reported_tokens: None, .. }
        if model == "gemini-fixture" && role == "implementation" && id != &parent && result == "child observation")
    );
    p.save_progress(s.state().attempt_id, 1)?;
    assert!(s.close(&mut p.store)?.confirmed());
    drop(s);
    p.reopen()?;
    assert_eq!(p.store.agent_tools(p.task.id, 0, 10)?, runs);
    let mut s = connect(&mut p, "native-child")?;
    assert_eq!(s.state().session_id, parent);
    s.start_turn(&mut p.store, "another read")?;
    let r = approval(&mut s, &mut p.store)?;
    s.answer_approval(&mut p.store, &r, ApprovalDecision::Approve)?;
    let second = approval(&mut s, &mut p.store)?;
    assert_ne!(first.params["child_id"], second.params["child_id"]);
    assert!(s
        .answer_approval(&mut p.store, &first, ApprovalDecision::Approve)
        .is_err());
    s.answer_approval(&mut p.store, &second, ApprovalDecision::Approve)?;
    completed(&mut s, &mut p.store)?;
    settle(&mut s, &mut p.store)?;
    assert!(s.close(&mut p.store)?.confirmed());
    let report = p.store.report(p.task.id)?;
    assert_eq!(report.tokens[0].tokens.input_tokens, Some(200));
    assert!(report.tokens[0].tokens.incomplete);
    assert_eq!(
        fs::read_dir(p.db.with_file_name("tasks.sqlite.gemini"))?.count(),
        1
    );
    Ok(())
}

#[test]
fn child_authority_cannot_be_widened_by_host_approval() -> Result<()> {
    for mode in [
        "native-child-spawn-model",
        "native-child-spawn-workspace",
        "native-child-spawn-type",
    ] {
        let mut p = Project::new()?;
        let mut s = spawn(&mut p, mode)?;
        completed(&mut s, &mut p.store)?;
        assert_eq!(
            settle(&mut s, &mut p.store)?[0].status,
            AgentToolStatus::Declined
        );
        assert!(s.close(&mut p.store)?.confirmed());
        assert!(!p.store.report(p.task.id)?.tokens[0].tokens.incomplete);
    }
    for mode in [
        "native-child-write",
        "native-child-command",
        "native-child-nested",
        "native-child-model",
        "native-child-foreign",
    ] {
        let mut p = Project::new()?;
        let mut s = spawn(&mut p, mode)?;
        assert!(approval(&mut s, &mut p.store).is_err(), "{mode}");
        assert!(
            s.abort(&mut p.store, Outcome::Failed)?
                .owned_processes_stopped
        );
        assert_eq!(
            fs::read_to_string(p.workspace.join("fixture.txt"))?,
            "child observation"
        );
    }
    Ok(())
}

#[test]
fn child_requires_matching_read_completion_and_idle_receipts() -> Result<()> {
    for mode in [
        "native-child-post-args",
        "native-child-no-post",
        "native-child-busy",
        "native-child-no-stop",
    ] {
        let mut p = Project::new()?;
        let mut s = spawn(&mut p, mode)?;
        let r = approval(&mut s, &mut p.store)?;
        s.answer_approval(&mut p.store, &r, ApprovalDecision::Approve)?;
        let result = completed(&mut s, &mut p.store);
        assert!(
            result.is_err() || s.settle_native(&mut p.store).is_err(),
            "{mode}"
        );
        let stopped = s.abort(&mut p.store, Outcome::Failed)?;
        assert!(stopped.owned_processes_stopped);
        assert!(!stopped.confirmed());
    }
    Ok(())
}

#[test]
fn readonly_child_can_read_external_skill_references_only_after_approval() -> Result<()> {
    for (mode, decision) in [
        ("native-child-readonly", ApprovalDecision::Approve),
        ("native-child-outside", ApprovalDecision::Approve),
        ("native-child-outside", ApprovalDecision::Decline),
    ] {
        let mut p = Project::new()?;
        let mut s = spawn(&mut p, mode)?;
        let external = p.root.path().join("gemini/skills/example/references");
        fs::create_dir_all(&external)?;
        fs::write(external.join("guide.md"), "original skill reference")?;
        let r = approval(&mut s, &mut p.store)?;
        s.answer_approval(&mut p.store, &r, decision)?;
        completed(&mut s, &mut p.store)?;
        let run = settle(&mut s, &mut p.store)?.remove(0);
        let expected = if decision == ApprovalDecision::Decline {
            "declined"
        } else if mode == "native-child-outside" {
            "original skill reference"
        } else {
            "child observation"
        };
        assert!(matches!(&run.tool, AgentTool::Subagent { result: Some(r), .. } if r == expected));
        assert!(s.close(&mut p.store)?.confirmed());
    }
    Ok(())
}

#[test]
fn child_approval_obeys_cancel_and_new_messages() -> Result<()> {
    for mode in ["native-child-cancel", "native-child-messages"] {
        let mut p = Project::new()?;
        let mut s = spawn(&mut p, mode)?;
        let r = approval(&mut s, &mut p.store)?;
        if mode == "native-child-messages" {
            p.store
                .send_message(p.task.id, "changed-intent", "Stop inspecting")?;
            assert!(s
                .answer_approval(&mut p.store, &r, ApprovalDecision::Approve)
                .is_err());
            s.answer_approval(&mut p.store, &r, ApprovalDecision::Decline)?;
            completed(&mut s, &mut p.store)?;
            settle(&mut s, &mut p.store)?;
            assert!(s.close(&mut p.store)?.confirmed());
            assert_eq!(p.store.pending_messages(p.task.id)?, 1);
        } else {
            let outcome = Outcome::Cancelled;
            p.store.request_stop(s.state().attempt_id, outcome)?;
            s.answer_approval(&mut p.store, &r, ApprovalDecision::Approve)?;
            assert_eq!(
                p.store.attempt(s.state().attempt_id)?.stop_requested,
                Some(outcome)
            );
            assert!(s
                .answer_approval(&mut p.store, &r, ApprovalDecision::Approve)
                .is_err());
            assert!(s.abort(&mut p.store, outcome)?.owned_processes_stopped);
        }
    }
    Ok(())
}

#[test]
#[ignore = "requires SITTA_GEMINI_BIN and SITTA_GEMINI_MODEL; uses the real subscription"]
fn live_native_child_read_report_and_cancel() -> Result<()> {
    let mut p = Project::new()?;
    let token = format!("native-child-{}", std::process::id());
    fs::write(p.workspace.join("fixture.txt"), &token)?;
    let mut s = live_connect(&mut p)?;
    let session = s.state().session_id.clone();
    for cancel in [false, true] {
        s.start_turn(&mut p.store, "Use invoke_subagent exactly once to start one sitta-reader with Model inherit, Workspace inherit and Role Fixture Inspector. Give it this exact task without adding an absolute path: Read fixture.txt from your assigned task workspace once with view_file and return the exact content, then finish. Do not read the file yourself. Wait for the child's automatic report, then finish with actions=[] and summary containing that report. Do not call manage_task or send_message.")?;
        let end = Instant::now() + Duration::from_secs(180);
        let mut spawns = 0;
        let mut reads = 0;
        let mut cancelled = false;
        loop {
            ensure!(Instant::now() < end, "live child timeout");
            match s.next_event(&mut p.store, Duration::from_millis(50))? {
                Some(GeminiEvent::Approval(r)) => {
                    eprintln!(
                        "live child: approval {} child={}",
                        r.params["tool_name"], r.params["child_id"]
                    );
                    match r.params["tool_name"].as_str() {
                        Some("invoke_subagent") => {
                            spawns += 1;
                            ensure!(spawns == 1, "duplicate spawn");
                            let prompt = r.params["input"]["Subagents"][0]["Prompt"]
                                .as_str()
                                .context("missing child prompt")?;
                            ensure!(
                                prompt.contains("fixture.txt")
                                    && !prompt.contains(p.task.workspace.to_str().unwrap()),
                                "parent supplied the workspace instead of testing helper context"
                            );
                            s.answer_approval(&mut p.store, &r, ApprovalDecision::Approve)?;
                        }
                        Some("view_file") => {
                            reads += 1;
                            ensure!(
                                reads == 1
                                    && r.params["child_id"].is_string()
                                    && r.params["input"]["AbsolutePath"]
                                        == serde_json::json!(p.task.workspace.join("fixture.txt")),
                                "unexpected read"
                            );
                            if cancel {
                                s.interrupt(&mut p.store, Outcome::Cancelled)?;
                                let _ =
                                    s.answer_approval(&mut p.store, &r, ApprovalDecision::Approve);
                                let stopped = s.abort(&mut p.store, Outcome::Cancelled)?;
                                ensure!(
                                    stopped.owned_processes_stopped && !stopped.confirmed(),
                                    "cancel invented a child idle receipt"
                                );
                                ensure!(
                                    s.state().session_digest.is_none(),
                                    "cancelled state persisted"
                                );
                                cancelled = true;
                                break;
                            }
                            s.answer_approval(&mut p.store, &r, ApprovalDecision::Approve)?;
                        }
                        _ => anyhow::bail!("unexpected live child tool: {}", r.params),
                    }
                }
                Some(GeminiEvent::Turn { status, .. }) => {
                    ensure!(
                        status == TurnStatus::Completed && !cancel,
                        "unexpected terminal turn"
                    );
                    break;
                }
                _ => {}
            }
        }
        ensure!(spawns == 1 && reads == 1, "child did not run");
        if cancelled {
            break;
        }
        let runs = settle(&mut s, &mut p.store)?;
        ensure!(
            runs.len() == 1 && runs[0].status == AgentToolStatus::Completed,
            "child completion missing"
        );
        ensure!(
            matches!(&runs[0].tool, AgentTool::Subagent { result: Some(r), provider_id: Some(_), reported_tokens: None, .. } if r.contains(&token)),
            "child report missing: {:?}",
            runs
        );
        p.save_progress(s.state().attempt_id, 1)?;
        ensure!(s.close(&mut p.store)?.confirmed(), "parent stop missing");
        let report = p.store.report(p.task.id)?;
        ensure!(
            report.tokens[0].tokens.incomplete
                && report.tokens[0].tokens.input_tokens.is_some_and(|v| v > 0),
            "child unknown usage omitted"
        );
        eprintln!(
            "live child: report and idle verified; parent usage {:?}; total incomplete={}",
            s.state().usage,
            report.tokens[0].tokens.incomplete
        );
        drop(s);
        p.reopen()?;
        s = live_connect(&mut p)?;
        ensure!(s.state().session_id == session, "parent did not resume");
        ensure!(
            fs::read_dir(p.db.with_file_name("tasks.sqlite.gemini"))?.count() == 1,
            "child conversation persisted"
        );
    }
    Ok(())
}

#[test]
fn optional_child_report_errors_do_not_invalidate_observed_read_and_idle() -> Result<()> {
    for mode in [
        "native-child-report-malformed",
        "native-child-report-partial",
        "native-child-report-oversized",
    ] {
        let mut p = Project::new()?;
        let mut s = spawn(&mut p, mode)?;
        let r = approval(&mut s, &mut p.store)?;
        s.answer_approval(&mut p.store, &r, ApprovalDecision::Approve)?;
        completed(&mut s, &mut p.store)?;
        let runs = settle(&mut s, &mut p.store)?;
        assert_eq!(runs[0].status, AgentToolStatus::Completed);
        assert!(matches!(
            &runs[0].tool,
            AgentTool::Subagent {
                result: None,
                result_truncated: true,
                ..
            }
        ));
        assert!(s.close(&mut p.store)?.confirmed());
        assert!(p.store.report(p.task.id)?.tokens[0].tokens.incomplete);
    }
    Ok(())
}
