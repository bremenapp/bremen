use super::Client;
use crate::providers::metadata_probe::{self, MetadataProbe};
use crate::providers::usage_session::UsageSession;
use crate::test_support::{Project, Provider};
use anyhow::{Context, Result};
use std::fs;
use std::os::unix::fs::PermissionsExt;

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
        client.read_usage(&mut project.store, &project.workspace)?;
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
        client.read_usage(&mut project.store, &project.workspace)?;
        assert_eq!(fs::read_to_string(root.join("processes"))?, "process\n");
        drop(session);
        client.account = Some("different-account".into());
        assert!(client
            .read_usage(&mut project.store, &project.workspace)
            .unwrap_err()
            .to_string()
            .contains("account changed"));
    }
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
    const CHILD: &str = "SITTA_TEST_ANTIGRAVITY_CONFIG_HOME";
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
        r#"{"mcpServers":{"sitta_team":{"serverUrl":"http://127.0.0.1:1"}}}"#,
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
        client.read_usage(&mut reader, &project.workspace)?;
        assert_eq!(metadata_probe::process_count(), 0);
        drop(probe);
        session.abort(&mut project.store)?;
        let probe = MetadataProbe::start(client.provider, "test");
        client.read_usage(&mut reader, &project.workspace)?;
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
        client.compatibility = None;
        let probe = MetadataProbe::start(client.provider, "test");
        let error = client.discover_for_execution(&mut project.store, &project.workspace, false, &assignment).err().unwrap();
        assert!(error.to_string().contains("no successful connection check"));
        client.reject_connection("Required subscription settings could not be verified.".into())?;
        let error = client.discover_for_execution(&mut project.store, &project.workspace, false, &assignment).err().unwrap();
        assert!(error.to_string().contains("Required subscription settings"));
        assert_eq!(metadata_probe::process_count(), 0);
        drop(probe);
    }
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
            Provider::Claude => ("hooks", "hook isolation"),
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
