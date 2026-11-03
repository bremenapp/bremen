use super::*;
use crate::cli_checks::{Observation, Recovery};

fn until(host: &mut AppHost, ready: impl Fn(&AppHost, &Value) -> bool) -> Result<Value> {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let home = host.dispatch(Request::Home { before: None })?;
        if ready(host, &home) {
            return Ok(home);
        }
        ensure!(
            Instant::now() < deadline,
            "CLI maintenance did not finish: {home}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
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
    stale.reject_connection(reason.into())?;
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
fn cli_checks_run_at_start_and_after_a_day_not_on_home_reads() -> Result<()> {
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
    fs::remove_file(&executable)?;
    let before_missing = host.settings.runtime.clients[0].clone();
    checked(&mut host)?;
    assert_eq!(
        serde_json::to_value(&host.settings.runtime.clients[0])?,
        serde_json::to_value(before_missing)?
    );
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
        .contains("signed-in account differs"));
    assert_eq!(host.cli_checks.rows[0].recovery.account, client.account);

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
    let rechecked = until(&mut host, |_, home| home["connection"]["stage"] == "failed")?;
    assert_eq!(
        host.cli_checks.rows[0].required_error.as_deref(),
        rechecked["connection"]["error"].as_str()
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
    host.cli_checks.expire();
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
