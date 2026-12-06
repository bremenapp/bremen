#![allow(
    clippy::unwrap_used,
    reason = "Test fixtures fail immediately when setup fails."
)]

//! The diagnostics log as the app sees it: one process, one data folder, the
//! shell's request entry point. Runs alone in this binary so no other host
//! retargets the log.
#![cfg(target_os = "macos")]

use serde_json::{json, Value};
use std::fs;
use std::time::{Duration, Instant};

fn request(body: Value) -> Value {
    serde_json::from_str(&app_desktop::request(body.to_string().as_bytes())).unwrap()
}

#[test]
fn failed_requests_and_connection_checks_are_recorded_without_their_payloads() {
    // SAFETY: this binary runs one test, before any other thread starts.
    unsafe { std::env::set_var("DESKTOP_CLI_DOWNLOADS", "off") };
    let root = tempfile::tempdir().unwrap();
    // A Codex copy that does not run, so its connection check fails.
    let copy = root.path().join("clis/codex/0.173.0/bin/codex");
    fs::create_dir_all(copy.parent().unwrap()).unwrap();
    fs::write(&copy, "#!/bin/sh\nexit 1\n").unwrap();
    fs::set_permissions(&copy, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    fs::write(
        root.path().join("clis/state.json"),
        json!({"current": {"codex": "0.173.0"}}).to_string(),
    )
    .unwrap();
    assert_eq!(
        request(json!({"op": "open", "directory": root.path()}))["ok"],
        true
    );
    assert_eq!(
        request(
            json!({"op": "begin_connection", "provider": "codex", "account": null,
            "executable": null, "workspace": null, "max_percent": 90.0})
        )["ok"],
        true
    );
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let home = request(json!({"op": "home"}));
        if home["data"]["connection_checks"][0]["stage"] == "failed" {
            break;
        }
        assert!(Instant::now() < deadline, "connection check did not finish");
        std::thread::sleep(Duration::from_millis(20));
    }
    let failed = request(json!({"op": "project_info",
        "project": "relative/PAYLOAD-SECRET-4b2e"}));
    assert_eq!(failed["ok"], false);
    assert_eq!(request(json!({"op": "shutdown"}))["data"]["stopped"], true);

    let text = fs::read_to_string(root.path().join("diagnostics.log")).unwrap();
    for expected in [
        " host opened\n",
        " connection Codex check failed at ",
        " host request project_info failed: ",
        " host closed\n",
    ] {
        assert!(text.contains(expected), "missing {expected:?} in {text}");
    }
    assert!(!text.contains("PAYLOAD-SECRET"), "{text}");
    assert!(
        text.lines()
            .all(|line| line.len() > 24 && line.as_bytes()[23] == b'Z'),
        "{text}"
    );
}
