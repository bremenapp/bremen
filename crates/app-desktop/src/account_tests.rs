use super::*;
use app_core::RoleBinding;
use app_core::{Preference, RoleFunction};

fn register_second(host: &mut AppHost, executable: &Path, provider: Provider) -> Result<Client> {
    let accounts = host.directory.join("accounts");
    fs::create_dir_all(&accounts)?;
    let profile = tempfile::Builder::new()
        .prefix("saved-account-")
        .tempdir_in(&accounts)?
        .keep();
    fs::write(profile.join("fixture-account"), "second@example.test")?;
    let mut client = Client::new(provider, executable.into());
    client.profile = Some(profile);
    client.label = Some("Work".into());
    host.connect(client.clone(), None, 90., &BTreeMap::new())?;
    Ok(host
        .settings
        .runtime
        .clients
        .iter()
        .find(|saved| saved.profile == client.profile)
        .unwrap()
        .clone())
}

// Simulate a label saved by an older app while metadata is in flight. No label
// mutation is exposed through the Native request enum.
fn rename(host: &mut AppHost, client: &Client, label: &str) -> Result<Value> {
    let mut next = host.settings.clone();
    let saved = next
        .runtime
        .clients
        .iter_mut()
        .find(|saved| {
            saved.provider == client.provider
                && saved.account == client.account
                && saved.profile == client.profile
        })
        .unwrap();
    saved.label = Some(label.trim().into());
    host.save_settings(&next)?;
    host.sync_account_labels(&next)?;
    host.replace_settings(next)?;
    host.home(None)
}

pub(super) fn remove(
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

#[test]
fn completed_cli_checks_preserve_account_renames() -> Result<()> {
    use crate::cli_checks::{Observation, Recovery};

    for required_error in [None, Some("Required settings check failed".to_owned())] {
        let (p, mut host) = fixture()?;
        host.cli_checks.stop();
        let mut checked = host.settings.runtime.clients[0].clone();
        let discovery = checked.discover(&mut host.store, &p.workspace)?;
        rename(&mut host, &checked, "Renamed during verification")?;
        match &required_error {
            Some(reason) => checked.reject_connection(&anyhow::anyhow!(reason.clone()))?,
            None => checked.accept_discovery(&discovery)?,
        }
        let mut row = Observation::new(Recovery::client(&checked), required_error.clone());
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
        let mut row = Observation::new(Recovery::client(&stale), None);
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
    // With the other account as the default, the roles set to this one below
    // are fixed to it and lose their model when it goes.
    host.dispatch(Request::SetDefaultAccount {
        confirmed_missing: None,
        provider: "openai".into(),
        account: second_model.account.clone(),
    })?;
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
    )?;
    let before_settings = serde_json::to_value(&host.settings)?;
    let before_roles = serde_json::to_value(host.store.roles()?)?;
    let before_teams = serde_json::to_value(host.store.saved_crews()?)?;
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
        .account_uses("openai", &first_model.account, None)?
        .is_empty());
    // The task's team follows the default, now the other account; its stored
    // revision is unchanged.
    let mut followed = pinned;
    for role in &mut followed.config.roles {
        if let Some(Preference::Fixed(model)) = role.execution.model.as_mut() {
            if model.account == first_model.account {
                model.account.clone_from(&second_model.account);
            }
        }
    }
    assert_eq!(host.store.crew_revision(p.task.crew.unwrap())?, followed);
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
    let rebuilt = host
        .store
        .update_crew_roles(cleared.reference, &bindings, None)?;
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
        ("account_remove_preview".into(), preview),
        ("account_removed".into(), removed),
        ("account_history".into(), history),
        ("account_cleared_crew".into(), rebuilt.display_value()?),
        (
            "account_running_error".into(),
            json!({"ok": false, "error": running_error}),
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
        rename(&mut host, &second, "Renamed")?;
        assert_eq!(remove(&mut host, &second, None)?["uses"], json!([]));
        assert!(
            remove(&mut host, &second, Some(vec![]))?["home"]["connection_checks"][0].is_null()
        );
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
        let errors = host.store.purge_expired_tasks()?;
        assert!(errors.is_empty(), "{errors:?}");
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

#[test]
fn account_removal_recovers_a_committed_intent_after_restart() -> Result<()> {
    let (p, mut host) = fixture()?;
    let first = host.settings.runtime.clients[0].clone();
    let second = register_second(&mut host, &first.executable, Provider::Codex)?;
    let profile = second.profile.clone().unwrap();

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

    assert!(!profile.exists());
    assert!(!p.root.path().join("account-removal.json").exists());
    Ok(())
}

#[test]
fn account_removal_keeps_unconfirmed_owners_after_restart() -> Result<()> {
    let (p, mut host) = chat_fixture()?;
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
fn account_removal_cleans_a_saved_pending_registration_without_discovery() -> Result<()> {
    let p = Project::try_new()?;
    let mut host = AppHost::open(p.root.path())?;
    let accounts = host.directory.join("accounts");
    fs::create_dir_all(&accounts)?;
    let profile = tempfile::Builder::new()
        .prefix("pending-")
        .tempdir_in(accounts)?
        .keep();
    let mut pending = Client::new(Provider::Codex, p.root.path().join("must-not-launch"));
    pending.profile = Some(profile.clone());
    pending.label = Some("Pending".into());
    let mut next = host.settings.clone();
    next.runtime.clients.push(pending.clone());
    host.save_settings(&next)?;
    host.replace_settings(next)?;
    assert_eq!(remove(&mut host, &pending, None)?["uses"], json!([]));
    remove(&mut host, &pending, Some(vec![]))?;
    assert!(host.settings.runtime.clients.is_empty());
    assert!(!profile.exists());
    Ok(())
}

#[test]
fn account_removal_waits_for_its_usage_read() -> Result<()> {
    let p = Project::try_new()?;
    let fixture = p.fixture(FixtureProvider::Claude)?;
    let mut host = AppHost::open(p.root.path())?;
    host.connect(
        Client::new(Provider::Claude, fixture.executable),
        Some(&p.workspace),
        73.,
        &BTreeMap::new(),
    )?;
    let client = host.settings.runtime.clients[0].clone();
    let account = client.account.clone().unwrap();
    // The read holds until the fixture is released.
    p.mode(FixtureProvider::Claude, "usage-timeout")?;
    host.dispatch(Request::RefreshUsage {
        provider: "anthropic".into(),
        account,
    })?;
    // Removing now would let the read save the account's usage again.
    assert!(remove(&mut host, &client, Some(vec![])).is_err());
    fs::write(p.root.path().join("claude/usage-release"), "")?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while !host.usage_refresh.running().is_empty() {
        ensure!(
            std::time::Instant::now() < deadline,
            "the usage read did not finish"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    remove(&mut host, &client, Some(vec![]))?;
    assert!(host.settings.runtime.clients.is_empty());
    assert!(host.store.usage_windows()?.is_empty());
    assert!(host.usage_refresh.failures().is_empty());
    Ok(())
}

#[test]
fn add_account_signs_a_new_profile_in_and_make_default_moves_only_the_default() -> Result<()> {
    let (_p, mut host) = fixture()?;
    let first = host.settings.runtime.clients[0].clone();
    let first_account = first.account.clone().unwrap();
    let root = first.executable.parent().unwrap().to_owned();
    // The fixture CLI's login signs its profile in as this account.
    fs::write(root.join("login-account"), "second@example.test")?;
    let home = host.dispatch(Request::Home { before: None })?;
    assert_eq!(home["default_accounts"]["openai"], first_account.as_str());

    let home = host.dispatch(Request::AddAccount {
        provider: Provider::Codex,
    })?;
    assert_eq!(home["sign_in"]["running"], true);
    let home = super::until(&mut host, |host, _| {
        !host.sign_in.busy()
            && !host.connection.busy()
            && host.settings.runtime.clients.len() == 2
            && host.settings.runtime.clients[1].account.is_some()
    })?;
    let second = host.settings.runtime.clients[1].clone();
    assert_eq!(second.account.as_deref(), Some("second@example.test"));
    let profile = second.profile.clone().unwrap();
    assert_eq!(
        profile.parent(),
        Some(host.directory.join("accounts").as_path())
    );
    assert_eq!(
        fs::read_to_string(root.join("login-profile"))?,
        profile.display().to_string()
    );
    // A new account does not take the default.
    assert_eq!(home["default_accounts"]["openai"], first_account.as_str());

    let catalog = host.settings.runtime.catalog.clone();
    host.settings
        .runtime
        .catalog
        .retain(|c| c.model.account == first_account);
    let warning = host.dispatch(Request::SetDefaultAccount {
        provider: "openai".into(),
        account: "second@example.test".into(),
        confirmed_missing: None,
    })?;
    assert!(!warning["missing_models"].as_array().unwrap().is_empty());
    assert_eq!(host.store.default_accounts()?["openai"], first_account);
    let change = |confirmed_missing| Request::SetDefaultAccount {
        provider: "openai".into(),
        account: "second@example.test".into(),
        confirmed_missing,
    };
    assert_eq!(host.dispatch(change(Some(vec!["stale".into()])))?, warning);
    assert_eq!(host.store.default_accounts()?["openai"], first_account);
    let confirmed = serde_json::from_value(warning["missing_models"].clone())?;
    host.dispatch(change(Some(confirmed)))?;
    assert_eq!(
        host.store.default_accounts()?["openai"],
        "second@example.test"
    );
    host.settings.runtime.catalog = catalog;
    host.dispatch(Request::SetDefaultAccount {
        provider: "openai".into(),
        account: first_account.clone(),
        confirmed_missing: None,
    })?;

    // Make default changes the default, and only to a connected account.
    assert!(host
        .dispatch(Request::SetDefaultAccount {
            confirmed_missing: None,
            provider: "openai".into(),
            account: "missing@example.test".into(),
        })
        .is_err());
    let home = host.dispatch(Request::SetDefaultAccount {
        confirmed_missing: None,
        provider: "openai".into(),
        account: "second@example.test".into(),
    })?;
    assert_eq!(home["default_accounts"]["openai"], "second@example.test");

    // The fixture's roles follow the default, so they run on it now.
    let accounts = |host: &AppHost| -> Result<Vec<String>> {
        Ok(host
            .store
            .roles()?
            .into_iter()
            .filter_map(|r| r.definition.model.map(|m| m.account))
            .collect())
    };
    assert!(accounts(&host)?.iter().all(|a| a == "second@example.test"));

    // Removing the default hands it to the account that remains; the roles
    // that follow it are not among the uses and keep their model.
    let uses = remove(&mut host, &second, None)?["uses"].clone();
    assert_eq!(uses, json!([]));
    let home = remove(&mut host, &second, Some(vec![]))?["home"].clone();
    assert_eq!(home["default_accounts"]["openai"], first_account.as_str());
    let after = accounts(&host)?;
    assert!(!after.is_empty() && after.iter().all(|a| *a == first_account));
    assert!(!profile.exists());
    Ok(())
}
