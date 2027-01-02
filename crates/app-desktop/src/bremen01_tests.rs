use super::*;

#[test]
fn initial_files_commit_with_the_task_and_return_on_cancel() -> Result<()> {
    let (p, mut host) = fixture()?;
    let source = p.root.path().join("note.txt");
    fs::write(&source, "note")?;
    let file = host.store.import_attachment(&source, None, Some("draft"))?;
    let request = Request::NewTask {
        project: None,
        base: String::new(),
        who: lead_alone(&host)?,
        request: "Read this".into(),
        attachments: vec![file.id.clone()],
    };
    let started = host.dispatch(request)?;
    let creation = host.creation.as_ref().unwrap();
    creation.wait_for_result()?;
    let id = creation.control.snapshot().task_id.unwrap();
    assert!(host.store.draft_attachment_ids("draft")?.is_empty());
    assert_eq!(host.store.task_attachments(id)?[0].id, file.id);
    let stopped = host.stop_creation(started["operation_id"].as_str().unwrap())?;
    assert_eq!(stopped["state"], "cancelled");
    assert!(stopped["retained_task_id"].is_null());
    assert_eq!(host.store.draft_attachment_ids("draft")?, [file.id]);
    host.store.restore_task(id)?;
    assert!(host.store.task_attachments(id)?.is_empty());
    Ok(())
}

#[test]
fn a_failed_attachment_insert_leaves_only_the_original_draft() -> Result<()> {
    let (p, mut host) = fixture()?;
    let source = p.root.path().join("note.txt");
    fs::write(&source, "note")?;
    let file = host.store.import_attachment(&source, None, Some("draft"))?;
    let db = rusqlite::Connection::open(&p.db)?;
    db.execute_batch("CREATE TRIGGER reject_file BEFORE INSERT ON initial_attachments BEGIN SELECT RAISE(ABORT, 'cannot save attachment'); END;")?;
    let started = host.dispatch(Request::NewTask {
        project: None,
        base: String::new(),
        who: lead_alone(&host)?,
        request: "Read this".into(),
        attachments: vec![file.id.clone()],
    })?;
    let failed = finish_creation(&mut host, started["operation_id"].as_str().unwrap())?;
    assert_eq!(failed["state"], "failed");
    assert!(failed["error"]
        .as_str()
        .unwrap()
        .contains("cannot save attachment"));
    assert!(failed["retained_task_id"].is_null());
    assert_eq!(
        db.query_row(
            "SELECT COUNT(*) FROM tasks WHERE request='Read this'",
            [],
            |row| row.get::<_, i64>(0)
        )?,
        0
    );
    assert_eq!(host.store.draft_attachment_ids("draft")?, [file.id]);
    Ok(())
}

#[test]
fn standalone_chat_attachments_model_change_and_promotion_keep_the_same_history() -> Result<()> {
    let (p, mut host) = fixture()?;
    host.dispatch(Request::SetTaskExtensions { enabled: false })?;
    let source = p.root.path().join("reference.png");
    fs::write(&source, b"offline reference")?;
    let attachment = host.dispatch(Request::ImportAttachment {
        source: source.clone(),
        task_id: None,
        draft_id: Some("new-chat".into()),
    })?;
    let creation = host.dispatch(Request::NewTask {
        project: None,
        base: String::new(),
        who: lead_alone(&host)?,
        request: "Discuss this image".into(),
        attachments: vec![attachment["id"].as_str().unwrap().into()],
    })?;
    // A new draft started while the task is created cannot discard its file.
    assert!(host
        .dispatch(Request::DiscardDraftAttachment {
            id: attachment["id"].as_str().unwrap().into(),
            draft_id: "new-chat".into(),
        })
        .is_err());
    let created = finish_creation(&mut host, creation["operation_id"].as_str().unwrap())?;
    assert_eq!(created["state"], "ready", "{created}");
    let id = created["result"]["task_id"].as_i64().unwrap();
    approve_fixture_file(&mut host)?;
    assert!(host.store.is_standalone_chat(id)?);
    assert_eq!(host.store.task(id)?.request, "Discuss this image");
    assert_eq!(host.store.task_attachments(id)?.len(), 1);
    let saved_path = host.store.task_attachments(id)?[0].path.clone();
    let recover = |path: &std::path::Path| Request::RecoverAttachments {
        task_id: id,
        files: vec![app_core::thread::MessageFile {
            name: "reference.png".into(),
            path: path.display().to_string(),
        }],
    };
    assert_eq!(
        host.dispatch(recover(&saved_path))?[0]["id"],
        attachment["id"]
    );
    assert!(host.dispatch(recover(&source)).is_err());
    assert!(
        fs::read_to_string(p.root.path().join("codex/native-turns"))?
            .contains(saved_path.to_str().unwrap())
    );
    let old_work_ms = host.store.report(id)?.totals.active_ms;
    let old_attempts = host.store.report(id)?.attempts.len();
    assert_eq!(old_attempts, 1);
    assert!(
        host.store.report(id)?.attempts[0]
            .attempt
            .assignment
            .writes_workspace
    );
    assert!(host.store.task(id)?.workspace.join("result.txt").exists());
    assert_eq!(host.store.task_crew_revision(id)?.config.roles.len(), 1);
    let settings = host.store.chat_settings(id)?;
    let control = snapshot(&host)?;
    let changed = host.dispatch(Request::SetChatModel {
        task_id: id,
        session: control.session,
        revision: settings.revision,
        model: settings.model.clone(),
        effort: None,
    })?;
    assert_eq!(
        changed["effort"],
        serde_json::to_value(Effort::from("low"))?
    );
    assert!(host
        .store
        .set_chat_model(
            id,
            settings.revision,
            settings.model,
            "high".into(),
            &host.settings.runtime.catalog
        )
        .is_err());
    let chat_directory = host.store.task(id)?.workspace;
    init_creation_project(&p)?;
    let before = snapshot(&host)?;
    let promoted = host.dispatch(Request::PromoteChat {
        task_id: id,
        session: before.session,
        revision: before.workflow_revision,
        project: Some(p.workspace.clone()),
        base: "main".into(),
    })?;
    assert_eq!(promoted["task_id"], id);
    assert_eq!(host.settings.projects[0], p.workspace.canonicalize()?);
    assert!(!host.store.task_settings(id)?.inherit_cli_extensions);
    approve_fixture_file(&mut host)?;
    assert!(!host.store.is_standalone_chat(id)?);
    assert!(host.store.report(id)?.attempts[old_attempts..]
        .iter()
        .all(|run| !run.attempt.assignment.writes_workspace));
    assert!(
        host.store.report(id)?.attempts[0]
            .attempt
            .assignment
            .writes_workspace
    );
    assert_eq!(host.store.task_attachments(id)?.len(), 1);
    assert!(host.store.report(id)?.attempts.len() > old_attempts);
    assert!(host.store.report(id)?.totals.active_ms >= old_work_ms);
    // Auto's Lead takes over alone and proposes the team.
    assert_auto_awaits_approval(&host, id)?;
    assert_eq!(
        host.store
            .git_workspace(id)?
            .unwrap()
            .base_branch
            .as_deref(),
        Some("main")
    );
    assert_eq!(host.home(None)?["connections"].as_array().unwrap().len(), 2);
    host.dispatch(Request::Shutdown {})?;
    drop(host);
    let mut reopened = AppHost::open(p.root.path())?;
    assert_eq!(reopened.store.task(id)?.request, "Discuss this image");
    assert!(!reopened.store.is_standalone_chat(id)?);
    reopened.dispatch(Request::Shutdown {})?;
    let managed = reopened.store.git_workspace(id)?.unwrap();
    let branch = managed.worktree.as_ref().unwrap().branch.clone();
    let clients = reopened.settings.runtime.clients.clone();
    reopened.store.trash_task(id)?;
    reopened.store.expire_trashed(Some(id))?;
    assert!(reopened
        .store
        .purge_expired_tasks_while(&clients, || true)?
        .errors
        .is_empty());
    assert!(reopened.store.task(id).is_err());
    assert!(!chat_directory.exists());
    assert!(!saved_path.exists());
    assert!(!managed.directory.join("result.txt").exists());
    assert!(std::process::Command::new("/usr/bin/git")
        .current_dir(&p.workspace)
        .args(["rev-parse", "--verify", &branch])
        .output()?
        .status
        .success());
    Ok(())
}

#[test]
fn explicit_team_without_a_folder_remains_a_task_and_defaults_survive_reopen() -> Result<()> {
    let (p, mut host) = fixture()?;
    let team = host.store.default_crew()?.reference.id;
    let creation = host.dispatch(Request::NewTask {
        project: None,
        base: String::new(),
        who: Who::Team { id: team },
        request: "A folderless team task".into(),
        attachments: vec![],
    })?;
    let created = finish_creation(&mut host, creation["operation_id"].as_str().unwrap())?;
    assert_eq!(created["state"], "ready", "{created}");
    let id = created["result"]["task_id"].as_i64().unwrap();
    approve_fixture_file(&mut host)?;
    assert!(!host.store.is_standalone_chat(id)?);
    host.dispatch(Request::Shutdown {})?;
    drop(host);
    let mut reopened = AppHost::open(p.root.path())?;
    assert_eq!(
        reopened.home(None)?["new_task_defaults"]["who"],
        json!({"kind": "team", "id": team})
    );
    reopened.dispatch(Request::Shutdown {})?;
    Ok(())
}

#[test]
fn a_role_model_for_one_task_takes_the_clis_default_effort_and_a_chat_is_refused() -> Result<()> {
    let (_p, mut host) = fixture()?;
    let team = host.store.default_crew()?.reference.id;
    let creation = host.dispatch(Request::NewTask {
        project: None,
        base: String::new(),
        who: Who::Team { id: team },
        request: "A team task".into(),
        attachments: vec![],
    })?;
    let created = finish_creation(&mut host, creation["operation_id"].as_str().unwrap())?;
    let id = created["result"]["task_id"].as_i64().unwrap();
    approve_fixture_file(&mut host)?;
    let session = snapshot(&host)?.session;
    let role = host
        .store
        .task_crew_revision(id)?
        .config
        .orchestrator
        .context("the team has a Lead")?;
    let capability = host
        .settings
        .runtime
        .catalog
        .iter()
        .find(|c| app_core::recommendations::default_effort(c).is_some())
        .context("a model with a default effort")?
        .clone();
    host.dispatch(Request::SetTaskRoleModel {
        task_id: id,
        session,
        role: role.clone(),
        model: capability.model.clone(),
        effort: None,
    })?;
    let (model, effort) = host
        .store
        .task_crew_revision(id)?
        .config
        .configured_execution(&role, None)?;
    assert_eq!(model, capability.model);
    assert_eq!(
        Some(effort),
        app_core::recommendations::default_effort(&capability)
    );
    let chat = host.dispatch(Request::NewTask {
        project: None,
        base: String::new(),
        who: lead_alone(&host)?,
        request: "A chat".into(),
        attachments: vec![],
    })?;
    let chat = finish_creation(&mut host, chat["operation_id"].as_str().unwrap())?;
    let chat = chat["result"]["task_id"].as_i64().unwrap();
    approve_fixture_file(&mut host)?;
    let refused = host.dispatch(Request::SetTaskRoleModel {
        task_id: chat,
        session: snapshot(&host)?.session,
        role: host.store.task_crew_revision(chat)?.config.roles[0]
            .id
            .clone(),
        model: capability.model,
        effort: None,
    });
    assert!(refused
        .unwrap_err()
        .to_string()
        .contains("from the composer"));
    Ok(())
}

#[test]
fn stopped_task_resumes_without_adding_or_replaying_a_user_message() -> Result<()> {
    let (p, mut host) = fixture()?;
    p.mode(FixtureProvider::Codex, "hold")?;
    run(&mut host)?;
    wait(&host, |_| {
        p.root.path().join("codex/turn-requests").exists()
    })?;
    let running = snapshot(&host)?;
    apply(
        &mut host,
        Action::Cancel {
            session: running.session,
            revision: running.revision,
            workflow_revision: Some(running.workflow_revision),
            owner: None,
        },
    )?;
    let stopped = wait(&host, |s| !s.running && s.can_resume)?;
    let messages = host.store.pending_messages(p.task.id)?;
    p.mode(FixtureProvider::Codex, "")?;
    apply(
        &mut host,
        Action::Resume {
            session: stopped.session.clone(),
            revision: stopped.revision,
            workflow_revision: stopped.workflow_revision,
            hand_back: false,
        },
    )?;
    approve_fixture_file(&mut host)?;
    assert!(!snapshot(&host)?.can_resume);
    assert_eq!(host.store.pending_messages(p.task.id)?, messages);
    assert_eq!(host.store.report(p.task.id)?.attempts.len(), 2);
    assert!(apply(
        &mut host,
        Action::Resume {
            session: stopped.session,
            revision: stopped.revision,
            workflow_revision: stopped.workflow_revision,
            hand_back: false,
        }
    )
    .is_err());
    host.dispatch(Request::Shutdown {})?;
    Ok(())
}

#[test]
fn native_approval_decline_with_instructions_preserves_choice_and_requester() -> Result<()> {
    let (p, mut host) = fixture()?;
    command(&p, &host, "print('never approved')")?;
    run(&mut host)?;
    let pending = wait(&host, |s| s.pending.is_some())?;
    let prompt = pending.pending.as_ref().unwrap();
    let role = pending
        .requesting_role
        .as_ref()
        .context("requesting role")?;
    assert!(!role.name.is_empty());
    let choices = prompt.detail["choices"]
        .as_array()
        .context("platform choices")?;
    assert!(choices
        .iter()
        .any(|c| c["response"]["decision"] == "acceptForSession"));
    let decline = choices
        .iter()
        .find(|c| c["response"]["decision"] == "decline")
        .unwrap()["response"]
        .clone();
    let text = "Do not change files; explain the existing result";
    let action = json!({"action":"respond_native","session":pending.session,"revision":pending.revision,
        "request_id":prompt.id,"response":decline,"instructions":text});
    apply(&mut host, serde_json::from_value(action.clone())?)?;
    assert!(apply(&mut host, serde_json::from_value(action)?).is_err());
    wait(&host, |_| {
        p.root.path().join("codex/native-approval-answer").exists()
    })?;
    let answer: Value = serde_json::from_slice(&fs::read(
        p.root.path().join("codex/native-approval-answer"),
    )?)?;
    assert_eq!(answer["result"]["decision"], "decline");
    assert!(host
        .store
        .user_messages(p.task.id, 0, 100)?
        .iter()
        .any(|m| m.text == text));
    host.dispatch(Request::Shutdown {})?;
    Ok(())
}

#[test]
fn default_role_reset_restores_renamed_preset_and_keeps_task_settings() -> Result<()> {
    let (_p, mut host) = fixture()?;
    let task_id = host.views.last().unwrap().0;
    let pinned = host.store.task_crew_revision(task_id)?;
    let role = host
        .store
        .roles()?
        .into_iter()
        .find(|r| r.definition.name == "Coding")
        .unwrap();
    let mut edited = role.definition.clone();
    edited.name = "My coder".into();
    edited.instructions = "Custom directions".into();
    edited.symbol = RoleSymbol::Bug;
    edited.description = Some("My own summary".into());
    let edited: RoleRevision = serde_json::from_value(host.dispatch(Request::UpdateRole {
        expected: role.reference,
        definition: edited,
    })?)?;
    // A renamed default is still that default: the page offers Reset to
    // default and shows its description.
    assert_eq!(edited.built_in.as_deref(), Some("Coding"));
    assert_eq!(
        serde_json::to_value(&edited)?["definition"]["description"],
        "My own summary"
    );
    // The page compares the edit with what Bremen wrote, which the edit
    // leaves as it was.
    let shown = serde_json::to_value(&edited)?;
    assert_eq!(shown["default"]["name"], "Coding");
    assert_eq!(
        shown["default"]["description"],
        "Writes code and runs tests"
    );
    assert_eq!(
        shown["default"]["instructions"],
        serde_json::to_value(&role.definition.instructions)?
    );
    let restored: RoleRevision = serde_json::from_value(host.dispatch(Request::ResetRole {
        expected: edited.reference,
    })?)?;
    assert_eq!(restored.definition.name, "Coding");
    // Reset brings the default description back too.
    assert_eq!(
        restored.definition.description.as_deref(),
        Some("Writes code and runs tests")
    );
    assert_eq!(
        restored.definition.instructions,
        RoleDefinition::defaults()?
            .into_iter()
            .find(|r| r.name == "Coding")
            .unwrap()
            .instructions
    );
    assert_ne!(restored.definition.symbol, RoleSymbol::Bug);
    assert_eq!(host.store.task_crew_revision(task_id)?, pinned);
    assert!(host
        .dispatch(Request::ResetRole {
            expected: edited.reference
        })
        .is_err());
    Ok(())
}

#[test]
fn native_catalog_and_home_omit_retired_display_data_without_rewriting_settings() -> Result<()> {
    let (p, mut host) = fixture()?;
    let cap = &mut host.settings.runtime.catalog[0];
    cap.unavailable_efforts.push(app_core::UnavailableEffort {
        value: "forbidden".into(),
        reason: app_core::EffortUnavailableReason::UncontrolledDelegation,
    });
    cap.unavailable_speeds
        .push(UnavailableSpeed { value: Speed::Fast });
    host.save_settings(&host.settings)?;
    let before = fs::read(p.root.path().join("settings.json"))?;
    let home = host.home(None)?;
    for key in [
        "cli_update",
        "cli_health",
        "cli_updates_blocked",
        "connection_results",
    ] {
        assert!(home.get(key).is_none(), "{key}");
    }
    for reply in [home["catalog"].clone(), host.crews()?["models"].clone()] {
        let rows = reply.as_array().unwrap();
        assert!(!rows.is_empty());
        for row in rows {
            assert!(row.get("unavailable_efforts").is_none());
            assert!(row.get("unavailable_speeds").is_none());
            assert!(row.get("speeds").is_some());
        }
    }
    let saved: Value = serde_json::from_slice(&before)?;
    assert_eq!(
        saved["runtime"]["catalog"][0]["unavailable_efforts"][0]["value"],
        "forbidden"
    );
    assert_eq!(
        saved["runtime"]["catalog"][0]["unavailable_speeds"][0]["value"],
        "fast"
    );
    assert_eq!(fs::read(p.root.path().join("settings.json"))?, before);
    assert!(host.settings.runtime.catalog[0]
        .unavailable_efforts
        .iter()
        .any(|entry| entry.value == "forbidden"));
    Ok(())
}

#[test]
fn removed_screen_requests_are_rejected_at_the_host_boundary() {
    for op in [
        "connection_status",
        "roles",
        "teams",
        "search_tasks",
        "continue_without_worktree",
        "workspace_tree",
        "workspace_file",
        "rename_project",
        "set_project_hidden",
        "check_cli_versions",
        "prepare_cli_update",
        "confirm_cli_update",
        "cancel_cli_update",
        "add_recommended_role",
    ] {
        assert!(
            serde_json::from_value::<Request>(json!({"op":op})).is_err(),
            "{op}"
        );
    }
    for request in [
        json!({"op":"conversation","request":{"action":"list"}}),
        json!({"op":"work","request":{"action":"list_teams"}}),
        json!({"op":"claim_attachments","task_id":1,"ids":[]}),
        json!({"op":"attachments","task_id":1}),
        json!({"op":"current_folder_changes","task_id":1,"session":"old"}),
        json!({"op":"default_team","id":1}),
        json!({"op":"thread_open","task_id":1,"count":40}),
        json!({"op":"thread_changes","task_id":1,"since_revision":1}),
        json!({"op":"create_crew_task","crew":{"kind":"team","team":{"id":1,"revision":1}},"request":"old"}),
        json!({"op":"create_task","team":{"id":1,"revision":1},"request":"old"}),
        json!({"op":"create_task_with_roles","roles":[],"request":"old"}),
    ] {
        assert!(
            serde_json::from_value::<Request>(request.clone()).is_err(),
            "{request}"
        );
    }
    assert!(serde_json::from_value::<Action>(json!({"action":"ask_role","session":"old","revision":1,"workflow_revision":1,"attempt_id":1,"text":"old"})).is_err());
}

#[test]
#[ignore = "requires APP_NATIVE_CONTRACT_CHECK; offline Native DTO contract only"]
fn native_contract_matches_the_page() -> Result<()> {
    let (call_snapshots, call_diff, call_files, workspace_restore) = snapshot_native_replies()?;
    let checker =
        std::env::var_os("APP_NATIVE_CONTRACT_CHECK").context("missing Native contract checker")?;
    // Use the standalone role for the server. The fake team Lead wraps every
    // command in sandbox-exec, which cannot run inside a sandboxed CLI.
    let (p, mut host) = chat_fixture()?;
    command(&p,&host,"import socket,time\ns=socket.socket();s.bind(('127.0.0.1',0));s.listen()\nwhile True: time.sleep(.02)")?;
    run(&mut host)?;
    let pending = wait(&host, |s| s.pending.is_some())?;
    let crew = host.store.task_crew_revision(p.task.id)?;
    let role_id = &crew.config.roles[0].id;
    let plan: app_core::TaskPlan = serde_json::from_value(
        json!({"goal":"Ship","items":[{"id":"one","text":"Implement","done":false,"running":true,"role_id":role_id}],"decisions":[{"text":"Preserve the conversation","source_role_id":role_id}]}),
    )?;
    host.store.save_task_plan(p.task.id, &plan)?;
    // A chat pins one Lead role. Saved teams without a folder remain Tasks.
    let lead = crew.config.roles[0].definition.unwrap();
    let chat = host.store.create_chat_task_notified(
        "Native chat",
        &CrewSelection::Role { role: lead },
        &app_core::TaskSettings::default(),
        |_| {},
    )?;
    host.prepare(chat.id)?;
    let home = host.home(None)?;
    assert!(home["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .any(|r| r["id"] == chat.id && r["alone"]["name"] == "Lead"));
    respond(&mut host, &pending)?;
    let running = wait(&host, |s| {
        !s.running_commands.is_empty() && host.store.task(p.task.id).is_ok()
    })?;
    let deadline = Instant::now() + Duration::from_secs(15);
    let servers = loop {
        let value = host.dispatch(Request::TaskServers {
            task_id: p.task.id,
            session: running.session.clone(),
        })?;
        if !value["servers"].as_array().unwrap().is_empty() {
            break value;
        }
        ensure!(Instant::now() < deadline, "fixture server did not start");
        std::thread::sleep(Duration::from_millis(10));
    };
    let role = host
        .store
        .roles()?
        .into_iter()
        .find(|r| r.definition.name == "Coding")
        .unwrap();
    let path = p.root.path().join("core-contract.json");
    let changes = host.store.workspace_changes(p.task.id)?;
    assert!(changes.updating);
    let isolated_home = host.dispatch(Request::SetTaskExtensions { enabled: false })?;
    // Use a real interrupted checkout quote. The transport wait fixture reuses
    // the real snapshot shape without starting another model or network call.
    init_creation_project(&p)?;
    let retry_task = host.store.create_git_task("Interrupted", &p.workspace)?;
    let db = rusqlite::Connection::open(&p.db)?;
    db.execute(
        "UPDATE git_workspaces SET data=json_set(data,'$.phase','Preparing') WHERE task_id=?1",
        [retry_task.id],
    )?;
    let workspace_retry = host.store.workspace_retry_info(retry_task.id)?;
    let mut reconnecting = serde_json::to_value(&running)?;
    reconnecting["retrying_connection"] = json!(true);
    reconnecting["connection_retry_at_ms"] = json!(1_900_000_000_000_i64);
    reconnecting["lead_stop_reason"] = json!("disconnected");
    let mut pushed = serde_json::to_value(&running)?;
    pushed["push"] = serde_json::to_value(app_core::PushResult {
        outcome: app_core::PushOutcome::Behind,
        remote: Some("https://github.com/example/repository.git".into()),
        branch: Some("bremen/task".into()),
        text: Some("! [rejected] HEAD -> bremen/task (fetch first)".into()),
        at_ms: 1_900_000_000_000,
    })?;
    let damaged = tempfile::tempdir()?;
    drop(AppHost::open(damaged.path())?);
    super::damage(&damaged.path().join("tasks.sqlite"))?;
    let startup_failure = super::startup_failure(damaged.path())?;
    fs::write(
        &path,
        serde_json::to_vec(&json!({
            "task_id":p.task.id,"chat_id":chat.id,"pending":pending,"home":home,
            "trash":host.dispatch(Request::Trash { before: None })?,
            "isolated_home":isolated_home,
            "changes":changes, "call_snapshots":call_snapshots, "call_diff":call_diff, "call_files":call_files, "workspace_restore":workspace_restore,
            "plan":host.store.task_plan(p.task.id)?,"running":running,"servers":servers,
            "reconnecting":reconnecting,"pushed":pushed,"workspace_retry":workspace_retry,
            "role":role,"chat":host.store.chat_settings(chat.id)?,"report":host.store.report(p.task.id)?,
            "terminal": app_core::TerminalState { id: "offline-terminal".into(), running: true, exit_code: None, signal: None, error: None },
            "terminal_read": app_core::TerminalRead { state: app_core::TerminalState { id: "offline-terminal".into(), running: true, exit_code: None, signal: None, error: None }, offset: 0, next_offset: 8, bytes: vec![240,159,154,128,27,91,48,109], truncated: false },
            "terminal_write": { "written": 3 }, "terminal_close": { "closed": true },
            "startup_failure": startup_failure,
            "reasons":[app_core::LeadStopReason::SignedOut,app_core::LeadStopReason::Disconnected,app_core::LeadStopReason::Unresponsive,app_core::LeadStopReason::KeptExiting,app_core::LeadStopReason::KeptNotResponding,app_core::LeadStopReason::Other]
        }))?,
    )?;
    let output = std::process::Command::new(checker).arg(path).output()?;
    ensure!(
        output.status.success(),
        "Native core checker failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let requests: Vec<Request> = serde_json::from_slice(&output.stdout)?;
    assert_eq!(requests.len(), 28);
    assert!(matches!(&requests[27], Request::AttemptFileList { .. }));
    assert!(matches!(
        &requests[25],
        Request::CancelConnection {
            provider: Provider::Codex
        }
    ));
    assert!(!requests.iter().any(Request::only_in_tests));
    assert!(
        matches!(&requests[26], Request::StartEmpty { directory } if directory.as_os_str() == "/tmp/offline-contract")
    );
    assert!(matches!(
        &requests[17],
        Request::TerminalOpen {
            columns: 80,
            rows: 24,
            ..
        }
    ));
    assert!(matches!(
        &requests[18],
        Request::TerminalRead { offset: 0, .. }
    ));
    assert!(
        matches!(&requests[19], Request::TerminalWrite { bytes, .. } if bytes == &[240,159,154,128])
    );
    assert!(matches!(
        &requests[20],
        Request::TerminalResize {
            columns: 100,
            rows: 30,
            ..
        }
    ));
    assert!(matches!(&requests[21], Request::TerminalRestart { .. }));
    assert!(matches!(&requests[22], Request::TerminalClose { .. }));
    assert!(
        matches!(&requests[23], Request::RelocateProject { project, to } if project.as_os_str() == "/tmp/offline-contract" && to.as_os_str() == "/tmp/offline-contract-moved")
    );
    assert!(matches!(&requests[24], Request::RemoveProject { .. }));
    assert!(
        matches!(&requests[16], Request::WorkspaceFiles { path, .. } if path.as_os_str() == "/tmp/offline-contract")
    );
    assert!(
        matches!(&requests[14], Request::NewTask { project: None, who: Who::Role { id }, .. } if *id == role.reference.id)
    );
    assert!(matches!(
        &requests[15],
        Request::PromoteChat { project: None, .. }
    ));
    assert!(matches!(
        &requests[4],
        Request::PromoteChat {
            project: Some(_),
            ..
        }
    ));
    assert!(matches!(&requests[10], Request::AttemptSnapshots { .. }));
    assert!(matches!(&requests[11], Request::AttemptDiff { .. }));
    assert!(matches!(
        &requests[12],
        Request::Action {
            action: Action::RestoreAttempt { .. },
            ..
        }
    ));
    assert!(matches!(
        &requests[13],
        Request::Action {
            action: Action::UndoWorkspaceRestore { .. },
            ..
        }
    ));
    assert!(matches!(
        &requests[9],
        Request::SetTaskExtensions { enabled: false }
    ));
    assert!(
        matches!(&requests[0],Request::Action{action:Action::RespondNative{instructions:Some(text),..},..} if text=="Explain instead")
    );
    assert!(matches!(
        &requests[1],
        Request::Action {
            action: Action::StopRole { .. },
            ..
        }
    ));
    assert!(
        matches!(&requests[7], Request::WorkspaceRetryInfo { task_id } if *task_id == p.task.id)
    );
    assert!(
        matches!(&requests[8], Request::RetryWorkspace { task_id, token } if *task_id == p.task.id && token == &workspace_retry.retry.unwrap().token)
    );
    for request in requests {
        if matches!(request, Request::StopServer { .. }) {
            host.dispatch(request)?;
        }
    }
    assert!(host.store.role_servers(p.task.id)?.is_empty());
    host.dispatch(Request::Shutdown {})?;
    Ok(())
}

#[test]
fn session_approval_echoes_the_platform_grant_without_expanding_it() -> Result<()> {
    let (p, mut host) = fixture()?;
    command(&p, &host, "open('session-approved','w').write('approved')")?;
    run(&mut host)?;
    let pending = wait(&host, |s| s.pending.is_some())?;
    let prompt = pending.pending.as_ref().unwrap();
    let response = prompt.detail["choices"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["response"]["decision"] == "acceptForSession")
        .unwrap()["response"]
        .clone();
    apply(
        &mut host,
        Action::RespondNative {
            session: pending.session,
            revision: pending.revision,
            request_id: prompt.id,
            response: response.clone(),
            instructions: None,
        },
    )?;
    wait(&host, |s| !s.running)?;
    let answer: Value = serde_json::from_slice(&fs::read(
        p.root.path().join("codex/native-approval-answer"),
    )?)?;
    assert_eq!(answer["result"], response);
    assert!(!p.workspace.join("session-approved").exists());
    assert!(host
        .store
        .agent_tools(p.task.id, 0, 100)?
        .iter()
        .any(|run| run.status == app_core::AgentToolStatus::Failed));
    Ok(())
}

#[test]
fn repeated_push_requests_each_need_a_response() -> Result<()> {
    let (p, mut host) = fixture()?;
    response(&p, &host, flow::Action::Complete)?;
    let path = p.root.path().join("codex/workflow.json");
    let mut payload: Value = serde_json::from_slice(&fs::read(&path)?)?;
    payload["native_commands"] =
        json!([["git", "push"], ["git", "push"], ["git", "push", "--force"]]);
    payload["approval"] = json!({"method":"item/commandExecution/requestApproval"});
    fs::write(path, serde_json::to_vec(&payload)?)?;
    run(&mut host)?;
    let mut previous = None;
    for decision in ["accept", "accept", "decline"] {
        let snapshot = wait(&host, |s| {
            s.pending.as_ref().is_some_and(|p| Some(p.id) != previous)
        })?;
        let prompt = snapshot.pending.context("push card")?;
        assert!(prompt.detail.get("pushes").is_none());
        previous = Some(prompt.id);
        apply(
            &mut host,
            Action::RespondNative {
                session: snapshot.session,
                revision: snapshot.revision,
                request_id: prompt.id,
                response: json!({"decision":decision}),
                instructions: None,
            },
        )?;
    }
    wait(&host, |s| !s.running)?;
    Ok(())
}

#[test]
fn filesystem_permissions_use_native_choices_for_grants_and_declines() -> Result<()> {
    for accept in [true, false] {
        let (p, mut host) = chat_fixture()?;
        command(
            &p,
            &host,
            "open('permission-approved','w').write('approved')",
        )?;
        let path = p.root.path().join("codex/workflow.json");
        let mut payload: Value = serde_json::from_slice(&fs::read(&path)?)?;
        let permissions = json!({"fileSystem":{"write":[p.workspace]}});
        payload["approval"] = json!({"method":"item/permissions/requestApproval",
            "params":{"permissions":permissions}});
        fs::write(path, serde_json::to_vec(&payload)?)?;
        run(&mut host)?;
        let pending = wait(&host, |s| s.pending.is_some())?;
        let prompt = pending.pending.as_ref().context("permission prompt")?;
        assert_eq!(prompt.kind, "codex_approval");
        assert_eq!(prompt.detail["method"], "item/permissions/requestApproval");
        assert_eq!(prompt.detail["params"]["permissions"], permissions);
        // The sheet reads what is asked from the core's description, not params.
        assert_eq!(prompt.detail["request"]["kind"], "access");
        assert_eq!(
            prompt.detail["request"]["lines"],
            json!([{"kind":"write","target":p.workspace}])
        );
        let response = prompt.detail["choices"]
            .as_array()
            .context("permission choices")?
            .iter()
            .find(|choice| {
                if accept {
                    choice["response"]["scope"] == "session"
                } else {
                    choice["response"]["permissions"] == json!({})
                }
            })
            .context("permission response")?["response"]
            .clone();
        apply(
            &mut host,
            Action::RespondNative {
                session: pending.session,
                revision: pending.revision,
                request_id: prompt.id,
                response: response.clone(),
                instructions: None,
            },
        )?;
        wait(&host, |s| !s.running)?;
        let answer: Value = serde_json::from_slice(&fs::read(
            p.root.path().join("codex/native-approval-answer"),
        )?)?;
        assert_eq!(answer["result"], response);
        assert_eq!(p.workspace.join("permission-approved").exists(), accept);
    }
    Ok(())
}

#[test]
fn lead_stop_reason_distinguishes_expired_login_and_reconnecting_transport() -> Result<()> {
    for signed_out in [true, false] {
        let (p, mut host) = fixture()?;
        if signed_out {
            p.mode(FixtureProvider::Codex, "signed-out")?;
        } else {
            command(
                &p,
                &host,
                "open('unapproved-transport','w').write('forbidden')",
            )?;
            let path = p.root.path().join("codex/workflow.json");
            let mut plan: Value = serde_json::from_slice(&fs::read(&path)?)?;
            plan["during_approval"] = json!("disconnect");
            fs::write(path, serde_json::to_vec(&plan)?)?;
        }
        run(&mut host)?;
        if !signed_out {
            wait(&host, |s| s.pending.is_some())?;
            release_approval_event(&p)?;
        }
        let stopped = wait(&host, |s| !s.running || s.retrying_connection)?;
        assert_eq!(stopped.retrying_connection, !signed_out);
        assert_eq!(
            stopped.lead_stop_reason,
            Some(if signed_out {
                app_core::LeadStopReason::SignedOut
            } else {
                app_core::LeadStopReason::Disconnected
            })
        );
        host.dispatch(Request::Shutdown {})?;
        assert!(!p.workspace.join("unapproved-transport").exists());
    }
    Ok(())
}

#[test]
fn lost_connection_retries_the_same_account_after_official_metadata_recovers() -> Result<()> {
    let (p, mut host) = fixture()?;
    // This legacy fixture otherwise has no initial-delivery receipt. NewTask
    // always saves this pending receipt before starting its worker.
    let db = rusqlite::Connection::open(&p.db)?;
    db.execute(
        "UPDATE tasks SET initial_delivery='{\"state\":\"pending\"}' WHERE id=?1",
        [p.task.id],
    )?;
    p.mode(FixtureProvider::Codex, "offline-transport")?;
    run(&mut host)?;
    let waiting = wait(&host, |s| s.retrying_connection)?;
    assert_eq!(
        waiting.lead_stop_reason,
        Some(app_core::LeadStopReason::Disconnected)
    );
    assert!(waiting.running && waiting.connection_retry_at_ms.is_some());
    assert!(!p.root.path().join("codex/account-turns").exists());
    p.mode(FixtureProvider::Codex, "")?;
    wait(&host, |s| !s.running)?;
    assert_eq!(
        fs::read_to_string(p.root.path().join("codex/account-turns"))?
            .lines()
            .count(),
        1
    );
    assert_eq!(host.store.report(p.task.id)?.attempts.len(), 1);
    assert!(!snapshot(&host)?.retrying_connection);
    Ok(())
}

#[test]
fn overloaded_lead_turn_shows_its_retry_then_runs_in_the_same_attempt() -> Result<()> {
    let (p, mut host) = fixture()?;
    fs::write(p.root.path().join("codex/overload"), b"1")?;
    run(&mut host)?;
    let waiting = wait(&host, |s| s.request_retry.is_some())?;
    assert!(waiting.running);
    let done = wait(&host, |s| !s.running)?;
    assert!(done.request_retry.is_none());
    assert_eq!(
        fs::read_to_string(p.root.path().join("codex/account-turns"))?
            .lines()
            .count(),
        2
    );
    assert_eq!(host.store.report(p.task.id)?.attempts.len(), 1);
    assert_eq!(done.lead_stop_reason, None);
    Ok(())
}

// The first retry probes usage immediately. Hold the fixture's reply until
// the host sees the stop reason, before a new turn can clear it.
fn release_retry_probe(host: &AppHost, root: &Path) -> Result<()> {
    let ready = root.join("quota-ready");
    let turns = root.join("account-turns");
    let waiting = wait(host, |s| {
        (s.retrying_connection && ready.exists()) || turns.exists()
    })?;
    assert!(
        !turns.exists(),
        "a turn started before the retry probe was released"
    );
    assert_eq!(
        waiting.lead_stop_reason,
        Some(app_core::LeadStopReason::Unresponsive)
    );
    fs::write(root.join("quota-release"), "")?;
    Ok(())
}

#[test]
fn lead_start_without_an_answer_retries_after_its_stop_is_released() -> Result<()> {
    let (p, mut host) = fixture()?;
    let db = rusqlite::Connection::open(&p.db)?;
    db.execute(
        "UPDATE tasks SET initial_delivery='{\"state\":\"pending\"}' WHERE id=?1",
        [p.task.id],
    )?;
    app_core::shorten_deadlines();
    p.mode(FixtureProvider::Codex, "thread-start-stall")?;
    run(&mut host)?;
    // The unanswered thread/start ends the first Lead after the RPC wait. The
    // CLI stalled before any model request, so the stop names it, not the network.
    release_retry_probe(&host, &p.root.path().join("codex"))?;
    wait(&host, |s| !s.running)?;
    assert_eq!(
        fs::read_to_string(p.root.path().join("codex/stalled-starts"))?
            .lines()
            .count(),
        1
    );
    assert_eq!(
        fs::read_to_string(p.root.path().join("codex/account-turns"))?
            .lines()
            .count(),
        1
    );
    assert_eq!(host.store.report(p.task.id)?.attempts.len(), 2);
    Ok(())
}

#[test]
fn claude_lead_whose_first_turn_never_starts_retries_on_a_new_process() -> Result<()> {
    let mut p = Project::try_new()?;
    let client = p.fixture(FixtureProvider::Claude)?;
    let mut host = AppHost::open(p.root.path())?;
    host.dispatch(Request::Connect {
        client: Client::new(Provider::Claude, client.executable),
        workspace: Some(p.workspace.clone()),
        max_percent: 90.0,
        limits: BTreeMap::new(),
    })?;
    for member in host.store.default_crew()?.config.roles {
        let role = host.store.role_revision(member.definition.unwrap())?;
        let mut definition = role.definition;
        definition.model = Some(host.settings.runtime.catalog[0].model.clone());
        definition.effort = Some("high".into());
        host.dispatch(Request::UpdateRole {
            expected: role.reference,
            definition,
        })?;
    }
    p.pin_fixture_team(host.store.default_crew()?.reference)?;
    host.dispatch(Request::PrepareTask { task_id: p.task.id })?;
    rusqlite::Connection::open(&p.db)?.execute(
        "UPDATE tasks SET initial_delivery='{\"state\":\"pending\"}' WHERE id=?1",
        [p.task.id],
    )?;
    // Keep normal deadlines for discovery and setup.
    app_core::shorten_deadlines();
    p.mode(FixtureProvider::Claude, "turn-start-stall")?;
    run(&mut host)?;
    // The Lead took its input but never reported system/init, before any
    // model request, so the stop names the CLI, not the network.
    release_retry_probe(&host, &p.root.path().join("claude"))?;
    let turns = p.root.path().join("claude/account-turns");
    // The fixture appends each line after creating the file.
    wait(&host, |_| {
        fs::read_to_string(&turns).is_ok_and(|text| text.ends_with('\n'))
    })?;
    assert_eq!(
        fs::read_to_string(p.root.path().join("claude/stalled-starts"))?
            .lines()
            .count(),
        1
    );
    assert_eq!(fs::read_to_string(&turns)?.lines().count(), 1);
    assert_eq!(host.store.report(p.task.id)?.attempts.len(), 2);
    host.dispatch(Request::Shutdown {})?;
    Ok(())
}

#[test]
fn connection_wait_is_cancelled_without_a_model_call_or_an_automatic_restart() -> Result<()> {
    let (p, mut host) = fixture()?;
    let db = rusqlite::Connection::open(&p.db)?;
    db.execute(
        "UPDATE tasks SET initial_delivery='{\"state\":\"pending\"}' WHERE id=?1",
        [p.task.id],
    )?;
    p.mode(FixtureProvider::Codex, "offline-transport")?;
    run(&mut host)?;
    let waiting = wait(&host, |s| s.retrying_connection)?;
    apply(
        &mut host,
        Action::Cancel {
            session: waiting.session,
            revision: waiting.revision,
            workflow_revision: Some(waiting.workflow_revision),
            owner: None,
        },
    )?;
    wait(&host, |s| !s.running)?;
    assert!(!p.root.path().join("codex/account-turns").exists());
    assert_eq!(host.store.task(p.task.id)?.state, TaskState::Interrupted);
    Ok(())
}

#[test]
fn losing_login_while_reconnecting_stops_automatic_retries() -> Result<()> {
    let (p, mut host) = fixture()?;
    let db = rusqlite::Connection::open(&p.db)?;
    db.execute(
        "UPDATE tasks SET initial_delivery='{\"state\":\"pending\"}' WHERE id=?1",
        [p.task.id],
    )?;
    p.mode(FixtureProvider::Codex, "offline-transport")?;
    run(&mut host)?;
    wait(&host, |s| s.retrying_connection)?;
    p.mode(FixtureProvider::Codex, "signed-out")?;
    let stopped = wait(&host, |s| !s.running)?;
    assert_eq!(
        stopped.lead_stop_reason,
        Some(app_core::LeadStopReason::SignedOut)
    );
    assert!(!stopped.retrying_connection);
    assert!(!p.root.path().join("codex/account-turns").exists());
    Ok(())
}

/// A Codex Lead that exits each time it asks for approval, while the
/// account's metadata stays readable.
fn exiting_lead(p: &Project, host: &AppHost) -> Result<()> {
    rusqlite::Connection::open(&p.db)?.execute(
        "UPDATE tasks SET initial_delivery='{\"state\":\"pending\"}' WHERE id=?1",
        [p.task.id],
    )?;
    command(p, host, "open('unapproved','w').write('x')")?;
    let path = p.root.path().join("codex/workflow.json");
    let mut plan: Value = serde_json::from_slice(&fs::read(&path)?)?;
    plan["during_approval"] = json!("disconnect");
    fs::write(path, serde_json::to_vec(&plan)?)?;
    Ok(())
}

/// Lets the Codex fixture go past the approval it waits on with `during_approval`.
fn release_approval_event(p: &Project) -> Result<()> {
    fs::write(
        p.root.path().join("codex/release-approval-event"),
        b"release",
    )?;
    Ok(())
}

#[test]
fn lead_cli_that_keeps_exiting_stops_after_three_automatic_retries() -> Result<()> {
    let (p, mut host) = fixture()?;
    exiting_lead(&p, &host)?;
    // Released up front, every turn exits as soon as it asks for approval.
    release_approval_event(&p)?;
    let turns = p.root.path().join("codex/account-turns");
    let count = || fs::read_to_string(&turns).map_or(0, |text| text.lines().count());
    run(&mut host)?;
    // Each turn spends usage. Without a cap a fifth one starts.
    let stopped = wait(&host, |s| !s.running || count() > 4)?;
    assert!(
        !stopped.running && !stopped.retrying_connection,
        "{stopped:?}"
    );
    assert_eq!(count(), 4);
    assert_eq!(
        stopped.lead_stop_reason,
        Some(app_core::LeadStopReason::KeptExiting)
    );
    assert!(stopped.can_run || stopped.can_resume, "{stopped:?}");
    assert!(!p.workspace.join("unapproved").exists());
    // Try again counts the automatic retries from zero.
    run(&mut host)?;
    let again = wait(&host, |s| !s.running || count() > 8)?;
    assert!(!again.running, "{again:?}");
    assert_eq!(count(), 8);
    host.dispatch(Request::Shutdown {})?;
    drop(host);
    // A restart keeps the give-up and the CLI's own text, without Bremen's
    // framing, and does not retry on its own.
    let mut host = AppHost::open(p.root.path())?;
    host.dispatch(Request::OpenTask { task_id: p.task.id })?;
    let reopened = snapshot(&host)?;
    assert_eq!(
        reopened.lead_stop_reason,
        Some(app_core::LeadStopReason::KeptExiting)
    );
    assert!(!reopened.running && !reopened.retrying_connection);
    let detail = reopened.lead_stop_detail.as_deref().unwrap_or_default();
    assert!(
        !detail.is_empty() && !detail.starts_with("Execution stopped"),
        "{reopened:?}"
    );
    assert_eq!(reopened.lead_stop_detail, again.lead_stop_detail);
    host.dispatch(Request::Shutdown {})?;
    Ok(())
}

#[test]
fn answering_an_approval_after_its_cli_exited_says_so() -> Result<()> {
    let (p, mut host) = fixture()?;
    exiting_lead(&p, &host)?;
    run(&mut host)?;
    let stale = wait(&host, |s| s.pending.is_some())?.pending.unwrap();
    release_approval_event(&p)?;
    // The exited session retires the card; a retry may already show a new one.
    let cleared = wait(&host, |s| {
        s.pending.as_ref().is_none_or(|q| q.id != stale.id)
    })?;
    let error = apply(
        &mut host,
        Action::Respond {
            session: cleared.session.clone(),
            revision: cleared.revision,
            request_id: stale.id,
            accept: true,
        },
    )
    .unwrap_err();
    assert_eq!(
        format!("{error:#}"),
        "The CLI exited before your answer reached it."
    );
    host.dispatch(Request::Shutdown {})?;
    assert!(!p.workspace.join("unapproved").exists());
    Ok(())
}

#[test]
fn archive_and_trash_succeed_when_the_worktree_cannot_be_removed() -> Result<()> {
    let (p, mut host) = fixture()?;
    init_creation_project(&p)?;
    let task = host
        .store
        .create_git_task("Keep the folder", &p.workspace)?;
    // Without its ownership record the checkout cannot be verified, so
    // removing it is refused.
    let worktree = host
        .store
        .git_workspace(task.id)?
        .unwrap()
        .worktree
        .unwrap();
    fs::remove_file(worktree.git_directory.join("app-owner"))?;
    assert!(host.store.retire_git_workspace(task.id).is_err());
    host.dispatch(Request::ArchiveTask {
        task_id: task.id,
        archived: true,
    })?;
    assert!(host.store.task_archived(task.id)?);
    host.dispatch(Request::ArchiveTask {
        task_id: task.id,
        archived: false,
    })?;
    host.dispatch(Request::TrashTask { task_id: task.id })?;
    assert_eq!(host.store.trashed_tasks(None, 50)?.len(), 1);
    assert!(task.workspace.join(".git").exists());
    Ok(())
}

#[test]
fn maintenance_tells_the_page_only_when_a_pass_changed_something() -> Result<()> {
    let (p, mut host) = fixture()?;
    // Run each pass here instead of on the worker's schedule.
    host.maintenance.take();
    let directory = p.root.path();
    let mut retirements = crate::storage::Retirements::default();
    let status = std::sync::Mutex::default();
    let mut pass = || crate::storage::run_pass(directory, &mut retirements, &status, &|| true);
    // An idle pass leaves Storage as the page last read it.
    assert!(!pass());
    // Removing a task the page may show in Trash as being removed.
    host.store.trash_task(p.task.id)?;
    host.store.expire_trashed(Some(p.task.id))?;
    assert!(pass());
    assert!(status.lock().unwrap().kept_worktrees.is_empty());
    assert!(host.store.trashed_tasks(None, 50)?.is_empty());
    assert!(!pass());
    // A new problem is reported once, and its end once.
    let attachments = directory.join("attachments");
    if attachments.exists() {
        fs::remove_dir_all(&attachments)?;
    }
    fs::write(&attachments, "")?;
    assert!(pass());
    assert!(!pass());
    fs::remove_file(&attachments)?;
    assert!(pass());
    assert!(!pass());
    Ok(())
}

#[test]
fn trash_reports_worktrees_kept_across_deletions_only_on_the_trash_page() -> Result<()> {
    let (p, mut host) = fixture()?;
    init_creation_project(&p)?;
    let mut kept = Vec::new();
    for message in ["first", "second"] {
        let task = host.store.create_git_task(message, &p.workspace)?;
        fs::write(task.workspace.join("notes.txt"), message)?;
        host.dispatch(Request::TrashTask { task_id: task.id })?;
        host.dispatch(Request::DeleteTrashed {
            task_id: Some(task.id),
        })?;
        kept.push(task.workspace.clone());
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let page = host.dispatch(Request::Trash { before: None })?;
            if page["tasks"] == json!([]) && page["kept_worktrees"] == json!(kept) {
                break;
            }
            ensure!(Instant::now() < deadline, "Trash did not settle: {page}");
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(
            fs::read_to_string(task.workspace.join("notes.txt"))?,
            message
        );
        let storage = host.dispatch(Request::Storage {})?;
        assert!(storage["error"].is_null());
        assert!(storage.get("kept_worktrees").is_none());
    }
    Ok(())
}

#[test]
fn maintenance_removes_an_archived_worktree_that_archive_could_not() -> Result<()> {
    let (p, mut host) = fixture()?;
    // Run each pass here instead of on the worker's schedule.
    host.maintenance.take();
    init_creation_project(&p)?;
    let task = host
        .store
        .create_git_task("Remove it later", &p.workspace)?;
    let owner = host
        .store
        .git_workspace(task.id)?
        .unwrap()
        .worktree
        .unwrap()
        .git_directory
        .join("app-owner");
    let record = fs::read(&owner)?;
    fs::remove_file(&owner)?;
    host.dispatch(Request::ArchiveTask {
        task_id: task.id,
        archived: true,
    })?;
    assert!(task.workspace.exists());
    let mut retirements = crate::storage::Retirements::default();
    retirements.retry(&mut host.store, || true);
    assert!(task.workspace.exists());
    // The failure was passing: the next pass removes the checkout.
    fs::write(&owner, record)?;
    retirements.retry(&mut host.store, || true);
    assert!(!task.workspace.exists());
    assert!(host.store.git_workspace(task.id)?.unwrap().retired);
    assert!(host.store.archived_git_checkouts()?.is_empty());
    Ok(())
}

#[test]
fn maintenance_keeps_an_archived_worktree_with_changes() -> Result<()> {
    let (p, mut host) = fixture()?;
    host.maintenance.take();
    init_creation_project(&p)?;
    let task = host
        .store
        .create_git_task("Keep the changes", &p.workspace)?;
    fs::write(task.workspace.join("notes.txt"), "unsaved work\n")?;
    host.dispatch(Request::ArchiveTask {
        task_id: task.id,
        archived: true,
    })?;
    let mut retirements = crate::storage::Retirements::default();
    for _ in 0..2 {
        retirements.retry(&mut host.store, || true);
    }
    assert_eq!(
        fs::read_to_string(task.workspace.join("notes.txt"))?,
        "unsaved work\n"
    );
    assert!(!host.store.git_workspace(task.id)?.unwrap().retired);
    assert_eq!(host.store.archived_git_checkouts()?, vec![task.id]);
    Ok(())
}

#[test]
fn worktree_retry_api_preserves_partial_files_and_keeps_the_task_id() -> Result<()> {
    let (p, mut host) = fixture()?;
    init_creation_project(&p)?;
    let team = host.store.default_crew()?.reference;
    let task = host.store.create_git_task_with_saved_crew(
        "Retry checkout",
        &p.workspace,
        "main",
        Some(team.id),
    )?;
    let db = rusqlite::Connection::open(&p.db)?;
    db.execute(
        "UPDATE git_workspaces SET data=json_set(data,'$.phase','Preparing') WHERE task_id=?1",
        [task.id],
    )?;
    db.execute(
        "UPDATE tasks SET state='\"Blocked\"' WHERE id=?1",
        [task.id],
    )?;
    fs::write(task.workspace.join("tracked.txt"), "partial user edit")?;
    let info = host.dispatch(Request::WorkspaceRetryInfo { task_id: task.id })?;
    let token = info["retry"]["token"].as_str().unwrap().to_owned();
    let operation = host.dispatch(Request::RetryWorkspace {
        task_id: task.id,
        token: token.clone(),
    })?;
    let done = finish_creation(&mut host, operation["operation_id"].as_str().unwrap())?;
    assert_eq!(done["state"], "ready", "{done}");
    assert_eq!(done["result"]["task_id"], task.id);
    assert_ne!(host.store.task(task.id)?.workspace, task.workspace);
    assert_eq!(
        fs::read_to_string(task.workspace.join("tracked.txt"))?,
        "partial user edit"
    );
    wait(&host, |s| !s.running)?;
    assert_eq!(host.store.report(task.id)?.attempts.len(), 1);
    let now = host.dispatch(Request::WorkspaceRetryInfo { task_id: task.id })?;
    assert!(now["retry"].is_null());
    assert_eq!(now["preserved_paths"][0], task.workspace.to_str().unwrap());
    assert!(host
        .dispatch(Request::RetryWorkspace {
            task_id: task.id,
            token
        })
        .is_err());
    Ok(())
}

#[test]
fn cancelling_worktree_retry_keeps_existing_history_and_never_runs_it() -> Result<()> {
    let (p, mut host) = fixture()?;
    init_creation_project(&p)?;
    let team = host.store.default_crew()?.reference;
    let task = host.store.create_git_task_with_saved_crew(
        "Cancel checkout retry",
        &p.workspace,
        "main",
        Some(team.id),
    )?;
    let db = rusqlite::Connection::open(&p.db)?;
    db.execute(
        "UPDATE git_workspaces SET data=json_set(data,'$.phase','Preparing') WHERE task_id=?1",
        [task.id],
    )?;
    db.execute(
        "UPDATE tasks SET state='\"Blocked\"' WHERE id=?1",
        [task.id],
    )?;
    fs::write(task.workspace.join("keep-me"), "partial")?;
    let info = host.dispatch(Request::WorkspaceRetryInfo { task_id: task.id })?;
    let operation = host.dispatch(Request::RetryWorkspace {
        task_id: task.id,
        token: info["retry"]["token"].as_str().unwrap().to_owned(),
    })?;
    let id = operation["operation_id"].as_str().unwrap().to_owned();
    host.dispatch(Request::CancelTaskCreation {
        operation_id: id.clone(),
    })?;
    let done = finish_creation(&mut host, &id)?;
    assert_eq!(done["state"], "cancelled", "{done}");
    assert!(!db.query_row(
        "SELECT EXISTS(SELECT 1 FROM task_trash WHERE task_id=?1)",
        [task.id],
        |r| r.get::<_, bool>(0)
    )?);
    assert_eq!(
        fs::read_to_string(task.workspace.join("keep-me"))?,
        "partial"
    );
    assert!(host.store.report(task.id)?.attempts.is_empty());
    host.dispatch(Request::Shutdown {})?;
    assert!(!db.query_row(
        "SELECT EXISTS(SELECT 1 FROM task_trash WHERE task_id=?1)",
        [task.id],
        |r| r.get::<_, bool>(0)
    )?);
    Ok(())
}

#[test]
fn extension_settings_do_not_need_the_task_writer() -> Result<()> {
    let (p, mut host) = fixture()?;
    let writer = rusqlite::Connection::open(&p.db)?;
    writer.execute_batch("BEGIN IMMEDIATE")?;
    host.dispatch(Request::SetTaskExtensions { enabled: false })?;
    assert!(!host.settings.task_execution.inherit_cli_extensions);
    writer.execute_batch("ROLLBACK")?;
    Ok(())
}

#[test]
fn extension_setting_defaults_persists_and_is_pinned_at_creation() -> Result<()> {
    let (p, mut host) = fixture()?;
    let mut old_settings = serde_json::to_value(&host.settings)?;
    old_settings
        .as_object_mut()
        .unwrap()
        .remove("task_execution");
    assert!(
        serde_json::from_value::<Settings>(old_settings)?
            .task_execution
            .inherit_cli_extensions
    );
    assert!(host.home(None)?["task_execution"]["inherit_cli_extensions"]
        .as_bool()
        .unwrap());
    assert!(host.store.task_settings(p.task.id)?.inherit_cli_extensions);
    host.dispatch(Request::SetTaskExtensions { enabled: false })?;
    let creation = host.dispatch(Request::NewTask {
        project: None,
        base: String::new(),
        who: Who::Auto,
        request: "Keep the creation settings".into(),
        attachments: vec![],
    })?;
    // Change the desktop preference while the creation worker owns its copy.
    host.dispatch(Request::SetTaskExtensions { enabled: true })?;
    let created = finish_creation(&mut host, creation["operation_id"].as_str().unwrap())?;
    assert_eq!(created["state"], "ready", "{created}");
    let id = created["result"]["task_id"].as_i64().unwrap();
    assert!(!host.store.task_settings(id)?.inherit_cli_extensions);
    assert!(host.store.task_settings(p.task.id)?.inherit_cli_extensions);
    assert!(host
        .store
        .pin_task_settings(id, &app_core::TaskSettings::default())
        .is_err());
    approve_fixture_file(&mut host)?;
    let saved: Settings = serde_json::from_slice(&fs::read(host.directory.join("settings.json"))?)?;
    assert!(saved.task_execution.inherit_cli_extensions);
    host.dispatch(Request::SetTaskExtensions { enabled: false })?;
    let directory = host.directory.clone();
    host.dispatch(Request::Shutdown {})?;
    drop(host);
    let host = AppHost::open(&directory)?;
    assert!(!host.settings.task_execution.inherit_cli_extensions);
    assert!(!host.store.task_settings(id)?.inherit_cli_extensions);
    assert!(host.store.task_settings(p.task.id)?.inherit_cli_extensions);
    Ok(())
}

fn managed_snapshot_chat() -> Result<(Project, AppHost, app_core::Task)> {
    let (p, mut host) = fixture()?;
    init_creation_project(&p)?;
    let lead = host
        .store
        .roles()?
        .into_iter()
        .find(|r| r.definition.name == "Lead")
        .unwrap()
        .reference;
    let task = host.store.create_git_task_with_roles(
        "Snapshot Chat",
        &p.workspace,
        "HEAD",
        &[lead],
        Some(lead.id),
    )?;
    // Existing managed chats use the same writing permission as standalone Chat.
    rusqlite::Connection::open(&p.db)?.execute(
        "INSERT INTO task_details(task_id,chat) VALUES(?1,1)",
        [task.id],
    )?;
    host.dispatch(Request::PrepareTask { task_id: task.id })?;
    p.mode(FixtureProvider::Codex, "workflow")?;
    fs::write(
        p.root.path().join("codex/workflow.json"),
        serde_json::to_vec(&json!({
            "text":"Saved the file", "write":{"path":"result.txt","content":"call result"},
            "approval":true, "finish":false
        }))?,
    )?;
    Ok((p, host, task))
}

#[test]
fn native_call_snapshots_restore_undo_and_next_chat_input() -> Result<()> {
    let (p, mut host, task) = managed_snapshot_chat()?;
    run(&mut host)?;
    let pending = wait(&host, |s| s.pending.is_some() || !s.running)?;
    ensure!(
        pending.pending.is_some(),
        "Expected a fixture file approval: {pending:?}"
    );
    let attempt = host
        .store
        .report(task.id)?
        .attempts
        .last()
        .unwrap()
        .attempt
        .clone();
    assert!(attempt.assignment.writes_workspace);
    let snapshots = host.dispatch(Request::AttemptSnapshots {
        task_id: task.id,
        session: pending.session.clone(),
        attempt_id: attempt.id,
    })?;
    assert!(host
        .dispatch(Request::AttemptFileList {
            task_id: task.id,
            session: pending.session.clone(),
            attempt_id: attempt.id,
        })?
        .is_null());
    assert!(snapshots["start"]["workspace_snapshot"]["commit"].is_string());
    assert!(snapshots["end"].is_null());
    assert_eq!(snapshots["running"], true);
    assert!(apply(
        &mut host,
        Action::RestoreAttempt {
            session: pending.session.clone(),
            revision: pending.revision,
            workflow_revision: pending.workflow_revision,
            checkpoint: snapshots["checkpoint_id"].as_i64().unwrap(),
            attempt_id: attempt.id,
        }
    )
    .is_err());
    respond(&mut host, &pending)?;
    approve_fixture_file(&mut host)?;
    let idle = wait(&host, |s| !s.running)?;
    let diff = host.dispatch(Request::AttemptDiff {
        task_id: task.id,
        session: idle.session.clone(),
        attempt_id: attempt.id,
    })?;
    assert!(diff["files"]
        .as_array()
        .unwrap()
        .iter()
        .any(|f| f["display_path"] == "result.txt"));
    let snapshots = host.dispatch(Request::AttemptSnapshots {
        task_id: task.id,
        session: idle.session.clone(),
        attempt_id: attempt.id,
    })?;
    assert_eq!(snapshots["running"], false);
    apply(
        &mut host,
        Action::RestoreAttempt {
            session: idle.session,
            revision: idle.revision,
            workflow_revision: idle.workflow_revision,
            checkpoint: snapshots["checkpoint_id"].as_i64().unwrap(),
            attempt_id: attempt.id,
        },
    )?;
    assert!(!task.workspace.join("result.txt").exists());
    let restored = snapshot(&host)?;
    let snapshots = host.dispatch(Request::AttemptSnapshots {
        task_id: task.id,
        session: restored.session.clone(),
        attempt_id: attempt.id,
    })?;
    let restore_checkpoint = snapshots["latest_restore"]["id"].as_i64().unwrap();
    // Restoration neither starts the worker nor rewinds the model messages.
    assert!(!restored.running && restored.workspace_conflict.is_none());
    apply(
        &mut host,
        Action::Message {
            session: restored.session,
            message_id: "after-restore".into(),
            // What the screen sends as the user's reason for rewinding a turn
            // of one role working alone (rewindReasonMessage in app/model.ts).
            text: "Why I rewound the files to before one of your turns:\n\nUse another file."
                .into(),
            reply_to: None,
            to_attempt: None,
            queue: false,
        },
    )?;
    approve_fixture_file(&mut host)?;
    let resumed = wait(&host, |s| !s.running)?;
    assert!(resumed.workspace_conflict.is_none());
    // One input carries both the reason and Bremen's notice of the rewind.
    assert!(
        fs::read_to_string(p.root.path().join("codex/native-turns"))?
            .lines()
            .any(|turn| turn.contains("Use another file.")
                && turn.contains(
                    "[Bremen workspace restore] Restored files to the state before one of your earlier turns."
                ))
    );
    let snapshots = host.dispatch(Request::AttemptSnapshots {
        task_id: task.id,
        session: resumed.session.clone(),
        attempt_id: attempt.id,
    })?;
    let expected = snapshots["checkpoint_id"].as_i64().unwrap();
    assert!(apply(
        &mut host,
        Action::UndoWorkspaceRestore {
            session: resumed.session.clone(),
            revision: resumed.revision,
            workflow_revision: resumed.workflow_revision - 1,
            checkpoint: expected,
            restore_checkpoint,
        }
    )
    .is_err());
    apply(
        &mut host,
        Action::UndoWorkspaceRestore {
            session: resumed.session,
            revision: resumed.revision,
            workflow_revision: resumed.workflow_revision,
            checkpoint: expected,
            restore_checkpoint,
        },
    )?;
    assert!(task.workspace.join("result.txt").exists());
    host.dispatch(Request::Shutdown {})?;
    drop(host);
    retain_fixture(
        "BREMEN_ALONE_REWIND_FIXTURE",
        p,
        &format!("one role alone, task {}", task.id),
    )
}

/// Keeps a test's isolated mock-CLI app data for exercising the built macOS
/// app, when `variable` names a file to write the data's path to. Normal test
/// runs remove the data on completion.
fn retain_fixture(variable: &str, p: Project, note: &str) -> Result<()> {
    if let Some(pointer) = std::env::var_os(variable) {
        fs::write(pointer, p.root.path().to_string_lossy().as_bytes())?;
        println!(
            "Retained offline app data: {} ({note})",
            p.root.path().display()
        );
        let _ = p.root.keep();
    }
    Ok(())
}

fn snapshot_native_replies() -> Result<(Value, Value, Value, Value)> {
    let (_p, mut host, task) = managed_snapshot_chat()?;
    run(&mut host)?;
    approve_fixture_file(&mut host)?;
    let idle = wait(&host, |s| !s.running)?;
    let attempt = host
        .store
        .report(task.id)?
        .attempts
        .last()
        .unwrap()
        .attempt
        .id;
    let files = host.dispatch(Request::AttemptFileList {
        task_id: task.id,
        session: idle.session.clone(),
        attempt_id: attempt,
    })?;
    let diff = host.dispatch(Request::AttemptDiff {
        task_id: task.id,
        session: idle.session.clone(),
        attempt_id: attempt,
    })?;
    let checkpoint = host
        .store
        .attempt_snapshots(task.id, attempt)?
        .checkpoint_id
        .unwrap();
    apply(
        &mut host,
        Action::RestoreAttempt {
            session: idle.session,
            revision: idle.revision,
            workflow_revision: idle.workflow_revision,
            checkpoint,
            attempt_id: attempt,
        },
    )?;
    let idle = snapshot(&host)?;
    let snapshots = host.dispatch(Request::AttemptSnapshots {
        task_id: task.id,
        session: idle.session,
        attempt_id: attempt,
    })?;
    host.dispatch(Request::Shutdown {})?;
    Ok((
        snapshots,
        diff,
        files,
        serde_json::to_value(host.store.workspace_restore_status(task.id)?)?,
    ))
}

// BREMEN_REWIND_FIXTURE retains this team task, with a plan to comment on
// (see retain_fixture). BREMEN_ALONE_REWIND_FIXTURE retains the task of one
// role working alone above.
#[test]
fn native_rewind_role_footer_survives_reopen() -> Result<()> {
    let (p, mut host) = fixture()?;
    init_creation_project(&p)?;
    let roles = host.store.roles()?;
    let selected: Vec<_> = ["Lead", "Coding", "Review"]
        .iter()
        .map(|name| {
            roles
                .iter()
                .find(|r| r.definition.name == *name)
                .unwrap()
                .reference
        })
        .collect();
    let task = host.store.create_git_task_with_roles(
        "Rewind files offline",
        &p.workspace,
        "main",
        &selected,
        Some(selected[0].id),
    )?;
    p.mode(FixtureProvider::Codex, "workflow")?;
    fs::write(
        p.root.path().join("codex/workflow.json"),
        serde_json::to_vec(&json!([
            // Turns start in list order, so each call gets its own Lead turn.
            {"text":"I'll ask Coding to update the file.", "calls":[
                {"name":"team_call","arguments":{"role":"Coding","instructions":"Write result.html for the rewind check.","purpose":"work"}}
            ]},
            {"text":"Added result.html with the offline fixture content.", "write":{"path":"result.html","content":"<!doctype html><title>Offline draft</title><h1>Offline rewind check</h1>\n"},"preapproved":true},
            {"text":"Review inspects it next.", "calls":[
                {"name":"team_call","arguments":{"role":"Review","instructions":"Read the change without editing files.","purpose":"read_only"}}
            ]},
            {"text":"result.html contains the expected content. No files changed."},
            {"text":"Done.", "calls":[{"name":"team_finish","arguments":{}}]}
        ]))?,
    )?;
    host.dispatch(Request::PrepareTask { task_id: task.id })?;
    run(&mut host)?;
    approve_fixture_file(&mut host)?;
    let idle = wait(&host, |s| !s.running)?;
    ensure!(
        task.workspace.join("result.html").exists(),
        "Fixture role did not write its file: {idle:?}"
    );
    let attempt = host
        .store
        .report(task.id)?
        .attempts
        .into_iter()
        .find(|a| a.attempt.assignment.writes_workspace)
        .unwrap()
        .attempt;
    let expected = host
        .store
        .attempt_snapshots(task.id, attempt.id)?
        .checkpoint_id
        .unwrap();
    apply(
        &mut host,
        Action::RestoreAttempt {
            session: idle.session,
            revision: idle.revision,
            workflow_revision: idle.workflow_revision,
            checkpoint: expected,
            attempt_id: attempt.id,
        },
    )?;
    let status =
        host.current(host.views.last().unwrap().0, None, None)?["workspace_restore"].clone();
    assert_eq!(status["role"], "Coding");
    assert_eq!(status["later_calls"], 0);
    assert_eq!(status["execution_started"], false);
    assert!(!task.workspace.join("result.html").exists());
    host.dispatch(Request::Shutdown {})?;
    drop(host);
    let mut host = AppHost::open(p.root.path())?;
    let reopened = host.dispatch(Request::OpenTask { task_id: task.id })?;
    assert_eq!(reopened["workspace_restore"], status);
    let idle = snapshot(&host)?;
    apply(
        &mut host,
        Action::UndoWorkspaceRestore {
            session: idle.session,
            revision: idle.revision,
            workflow_revision: idle.workflow_revision,
            checkpoint: status["checkpoint_id"].as_i64().unwrap(),
            restore_checkpoint: status["checkpoint"]["id"].as_i64().unwrap(),
        },
    )?;
    assert_eq!(
        fs::read_to_string(task.workspace.join("result.html"))?,
        "<!doctype html><title>Offline draft</title><h1>Offline rewind check</h1>\n"
    );
    let plan: app_core::TaskPlan = serde_json::from_value(json!({
        "goal":"Check the rewind offline",
        "items":[{"id":"write","text":"Write result.html","done":true,"role_id":"Coding"},
            {"id":"review","text":"Review the change","done":false,"role_id":"Review"}],
        "decisions":[{"text":"Keep the page static","source_role_id":"Coding"}]
    }))?;
    host.store.save_task_plan(task.id, &plan)?;
    host.dispatch(Request::Shutdown {})?;
    drop(host);
    retain_fixture(
        "BREMEN_REWIND_FIXTURE",
        p,
        &format!("team task {}, call {}", task.id, attempt.id),
    )
}

/// A saved role other than the Lead, with its model chosen.
fn working_role(host: &AppHost) -> Result<app_core::RoleRevision> {
    host.store
        .roles()?
        .into_iter()
        .find(|r| {
            r.definition.name != "Lead"
                && r.definition.model.is_some()
                && r.definition.effort.is_some()
        })
        .context("No saved role besides the Lead has a model")
}

#[test]
fn new_task_names_who_works_and_reads_older_team_defaults() -> Result<()> {
    let request: Request = serde_json::from_value(json!({
        "op": "new_task", "project": null, "base": "", "request": "Go",
        "who": {"kind": "role", "id": 7},
    }))?;
    assert!(matches!(
        request,
        Request::NewTask {
            who: Who::Role { id: 7 },
            ..
        }
    ));
    for (who, expected) in [
        (json!({"kind": "auto"}), Who::Auto),
        (json!({"kind": "team", "id": 3}), Who::Team { id: 3 }),
    ] {
        let request: Request = serde_json::from_value(
            json!({"op": "new_task", "project": null, "base": "", "request": "Go", "who": who}),
        )?;
        assert!(matches!(request, Request::NewTask { who, .. } if who == expected));
    }
    // The old team_id field is gone from requests.
    assert!(serde_json::from_value::<Request>(json!({
        "op": "new_task", "project": null, "base": "", "request": "Go", "team_id": 3,
    }))
    .is_err());
    // Settings saved before who existed keep their team.
    let (_p, host) = fixture()?;
    let mut old = serde_json::to_value(&host.settings)?;
    old["new_task_defaults"] = json!({"team_id": 3, "project": null});
    let settings: Settings = serde_json::from_value(old)?;
    assert_eq!(settings.new_task_defaults.who(), Who::Team { id: 3 });
    assert!(serde_json::to_value(&settings)?["new_task_defaults"]
        .get("team_id")
        .is_none());
    Ok(())
}

#[test]
fn one_role_works_alone_in_a_git_folder_then_hands_to_a_team_in_place() -> Result<()> {
    let (p, mut host) = fixture()?;
    init_creation_project(&p)?;
    let role = working_role(&host)?;
    let creation = host.dispatch(Request::NewTask {
        project: Some(p.workspace.as_path().into()),
        base: "main".into(),
        who: Who::Role {
            id: role.reference.id,
        },
        request: "Write the result".into(),
        attachments: vec![],
    })?;
    let created = finish_creation(&mut host, creation["operation_id"].as_str().unwrap())?;
    assert_eq!(created["state"], "ready", "{created}");
    let id = created["result"]["task_id"].as_i64().unwrap();
    // The folder remembers who worked last, for New task to pick again.
    let folder = p.workspace.to_string_lossy().into_owned();
    assert_eq!(
        host.home(None)?["project_preferences"][folder.as_str()]["who"],
        json!({"kind": "role", "id": role.reference.id})
    );
    approve_fixture_file(&mut host)?;
    assert!(host.store.is_standalone_chat(id)?);
    let crew = host.store.task_crew_revision(id)?;
    assert_eq!(crew.config.roles.len(), 1);
    assert_eq!(crew.config.roles[0].name, role.definition.name);
    assert_eq!(
        crew.config.orchestrator.as_deref(),
        Some(crew.config.roles[0].id.as_str())
    );
    let git = host.store.git_workspace(id)?.context("No worktree")?;
    assert!(git.worktree.is_some());
    let workspace = host.store.task(id)?.workspace;
    assert_eq!(workspace, git.directory);
    assert!(workspace.join("result.txt").exists());
    let report = host.store.report(id)?;
    assert_eq!(report.attempts.len(), 1);
    let attempt = &report.attempts[0].attempt;
    assert!(attempt.assignment.writes_workspace);
    let snapshots = host.store.attempt_snapshots(id, attempt.id)?;
    assert!(snapshots.start.is_some() && snapshots.end.is_some());
    assert!(host
        .store
        .attempt_diff(id, attempt.id)?
        .files
        .iter()
        .any(|f| f.path.ends_with(b"result.txt")));
    let home = host.home(None)?;
    let row = home["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["id"] == id)
        .context("The task is not listed")?
        .clone();
    assert_eq!(row["alone"]["name"], role.definition.name.as_str());
    assert_eq!(row["no_folder"], false);

    let before = snapshot(&host)?;
    let handed = host.dispatch(Request::PromoteChat {
        task_id: id,
        session: before.session,
        revision: before.workflow_revision,
        project: None,
        base: String::new(),
    })?;
    assert_eq!(handed["task_id"], id);
    assert!(handed["run_error"].is_null(), "{handed}");
    approve_fixture_file(&mut host)?;
    assert!(!host.store.is_standalone_chat(id)?);
    // Auto's Lead takes over alone and proposes the team.
    assert_auto_awaits_approval(&host, id)?;
    assert_eq!(host.store.task(id)?.workspace, workspace);
    assert_eq!(
        host.store.git_workspace(id)?.unwrap().directory,
        git.directory
    );
    let report = host.store.report(id)?;
    assert!(report.attempts.len() > 1);
    assert!(report.attempts[1..]
        .iter()
        .all(|run| !run.attempt.assignment.writes_workspace));
    host.dispatch(Request::Shutdown {})?;
    Ok(())
}

#[test]
fn one_role_without_a_folder_works_in_its_own_folder() -> Result<()> {
    let (_p, mut host) = fixture()?;
    let role = working_role(&host)?;
    let creation = host.dispatch(Request::NewTask {
        project: None,
        base: String::new(),
        who: Who::Role {
            id: role.reference.id,
        },
        request: "Write the result".into(),
        attachments: vec![],
    })?;
    let created = finish_creation(&mut host, creation["operation_id"].as_str().unwrap())?;
    assert_eq!(created["state"], "ready", "{created}");
    let id = created["result"]["task_id"].as_i64().unwrap();
    approve_fixture_file(&mut host)?;
    assert!(host.store.is_standalone_chat(id)?);
    assert!(host.store.git_workspace(id)?.is_none());
    let workspace = host.store.task(id)?.workspace;
    assert!(workspace.starts_with(host.directory.join("chats")));
    assert!(workspace.join("result.txt").exists());
    assert!(
        host.store.report(id)?.attempts[0]
            .attempt
            .assignment
            .writes_workspace
    );
    let home = host.home(None)?;
    assert!(home["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["id"] == id
            && t["no_folder"] == true
            && t["alone"]["name"] == role.definition.name.as_str()));
    // Auto without a folder is a task whose Lead proposes the team.
    let creation = host.dispatch(Request::NewTask {
        project: None,
        base: String::new(),
        who: Who::Auto,
        request: "Plan the work".into(),
        attachments: vec![],
    })?;
    let created = finish_creation(&mut host, creation["operation_id"].as_str().unwrap())?;
    assert_eq!(created["state"], "ready", "{created}");
    let auto = created["result"]["task_id"].as_i64().unwrap();
    assert!(!host.store.is_standalone_chat(auto)?);
    assert_auto_awaits_approval(&host, auto)?;
    host.dispatch(Request::Shutdown {})?;
    Ok(())
}

fn assert_auto_awaits_approval(host: &AppHost, id: i64) -> Result<()> {
    let crew = host.store.task_crew_revision(id)?.config;
    assert_eq!(crew.composition, app_core::CompositionKind::Auto);
    assert_eq!(
        crew.roles.len(),
        1,
        "the Lead alone until the user approves"
    );
    let flow = host.store.workflow(id)?.unwrap();
    assert!(flow.auto_team.is_some_and(|auto| !auto.approved));
    Ok(())
}

#[test]
fn a_git_task_whose_checkout_failed_keeps_its_attachments_for_try_again() -> Result<()> {
    let (p, mut host) = fixture()?;
    init_creation_project(&p)?;
    let source = p.root.path().join("reference.png");
    fs::write(&source, b"offline reference")?;
    let attachment = host.dispatch(Request::ImportAttachment {
        source,
        task_id: None,
        draft_id: Some("new-task".into()),
    })?;
    let attachment = attachment["id"].as_str().unwrap().to_owned();
    // A file where Git keeps worktrees makes `git worktree add` fail.
    let blocker = p.workspace.join(".git/worktrees");
    fs::write(&blocker, "x")?;
    let creation = host.dispatch(Request::NewTask {
        project: Some(p.workspace.clone()),
        base: "main".into(),
        who: Who::Auto,
        request: "Use the image".into(),
        attachments: vec![attachment.clone()],
    })?;
    let failed = finish_creation(&mut host, creation["operation_id"].as_str().unwrap())?;
    assert_eq!(failed["state"], "failed", "{failed}");
    let task = failed["retained_task_id"].as_i64().unwrap();
    fs::remove_file(blocker)?;
    let info = host.dispatch(Request::WorkspaceRetryInfo { task_id: task })?;
    let operation = host.dispatch(Request::RetryWorkspace {
        task_id: task,
        token: info["retry"]["token"].as_str().unwrap().to_owned(),
    })?;
    let done = finish_creation(&mut host, operation["operation_id"].as_str().unwrap())?;
    assert_eq!(done["state"], "ready", "{done}");
    let db = rusqlite::Connection::open(&p.db)?;
    let initial: Vec<String> = db
        .prepare("SELECT attachment_id FROM initial_attachments WHERE task_id=?1")?
        .query_map([task], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    assert_eq!(initial, vec![attachment]);
    host.dispatch(Request::Shutdown {})?;
    Ok(())
}

#[test]
fn a_chat_waiting_on_a_usage_limit_keeps_its_model_until_answered() -> Result<()> {
    let (p, mut host) = fixture()?;
    p.mode(FixtureProvider::Codex, "quota-high")?;
    let creation = host.dispatch(Request::NewTask {
        project: None,
        base: String::new(),
        who: lead_alone(&host)?,
        request: "Discuss this".into(),
        attachments: vec![],
    })?;
    let created = finish_creation(&mut host, creation["operation_id"].as_str().unwrap())?;
    let id = created["result"]["task_id"].as_i64().unwrap();
    wait(&host, |s| s.waiting_until.is_some())?;
    let settings = host.store.chat_settings(id)?;
    let error = host
        .store
        .set_chat_model(
            id,
            settings.revision,
            settings.model,
            settings.effort,
            &host.settings.runtime.catalog,
        )
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "Answer the usage limit question first; it can switch the model"
    );
    let revision = host.store.workflow(id)?.unwrap().revision;
    let crew = host.store.default_crew()?.reference;
    let error = host
        .store
        .hand_to_team(id, revision, &CrewSelection::Saved { crew })
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "Answer the usage limit question first; it can switch the model"
    );
    // The question still answers its own request.
    host.store
        .answer_limit(id, revision, app_core::LimitChoice::Stop)?;
    Ok(())
}

#[test]
fn a_role_working_alone_names_its_task_at_the_start() -> Result<()> {
    let (p, mut host) = fixture()?;
    p.mode(FixtureProvider::Codex, "workflow")?;
    fs::write(
        p.root.path().join("codex/workflow.json"),
        serde_json::to_vec(&json!([
            {"text":"Here is the greeting.", "calls":[
                {"name":"team_title","arguments":{"title":"Release greeting"}}
            ]}
        ]))?,
    )?;
    let creation = host.dispatch(Request::NewTask {
        project: None,
        base: String::new(),
        who: lead_alone(&host)?,
        request: "Write a short greeting for the release notes that thanks everyone who reported bugs this month\nKeep it under ten words.".into(),
        attachments: vec![],
    })?;
    let created = finish_creation(&mut host, creation["operation_id"].as_str().unwrap())?;
    let id = created["result"]["task_id"].as_i64().unwrap();
    approve_fixture_file(&mut host)?;
    wait(&host, |s| !s.running)?;
    assert!(host.store.is_standalone_chat(id)?);
    let home = host.home(None)?;
    let task = home["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["id"] == id)
        .unwrap();
    assert_eq!(task["title"], "Release greeting", "{task}");
    Ok(())
}

#[test]
fn a_call_killed_mid_turn_shows_its_exit_code_on_its_row_and_in_the_recap() -> Result<()> {
    let (p, mut host) = fixture()?;
    init_creation_project(&p)?;
    let roles = host.store.roles()?;
    let selected: Vec<_> = ["Lead", "Coding"]
        .iter()
        .map(|name| {
            roles
                .iter()
                .find(|r| r.definition.name == *name)
                .unwrap()
                .reference
        })
        .collect();
    let task = host.store.create_git_task_with_roles(
        "Run the full eval",
        &p.workspace,
        "main",
        &selected,
        Some(selected[0].id),
    )?;
    p.mode(FixtureProvider::Codex, "workflow")?;
    fs::write(
        p.root.path().join("codex/workflow.json"),
        serde_json::to_vec(&json!([
            {"text":"Coding runs the eval.", "calls":[
                {"name":"team_call","arguments":{"role":"Coding","instructions":"Run the full eval.","purpose":"work"}}
            ]},
            {"text":"", "kill":true},
            {"text":"Coding was killed.", "calls":[{"name":"team_finish","arguments":{}}]}
        ]))?,
    )?;
    host.dispatch(Request::PrepareTask { task_id: task.id })?;
    run(&mut host)?;
    approve_fixture_file(&mut host)?;
    wait(&host, |s| !s.running)?;
    // The row of the killed call says how its process ended, as a shell does.
    let page = serde_json::to_value(host.store.thread_open(task.id, 200)?)?;
    let rows = page.to_string();
    assert!(rows.contains("\"exitCode\":137"), "{rows}");
    let recap = &host.store.task_recaps(&[task.id])?[0];
    assert_eq!(
        recap.failed.as_ref().map(|r| r.name.as_str()),
        Some("Coding")
    );
    assert_eq!(recap.failed_exit, Some(137));
    Ok(())
}

#[test]
fn oversized_request_keeps_new_task_defaults() -> Result<()> {
    let (_p, mut host) = fixture()?;
    let before = host.home(None)?;
    let limit = before["message_limit_bytes"].as_u64().unwrap() as usize;
    assert_eq!(limit, app_core::MESSAGE_LIMIT);
    let error = host
        .dispatch(Request::NewTask {
            project: None,
            base: String::new(),
            who: lead_alone(&host)?,
            request: "한".repeat(limit / 3 + 1),
            attachments: vec![],
        })
        .unwrap_err();
    assert!(error.to_string().contains("bytes"));
    assert_eq!(
        host.home(None)?["new_task_defaults"],
        before["new_task_defaults"]
    );
    Ok(())
}

#[test]
fn open_pr_rechecks_the_plan_then_commits_and_pushes_in_one_job() -> Result<()> {
    let (p, [task_id, _, _]) = offline_team_tasks()?;
    let mut host = AppHost::open(p.root.path())?;
    let task = host.store.task(task_id)?;
    let remote = p.root.path().join("local.git");
    for args in [
        vec!["init", "--quiet", "--bare", remote.to_str().unwrap()],
        vec!["config", "user.name", "Fixture"],
        vec!["config", "user.email", "fixture@example.test"],
        vec!["config", "commit.gpgsign", "false"],
        vec!["remote", "add", "origin", remote.to_str().unwrap()],
    ] {
        let result = std::process::Command::new("/usr/bin/git")
            .current_dir(&task.workspace)
            .args(args)
            .output()?;
        ensure!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
    fs::write(task.workspace.join("feature.txt"), "review me")?;
    let view = host.dispatch(Request::OpenTask { task_id })?;
    let session = view["control"]["session"].as_str().unwrap().to_owned();
    let read = || Request::PullRequestPlan {
        task_id,
        session: session.clone(),
    };
    let open = |plan: &Value| Request::PullRequestOpen {
        task_id,
        session: session.clone(),
        plan: serde_json::from_value(plan.clone()).unwrap(),
        title: "Local change".into(),
    };
    let dirty = host.dispatch(read())?;
    let mut changed = dirty.clone();
    changed["head"] = json!("stale");
    assert!(host.dispatch(open(&changed)).is_err());
    assert!(host.pull_requests.jobs().is_empty());
    let answer = host.dispatch(open(&dirty))?;
    assert!(answer["job"].is_number());
    let deadline = Instant::now() + Duration::from_secs(20);
    while host.pull_requests.working(task_id) {
        ensure!(Instant::now() < deadline, "Open PR did not finish");
        std::thread::sleep(Duration::from_millis(25));
    }
    let clean = host.dispatch(read())?;
    assert_ne!(dirty["head"], clean["head"]);
    assert_eq!(clean["uncommitted"], json!([]));
    assert!(host.dispatch(open(&dirty)).is_err());
    let head = std::process::Command::new("/usr/bin/git")
        .current_dir(&remote)
        .args(["rev-parse", clean["branch"].as_str().unwrap()])
        .output()?;
    assert!(head.status.success());
    assert_eq!(String::from_utf8(head.stdout)?.trim(), clean["head"]);
    Ok(())
}
