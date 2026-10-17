//! Persistent task state independent of any provider session or desktop UI.
//!
//! The trusted execution layer supplies policy, normalized observations, stop
//! evidence, and check selection. This crate owns admission, durable transitions
//! and verification from actual local command results. The macOS supervisor
//! manages owned processes; provider authentication and remote cleanup remain
//! adapter responsibilities.
#[cfg(test)]
extern crate self as sitta_core;

#[cfg(all(test, target_os = "macos"))]
#[path = "../tests/support/mod.rs"]
#[allow(dead_code, unused_imports)]
mod test_support;

mod agent_tools;
#[cfg(target_os = "macos")]
pub mod changes;
#[cfg(target_os = "macos")]
pub mod claude;
#[cfg(target_os = "macos")]
pub mod codex;
#[cfg(target_os = "macos")]
mod current_folder;
#[cfg(target_os = "macos")]
pub use current_folder::*;
mod command_store;
#[cfg(target_os = "macos")]
pub mod commands;
pub mod content;
mod crews;
#[cfg(target_os = "macos")]
mod file_tools;
#[cfg(target_os = "macos")]
pub mod gemini;
#[cfg(target_os = "macos")]
mod git_workspace;
#[cfg(target_os = "macos")]
pub use git_workspace::{GitCreationControl, GitCreationPhase, GitCreationSnapshot, GitStart};
#[cfg(target_os = "macos")]
mod identity;
#[cfg(target_os = "macos")]
pub mod interactive;
mod limits;
mod messages;
mod model;
#[cfg(target_os = "macos")]
pub mod orchestration;
mod policy;
mod presentation;
pub use presentation::*;
mod proposal;
#[cfg(target_os = "macos")]
mod provider_io;
#[cfg(target_os = "macos")]
pub mod providers;
#[cfg(target_os = "macos")]
pub mod publication;
#[cfg(target_os = "macos")]
mod recommendations;
mod report;
mod roles;
#[cfg(target_os = "macos")]
pub use recommendations::*;
mod selection;
mod store;
#[cfg(target_os = "macos")]
pub mod supervisor;
mod task_plan;
mod teams;
pub mod timeline;
pub mod trash;
mod workspace;
#[cfg(target_os = "macos")]
mod workspace_observation;

pub use agent_tools::{AgentStop, AgentTool, AgentToolRun, AgentToolStatus};
pub use crews::*;
pub use limits::*;
pub use messages::{StaleMessageQuestion, UserMessage};
pub use model::*;
pub use policy::*;
pub use roles::*;
pub use selection::*;
pub use store::Store;
pub use task_plan::{
    NativePlan, NativePlanStatus, NativePlanStep, OmittedRole, RoleEvidence, RoleResponsibility,
    TaskPlan, TaskPlanState,
};
pub use teams::*;
pub use workspace::workspace_revision;

mod speed;
pub use speed::*;
