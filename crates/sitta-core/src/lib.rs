//! Persistent task state independent of any provider session or desktop UI.
//!
//! The trusted execution layer supplies policy, normalized observations, stop
//! evidence, and independent verification results. This crate owns admission and
//! durable transitions. The macOS supervisor manages owned local processes;
//! provider authentication, remote cleanup, and independent verification remain
//! adapter responsibilities.
#[cfg(target_os = "macos")]
pub mod codex;
mod model;
mod policy;
mod store;
#[cfg(target_os = "macos")]
pub mod supervisor;
mod workspace;

pub use model::*;
pub use policy::*;
pub use store::Store;
pub use workspace::workspace_revision;
