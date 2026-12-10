//! In-process host for the macOS application. No HTTP listener or second
//! execution service; the app owns the existing core runtime until shutdown.
#[cfg(target_os = "macos")]
mod bridge;
#[cfg(target_os = "macos")]
pub use app_core::{browser, diagnostic, diagnostics, identity, preview, task_port, Product};
#[cfg(target_os = "macos")]
pub use bridge::{observe, request, ChangeCallback, Notice};
#[cfg(target_os = "macos")]
mod host;

#[cfg(all(test, target_os = "macos"))]
#[allow(
    dead_code,
    reason = "Each test target uses only part of the shared fixtures."
)]
#[path = "../../app-core/tests/support/mod.rs"]
mod test_support;

#[cfg(target_os = "macos")]
mod startup;

#[cfg(target_os = "macos")]
mod storage;

#[cfg(target_os = "macos")]
mod connections;

#[cfg(target_os = "macos")]
mod cli_release;

#[cfg(target_os = "macos")]
mod cli_copies;

#[cfg(target_os = "macos")]
mod cli_checks;

#[cfg(target_os = "macos")]
mod cli_login;

#[cfg(target_os = "macos")]
mod sign_in;

#[cfg(target_os = "macos")]
mod usage_refresh;

#[cfg(target_os = "macos")]
mod pull_requests;

#[cfg(target_os = "macos")]
mod merge_times;

#[cfg(target_os = "macos")]
mod folder_probe;

#[cfg(target_os = "macos")]
mod task_creation;

#[cfg(target_os = "macos")]
mod task_copies;
