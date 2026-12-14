use super::*;
use crate::cli_checks::{Observation, Recovery};

fn provider_fixture(provider: FixtureProvider) -> Result<(Project, AppHost, PathBuf)> {
    let p = Project::try_new()?;
    let peer = p.fixture(provider)?;
    let mut host = AppHost::open(p.root.path())?;
    let kind = match provider {
        FixtureProvider::Codex => Provider::Codex,
        FixtureProvider::Claude => Provider::Claude,
    };
    host.dispatch(Request::Connect {
        client: Client::new(kind, peer.executable.clone()),
        workspace: None,
        max_percent: 73.0,
        limits: BTreeMap::new(),
    })?;
    Ok((p, host, peer.executable))
}

#[test]
fn late_failed_connection_updates_preserve_a_verified_email() -> Result<()> {
    let (p, mut host, _) = provider_fixture(FixtureProvider::Claude)?;
    let current = host.settings.runtime.clients[0].clone();
    let expected = current.account_email.clone().context("verified email")?;
    // The check captured a legacy connection before the usage handshake
    // published its email, then failed after that email was saved.
    let mut stale = current;
    stale.account_email = None;
    let reason = "Delayed metadata check failed";
    stale.reject_connection(&anyhow::anyhow!(reason))?;
    let mut row = Observation::new(Recovery::client(&stale), Some(reason.into()));
    row.connection = Some(stale.clone());
    host.cli_checks.rows.push(row);
    host.finish_cli_checks()?;
    assert_eq!(
        host.settings.runtime.clients[0].account_email.as_deref(),
        Some(expected.as_str())
    );
    assert_eq!(
        host.settings.runtime.clients[0].connection_error.as_deref(),
        Some(reason)
    );
    assert!(host.settings.runtime.clients[0].compatibility.is_none());
    // Execution metadata writes use the same merge on the persisted file.
    let mut policy = host.runtime.policy()?;
    super::super::quota_settings::save_connection(p.root.path(), &mut policy, &stale, None)?;
    let saved: Value = serde_json::from_slice(&fs::read(p.root.path().join("settings.json"))?)?;
    assert_eq!(saved["runtime"]["clients"][0]["account_email"], expected);
    Ok(())
}

#[test]
fn cli_checks_run_once_at_start_and_preserve_results() -> Result<()> {
    let (p, host, executable) = provider_fixture(FixtureProvider::Codex)?;
    drop(host);
    let reads = executable.parent().unwrap().join("version-reads");
    let before = fs::read_to_string(&reads)?.lines().count();
    let mut host = AppHost::open(p.root.path())?;
    until(&mut host, |host, _| {
        !host.cli_checks.busy() && !host.cli_checks.rows.is_empty()
    })?;
    let after = fs::read_to_string(&reads)?.lines().count();
    assert_eq!(after, before + 1);
    for _ in 0..4 {
        host.dispatch(Request::Home { before: None })?;
        host.check_cli_versions();
    }
    assert_eq!(fs::read_to_string(&reads)?.lines().count(), after);
    checked(&mut host)?;
    assert_eq!(fs::read_to_string(&reads)?.lines().count(), after + 1);
    p.mode(FixtureProvider::Codex, "version-99.0.0")?;
    checked(&mut host)?;
    assert_eq!(
        host.settings.runtime.clients[0].cli_version.as_deref(),
        Some("99.0.0")
    );
    p.mode(FixtureProvider::Codex, "missing-resume-model")?;
    // Clearing accepted evidence makes the check run instead of using a saved
    // successful check of the same version.
    host.settings.runtime.clients[0].compatibility = None;
    checked(&mut host)?;
    assert!(host.cli_checks.rows[0]
        .required_error
        .as_deref()
        .unwrap()
        .contains("explicit model selection on thread resume"));
    // A CLI found nowhere fails the check, so Settings says to install it;
    // the account and version it last reported stay.
    fs::remove_file(&executable)?;
    let before_missing = host.settings.runtime.clients[0].clone();
    checked(&mut host)?;
    let missing = &host.settings.runtime.clients[0];
    assert_eq!(
        missing.connection_error.as_deref(),
        Some("Could not find Codex. Install it.")
    );
    assert_eq!(missing.account, before_missing.account);
    assert_eq!(missing.cli_version, before_missing.cli_version);
    assert_eq!(missing.executable, before_missing.executable);
    Ok(())
}

#[test]
fn cli_checks_preserves_account_mismatch_from_checks_and_reconnection() -> Result<()> {
    let (p, mut host, executable) = provider_fixture(FixtureProvider::Codex)?;
    let client = host.settings.runtime.clients[0].clone();
    p.mode(FixtureProvider::Codex, "version-0.159.0")?;
    fs::write(
        executable.parent().unwrap().join("fixture-account"),
        "different-account",
    )?;
    checked(&mut host)?;
    assert!(host.cli_checks.rows[0]
        .required_error
        .as_deref()
        .unwrap()
        .contains("signed in to a different account"));
    assert_eq!(host.cli_checks.rows[0].recovery.account, client.account);
    // Settings shows the saved account as signed in elsewhere.
    host.finish_cli_checks()?;
    assert_eq!(
        serde_json::to_value(&host.settings.runtime.clients[0].connection_failure)?,
        json!({"kind": "wrong_account", "command": "codex login"})
    );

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
    let rechecked = until(&mut host, |_, home| {
        home["connection_checks"][0]["stage"] == "failed"
    })?;
    assert_eq!(
        host.cli_checks.rows[0].required_error.as_deref(),
        rechecked["connection_checks"][0]["error"].as_str()
    );
    assert_eq!(
        rechecked["connection_checks"][0]["failure"],
        json!({"kind": "wrong_account", "command": "codex login"})
    );
    assert_eq!(host.cli_checks.rows[0].recovery.account, client.account);
    assert_eq!(host.settings.runtime.clients[0].account, client.account);
    assert_eq!(
        host.settings.runtime.clients[0].cli_version,
        client.cli_version
    );
    assert!(!executable.parent().unwrap().join("account-turns").exists());
    Ok(())
}

#[test]
fn cli_checks_preserves_missing_profile_failure() -> Result<()> {
    let (p, mut host, _executable) = provider_fixture(FixtureProvider::Codex)?;
    let profile = p.root.path().join("missing-profile");
    host.settings.runtime.clients[0].profile = Some(profile.clone());
    host.settings.runtime.clients[0].compatibility = None;
    checked(&mut host)?;
    assert_eq!(
        host.cli_checks.rows[0].required_error.as_deref(),
        Some("The account profile folder was not found")
    );
    assert_eq!(
        host.cli_checks.rows[0].recovery.profile.as_ref(),
        Some(&profile)
    );
    Ok(())
}

#[test]
fn cli_checks_keeps_previous_observation_when_local_data_cannot_open() -> Result<()> {
    let (p, mut host, _executable) = provider_fixture(FixtureProvider::Codex)?;
    checked(&mut host)?;
    let previous = host.cli_checks.rows[0].clone();
    let client = host.settings.runtime.clients[0].clone();
    p.mode(FixtureProvider::Codex, "version-0.159.0")?;
    let unavailable = tempfile::tempdir()?;
    fs::create_dir(unavailable.path().join("tasks.sqlite"))?;
    let mut checks = crate::cli_checks::Checks::default();
    checks.record(previous.clone());
    checks.start(vec![client], unavailable.path().to_path_buf(), None);
    let deadline = Instant::now() + Duration::from_secs(60);
    while checks.busy() {
        checks.finish();
        ensure!(Instant::now() < deadline, "CLI check did not finish");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(checks.rows.len(), 1);
    assert_eq!(checks.rows[0].checked_at, previous.checked_at);
    assert_eq!(checks.rows[0].required_error, previous.required_error);
    assert_eq!(
        serde_json::to_value(&checks.rows[0].connection)?,
        serde_json::to_value(previous.connection)?
    );
    assert_eq!(checks.rows[0].catalog, previous.catalog);
    Ok(())
}

fn checked(host: &mut AppHost) -> Result<()> {
    host.cli_checks.reset_started();
    host.check_cli_versions();
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        host.dispatch(Request::Home { before: None })?;
        if !host.cli_checks.busy() {
            return Ok(());
        }
        ensure!(Instant::now() < deadline, "CLI check did not finish");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn a_cli_that_stopped_running_fails_the_launch_check_instead_of_skipping_it() -> Result<()> {
    let (p, host, executable) = provider_fixture(FixtureProvider::Codex)?;
    drop(host);
    // The saved launcher is still there but no longer runs.
    fs::remove_file(&executable)?;
    fs::write(&executable, "#!/bin/sh\nexit 1\n")?;
    fs::set_permissions(
        &executable,
        std::os::unix::fs::PermissionsExt::from_mode(0o700),
    )?;
    let mut host = AppHost::open(p.root.path())?;
    until(&mut host, |host, _| {
        !host.cli_checks.busy() && !host.cli_checks.rows.is_empty()
    })?;
    host.finish_cli_checks()?;
    let client = &host.settings.runtime.clients[0];
    assert_eq!(
        client.connection_error.as_deref(),
        Some("Codex could not be started. Reinstall it.")
    );
    assert_eq!(
        client
            .connection_failure
            .as_ref()
            .map(|failure| failure.kind),
        Some(app_core::providers::ConnectionFailureKind::CheckFailed)
    );
    assert!(client.compatibility.is_none());
    Ok(())
}

#[test]
fn an_unsaved_cli_check_still_lets_the_user_stop_work() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let (p, mut host, _) = provider_fixture(FixtureProvider::Codex)?;
    host.cli_checks.stop();
    // A finished launch check left a changed connection to save.
    let mut checked = host.settings.runtime.clients[0].clone();
    checked.reject_connection(&anyhow::anyhow!("check failed"))?;
    let mut row = Observation::new(Recovery::client(&checked), Some("check failed".into()));
    row.connection = Some(checked);
    host.cli_checks.rows.push(row);
    // The settings cannot be replaced, as on a full disk.
    let root = p.root.path().to_owned();
    fs::set_permissions(&root, fs::Permissions::from_mode(0o555))?;
    let home = host.dispatch(Request::Home { before: None });
    let detach = host.dispatch(Request::Detach {});
    fs::set_permissions(&root, fs::Permissions::from_mode(0o755))?;
    assert!(home.is_err());
    detach?;
    // The check result is saved once the folder can be written again.
    host.dispatch(Request::Home { before: None })?;
    assert!(host.settings.runtime.clients[0].compatibility.is_none());
    Ok(())
}

#[test]
fn a_broken_managed_copy_restores_the_previous_executable_and_rechecks_it() -> Result<()> {
    let (p, host, executable) = provider_fixture(FixtureProvider::Codex)?;
    drop(host);
    let copies = p.root.path().canonicalize()?.join("clis");
    let good = copies.join("codex/0.174.0/bin");
    let broken = copies.join("codex/0.175.0/bin");
    fs::create_dir_all(&good)?;
    fs::create_dir_all(&broken)?;
    std::os::unix::fs::symlink(&executable, good.join("codex"))?;
    for name in ["codex-code-mode-host", "native-runtime"] {
        std::os::unix::fs::symlink(executable.with_file_name(name), good.join(name))?;
    }
    fs::write(broken.join("codex"), "#!/bin/sh\nexit 1\n")?;
    fs::set_permissions(
        broken.join("codex"),
        std::os::unix::fs::PermissionsExt::from_mode(0o700),
    )?;
    fs::write(
        copies.join("state.json"),
        br#"{"current":{"codex":"0.175.0"},"previous":{"codex":"0.174.0"}}"#,
    )?;
    let mut host = AppHost::open(p.root.path())?;
    until(&mut host, |host, _| {
        let client = &host.settings.runtime.clients[0];
        client.executable == good.join("codex")
            && !host.cli_checks.busy()
            && client.compatibility.is_some()
    })?;
    let state: Value = serde_json::from_slice(&fs::read(copies.join("state.json"))?)?;
    assert_eq!(state["current"]["codex"], "0.174.0");
    assert_eq!(state["unverified"]["codex"]["version"], "0.175.0");
    Ok(())
}
