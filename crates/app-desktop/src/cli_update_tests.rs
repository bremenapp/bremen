use super::*;
use crate::cli_updates::{HealthStatus, Recovery};

fn until(host: &mut AppHost, ready: impl Fn(&Value) -> bool) -> Result<Value> {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let home = host.dispatch(Request::Home { before: None })?;
        if ready(&home) {
            return Ok(home);
        }
        ensure!(
            Instant::now() < deadline,
            "CLI maintenance did not finish: {home}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}
fn checked(host: &mut AppHost) -> Result<Value> {
    host.cli_checks.expire();
    host.dispatch(Request::CheckCliVersions {})?;
    until(host, |home| {
        home["cli_updates_blocked"].as_object().unwrap().is_empty()
    })
}
fn prepared(host: &mut AppHost, provider: Provider) -> Result<Value> {
    host.dispatch(Request::PrepareCliUpdate {
        provider,
        account: None,
        profile: None,
        executable: None,
    })
}
fn finished(host: &mut AppHost) -> Result<Value> {
    until(host, |home| {
        matches!(
            home["cli_update"]["stage"].as_str(),
            Some("connected" | "failed" | "cancelled")
        )
    })
}
fn provider_fixture(provider: FixtureProvider) -> Result<(Project, AppHost, PathBuf)> {
    let p = Project::try_new()?;
    let peer = p.fixture(provider)?;
    let mut host = AppHost::open(p.root.path())?;
    let kind = match provider {
        FixtureProvider::Codex => Provider::Codex,
        FixtureProvider::Claude => Provider::Claude,
        FixtureProvider::Antigravity => Provider::Antigravity,
    };
    host.dispatch(Request::Connect {
        client: Client::new(kind, peer.executable.clone()),
        workspace: None,
        max_percent: 73.0,
        limits: BTreeMap::new(),
    })?;
    Ok((p, host, peer.executable))
}

// The same real host responses are decoded by the Swift contract executable.
pub(super) fn contract_replies() -> Result<Value> {
    let mut replies = vec![];
    for (provider, kind, old, command) in [
        (
            FixtureProvider::Codex,
            Provider::Codex,
            "0.9.0",
            "codex update",
        ),
        (
            FixtureProvider::Claude,
            Provider::Claude,
            "2.0.0",
            "claude update",
        ),
        (
            FixtureProvider::Antigravity,
            Provider::Antigravity,
            "1.0.0",
            "agy update",
        ),
    ] {
        let (p, mut host, executable) = provider_fixture(provider)?;
        let policy = serde_json::to_value(&host.settings.runtime.policy)?;
        let client = host.settings.runtime.clients[0].clone();
        p.mode(provider, &format!("version-{old}"))?;
        let detected = checked(&mut host)?;
        assert_eq!(detected["cli_health"][0]["status"], "update_available");
        assert_eq!(detected["cli_health"][0]["cli_version"], old);
        let plan = prepared(&mut host, kind)?;
        assert_eq!(plan["recovery"]["command"], command);
        assert_eq!(plan["recovery"]["executable"], executable.to_str().unwrap());
        assert!(plan["blocked_reason"].is_null());
        assert!(!executable
            .parent()
            .unwrap()
            .join("update-invocations")
            .exists());
        assert!(host
            .dispatch(Request::ConfirmCliUpdate {
                confirmation: "unconfirmed".into()
            })
            .is_err());
        let updating = host.dispatch(Request::ConfirmCliUpdate {
            confirmation: plan["confirmation"].as_str().unwrap().into(),
        })?;
        assert_eq!(updating["cli_update"]["stage"], "updating");
        let done = finished(&mut host)?;
        assert_eq!(done["cli_update"]["stage"], "connected", "{done}");
        assert_eq!(done["cli_update"]["exit_code"], 0);
        assert_eq!(done["connection"]["stage"], "connected");
        assert!(done["cli_update"]["output"]
            .as_str()
            .unwrap()
            .contains("Update complete."));
        assert!(done["cli_update"]["output"]
            .as_str()
            .unwrap()
            .contains("Updater stderr."));
        assert_eq!(host.settings.runtime.clients[0].account, client.account);
        assert_eq!(host.settings.runtime.clients[0].profile, client.profile);
        assert_eq!(serde_json::to_value(&host.settings.runtime.policy)?, policy);
        assert_eq!(
            fs::read_to_string(executable.parent().unwrap().join("update-invocations"))?,
            "update\n"
        );
        assert!(host
            .dispatch(Request::ConfirmCliUpdate {
                confirmation: plan["confirmation"].as_str().unwrap().into()
            })
            .is_err());
        replies
            .push(json!({"detected": detected, "plan": plan, "updating": updating, "done": done}));
    }
    Ok(json!(replies))
}

#[test]
fn cli_updates_confirm_reconnect_and_preserve_accounts_for_all_providers() -> Result<()> {
    contract_replies()?;
    Ok(())
}

#[test]
fn cli_health_checks_run_at_start_and_after_a_day_not_on_home_reads() -> Result<()> {
    let (p, host, executable) = provider_fixture(FixtureProvider::Codex)?;
    drop(host);
    let reads = executable.parent().unwrap().join("version-reads");
    let before = fs::read_to_string(&reads)?.lines().count();
    let mut host = AppHost::open(p.root.path())?;
    until(&mut host, |h| {
        !h["cli_health"].as_array().unwrap().is_empty()
    })?;
    let after = fs::read_to_string(&reads)?.lines().count();
    assert_eq!(after, before + 1);
    for _ in 0..4 {
        host.dispatch(Request::Home { before: None })?;
        host.dispatch(Request::CheckCliVersions {})?;
    }
    assert_eq!(fs::read_to_string(&reads)?.lines().count(), after);
    checked(&mut host)?;
    assert_eq!(fs::read_to_string(&reads)?.lines().count(), after + 1);
    p.mode(FixtureProvider::Codex, "version-99.0.0")?;
    let unknown = checked(&mut host)?;
    assert_eq!(unknown["cli_health"][0]["status"], "unverified_version");
    p.mode(FixtureProvider::Codex, "missing-resume-model")?;
    // Clearing accepted evidence makes the check run instead of using a saved
    // successful check of the same version.
    host.settings.runtime.clients[0].compatibility = None;
    let failed = checked(&mut host)?;
    assert_eq!(failed["cli_health"][0]["status"], "required_check_failed");
    assert!(failed["cli_health"][0]["required_error"]
        .as_str()
        .unwrap()
        .contains("explicit model selection on thread resume"));
    fs::remove_file(&executable)?;
    let missing = checked(&mut host)?;
    assert_eq!(missing["cli_health"][0]["status"], "missing");
    let plan = prepared(&mut host, Provider::Codex)?;
    assert!(plan["blocked_reason"].is_string());
    assert!(plan["recovery"]["installation_url"]
        .as_str()
        .unwrap()
        .starts_with("https://"));
    assert!(host
        .dispatch(Request::ConfirmCliUpdate {
            confirmation: plan["confirmation"].as_str().unwrap().into()
        })
        .is_err());
    Ok(())
}

#[test]
fn cli_health_preserves_account_mismatch_from_checks_and_reconnection() -> Result<()> {
    let (p, mut host, executable) = provider_fixture(FixtureProvider::Codex)?;
    let client = host.settings.runtime.clients[0].clone();
    p.mode(FixtureProvider::Codex, "version-0.159.0")?;
    fs::write(
        executable.parent().unwrap().join("fixture-account"),
        "different-account",
    )?;
    let failed = checked(&mut host)?;
    let health = &failed["cli_health"][0];
    assert_eq!(health["cli_version"], "0.159.0");
    assert_eq!(health["status"], "required_check_failed");
    assert!(health["required_error"]
        .as_str()
        .unwrap()
        .contains("signed-in account differs"));
    assert_eq!(health["recovery"]["account"], json!(client.account));
    assert_eq!(health["recovery"]["command"], "codex update");

    // The explicit connection path records the same plain account-check error.
    host.cli_checks.rows.clear();
    host.dispatch(Request::BeginConnection {
        provider: Provider::Codex,
        account: client.account.clone(),
        executable: None,
        workspace: None,
        max_percent: 73.,
        limits: BTreeMap::new(),
    })?;
    let rechecked = until(&mut host, |home| home["connection"]["stage"] == "failed")?;
    assert_eq!(
        rechecked["cli_health"][0]["status"],
        "required_check_failed"
    );
    assert_eq!(
        rechecked["cli_health"][0]["required_error"],
        rechecked["connection"]["error"]
    );
    assert_eq!(
        rechecked["cli_health"][0]["recovery"]["account"],
        json!(client.account)
    );
    assert_eq!(host.settings.runtime.clients[0].account, client.account);
    assert_eq!(
        host.settings.runtime.clients[0].cli_version,
        client.cli_version
    );
    assert!(!executable.parent().unwrap().join("account-turns").exists());
    Ok(())
}

#[test]
fn cli_health_preserves_missing_profile_failure() -> Result<()> {
    let (p, mut host, _executable) = provider_fixture(FixtureProvider::Codex)?;
    let profile = p.root.path().join("missing-profile");
    host.settings.runtime.clients[0].profile = Some(profile.clone());
    host.settings.runtime.clients[0].compatibility = None;
    let failed = checked(&mut host)?;
    assert_eq!(failed["cli_health"][0]["status"], "required_check_failed");
    assert_eq!(
        failed["cli_health"][0]["required_error"],
        "The account profile folder was not found"
    );
    assert_eq!(
        failed["cli_health"][0]["recovery"]["profile"],
        profile.to_str().unwrap()
    );
    Ok(())
}

#[test]
fn cli_health_keeps_previous_observation_when_local_data_cannot_open() -> Result<()> {
    let (p, mut host, _executable) = provider_fixture(FixtureProvider::Codex)?;
    checked(&mut host)?;
    let previous = host.cli_checks.rows[0].clone();
    let client = host.settings.runtime.clients[0].clone();
    p.mode(FixtureProvider::Codex, "version-0.159.0")?;
    let unavailable = tempfile::tempdir()?;
    fs::create_dir(unavailable.path().join("tasks.sqlite"))?;
    let mut checks = crate::cli_updates::Checks::default();
    checks.record(previous.clone());
    checks.start(
        vec![(client, false)],
        unavailable.path().to_path_buf(),
        None,
    );
    let deadline = Instant::now() + Duration::from_secs(60);
    while checks.busy() {
        checks.finish();
        ensure!(Instant::now() < deadline, "CLI check did not finish");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(checks.rows.len(), 1);
    assert_eq!(
        serde_json::to_value(&checks.rows[0])?,
        serde_json::to_value(previous)?
    );
    Ok(())
}

#[test]
fn cli_update_failure_rechecks_and_exposes_output_without_replacing_policy() -> Result<()> {
    let (p, mut host, executable) = provider_fixture(FixtureProvider::Codex)?;
    checked(&mut host)?;
    fs::write(executable.parent().unwrap().join("update-mode"), "fail")?;
    let plan = prepared(&mut host, Provider::Codex)?;
    host.dispatch(Request::ConfirmCliUpdate {
        confirmation: plan["confirmation"].as_str().unwrap().into(),
    })?;
    let done = finished(&mut host)?;
    assert_eq!(done["cli_update"]["stage"], "failed");
    assert_eq!(done["cli_update"]["exit_code"], 7);
    assert_eq!(done["connection"]["stage"], "connected");
    assert!(done["cli_update"]["output"]
        .as_str()
        .unwrap()
        .contains("cannot update itself"));
    assert!(done["cli_update"]["recovery"]["manual_install_command"].is_string());
    p.mode(FixtureProvider::Codex, "missing-resume-model")?;
    let failure = host
        .dispatch(Request::VerifyCliConnection {
            provider: Provider::Codex,
            account: None,
        })
        .unwrap_err();
    let failure = crate::bridge::failure_response(&failure);
    assert_eq!(failure["cli_recovery"]["command"], "codex update");
    assert_eq!(
        failure["cli_recovery"]["executable"],
        executable.to_str().unwrap()
    );
    assert_eq!(failure["model_catalog"]["observed"], false);
    Ok(())
}

#[test]
fn cli_update_confirmation_rechecks_executable_and_running_work() -> Result<()> {
    let (p, mut host) = fixture()?;
    until(&mut host, |h| {
        h["cli_updates_blocked"].as_object().unwrap().is_empty()
    })?;
    let executable = host.settings.runtime.clients[0].executable.clone();
    let plan = prepared(&mut host, Provider::Codex)?;
    let mut text = fs::read_to_string(&executable)?;
    text.push_str("\n# installation changed\n");
    crate::test_support::fixture_cache::replace(&executable, &text)?;
    assert!(host
        .dispatch(Request::ConfirmCliUpdate {
            confirmation: plan["confirmation"].as_str().unwrap().into()
        })
        .unwrap_err()
        .to_string()
        .contains("changed after confirmation"));
    let plan = prepared(&mut host, Provider::Codex)?;
    command(&p, &host, "print('wait for approval')")?;
    run(&mut host)?;
    wait(&host, |s| s.pending.is_some())?;
    assert!(host.home(None)?["cli_updates_blocked"]["codex"].is_string());
    assert!(host
        .dispatch(Request::ConfirmCliUpdate {
            confirmation: plan["confirmation"].as_str().unwrap().into()
        })
        .is_err());
    assert!(!executable
        .parent()
        .unwrap()
        .join("update-invocations")
        .exists());
    let state = snapshot(&host)?;
    apply(
        &mut host,
        Action::Cancel {
            session: state.session,
            revision: state.revision,
            workflow_revision: Some(state.workflow_revision),
            owner: state.recovery,
        },
    )?;
    wait(&host, |s| !s.running)?;
    let plan = prepared(&mut host, Provider::Codex)?;
    fs::write(executable.parent().unwrap().join("update-mode"), "wait")?;
    host.dispatch(Request::ConfirmCliUpdate {
        confirmation: plan["confirmation"].as_str().unwrap().into(),
    })?;
    let state = snapshot(&host)?;
    let denied = apply(
        &mut host,
        Action::Message {
            session: state.session,
            message_id: "blocked-update".into(),
            text: "Do not start during update".into(),
            reply_to: None,
        },
    )
    .unwrap_err();
    assert!(denied.to_string().contains("CLI update and reconnection"));
    assert!(host
        .dispatch(Request::RefreshUsage {
            provider: "openai".into(),
            account: host.settings.runtime.clients[0].account.clone().unwrap()
        })
        .is_err());
    fs::write(executable.parent().unwrap().join("update-release"), "")?;
    assert_eq!(finished(&mut host)?["cli_update"]["stage"], "connected");
    // Reconnection preserves the view and releases the shared admission gate.
    assert!(host.view.is_some());
    assert!(host.home(None)?["cli_updates_blocked"]
        .as_object()
        .unwrap()
        .is_empty());
    Ok(())
}

#[test]
fn cli_update_cancellation_stops_child_writers_and_bounds_output() -> Result<()> {
    let (_p, mut host, executable) = provider_fixture(FixtureProvider::Codex)?;
    checked(&mut host)?;
    let root = executable.parent().unwrap();
    fs::write(root.join("update-mode"), "child")?;
    let plan = prepared(&mut host, Provider::Codex)?;
    host.dispatch(Request::ConfirmCliUpdate {
        confirmation: plan["confirmation"].as_str().unwrap().into(),
    })?;
    until(&mut host, |_| root.join("update-writes").exists())?;
    host.dispatch(Request::CancelCliUpdate {})?;
    assert_eq!(finished(&mut host)?["cli_update"]["stage"], "cancelled");
    let stopped = fs::read(root.join("update-writes"))?;
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(fs::read(root.join("update-writes"))?, stopped);
    assert!(!host.cli_update.busy());
    fs::write(root.join("update-mode"), "large")?;
    let plan = prepared(&mut host, Provider::Codex)?;
    host.dispatch(Request::ConfirmCliUpdate {
        confirmation: plan["confirmation"].as_str().unwrap().into(),
    })?;
    let done = finished(&mut host)?;
    assert_eq!(done["cli_update"]["output_truncated"], true);
    assert!(done["cli_update"]["output"].as_str().unwrap().len() <= 65536);
    assert_eq!(done["cli_update"]["stage"], "connected");
    Ok(())
}

#[test]
fn cli_health_does_not_order_prereleases_or_lexical_versions() {
    let target = std::env::current_exe().unwrap();
    let recovery = Recovery::new(Provider::Codex, None, None, Some(target));
    for (version, status) in [
        ("0.9.0", HealthStatus::UpdateAvailable),
        ("0.159.2-beta.1", HealthStatus::UnverifiedVersion),
        ("0.200.0", HealthStatus::UnverifiedVersion),
        ("0.159.2", HealthStatus::Tested),
    ] {
        assert_eq!(
            crate::cli_updates::Health::new(recovery.clone(), Some(version.into()), None).status,
            status
        );
    }
}

#[test]
fn cli_update_keeps_other_provider_tasks_and_views_running() -> Result<()> {
    let (p, mut host) = fixture()?;
    let claude = p.fixture(FixtureProvider::Claude)?;
    host.dispatch(Request::Connect {
        client: Client::new(Provider::Claude, claude.executable),
        workspace: None,
        max_percent: 90.,
        limits: BTreeMap::new(),
    })?;
    host.dispatch(Request::OpenTask { task_id: p.task.id })?;
    command(&p, &host, "print('keep this approval open')")?;
    run(&mut host)?;
    let pending = wait(&host, |s| s.pending.is_some())?;
    let plan = prepared(&mut host, Provider::Claude)?;
    assert!(plan["blocked_reason"].is_null(), "{plan}");
    host.dispatch(Request::ConfirmCliUpdate {
        confirmation: plan["confirmation"].as_str().unwrap().into(),
    })?;
    assert_eq!(finished(&mut host)?["cli_update"]["stage"], "connected");
    let current = snapshot(&host)?;
    assert!(current.running);
    assert_eq!(current.session, pending.session);
    assert_eq!(current.pending.unwrap().id, pending.pending.unwrap().id);
    apply(
        &mut host,
        Action::Cancel {
            session: current.session,
            revision: current.revision,
            workflow_revision: Some(current.workflow_revision),
            owner: current.recovery,
        },
    )?;
    wait(&host, |s| !s.running)?;
    Ok(())
}

#[test]
fn cli_update_rejects_a_retargeted_launcher_after_confirmation() -> Result<()> {
    use std::os::unix::fs::symlink;
    let (_p, mut host, executable) = provider_fixture(FixtureProvider::Codex)?;
    checked(&mut host)?;
    let root = executable.parent().unwrap();
    let launcher = root.join("launcher");
    symlink(&executable, &launcher)?;
    let plan = host.dispatch(Request::PrepareCliUpdate {
        provider: Provider::Codex,
        account: None,
        profile: None,
        executable: Some(launcher.clone()),
    })?;
    let replacement = root.join("replacement");
    fs::copy(&executable, &replacement)?;
    fs::remove_file(&launcher)?;
    symlink(&replacement, &launcher)?;
    let error = host
        .dispatch(Request::ConfirmCliUpdate {
            confirmation: plan["confirmation"].as_str().unwrap().into(),
        })
        .unwrap_err();
    assert!(error.to_string().contains("changed after confirmation"));
    assert!(!root.join("update-invocations").exists());
    Ok(())
}
