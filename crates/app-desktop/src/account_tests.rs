use super::*;
use app_core::ModelPolicy;
use app_core::RoleBinding;
use app_core::{Preference, RoleFunction};

fn register_second(host: &mut AppHost, executable: &Path, provider: Provider) -> Result<Client> {
    fs::write(
        executable.parent().unwrap().join("login-account"),
        "second@example.test",
    )?;
    host.dispatch(Request::BeginAccountLogin {
        provider,
        label: "Work".into(),
        executable: Some(executable.into()),
        profile: None,
    })?;
    let done = connection_result(host)?;
    assert_eq!(done["connection"]["stage"], "connected", "{done}");
    Ok(host
        .settings
        .runtime
        .clients
        .iter()
        .find(|c| c.provider == provider && c.profile.is_some())
        .unwrap()
        .clone())
}

fn remove(
    host: &mut AppHost,
    client: &Client,
    confirmed_uses: Option<Vec<AccountUse>>,
) -> Result<Value> {
    host.dispatch(Request::RemoveAccount {
        provider: client.provider,
        account: client.account.clone(),
        profile: client.profile.clone(),
        confirmed_uses,
    })
}

fn rename(host: &mut AppHost, client: &Client, label: &str) -> Result<Value> {
    host.dispatch(Request::RenameAccount {
        provider: client.provider,
        account: client.account.clone(),
        profile: client.profile.clone(),
        label: label.into(),
    })
}

#[test]
fn completed_cli_checks_preserve_account_renames() -> Result<()> {
    use crate::cli_updates::{Health, Recovery};

    for required_error in [None, Some("Required settings check failed".to_owned())] {
        let (p, mut host) = fixture()?;
        host.cli_checks.stop();
        let mut checked = host.settings.runtime.clients[0].clone();
        let discovery = checked.discover(&mut host.store, &p.workspace)?;
        rename(&mut host, &checked, "Renamed during verification")?;
        match &required_error {
            Some(reason) => checked.reject_connection(reason.clone())?,
            None => checked.accept_discovery(&discovery)?,
        }
        let mut row = Health::new(
            Recovery::client(&checked),
            checked.cli_version.clone(),
            required_error.clone(),
        );
        row.connection = Some(checked);
        row.catalog = discovery.capabilities();
        host.cli_checks.record(row);
        let home = host.dispatch(Request::Home { before: None })?;
        assert_eq!(home["clients"][0]["label"], "Renamed during verification");
        assert_eq!(
            host.runtime.configuration()?.clients[0].label.as_deref(),
            Some("Renamed during verification")
        );
        let saved: Value = serde_json::from_slice(&fs::read(p.root.path().join("settings.json"))?)?;
        assert_eq!(
            saved["runtime"]["clients"][0]["label"],
            "Renamed during verification"
        );
        assert_eq!(
            host.settings.runtime.clients[0].connection_error,
            required_error
        );
        let current = host.runtime.configuration()?;
        let mut stale = current.clients[0].clone();
        stale.connection_checked_at_ns -= 1;
        stale.cli_version = Some("0.0.0".into());
        stale.label = Some("Original name".into());
        let mut row = Health::new(Recovery::client(&stale), stale.cli_version.clone(), None);
        row.connection = Some(stale);
        host.cli_checks.record(row);
        host.dispatch(Request::Home { before: None })?;
        assert_eq!(
            serde_json::to_value(host.runtime.configuration()?)?,
            serde_json::to_value(&current)?
        );
        let saved: Value = serde_json::from_slice(&fs::read(p.root.path().join("settings.json"))?)?;
        assert_eq!(saved["runtime"], serde_json::to_value(&current)?);
        assert_eq!(
            serde_json::to_value(&host.settings.runtime)?,
            serde_json::to_value(&current)?
        );
    }
    Ok(())
}

pub(super) fn contract() -> Result<BTreeMap<String, Value>> {
    let (mut p, mut host) = fixture()?;
    let first = host.settings.runtime.clients[0].clone();
    rename(&mut host, &first, "Personal")?;
    let second = register_second(&mut host, &first.executable, first.provider)?;
    host.set_account_credits(first.provider, first.account.as_deref().unwrap(), true)?;
    let credit_home =
        host.set_account_credits(second.provider, second.account.as_deref().unwrap(), false)?;
    let first_model = host
        .settings
        .runtime
        .catalog
        .iter()
        .find(|c| Some(&c.model.account) == first.account.as_ref())
        .unwrap()
        .model
        .clone();
    let second_model = host
        .settings
        .runtime
        .catalog
        .iter()
        .find(|c| Some(&c.model.account) == second.account.as_ref())
        .unwrap()
        .model
        .clone();
    host.dispatch(Request::OpenTask { task_id: p.task.id })?;
    command(&p, &host, "print('permission pending')")?;
    run(&mut host)?;
    wait(&host, |s| s.pending.is_some())?;
    let running_error = remove(&mut host, &first, None).unwrap_err().to_string();
    host.runtime.close_task(p.task.id)?;
    // A new task pins its initial account name and records the admitted name.
    p.task = host
        .store
        .create_task("Keep the original name", &p.workspace)?;
    host.dispatch(Request::PrepareTask { task_id: p.task.id })?;
    response(
        &p,
        &host,
        flow::Action::Ask {
            question: "Continue?".into(),
        },
    )?;
    run(&mut host)?;
    wait(&host, |s| !s.running)?;
    let history = serde_json::to_value(host.store.report(p.task.id)?)?;
    assert_eq!(history["account_labels"][0]["label"], "Personal");
    assert_eq!(
        history["attempts"][0]["attempt"]["account_label"],
        "Personal"
    );
    let pinned = host.store.crew_revision(p.task.crew.unwrap())?;
    let lead = configured_host_lead(&mut host)?;
    let mut definition = lead.definition.clone();
    definition.model = Some(first_model.clone());
    let lead =
        host.store
            .update_role(lead.reference, definition, &host.settings.runtime.catalog)?;
    let role = create_host_role(&mut host, "Other account default")?;
    let mut definition = role.definition;
    definition.model = Some(second_model.clone());
    definition.functions.push(RoleFunction {
        id: "check".into(),
        name: "Check".into(),
        instructions: "Inspect".into(),
        calls_model: true,
    });
    let role =
        host.store
            .update_role(role.reference, definition, &host.settings.runtime.catalog)?;
    let crew = host.store.create_crew_from_roles(
        "Explicit override".into(),
        &[
            host_lead_binding(lead.reference),
            RoleBinding {
                role: role.reference,
                required: false,
            },
        ],
        None,
        &host.settings.runtime.catalog,
    )?;
    let before_settings = serde_json::to_value(&host.settings)?;
    let before_roles = serde_json::to_value(host.store.roles()?)?;
    let before_teams = serde_json::to_value(host.store.saved_crews()?)?;
    let duplicate_error = rename(&mut host, &first, " Work ").unwrap_err().to_string();
    for label in ["", "\n", "Bad\nName", &"a".repeat(41)] {
        assert!(rename(&mut host, &first, label).is_err());
    }
    assert_eq!(serde_json::to_value(&host.settings)?, before_settings);
    let renamed = rename(&mut host, &first, " Renamed ")?;
    let mut expected_settings = before_settings;
    expected_settings["runtime"]["clients"][0]["label"] = json!("Renamed");
    assert_eq!(serde_json::to_value(&host.settings)?, expected_settings);
    assert_eq!(serde_json::to_value(host.store.roles()?)?, before_roles);
    assert_eq!(
        serde_json::to_value(host.store.saved_crews()?)?,
        before_teams
    );
    assert_eq!(
        serde_json::to_value(host.store.report(p.task.id)?)?,
        history
    );

    let preview = remove(&mut host, &first, None)?;
    assert_eq!(preview["removed"], false);
    let kinds: Vec<_> = preview["uses"]
        .as_array()
        .unwrap()
        .iter()
        .map(|u| u["kind"].as_str().unwrap())
        .collect();
    assert!(kinds.contains(&"role_model"));
    assert!(kinds.iter().all(|kind| *kind == "role_model"));
    assert!(remove(&mut host, &first, Some(vec![])).is_err());
    assert_eq!(host.settings.runtime.clients.len(), 2);
    let settings = fs::read(p.root.path().join("settings.json"))?;
    assert_eq!(remove(&mut host, &first, None)?, preview);
    assert_eq!(fs::read(p.root.path().join("settings.json"))?, settings);

    // Even an instruction-only edit invalidates the dialog's receipt.
    let old_uses = serde_json::from_value(preview["uses"].clone())?;
    let mut definition = role.definition.clone();
    definition.instructions.push_str(" Keep this instruction.");
    let updated =
        host.store
            .update_role(role.reference, definition, &host.settings.runtime.catalog)?;
    // Only an affected role revision belongs to the account-removal receipt.
    let mut definition = lead.definition.clone();
    definition
        .instructions
        .push_str(" Keep the affected role instruction.");
    host.store
        .update_role(lead.reference, definition, &host.settings.runtime.catalog)?;
    assert!(remove(&mut host, &first, Some(old_uses)).is_err());
    let preview = remove(&mut host, &first, None)?;
    let uses: Vec<AccountUse> = serde_json::from_value(preview["uses"].clone())?;
    let login_sentinel = first
        .executable
        .parent()
        .unwrap()
        .join("existing-login.json");
    fs::write(&login_sentinel, "existing CLI login")?;
    let project_sentinel = p.workspace.join("keep-project.txt");
    fs::write(&project_sentinel, "keep project")?;
    let removed = remove(&mut host, &first, Some(uses))?;
    assert_eq!(removed["removed"], true);
    assert_eq!(fs::read_to_string(&login_sentinel)?, "existing CLI login");
    assert_eq!(fs::read_to_string(&project_sentinel)?, "keep project");
    assert!(second.profile.as_ref().unwrap().is_dir());
    assert!(!host
        .settings
        .runtime
        .policy
        .allows_credits(Provider::Codex, &first_model.account));
    assert!(host
        .settings
        .runtime
        .policy
        .models
        .iter()
        .all(|p| p.model.account != first_model.account));
    assert!(host
        .store
        .usage_windows()?
        .iter()
        .all(|u| u.account != first_model.account));
    assert!(host
        .store
        .account_uses("openai", &first_model.account)?
        .is_empty());
    assert_eq!(host.store.crew_revision(p.task.crew.unwrap())?, pinned);
    assert_eq!(
        serde_json::to_value(host.store.report(p.task.id)?)?,
        history
    );
    let cleared = host
        .store
        .saved_crews()?
        .into_iter()
        .find(|t| t.reference.id == crew.reference.id)
        .unwrap();
    let member = cleared
        .config
        .roles
        .iter()
        .find(|r| r.definition.unwrap().id == role.reference.id)
        .unwrap();
    assert_eq!(
        member.execution.model,
        Some(Preference::Fixed(second_model.clone()))
    );
    assert_eq!(
        host.store
            .role_revision(updated.reference)?
            .definition
            .model,
        Some(second_model)
    );
    // Membership edits continue to use the unaffected role definition.
    let bindings: Vec<_> = cleared
        .config
        .roles
        .iter()
        .map(|r| RoleBinding {
            role: r.definition.unwrap(),
            required: r.required,
        })
        .collect();
    let rebuilt = host.store.update_crew_roles(
        cleared.reference,
        &bindings,
        None,
        &host.settings.runtime.catalog,
    )?;
    assert!(rebuilt
        .config
        .selected_models()?
        .iter()
        .all(|m| m.account != first_model.account));
    host.dispatch(Request::Shutdown {})?;
    drop(host);
    let host = AppHost::open(p.root.path())?;
    assert_eq!(host.settings.runtime.clients.len(), 1);
    assert_eq!(
        serde_json::to_value(host.store.report(p.task.id)?)?,
        history
    );
    assert!(!p.root.path().join("account-removal.json").exists());
    Ok(BTreeMap::from([
        ("account_renamed".into(), renamed),
        ("account_credits".into(), credit_home),
        ("account_remove_preview".into(), preview),
        ("account_removed".into(), removed),
        ("account_history".into(), history),
        ("account_cleared_crew".into(), rebuilt.display_value()?),
        (
            "account_running_error".into(),
            json!({"ok": false, "error": running_error}),
        ),
        (
            "account_duplicate_error".into(),
            json!({"ok": false, "error": duplicate_error}),
        ),
    ]))
}

#[test]
fn account_rename_removal_preserves_history_and_requires_current_confirmation() -> Result<()> {
    contract().map(drop)
}

#[test]
fn account_removal_deletes_only_managed_profiles_for_both_providers() -> Result<()> {
    for (provider, fixture_provider) in [
        (Provider::Codex, FixtureProvider::Codex),
        (Provider::Claude, FixtureProvider::Claude),
    ] {
        let p = Project::try_new()?;
        let fixture = p.fixture(fixture_provider)?;
        let mut host = AppHost::open(p.root.path())?;
        host.connect(
            Client::new(provider, fixture.executable.clone()),
            Some(&p.workspace),
            73.,
            &BTreeMap::new(),
        )?;
        let first = host.settings.runtime.clients[0].clone();
        let second = register_second(&mut host, &fixture.executable, provider)?;
        let profile = second.profile.as_ref().unwrap();
        let sentinel = p.workspace.join("keep");
        fs::write(&sentinel, "project")?;
        std::os::unix::fs::symlink(&p.workspace, profile.join("outside-link"))?;
        let original_policy = host.settings.runtime.policy.models[0].clone();
        assert_eq!(
            rename(&mut host, &second, "Renamed")?["connection"]["label"],
            "Renamed"
        );
        assert!(rename(&mut host, &first, "Renamed").is_err());
        assert_eq!(remove(&mut host, &second, None)?["uses"], json!([]));
        assert!(remove(&mut host, &second, Some(vec![]))?["home"]["connection"].is_null());
        assert!(!profile.exists());
        assert_eq!(fs::read_to_string(sentinel)?, "project");
        assert_eq!(host.settings.runtime.policy.models, vec![original_policy]);
        assert_eq!(host.settings.runtime.clients.len(), 1);
        assert_eq!(host.settings.runtime.clients[0].account, first.account);
    }
    Ok(())
}

#[test]
fn removing_codex_profile_retires_conversations_before_later_task_deletion() -> Result<()> {
    for legacy in [false, true] {
        let p = Project::try_new()?;
        let fixture = p.fixture(FixtureProvider::Codex)?;
        let mut host = AppHost::open(p.root.path())?;
        host.connect(
            Client::new(Provider::Codex, fixture.executable.clone()),
            Some(&p.workspace),
            73.,
            &BTreeMap::new(),
        )?;
        let second = register_second(&mut host, &fixture.executable, Provider::Codex)?;
        let app_core::providers::Discovery::Codex(discovery) =
            second.discover(&mut host.store, &p.workspace)?
        else {
            unreachable!()
        };
        let discovery = support::Discovery::Codex(discovery);
        let attempt = discovery.admit(&mut host.store, p.task.id, &fixture)?;
        let mut session = discovery.connect(&mut host.store, attempt.id)?;
        assert!(session.close(&mut host.store)?.confirmed());
        if legacy {
            let database = rusqlite::Connection::open(p.root.path().join("tasks.sqlite"))?;
            database.execute(
                "UPDATE provider_states SET data=json_remove(data,'$.storage') WHERE attempt_id=?1",
                [attempt.id],
            )?;
        }
        // Unsupported deletion must leave the connection and recovery UI usable.
        let marker = fixture
            .executable
            .parent()
            .unwrap()
            .join("cleanup-delete-error");
        fs::write(&marker, "")?;
        assert!(remove(&mut host, &second, Some(vec![])).is_err());
        assert!(second.profile.as_ref().unwrap().exists());
        assert!(!p.root.path().join("account-removal.json").exists());
        host.dispatch(Request::Home { before: None })?;
        drop(host);
        let mut host = AppHost::open(p.root.path())?;
        host.dispatch(Request::Home { before: None })?;
        assert!(host
            .settings
            .runtime
            .clients
            .iter()
            .any(|client| client.provider == second.provider
                && client.account == second.account
                && client.profile == second.profile));
        fs::remove_file(marker)?;
        remove(&mut host, &second, Some(vec![]))?;
        assert!(!second.profile.as_ref().unwrap().exists());
        let state = serde_json::to_value(
            app_core::codex::CodexAttempt::saved(&host.store, attempt.id)?.unwrap(),
        )?;
        assert_eq!(state["conversation_deleted"], true);
        host.store.trash_task(p.task.id)?;
        host.store.expire_trashed(Some(p.task.id))?;
        assert!(host.store.purge_expired_tasks()?.is_empty());
        assert!(host.store.trashed_tasks(None, 50)?.is_empty());
        assert!(p.workspace.exists());
    }
    Ok(())
}

#[test]
fn account_removal_unlinks_default_logins_for_all_providers() -> Result<()> {
    for (provider, fixture_provider) in [
        (Provider::Codex, FixtureProvider::Codex),
        (Provider::Claude, FixtureProvider::Claude),
        (Provider::Antigravity, FixtureProvider::Antigravity),
    ] {
        let p = Project::try_new()?;
        let fixture = p.fixture(fixture_provider)?;
        let mut host = AppHost::open(p.root.path())?;
        host.connect(
            Client::new(provider, fixture.executable.clone()),
            Some(&p.workspace),
            73.,
            &BTreeMap::new(),
        )?;
        let client = host.settings.runtime.clients[0].clone();
        assert!(client.profile.is_none());
        assert!(!host.store.usage_windows()?.is_empty());
        host.settings.runtime.policy.set_credits(
            provider,
            client.account.as_deref().unwrap(),
            true,
        );
        host.save_settings(&host.settings)?;
        let login = fixture.executable.parent().unwrap().join("existing-login");
        let settings = fixture
            .executable
            .parent()
            .unwrap()
            .join("existing-settings");
        fs::write(&login, "user login")?;
        fs::write(&settings, "user settings")?;
        remove(&mut host, &client, Some(vec![]))?;
        assert!(host.settings.runtime.clients.is_empty());
        assert!(host.settings.runtime.catalog.is_empty());
        assert!(host.settings.runtime.policy.models.is_empty());
        assert!(host.store.usage_windows()?.is_empty());
        assert!(!host
            .settings
            .runtime
            .policy
            .allows_credits(provider, client.account.as_deref().unwrap()));
        assert_eq!(fs::read_to_string(login)?, "user login");
        assert_eq!(fs::read_to_string(settings)?, "user settings");
        assert!(fixture.executable.is_file());
    }
    Ok(())
}

#[test]
fn account_removal_rejects_running_use_and_keeps_unrelated_workers() -> Result<()> {
    let (p, mut host) = fixture()?;
    let first = host.settings.runtime.clients[0].clone();
    let second = register_second(&mut host, &first.executable, Provider::Codex)?;
    host.dispatch(Request::OpenTask { task_id: p.task.id })?;
    command(&p, &host, "print('approved')")?;
    run(&mut host)?;
    let pending = wait(&host, |s| s.pending.is_some())?;
    assert!(remove(&mut host, &first, None).is_err());
    assert!(remove(&mut host, &first, Some(vec![])).is_err());
    rename(&mut host, &first, "Still running")?;
    remove(&mut host, &second, Some(vec![]))?;
    let unchanged = snapshot(&host)?;
    assert_eq!(unchanged.session, pending.session);
    assert_eq!(unchanged.pending.unwrap().id, pending.pending.unwrap().id);
    assert!(unchanged.running);
    host.dispatch(Request::Shutdown {})?;
    Ok(())
}

#[test]
fn failed_account_removal_keeps_other_task_stop_controls_available() -> Result<()> {
    let (p, mut host) = fixture()?;
    let first = host.settings.runtime.clients[0].clone();
    let second = register_second(&mut host, &first.executable, Provider::Codex)?;
    host.dispatch(Request::OpenTask { task_id: p.task.id })?;
    command(&p, &host, "print('must not run')")?;
    run(&mut host)?;
    let pending = wait(&host, |s| s.pending.is_some())?;
    let settings = p.root.path().join("settings.json");
    let backup = p.root.path().join("settings.saved");
    fs::rename(&settings, &backup)?;
    fs::create_dir(&settings)?;
    assert!(remove(&mut host, &second, Some(vec![])).is_err());
    assert!(host.dispatch(Request::Home { before: None }).is_err());
    host.dispatch(Request::Poll {
        task_id: p.task.id,
        session: pending.session.clone(),
        since_revision: None,
        state_only: Some(true),
        report_revision: None,
    })?;
    apply(
        &mut host,
        Action::Cancel {
            session: pending.session,
            revision: pending.revision,
            workflow_revision: Some(pending.workflow_revision),
            owner: pending.recovery,
        },
    )?;
    wait(&host, |s| !s.running)?;
    assert!(p.root.path().join("account-removal.json").exists());
    fs::remove_dir(&settings)?;
    fs::rename(backup, settings)?;
    host.dispatch(Request::Home { before: None })?;
    assert!(!second.profile.unwrap().exists());
    host.dispatch(Request::Shutdown {})?;
    Ok(())
}

fn failed_removal_with_pending_work() -> Result<(Project, AppHost, i64, i64)> {
    use app_core::conversations::ConversationSettings;
    use app_core::work::{TaskDetails, TeamDefinition, TeamRole, TeamVersion};

    let (p, mut host) = fixture()?;
    let first = host.settings.runtime.clients[0].clone();
    let removed = register_second(&mut host, &first.executable, Provider::Codex)?;
    let capability = host
        .settings
        .runtime
        .catalog
        .iter()
        .find(|entry| Some(&entry.model.account) == removed.account.as_ref())
        .context("The second fixture account has no model")?;
    let settings = ConversationSettings {
        model: capability.model.clone(),
        billing: Billing::Subscription,
        selection: ExecutionSelection::resolve(
            ExecutionPreferences::default(),
            &capability.model,
            "high".into(),
            "Fixture choice".into(),
            std::slice::from_ref(capability),
        )?,
        instructions: "Complete the request".into(),
        writes_workspace: true,
    };
    let team = host.store.create_work_team(TeamDefinition {
        name: "Removal test".into(),
        coordinator_role_id: "build".into(),
        roles: vec![TeamRole {
            id: "build".into(),
            name: "Builder".into(),
            settings,
        }],
    })?;
    let task = host.store.create_work_task(
        TaskDetails {
            title: "Pending work".into(),
            goal: "Keep removed accounts stopped".into(),
        },
        &p.workspace,
        TeamVersion {
            id: team.id,
            revision: team.revision,
        },
    )?;
    let (start, _) = host.store.prepare_work_job_start(
        task.id,
        "saved-before-removal",
        "build",
        "Complete the pending work",
    )?;
    let settings_path = p.root.path().join("settings.json");
    fs::rename(&settings_path, p.root.path().join("settings.saved"))?;
    fs::create_dir(&settings_path)?;
    assert!(remove(&mut host, &removed, Some(vec![])).is_err());
    assert!(p.root.path().join("account-removal.json").exists());
    // Failed persistence leaves the old runtime connection available until
    // dispatch retries the durable removal before admitting another execution.
    assert!(host
        .runtime
        .configuration()?
        .clients
        .iter()
        .any(|client| client.account == removed.account));
    Ok((p, host, task.id, start.job_id))
}

#[test]
fn failed_account_removal_blocks_work_start() -> Result<()> {
    let (_p, mut host, task, _) = failed_removal_with_pending_work()?;
    let result = host.dispatch(serde_json::from_value(json!({
        "op":"work",
        "request":{"action":"start_job","task_id":task,"request_id":"after-removal","role_id":"build","purpose":"Must not launch"}
    }))?);
    let active = host.conversations.active_count();
    host.dispatch(Request::Shutdown {})?;
    assert_eq!(
        active, 0,
        "Pending account removal admitted work: {result:?}"
    );
    if let Ok(value) = result {
        assert!(value["start"]["dispatch_error"].is_string(), "{value}");
    }
    Ok(())
}

#[test]
fn failed_account_removal_blocks_work_resume_but_allows_reads_and_interrupt() -> Result<()> {
    let (_p, mut host, _, job) = failed_removal_with_pending_work()?;
    let request = |action| {
        serde_json::from_value(json!({"op":"work","request":{"action":action,"job_id":job}}))
    };
    host.dispatch(request("read_job")?)?;
    assert_eq!(
        host.dispatch(request("interrupt_job")?)
            .unwrap_err()
            .to_string(),
        "This conversation is not running"
    );
    let result = host.dispatch(request("resume_job")?);
    let active = host.conversations.active_count();
    host.dispatch(Request::Shutdown {})?;
    assert_eq!(
        active, 0,
        "Pending account removal resumed work: {result:?}"
    );
    assert!(result.is_err());
    Ok(())
}

#[test]
fn account_removal_recovers_a_committed_intent_after_restart() -> Result<()> {
    let (p, mut host) = fixture()?;
    let first = host.settings.runtime.clients[0].clone();
    let second = register_second(&mut host, &first.executable, Provider::Codex)?;
    let profile = second.profile.clone().unwrap();
    host.set_account_credits(Provider::Codex, first.account.as_deref().unwrap(), true)?;
    host.set_account_credits(Provider::Codex, second.account.as_deref().unwrap(), true)?;
    // Force failure after the database commit, before settings/profile removal.
    let settings = p.root.path().join("settings.json");
    let backup = p.root.path().join("settings.saved");
    fs::rename(&settings, &backup)?;
    fs::create_dir(&settings)?;
    assert!(remove(&mut host, &second, Some(vec![])).is_err());
    assert!(p.root.path().join("account-removal.json").exists());
    assert!(profile.exists());
    assert!(host.dispatch(Request::Home { before: None }).is_err());
    fs::remove_dir(&settings)?;
    fs::rename(backup, settings)?;
    host.dispatch(Request::Shutdown {})?;
    drop(host);
    let host = AppHost::open(p.root.path())?;
    assert_eq!(host.settings.runtime.clients.len(), 1);
    assert!(host
        .settings
        .runtime
        .policy
        .allows_credits(Provider::Codex, first.account.as_deref().unwrap()));
    assert!(
        !host.settings.runtime.policy.account_credits[&Provider::Codex]
            .contains_key(second.account.as_deref().unwrap())
    );
    assert!(!profile.exists());
    assert!(!p.root.path().join("account-removal.json").exists());
    Ok(())
}

#[test]
fn account_removal_keeps_unconfirmed_owners_after_restart() -> Result<()> {
    let (p, mut host) = fixture()?;
    let first = host.settings.runtime.clients[0].clone();
    // A process that left the run's group keeps using the workspace, so the
    // stop cannot be confirmed without the user.
    let survivor = p.root.path().join("survivor.pid");
    command(
        &p,
        &host,
        &format!(
            "import subprocess\n\
             s=subprocess.Popen(['/bin/sleep','60'],start_new_session=True,\
             stdin=subprocess.DEVNULL,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)\n\
             open({:?},'w').write(str(s.pid))",
            survivor.display().to_string()
        ),
    )?;
    let plan = p.root.path().join("codex/workflow.json");
    let mut payload: Value = serde_json::from_slice(&fs::read(&plan)?)?;
    // The platform runs this command without a host prompt and then waits.
    payload["preapproved"] = json!(true);
    payload["detach"] = json!(false);
    payload["wait_before_complete"] = json!(true);
    fs::write(plan, serde_json::to_vec(&payload)?)?;
    run(&mut host)?;
    wait(&host, |_| p.root.path().join("codex/turn-ready").exists())?;
    p.mode(FixtureProvider::Codex, "unclean")?;
    let release = p.root.path().join("codex/turn-release");
    let writer = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(100));
        fs::write(release, "release").unwrap();
    });
    host.dispatch(Request::Shutdown {})?;
    writer.join().unwrap();
    drop(host);
    let mut host = AppHost::open(p.root.path())?;
    assert!(!host.runtime.has_active_work());
    assert!(remove(&mut host, &first, None).is_err());
    assert!(remove(&mut host, &first, Some(vec![])).is_err());
    assert_eq!(host.settings.runtime.clients.len(), 1);
    let pid: i32 = fs::read_to_string(survivor)?.parse()?;
    // SAFETY: the PID belongs to the sleep this test started and still owns.
    unsafe { libc::kill(pid, libc::SIGKILL) };
    Ok(())
}

#[test]
fn account_removal_cleans_a_failed_registration_without_discovery() -> Result<()> {
    let p = Project::try_new()?;
    let fixture = p.fixture(FixtureProvider::Codex)?;
    fs::write(fixture.executable.parent().unwrap().join("login-fails"), "")?;
    let mut host = AppHost::open(p.root.path())?;
    host.dispatch(Request::BeginAccountLogin {
        provider: Provider::Codex,
        label: "Pending".into(),
        executable: Some(fixture.executable.clone()),
        profile: None,
    })?;
    assert_eq!(
        connection_result(&mut host)?["connection"]["stage"],
        "failed"
    );
    let pending = host.settings.runtime.clients[0].clone();
    assert!(pending.account.is_none());
    rename(&mut host, &pending, "Retry later")?;
    assert_eq!(remove(&mut host, &pending, None)?["uses"], json!([]));
    remove(&mut host, &pending, Some(vec![]))?;
    assert!(host.settings.runtime.clients.is_empty());
    assert!(!pending.profile.unwrap().exists());
    assert!(!fixture
        .executable
        .parent()
        .unwrap()
        .join("account-turns")
        .exists());
    Ok(())
}

#[test]
fn account_removal_rejects_external_and_replaced_profile_roots() -> Result<()> {
    let (p, mut host) = fixture()?;
    let first = host.settings.runtime.clients[0].clone();
    let mut second = register_second(&mut host, &first.executable, Provider::Codex)?;
    let profile = second.profile.clone().unwrap();
    let original = fs::read(p.root.path().join("settings.json"))?;
    fs::remove_dir_all(&profile)?;
    std::os::unix::fs::symlink(&p.workspace, &profile)?;
    assert!(remove(&mut host, &second, Some(vec![])).is_err());
    assert_eq!(fs::read(p.root.path().join("settings.json"))?, original);
    fs::remove_file(profile)?;
    second.profile = Some(p.workspace.clone());
    host.settings.runtime.clients[1] = second.clone();
    assert!(remove(&mut host, &second, Some(vec![])).is_err());
    assert!(p.workspace.is_dir());
    Ok(())
}

#[test]
fn account_credits_isolate_settings_catalog_and_new_registrations() -> Result<()> {
    for (provider, fixture_provider) in [
        (Provider::Codex, FixtureProvider::Codex),
        (Provider::Claude, FixtureProvider::Claude),
    ] {
        let p = Project::try_new()?;
        let fixture = p.fixture(fixture_provider)?;
        if provider == Provider::Claude {
            fs::write(
                fixture.executable.parent().unwrap().join("mode"),
                "fast-enabled",
            )?;
        }
        let mut host = AppHost::open(p.root.path())?;
        host.connect(
            Client::new(provider, fixture.executable.clone()),
            Some(&p.workspace),
            73.,
            &BTreeMap::new(),
        )?;
        let first = host.settings.runtime.clients[0].clone();
        let first_id = first.account.as_deref().unwrap();
        host.set_account_credits(provider, first_id, true)?;
        let granted_catalog = host.settings.runtime.catalog.clone();
        host.connect(
            Client::new(provider, fixture.executable.clone()),
            Some(&p.workspace),
            73.,
            &BTreeMap::new(),
        )?;
        assert_eq!(host.settings.runtime.catalog, granted_catalog);
        let second = register_second(&mut host, &fixture.executable, provider)?;
        let second_id = second.account.as_deref().unwrap();
        assert!(host
            .settings
            .runtime
            .policy
            .allows_credits(provider, first_id));
        assert!(!host
            .settings
            .runtime
            .policy
            .allows_credits(provider, second_id));
        let first_catalog: Vec<_> = host
            .settings
            .runtime
            .catalog
            .iter()
            .filter(|c| c.model.account == first_id)
            .cloned()
            .collect();
        let models = host.settings.runtime.policy.models.clone();
        host.set_account_credits(provider, second_id, true)?;
        assert_eq!(
            host.settings
                .runtime
                .catalog
                .iter()
                .filter(|c| c.model.account == first_id)
                .cloned()
                .collect::<Vec<_>>(),
            first_catalog
        );
        let second_catalog: Vec<_> = host
            .settings
            .runtime
            .catalog
            .iter()
            .filter(|c| c.model.account == second_id)
            .cloned()
            .collect();
        host.settings.runtime.clients[0].executable = p.root.path().join("offline-cli");
        host.set_account_credits(provider, first_id, false)?;
        assert!(!host
            .settings
            .runtime
            .policy
            .allows_credits(provider, first_id));
        assert!(host
            .settings
            .runtime
            .policy
            .allows_credits(provider, second_id));
        assert_eq!(
            host.settings
                .runtime
                .catalog
                .iter()
                .filter(|c| c.model.account == second_id)
                .cloned()
                .collect::<Vec<_>>(),
            second_catalog
        );
        assert_eq!(host.settings.runtime.policy.models, models);
        let saved = fs::read(p.root.path().join("settings.json"))?;
        for account in ["", "unknown", first_id] {
            assert!(host.set_account_credits(provider, account, true).is_err());
        }
        assert_eq!(fs::read(p.root.path().join("settings.json"))?, saved);
        host.dispatch(Request::Shutdown {})?;
        drop(host);
        let mut host = AppHost::open(p.root.path())?;
        assert!(!host
            .settings
            .runtime
            .policy
            .allows_credits(provider, first_id));
        assert!(host
            .settings
            .runtime
            .policy
            .allows_credits(provider, second_id));
        remove(&mut host, &second, Some(vec![]))?;
        assert!(!host.settings.runtime.policy.account_credits[&provider].contains_key(second_id));
        let second = register_second(&mut host, &fixture.executable, provider)?;
        assert_eq!(second.account.as_deref(), Some(second_id));
        assert!(!host
            .settings
            .runtime
            .policy
            .allows_credits(provider, second_id));
        assert!(!fixture
            .executable
            .parent()
            .unwrap()
            .join("account-turns")
            .exists());
    }
    Ok(())
}

#[test]
fn credit_refresh_saves_connection_evidence_only_for_the_verified_account() -> Result<()> {
    let (p, mut host) = fixture()?;
    let first = host.settings.runtime.clients[0].clone();
    let account = first.account.as_deref().unwrap();
    let second = register_second(&mut host, &first.executable, first.provider)?;
    let second_before = serde_json::to_value(&second)?;
    p.mode(FixtureProvider::Codex, "version-0.153.4")?;
    let refreshed = host.set_account_credits(first.provider, account, true)?;
    let clients = refreshed["clients"].as_array().unwrap();
    let verified = clients.iter().find(|c| c["account"] == account).unwrap();
    assert_eq!(verified["cli_version"], "0.153.4");
    assert_eq!(verified["compatibility"]["status"], "capabilities_verified");
    assert_eq!(
        clients.iter().find(|c| c["account"] != account).unwrap(),
        &second_before
    );
    let path = p.root.path().join("settings.json");
    let saved = fs::read(&path)?;
    let settings: Value = serde_json::from_slice(&saved)?;
    assert_eq!(settings["runtime"]["clients"], refreshed["clients"]);

    p.mode(FixtureProvider::Codex, "missing-resume-model")?;
    assert!(host
        .set_account_credits(first.provider, account, true)
        .is_err());
    assert_eq!(fs::read(&path)?, saved);
    assert_eq!(host.home(None)?["clients"], refreshed["clients"]);
    // Revocation works without discovery and retains the last successful result.
    let revoked = host.set_account_credits(first.provider, account, false)?;
    assert_eq!(revoked["clients"], refreshed["clients"]);
    Ok(())
}

#[test]
fn legacy_provider_credits_migrate_once_to_existing_accounts() -> Result<()> {
    for (provider, fixture_provider, field) in [
        (
            Provider::Codex,
            FixtureProvider::Codex,
            "allow_codex_credits",
        ),
        (
            Provider::Claude,
            FixtureProvider::Claude,
            "allow_claude_credits",
        ),
        (
            Provider::Antigravity,
            FixtureProvider::Antigravity,
            "allow_antigravity_credits",
        ),
    ] {
        for allowed in [false, true] {
            let p = Project::try_new()?;
            let fixture = p.fixture(fixture_provider)?;
            let mut host = AppHost::open(p.root.path())?;
            host.connect(
                Client::new(provider, fixture.executable.clone()),
                Some(&p.workspace),
                73.,
                &BTreeMap::new(),
            )?;
            if provider != Provider::Antigravity {
                register_second(&mut host, &fixture.executable, provider)?;
            }
            let accounts: Vec<_> = host
                .settings
                .runtime
                .clients
                .iter()
                .map(|c| c.account.clone().unwrap())
                .collect();
            host.dispatch(Request::Shutdown {})?;
            drop(host);
            let path = p.root.path().join("settings.json");
            let mut saved: Value = serde_json::from_slice(&fs::read(&path)?)?;
            saved["runtime"]["policy"]
                .as_object_mut()
                .unwrap()
                .remove("account_credits");
            saved["runtime"]["policy"][field] = json!(allowed);
            // Historical unbound connections recover identity from the catalog.
            if provider == Provider::Antigravity {
                saved["runtime"]["clients"][0]
                    .as_object_mut()
                    .unwrap()
                    .remove("account");
            }
            // Catalog/model leftovers alone do not register an account or grant spending.
            let mut orphan = saved["runtime"]["policy"]["models"][0].clone();
            orphan["model"]["account"] = json!("future-account");
            saved["runtime"]["policy"]["models"]
                .as_array_mut()
                .unwrap()
                .push(orphan);
            let models: Vec<ModelPolicy> =
                serde_json::from_value(saved["runtime"]["policy"]["models"].clone())?;
            fs::write(&path, serde_json::to_vec(&saved)?)?;
            let mut host = AppHost::open(p.root.path())?;
            for account in &accounts {
                assert_eq!(
                    host.settings
                        .runtime
                        .policy
                        .allows_credits(provider, account),
                    allowed
                );
            }
            assert_eq!(host.settings.runtime.policy.models, models);
            assert!(!host
                .settings
                .runtime
                .policy
                .allows_credits(provider, "future-account"));
            let migrated: Value = serde_json::from_slice(&fs::read(&path)?)?;
            assert!(migrated["runtime"]["policy"].get(field).is_none());
            assert!(migrated["runtime"]["policy"]["account_credits"].is_object());
            host.dispatch(Request::Shutdown {})?;
            drop(host);
            // If old fields coexist with the new format, explicit account values win.
            let mut mixed = migrated;
            mixed["runtime"]["policy"][field] = json!(!allowed);
            fs::write(&path, serde_json::to_vec(&mixed)?)?;
            let host = AppHost::open(p.root.path())?;
            for account in &accounts {
                assert_eq!(
                    host.settings
                        .runtime
                        .policy
                        .allows_credits(provider, account),
                    allowed
                );
            }
            assert_eq!(host.settings.runtime.policy.models, models);
        }
    }
    Ok(())
}

#[test]
fn credit_requests_require_an_explicit_account() {
    for value in [
        json!({"op":"set_account_credits", "provider":"codex", "allowed":true}),
        json!({"op":"set_account_credits", "provider":"codex", "account":null, "allowed":true}),
        json!({"op":"set_provider_credits", "provider":"codex", "allowed":true}),
        json!({"op":"set_claude_credits", "allowed":true}),
    ] {
        assert!(serde_json::from_value::<Request>(value).is_err());
    }
}

#[test]
fn retired_gemini_keys_are_not_migrated_or_granted_credit_permission() -> Result<()> {
    let p = Project::try_new()?;
    let fixture = p.fixture(FixtureProvider::Antigravity)?;
    let mut host = AppHost::open(p.root.path())?;
    host.connect(
        Client::new(Provider::Antigravity, fixture.executable),
        Some(&p.workspace),
        90.,
        &BTreeMap::new(),
    )?;
    let account = host.settings.runtime.clients[0].account.clone().unwrap();
    let path = p.root.path().join("settings.json");
    host.dispatch(Request::Shutdown {})?;
    drop(host);
    let saved: Value = serde_json::from_slice(&fs::read(&path)?)?;
    assert_eq!(saved["runtime"]["clients"][0]["provider"], "antigravity");
    let mut legacy = saved.clone();
    legacy["runtime"]["policy"]
        .as_object_mut()
        .unwrap()
        .remove("account_credits");
    legacy["runtime"]["policy"]["allow_gemini_credits"] = json!(true);
    fs::write(&path, serde_json::to_vec(&legacy)?)?;
    let mut host = AppHost::open(p.root.path())?;
    // Unknown Policy fields are ignored; missing account opt-ins default to false.
    assert!(!host
        .settings
        .runtime
        .policy
        .allows_credits(Provider::Antigravity, &account));
    host.dispatch(Request::Shutdown {})?;
    drop(host);
    for old_client in [true, false] {
        let mut legacy = saved.clone();
        if old_client {
            legacy["runtime"]["clients"][0]["provider"] = json!("gemini");
        } else {
            legacy["runtime"]["policy"]["account_credits"] =
                json!({"gemini": {account.clone(): true}});
        }
        let bytes = serde_json::to_vec(&legacy)?;
        fs::write(&path, &bytes)?;
        let error = AppHost::open(p.root.path())
            .err()
            .expect("retired enum key must be rejected");
        let response = crate::bridge::failure_response(&error);
        let message = response["error"].as_str().unwrap();
        assert!(message.contains("unknown variant `gemini`"), "{message}");
        assert!(
            message.contains(&path.canonicalize()?.display().to_string()),
            "{message}"
        );
        assert_eq!(fs::read(&path)?, bytes);
    }
    Ok(())
}
