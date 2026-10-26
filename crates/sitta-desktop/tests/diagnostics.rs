#![allow(
    clippy::unwrap_used,
    reason = "Test fixtures fail immediately when setup fails."
)]

//! The diagnostics log as the app sees it: one process, one data folder, the
//! C entry point. Runs alone in this binary so no other host retargets the log.
#![cfg(target_os = "macos")]
extern crate sitta_desktop;

use serde_json::{json, Value};
use std::ffi::{c_char, CStr, CString};
use std::fs;
use std::time::{Duration, Instant};

extern "C" {
    fn sitta_desktop_request(input: *const c_char) -> *mut c_char;
    fn sitta_desktop_free(value: *mut c_char);
}

fn request(body: Value) -> Value {
    let input = CString::new(body.to_string()).unwrap();
    // SAFETY: input is a live NUL-terminated CString for the duration of the request.
    let output = unsafe { sitta_desktop_request(input.as_ptr()) };
    // SAFETY: the bridge returns an owned NUL-terminated response, kept alive until free below.
    let response = unsafe { CStr::from_ptr(output) }
        .to_str()
        .unwrap()
        .to_owned();
    // SAFETY: output is the original bridge allocation and is freed exactly once after copying.
    unsafe { sitta_desktop_free(output) };
    serde_json::from_str(&response).unwrap()
}

#[test]
fn failed_requests_and_connection_checks_are_recorded_without_their_payloads() {
    let root = tempfile::tempdir().unwrap();
    let missing = root.path().join("missing-codex");
    assert_eq!(
        request(json!({"op": "open", "directory": root.path()}))["ok"],
        true
    );
    assert_eq!(
        request(
            json!({"op": "begin_connection", "provider": "codex", "account": null,
            "executable": missing, "workspace": null, "max_percent": 90.0})
        )["ok"],
        true
    );
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let home = request(json!({"op": "connection_status"}));
        if home["data"]["connection"]["stage"] == "failed" {
            break;
        }
        assert!(Instant::now() < deadline, "connection check did not finish");
        std::thread::sleep(Duration::from_millis(20));
    }
    let failed = request(json!({"op": "set_project_hidden",
        "project": "relative/PAYLOAD-SECRET-4b2e", "hidden": true}));
    assert_eq!(failed["ok"], false);
    assert_eq!(request(json!({"op": "shutdown"}))["data"]["stopped"], true);

    let text = fs::read_to_string(root.path().join("diagnostics.log")).unwrap();
    for expected in [
        " host opened\n",
        " connection Codex check failed at FindingExecutable: ",
        " host request set_project_hidden failed: Specify the full project folder path\n",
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
