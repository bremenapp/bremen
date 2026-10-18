#![cfg(target_os = "macos")]
#[allow(dead_code)]
mod support;
use anyhow::Result;
use sitta_core::providers::{Client, CompatibilityError, CompatibilityStatus, Provider};

#[test]
fn connection_checks_capabilities_without_model_turns() -> Result<()> {
    for (provider, fixture, version, failures) in [
        (
            Provider::Codex,
            support::Provider::Codex,
            "0.153.4",
            vec![
                ("missing-account-protocol", "account and usage queries"),
                ("missing-approval-protocol", "tool approval requests"),
                ("missing-fallback-protocol", "model fallback isolation"),
                ("missing-hidden-protocol", "durable hidden threads"),
                (
                    "missing-resume-fallback",
                    "model fallback isolation on thread resume",
                ),
                ("changed-approval-enum", "host-controlled permissions"),
                ("changed-fallback-type", "model fallback isolation"),
                ("unknown-fallback-constraint", "model fallback isolation"),
                (
                    "conflicting-fallback-constraints",
                    "model fallback isolation",
                ),
                ("ambiguous-fallback-oneof", "model fallback isolation"),
                ("unknown-fallback-oneof", "model fallback isolation"),
                ("unconstrained-fallback-oneof", "model fallback isolation"),
                (
                    "unknown-referenced-fallback-oneof",
                    "model fallback isolation",
                ),
                ("changed-request-params", "host-controlled permissions"),
                ("missing-stop-protocol", "background process cleanup"),
                ("missing-usage-protocol", "termination and usage events"),
                ("agents-enabled", "feature isolation"),
                ("apikey", "API-key exclusion"),
                ("wrong-account", "billing evidence"),
                ("missing-reset", "billing evidence"),
            ],
        ),
        (
            Provider::Claude,
            support::Provider::Claude,
            "2.1.300",
            vec![
                ("apikey", "API-key exclusion"),
                ("hooks", "hook isolation"),
                ("advisor-still-enabled", "settings isolation"),
                ("ultracode-still-enabled", "settings isolation"),
                ("missing-native-rule", "per-tool approval rules"),
                ("inactive-native-rule", "per-tool approval rules"),
                ("wrong-permission-mode", "host tool approval mode"),
                ("foreign-mcp", "external tool isolation"),
                ("missing-skills", "inherited skill catalog"),
                ("queued", "queued-input cancellation receipt"),
                (
                    "missing-cancel-receipt",
                    "queued-input cancellation receipt",
                ),
                ("missing-window", "billing evidence"),
                ("missing-extra", "additional-billing status"),
            ],
        ),
        (
            Provider::Gemini,
            support::Provider::Gemini,
            "1.4.0",
            vec![
                ("credits-mismatch", "billing and settings isolation"),
                ("api-auth", "subscription account identity"),
                (
                    "wrong-stream-model",
                    "stream initialization and process exit",
                ),
                (
                    "metadata-exit-fails",
                    "stream initialization and process exit",
                ),
                (
                    "missing-hook-PreToolUse",
                    "approval, completion and Stop hooks",
                ),
                (
                    "missing-hook-PostToolUse",
                    "approval, completion and Stop hooks",
                ),
                ("missing-hook-Stop", "approval, completion and Stop hooks"),
                ("native-bad-hooks", "approval, completion and Stop hooks"),
            ],
        ),
    ] {
        let mut project = support::Project::new()?;
        let fixture_client = project.fixture(fixture)?;
        let client = Client::new(provider, fixture_client.executable);
        let discovery = client.discover(&mut project.store, &project.workspace)?;
        assert_eq!(
            discovery.compatibility().status,
            CompatibilityStatus::TestedVersion
        );
        project.mode(fixture, &format!("version-{version}"))?;
        let discovery = client.discover(&mut project.store, &project.workspace)?;
        assert_eq!(discovery.cli_version(), version);
        assert_eq!(
            discovery.compatibility().status,
            CompatibilityStatus::CapabilitiesVerified
        );
        for (mode, missing) in failures {
            project.mode(fixture, mode)?;
            let error = client
                .discover(&mut project.store, &project.workspace)
                .err()
                .expect(mode);
            assert!(
                error.downcast_ref::<CompatibilityError>().is_some(),
                "{mode}: {error:#}"
            );
            let message = format!("{error:#}");
            assert!(message.contains(missing), "{mode}: {message}");
            assert!(message.contains("tested versions:"), "{message}");
            assert!(!message.contains("provider event stream closed"));
        }
        let directory = client.executable.parent().unwrap();
        for marker in ["submitted", "turn-requests", "thread-requests"] {
            assert!(
                !directory.join(marker).exists(),
                "discovery submitted work: {marker}"
            );
        }
    }
    Ok(())
}

/// Explicit opt-in smoke check of installed CLIs; never sends a prompt or tools.
#[test]
#[ignore = "requires SITTA_CODEX_BIN, SITTA_CLAUDE_BIN and SITTA_GEMINI_BIN; metadata only"]
fn installed_cli_compatibility_without_model_calls() -> Result<()> {
    let root = tempfile::tempdir()?;
    let mut store = sitta_core::Store::open(&root.path().join("metadata.sqlite"))?;
    for (provider, variable) in [
        (Provider::Codex, "SITTA_CODEX_BIN"),
        (Provider::Claude, "SITTA_CLAUDE_BIN"),
        (Provider::Gemini, "SITTA_GEMINI_BIN"),
    ] {
        let executable = std::env::var_os(variable).expect(variable);
        let client = Client::new(provider, executable.into());
        match client.discover(&mut store, root.path()) {
            Ok(discovery) => eprintln!(
                "{provider:?} {}: {:?}",
                discovery.cli_version(),
                discovery.compatibility().status
            ),
            Err(error) => {
                assert!(
                    error.downcast_ref::<CompatibilityError>().is_some(),
                    "unclassified failure: {error:#}"
                );
                eprintln!("{error}");
            }
        }
    }
    Ok(())
}
