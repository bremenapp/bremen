use super::*;
use std::fs;

#[test]
fn resolves_the_cli_package_resource_before_the_legacy_helper() {
    let root = tempfile::tempdir().unwrap();
    let package = root.path().join("package");
    fs::create_dir_all(package.join("bin")).unwrap();
    fs::create_dir_all(package.join("codex-resources")).unwrap();
    fs::write(package.join("codex-package.json"), "{}").unwrap();
    let cli = package.join("bin/codex");
    fs::write(&cli, "").unwrap();
    let alias = root.path().join("codex");
    std::os::unix::fs::symlink(&cli, &alias).unwrap();
    let resource = package.join("codex-resources/codex-code-mode-host");
    let legacy = package.join("bin/codex-code-mode-host");
    fs::write(&legacy, "").unwrap();
    fs::write(&resource, "").unwrap();
    assert_eq!(
        super::host_program(&alias, root.path(), false).unwrap(),
        resource.canonicalize().unwrap()
    );
    fs::remove_file(&resource).unwrap();
    fs::create_dir(&resource).unwrap();
    assert_eq!(
        super::host_program(&alias, root.path(), false).unwrap(),
        legacy.canonicalize().unwrap()
    );
    // Metadata is required: an unrelated resources directory is not a package.
    fs::remove_dir(&resource).unwrap();
    fs::write(&resource, "").unwrap();
    fs::remove_file(package.join("codex-package.json")).unwrap();
    assert_eq!(
        super::host_program(&alias, root.path(), false).unwrap(),
        legacy.canonicalize().unwrap()
    );
}

#[test]
fn resolves_standalone_and_app_bundle_layouts() {
    let root = tempfile::tempdir().unwrap();
    let release = root.path().join("packages/standalone/releases/0.159.2");
    fs::create_dir_all(release.join("codex-resources")).unwrap();
    let cli = release.join("codex");
    let host = release.join("codex-resources/codex-code-mode-host");
    fs::write(&cli, "").unwrap();
    fs::write(&host, "").unwrap();
    assert_eq!(
        super::host_program(&cli, root.path(), false).unwrap(),
        host.canonicalize().unwrap()
    );
    fs::create_dir_all(release.join("bin")).unwrap();
    fs::write(release.join("codex-package.json"), "{}").unwrap();
    let bundled = release.join("CodexCLI.app/Contents/MacOS/codex");
    fs::create_dir_all(bundled.parent().unwrap()).unwrap();
    fs::write(&bundled, "").unwrap();
    assert_eq!(
        super::host_program(&bundled, root.path(), false).unwrap(),
        host.canonicalize().unwrap()
    );
}

#[test]
fn handshake_is_bounded_and_reaps_the_host_on_success_and_failure() {
    for mode in [
        "normal",
        "exit",
        "hang",
        "partial",
        "oversized",
        "wrong-version",
    ] {
        let root = tempfile::tempdir().unwrap();
        let host = root.path().join("codex-code-mode-host");
        crate::test_support::fixture_cache::script(
            &host,
            include_str!("../../../tests/support/codex_host.py"),
        )
        .unwrap();
        fs::write(root.path().join("host-mode"), mode).unwrap();
        // A fresh executable can take more than five seconds to start on
        // macOS. The first mode pays that with the production deadline; later
        // modes reuse the scanned file.
        let stalled = matches!(mode, "hang" | "partial");
        let timeout = Duration::from_secs(match mode {
            "normal" => 20,
            _ if stalled => 2,
            _ => 4,
        });
        let started = Instant::now();
        let result = super::handshake(&host, root.path(), timeout);
        assert_eq!(result.is_ok(), mode == "normal", "{mode}: {result:?}");
        if let Err(error) = &result {
            let timed_out = error
                .downcast_ref::<std::io::Error>()
                .is_some_and(|e| e.kind() == std::io::ErrorKind::TimedOut);
            assert_eq!(timed_out, stalled, "{mode}: {error:#}");
            if mode == "oversized" {
                assert!(
                    error.to_string().contains("exceeds the size limit"),
                    "{error:#}"
                );
            }
        }
        assert!(started.elapsed() < timeout + Duration::from_secs(3));
        let pid: i32 = fs::read_to_string(root.path().join("host-pid"))
            .unwrap_or_else(|e| panic!("{mode}: {e}; handshake: {result:?}"))
            .parse()
            .unwrap();
        if result.is_ok() {
            assert_eq!(
                // SAFETY: Signal 0 probes the host PID reported by this fixture without delivering a signal.
                unsafe { libc::kill(pid, 0) },
                -1,
                "successful handshake must reap the host"
            );
        }
        let deadline = Instant::now() + Duration::from_secs(3);
        // SAFETY: Signal 0 probes the fixture host; kill takes only scalar arguments.
        while unsafe { libc::kill(pid, 0) } == 0 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        // SAFETY: Signal 0 probes the fixture host without delivering a signal.
        assert_eq!(unsafe { libc::kill(pid, 0) }, -1, "host survived {mode}");
    }
}

#[test]
fn missing_and_non_executable_hosts_fail_without_a_handshake() {
    let root = tempfile::tempdir().unwrap();
    let host = root.path().join("codex-code-mode-host");
    assert!(super::handshake(&host, root.path(), Duration::from_secs(4))
        .unwrap_err()
        .to_string()
        .contains("missing"));
    fs::write(&host, "not executable").unwrap();
    assert!(super::handshake(&host, root.path(), Duration::from_secs(4))
        .unwrap_err()
        .to_string()
        .contains("cannot start"));
}

#[test]
fn manager_override_uses_the_sibling_only_for_metadata_free_standalone_installs() {
    let root = tempfile::tempdir().unwrap();
    let release = root.path().join("packages/standalone/releases/0.159.2");
    fs::create_dir_all(release.join("codex-resources")).unwrap();
    let cli = release.join("codex");
    let resource = release.join("codex-resources/codex-code-mode-host");
    fs::write(&cli, "").unwrap();
    fs::write(&resource, "").unwrap();
    // An inherited manager flag overrides standalone ancestry in the official
    // CLI. A resource cannot hide its missing sibling from the startup check.
    let expected = release.canonicalize().unwrap().join("codex-code-mode-host");
    let host = super::host_program(&cli, root.path(), true).unwrap();
    assert_eq!(host, expected);
    assert!(super::handshake(&host, root.path(), Duration::from_secs(4))
        .unwrap_err()
        .to_string()
        .contains("missing"));
    fs::write(&expected, "").unwrap();
    assert_eq!(
        super::host_program(&cli, root.path(), true).unwrap(),
        expected
    );
    assert_eq!(
        super::host_program(&cli, root.path(), false).unwrap(),
        resource.canonicalize().unwrap()
    );
    // Modern package resources retain priority even when the launcher is npm.
    fs::create_dir(release.join("bin")).unwrap();
    fs::write(release.join("codex-package.json"), "{}").unwrap();
    let packaged_cli = release.join("bin/codex");
    fs::write(&packaged_cli, "").unwrap();
    assert_eq!(
        super::host_program(&packaged_cli, root.path(), true).unwrap(),
        resource.canonicalize().unwrap()
    );
}

#[test]
fn task_lead_starts_only_without_subagents_and_command_tools() {
    let mut spec = crate::supervisor::ProcessCommand::new("codex".into());
    restrict_lead(&mut spec);
    // Read the arguments back as Codex's effective configuration.
    let mut features = serde_json::Map::new();
    for pair in spec.args.windows(2) {
        if pair[0] == "--disable" {
            features.insert(pair[1].to_str().unwrap().into(), Value::Bool(false));
        }
    }
    let agents_off = spec
        .args
        .windows(2)
        .any(|pair| pair == ["-c", "agents.enabled=false"]);
    let config = serde_json::json!({"agents": {"enabled": !agents_off}, "features": features});
    lead_settings(&config).unwrap();
    for feature in LEAD_DISABLED {
        for value in [Value::Bool(true), Value::Null] {
            let mut changed = config.clone();
            changed["features"][feature] = value;
            let error = lead_settings(&changed).unwrap_err().to_string();
            assert!(error.contains(feature), "{error}");
        }
    }
    let mut agents = config;
    agents["agents"]["enabled"] = Value::Bool(true);
    assert!(lead_settings(&agents).is_err());
}

/// The locked test CLI's own host must complete Bremen's handshake, so a pin
/// bump that changes the host protocol fails `scripts/check-cli.sh`.
#[test]
#[ignore = "needs the locked test CLI that scripts/check-cli.sh installs"]
fn locked_code_mode_host_opens_a_session() {
    let modules =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools/test-cli/node_modules/@openai");
    let cli = fs::read_dir(&modules)
        .expect("run scripts/check-cli.sh --prepare first")
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| {
            path.file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with("codex-darwin-"))
        })
        .flat_map(|package| fs::read_dir(package.join("vendor")).into_iter().flatten())
        .filter_map(|entry| entry.ok().map(|entry| entry.path().join("bin/codex")))
        .find(|cli| cli.is_file())
        .expect("the locked native Codex binary is missing");
    let root = tempfile::tempdir().unwrap();
    let host = super::host_program(&cli, root.path(), true).unwrap();
    // A fresh 60 MB executable can take seconds to pass Gatekeeper.
    super::handshake(&host, root.path(), Duration::from_secs(30)).unwrap();
}
