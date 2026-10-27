use super::Client;
use crate::providers::metadata_probe::{self, MetadataProbe};
use crate::providers::usage_session::UsageSession;
use crate::test_support::{Project, Provider};
use anyhow::Result;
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
        let probe = MetadataProbe::start(client.provider, "test");
        client.discover_for_catalog(&mut project.store, &project.workspace, false)?;
        assert_eq!(metadata_probe::process_count(), warm);
        drop(probe);
        let probe = MetadataProbe::start(client.provider, "test");
        client.discover_for_execution(&mut project.store, &project.workspace, false)?;
        assert_eq!(metadata_probe::process_count(), warm);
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
