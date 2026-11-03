use super::Client;
use crate::providers::metadata_probe::{self, MetadataProbe};
use crate::providers::usage_session::UsageSession;
use crate::test_support::{Project, Provider};
use anyhow::{Context, Result};
use std::fs;
use std::os::unix::fs::PermissionsExt;

#[test]
fn verified_account_email_is_display_metadata_and_survives_serialization() -> Result<()> {
    for provider in [Provider::Codex, Provider::Claude] {
        let mut project = Project::try_new()?;
        let fixture = project.fixture(provider)?;
        let mut client = fixture.configured();
        let discovery = client.discover(&mut project.store, &project.workspace)?;
        client.accept_discovery(&discovery)?;
        assert!(client
            .account_email
            .as_deref()
            .is_some_and(|s| s.contains('@')));
        assert_ne!(client.account_email, client.account);
        let saved = serde_json::to_value(&client)?;
        let restored: Client = serde_json::from_value(saved)?;
        assert_eq!(restored.account_email, client.account_email);
        let mut old = serde_json::to_value(&client)?;
        old.as_object_mut().unwrap().remove("account_email");
        assert!(serde_json::from_value::<Client>(old)?
            .account_email
            .is_none());
    }
    for email in ["", "bad\nvalue"] {
        assert!(super::account_email(&serde_json::json!({"account":{"email":email}})).is_none());
    }
    Ok(())
}

#[test]
fn lightweight_usage_uses_one_process_and_only_usage_protocol_requests() -> Result<()> {
    for (provider, expected) in [
        (
            Provider::Codex,
            "initialize\ninitialized\naccount/read\naccount/rateLimits/read\n",
        ),
        (Provider::Claude, "initialize\nget_usage\n"),
    ] {
        let mut project = Project::try_new()?;
        let fixture = project.fixture(provider)?;
        let mut client = fixture.configured();
        let discovery = client.discover(&mut project.store, &project.workspace)?;
        client.account = Some(discovery.account().into());
        client.cli_version = Some(discovery.cli_version().into());
        client.compatibility = Some(discovery.compatibility());
        let saved = serde_json::to_value(&client)?;
        project.mode(provider, "version-99.0.0")?;
        let root = fixture.executable.parent().unwrap();
        fs::write(root.join("trace-metadata"), "")?;
        let probe = MetadataProbe::start(client.provider, "test");
        let mut email = None;
        client.read_usage(&mut project.store, &project.workspace, |value| {
            email = Some(value)
        })?;
        assert_eq!(email.as_deref(), discovery.account_email());
        assert_eq!(metadata_probe::process_count(), 1);
        drop(probe);
        assert_eq!(fs::read_to_string(root.join("processes"))?, "process\n");
        assert_eq!(fs::read_to_string(root.join("requests"))?, expected);
        assert_eq!(serde_json::to_value(&client)?, saved);
        // The lifetime of an executing session suppresses another CLI launch.
        let session = UsageSession::register(
            &project.store,
            client.provider,
            client.account.as_deref().unwrap(),
        );
        email = None;
        client.read_usage(&mut project.store, &project.workspace, |value| {
            email = Some(value)
        })?;
        assert!(email.is_none());
        assert_eq!(fs::read_to_string(root.join("processes"))?, "process\n");
        // A live sibling session cannot stand in for reconnection evidence.
        client.probe_connection(&mut project.store, &project.workspace)?;
        assert_eq!(
            fs::read_to_string(root.join("processes"))?,
            "process\nprocess\n"
        );
        project.mode(provider, "signed-out")?;
        client.read_usage(&mut project.store, &project.workspace, |_| {})?;
        let error = client
            .probe_connection(&mut project.store, &project.workspace)
            .unwrap_err();
        assert_eq!(
            crate::LeadStopReason::from_error(&error),
            crate::LeadStopReason::SignedOut
        );
        project.mode(provider, "version-99.0.0")?;
        drop(session);
        client.account = Some("different-account".into());
        email = None;
        assert!(client
            .read_usage(&mut project.store, &project.workspace, |value| email =
                Some(value))
            .unwrap_err()
            .to_string()
            .contains("account changed"));
        assert!(email.is_none());
    }
    Ok(())
}

#[test]
fn claude_screen_usage_has_its_own_budget_and_recovery_keeps_the_normal_deadline() -> Result<()> {
    let mut project = Project::try_new()?;
    let fixture = project.fixture(Provider::Claude)?;
    let mut client = fixture.configured();
    let discovery = client.discover(&mut project.store, &project.workspace)?;
    client.accept_discovery(&discovery)?;
    let root = fixture.executable.parent().unwrap();
    project.mode(Provider::Claude, "usage-slow")?;
    fs::write(root.join("trace-metadata"), "")?;
    let mut email = None;
    // The peer waits 22s, deliberately beyond the ordinary 20s RPC budget.
    client.read_usage(&mut project.store, &project.workspace, |value| {
        email = Some(value)
    })?;
    assert_eq!(email.as_deref(), discovery.account_email());
    assert_eq!(fs::read_to_string(root.join("processes"))?, "process\n");
    assert_eq!(
        fs::read_to_string(root.join("requests"))?,
        "initialize\nget_usage\n"
    );
    let before = project
        .store
        .provider_snapshot::<serde_json::Value>("anthropic", discovery.account())?;
    let error = client
        .probe_connection(&mut project.store, &project.workspace)
        .unwrap_err();
    assert!(
        error.to_string().contains("Timed out waiting for Claude"),
        "{error:#}"
    );
    assert_eq!(
        project
            .store
            .provider_snapshot::<serde_json::Value>("anthropic", discovery.account())?,
        before
    );
    assert_eq!(
        fs::read_to_string(root.join("processes"))?,
        "process\nprocess\n"
    );
    assert_eq!(
        fs::read_to_string(root.join("requests"))?,
        "initialize\nget_usage\ninitialize\nget_usage\n"
    );
    Ok(())
}

#[test]
fn rehearsals_are_reused_only_for_the_same_executable_and_version() -> Result<()> {
    for provider in [Provider::Codex, Provider::Antigravity] {
        let mut project = Project::try_new()?;
        let fixture = project.fixture(provider)?;
        let mut client: Client = fixture.configured();
        let probe = MetadataProbe::start(client.provider, "test");
        let first = client.discover(&mut project.store, &project.workspace)?;
        let cold = metadata_probe::process_count();
        drop(probe);
        client.account = Some(first.account().into());
        client.rehearsal = first.rehearsal().cloned();
        assert!(client.rehearsal.is_some());
        let probe = MetadataProbe::start(client.provider, "test");
        client.discover(&mut project.store, &project.workspace)?;
        let warm = metadata_probe::process_count();
        assert!(warm < cold);
        drop(probe);
        if provider == Provider::Antigravity {
            project.mode(provider, "terminal-sandbox")?;
            let error = client
                .discover(&mut project.store, &project.workspace)
                .err()
                .unwrap();
            assert!(format!("{error:#}").contains("current inherited subscription settings"));
        }
        project.mode(provider, "version-99.0.0")?;
        let probe = MetadataProbe::start(client.provider, "test");
        client.discover(&mut project.store, &project.workspace)?;
        assert_eq!(
            metadata_probe::process_count(),
            cold,
            "A different version must repeat the rehearsal"
        );
        drop(probe);
        project.mode(provider, "handoff")?;
        // Replace the selected file with identical contents but a new modification time.
        let bytes = fs::read(&client.executable)?;
        fs::remove_file(&client.executable)?;
        fs::write(&client.executable, bytes)?;
        fs::set_permissions(&client.executable, fs::Permissions::from_mode(0o700))?;
        let probe = MetadataProbe::start(client.provider, "test");
        client.discover(&mut project.store, &project.workspace)?;
        assert_eq!(metadata_probe::process_count(), cold);
        drop(probe);
    }
    Ok(())
}

#[test]
fn cached_antigravity_keeps_team_configuration_errors_optional() -> Result<()> {
    const CHILD: &str = "APP_TEST_ANTIGRAVITY_CONFIG_HOME";
    let Some(home) = std::env::var_os(CHILD) else {
        // Run with an isolated HOME without changing the environment of parallel tests.
        let home = tempfile::tempdir()?;
        let output = std::process::Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "providers::client::tests::cached_antigravity_keeps_team_configuration_errors_optional",
                "--nocapture",
            ])
            .env(CHILD, home.path())
            .env("HOME", home.path())
            .output()?;
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return Ok(());
    };
    let mut project = Project::try_new()?;
    let fixture = project.fixture(Provider::Antigravity)?;
    let mut client = fixture.configured();
    let first = client.discover(&mut project.store, &project.workspace)?;
    client.account = Some(first.account().into());
    client.rehearsal = first.rehearsal().cloned();
    assert!(client.rehearsal.is_some());

    let config = std::path::Path::new(&home).join(".gemini/config");
    fs::create_dir_all(&config)?;
    fs::write(
        config.join("mcp_config.json"),
        r#"{"mcpServers":{"app_team":{"serverUrl":"http://127.0.0.1:1"}}}"#,
    )?;
    // The local peer skips user MCP startup, so the name collision alone is under test.
    project.mode(Provider::Antigravity, "no-crew-tools")?;
    let warm = client.discover(&mut project.store, &project.workspace)?;
    assert_eq!(warm.rehearsal(), client.rehearsal.as_ref());
    client.rehearsal = None;
    let cold = client.discover(&mut project.store, &project.workspace)?;
    for discovery in [&warm, &cold] {
        assert!(discovery
            .compatibility()
            .unverified
            .contains(&crate::role_tools::CAPABILITY.to_owned()));
        let super::Discovery::Antigravity(discovery) = discovery else {
            panic!("The Antigravity fixture must return its own discovery");
        };
        assert!(!discovery.role_tools);
    }
    fs::remove_file(config.join("mcp_config.json"))?;
    fs::write(config.join("hooks.json"), r#"{"user-hook":42}"#)?;
    client.rehearsal = first.rehearsal().cloned();
    assert!(client
        .discover(&mut project.store, &project.workspace)
        .is_err());
    client.rehearsal = None;
    assert!(client
        .discover(&mut project.store, &project.workspace)
        .is_err());
    Ok(())
}

#[test]
fn live_sessions_reuse_recent_usage_until_the_session_closes() -> Result<()> {
    for provider in crate::test_support::PROVIDERS {
        let mut project = Project::try_new()?;
        let fixture = project.fixture(provider)?;
        let mut client = fixture.configured();
        let discovery = client.discover(&mut project.store, &project.workspace)?;
        client.account = Some(discovery.account().into());
        let fixture_discovery = match &discovery {
            super::Discovery::Codex(value) => crate::test_support::Discovery::Codex(value.clone()),
            super::Discovery::Claude(value) => {
                crate::test_support::Discovery::Claude(value.clone())
            }
            super::Discovery::Antigravity(value) => {
                crate::test_support::Discovery::Antigravity(value.clone())
            }
        };
        let attempt = fixture_discovery.admit(&mut project.store, project.task.id, &fixture)?;
        let mut session = discovery.connect(&mut project.store, attempt.id)?;
        let mut reader = crate::Store::open(&project.db)?;
        let probe = MetadataProbe::start(client.provider, "test");
        client.read_usage(&mut reader, &project.workspace, |_| {})?;
        assert_eq!(metadata_probe::process_count(), 0);
        drop(probe);
        session.abort(&mut project.store)?;
        let probe = MetadataProbe::start(client.provider, "test");
        client.read_usage(&mut reader, &project.workspace, |_| {})?;
        assert_eq!(metadata_probe::process_count(), 1);
        drop(probe);
    }
    Ok(())
}

fn assignment(discovery: &super::Discovery) -> crate::Assignment {
    let cap = discovery.capabilities().remove(0);
    let effort = match &cap.effort {
        crate::EffortSupport::Levels(levels) => crate::Effort::Level(levels[0].clone()),
        crate::EffortSupport::ModelDefined => crate::Effort::ModelDefined,
    };
    crate::Assignment {
        purpose: None,
        model: cap.model,
        role: "implementation".into(),
        crew: None,
        selection: Some(crate::ExecutionSelection {
            preferences: Default::default(),
            effort,
            reason: "fixture".into(),
        }),
        billing: crate::Billing::Subscription,
        writes_workspace: true,
    }
}

fn policy(discovery: &super::Discovery, assignment: &crate::Assignment) -> crate::Policy {
    crate::Policy {
        revision: "fixture".into(),
        account_credits: Default::default(),
        models: vec![crate::ModelPolicy {
            model: assignment.model.clone(),
            allow_workspace_write: true,
            limits: discovery
                .observations()
                .iter()
                .map(|o| crate::QuotaLimit {
                    continue_until_reset: None,
                    window: o.bucket.window.clone(),
                    max_percent: 90.,
                    max_age_ms: 60_000,
                })
                .collect(),
        }],
    }
}

#[test]
fn selected_execution_reads_only_fresh_account_billing_and_settings() -> Result<()> {
    for (provider, expected, count) in [
        (Provider::Codex, "initialize\ninitialized\nserver/diagnostics\naccount/read\naccount/rateLimits/read\nconfig/read\n", 1),
        (Provider::Claude, "initialize\nget_binary_version\nget_hooks_listing\nget_settings\nget_usage\n", 1),
        (Provider::Antigravity, "/usage\n/hooks\n/config\n", 3),
    ] {
        let mut project = Project::try_new()?;
        let fixture = project.fixture(provider)?;
        let mut client = fixture.configured();
        let discovery = client.discover(&mut project.store, &project.workspace)?;
        client.accept_discovery(&discovery)?;
        let assignment = assignment(&discovery);
        let policy = policy(&discovery, &assignment);
        let root = fixture.executable.parent().unwrap();
        fs::write(root.join("trace-metadata"), "")?;
        let trace = std::net::UdpSocket::bind("127.0.0.1:0")?;
        trace.set_read_timeout(Some(std::time::Duration::from_secs(2)))?;
        if provider == Provider::Antigravity {
            fs::write(root.join("metadata-trace-port"), trace.local_addr()?.port().to_string())?;
        }
        let probe = MetadataProbe::start(client.provider, "test");
        let fresh = client.discover_for_execution(&mut project.store, &project.workspace, false, &assignment)?;
        assert_eq!(metadata_probe::process_count(), count, "{provider:?}");
        drop(probe);
        if provider == Provider::Antigravity {
            let mut requests = String::new();
            for _ in 0..count {
                let mut buffer = [0u8; 128];
                let size = trace.recv(&mut buffer)?;
                requests.push_str(std::str::from_utf8(&buffer[..size])?);
                requests.push('\n');
            }
            assert_eq!(requests, expected);
            let mut buffer = [0u8; 128];
            assert!(trace.recv(&mut buffer).is_err(), "No extra metadata process may run");
        } else {
            assert_eq!(fs::read_to_string(root.join("requests")).context("peer request trace")?, expected, "{provider:?}");
            assert_eq!(fs::read_to_string(root.join("processes")).context("peer process trace")?.lines().count(), count as usize);
        }
        fresh.authorize(&assignment, &policy)?;
        assert_eq!(fresh.capabilities(), discovery.capabilities());
        let mut missing = assignment.clone();
        missing.model.model = "missing-model".into();
        let probe = MetadataProbe::start(client.provider, "test");
        let error = client.discover_for_execution(&mut project.store, &project.workspace, false, &missing).err().unwrap();
        assert!(error.to_string().contains("not in the connected account's catalog"));
        assert_eq!(metadata_probe::process_count(), 0);
        drop(probe);
    }
    Ok(())
}

#[test]
fn invalid_connection_evidence_retries_full_discovery_once_then_returns_to_thin_reads() -> Result<()>
{
    for provider in [Provider::Codex, Provider::Claude, Provider::Antigravity] {
        for failed in [false, true] {
            let mut project = Project::try_new()?;
            let fixture = project.fixture(provider)?;
            let mut client = fixture.configured();
            let discovery = client.discover(&mut project.store, &project.workspace)?;
            client.accept_discovery(&discovery)?;
            let assignment = assignment(&discovery);
            let probe = MetadataProbe::start(client.provider, "test");
            client.discover(&mut project.store, &project.workspace)?;
            let full_processes = metadata_probe::process_count();
            drop(probe);
            if failed {
                client.reject_connection("The metadata request timed out.".into())?;
            } else {
                client.compatibility = None;
            }
            let probe = MetadataProbe::start(client.provider, "test");
            let recovered = client.discover_for_execution(
                &mut project.store,
                &project.workspace,
                false,
                &assignment,
            )?;
            assert_eq!(
                metadata_probe::process_count(),
                full_processes,
                "{provider:?}"
            );
            drop(probe);
            recovered.authorize(&assignment, &policy(&discovery, &assignment))?;
            {
                let connections = project.store.connections.read().unwrap();
                assert!(connections.clients[0].connection_error.is_none());
                assert!(connections.clients[0].compatibility.is_some());
            }
            let probe = MetadataProbe::start(client.provider, "test");
            client.discover_for_execution(
                &mut project.store,
                &project.workspace,
                false,
                &assignment,
            )?;
            assert_eq!(
                metadata_probe::process_count(),
                if provider == Provider::Antigravity {
                    3
                } else {
                    1
                }
            );
            drop(probe);
        }
    }
    Ok(())
}

#[test]
fn recovered_claude_connection_keeps_optional_hook_checks_optional_on_the_next_start() -> Result<()>
{
    let mut project = Project::try_new()?;
    let fixture = project.fixture(Provider::Claude)?;
    let mut client = fixture.configured();
    let discovery = client.discover(&mut project.store, &project.workspace)?;
    client.accept_discovery(&discovery)?;
    let assignment = assignment(&discovery);
    let policy = policy(&discovery, &assignment);
    client.reject_connection("The metadata request timed out.".into())?;
    project.mode(Provider::Claude, "hooks")?;
    let recovered = client.discover_for_execution(
        &mut project.store,
        &project.workspace,
        false,
        &assignment,
    )?;
    recovered.authorize(&assignment, &policy)?;
    let compatibility = recovered.compatibility();
    assert!(compatibility
        .unverified
        .iter()
        .any(|item| item == "hook isolation"));
    {
        let connections = project.store.connections.read().unwrap();
        assert!(connections.clients[0].connection_error.is_none());
        assert!(connections.clients[0].compatibility.is_some());
    }
    let root = fixture.executable.parent().unwrap();
    fs::write(root.join("trace-metadata"), "")?;
    let probe = MetadataProbe::start(client.provider, "test");
    let next = client.discover_for_execution(
        &mut project.store,
        &project.workspace,
        false,
        &assignment,
    )?;
    next.authorize(&assignment, &policy)?;
    assert_eq!(
        serde_json::to_value(next.compatibility())?,
        serde_json::to_value(compatibility)?
    );
    assert_eq!(metadata_probe::process_count(), 1);
    drop(probe);
    assert_eq!(fs::read_to_string(root.join("processes"))?, "process\n");
    assert_eq!(
        fs::read_to_string(root.join("requests"))?,
        "initialize\nget_binary_version\nget_hooks_listing\nget_settings\nget_usage\n"
    );
    Ok(())
}

#[test]
fn failed_execution_rechecks_keep_identity_and_settings_denials_and_update_the_reason() -> Result<()>
{
    for (provider, mode, reason) in [
        (Provider::Codex, "agents-enabled", "effective settings"),
        (
            Provider::Claude,
            "advisor-still-enabled",
            "billing and settings isolation",
        ),
        (
            Provider::Antigravity,
            "terminal-sandbox",
            "current inherited subscription settings",
        ),
    ] {
        for wrong_account in [false, true] {
            let mut project = Project::try_new()?;
            let fixture = project.fixture(provider)?;
            let mut client = fixture.configured();
            let discovery = client.discover(&mut project.store, &project.workspace)?;
            client.accept_discovery(&discovery)?;
            let mut assignment = assignment(&discovery);
            if wrong_account {
                client.account = Some("different-account".into());
                assignment.model.account = "different-account".into();
            } else {
                project.mode(provider, mode)?;
            }
            client.reject_connection("The metadata request timed out.".into())?;
            let error = client
                .discover_for_execution(&mut project.store, &project.workspace, false, &assignment)
                .err()
                .unwrap_or_else(|| {
                    panic!("{provider:?} must reject the fresh failure (wrong account: {wrong_account}, mode: {mode})")
                });
            assert!(
                format!("{error:#}").contains(if wrong_account {
                    "signed-in account differs"
                } else {
                    reason
                }),
                "{error:#}"
            );
            let connections = project.store.connections.read().unwrap();
            assert_eq!(
                connections.clients[0].connection_error.as_deref(),
                Some(error.to_string().as_str())
            );
            assert!(connections.clients[0].compatibility.is_none());
        }
    }
    Ok(())
}

#[test]
fn thin_execution_read_rechecks_connection_evidence_invalidated_during_io() -> Result<()> {
    use std::sync::{Arc, RwLock};

    let mut project = Project::try_new()?;
    let fixture = project.fixture(Provider::Codex)?;
    let mut client = fixture.configured();
    let discovery = client.discover(&mut project.store, &project.workspace)?;
    client.accept_discovery(&discovery)?;
    let assignment = assignment(&discovery);
    {
        let mut connections = project.store.connections.write().unwrap();
        connections.clients.push(client.clone());
        connections.catalog = discovery.capabilities();
    }
    let connections = project.store.connections.clone();
    let reason = "Required subscription settings could not be verified.";
    let metadata = crate::MetadataPolicy::new(
        Arc::new(RwLock::new(policy(&discovery, &assignment))),
        Box::new(move |_, _| {
            connections.write().unwrap().clients[0].reject_connection(reason.into())
        }),
    );
    metadata.set_connection_writer(Box::new(|_, _, _| Ok(())))?;
    project.store.set_metadata_policy(metadata);
    let root = client.executable.parent().unwrap();
    fs::write(root.join("trace-metadata"), "")?;
    client.discover_for_execution(&mut project.store, &project.workspace, false, &assignment)?;
    let requests = fs::read_to_string(root.join("requests"))?;
    assert_eq!(
        requests
            .lines()
            .filter(|line| *line == "model/list")
            .count(),
        1,
        "Evidence invalidated during a thin read requires exactly one full recheck"
    );
    let connections = project.store.connections.read().unwrap();
    assert!(connections.clients[0].compatibility.is_some());
    assert!(connections.clients[0].connection_error.is_none());
    Ok(())
}

#[test]
fn execution_fallback_keeps_a_label_changed_during_metadata_read() -> Result<()> {
    use std::sync::{Arc, RwLock};

    let mut project = Project::try_new()?;
    let fixture = project.fixture(Provider::Codex)?;
    let mut client = fixture.configured();
    let discovery = client.discover(&mut project.store, &project.workspace)?;
    client.accept_discovery(&discovery)?;
    client.label = Some("Original".into());
    let assignment = assignment(&discovery);
    {
        let mut connections = project.store.connections.write().unwrap();
        connections.clients.push(client.clone());
        connections.catalog = discovery.capabilities();
    }
    let connections = project.store.connections.clone();
    let metadata = crate::MetadataPolicy::new(
        Arc::new(RwLock::new(policy(&discovery, &assignment))),
        Box::new(move |_, _| {
            connections.write().unwrap().clients[0].label = Some("Renamed".into());
            Ok(())
        }),
    );
    metadata.set_connection_writer(Box::new(|_, client, _| {
        assert_eq!(client.label.as_deref(), Some("Renamed"));
        Ok(())
    }))?;
    project.store.set_metadata_policy(metadata);
    project.mode(Provider::Codex, "version-99.0.0")?;
    client.discover_for_execution(&mut project.store, &project.workspace, false, &assignment)?;
    let connections = project.store.connections.read().unwrap();
    assert_eq!(connections.clients[0].label.as_deref(), Some("Renamed"));
    assert_eq!(
        connections.clients[0].cli_version.as_deref(),
        Some("99.0.0")
    );
    Ok(())
}

#[test]
fn execution_fallback_cannot_replace_a_newer_failed_connection_check() -> Result<()> {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, RwLock};

    let mut project = Project::try_new()?;
    let fixture = project.fixture(Provider::Codex)?;
    let mut client = fixture.configured();
    let discovery = client.discover(&mut project.store, &project.workspace)?;
    client.accept_discovery(&discovery)?;
    let assignment = assignment(&discovery);
    {
        let mut connections = project.store.connections.write().unwrap();
        connections.clients.push(client.clone());
        connections.catalog = discovery.capabilities();
    }
    let mut rejected = client.clone();
    rejected.reject_connection("Required subscription settings could not be verified.".into())?;
    // Model a check completed after the fallback but published before it takes the cache lock.
    rejected.connection_checked_at_ns = u128::from(u64::MAX);
    let expected = serde_json::to_value(&rejected)?;
    let connections = project.store.connections.clone();
    let metadata = crate::MetadataPolicy::new(
        Arc::new(RwLock::new(policy(&discovery, &assignment))),
        Box::new(move |_, _| {
            connections.write().unwrap().clients[0] = rejected.clone();
            Ok(())
        }),
    );
    let saved = Arc::new(AtomicBool::new(false));
    let writer_called = saved.clone();
    metadata.set_connection_writer(Box::new(move |_, _, _| {
        writer_called.store(true, Ordering::SeqCst);
        Ok(())
    }))?;
    project.store.set_metadata_policy(metadata);
    project.mode(Provider::Codex, "version-99.0.0")?;
    let result =
        client.discover_for_execution(&mut project.store, &project.workspace, false, &assignment);
    assert!(
        !saved.load(Ordering::SeqCst),
        "Older evidence must not reach the settings writer"
    );
    let error = result
        .err()
        .expect("Older connection evidence must be rejected");
    assert!(error.to_string().contains("a newer check finished"));
    let connections = project.store.connections.read().unwrap();
    assert_eq!(serde_json::to_value(&connections.clients[0])?, expected);
    assert_eq!(connections.catalog, discovery.capabilities());
    Ok(())
}

#[test]
fn changed_execution_evidence_falls_back_once_then_uses_the_new_connection() -> Result<()> {
    for provider in [Provider::Codex, Provider::Claude, Provider::Antigravity] {
        let mut project = Project::try_new()?;
        let fixture = project.fixture(provider)?;
        let mut client = fixture.configured();
        let probe = MetadataProbe::start(client.provider, "test");
        let discovery = client.discover(&mut project.store, &project.workspace)?;
        let full_processes = metadata_probe::process_count();
        drop(probe);
        client.accept_discovery(&discovery)?;
        let assignment = assignment(&discovery);
        project.mode(provider, "version-99.0.0")?;
        if provider == Provider::Antigravity {
            // Slash metadata has no version field; replacement is detected before launching it.
            let bytes = fs::read(&client.executable)?;
            fs::remove_file(&client.executable)?;
            fs::write(&client.executable, bytes)?;
            fs::set_permissions(&client.executable, fs::Permissions::from_mode(0o700))?;
        }
        let probe = MetadataProbe::start(client.provider, "test");
        let refreshed = client.discover_for_execution(
            &mut project.store,
            &project.workspace,
            false,
            &assignment,
        )?;
        assert_eq!(refreshed.cli_version(), "99.0.0");
        let fallback_processes = metadata_probe::process_count();
        drop(probe);
        let probe = MetadataProbe::start(client.provider, "test");
        let next = client.discover_for_execution(
            &mut project.store,
            &project.workspace,
            false,
            &assignment,
        )?;
        assert_eq!(next.cli_version(), "99.0.0");
        let expected = if provider == Provider::Antigravity {
            3
        } else {
            1
        };
        assert_eq!(metadata_probe::process_count(), expected);
        assert_eq!(
            fallback_processes,
            full_processes
                + if provider == Provider::Antigravity {
                    0
                } else {
                    1
                },
            "Changed evidence must perform exactly one full read"
        );
        drop(probe);
    }
    Ok(())
}

#[test]
fn fresh_execution_reads_keep_account_quota_and_settings_rejections() -> Result<()> {
    for provider in [Provider::Codex, Provider::Claude, Provider::Antigravity] {
        let mut project = Project::try_new()?;
        let fixture = project.fixture(provider)?;
        let mut client = fixture.configured();
        let discovery = client.discover(&mut project.store, &project.workspace)?;
        client.accept_discovery(&discovery)?;
        let mut assignment = assignment(&discovery);
        let policy = policy(&discovery, &assignment);
        let original = client.account.clone();
        client.account = Some("other-account".into());
        assignment.model.account = "other-account".into();
        let error = client
            .discover_for_execution(&mut project.store, &project.workspace, false, &assignment)
            .err()
            .unwrap();
        assert!(
            error.to_string().contains("signed-in account differs"),
            "{error:#}"
        );
        client.account = original;
        assignment.model.account = client.account.clone().unwrap();
        project.mode(
            provider,
            if provider == Provider::Codex {
                "quota-empty"
            } else {
                "empty-quota"
            },
        )?;
        if let Ok(empty) = client.discover_for_execution(
            &mut project.store,
            &project.workspace,
            false,
            &assignment,
        ) {
            assert!(empty.authorize(&assignment, &policy).is_err());
        }
        let (mode, reason) = match provider {
            Provider::Codex => continue,
            Provider::Claude => ("advisor-still-enabled", "billing and settings isolation"),
            Provider::Antigravity => (
                "terminal-sandbox",
                "current inherited subscription settings",
            ),
        };
        project.mode(provider, mode)?;
        let error = client
            .discover_for_execution(&mut project.store, &project.workspace, false, &assignment)
            .err()
            .unwrap();
        assert!(error.to_string().contains(reason), "{error:#}");
    }
    Ok(())
}

#[test]
fn thin_execution_metadata_adds_caps_and_keeps_existing_values() -> Result<()> {
    use std::sync::{Arc, RwLock};

    for (provider, first_mode, next_mode, window) in [
        (Provider::Codex, "quota-weekly", "handoff", "300m"),
        (Provider::Claude, "weekly-only", "handoff", "300m"),
        (Provider::Antigravity, "handoff", "new-window", "daily"),
    ] {
        let mut project = Project::try_new()?;
        let fixture = project.fixture(provider)?;
        project.mode(provider, first_mode)?;
        let mut client = fixture.configured();
        let first = client.discover(&mut project.store, &project.workspace)?;
        client.accept_discovery(&first)?;
        let assignment = assignment(&first);
        let current = Arc::new(RwLock::new(policy(&first, &assignment)));
        let metadata = crate::MetadataPolicy::new(
            current.clone(),
            Box::new(|policy, observations| {
                for model in &mut policy.models {
                    for observation in observations {
                        if observation.bucket.product == model.model.product
                            && !model
                                .limits
                                .iter()
                                .any(|limit| limit.window == observation.bucket.window)
                        {
                            model.limits.push(crate::QuotaLimit {
                                window: observation.bucket.window.clone(),
                                max_percent: 90.,
                                max_age_ms: 60_000,
                                continue_until_reset: None,
                            });
                        }
                    }
                }
                Ok(())
            }),
        );
        project.store.set_metadata_policy(metadata);
        project.mode(provider, next_mode)?;
        let next = client.discover_for_execution(
            &mut project.store,
            &project.workspace,
            false,
            &assignment,
        )?;
        next.authorize(&assignment, &current.read().unwrap())?;
        {
            let mut policy = current.write().unwrap();
            let cap = policy.models[0]
                .limits
                .iter_mut()
                .find(|cap| cap.window == window)
                .unwrap();
            assert_eq!(cap.max_percent, 90.);
            cap.max_percent = 75.;
        }
        client.discover_for_execution(
            &mut project.store,
            &project.workspace,
            false,
            &assignment,
        )?;
        assert_eq!(
            current.read().unwrap().models[0]
                .limits
                .iter()
                .find(|cap| cap.window == window)
                .unwrap()
                .max_percent,
            75.
        );
    }
    Ok(())
}

#[test]
fn selecting_another_executable_with_the_same_version_requires_full_evidence() -> Result<()> {
    for provider in [Provider::Codex, Provider::Claude, Provider::Antigravity] {
        let mut project = Project::try_new()?;
        let fixture = project.fixture(provider)?;
        let mut client = fixture.configured();
        let discovery = client.discover(&mut project.store, &project.workspace)?;
        client.accept_discovery(&discovery)?;
        let assignment = assignment(&discovery);
        let replacement = client.executable.with_file_name("peer-replacement");
        fs::copy(&client.executable, &replacement)?;
        client.executable = replacement;
        assert!(
            !client.has_current_evidence(),
            "The previous path cannot verify another executable"
        );
        let probe = MetadataProbe::start(client.provider, "test");
        let next = client.discover_for_execution(
            &mut project.store,
            &project.workspace,
            false,
            &assignment,
        )?;
        assert_eq!(next.cli_version(), discovery.cli_version());
        assert!(
            metadata_probe::process_count()
                > if provider == Provider::Antigravity {
                    3
                } else {
                    1
                }
        );
        drop(probe);
    }
    Ok(())
}

#[test]
fn failed_cached_discovery_rechecks_metadata_but_still_rejects_an_unknown_model() -> Result<()> {
    let mut project = Project::try_new()?;
    let fixture = project.fixture(Provider::Codex)?;
    let mut client = fixture.configured();
    let discovery = client.discover(&mut project.store, &project.workspace)?;
    client.accept_discovery(&discovery)?;
    client.connection_evidence = None;
    client.reject_connection("The previous metadata request timed out".into())?;
    project
        .store
        .connections
        .write()
        .unwrap()
        .clients
        .push(client.clone());
    let mut missing = assignment(&discovery);
    missing.model.model = "missing-model".into();
    let root = fixture.executable.parent().unwrap();
    fs::write(root.join("trace-metadata"), "")?;
    let error = client
        .discover_for_execution(&mut project.store, &project.workspace, false, &missing)
        .err()
        .unwrap();
    assert!(error
        .to_string()
        .contains("not in the connected account's catalog"));
    let requests = fs::read_to_string(root.join("requests"))?;
    assert!(requests.lines().any(|request| request == "model/list"));
    assert!(!requests.lines().any(|request| request == "turn/start"));
    assert!(project.store.report(project.task.id)?.attempts.is_empty());
    Ok(())
}
