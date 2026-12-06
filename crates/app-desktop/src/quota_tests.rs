use super::accounts::remove;
use super::*;

fn refresh(host: &mut AppHost) -> Result<Value> {
    let model = host.settings.runtime.catalog[0].model.clone();
    host.dispatch(Request::RefreshUsage {
        provider: model.provider,
        account: model.account,
    })?;
    let deadline = Instant::now() + Duration::from_secs(60);
    while !host.usage_refresh.running().is_empty() {
        ensure!(
            Instant::now() < deadline,
            "The metadata peer did not finish"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    host.dispatch(Request::Home { before: None })
}
fn cap(policy: &app_core::Policy, window: &str) -> Option<f64> {
    policy.models[0]
        .limits
        .iter()
        .find(|limit| limit.window == window)
        .map(|limit| limit.max_percent)
}
fn saved_policy(p: &Project) -> Result<app_core::Policy> {
    let saved: Value = serde_json::from_slice(&fs::read(p.root.path().join("settings.json"))?)?;
    Ok(serde_json::from_value(saved["runtime"]["policy"].clone())?)
}
fn run_local_turn(host: &mut AppHost) -> Result<()> {
    run(host)?;
    approve_fixture_file(host)?;
    let state = wait(host, settled)?;
    ensure!(
        state.limit_question.is_none() && state.waiting_until.is_none(),
        "Unexpected quota stop: {state:?}"
    );
    ensure!(
        !host
            .store
            .report(host.views.last().unwrap().0)?
            .attempts
            .is_empty(),
        "The local peer never started"
    );
    Ok(())
}

#[test]
fn new_windows_from_background_reads_are_saved_and_keep_user_caps() -> Result<()> {
    for override_percent in [None, Some(65.0)] {
        let overrides = override_percent
            .map(|value| [("300m".into(), value)].into())
            .unwrap_or_default();
        let (p, mut host) = quota_fixture("quota-weekly", overrides)?;
        assert_eq!(cap(&saved_policy(&p)?, "300m"), None);
        p.mode(FixtureProvider::Codex, "")?;
        let home = refresh(&mut host)?;
        let policy: app_core::Policy = serde_json::from_value(home["policy"].clone())?;
        assert_eq!(
            cap(&policy, "300m"),
            Some(override_percent.unwrap_or(100.0))
        );
        assert_eq!(cap(&saved_policy(&p)?, "300m"), cap(&policy, "300m"));
        assert!(home["usage"]
            .as_array()
            .unwrap()
            .iter()
            .any(|account| account["windows"]
                .as_array()
                .unwrap()
                .iter()
                .any(|window| window["window"] == "300m")));
        host.dispatch(Request::SetLimits {
            provider: Provider::Codex,
            account: Some(policy.models[0].model.account.clone()),
            limits: [("300m".into(), 73.0)].into(),
        })?;
        let saved = fs::read(p.root.path().join("settings.json"))?;
        refresh(&mut host)?;
        assert_eq!(cap(&saved_policy(&p)?, "300m"), Some(73.0));
        assert_eq!(
            fs::read(p.root.path().join("settings.json"))?,
            saved,
            "An unchanged read must not rewrite settings"
        );
        run_local_turn(&mut host)?;
        drop(host);
        let reopened = AppHost::open(p.root.path())?;
        assert_eq!(cap(&reopened.settings.runtime.policy, "300m"), Some(73.0));
    }
    Ok(())
}

#[test]
fn preflight_reads_add_windows_without_a_home_refresh_or_reconnection() -> Result<()> {
    for override_percent in [None, Some(67.0)] {
        let overrides = override_percent
            .map(|value| [("300m".into(), value)].into())
            .unwrap_or_default();
        let (p, mut host) = quota_fixture("quota-weekly", overrides)?;
        p.mode(FixtureProvider::Codex, "")?;
        run_local_turn(&mut host)?;
        assert_eq!(
            cap(&saved_policy(&p)?, "300m"),
            Some(override_percent.unwrap_or(100.0))
        );
        let home = host.home(None)?;
        let policy: app_core::Policy = serde_json::from_value(home["policy"].clone())?;
        assert_eq!(cap(&policy, "300m"), cap(&saved_policy(&p)?, "300m"));
    }
    Ok(())
}

#[test]
fn missing_windows_keep_the_saved_cap_and_display_but_do_not_block_execution() -> Result<()> {
    let (p, mut host) = fixture()?;
    let account = host.settings.runtime.catalog[0].model.account.clone();
    host.dispatch(Request::SetLimits {
        provider: Provider::Codex,
        account: Some(account),
        limits: [("300m".into(), 5.0)].into(),
    })?;
    p.mode(FixtureProvider::Codex, "quota-weekly")?;
    let home = refresh(&mut host)?;
    assert_eq!(cap(&saved_policy(&p)?, "300m"), Some(5.0));
    assert!(home["usage"]
        .as_array()
        .unwrap()
        .iter()
        .any(|account| account["windows"]
            .as_array()
            .unwrap()
            .iter()
            .any(|window| window["window"] == "300m" && window["used_percent"] == 10.0)));
    run_local_turn(&mut host)?;
    Ok(())
}

#[test]
fn a_full_read_with_no_windows_cannot_reuse_previous_capacity() -> Result<()> {
    let (p, mut host) = fixture()?;
    p.mode(FixtureProvider::Codex, "quota-empty")?;
    run(&mut host)?;
    let state = wait(&host, |state| !state.running)?;
    assert!(
        state
            .status
            .as_deref()
            .is_some_and(|status| status.contains("quota observations are unavailable")),
        "{state:?}"
    );
    assert!(host.store.report(p.task.id)?.attempts.is_empty());
    Ok(())
}

#[test]
fn metadata_caps_survive_a_settings_edit_prepared_before_the_read() -> Result<()> {
    let (p, mut host) = quota_fixture("quota-weekly", BTreeMap::new())?;
    let mut stale = host.settings.clone();
    p.mode(FixtureProvider::Codex, "")?;
    refresh(&mut host)?;
    stale.runtime.policy.models[0].limits[0].max_percent = 71.0;
    host.save_settings(&stale)?;
    let saved = saved_policy(&p)?;
    assert_eq!(cap(&saved, "300m"), Some(100.0));
    assert_eq!(cap(&saved, "10080m"), Some(71.0));
    assert_eq!(saved, host.runtime.policy()?);
    Ok(())
}

#[test]
fn unreadable_settings_do_not_publish_caps_or_admit_work() -> Result<()> {
    let (p, mut host) = quota_fixture("quota-weekly", BTreeMap::new())?;
    let path = p.root.path().join("settings.json");
    let saved = fs::read(&path)?;
    // A broken settings file must not be replaced with an incomplete snapshot.
    fs::write(&path, b"invalid settings")?;
    p.mode(FixtureProvider::Codex, "")?;
    run(&mut host)?;
    let state = wait(&host, |state| !state.running)?;
    assert!(
        state
            .status
            .as_deref()
            .is_some_and(|s| s.contains("failed a required check")),
        "{state:?}"
    );
    assert!(host.store.report(p.task.id)?.attempts.is_empty());
    assert_eq!(cap(&host.runtime.policy()?, "300m"), None);
    assert_eq!(fs::read(&path)?, b"invalid settings");
    fs::write(&path, saved)?;
    refresh(&mut host)?;
    assert_eq!(cap(&saved_policy(&p)?, "300m"), Some(100.0));
    Ok(())
}

#[test]
fn closing_does_not_wait_for_metadata_or_let_it_overwrite_the_next_host() -> Result<()> {
    for check_cli in [false, true] {
        for explicit_shutdown in [false, true] {
            let (p, mut host) = quota_fixture("quota-weekly", BTreeMap::new())?;
            let usage_reader = host.usage_refresh.clone();
            let model = host.settings.runtime.catalog[0].model.clone();
            p.mode(FixtureProvider::Codex, "cancel-before-submit")?;
            let check_reader = if check_cli {
                host.settings.runtime.clients[0].compatibility = None;
                host.cli_checks.reset_started();
                host.check_cli_versions();
                Some(host.cli_checks.worker_lifetime())
            } else {
                host.dispatch(Request::RefreshUsage {
                    provider: model.provider,
                    account: model.account.clone(),
                })?;
                None
            };
            let running = || match &check_reader {
                Some(reader) => reader.strong_count() > 0,
                None => !usage_reader.running().is_empty(),
            };
            let peer = p.root.path().join("codex");
            let deadline = Instant::now() + Duration::from_secs(20);
            while !peer.join("quota-ready").exists() {
                ensure!(Instant::now() < deadline, "The metadata peer did not block");
                std::thread::sleep(Duration::from_millis(10));
            }
            let (closed, completion) = std::sync::mpsc::channel();
            let closer = std::thread::spawn(move || {
                let result = if explicit_shutdown {
                    host.dispatch(Request::Shutdown {}).map(|_| ())
                } else {
                    Ok(())
                };
                drop(host);
                closed.send(result).unwrap();
            });
            // The peer cannot reply until after closure is observed. The deadline
            // only rescues a regressed join so the test can clean up its process.
            let result = completion.recv_timeout(Duration::from_secs(5));
            if result.is_err() {
                fs::write(peer.join("quota-release"), "")?;
            }
            closer.join().unwrap();
            result.context("Host closure waited for a blocked CLI metadata read")??;
            assert!(running());
            let mut next = AppHost::open(p.root.path())?;
            next.dispatch(Request::SetLimits {
                provider: Provider::Codex,
                account: Some(model.account),
                limits: [("10080m".into(), 63.0)].into(),
            })?;
            let saved = fs::read(p.root.path().join("settings.json"))?;
            fs::write(peer.join("quota-release"), "")?;
            let deadline = Instant::now() + Duration::from_secs(20);
            while running() {
                ensure!(
                    Instant::now() < deadline,
                    "The old metadata reader did not finish"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
            assert_eq!(fs::read(p.root.path().join("settings.json"))?, saved);
            assert_eq!(cap(&saved_policy(&p)?, "300m"), None);
            assert_eq!(cap(&saved_policy(&p)?, "10080m"), Some(63.0));
            // A fresh host can still learn the delayed window on its next read.
            refresh(&mut next)?;
            assert_eq!(cap(&saved_policy(&p)?, "300m"), Some(100.0));
            assert_eq!(cap(&saved_policy(&p)?, "10080m"), Some(63.0));
        }
    }
    Ok(())
}

#[test]
fn closing_survives_a_panicking_metadata_writer() -> Result<()> {
    let p = Project::try_new()?;
    let mut host = AppHost::open(p.root.path())?;
    host.runtime.configure_metadata_policy(Box::new(|_, _| {
        panic!("Metadata writer failed while holding the policy lock");
    }))?;
    let mut reader = app_core::Store::open(&p.db)?;
    reader.set_metadata_policy(host.runtime.metadata_policy().unwrap());
    assert!(
        std::thread::spawn(move || reader.observe_quota_metadata(&[]))
            .join()
            .is_err()
    );
    assert!(host.runtime.policy().is_err());
    assert!(host.dispatch(Request::Home { before: None }).is_err());
    assert_eq!(
        host.dispatch(Request::ShutdownStatus {})?["running_tasks"],
        0
    );
    assert_eq!(host.dispatch(Request::Shutdown {})?["stopped"], true);
    drop(host);
    AppHost::open(p.root.path())?;
    Ok(())
}

#[test]
fn removing_an_account_forgets_its_usage_failure() -> Result<()> {
    let (p, mut host) = fixture()?;
    p.mode(FixtureProvider::Codex, "wrong-account")?;
    assert_eq!(
        refresh(&mut host)?["usage_failures"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let client = host.settings.runtime.clients[0].clone();
    let uses = remove(&mut host, &client, None)?["uses"].clone();
    let removed = remove(&mut host, &client, Some(serde_json::from_value(uses)?))?;
    assert_eq!(removed["removed"], true);
    assert!(removed["home"]["usage_failures"]
        .as_array()
        .unwrap()
        .is_empty());
    Ok(())
}

#[test]
fn failed_lightweight_read_preserves_usage_and_reports_reason_and_time() -> Result<()> {
    let (p, mut host) = fixture()?;
    let before = host.dispatch(Request::Home { before: None })?;
    let compatibility = before["clients"].clone();
    p.mode(FixtureProvider::Codex, "wrong-account")?;
    let failed = refresh(&mut host)?;
    assert_eq!(failed["usage"], before["usage"]);
    assert_eq!(failed["clients"], compatibility);
    let failure = &failed["usage_failures"][0];
    assert_eq!(failure["provider"], "openai");
    assert_eq!(
        failure["reason"],
        app_core::providers::Provider::Codex.changed_account()
    );
    assert!(failure["failed_ms"].as_i64().unwrap() > 0);
    p.mode(FixtureProvider::Codex, "version-99.0.0")?;
    let recovered = refresh(&mut host)?;
    assert!(recovered["usage_failures"].as_array().unwrap().is_empty());
    assert_eq!(recovered["clients"], compatibility);
    Ok(())
}

#[test]
fn connection_requests_wait_for_the_previous_provider() -> Result<()> {
    for (mode, change_policy) in [("", false), ("wrong-account", false), ("", true)] {
        let p = Project::try_new()?;
        let codex = p.fixture(FixtureProvider::Codex)?;
        let claude = p.fixture(FixtureProvider::Claude)?;
        let root = codex.executable.parent().unwrap();
        let claude_root = claude.executable.parent().unwrap();
        fs::write(claude_root.join("trace-metadata"), "")?;
        let mut host = AppHost::open(p.root.path())?;
        if change_policy {
            host.dispatch(Request::Connect {
                client: Client::new(Provider::Codex, codex.executable.clone()),
                workspace: Some(p.workspace.clone()),
                max_percent: 90.,
                limits: BTreeMap::new(),
            })?;
        }
        p.mode(FixtureProvider::Codex, "cancel-before-submit")?;
        for (provider, executable) in [
            (Provider::Codex, codex.executable.clone()),
            (Provider::Claude, claude.executable.clone()),
        ] {
            host.dispatch(Request::BeginConnection {
                provider,
                account: None,
                executable: Some(executable),
                workspace: Some(p.workspace.clone()),
                max_percent: 90.,
                limits: BTreeMap::new(),
            })?;
        }
        let deadline = Instant::now() + Duration::from_secs(30);
        while !root.join("quota-ready").exists() {
            ensure!(Instant::now() < deadline, "First connection did not start");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            !claude_root.join("processes").exists(),
            "Queued provider started before the first finished"
        );
        if change_policy {
            host.dispatch(Request::SetLimits {
                provider: Provider::Codex,
                account: Some("account-fixture".into()),
                limits: [("300m".into(), 70.)].into(),
            })?;
        }
        p.mode(FixtureProvider::Codex, mode)?;
        fs::write(root.join("quota-release"), "")?;
        while host.connection.busy() {
            ensure!(
                Instant::now() < deadline,
                "Queued connections did not finish"
            );
            host.dispatch(Request::Home { before: None })?;
            std::thread::sleep(Duration::from_millis(10));
        }
        let home = host.dispatch(Request::Home { before: None })?;
        let last = connection_check(&home, "claude");
        if change_policy {
            assert_eq!(host.settings.runtime.clients.len(), 1);
            assert_eq!(last["stage"], "failed");
            assert!(last["error"].as_str().unwrap().contains("settings changed"));
            assert_eq!(cap(&host.settings.runtime.policy, "300m"), Some(70.));
        } else {
            assert_eq!(last["stage"], "connected");
            if mode.is_empty() {
                assert_eq!(host.settings.runtime.clients.len(), 2);
                assert!(host
                    .settings
                    .runtime
                    .clients
                    .iter()
                    .any(|client| client.provider == Provider::Codex));
            } else {
                assert_eq!(host.settings.runtime.clients.len(), 1);
                assert!(host
                    .settings
                    .runtime
                    .clients
                    .iter()
                    .all(|client| client.provider == Provider::Claude));
            }
        }
        assert!(claude_root.join("processes").exists());
    }
    Ok(())
}

#[test]
fn lightweight_reads_add_claude_caps() -> Result<()> {
    let (provider, fixture_provider, initial, changed, window) = (
        Provider::Claude,
        FixtureProvider::Claude,
        "weekly-only",
        "handoff",
        "300m",
    );
    let p = Project::try_new()?;
    let fixture = p.fixture(fixture_provider)?;
    p.mode(fixture_provider, initial)?;
    let mut host = AppHost::open(p.root.path())?;
    host.dispatch(Request::Connect {
        client: fixture.configured(),
        workspace: Some(p.workspace.clone()),
        max_percent: 90.,
        limits: BTreeMap::new(),
    })?;
    assert_eq!(cap(&saved_policy(&p)?, window), None);
    p.mode(fixture_provider, changed)?;
    let home = refresh(&mut host)?;
    assert!(home["usage_failures"].as_array().unwrap().is_empty());
    assert_eq!(cap(&saved_policy(&p)?, window), Some(100.));
    assert_eq!(host.settings.runtime.clients[0].provider, provider);
    Ok(())
}

fn selected_assignment(host: &AppHost) -> Assignment {
    let cap = &host.settings.runtime.catalog[0];
    Assignment {
        purpose: None,
        model: cap.model.clone(),
        role: "implementation".into(),
        crew: None,
        selection: Some(ExecutionSelection {
            preferences: Default::default(),
            effort: match &cap.effort {
                EffortSupport::Levels(levels) => Effort::Level(levels[0].clone()),
                EffortSupport::ModelDefined => Effort::ModelDefined,
            },
            reason: "fixture".into(),
        }),
        billing: Billing::Subscription,
        writes_workspace: true,
    }
}

#[test]
fn startup_timeout_is_rechecked_at_execution_and_the_saved_error_is_cleared() -> Result<()> {
    // One request here is never answered, so this test waits the short time.
    app_core::shorten_rpc_wait();
    let (p, mut host) = fixture()?;
    host.cli_checks.stop();
    // Missing evidence also represents settings written before connection receipts were stored.
    let mut next = host.settings.clone();
    next.runtime.clients[0].connection_evidence = None;
    host.save_settings(&next)?;
    host.replace_settings(next)?;
    p.mode(FixtureProvider::Codex, "pause-model-list")?;
    host.cli_checks.reset_started();
    host.check_cli_versions();
    let deadline = Instant::now() + Duration::from_secs(60);
    while host.cli_checks.busy() {
        ensure!(
            Instant::now() < deadline,
            "The startup metadata timeout did not finish"
        );
        std::thread::sleep(Duration::from_millis(10));
        host.dispatch(Request::Home { before: None })?;
    }
    let failed = host.settings.runtime.clients[0].clone();
    let reason = failed
        .connection_error
        .as_deref()
        .context("The startup check must record its timeout")?;
    assert!(failed
        .executable
        .parent()
        .unwrap()
        .join("models-ready")
        .exists());
    assert!(reason.contains("model catalog"), "{reason}");
    assert!(failed.compatibility.is_none());
    let path = p.root.path().join("settings.json");
    let saved: Value = serde_json::from_slice(&fs::read(&path)?)?;
    assert_eq!(saved["runtime"]["clients"][0]["connection_error"], reason);
    p.mode(FixtureProvider::Codex, "")?;
    let root = failed.executable.parent().unwrap();
    fs::write(root.join("trace-metadata"), "")?;
    run_local_turn(&mut host)?;
    let requests = fs::read_to_string(root.join("requests"))?;
    assert_eq!(
        requests
            .lines()
            .filter(|line| *line == "model/list")
            .count(),
        1
    );
    let saved: Value = serde_json::from_slice(&fs::read(&path)?)?;
    assert!(saved["runtime"]["clients"][0]["connection_error"].is_null());
    assert!(saved["runtime"]["clients"][0]["compatibility"].is_object());
    let assignment = selected_assignment(&host);
    fs::write(root.join("requests"), "")?;
    fs::write(root.join("processes"), "")?;
    failed.discover_for_execution(&mut host.store, &p.workspace, &assignment)?;
    assert_eq!(fs::read_to_string(root.join("processes"))?, "process\n");
    assert!(!fs::read_to_string(root.join("requests"))?.contains("model/list"));
    Ok(())
}

#[test]
fn failed_execution_recheck_saves_its_reason_without_discarding_the_catalog() -> Result<()> {
    let (p, mut host) = fixture()?;
    host.cli_checks.stop();
    let mut next = host.settings.clone();
    next.runtime.clients[0]
        .reject_connection(&anyhow::anyhow!("The metadata request timed out."))?;
    host.save_settings(&next)?;
    host.replace_settings(next)?;
    let catalog = host.settings.runtime.catalog.clone();
    let policy = host.settings.runtime.policy.clone();
    let assignment = selected_assignment(&host);
    let client = host.settings.runtime.clients[0].clone();
    for mode in ["wrong-account", "agents-enabled"] {
        p.mode(FixtureProvider::Codex, mode)?;
        let error = client
            .discover_for_execution(&mut host.store, &p.workspace, &assignment)
            .err()
            .expect("An invalid account or configuration must deny execution");
        let saved: Value = serde_json::from_slice(&fs::read(p.root.path().join("settings.json"))?)?;
        assert_eq!(
            saved["runtime"]["clients"][0]["connection_error"],
            error.to_string()
        );
        assert!(saved["runtime"]["clients"][0]["compatibility"].is_null());
        assert_eq!(saved["runtime"]["catalog"], serde_json::to_value(&catalog)?);
        assert_eq!(saved["runtime"]["policy"], serde_json::to_value(&policy)?);
        let current = host.runtime.configuration()?;
        assert_eq!(
            current.clients[0].connection_error.as_deref(),
            Some(error.to_string().as_str())
        );
        assert_eq!(current.catalog, catalog);
    }
    // A retry is still possible after more than one recorded failure.
    p.mode(FixtureProvider::Codex, "")?;
    client.discover_for_execution(&mut host.store, &p.workspace, &assignment)?;
    assert!(host.runtime.configuration()?.clients[0]
        .connection_error
        .is_none());
    Ok(())
}

#[test]
fn execution_fallback_persists_and_a_stale_settings_edit_keeps_new_evidence() -> Result<()> {
    let (p, mut host) = fixture()?;
    host.cli_checks.stop();
    let assignment = selected_assignment(&host);
    let client = host.settings.runtime.clients[0].clone();
    let mut old = host.settings.clone();
    p.mode(FixtureProvider::Codex, "version-99.0.0")?;
    let discovery = client.discover_for_execution(&mut host.store, &p.workspace, &assignment)?;
    assert_eq!(discovery.cli_version(), "99.0.0");
    let path = p.root.path().join("settings.json");
    let saved: Value = serde_json::from_slice(&fs::read(&path)?)?;
    assert_eq!(saved["runtime"]["clients"][0]["cli_version"], "99.0.0");
    assert!(saved["runtime"]["clients"][0]["connection_evidence"].is_object());
    old.runtime.clients[0].label = Some("Renamed during verification".into());
    host.save_settings(&old)?;
    let saved: Value = serde_json::from_slice(&fs::read(&path)?)?;
    assert_eq!(saved["runtime"]["clients"][0]["cli_version"], "99.0.0");
    assert_eq!(
        saved["runtime"]["clients"][0]["label"],
        "Renamed during verification"
    );
    let root = client.executable.parent().unwrap();
    fs::write(root.join("trace-metadata"), "")?;
    let again = client.discover_for_execution(&mut host.store, &p.workspace, &assignment)?;
    assert_eq!(again.cli_version(), "99.0.0");
    assert_eq!(fs::read_to_string(root.join("processes"))?, "process\n");
    assert!(!fs::read_to_string(root.join("requests"))?.contains("model/list"));
    drop(host);
    let reopened = AppHost::open(p.root.path())?;
    assert_eq!(
        reopened.settings.runtime.clients[0].cli_version.as_deref(),
        Some("99.0.0")
    );
    Ok(())
}

#[test]
fn failed_connection_evidence_save_cannot_publish_a_successful_fallback() -> Result<()> {
    let (p, mut host) = fixture()?;
    host.cli_checks.stop();
    let assignment = selected_assignment(&host);
    let client = host.settings.runtime.clients[0].clone();
    let before = fs::read(p.root.path().join("settings.json"))?;
    host.runtime
        .configure_connection_writer(Box::new(|_, _, _| {
            anyhow::bail!("Connection settings disk is unavailable")
        }))?;
    p.mode(FixtureProvider::Codex, "version-99.0.0")?;
    let error = client
        .discover_for_execution(&mut host.store, &p.workspace, &assignment)
        .err()
        .unwrap();
    assert!(error
        .to_string()
        .contains("Connection settings disk is unavailable"));
    assert_eq!(fs::read(p.root.path().join("settings.json"))?, before);
    assert_eq!(
        host.runtime.configuration()?.clients[0].cli_version,
        client.cli_version
    );
    Ok(())
}

#[test]
fn previous_settings_catalog_migrates_without_guessing_connection_features() -> Result<()> {
    let (p, host) = fixture()?;
    let catalog = host.settings.runtime.catalog.clone();
    drop(host);
    let path = p.root.path().join("settings.json");
    let mut previous: Value = serde_json::from_slice(&fs::read(&path)?)?;
    previous["catalog"] = previous["runtime"]
        .as_object_mut()
        .unwrap()
        .remove("catalog")
        .unwrap();
    previous["runtime"]["clients"][0]
        .as_object_mut()
        .unwrap()
        .remove("connection_evidence");
    fs::write(&path, serde_json::to_vec(&previous)?)?;
    let mut reopened = AppHost::open(p.root.path())?;
    reopened.cli_checks.stop();
    assert_eq!(reopened.settings.runtime.catalog, catalog);
    assert!(reopened.settings.runtime.clients[0]
        .connection_evidence
        .is_none());
    let saved: Value = serde_json::from_slice(&fs::read(&path)?)?;
    assert!(saved.get("catalog").is_none());
    assert_eq!(saved["runtime"]["catalog"], serde_json::to_value(catalog)?);
    Ok(())
}

#[test]
fn claude_unknown_account_windows_are_displayed_without_adding_policy() -> Result<()> {
    let p = Project::try_new()?;
    let fixture = p.fixture(FixtureProvider::Claude)?;
    let peer = p.root.path().join("claude");
    let raw = json!({"subscription_type":"pro","rate_limits_available":true,"rate_limits":{
        "five_hour":{"utilization":5,"resets_at":"2099-01-01T00:00:00Z"},
        "seven_day":{"utilization":7,"resets_at":"2099-01-01T00:00:00Z"},
        "seven_day_overage_included":{"utilization":7,"resets_at":"2099-01-01T00:00:00Z"},
        "extra_usage":{"is_enabled":false}
    }});
    fs::write(peer.join("quota.json"), serde_json::to_vec(&raw)?)?;
    let mut host = AppHost::open(p.root.path())?;
    host.dispatch(Request::Connect {
        client: fixture.configured(),
        workspace: Some(p.workspace.clone()),
        max_percent: 90.,
        limits: BTreeMap::new(),
    })?;
    let saved = saved_policy(&p)?;
    assert!(saved.models.iter().all(|m| m.limits.len() == 2));
    assert_eq!(cap(&saved, "seven_day_overage_included"), None);
    let home = refresh(&mut host)?;
    assert!(home["usage_failures"].as_array().unwrap().is_empty());
    assert!(home["usage"]
        .as_array()
        .unwrap()
        .iter()
        .any(|account| account["windows"]
            .as_array()
            .unwrap()
            .iter()
            .any(|window| window["window"] == "seven_day_overage_included"
                && window["used_percent"] == 7.0)));
    assert_eq!(saved_policy(&p)?, saved);
    assert_eq!(host.runtime.policy()?, saved);
    Ok(())
}

#[test]
fn new_codex_periods_keep_settings_and_enforce_the_provider_limit() -> Result<()> {
    for used in [7, 100] {
        let (p, mut host) = fixture()?;
        let saved = saved_policy(&p)?;
        let raw = json!({"limitId":"codex",
            "primary":{"usedPercent":used,"windowDurationMins":1440,"resetsAt":4070908800_i64},
            "secondary":{"usedPercent":9,"windowDurationMins":43200,"resetsAt":4070908800_i64}});
        fs::write(
            p.root.path().join("codex/quota.json"),
            serde_json::to_vec(&raw)?,
        )?;
        let home = refresh(&mut host)?;
        assert!(home["usage_failures"].as_array().unwrap().is_empty());
        assert_eq!(saved_policy(&p)?, saved);
        assert_eq!(host.runtime.policy()?, saved);
        assert!(home["usage"]
            .as_array()
            .unwrap()
            .iter()
            .any(|account| account["windows"]
                .as_array()
                .unwrap()
                .iter()
                .any(|window| window["duration_minutes"] == 1440
                    && window["used_percent"].as_f64() == Some(f64::from(used)))));
        if used == 7 {
            run_local_turn(&mut host)?;
        } else {
            run(&mut host)?;
            let state = wait(&host, |state| state.waiting_until.is_some())?;
            assert!(state.waiting_until.is_some());
            assert!(host.store.report(p.task.id)?.attempts.is_empty());
        }
        assert_eq!(saved_policy(&p)?, saved);
    }
    Ok(())
}

#[test]
fn a_launch_check_that_stalls_once_tries_again_before_it_fails() -> Result<()> {
    // One request here is never answered, so this test waits the short time.
    app_core::shorten_rpc_wait();
    let (p, mut host) = fixture()?;
    host.cli_checks.stop();
    let mut next = host.settings.clone();
    next.runtime.clients[0].connection_evidence = None;
    host.save_settings(&next)?;
    host.replace_settings(next)?;
    p.mode(FixtureProvider::Codex, "pause-model-list-once")?;
    host.cli_checks.reset_started();
    host.check_cli_versions();
    let deadline = Instant::now() + Duration::from_secs(90);
    while host.cli_checks.busy() {
        ensure!(Instant::now() < deadline, "The launch check did not finish");
        std::thread::sleep(Duration::from_millis(10));
        host.dispatch(Request::Home { before: None })?;
    }
    host.finish_cli_checks()?;
    let client = &host.settings.runtime.clients[0];
    assert!(client
        .executable
        .parent()
        .unwrap()
        .join("paused-once")
        .exists());
    assert!(
        client.connection_error.is_none(),
        "{:?}",
        client.connection_error
    );
    assert!(client.has_current_evidence());
    Ok(())
}

#[test]
fn a_launch_refused_for_no_included_usage_waits_for_that_window_to_reset() -> Result<()> {
    let (p, mut host) = fixture()?;
    let root = host.settings.runtime.clients[0]
        .executable
        .parent()
        .unwrap()
        .to_path_buf();
    // The five-hour window is full and the account refuses ordinary usage.
    fs::write(root.join("native-quota"), "100")?;
    p.mode(FixtureProvider::Codex, "ordinary-block-high")?;
    run(&mut host)?;
    // It waits for the reset instead of stopping with the refusal.
    let state = wait(&host, |state| state.waiting_until.is_some())?;
    assert!(
        state
            .status
            .as_deref()
            .is_some_and(|s| s.contains("Waiting for the usage reset")),
        "{state:?}"
    );
    assert!(state.lead_stop_reason.is_none());
    assert!(host.store.report(p.task.id)?.attempts.is_empty());
    Ok(())
}
