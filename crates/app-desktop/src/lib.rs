//! In-process bridge for the macOS application. No HTTP listener or second
//! execution service; the app owns the existing core runtime until shutdown.
#[cfg(target_os = "macos")]
mod bridge;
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
mod storage;

#[cfg(target_os = "macos")]
mod connections;

#[cfg(target_os = "macos")]
mod cli_updates;

#[cfg(target_os = "macos")]
mod usage_refresh;

#[cfg(target_os = "macos")]
mod task_creation;

#[cfg(target_os = "macos")]
pub use host::conversation_api::{ConversationDecision, ConversationRequest, ConversationSnapshot};
pub use host::waiting_item::{WaitingItem, WaitingRequest, WaitingScope};
