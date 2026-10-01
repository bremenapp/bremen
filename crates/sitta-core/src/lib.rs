//! Persistent task state independent of any provider session or desktop UI.
//!
//! The trusted execution layer supplies policy, normalized observations, stop
//! evidence, and independent verification results. This crate owns admission and
//! durable transitions. The macOS supervisor manages owned local processes;
//! provider authentication, remote cleanup, and independent verification remain
//! adapter responsibilities.
#[cfg(target_os = "macos")]
pub mod claude;
#[cfg(target_os = "macos")]
pub mod codex;
#[cfg(target_os = "macos")]
mod file_tools;
#[cfg(target_os = "macos")]
pub mod gemini;
mod model;
mod policy;
#[cfg(target_os = "macos")]
mod provider_io;
mod selection;
mod store;
#[cfg(target_os = "macos")]
pub mod supervisor;
mod workspace;

pub use model::*;
pub use policy::*;
pub use selection::*;
pub use store::Store;
pub use workspace::workspace_revision;
