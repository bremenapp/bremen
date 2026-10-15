use super::*;
use serde_json::json;

#[test]
fn releases_never_expand_the_adapter_allowlist() {
    let root = tempfile::tempdir().unwrap();
    let mut manager = Manager::new(root.path());
    let client = Client {
        provider: Provider::Codex,
        executable: root.path().join("codex"),
    };
    {
        let mut state = manager.state.lock().unwrap();
        let row = &mut state.rows[0];
        row.executable = Some(client.executable.clone());
        row.installed = Some("0.159.0".into());
        row.latest = Some("99.0.0".into());
        row.checked_ms = Some(100);
        row.check_error = Some("offline".into());
    }
    let snapshot = manager.snapshot(&[client], &[], false);
    assert_eq!(snapshot.rows[0]["latest"], "99.0.0");
    assert_eq!(snapshot.rows[0]["latest_supported"], false);
    assert_eq!(snapshot.rows[0]["update_available"], true);
    assert_eq!(snapshot.rows[0]["new_release_available"], true);
    assert_eq!(snapshot.rows[0]["checked_ms"], 100);
    assert!(manager.install(Provider::Codex, "99.0.0", None).is_err());
    assert!(manager.worker.is_none());
}

#[test]
fn release_metadata_requires_exact_stable_asset_and_digest() {
    let release = json!({"tag_name":"rust-v0.159.2", "assets":[{"name":"package", "digest": format!("sha256:{}", "a".repeat(64)), "browser_download_url":"https://releases.openai.com/codex/releases/0.159.2/package"}]});
    assert!(release_asset(&release, "rust-v0.159.2", "package").is_ok());
    assert!(release_asset(&release, "rust-v0.159.0", "package").is_err());
    assert!(release_asset(&release, "rust-v0.159.2", "missing").is_err());
    let mut pre = release.clone();
    pre["prerelease"] = json!(true);
    assert!(release_asset(&pre, "rust-v0.159.2", "package").is_err());
    let mut no_hash = release;
    no_hash["assets"][0]["digest"] = Value::Null;
    assert!(release_asset(&no_hash, "rust-v0.159.2", "package").is_err());
}

#[test]
fn downloaded_payload_and_archive_paths_are_checked_before_execution() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("payload");
    fs::write(&path, b"abc").unwrap();
    assert!(verify(
        &path,
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    )
    .is_ok());
    assert!(verify(&path, &"0".repeat(64)).is_err());
    assert!(verify(&path, "missing").is_err());
    assert!(safe_members("./bin/codex\ncodex-resources/host\n").is_ok());
    for list in ["../outside", "/absolute", "bin/../../outside", ""] {
        assert!(safe_members(list).is_err());
    }
    assert!(!trusted_url(
        "https://downloads.claude.ai.evil/claude-code-releases/latest"
    ));
    assert!(!trusted_url(
        "http://downloads.claude.ai/claude-code-releases/latest"
    ));
}

#[test]
fn version_comparison_is_numeric_and_rejects_unstable_or_ambiguous_output() {
    assert!(version("1.10.0").unwrap() > version("1.9.99").unwrap());
    assert_eq!(
        parse_version(Provider::Claude, "2.1.286 (Claude Code)\n").unwrap(),
        "2.1.286"
    );
    assert_eq!(
        parse_version(Provider::Codex, "codex-cli 0.159.2").unwrap(),
        "0.159.2"
    );
    for text in ["1.2.3-beta", "1.2.3\n2.0.0", "../../1", "", "1.2"] {
        assert!(version(text).is_err());
    }
}

#[test]
fn failed_activation_retains_previous_connection_and_prepared_download_for_retry() {
    let dir = tempfile::tempdir().unwrap();
    let manager = Manager::new(dir.path());
    fs::create_dir_all(&manager.root).unwrap();
    let executable = manager.root.join("claude");
    fs::write(&executable, "binary").unwrap();
    {
        let mut state = manager.state.lock().unwrap();
        state.rows[1].executable = Some(PathBuf::from("/old/claude"));
        state.rows[1].installed = Some("2.1.286".into());
        state.rows[1].prepared = Some(Prepared {
            version: "2.1.286".into(),
            executable: executable.clone(),
            source: Some(PathBuf::from("/old/claude")),
            auto_apply: true,
        });
    }
    manager.applied(Provider::Claude, &Err(anyhow::anyhow!("auth failed")));
    assert!(!manager.prepared(Provider::Claude).unwrap().auto_apply);
    assert_eq!(
        manager.state.lock().unwrap().rows[1].executable.as_deref(),
        Some(Path::new("/old/claude"))
    );
    let reopened = Manager::new(dir.path());
    assert_eq!(
        reopened.prepared(Provider::Claude).unwrap().executable,
        executable
    );
    manager.applied(Provider::Claude, &Ok(()));
    assert!(manager.prepared(Provider::Claude).is_err());
    assert_eq!(
        manager.state.lock().unwrap().rows[1].executable.as_deref(),
        Some(executable.as_path())
    );
}

#[test]
fn prune_only_removes_unused_managed_releases() {
    let dir = tempfile::tempdir().unwrap();
    let manager = Manager::new(dir.path());
    for path in [
        "codex-current",
        "codex-previous",
        "codex-unused",
        "user-data",
        "codex-unowned",
        ".download-abandoned",
    ] {
        fs::create_dir_all(manager.root.join(path)).unwrap();
        if path != "user-data" && path != "codex-unowned" {
            fs::write(manager.root.join(path).join(".sitta-cli-owned"), OWNERSHIP).unwrap();
        }
    }
    fs::create_dir(manager.root.join("codex-current/bin")).unwrap();
    fs::write(manager.root.join("codex-current/bin/codex"), "binary").unwrap();
    let alias = dir.path().join("external-alias");
    std::os::unix::fs::symlink(manager.root.join("codex-current/bin/codex"), &alias).unwrap();
    manager.prune(
        &[Client {
            provider: Provider::Codex,
            executable: alias,
        }],
        &[Client {
            provider: Provider::Codex,
            executable: manager.root.join("codex-previous/bin/codex"),
        }],
    );
    assert!(manager.root.join("codex-current").exists());
    assert!(manager.root.join("codex-previous").exists());
    assert!(manager.root.join("user-data").exists());
    assert!(manager.root.join("codex-unowned").exists());
    assert!(!manager.root.join("codex-unused").exists());
    assert!(!manager.root.join(".download-abandoned").exists());
}

#[test]
fn utility_cancellation_stops_process_before_returning() {
    let dir = tempfile::tempdir().unwrap();
    let mut command = Command::new("/bin/sleep");
    command.arg("60");
    let start = Instant::now();
    assert!(run(command, dir.path(), &AtomicBool::new(true), 60, 1024).is_err());
    assert!(start.elapsed() < Duration::from_secs(2));
}

#[test]
#[ignore = "downloads official supported CLI packages into a temporary folder; no login or model calls"]
fn official_supported_packages_install_without_changing_global_clients() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let cancel = AtomicBool::new(false);
    for provider in PROVIDERS {
        let latest = latest(provider, directory.path(), &cancel)?;
        eprintln!(
            "{}: latest release {latest}; installing validated {}",
            name(provider),
            latest_supported(provider)
        );
        let binary = install(
            provider,
            latest_supported(provider),
            directory.path(),
            &cancel,
        )?;
        assert_eq!(
            inspect(&binary, provider, &cancel)?,
            latest_supported(provider)
        );
        if provider == Provider::Codex {
            let root = binary.parent().unwrap().parent().unwrap();
            ensure!(
                root.join("codex-package.json").is_file(),
                "missing Codex package metadata"
            );
            ensure!(
                root.join("codex-resources/codex-code-mode-host").is_file()
                    || root.join("bin/codex-code-mode-host").is_file(),
                "missing Codex code-mode host"
            );
        }
    }
    Ok(())
}

#[test]
fn cancelled_download_cannot_auto_apply_even_if_completion_won_the_race() {
    let dir = tempfile::tempdir().unwrap();
    let mut manager = Manager::new(dir.path());
    manager.state.lock().unwrap().rows[0].prepared = Some(Prepared {
        version: "0.159.2".into(),
        executable: manager.root.join("codex"),
        source: Some(PathBuf::from("/old/codex")),
        auto_apply: true,
    });
    manager.cancel();
    assert!(
        !manager.state.lock().unwrap().rows[0]
            .prepared
            .as_ref()
            .unwrap()
            .auto_apply
    );
    let reopened = Manager::new(dir.path());
    assert!(
        !reopened.state.lock().unwrap().rows[0]
            .prepared
            .as_ref()
            .unwrap()
            .auto_apply
    );
}

#[test]
fn copied_release_cannot_use_resources_outside_its_directory() {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    let release = dir.path().join("release");
    fs::create_dir(&release).unwrap();
    fs::write(release.join("binary"), "binary").unwrap();
    symlink("binary", release.join("alias")).unwrap();
    assert!(validate_contents(&release).is_ok());
    fs::write(dir.path().join("outside"), "outside").unwrap();
    symlink("../outside", release.join("resource")).unwrap();
    assert!(validate_contents(&release).is_err());
}

#[test]
fn failed_feed_uses_backoff_without_marking_old_observation_fresh() {
    let mut row = Observation::new(Provider::Claude);
    row.checked_ms = Some(10);
    row.attempted_ms = Some(now());
    row.check_error = Some("offline".into());
    assert!(!row.check_due());
    assert_eq!(row.checked_ms, Some(10));
    row.attempted_ms = Some(now() - 16 * 60 * 1000);
    assert!(row.check_due());
}

#[test]
fn a_slow_version_probe_cannot_overwrite_a_newly_verified_connection() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let old = dir.path().join("old-cli");
    fs::write(&old, "#!/bin/sh\nroot=$(/usr/bin/dirname \"$0\")\n/usr/bin/touch \"$root/started\"\nwhile [ ! -f \"$root/release\" ]; do /bin/sleep 0.02; done\nprintf 'codex-cli 0.159.0\\n'\n")?;
    fs::set_permissions(&old, fs::Permissions::from_mode(0o700))?;
    let mut manager = Manager::new(dir.path());
    for row in &mut manager.state.lock().unwrap().rows {
        row.attempted_ms = Some(now());
        row.checked_ms = Some(now());
    }
    manager.check(
        vec![Client {
            provider: Provider::Codex,
            executable: old,
        }],
        false,
    )?;
    let deadline = Instant::now() + Duration::from_secs(3);
    while !dir.path().join("started").exists() {
        ensure!(Instant::now() < deadline, "version probe did not start");
        thread::sleep(Duration::from_millis(10));
    }
    let new = Client {
        provider: Provider::Codex,
        executable: dir.path().join("new-cli"),
    };
    manager.observed(&new, "0.159.2");
    fs::write(dir.path().join("release"), "")?;
    while manager.state.lock().unwrap().busy.is_some() {
        ensure!(Instant::now() < deadline, "version probe did not finish");
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        manager.snapshot(&[new], &[], false).rows[0]["installed"],
        "0.159.2"
    );
    Ok(())
}

#[test]
fn connection_requests_preempt_release_checks_but_not_other_installs() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut manager = Manager::new(dir.path());
    let job = |_: PathBuf, _: Arc<Mutex<State>>, cancel: Arc<AtomicBool>| {
        while !cancel.load(Ordering::Relaxed) {
            thread::sleep(Duration::from_millis(5));
        }
    };
    manager.start("checking".into(), job)?;
    manager.state.lock().unwrap().checking = true;
    assert!(manager.snapshot(&[], &[], false).checking);
    manager.interrupt_release_check();
    assert!(manager.worker.is_none());
    assert!(manager.snapshot(&[], &[], false).busy.is_none());
    manager.start("installing".into(), job)?;
    manager.interrupt_release_check();
    assert!(manager.worker.is_some());
    assert!(manager.snapshot(&[], &[], false).busy.is_some());
    manager.stop();
    Ok(())
}

#[test]
fn login_requires_a_supported_app_managed_executable() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let manager = Manager::new(dir.path());
    fs::create_dir_all(&manager.root)?;
    let external = dir.path().join("external");
    fs::write(&external, "#!/bin/sh\nprintf 'codex-cli 0.159.2\\n'\n")?;
    fs::set_permissions(&external, fs::Permissions::from_mode(0o700))?;
    let mut client = Client {
        provider: Provider::Codex,
        executable: external,
    };
    assert!(manager
        .login_launcher(Provider::Codex, Some(&client))
        .is_err());
    assert!(manager.login_launcher(Provider::Codex, None).is_err());
    let managed = manager.root.join("codex");
    fs::copy(&client.executable, &managed)?;
    client.executable = managed.clone();
    let launcher = manager.login_launcher(Provider::Codex, Some(&client))?;
    assert!(launcher.is_file());
    fs::write(managed, "#!/bin/sh\nprintf 'codex-cli 99.0.0\\n'\n")?;
    assert!(manager
        .login_launcher(Provider::Codex, Some(&client))
        .is_err());
    Ok(())
}
