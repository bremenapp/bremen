use super::*;
use std::{
    fs,
    os::unix::fs::{symlink, PermissionsExt},
};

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
    symlink(&cli, &alias).unwrap();
    let resource = package.join("codex-resources/codex-code-mode-host");
    let legacy = package.join("bin/codex-code-mode-host");
    fs::write(&legacy, "").unwrap();
    fs::write(&resource, "").unwrap();
    assert_eq!(
        host_program(&alias, root.path(), false).unwrap(),
        resource.canonicalize().unwrap()
    );
    fs::remove_file(&resource).unwrap();
    fs::create_dir(&resource).unwrap();
    assert_eq!(
        host_program(&alias, root.path(), false).unwrap(),
        legacy.canonicalize().unwrap()
    );
    // Metadata is required: an unrelated resources directory is not a package.
    fs::remove_dir(&resource).unwrap();
    fs::write(&resource, "").unwrap();
    fs::remove_file(package.join("codex-package.json")).unwrap();
    assert_eq!(
        host_program(&alias, root.path(), false).unwrap(),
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
        host_program(&cli, root.path(), false).unwrap(),
        host.canonicalize().unwrap()
    );
    fs::create_dir_all(release.join("bin")).unwrap();
    fs::write(release.join("codex-package.json"), "{}").unwrap();
    let bundled = release.join("CodexCLI.app/Contents/MacOS/codex");
    fs::create_dir_all(bundled.parent().unwrap()).unwrap();
    fs::write(&bundled, "").unwrap();
    assert_eq!(
        host_program(&bundled, root.path(), false).unwrap(),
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
        fs::write(&host, include_str!("../../../tests/support/codex_host.py")).unwrap();
        fs::set_permissions(&host, fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(root.path().join("host-mode"), mode).unwrap();
        // Use the runtime deadline: a fresh executable can take more than
        // five seconds to start on macOS, before the peer writes any bytes.
        let timeout = RPC_WAIT;
        let started = Instant::now();
        let result = handshake(&host, root.path(), timeout);
        assert_eq!(result.is_ok(), mode == "normal", "{mode}: {result:?}");
        assert!(started.elapsed() < timeout + Duration::from_secs(3));
        let pid: i32 = fs::read_to_string(root.path().join("host-pid"))
            .unwrap_or_else(|e| panic!("{mode}: {e}; handshake: {result:?}"))
            .parse()
            .unwrap();
        if result.is_ok() {
            assert_eq!(
                unsafe { libc::kill(pid, 0) },
                -1,
                "successful handshake must reap the host"
            );
        }
        let deadline = Instant::now() + Duration::from_secs(3);
        while unsafe { libc::kill(pid, 0) } == 0 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(unsafe { libc::kill(pid, 0) }, -1, "host survived {mode}");
    }
}

#[test]
fn missing_and_non_executable_hosts_fail_without_a_handshake() {
    let root = tempfile::tempdir().unwrap();
    let host = root.path().join("codex-code-mode-host");
    assert!(handshake(&host, root.path(), RPC_WAIT)
        .unwrap_err()
        .to_string()
        .contains("missing"));
    fs::write(&host, "not executable").unwrap();
    assert!(handshake(&host, root.path(), RPC_WAIT)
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
    let host = host_program(&cli, root.path(), true).unwrap();
    assert_eq!(host, expected);
    assert!(handshake(&host, root.path(), RPC_WAIT)
        .unwrap_err()
        .to_string()
        .contains("missing"));
    fs::write(&expected, "").unwrap();
    assert_eq!(host_program(&cli, root.path(), true).unwrap(), expected);
    assert_eq!(
        host_program(&cli, root.path(), false).unwrap(),
        resource.canonicalize().unwrap()
    );
    // Modern package resources retain priority even when the launcher is npm.
    fs::create_dir(release.join("bin")).unwrap();
    fs::write(release.join("codex-package.json"), "{}").unwrap();
    let packaged_cli = release.join("bin/codex");
    fs::write(&packaged_cli, "").unwrap();
    assert_eq!(
        host_program(&packaged_cli, root.path(), true).unwrap(),
        resource.canonicalize().unwrap()
    );
}
