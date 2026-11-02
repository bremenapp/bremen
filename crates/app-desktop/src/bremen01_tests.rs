use super::*;

#[test]
fn standalone_chat_attachments_model_change_and_promotion_keep_the_same_history() -> Result<()> {
    let (p, mut host) = fixture()?;
    let source = p.root.path().join("reference.png");
    fs::write(&source, b"offline reference")?;
    let attachment = host.dispatch(Request::ImportAttachment {
        source,
        task_id: None,
        draft_id: Some("new-chat".into()),
    })?;
    let creation = host.dispatch(Request::NewTask {
        project: None,
        base: String::new(),
        team_id: None,
        request: "Discuss this image".into(),
        attachments: vec![attachment["id"].as_str().unwrap().into()],
    })?;
    let created = finish_creation(&mut host, creation["operation_id"].as_str().unwrap())?;
    assert_eq!(created["state"], "ready", "{created}");
    let id = created["result"]["task_id"].as_i64().unwrap();
    approve_fixture_file(&mut host)?;
    assert!(host.store.is_standalone_chat(id)?);
    assert_eq!(host.store.task(id)?.request, "Discuss this image");
    assert_eq!(host.store.task_attachments(id)?.len(), 1);
    let saved_path = host.store.task_attachments(id)?[0].path.clone();
    assert!(
        fs::read_to_string(p.root.path().join("codex/native-turns"))?
            .contains(saved_path.to_str().unwrap())
    );
    let old_attempts = host.store.report(id)?.attempts.len();
    assert_eq!(old_attempts, 1);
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
        project: p.workspace.clone(),
        base: "main".into(),
    })?;
    assert_eq!(promoted["task_id"], id);
    approve_fixture_file(&mut host)?;
    assert!(!host.store.is_standalone_chat(id)?);
    assert_eq!(host.store.task_attachments(id)?.len(), 1);
    assert!(host.store.report(id)?.attempts.len() > old_attempts);
    assert!(host.store.task_crew_revision(id)?.config.roles.len() > 1);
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
        .is_empty());
    assert!(reopened.store.task(id).is_err());
    assert!(!chat_directory.exists());
    assert!(!saved_path.exists());
    assert!(managed.directory.join("result.txt").exists());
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
        team_id: Some(team),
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
    assert_eq!(reopened.home(None)?["new_task_defaults"]["team_id"], team);
    reopened.dispatch(Request::Shutdown {})?;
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
            workflow_revision: stopped.workflow_revision
        }
    )
    .is_err());
    host.dispatch(Request::Shutdown {})?;
    Ok(())
}
