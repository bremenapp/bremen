//! Persistent task state independent of any provider session or desktop UI.
//!
//! The trusted execution layer supplies policy, normalized observations, stop
//! evidence, and independent verification results. This crate owns admission and
//! durable transitions; it does not authenticate, spawn providers, or run tests.
mod model;
mod policy;
mod store;
mod workspace;

pub use model::*;
pub use policy::*;
pub use store::Store;
pub use workspace::workspace_revision;
