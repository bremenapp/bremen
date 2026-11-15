#![cfg(target_os = "macos")]
#[allow(
    dead_code,
    reason = "Each test target uses only part of the shared fixtures."
)]
mod support;
use anyhow::Result;
use app_core::providers::{Client, CompatibilityError, CompatibilityStatus, Provider};

#[test]
fn claude_cached_usage_requires_previous_billing_evidence() -> Result<()> {
    let mut project = support::Project::try_new()?;
    let fixture = project.fixture(support::Provider::Claude)?;
    let client = Client::new(Provider::Claude, fixture.executable);
    project.mode(support::Provider::Claude, "missing-extra")?;
    let error = client
        .discover(&mut project.store, &project.workspace)
        .err()
        .expect("A new account needs explicit billing evidence");
    assert!(error.is::<CompatibilityError>());
    assert!(format!("{error:#}").contains("additional-billing status"));
    project.mode(support::Provider::Claude, "")?;
    client.discover(&mut project.store, &project.workspace)?;
    project.mode(support::Provider::Claude, "missing-extra")?;
    let discovery = client.discover(&mut project.store, &project.workspace)?;
    assert_eq!(
        discovery.compatibility().status,
        CompatibilityStatus::TestedVersion
    );
    assert!(!client
        .executable
        .parent()
        .unwrap()
        .join("submitted")
        .exists());
    Ok(())
}

#[test]
fn connection_checks_capabilities_without_model_turns() -> Result<()> {
    for (provider, fixture, version, failures, optional) in [
        (
            Provider::Codex,
            support::Provider::Codex,
            "0.153.4",
            vec![
                ("missing-account-protocol", "account and usage queries"),
                ("missing-hook-protocol", "hook trust query"),
                ("missing-approval-protocol", "tool approval requests"),
                ("missing-fallback-protocol", "model fallback isolation"),
                (
                    "missing-resume-model",
                    "explicit model selection on thread resume",
                ),
                (
                    "missing-resume-provider",
                    "explicit model selection on thread resume",
                ),
                (
                    "changed-resume-model-type",
                    "explicit model selection on thread resume",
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
                ("signed-out", "Codex is signed out. Run \"codex login\""),
                (
                    "apikey",
                    "Codex is not using a ChatGPT subscription. Run \"codex login\"",
                ),
                ("wrong-account", "billing evidence"),
                ("missing-reset", "billing evidence"),
            ],
            vec![("missing-hidden-protocol", "Codex source metadata")],
        ),
        (
            Provider::Claude,
            support::Provider::Claude,
            "2.1.300",
            vec![
                (
                    "signed-out",
                    "Claude Code is signed out. Run \"claude auth login\"",
                ),
                (
                    "apikey",
                    "Claude Code is not using a Claude Pro or Max subscription. Run \"claude auth login\"",
                ),
                (
                    "bedrock",
                    "Claude Code is not using a Claude Pro or Max subscription.",
                ),
                (
                    "no-rate-limits",
                    "Claude Code is not using a Claude Pro or Max subscription.",
                ),
                (
                    "plan-team",
                    "Claude Code is signed in with a plan Bremen does not support.",
                ),
                ("advisor-still-enabled", "settings isolation"),
                ("ultracode-still-enabled", "settings isolation"),
                ("wrong-permission-mode", "host tool approval mode"),
                ("queued", "queued-input cancellation receipt"),
                (
                    "missing-cancel-receipt",
                    "queued-input cancellation receipt",
                ),
            ],
            vec![
                ("hooks", "hook isolation"),
                ("missing-permission-metadata", "permission rule metadata"),
                ("foreign-mcp", "external tool isolation"),
                ("missing-skills", "inherited skill catalog"),
            ],
        ),
    ] {
        let mut project = support::Project::try_new()?;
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
        let baseline: Vec<&str> = if provider == Provider::Codex {
            vec!["Codex desktop visibility"]
        } else {
            vec![]
        };
        assert_eq!(discovery.compatibility().unverified, baseline);
        // An optional capability connects and is named, with the status and
        // every required check unchanged.
        for (mode, feature) in optional {
            project.mode(fixture, mode)?;
            let discovery = client
                .discover(&mut project.store, &project.workspace)
                .map_err(|error| anyhow::anyhow!("{mode}: {error:#}"))?;
            let compatibility = discovery.compatibility();
            assert_eq!(compatibility.status, CompatibilityStatus::TestedVersion);
            let mut expected = baseline.clone();
            expected.push(feature);
            assert_eq!(compatibility.unverified, expected, "{mode}");
        }
        if provider == Provider::Claude {
            for mode in ["weekly-only", "missing-window"] {
                project.mode(fixture, mode)?;
                let discovery = client.discover(&mut project.store, &project.workspace)?;
                assert_eq!(
                    discovery.observations().len(),
                    if mode == "weekly-only" { 1 } else { 2 }
                );
            }
        }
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
            // Every failure here runs a tested version, so the version is not the cause.
            assert!(!message.contains("Tested versions"), "{message}");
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

#[test]
fn catalog_exclusions_preserve_valid_models_and_connection_evidence() -> Result<()> {
    use app_core::providers::{MissingModelReason, ModelExclusionReason};
    for (provider, fixture, expected) in [
        (Provider::Codex, support::Provider::Codex, 1),
        (Provider::Claude, support::Provider::Claude, 2),
    ] {
        let mut project = support::Project::try_new()?;
        let fixture_client = project.fixture(fixture)?;
        let client = Client::new(provider, fixture_client.executable);
        project.mode(fixture, "mixed-models")?;
        let discovery = client.discover(&mut project.store, &project.workspace)?;
        assert_eq!(discovery.capabilities().len(), expected);
        let report = discovery.model_catalog();
        assert!(report.observed);
        assert_eq!(
            report.missing_model_reason,
            MissingModelReason::CliVersionAndAccount
        );
        assert_eq!(report.excluded.len(), 2);
        assert!(report
            .excluded
            .iter()
            .any(|e| e.reason == ModelExclusionReason::InvalidMetadata));
        if provider == Provider::Claude {
            assert!(discovery
                .capabilities()
                .iter()
                .any(|m| m.model.model == "claude-fable-5-1"));
        }
        project.mode(fixture, "all-invalid-models")?;
        let error = client
            .discover(&mut project.store, &project.workspace)
            .err()
            .unwrap();
        let error = error.downcast_ref::<CompatibilityError>().unwrap();
        assert!(error.model_catalog.observed);
        assert!(!error.model_catalog.excluded.is_empty());
        for marker in ["submitted", "turn-requests", "thread-requests"] {
            assert!(!client.executable.parent().unwrap().join(marker).exists());
        }
    }
    Ok(())
}

#[test]
fn codex_catalog_rejects_invalid_pagination_and_preserves_diagnostics() -> Result<()> {
    use app_core::providers::ModelExclusionReason;
    let mut project = support::Project::try_new()?;
    let fixture = support::Provider::Codex;
    let fixture_client = project.fixture(fixture)?;
    let client = Client::new(Provider::Codex, fixture_client.executable);
    for suffix in ["number", "object", "empty"] {
        project.mode(fixture, &format!("catalog-cursor-{suffix}"))?;
        let error = client
            .discover(&mut project.store, &project.workspace)
            .err()
            .expect("invalid cursor must not truncate the model catalog");
        let error = error.downcast_ref::<CompatibilityError>().unwrap();
        assert!(error.to_string().contains("model catalog pagination"));
        assert!(error.model_catalog.observed);
        assert!(error.model_catalog.excluded.iter().any(|entry| {
            entry.model.as_deref() == Some("bad-model")
                && entry.reason == ModelExclusionReason::InvalidMetadata
        }));
    }
    for suffix in ["null", "missing"] {
        project.mode(fixture, &format!("catalog-cursor-{suffix}"))?;
        let discovery = client.discover(&mut project.store, &project.workspace)?;
        assert_eq!(discovery.capabilities().len(), 1);
    }
    for marker in ["submitted", "turn-requests", "thread-requests"] {
        assert!(!client.executable.parent().unwrap().join(marker).exists());
    }
    Ok(())
}

/// Explicit opt-in smoke check of installed CLIs; never sends a prompt or tools.
#[test]
#[ignore = "requires at least one of APP_CODEX_BIN or APP_CLAUDE_BIN; metadata only"]
fn installed_cli_compatibility_without_model_calls() -> Result<()> {
    let root = tempfile::tempdir()?;
    let mut store = app_core::Store::open(&root.path().join("metadata.sqlite"))?;
    let mut checked = 0;
    for (provider, variable) in [
        (Provider::Codex, "APP_CODEX_BIN"),
        (Provider::Claude, "APP_CLAUDE_BIN"),
    ] {
        let Some(executable) = std::env::var_os(variable) else {
            continue;
        };
        checked += 1;
        let client = Client::new(provider, executable.into());
        match client.discover(&mut store, root.path()) {
            Ok(discovery) => eprintln!(
                "{provider:?} {}: {:?}; models={:?}; catalog={:?}",
                discovery.cli_version(),
                discovery.compatibility(),
                discovery
                    .capabilities()
                    .iter()
                    .map(|c| &c.model.model)
                    .collect::<Vec<_>>(),
                discovery.model_catalog()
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
    assert!(checked > 0, "Set a CLI path to run its metadata check");
    Ok(())
}
