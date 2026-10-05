//! In-process bridge for the macOS application. No HTTP listener or second
//! execution service; the app owns the existing core runtime until shutdown.
#[cfg(target_os = "macos")]
mod bridge;
#[cfg(target_os = "macos")]
mod host;
