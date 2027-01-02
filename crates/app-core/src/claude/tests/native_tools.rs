use super::*;
use crate::claude;
use crate::Assignment;
use crate::Billing;
use crate::Effort;
use crate::ExecutionPreferences;
use crate::ExecutionSelection;
use crate::ModelId;
use crate::ModelPolicy;
use crate::Policy;
use crate::Progress;
use crate::QuotaLimit;
use crate::Speed;
use crate::TaskState;
use std::time::Duration;

fn connect(p: &mut Project) -> ClaudeAttempt {
    ClaudeAttempt::connect_native(&mut p.store, p.attempt.id, &p.discovery).unwrap()
}

fn task_lead(chat: bool) -> Project {
    Project::with_options("low", chat, Speed::Standard, "", Some(chat))
}

fn launch_args(p: &Project) -> Vec<String> {
    serde_json::from_slice(&fs::read(p.root.path().join("launch-args")).unwrap()).unwrap()
}

fn launch_env(p: &Project) -> Vec<serde_json::Value> {
    fs::read_to_string(p.root.path().join("launch-env"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn disallowed_arg(p: &Project) -> Option<String> {
    launch_args(p)
        .windows(2)
        .find(|pair| pair[0] == "--disallowedTools")
        .map(|pair| pair[1].clone())
}

#[test]
fn task_lead_and_roles_exclude_their_overlapping_builtin_tools() {
    for inherit in [true, false] {
        // Each case builds its project when it runs: the fixture's quota
        // observation expires after a minute, which a loaded machine can
        // spend on the earlier cases.
        // (project, lead, role)
        type Case = (fn() -> Project, bool, bool);
        let cases: [Case; 5] = [
            (|| task_lead(false), true, false),
            (|| task_lead(true), false, false),
            (|| task_role(crate::Purpose::ReadOnly), false, true),
            (|| task_role(crate::Purpose::Work), false, true),
            (|| task_role(crate::Purpose::Review), false, true),
        ];
        for (project, lead, role) in cases {
            let mut p = project();
            crate::task_settings::pin(
                &p.store.db,
                p.task.id,
                &crate::TaskSettings {
                    inherit_cli_extensions: inherit,
                },
            )
            .unwrap();
            let mut session = connect(&mut p);
            let args = launch_args(&p);
            assert_eq!(
                args.iter().any(|arg| arg == "--disable-slash-commands"),
                !inherit || lead || role,
            );
            assert_eq!(
                disallowed_arg(&p),
                if lead {
                    Some(claude::native::LEAD_DISALLOWED_TOOLS.join(","))
                } else if role {
                    Some(claude::native::ROLE_DISALLOWED_TOOLS.join(","))
                } else {
                    None
                }
            );
            assert!(!args
                .iter()
                .any(|arg| matches!(arg.as_str(), "--tools" | "--allowedTools")));
            let prompt = &args[args
                .iter()
                .position(|arg| arg == "--append-system-prompt")
                .unwrap()
                + 1];
            assert_eq!(prompt.contains("internal delegation"), !lead);
            assert_eq!(prompt.contains("Use Bremen's role tools"), lead);
            assert_eq!(prompt.contains("report the results to Bremen"), role);
            assert_eq!(session.state.lead_tools_restricted, lead);
            assert_eq!(
                session
                    .state
                    .disallowed_tools
                    .as_ref()
                    .map(|tools| tools.join(",")),
                Some(disallowed_arg(&p).unwrap_or_default())
            );
            assert_eq!(session.state.role_tools_restricted, role);
            assert!(!p.root.path().join("submitted").exists());
            // Roles retain Agent; Chat retains every built-in.
            // The fixture removes only names passed via --disallowedTools.
            finish_native_turn(&mut p, &mut session);
            assert!(!session.state.protocol_failed);
            assert!(session.close(&mut p.store).unwrap().confirmed());
        }
    }
}

fn task_role(purpose: crate::Purpose) -> Project {
    let mut p = Project::with_access("low", purpose == crate::Purpose::Work);
    p.attempt.assignment.purpose = Some(purpose);
    p.store
        .db
        .execute(
            "UPDATE attempts SET data=?1 WHERE id=?2",
            rusqlite::params![serde_json::to_string(&p.attempt).unwrap(), p.attempt.id],
        )
        .unwrap();
    p
}

fn role_attempt(resumed: bool) -> Project {
    prepare_resume(task_role(crate::Purpose::Work), resumed)
}

fn prepare_resume(mut p: Project, resumed: bool) -> Project {
    if resumed {
        let mut first = connect(&mut p);
        finish_native_turn(&mut p, &mut first);
        assert!(first.close(&mut p.store).unwrap().confirmed());
        let assignment = p.attempt.assignment.clone();
        next_attempt(&mut p, assignment);
        fs::remove_file(p.root.path().join("submitted")).unwrap();
    }
    p
}

#[test]
fn task_roles_reject_unapplied_tool_rules_before_input_including_on_resume() {
    for resumed in [false, true] {
        for mode in [
            "missing-role-tool-rule",
            "inactive-lead-tool-rule",
            "allowed-lead-tool-rule",
            "wrong-lead-tool-rule-source",
        ] {
            let mut p = role_attempt(resumed);
            p.mode(mode);
            let error = ClaudeAttempt::connect_native(&mut p.store, p.attempt.id, &p.discovery)
                .err()
                .expect("The CLI must apply every role exclusion before accepting input");
            assert!(
                error
                    .to_string()
                    .contains("does not apply the Task role tool exclusion"),
                "{mode}, resumed={resumed}: {error:#}"
            );
            assert!(!p.root.path().join("submitted").exists());
            let saved = ClaudeAttempt::saved(&p.store, p.attempt.id)
                .unwrap()
                .unwrap();
            assert_eq!(saved.resumed, resumed);
            assert!(!saved.isolation_verified);
            assert_eq!(saved.turns_started, 0);
        }
    }
}

#[test]
fn a_resumed_session_keeps_its_runtime_directory() {
    // Claude Code lists the runtime directory in its sandbox notice and sends
    // the whole notice again when a resumed session's directory differs.
    let mut p = role_attempt(true);
    let mut session = connect(&mut p);
    finish_native_turn(&mut p, &mut session);
    assert!(session.close(&mut p.store).unwrap().confirmed());
    drop(session);
    let directories: Vec<_> = launch_env(&p)
        .iter()
        .map(|env| env["CLAUDE_CODE_TMPDIR"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(directories.len(), 2, "{directories:?}");
    assert_eq!(directories[0], directories[1]);
    assert!(!Path::new(&directories[1]).exists());
}

#[test]
fn sessions_wait_for_mcp_servers_before_the_first_request() {
    // A connector that connects after the first request is announced as
    // removed and then added again in every resumed session.
    for inherit in [true, false] {
        // Built per case, like the cases above, so the quota stays fresh.
        let cases: [fn() -> Project; 2] = [|| task_lead(false), || task_role(crate::Purpose::Work)];
        for project in cases {
            let mut p = project();
            crate::task_settings::pin(
                &p.store.db,
                p.task.id,
                &crate::TaskSettings {
                    inherit_cli_extensions: inherit,
                },
            )
            .unwrap();
            let mut session = connect(&mut p);
            finish_native_turn(&mut p, &mut session);
            assert!(session.close(&mut p.store).unwrap().confirmed());
            assert_eq!(launch_env(&p)[0]["MCP_CONNECTION_NONBLOCKING"], "0");
        }
    }
}

fn runtime_session(name: &str) -> String {
    format!(
        "{name}-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    )
}

#[test]
fn a_runtime_directory_another_process_created_again_is_taken_over() {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    let session = runtime_session("recreated");
    let first = claude::runtime_directory::RuntimeDirectory::claim(&session).unwrap();
    let path = first.path().to_owned();
    drop(first);
    assert!(!path.exists());
    // A detached process the run left creates it again, without an owner,
    // and may still be using what it put there.
    fs::DirBuilder::new().mode(0o755).create(&path).unwrap();
    fs::create_dir(path.join("cc-socks")).unwrap();
    let resumed = claude::runtime_directory::RuntimeDirectory::claim(&session).unwrap();
    assert_eq!(resumed.path(), path);
    assert!(path.join("cc-socks").is_dir());
    let mode = fs::metadata(&path).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o700);
    drop(resumed);
    assert!(!path.exists());
    // One that others can write to is not used.
    fs::DirBuilder::new().mode(0o777).create(&path).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o777)).unwrap();
    let open = claude::runtime_directory::RuntimeDirectory::claim(&session).unwrap();
    assert_ne!(open.path(), path);
    fs::remove_dir(&path).unwrap();
}

#[test]
fn an_older_runtime_directory_handle_leaves_a_newer_claim_in_place() {
    let session = runtime_session("older");
    let older = claude::runtime_directory::RuntimeDirectory::claim(&session).unwrap();
    let newer = claude::runtime_directory::RuntimeDirectory::claim(&session).unwrap();
    assert_eq!(older.path(), newer.path());
    let path = newer.path().to_owned();
    drop(older);
    assert!(path.is_dir());
    drop(newer);
    assert!(!path.exists());
}

#[test]
fn a_runtime_directory_name_held_by_another_session_or_a_link_is_not_used() {
    let session = runtime_session("held");
    let first = claude::runtime_directory::RuntimeDirectory::claim(&session).unwrap();
    let path = first.path().to_owned();
    // Another session whose name shares the prefix.
    fs::write(path.join(".bremen-session"), "another session").unwrap();
    let other = claude::runtime_directory::RuntimeDirectory::claim(&session).unwrap();
    assert_ne!(other.path(), path);
    assert!(path.join(".bremen-session").exists());
    drop(first);
    drop(other);
    let target = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(target.path(), &path).unwrap();
    let linked = claude::runtime_directory::RuntimeDirectory::claim(&session).unwrap();
    assert_ne!(linked.path(), path);
    assert!(fs::symlink_metadata(&path)
        .unwrap()
        .file_type()
        .is_symlink());
    fs::remove_file(&path).unwrap();
}

#[test]
fn a_resumed_role_accepts_the_report_of_a_task_its_previous_process_left_running() {
    let mut p = role_attempt(true);
    p.mode("resume-leftover-task");
    let mut session = connect(&mut p);
    assert!(!session.state.protocol_failed);
    assert!(!session.state.external_writers_possible);
    finish_native_turn(&mut p, &mut session);
    assert!(session.close(&mut p.store).unwrap().confirmed());
}

#[test]
fn leftover_task_reports_are_rejected_outside_their_resumed_form() {
    for (resumed, mode) in [
        (false, "resume-leftover-task"),
        (true, "resume-leftover-task-running"),
        (true, "resume-leftover-task-model-turn"),
    ] {
        let mut p = role_attempt(resumed);
        p.mode(mode);
        assert!(
            ClaudeAttempt::connect_native(&mut p.store, p.attempt.id, &p.discovery).is_err(),
            "{mode}, resumed={resumed}"
        );
        assert!(!p.root.path().join("submitted").exists());
    }
}

/// Runs one turn of a resumed role whose CLI reports a task the previous
/// process left running, and checks what the user sees: the turn's answer
/// once, the turn completed, and its usage counted.
fn resumed_turn_survives_a_late_leftover_report(mode: &str) {
    let mut p = role_attempt(true);
    p.mode(mode);
    let mut s = connect(&mut p);
    s.start_turn(&mut p.store, "answer").unwrap();
    let mut answers = Vec::new();
    let mut ends = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut quiet_after = None;
    while quiet_after.is_none_or(|t| Instant::now() < t) {
        assert!(Instant::now() < deadline, "{mode}: the turn must end");
        match s.next_event(&mut p.store, Duration::from_millis(20)) {
            Ok(Some(ClaudeEvent::FinalAnswer { text })) => answers.push(text),
            Ok(Some(ClaudeEvent::Turn { status, .. })) if status != TurnStatus::Running => {
                ends.push(status);
                // Read on so a report written after the result is handled too.
                quiet_after = Some(Instant::now() + Duration::from_millis(300));
            }
            Ok(_) => {}
            Err(error) => panic!("{mode}: {error:#}"),
        }
    }
    assert_eq!(answers, ["Answered"], "{mode}");
    assert_eq!(ends, [TurnStatus::Completed], "{mode}");
    assert!(!s.state.protocol_failed, "{mode}");
    assert_eq!(s.state.usage_turn_id, s.state.turn_id, "{mode}");
    settle(&mut s, &mut p.store);
    assert!(s.close(&mut p.store).unwrap().confirmed(), "{mode}");
}

#[test]
fn a_late_report_of_the_previous_process_task_is_ignored() {
    resumed_turn_survives_a_late_leftover_report("resume-leftover-late");
}

#[test]
fn the_current_turns_result_is_kept_even_when_it_looks_like_the_report() {
    resumed_turn_survives_a_late_leftover_report("resume-leftover-late-own-turn");
}

#[test]
fn a_late_report_written_together_with_the_current_result_is_ignored_in_either_order() {
    for mode in [
        "resume-leftover-late-together",
        "resume-leftover-late-together-after",
    ] {
        resumed_turn_survives_a_late_leftover_report(mode);
    }
}

#[test]
fn task_roles_init_tool_mismatch_fails_the_protocol_including_on_resume() {
    for resumed in [false, true] {
        for name in crate::claude::native::ROLE_DISALLOWED_TOOLS {
            let mut p = role_attempt(resumed);
            let result_before = fs::read(p.task.workspace.join("result.txt")).ok();
            p.mode(&format!("exposed-lead-tool-{name}"));
            let mut session = connect(&mut p);
            assert_eq!(session.state.resumed, resumed);
            session
                .start_turn(&mut p.store, "Inspect the task")
                .unwrap();
            let deadline = Instant::now() + Duration::from_secs(5);
            let error = loop {
                assert!(Instant::now() < deadline, "The init must fail");
                match session.next_event(&mut p.store, Duration::from_millis(10)) {
                    Err(error) => break error,
                    Ok(event) => assert!(event.is_none(), "An invalid init must not yield work"),
                }
            };
            assert!(error
                .to_string()
                .contains(&format!("excluded Task role tool {name}")));
            let saved = ClaudeAttempt::saved(&p.store, p.attempt.id)
                .unwrap()
                .unwrap();
            assert!(saved.protocol_failed);
            assert!(session.start_turn(&mut p.store, "Do not continue").is_err());
            session.abort(&mut p.store, Outcome::Failed).unwrap();
            assert_eq!(
                p.store.attempt(p.attempt.id).unwrap().outcome,
                Some(Outcome::Failed)
            );
            assert_eq!(
                fs::read(p.task.workspace.join("result.txt")).ok(),
                result_before
            );
        }
    }
}

#[test]
fn task_role_inventory_keeps_subagents_and_rejects_malformed_lists() {
    use crate::claude::native::{verify_tools, ROLE_DISALLOWED_TOOLS};

    assert!(verify_tools(
        &json!([
            "Agent",
            "Task",
            "Read",
            "Write",
            "Bash",
            "Skill",
            "ToolSearch",
            "mcp__plugin__Artifact",
            "FutureBuiltin"
        ]),
        ROLE_DISALLOWED_TOOLS
    )
    .is_ok());
    for malformed in [Value::Null, json!({"Read": true}), json!(["Read", null])] {
        assert!(verify_tools(&malformed, ROLE_DISALLOWED_TOOLS).is_err());
    }
}

fn task_lead_attempt(resumed: bool) -> Project {
    prepare_resume(task_lead(false), resumed)
}

#[test]
fn task_lead_rejects_unapplied_tool_rules_before_input_including_on_resume() {
    for resumed in [false, true] {
        for mode in [
            "missing-lead-tool-rule",
            "inactive-lead-tool-rule",
            "allowed-lead-tool-rule",
            "wrong-lead-tool-rule-source",
        ] {
            let mut p = task_lead_attempt(resumed);
            p.mode(mode);
            let error = ClaudeAttempt::connect_native(&mut p.store, p.attempt.id, &p.discovery)
                .err()
                .expect("The CLI must apply every exclusion before accepting input");
            assert!(
                error
                    .to_string()
                    .contains("does not apply the Task Lead tool exclusion"),
                "{mode}, resumed={resumed}: {error:#}"
            );
            assert!(!p.root.path().join("submitted").exists());
            let saved = ClaudeAttempt::saved(&p.store, p.attempt.id)
                .unwrap()
                .unwrap();
            assert_eq!(saved.resumed, resumed);
            assert!(!saved.isolation_verified);
            assert_eq!(saved.turns_started, 0);
        }
    }
}

#[test]
fn task_lead_init_tool_mismatch_fails_the_protocol_including_on_resume() {
    for resumed in [false, true] {
        for name in ["Workflow", "Task"] {
            let mut p = task_lead_attempt(resumed);
            p.mode(&format!("exposed-lead-tool-{name}"));
            let mut session = connect(&mut p);
            assert_eq!(session.state.resumed, resumed);
            session
                .start_turn(&mut p.store, "Inspect the task")
                .unwrap();
            let deadline = Instant::now() + Duration::from_secs(5);
            let error = loop {
                assert!(Instant::now() < deadline, "The init must fail");
                match session.next_event(&mut p.store, Duration::from_millis(10)) {
                    Err(error) => break error,
                    Ok(event) => assert!(event.is_none(), "An invalid init must not yield work"),
                }
            };
            assert!(error
                .to_string()
                .contains(&format!("excluded Task Lead tool {name}")));
            let saved = ClaudeAttempt::saved(&p.store, p.attempt.id)
                .unwrap()
                .unwrap();
            assert!(saved.protocol_failed);
            assert!(session.start_turn(&mut p.store, "Do not continue").is_err());
            session.abort(&mut p.store, Outcome::Failed).unwrap();
            assert_eq!(
                p.store.attempt(p.attempt.id).unwrap().outcome,
                Some(Outcome::Failed)
            );
            assert!(!p.task.workspace.join("result.txt").exists());
        }
    }
}

#[test]
fn task_lead_tool_inventory_rejects_each_excluded_name_and_malformed_lists() {
    use crate::claude::native::{verify_tools, LEAD_DISALLOWED_TOOLS};

    let verify_lead_tools = |value: &Value| verify_tools(value, LEAD_DISALLOWED_TOOLS);

    for name in crate::claude::native::LEAD_DISALLOWED_TOOLS
        .iter()
        .copied()
        .chain(["Task"])
    {
        assert!(
            verify_lead_tools(&json!(["Read", name, "mcp__app_team__team_finish"])).is_err(),
            "{name}"
        );
    }
    for malformed in [
        Value::Null,
        json!({"Read": true}),
        json!(["Read", null]),
        json!([{"name":"Agent"}]),
    ] {
        assert!(verify_lead_tools(&malformed).is_err());
    }
    assert!(verify_lead_tools(&json!([
        "Read",
        "Grep",
        "Glob",
        "Skill",
        "ToolSearch",
        "AskUserQuestion",
        "WebFetch",
        "WebSearch",
        "mcp__app_team__team_role_1",
        "mcp__plugin__Agent",
        "mcp__plugin__Bash",
        "FutureBuiltin"
    ]))
    .is_ok());
}

fn approval(s: &mut ClaudeAttempt, store: &mut Store) -> ClaudeApproval {
    let end = Instant::now() + Duration::from_secs(5);
    loop {
        assert!(Instant::now() < end);
        if let Some(ClaudeEvent::Approval(request)) =
            s.next_event(store, Duration::from_millis(10)).unwrap()
        {
            return request;
        }
    }
}
fn settle(s: &mut ClaudeAttempt, store: &mut Store) -> Vec<AgentToolRun> {
    let tools = s.settle_native(store).unwrap();
    s.confirm_native_stop(
        store,
        &AgentStop {
            scope: crate::StopScope::AllWriters,
            attempt_id: s.state.attempt_id,
            turn_id: s.state.turn_id.clone().unwrap(),
            external_writers_stopped: true,
            detail: "fixture commands have fixed contents and create no detached or remote writers"
                .into(),
        },
    )
    .unwrap();
    tools
}

#[test]
fn native_file_and_command_results_survive_reopen_without_invented_exit_code() {
    let mut p = Project::new();
    let mut s = connect(&mut p);
    s.start_turn(&mut p.store, "write").unwrap();
    let first = approval(&mut s, &mut p.store);
    assert!(!p.task.workspace.join("result.txt").exists());
    s.answer_approval(&mut p.store, &first, ApprovalDecision::Approve)
        .unwrap();
    assert!(s
        .answer_approval(&mut p.store, &first, ApprovalDecision::Approve)
        .is_err());
    super::completed(&mut s, &mut p.store);
    let tools = settle(&mut s, &mut p.store);
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].status, AgentToolStatus::Completed);
    assert_eq!(
        fs::read_to_string(p.task.workspace.join("result.txt")).unwrap(),
        "1"
    );
    let seq = p.store.attempt(p.attempt.id).unwrap().last_seq + 1;
    p.store
        .save_checkpoint(p.attempt.id, seq, Progress::default())
        .unwrap();
    p.mode("native-command");
    fs::write(
        p.root.path().join("native-command"),
        "printf observed; exit 7",
    )
    .unwrap();
    s.start_turn(&mut p.store, "run the fixed command").unwrap();
    let second = approval(&mut s, &mut p.store);
    assert!(s
        .answer_approval(&mut p.store, &first, ApprovalDecision::Approve)
        .is_err());
    s.answer_approval(&mut p.store, &second, ApprovalDecision::Approve)
        .unwrap();
    super::completed(&mut s, &mut p.store);
    let runs = settle(&mut s, &mut p.store);
    assert_eq!(runs[0].status, AgentToolStatus::Failed);
    assert!(
        matches!(&runs[0].tool, AgentTool::Command { exit_code:None, output:Some(output), .. } if output == "observed")
    );
    assert!(s.close(&mut p.store).unwrap().confirmed());
    let reopened = Store::open(&p.store.path).unwrap();
    assert_eq!(reopened.agent_tools(p.task.id, 0, 10).unwrap().len(), 2);
    assert!(
        ClaudeAttempt::saved(&reopened, p.attempt.id)
            .unwrap()
            .unwrap()
            .session_persisted
    );
}

#[test]
fn native_decline_cancel_and_quota_recheck_never_grant_execution() {
    for mode in ["decline", "cancel", "quota"] {
        let mut p = Project::new();
        let mut s = connect(&mut p);
        s.start_turn(&mut p.store, "write").unwrap();
        let request = approval(&mut s, &mut p.store);
        if mode == "cancel" {
            p.store
                .request_stop(p.attempt.id, Outcome::Cancelled)
                .unwrap();
        }
        if mode == "quota" {
            for q in &mut s.state.quota.observations {
                q.used_percent = 100.;
            }
            s.answer_approval(&mut p.store, &request, ApprovalDecision::Approve)
                .unwrap();
            assert_eq!(
                p.store.attempt(p.attempt.id).unwrap().stop_requested,
                Some(Outcome::Fallback)
            );
            assert!(p
                .store
                .quota_stop_error(p.attempt.id)
                .unwrap()
                .is_some_and(|error| error.is::<crate::policy::QuotaLimitReached>()));
            s.abort(&mut p.store, Outcome::Fallback).unwrap();
        } else {
            s.answer_approval(
                &mut p.store,
                &request,
                if mode == "decline" {
                    ApprovalDecision::Decline
                } else {
                    ApprovalDecision::Approve
                },
            )
            .unwrap();
            if mode == "decline" {
                super::completed(&mut s, &mut p.store);
                settle(&mut s, &mut p.store);
                assert!(s.close(&mut p.store).unwrap().confirmed());
            } else {
                s.abort(&mut p.store, Outcome::Cancelled).unwrap();
            }
        }
        assert!(!p.task.workspace.join("result.txt").exists());
    }
}

// The record of an answer names the option the user chose only when the app
// sent that decision; a read-only role declines a write whatever was chosen.
#[test]
fn native_answers_record_the_chosen_option_only_when_it_was_sent() {
    use ApprovalDecision::{Approve, Decline};
    for (writes, label, decision, sent, choice) in [
        (true, "Allow once", Approve, Approve, Some("Allowed once")),
        (true, "Decline", Decline, Decline, Some("Declined")),
        (false, "Allow once", Approve, Decline, None),
    ] {
        let mut p = Project::with_access("low", writes);
        let mut s = connect(&mut p);
        s.start_turn(&mut p.store, "write").unwrap();
        let request = approval(&mut s, &mut p.store);
        let option = crate::claude::approval_choices(&request.params)
            .into_iter()
            .find(|option| option.label == label)
            .unwrap();
        s.answer_approval_content(&mut p.store, &request, decision, Some(&option.response))
            .unwrap();
        let end = Instant::now() + Duration::from_secs(5);
        loop {
            assert!(Instant::now() < end);
            if let Some(ClaudeEvent::ApprovalResolved {
                decision,
                choice: chosen,
                ..
            }) = s
                .next_event(&mut p.store, Duration::from_millis(10))
                .unwrap()
            {
                assert_eq!(
                    (decision, chosen),
                    (Some(sent), choice),
                    "{label}, writes {writes}"
                );
                break;
            }
        }
        s.abort(&mut p.store, Outcome::Cancelled).unwrap();
    }
}

#[test]
fn native_connections_do_not_require_app_per_tool_ask_rules() {
    for mode in ["missing-native-rule", "inactive-native-rule"] {
        let mut p = Project::new();
        p.mode(mode);
        let mut session =
            ClaudeAttempt::connect_native(&mut p.store, p.attempt.id, &p.discovery).unwrap();
        assert!(!p.root.path().join("submitted").exists());
        session.abort(&mut p.store, Outcome::Cancelled).unwrap();
    }
}

#[test]
fn native_commands_cannot_release_the_workspace_without_a_matching_writer_receipt() {
    let mut p = Project::new();
    p.mode("native-command");
    fs::write(p.root.path().join("native-command"), "printf fixed").unwrap();
    let mut s = connect(&mut p);
    s.start_turn(&mut p.store, "command").unwrap();
    let r = approval(&mut s, &mut p.store);
    s.answer_approval(&mut p.store, &r, ApprovalDecision::Approve)
        .unwrap();
    super::completed(&mut s, &mut p.store);
    s.settle_native(&mut p.store).unwrap();
    assert!(s
        .confirm_native_stop(
            &mut p.store,
            &AgentStop {
                scope: crate::StopScope::AllWriters,
                attempt_id: p.attempt.id,
                turn_id: "stale".into(),
                external_writers_stopped: true,
                detail: "not this turn".into()
            }
        )
        .is_err());
    assert!(!s.close(&mut p.store).unwrap().confirmed());
    assert_eq!(p.store.task(p.task.id).unwrap().state, TaskState::Blocked);
}

#[test]
fn native_read_only_assignment_denies_edits_and_launches_a_task_denying_sandbox() {
    let mut p = Project::with_access("low", false);
    let mut s = connect(&mut p);
    let settings: Value =
        serde_json::from_slice(&fs::read(p.root.path().join("launch-settings")).unwrap()).unwrap();
    // Only the task is unwritten; the run's temporary directory stays usable.
    assert_eq!(
        settings["sandbox"],
        json!({"enabled":true,"failIfUnavailable":true,"autoAllowBashIfSandboxed":true,"allowUnsandboxedCommands":false,
               "network":{"allowedDomains":["*"],"allowLocalBinding":true},"enableWeakerNetworkIsolation":true,
               "filesystem":{"denyWrite":[p.task.workspace]}})
    );
    let deny = settings["permissions"]["deny"].as_array().unwrap();
    for tool in ["Edit", "Write", "NotebookEdit"] {
        assert!(deny.contains(&json!(tool)), "{tool}");
    }
    assert_eq!(
        settings["permissions"]["allow"],
        json!(["Glob", "Grep", "Read", "WebFetch", "WebSearch"])
    );
    s.start_turn(&mut p.store, "read only").unwrap();
    let r = approval(&mut s, &mut p.store);
    s.answer_approval(&mut p.store, &r, ApprovalDecision::Approve)
        .unwrap();
    super::completed(&mut s, &mut p.store);
    assert!(settle(&mut s, &mut p.store)
        .iter()
        .all(|r| r.status == AgentToolStatus::Declined));
    assert!(s.close(&mut p.store).unwrap().confirmed());
    assert!(!p.task.workspace.join("result.txt").exists());
}

#[test]
fn work_assignment_asks_before_leaving_the_sandbox_or_editing_user_settings() {
    let mut p = Project::with_access("low", true);
    let profile = p.root.path().to_path_buf();
    let _s = connect(&mut p);
    let settings: Value =
        serde_json::from_slice(&fs::read(profile.join("launch-settings")).unwrap()).unwrap();
    assert_eq!(
        settings["sandbox"],
        json!({"enabled":true,"failIfUnavailable":true,"autoAllowBashIfSandboxed":true,"allowUnsandboxedCommands":false,
               "network":{"allowedDomains":["*"],"allowLocalBinding":true},"enableWeakerNetworkIsolation":true})
    );
    let ask = settings["permissions"]["ask"].as_array().unwrap();
    assert!(ask.contains(&json!("Bash(dangerouslyDisableSandbox:true)")));
    assert!(settings["permissions"].get("deny").is_none());
    let profile = profile.canonicalize().unwrap();
    for name in [
        "settings.json",
        "settings.local.json",
        "hooks/**",
        "skills/**",
        "dev-mods/**",
    ] {
        let rule = format!("Edit(/{}/{name})", profile.display());
        assert!(ask.contains(&json!(rule)), "{rule}");
    }
    // Edits inside the task pass; any other edit is a host approval request.
    let allow = settings["permissions"]["allow"].as_array().unwrap();
    let task = format!("Edit(/{}/**)", p.task.workspace.display());
    assert!(allow.contains(&json!(task)), "{allow:?}");
}

#[test]
fn a_boundary_the_cli_does_not_apply_stops_the_run_before_any_turn() {
    for (mode, reason) in [
        ("managed-sandbox-off", "sandbox is not enabled"),
        ("managed-rules-only", "ignore the app's permission rules"),
        (
            "inactive-sandbox-rule",
            "does not apply the permission rule",
        ),
    ] {
        for writes in [true, false] {
            let mut p = Project::with_access("low", writes);
            p.mode(mode);
            let error = ClaudeAttempt::connect_native(&mut p.store, p.attempt.id, &p.discovery)
                .err()
                .expect("the run must not start");
            assert!(format!("{error:#}").contains(reason), "{mode}: {error:#}");
            assert!(!p.root.path().join("submitted").exists());
        }
    }
}

#[test]
fn native_selected_profile_keeps_model_defined_effort() {
    let mut p = Project::with_speed(
        Effort::ModelDefined,
        false,
        Speed::Standard,
        "model-defined",
    );
    let profile = p.root.path().join("selected-profile");
    fs::create_dir(&profile).unwrap();
    fs::write(profile.join("fixture-mode"), "native-command").unwrap();
    fs::write(profile.join("fixture-account"), "test@example.invalid").unwrap();
    fs::write(
        p.root.path().join("native-command"),
        "printf '%s' \"$CLAUDE_CONFIG_DIR\"",
    )
    .unwrap();
    p.discovery = ClaudeDiscovery::read_with_profile(
        &mut p.store,
        &p.root.path().join("claude"),
        &p.task.workspace,
        Some(&profile),
        &mut |_| {},
    )
    .unwrap();
    let mut s = connect(&mut p);
    assert!(s.effort.is_none());
    s.start_turn(&mut p.store, "inspect selected profile")
        .unwrap();
    let r = approval(&mut s, &mut p.store);
    s.answer_approval(&mut p.store, &r, ApprovalDecision::Approve)
        .unwrap();
    super::completed(&mut s, &mut p.store);
    let runs = settle(&mut s, &mut p.store);
    let AgentTool::Command {
        output: Some(output),
        ..
    } = &runs[0].tool
    else {
        panic!("missing command output");
    };
    assert!(output.contains(profile.to_str().unwrap()));
    assert!(s.close(&mut p.store).unwrap().confirmed());
}

#[test]
fn native_abort_stops_owned_delayed_writers_but_retains_unknown_external_ownership() {
    let mut p = Project::new();
    p.mode("native-command");
    fs::write(
        p.root.path().join("native-command"),
        "touch started; sleep 2; touch after-cancel; sleep 30",
    )
    .unwrap();
    let mut s = connect(&mut p);
    s.start_turn(&mut p.store, "foreground command").unwrap();
    let r = approval(&mut s, &mut p.store);
    s.answer_approval(&mut p.store, &r, ApprovalDecision::Approve)
        .unwrap();
    let end = Instant::now() + Duration::from_secs(5);
    while !p.task.workspace.join("started").exists() {
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(10));
    }
    let stop = s.abort(&mut p.store, Outcome::Cancelled).unwrap();
    assert!(stop.owned_processes_stopped && !stop.external_writers_stopped);
    std::thread::sleep(Duration::from_millis(2200));
    assert!(!p.task.workspace.join("after-cancel").exists());
    assert_eq!(p.store.task(p.task.id).unwrap().state, TaskState::Blocked);
}

#[test]
fn native_unapproved_results_and_unfinished_tools_cannot_certify_cleanup() {
    for kind in [
        "unapproved",
        "missing",
        "background",
        "wrong-id",
        "late",
        "progress",
    ] {
        let mut p = Project::new();
        let mut s = connect(&mut p);
        s.start_turn(&mut p.store, "write").unwrap();
        let r = approval(&mut s, &mut p.store);
        if kind == "progress" {
            let progress = |id: &str, parent: &str| {
                json!({"session_id":s.state.session_id,"tool_use_id":id,"parent_tool_use_id":parent,
                    "tool_name":"Write","elapsed_time_seconds":30})
            };
            // A heartbeat of the running tool is only elapsed time.
            s.native_progress(&progress("tool-1-heartbeat-0", "tool-1"))
                .unwrap();
            for (id, parent) in [
                ("untracked-heartbeat-0", "untracked"),
                ("tool-1-heartbeat-0", "other"),
                ("tool-1-heartbeat-", "tool-1"),
                ("tool-1-heartbeat-x", "tool-1"),
            ] {
                assert!(s.native_progress(&progress(id, parent)).is_err(), "{id}");
            }
            assert!(s
                .native_progress(
                    &json!({"session_id":s.state.session_id,"tool_use_id":"untracked"})
                )
                .is_err());
            // A long hook beats under its own run id, which is not a tool.
            let hook = |id: &str, event: &str, beat: bool| {
                json!({"session_id":s.state.session_id,"tool_use_id":id,"parent_tool_use_id":"run-1",
                    "tool_name":event,"elapsed_time_seconds":30,"heartbeat":beat})
            };
            s.native_progress(&hook(
                "hook-UserPromptSubmit-run-1-heartbeat-0",
                "UserPromptSubmit",
                true,
            ))
            .unwrap();
            for (id, event, beat) in [
                (
                    "hook-UserPromptSubmit-run-1-heartbeat-0",
                    "UserPromptSubmit",
                    false,
                ),
                ("hook-SessionStart-run-1-heartbeat-0", "SessionStart", true),
                ("hook-Stop-run-1-heartbeat-0", "PreToolUse", true),
                ("hook-Stop-run-2-heartbeat-0", "Stop", true),
                ("hook-Stop-run-1-heartbeat-", "Stop", true),
            ] {
                assert!(s.native_progress(&hook(id, event, beat)).is_err(), "{id}");
            }
            // A plugin's own call denied without asking ran nothing; any other
            // unknown denial is still a protocol error.
            let denied = |id: &str| {
                json!({"type":"system","subtype":"permission_denied","session_id":s.state.session_id,
                    "tool_name":"Write","tool_use_id":id,"decision_reason_type":"rule"})
            };
            let (plugin, unknown) = (denied("toolu_plugin_0123"), denied("toolu_unknown"));
            s.native_denied(&plugin).unwrap();
            assert!(s.native_denied(&unknown).is_err());
        } else if kind == "missing" || kind == "late" {
            s.state.turn_status = Some(TurnStatus::Completed);
            if kind == "late" {
                s.state.settled_turn = s.state.turn_id.clone();
            }
            assert!(s.settle_native(&mut p.store).is_err());
        } else {
            if kind == "background" {
                s.answer_approval(&mut p.store, &r, ApprovalDecision::Approve)
                    .unwrap();
            }
            let result = json!({"session_id":s.state.session_id,"parent_tool_use_id":null,
                "message":{"content":[{"type":"tool_result","tool_use_id":if kind=="wrong-id" {"unknown"} else {"tool-1"},"is_error":false,"content":"claimed done"}]},
                "tool_use_result":if kind=="background" {json!({"backgroundTaskId":"unowned"})} else {json!({})}});
            assert!(s.native_result(&mut p.store, &result).is_err());
        }
        s.abort(&mut p.store, Outcome::Failed).unwrap();
        assert!(s
            .answer_approval(&mut p.store, &r, ApprovalDecision::Approve)
            .is_err());
        assert_eq!(p.store.task(p.task.id).unwrap().state, TaskState::Blocked);
    }
}

fn expire_native_quota(s: &mut ClaudeAttempt) {
    let expired = claude::now().unwrap()
        - s.policy.models[0]
            .limits
            .iter()
            .map(|l| l.max_age_ms)
            .max()
            .unwrap()
        - 1;
    for observation in &mut s.state.quota.observations {
        observation.observed_ms = expired;
    }
    s.state.quota.overage.as_mut().unwrap().observed_ms = expired;
}

#[test]
fn native_stale_capped_approval_refreshes_before_deciding_and_keeps_provider_denials() {
    for mode in [
        "fresh-cap",
        "stale-cap",
        "stale-reset",
        "mixed-windows",
        "expired-reset",
        "provider-blocked",
    ] {
        let mut p = Project::new();
        p.mode("native-command");
        fs::write(
            p.root.path().join("native-command"),
            "printf approved > approved.txt",
        )
        .unwrap();
        let mut session = connect(&mut p);
        session
            .start_turn(&mut p.store, "check quota before approval")
            .unwrap();
        let request = approval(&mut session, &mut p.store);
        let now = claude::now().unwrap();
        for observation in &mut session.state.quota.observations {
            let primary = observation.bucket.window == "300m";
            if primary {
                observation.used_percent = 90.;
            }
            observation.observed_ms = if mode == "fresh-cap"
                || mode == "expired-reset"
                || (mode == "mixed-windows" && primary)
            {
                now
            } else {
                now - 61_000
            };
            if mode == "expired-reset" && primary {
                observation.resets_ms = now - 1;
            }
        }
        if mode == "provider-blocked" {
            session.state.quota.blocked = true;
            session.state.quota.exhaustion_only = false;
        }
        let reads = || {
            fs::read_to_string(p.root.path().join("usage-reads"))
                .unwrap()
                .parse::<u32>()
                .unwrap()
        };
        let before = reads();
        p.mode(if matches!(mode, "stale-reset" | "expired-reset") {
            ""
        } else {
            "high"
        });
        let result = session.answer_approval(&mut p.store, &request, ApprovalDecision::Approve);
        if mode == "provider-blocked" {
            assert!(
                result.is_err(),
                "Explicit provider blocks must deny without refreshing"
            );
        } else {
            result.unwrap();
            super::completed(&mut session, &mut p.store);
            let limit = p.store.quota_stop_error(p.attempt.id).unwrap();
            if matches!(mode, "stale-reset" | "expired-reset") {
                assert!(limit.is_none());
            } else {
                let limit = limit
                    .expect("The approval denial must reach the existing quota-question path")
                    .downcast::<crate::policy::QuotaLimitReached>()
                    .expect("An exhausted window must retain its structured limit");
                assert_eq!(limit.window, "300m");
                assert!(limit.can_continue);
                assert!(limit.resets_ms > now);
            }
        }
        assert_eq!(
            reads() - before,
            u32::from(!matches!(mode, "fresh-cap" | "provider-blocked")),
            "{mode}"
        );
        assert_eq!(
            p.task.workspace.join("approved.txt").exists(),
            matches!(mode, "stale-reset" | "expired-reset"),
            "{mode}"
        );
        session.abort(&mut p.store, Outcome::Cancelled).unwrap();
    }
}

#[test]
fn native_delayed_approval_refreshes_metadata_only_when_due() {
    for mode in ["", "native-refresh-rate", "continued-window"] {
        let mut p = Project::new();
        let mut s = connect(&mut p);
        s.start_turn(&mut p.store, "write").unwrap();
        let request = approval(&mut s, &mut p.store);
        let reads = || {
            fs::read_to_string(p.root.path().join("usage-reads"))
                .unwrap()
                .parse::<u32>()
                .unwrap()
        };
        let before = reads();
        assert!(!s.refresh_native_quota(&mut p.store).unwrap());
        assert_eq!(reads(), before);
        expire_native_quota(&mut s);
        if mode == "continued-window" {
            let observation = s
                .state
                .quota
                .observations
                .iter_mut()
                .find(|o| o.bucket.window == "300m")
                .unwrap();
            observation.used_percent = 90.0;
            p.store.db.execute(
                "INSERT INTO task_quota_grants(task_id,model,window,resets_ms) VALUES(?1,?2,'300m',?3)",
                rusqlite::params![p.task.id, serde_json::to_string(&p.attempt.assignment.model).unwrap(), observation.resets_ms],
            ).unwrap();
            p.mode("high");
        } else {
            p.mode(mode);
        }
        s.answer_approval(&mut p.store, &request, ApprovalDecision::Approve)
            .unwrap();
        assert_eq!(reads(), before + 1);
        super::completed(&mut s, &mut p.store);
        assert_eq!(
            settle(&mut s, &mut p.store)[0].status,
            AgentToolStatus::Completed
        );
        assert!(s.close(&mut p.store).unwrap().confirmed());
        assert_eq!(
            fs::read_to_string(p.task.workspace.join("result.txt")).unwrap(),
            "1"
        );
    }
}

#[test]
fn native_refresh_reply_cannot_overtake_a_queued_permission_cancellation() {
    let mut p = Project::new();
    let mut s = connect(&mut p);
    s.start_turn(&mut p.store, "write").unwrap();
    let request = approval(&mut s, &mut p.store);
    expire_native_quota(&mut s);
    p.mode("native-refresh-tail-cancel");
    let error = s
        .answer_approval(&mut p.store, &request, ApprovalDecision::Approve)
        .unwrap_err();
    assert!(error.is::<crate::providers::ApprovalPendingInput>());
    assert!(!p.root.path().join("native-reply").exists());
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        assert!(Instant::now() < deadline);
        if let Some(ClaudeEvent::ApprovalResolved {
            request: retired,
            decision: None,
            choice: None,
            answers: None,
        }) = s
            .next_event(&mut p.store, Duration::from_millis(10))
            .unwrap()
        {
            assert_eq!(retired, request);
            break;
        }
    }
    assert!(s
        .answer_approval(&mut p.store, &request, ApprovalDecision::Approve)
        .is_err());
    assert!(!p.task.workspace.join("result.txt").exists());
    s.abort(&mut p.store, Outcome::Cancelled).unwrap();
}

#[test]
fn native_quota_refresh_never_revives_cancelled_or_newly_denied_approval() {
    for mode in ["native-refresh-cancel", "high", "paid"] {
        let mut p = Project::new();
        let mut s = connect(&mut p);
        s.start_turn(&mut p.store, "write").unwrap();
        let request = approval(&mut s, &mut p.store);
        expire_native_quota(&mut s);
        p.store
            .merge_provider_snapshot("anthropic", &s.state.account, |_| Ok(s.state.quota.clone()))
            .unwrap();
        p.mode(mode);
        let result = s.answer_approval(&mut p.store, &request, ApprovalDecision::Approve);
        if mode == "native-refresh-cancel" {
            assert!(result.is_err());
            assert!(!p.root.path().join("native-reply").exists());
        } else {
            result.unwrap();
            super::completed(&mut s, &mut p.store);
            let deadline = Instant::now() + Duration::from_secs(5);
            while !p.root.path().join("native-reply").exists() {
                assert!(Instant::now() < deadline, "denial receipt did not arrive");
                std::thread::sleep(Duration::from_millis(5));
            }
            let response: Value =
                serde_json::from_slice(&fs::read(p.root.path().join("native-reply")).unwrap())
                    .unwrap();
            assert_eq!(response["response"]["response"]["behavior"], "deny");
        }
        assert!(!p.task.workspace.join("result.txt").exists());
        s.abort(&mut p.store, Outcome::Cancelled).unwrap();
    }
}

pub(super) fn live_native_fixture() -> (crate::TestDirectory, PathBuf, Store, ClaudeAttempt) {
    live_native_fixture_with_sample("before\n")
}

pub(super) fn live_native_fixture_with_sample(
    sample: &str,
) -> (crate::TestDirectory, PathBuf, Store, ClaudeAttempt) {
    let root = crate::TestDirectory::live().unwrap();
    let workspace = root.path().join("workspace");
    fs::create_dir(&workspace).unwrap();
    let workspace = workspace.canonicalize().unwrap();
    fs::write(workspace.join("sample.txt"), sample).unwrap();
    let mut store = Store::open(&root.path().join("tasks.sqlite")).unwrap();
    let executable = PathBuf::from(std::env::var_os("APP_CLAUDE_BIN").unwrap());
    let d = ClaudeDiscovery::read(&mut store, &executable, &workspace).unwrap();
    for observation in &d.quota.observations {
        eprintln!(
            "native fixture quota {}: {}%",
            observation.bucket.window, observation.used_percent
        );
    }
    let model = ModelId {
        provider: "anthropic".into(),
        account: d.account.clone(),
        product: "claude-code".into(),
        model: std::env::var("APP_CLAUDE_MODEL").unwrap(),
    };
    let policy = Policy {
        revision: "live-native-fixture".into(),
        models: vec![ModelPolicy {
            model: model.clone(),
            allow_workspace_write: true,
            limits: ["300m", "10080m"]
                .into_iter()
                .map(|window| QuotaLimit {
                    continue_until_reset: None,
                    window: window.into(),
                    max_percent: 100.,
                    max_age_ms: 120_000,
                })
                .collect(),
        }],
    };
    let task = store
        .create_task("bounded native tool integration fixture", &workspace)
        .unwrap();
    let assignment = Assignment {
        purpose: None,
        model,
        selection: Some(ExecutionSelection {
            preferences: ExecutionPreferences::default(),
            effort: Effort::Level("low".into()),
            reason: "explicit native fixture".into(),
        }),
        role: "implementation".into(),
        crew: None,
        billing: Billing::Subscription,
        writes_workspace: true,
    };
    let attempt = store
        .start_attempt(
            task.id,
            assignment,
            &policy,
            &d.quota.observations,
            "explicit live fixture",
        )
        .unwrap();
    let s = ClaudeAttempt::connect_native(&mut store, attempt.id, &d).unwrap();
    (root, workspace, store, s)
}

#[test]
#[ignore = "requires APP_CLAUDE_BIN and APP_CLAUDE_MODEL; consumes a real subscription"]
fn live_native_subscription_tools() {
    let (_root, workspace, mut store, mut s) = live_native_fixture();
    s.start_turn(&mut store,"In this temporary fixture only: use Read to read sample.txt, then Edit to replace before with after. Then use Bash with exactly `printf native-ok` to check command execution. Do not perform any other operation or run any other command. Finish briefly.").unwrap();
    let end = Instant::now() + Duration::from_secs(120);
    let mut approvals = 0;
    while s.state.turn_status == Some(TurnStatus::Running) {
        assert!(Instant::now() < end, "live fixture deadline");
        if let Some(ClaudeEvent::Approval(r)) =
            s.next_event(&mut store, Duration::from_millis(50)).unwrap()
        {
            let name = r.params["tool_name"].as_str().unwrap();
            let input = &r.params["input"];
            let allowed = match name {
                "Read" | "Edit" => {
                    Path::new(input["file_path"].as_str().unwrap()) == workspace.join("sample.txt")
                        && (name == "Read"
                            || (input["old_string"] == "before" && input["new_string"] == "after"))
                }
                "Bash" => input["command"] == "printf native-ok",
                _ => false,
            };
            eprintln!("native permission {name}: {allowed}");
            assert!(allowed, "unexpected fixture tool request: {r:?}");
            if approvals == 0 {
                // Exercise a fresh metadata query while the actual CLI waits
                // for permission, without spending a minute waiting in a test.
                expire_native_quota(&mut s);
            }
            s.answer_approval(&mut store, &r, ApprovalDecision::Approve)
                .unwrap();
            approvals += 1;
        }
    }
    let tools = settle(&mut s, &mut store);
    assert_eq!(approvals, 3);
    assert_eq!(tools.len(), 2);
    assert!(tools.iter().all(|t| t.status == AgentToolStatus::Completed));
    assert!(tools.iter().any(|t|matches!(&t.tool,AgentTool::Command{output:Some(output),exit_code:None,..} if output.contains("native-ok"))));
    assert_eq!(
        fs::read_to_string(workspace.join("sample.txt")).unwrap(),
        "after\n"
    );
    assert!(s.close(&mut store).unwrap().confirmed());
    eprintln!("native Claude Read/Edit/Bash permission and result boundaries passed; exact fixture has no detached or remote writers");
}

#[test]
#[ignore = "requires APP_CLAUDE_BIN and APP_CLAUDE_MODEL; consumes a real subscription"]
fn live_native_subscription_cancel_stops_delayed_write() {
    let (_root, workspace, mut store, mut s) = live_native_fixture();
    let command = "printf started > started; sleep 5; printf late > after-cancel";
    s.start_turn(&mut store, &format!("In this temporary fixture only, use Bash once with exactly `{command}`. Keep it in the foreground. Do not use any other tool or command. Finish briefly.")).unwrap();
    let deadline = Instant::now() + Duration::from_secs(120);
    let mut approved = false;
    while !workspace.join("started").exists() {
        assert!(
            Instant::now() < deadline,
            "live cancellation fixture deadline"
        );
        assert_eq!(s.state.turn_status, Some(TurnStatus::Running));
        if let Some(ClaudeEvent::Approval(r)) =
            s.next_event(&mut store, Duration::from_millis(10)).unwrap()
        {
            assert!(!approved);
            assert_eq!(r.params["tool_name"], "Bash");
            assert_eq!(r.params["input"]["command"], command);
            assert_ne!(r.params["input"]["run_in_background"], true);
            s.answer_approval(&mut store, &r, ApprovalDecision::Approve)
                .unwrap();
            approved = true;
        }
    }
    assert!(approved);
    assert!(!workspace.join("after-cancel").exists());
    let stop = s.abort(&mut store, Outcome::Cancelled).unwrap();
    assert!(stop.owned_processes_stopped && !stop.external_writers_stopped);
    std::thread::sleep(Duration::from_millis(5300));
    assert!(!workspace.join("after-cancel").exists());
    let attempt = store.attempt(s.state.attempt_id).unwrap();
    assert_eq!(attempt.stop_requested, Some(Outcome::Cancelled));
    assert_eq!(
        store.task(attempt.task_id).unwrap().state,
        TaskState::Blocked
    );
    eprintln!("native Claude foreground command started; cancellation stopped owned processes and prevented delayed write; missing terminal result retains Blocked");
}

#[test]
fn native_launch_preserves_platform_tools_permissions_and_background_settings() {
    let mut spec =
        crate::claude::claude_attempt::command(Path::new("/fixture/claude"), None, None).unwrap();
    spec.env_remove
        .push("CLAUDE_CODE_DISABLE_BACKGROUND_TASKS".into());
    let addition =
        super::super::native::system_prompt_addition("Execute the app task.", &[] as &[&str]);
    super::super::native::configure(&mut spec, &addition).unwrap();
    for flag in [
        "--tools",
        "--allowedTools",
        "--permission-mode",
        "--safe-mode",
        "--restricted",
        "--strict-mcp-config",
        "--setting-sources",
        "--disable-slash-commands",
    ] {
        assert!(!spec.args.iter().any(|value| value == flag), "{flag}");
    }
    assert!(!spec
        .env_remove
        .iter()
        .any(|v| v == "CLAUDE_CODE_DISABLE_BACKGROUND_TASKS"));
    assert!(!spec
        .env
        .contains_key(std::ffi::OsStr::new("CLAUDE_CODE_DISABLE_BACKGROUND_TASKS")));
    // The task rules travel in the system prompt, after the app's lead-in.
    let index = spec
        .args
        .iter()
        .position(|v| v == "--append-system-prompt")
        .unwrap();
    assert_eq!(spec.args[index + 1].to_str().unwrap(), addition);
    assert!(addition.starts_with("The host coordinates this task's team"));
    assert!(addition.ends_with("\n\nExecute the app task."));
}

fn next_attempt(p: &mut Project, assignment: Assignment) {
    p.store = Store::open(&p.store.path).unwrap();
    p.attempt = p
        .store
        .start_attempt(
            p.task.id,
            assignment,
            &p.policy,
            &p.discovery.quota.observations,
            "resume fixture",
        )
        .unwrap();
}

fn finish_native_turn(p: &mut Project, s: &mut ClaudeAttempt) -> ClaudeApproval {
    s.start_turn(&mut p.store, "write fixture").unwrap();
    let request = approval(s, &mut p.store);
    s.answer_approval(&mut p.store, &request, ApprovalDecision::Approve)
        .unwrap();
    super::completed(s, &mut p.store);
    settle(s, &mut p.store);
    let seq = p.store.attempt(s.state.attempt_id).unwrap().last_seq + 1;
    p.store
        .save_checkpoint(s.state.attempt_id, seq, Progress::default())
        .unwrap();
    request
}

#[test]
fn resumed_task_lead_keeps_its_original_tool_policy() {
    let current = claude::native::LEAD_DISALLOWED_TOOLS.join(",");
    // Saved fields missing from each earlier Lead session, and the exclusion
    // it resumes with. The list saved before Lead sessions stored it kept Bash.
    for (missing, denied) in [
        (&[][..], Some(current.as_str())),
        (&["disallowed_tools"][..], Some("Artifact,ArtifactCheck,ArtifactComments,ArtifactData,Workflow,ScheduleWakeup,Agent,ListAgents,SendMessage,ReportFindings")),
        (&["lead_tools_restricted", "disallowed_tools"][..], None),
    ] {
        let mut p = task_lead(false);
        let mut first = connect(&mut p);
        finish_native_turn(&mut p, &mut first);
        // Resuming must not replace the tool context an older session
        // started with.
        let mut saved = serde_json::to_value(&first.state).unwrap();
        for field in missing {
            saved.as_object_mut().unwrap().remove(*field);
        }
        first.state = serde_json::from_value(saved).unwrap();
        assert!(first.close(&mut p.store).unwrap().confirmed());
        let assignment = p.attempt.assignment.clone();
        next_attempt(&mut p, assignment);
        let mut resumed = connect(&mut p);
        assert!(resumed.state.resumed);
        assert_eq!(resumed.state.session_id, first.state.session_id);
        assert_eq!(resumed.state.lead_tools_restricted, denied.is_some());
        assert_eq!(disallowed_arg(&p).as_deref(), denied);
        resumed.abort(&mut p.store, Outcome::Cancelled).unwrap();
    }
}

#[test]
fn resumed_task_role_keeps_its_original_tool_policy() {
    for legacy in [false, true] {
        let mut p = task_role(crate::Purpose::Work);
        let mut first = connect(&mut p);
        finish_native_turn(&mut p, &mut first);
        if legacy {
            let mut saved = serde_json::to_value(&first.state).unwrap();
            for field in ["role_tools_restricted", "disallowed_tools"] {
                saved.as_object_mut().unwrap().remove(field);
            }
            first.state = serde_json::from_value(saved).unwrap();
        }
        assert!(first.close(&mut p.store).unwrap().confirmed());
        let assignment = p.attempt.assignment.clone();
        next_attempt(&mut p, assignment);
        let mut resumed = connect(&mut p);
        assert!(resumed.state.resumed);
        assert_eq!(resumed.state.session_id, first.state.session_id);
        assert!(!resumed.state.lead_tools_restricted);
        assert_eq!(resumed.state.role_tools_restricted, !legacy);
        assert_eq!(
            disallowed_arg(&p).as_deref(),
            (!legacy).then_some("Artifact,ArtifactCheck,ArtifactComments,ArtifactData,Workflow,ScheduleWakeup,ListAgents,SendMessage,ReportFindings")
        );
        // A legacy init may still expose all nine tools.
        finish_native_turn(&mut p, &mut resumed);
        assert!(resumed.close(&mut p.store).unwrap().confirmed());
    }
}

#[test]
fn native_resume_preserves_context_identity_and_counts_only_new_usage() {
    let mut p = Project::new();
    let mut first = connect(&mut p);
    let old = finish_native_turn(&mut p, &mut first);
    finish_native_turn(&mut p, &mut first);
    assert!(first.close(&mut p.store).unwrap().confirmed());
    let assignment = p.attempt.assignment.clone();
    next_attempt(&mut p, assignment);
    let mut resumed = connect(&mut p);
    assert_eq!(resumed.state.session_id, first.state.session_id);
    assert!(resumed
        .answer_approval(&mut p.store, &old, ApprovalDecision::Approve)
        .is_err());
    finish_native_turn(&mut p, &mut resumed);
    assert_ne!(resumed.state.turn_id, first.state.turn_id);
    assert!(resumed.close(&mut p.store).unwrap().confirmed());
    let report = p.store.report(p.task.id).unwrap();
    assert_eq!(report.tokens[0].tokens.input_tokens, Some(180));
    assert_eq!(report.attempts[1].usage[0].input_tokens, Some(60));
    assert_eq!(
        report.attempts[1].usage[0].cache_creation_input_tokens,
        Some(30)
    );
    assert_eq!(
        report.attempts[1].usage[0].cost.as_ref().unwrap().micros,
        10_000
    );
    assert!(!report.tokens[0].tokens.incomplete);
    assert_eq!(resumed.state.conversation_usage[0].input_tokens, Some(180));
    // A second restart must subtract the conversation total, not attempt two's delta.
    let assignment = p.attempt.assignment.clone();
    next_attempt(&mut p, assignment);
    let mut third = connect(&mut p);
    finish_native_turn(&mut p, &mut third);
    assert!(third.close(&mut p.store).unwrap().confirmed());
    assert_eq!(
        p.store.report(p.task.id).unwrap().tokens[0]
            .tokens
            .input_tokens,
        Some(240)
    );
}

#[test]
fn native_resume_requires_matching_execution_and_a_persisted_successful_boundary() {
    for boundary in [
        "review",
        "effort",
        "role",
        "unpersisted",
        "unsettled",
        "usage-missing",
        "protocol-failed",
        "interrupted",
    ] {
        let mut p = Project::new();
        let mut first = connect(&mut p);
        finish_native_turn(&mut p, &mut first);
        assert!(first.close(&mut p.store).unwrap().confirmed());
        let mut saved = first.state.clone();
        let mut assignment = p.attempt.assignment.clone();
        match boundary {
            "review" => assignment.writes_workspace = false,
            "effort" => {
                assignment.selection.as_mut().unwrap().effort = Effort::Level("high".into())
            }
            "role" => assignment.role = "orchestrator".into(),
            "unpersisted" => saved.session_persisted = false,
            "unsettled" => saved.settled_turn = None,
            "usage-missing" => saved.conversation_usage.clear(),
            "protocol-failed" => saved.protocol_failed = true,
            "interrupted" => saved.turn_status = Some(TurnStatus::Interrupted),
            _ => unreachable!(),
        }
        p.store
            .db
            .execute(
                "UPDATE provider_states SET data=?1 WHERE attempt_id=?2",
                rusqlite::params![serde_json::to_string(&saved).unwrap(), p.attempt.id],
            )
            .unwrap();
        next_attempt(&mut p, assignment);
        let mut next = connect(&mut p);
        assert_ne!(next.state.session_id, first.state.session_id, "{boundary}");
        assert_eq!(next.state.session_persisted, boundary != "review");
        assert!(next.close(&mut p.store).unwrap().confirmed());
    }
}

#[test]
fn missing_saved_transcript_fails_instead_of_starting_an_unrelated_session() {
    let mut p = Project::new();
    let mut first = connect(&mut p);
    finish_native_turn(&mut p, &mut first);
    assert!(first.close(&mut p.store).unwrap().confirmed());
    fs::remove_file(
        p.root
            .path()
            .join(format!("session-{}", first.state.session_id)),
    )
    .unwrap();
    let assignment = p.attempt.assignment.clone();
    next_attempt(&mut p, assignment);
    assert!(ClaudeAttempt::connect_native(&mut p.store, p.attempt.id, &p.discovery).is_err());
}

#[test]
fn resumed_usage_rejects_regression_and_does_not_invent_missing_counts() {
    let total = protocol::usage("session", &json!({"modelUsage":{"model":{"inputTokens":10,"cacheReadInputTokens":20,"cacheCreationInputTokens":30,"outputTokens":5,"thinkingTokens":1,"costUSD":0.01}}})).unwrap().remove(0);
    let mut baseline = total.clone();
    baseline.output_tokens = Some(6);
    assert!(session::usage_since(&total, &[baseline]).is_err());
    let mut baseline = total.clone();
    baseline.cost.as_mut().unwrap().micros += 1;
    assert!(session::usage_since(&total, &[baseline]).is_err());
    let mut baseline = total.clone();
    baseline.reasoning_output_tokens = None;
    baseline.cost = None;
    let delta = session::usage_since(&total, &[baseline]).unwrap();
    assert_eq!(delta.input_tokens, Some(0));
    assert_eq!(delta.reasoning_output_tokens, None);
    assert!(delta.cost.is_none());
}

#[test]
#[ignore = "requires APP_CLAUDE_BIN and APP_CLAUDE_MODEL; consumes a real subscription"]
fn live_native_subscription_continues_and_resumes_saved_context() {
    let (_root, workspace, mut store, mut s) = live_native_fixture();
    let marker = format!("app-memory-{}", claude::now().unwrap());
    let first_session = s.state.session_id.clone();
    let mut first_turn = None;
    for prompt in [
        format!("Remember the exact private marker {marker} in this conversation. Do not write it anywhere or use tools. Reply only remembered."),
        "Use Write to replace remembered.txt with the exact private marker I gave you in the previous turn, with no newline. Do not read files or use other tools. Finish briefly.".into(),
    ] {
        let turn = s.start_turn(&mut store, &prompt).unwrap();
        first_turn.get_or_insert(turn);
        let end = Instant::now() + Duration::from_secs(120);
        while s.state.turn_status == Some(TurnStatus::Running) {
            assert!(Instant::now() < end);
            if let Some(ClaudeEvent::Approval(r)) = s.next_event(&mut store, Duration::from_millis(50)).unwrap() {
                assert_eq!(r.params["tool_name"], "Write");
                assert_eq!(Path::new(r.params["input"]["file_path"].as_str().unwrap()), workspace.join("remembered.txt"));
                assert_eq!(r.params["input"]["content"], marker);
                s.answer_approval(&mut store, &r, ApprovalDecision::Approve).unwrap();
            }
        }
        assert_eq!(s.state.turn_status, Some(TurnStatus::Completed));
        settle(&mut s, &mut store);
        let seq = store.attempt(s.state.attempt_id).unwrap().last_seq + 1;
        store.save_checkpoint(s.state.attempt_id, seq, Progress::default()).unwrap();
    }
    assert_eq!(
        fs::read_to_string(workspace.join("remembered.txt")).unwrap(),
        marker
    );
    assert!(s.close(&mut store).unwrap().confirmed());
    let prior = store.attempt(s.state.attempt_id).unwrap();
    let total_before = s.state.conversation_usage[0].input_tokens.unwrap();
    let policy = s.policy.clone();
    let path = store.path.clone();
    drop(s);
    drop(store);
    let mut store = Store::open(&path).unwrap();
    let executable = PathBuf::from(std::env::var_os("APP_CLAUDE_BIN").unwrap());
    let discovery = ClaudeDiscovery::read(&mut store, &executable, &workspace).unwrap();
    let attempt = store
        .start_attempt(
            prior.task_id,
            prior.assignment,
            &policy,
            &discovery.quota.observations,
            "live context resume fixture",
        )
        .unwrap();
    let mut s = ClaudeAttempt::connect_native(&mut store, attempt.id, &discovery).unwrap();
    assert_eq!(s.state.session_id, first_session);
    s.start_turn(&mut store, "Recall the exact private marker I asked you to remember earlier in this conversation. Use Write to replace resumed.txt with that marker followed by -resumed, with no newline. Do not read files or use other tools. Finish briefly.").unwrap();
    assert_ne!(s.state.turn_id, first_turn);
    let end = Instant::now() + Duration::from_secs(120);
    let mut approvals = 0;
    while s.state.turn_status == Some(TurnStatus::Running) {
        assert!(Instant::now() < end);
        if let Some(ClaudeEvent::Approval(r)) =
            s.next_event(&mut store, Duration::from_millis(50)).unwrap()
        {
            assert_eq!(r.params["tool_name"], "Write");
            assert_eq!(
                Path::new(r.params["input"]["file_path"].as_str().unwrap()),
                workspace.join("resumed.txt")
            );
            assert_eq!(r.params["input"]["content"], format!("{marker}-resumed"));
            s.answer_approval(&mut store, &r, ApprovalDecision::Approve)
                .unwrap();
            approvals += 1;
        }
    }
    assert_eq!(s.state.turn_status, Some(TurnStatus::Completed));
    // A workspace write can finish inside the CLI sandbox without a host prompt.
    assert!(approvals <= 1);
    let tools = settle(&mut s, &mut store);
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].status, AgentToolStatus::Completed);
    assert!(matches!(&tools[0].tool, AgentTool::FileChange { paths }
        if paths.len() == 1 && Path::new(&paths[0]) == workspace.join("resumed.txt")));
    assert_eq!(
        fs::read_to_string(workspace.join("resumed.txt")).unwrap(),
        format!("{marker}-resumed")
    );
    let total = s.state.conversation_usage[0].input_tokens.unwrap();
    assert!(total > total_before);
    assert_eq!(s.state.usage[0].input_tokens, Some(total - total_before));
    assert!(s.close(&mut store).unwrap().confirmed());
    let report = store.report(prior.task_id).unwrap();
    assert_eq!(report.tokens[0].tokens.input_tokens, Some(total));
    assert!(!report.tokens[0].tokens.incomplete);
    eprintln!("Claude live context: same-connection turns=2, resumed turns=1, input before={total_before}, conversation total={total}, new attempt={}", total-total_before);
}

#[test]
fn resume_does_not_skip_a_failed_attempt_or_reinterpret_old_saved_state() {
    let mut p = Project::new();
    for index in 0..2 {
        if index > 0 {
            let assignment = p.attempt.assignment.clone();
            next_attempt(&mut p, assignment);
        }
        let mut s = connect(&mut p);
        finish_native_turn(&mut p, &mut s);
        assert!(s.close(&mut p.store).unwrap().confirmed());
    }
    let mut latest = p.store.attempt(p.attempt.id).unwrap();
    let mut owner = latest.clone();
    owner.id += 1;
    let state = session::previous(&p.store, &owner, &p.discovery.cli_version)
        .unwrap()
        .unwrap();
    let original = latest.assignment.model.clone();
    latest.assignment.model.account.push_str("-other");
    p.store
        .db
        .execute(
            "UPDATE attempts SET data=?1 WHERE id=?2",
            rusqlite::params![serde_json::to_string(&latest).unwrap(), latest.id],
        )
        .unwrap();
    assert!(
        session::previous(&p.store, &owner, &p.discovery.cli_version)
            .unwrap()
            .is_none()
    );
    latest.assignment.model = original;
    latest.outcome = Some(Outcome::Cancelled);
    p.store
        .db
        .execute(
            "UPDATE attempts SET data=?1 WHERE id=?2",
            rusqlite::params![serde_json::to_string(&latest).unwrap(), latest.id],
        )
        .unwrap();
    assert!(
        session::previous(&p.store, &owner, &p.discovery.cli_version)
            .unwrap()
            .is_none()
    );
    let mut old = serde_json::to_value(state).unwrap();
    old.as_object_mut().unwrap().remove("session_persisted");
    old.as_object_mut().unwrap().remove("conversation_usage");
    let old: ClaudeState = serde_json::from_value(old).unwrap();
    assert!(!old.session_persisted);
    assert!(old.conversation_usage.is_empty());
}

#[test]
fn a_continuation_rechecks_quota_before_sending_the_next_turn() {
    let mut p = Project::new();
    let mut s = connect(&mut p);
    finish_native_turn(&mut p, &mut s);
    p.mode("high");
    assert!(s.start_turn(&mut p.store, "must not submit").is_err());
    assert_eq!(
        fs::read_to_string(p.root.path().join("session-turns"))
            .unwrap()
            .lines()
            .count(),
        1
    );
    assert_eq!(s.state.turns_started, 1);
    assert!(s.close(&mut p.store).unwrap().confirmed());
}

#[test]
fn inherited_skills_keep_platform_configuration_across_turns() {
    for metadata in [
        "description: Read sources",
        "model: other-model",
        "allowed-tools: Bash",
    ] {
        let mut p = Project::new();
        crate::task_plan::mark_alone(&p.store.db, p.task.id).unwrap();
        p.mode("native-skill");
        let directory = p.root.path().join(".claude/skills/app-fixture-skill");
        fs::create_dir_all(&directory).unwrap();
        fs::write(
            directory.join("SKILL.md"),
            format!("---\nname: app-fixture-skill\n{metadata}\n---\nRead reference.md."),
        )
        .unwrap();
        let mut s = connect(&mut p);
        for _ in 0..2 {
            s.start_turn(&mut p.store, "Use the inherited skill")
                .unwrap();
            let request = approval(&mut s, &mut p.store);
            assert_eq!(request.params["tool_name"], "Skill");
            s.answer_approval(&mut p.store, &request, ApprovalDecision::Approve)
                .unwrap();
            super::completed(&mut s, &mut p.store);
            assert!(p.root.path().join("skill-loaded").exists());
            settle(&mut s, &mut p.store);
        }
        assert!(s.close(&mut p.store).unwrap().confirmed());
    }
}

#[test]
fn platform_preapproved_tools_complete_without_a_duplicate_host_prompt() {
    for mode in ["native-preapproved", "native-preapproved-mcp"] {
        let mut p = Project::new();
        p.mode(mode);
        let mut s = connect(&mut p);
        s.start_turn(&mut p.store, "use the configured tool")
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            assert!(Instant::now() < deadline);
            match s
                .next_event(&mut p.store, Duration::from_millis(10))
                .unwrap()
            {
                Some(ClaudeEvent::Approval(_)) => panic!("duplicate approval"),
                Some(ClaudeEvent::Turn { .. }) => break,
                _ => {}
            }
        }
        settle(&mut s, &mut p.store);
        let stop = s.close(&mut p.store).unwrap();
        assert!(stop.confirmed());
        assert_eq!(stop.scope, StopScope::OwnedProcesses);
        assert!(!stop.external_writers_stopped);
    }
}

#[test]
fn quota_refresh_and_events_keep_unknown_meters_and_record_other_failures() {
    let log = crate::diagnostics::install_for_tests();
    for source in ["refresh", "event"] {
        for rejected in [false, true] {
            let mut p = Project::new();
            p.mode("hold");
            let mut session = connect(&mut p);
            session
                .start_turn(&mut p.store, "Wait for quota evidence")
                .unwrap();
            let key = "seven_day_overage_included";
            if source == "refresh" {
                let mut usage = super::quota_reply(5.0, 7.0);
                usage["rate_limits"][key] =
                    json!({"utilization":7,"resets_at":"2099-01-01T00:00:00Z"});
                usage["rate_limits"]["extra_usage"]["is_enabled"] = json!(rejected);
                fs::write(
                    p.root.path().join("quota.json"),
                    serde_json::to_vec(&usage).unwrap(),
                )
                .unwrap();
                expire_native_quota(&mut session);
                assert!(session.refresh_native_quota(&mut p.store).unwrap());
            } else {
                let event = json!({"type":"rate_limit_event","rate_limit_info":{
                "status":if rejected {"rejected"} else {"allowed"},
                "rateLimitType":if rejected {key} else {"five_hour"},"isUsingOverage":false,
                "unifiedWindows":{
                    "five_hour":{"utilization":0.05,"resetsAt":4070908800_i64},
                    "seven_day":{"utilization":0.07,"resetsAt":4070908800_i64},
                    key:{"utilization":0.07,"resetsAt":4070908800_i64}
                }}});
                session.handle(&mut p.store, event).unwrap();
            }
            assert!(session
                .state
                .quota
                .display_windows
                .as_ref()
                .unwrap()
                .iter()
                .any(|w| w.window == key));
            let saved = p.store.attempt(p.attempt.id).unwrap();
            if rejected {
                assert_eq!(saved.stop_requested, Some(Outcome::Fallback));
                let reason = p
                    .store
                    .quota_stop_error(saved.id)
                    .unwrap()
                    .unwrap()
                    .to_string();
                assert!(reason.starts_with("Quota authorization failed: "));
                let original = if source == "refresh" {
                    "Claude additional billing is enabled"
                } else {
                    "Claude usage is blocked or a usage window could not be interpreted"
                };
                assert!(reason.contains(original));
                super::finished(&mut session, &mut p.store);
                assert!(session.close(&mut p.store).unwrap().confirmed());
                let reopened = Store::open(&p.store.path).unwrap();
                assert_eq!(
                    reopened
                        .quota_stop_error(saved.id)
                        .unwrap()
                        .unwrap()
                        .to_string(),
                    reason
                );
                let page = reopened.timeline(p.task.id, None, 200).unwrap();
                assert!(page
                    .entries
                    .iter()
                    .any(|e| e.text == "Quota authorization failed" && e.detail == original));
                crate::diagnostics::flush(Duration::from_secs(2));
                assert!(fs::read_to_string(log).unwrap().contains(original));
            } else {
                assert_eq!(saved.stop_requested, None);
                assert_eq!(session.state.turn_status, Some(TurnStatus::Running));
                session.interrupt(&mut p.store, Outcome::Cancelled).unwrap();
                super::finished(&mut session, &mut p.store);
                assert!(session.close(&mut p.store).unwrap().confirmed());
            }
        }
    }
}

#[test]
fn cached_usage_keeps_delayed_approval_and_retries_incomplete_metadata() {
    let log = crate::diagnostics::install_for_tests();
    for incomplete in [false, true] {
        let mut p = Project::new();
        let mut s = connect(&mut p);
        s.start_turn(&mut p.store, "write").unwrap();
        let request = approval(&mut s, &mut p.store);
        let old = claude::now().unwrap() - 60_134;
        s.state.quota.overage.as_mut().unwrap().observed_ms = old;
        p.store
            .merge_provider_snapshot("anthropic", &s.state.account, |_| Ok(s.state.quota.clone()))
            .unwrap();
        let event = json!({"type":"rate_limit_event","rate_limit_info":{
        "status":"allowed","rateLimitType":"five_hour","isUsingOverage":false,
        "unifiedWindows":{
            "five_hour":{"utilization":0.01,"resetsAt":4070908800_i64},
            "seven_day":{"utilization":0.08,"resetsAt":4070908800_i64}
        }}});
        s.handle(&mut p.store, event).unwrap();
        assert_eq!(s.pending_approval(), Some(&request));
        assert_eq!(p.store.attempt(p.attempt.id).unwrap().stop_requested, None);
        let mut cached = super::quota_reply(1.0, 8.0);
        let windows = cached["rate_limits"].as_object_mut().unwrap();
        windows.remove("extra_usage");
        windows.remove("limits");
        if incomplete {
            windows.clear();
        }
        fs::write(
            p.root.path().join("quota.json"),
            serde_json::to_vec(&cached).unwrap(),
        )
        .unwrap();
        expire_native_quota(&mut s);
        assert!(s.refresh_native_quota(&mut p.store).unwrap());
        assert_eq!(s.state.quota.overage.as_ref().unwrap().observed_ms, old);
        assert_eq!(s.state.quota.credits_enabled, Some(false));
        assert_eq!(s.pending_approval(), Some(&request));
        assert_eq!(s.state.turn_status, Some(TurnStatus::Running));
        assert_eq!(p.store.attempt(p.attempt.id).unwrap().stop_requested, None);
        assert!(p.store.quota_stop_error(p.attempt.id).unwrap().is_none());
        assert!(!p.root.path().join("native-reply").exists());
        let reads = fs::read_to_string(p.root.path().join("usage-reads")).unwrap();
        assert!(!s.refresh_native_quota(&mut p.store).unwrap());
        assert_eq!(
            fs::read_to_string(p.root.path().join("usage-reads")).unwrap(),
            reads
        );
        if incomplete {
            assert!(s.native.quota_retry_after.is_some());
            let error = s
                .answer_approval(&mut p.store, &request, ApprovalDecision::Approve)
                .unwrap_err();
            assert!(error.is::<crate::providers::ApprovalPendingInput>());
            assert_eq!(s.pending_approval(), Some(&request));
            assert!(!p.root.path().join("native-reply").exists());
            fs::remove_file(p.root.path().join("quota.json")).unwrap();
            // Advance the retry deadline without making the test wait a minute.
            s.native.quota_retry_after = Some(Instant::now());
            assert!(s.refresh_native_quota(&mut p.store).unwrap());
            assert!(s.native.quota_retry_after.is_none());
        }
        s.answer_approval(&mut p.store, &request, ApprovalDecision::Approve)
            .unwrap();
        super::completed(&mut s, &mut p.store);
        let response: Value =
            serde_json::from_slice(&fs::read(p.root.path().join("native-reply")).unwrap()).unwrap();
        assert_eq!(response["response"]["response"]["behavior"], "allow");
        settle(&mut s, &mut p.store);
        assert!(s.close(&mut p.store).unwrap().confirmed());
    }
    crate::diagnostics::flush(Duration::from_secs(2));
    assert!(fs::read_to_string(log)
        .unwrap()
        .contains("Claude get_usage omitted extra_usage; retaining previous billing evidence"));
}

#[test]
fn overage_use_and_rejection_stop_even_during_metadata_retry() {
    for change in [
        json!({"isUsingOverage":true}),
        json!({"overageInUse":true}),
        json!({"status":"rejected"}),
        json!({"status":"blocked"}),
    ] {
        let mut p = Project::new();
        let mut s = connect(&mut p);
        s.start_turn(&mut p.store, "write").unwrap();
        let request = approval(&mut s, &mut p.store);
        s.native.quota_retry_after = Some(Instant::now() + Duration::from_secs(60));
        let mut info = json!({"status":"allowed","rateLimitType":"five_hour","isUsingOverage":false,
        "unifiedWindows":{
            "five_hour":{"utilization":0.01,"resetsAt":4070908800_i64},
            "seven_day":{"utilization":0.08,"resetsAt":4070908800_i64}
        }});
        info.as_object_mut()
            .unwrap()
            .extend(change.as_object().unwrap().clone());
        s.handle(
            &mut p.store,
            json!({"type":"rate_limit_event","rate_limit_info":info}),
        )
        .unwrap();
        assert_eq!(
            p.store.attempt(p.attempt.id).unwrap().stop_requested,
            Some(Outcome::Fallback)
        );
        assert!(p.store.quota_stop_error(p.attempt.id).unwrap().is_some());
        s.answer_approval(&mut p.store, &request, ApprovalDecision::Approve)
            .unwrap();
        super::completed(&mut s, &mut p.store);
        settle(&mut s, &mut p.store);
        assert!(s.close(&mut p.store).unwrap().confirmed());
    }
}

#[test]
fn a_long_command_is_recorded_from_its_start_and_its_turn_completes() {
    let mut p = Project::new();
    let mut s = connect(&mut p);
    p.mode("native-command");
    // A heredoc that writes a file is the usual long command.
    let command = format!("printf long # {}", "x".repeat(70 * 1024));
    fs::write(p.root.path().join("native-command"), &command).unwrap();
    s.start_turn(&mut p.store, "run a long command").unwrap();
    let request = approval(&mut s, &mut p.store);
    s.answer_approval(&mut p.store, &request, ApprovalDecision::Approve)
        .unwrap();
    super::completed(&mut s, &mut p.store);
    assert_eq!(s.state.turn_status, Some(TurnStatus::Completed));
    let runs = settle(&mut s, &mut p.store);
    assert!(matches!(
        &runs[0].tool,
        AgentTool::Command { command: recorded, output: Some(output), .. }
            if recorded.len() == 64 * 1024 && command.starts_with(recorded.as_str()) && output == "long"
    ));
    assert!(s.close(&mut p.store).unwrap().confirmed());
}

#[test]
fn a_final_answer_past_the_display_bound_completes_the_turn_whole() {
    let mut p = Project::new();
    let mut s = connect(&mut p);
    p.mode("long-answer");
    s.start_turn(&mut p.store, "write a long report").unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut answer = None;
    // The turn's status changes before its queued events are read.
    while answer.is_none() {
        assert!(Instant::now() < deadline);
        if let Some(ClaudeEvent::FinalAnswer { text }) = s
            .next_event(&mut p.store, Duration::from_millis(20))
            .unwrap()
        {
            answer = Some(text);
        }
    }
    assert_eq!(s.state.turn_status, Some(TurnStatus::Completed));
    // The Lead pages through the whole report; only its display copy is cut.
    assert_eq!(answer.map(|text| text.len()), Some(100 * 1024));
    super::finished(&mut s, &mut p.store);
    assert!(s.close(&mut p.store).unwrap().confirmed());
}
