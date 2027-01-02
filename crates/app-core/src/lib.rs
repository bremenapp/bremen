//! Persistent task state independent of any provider session or desktop UI.
//!
//! The trusted execution layer supplies policy, normalized observations and stop
//! evidence. This crate owns admission and durable transitions. The macOS supervisor
//! manages owned processes; provider authentication and remote cleanup remain
//! adapter responsibilities.
#[cfg(test)]
extern crate self as app_core;

#[cfg(all(test, target_os = "macos"))]
#[path = "../tests/support/mod.rs"]
#[allow(
    dead_code,
    unused_imports,
    reason = "Each test target uses only part of the shared fixtures."
)]
mod test_support;

#[cfg(all(feature = "test-support", target_os = "macos"))]
pub use providers::test_directory::TestDirectory;

#[cfg(target_os = "macos")]
mod attachment;
#[cfg(target_os = "macos")]
pub use attachment::{Attachment, InitialRequest};
mod accounts;
mod agent_tools;
mod base64;
pub mod browser;
pub use accounts::*;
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
pub mod content;
mod crews;
pub mod diagnostics;
#[cfg(target_os = "macos")]
pub mod durable_file;
pub mod folder_access;
#[cfg(target_os = "macos")]
mod git_protection;
#[cfg(target_os = "macos")]
pub use git_protection::{PushOutcome, PushResult};
#[cfg(target_os = "macos")]
mod git_workspace;
#[cfg(target_os = "macos")]
pub use git_workspace::{
    folder_head, FolderHead, GitCommandError, GitCreationControl, GitCreationPhase,
    GitCreationSnapshot, GitCreationStage, GitFailure, GitSetup, GitStart, LocalMerge,
    MergeOutcome, MergePlan, MergeStop, PullRequestOpening, PullRequestPlan, PullRequestStop,
    PullRequestTools, WorkspaceRetry, WorkspaceRetryInfo,
};
#[cfg(target_os = "macos")]
pub mod identity;
#[cfg(target_os = "macos")]
pub mod interactive;
#[cfg(target_os = "macos")]
mod kqueue;
mod limits;
#[cfg(target_os = "macos")]
mod login_shell;
mod messages;
mod metadata_policy;
mod model;
#[cfg(target_os = "macos")]
pub mod orchestration;
mod policy;
mod product;
pub use metadata_policy::{MetadataConnectionUpdate, MetadataPolicy, MetadataPolicyUpdate};
pub use product::Product;
mod presentation;
pub use presentation::*;
mod blocking_problem;
mod native_plan;
pub mod preview;
#[cfg(target_os = "macos")]
mod provider_io;
#[cfg(all(target_os = "macos", any(test, feature = "short-waits")))]
pub use provider_io::shorten_deadlines;
#[cfg(target_os = "macos")]
pub mod providers;
#[cfg(target_os = "macos")]
mod publication;
#[cfg(target_os = "macos")]
pub mod recommendations;
pub use blocking_problem::BlockingProblem;
mod record_book;
pub use record_book::RecordBook;
mod repo_files;
pub use repo_files::RepoFiles;
#[cfg(target_os = "macos")]
mod cli_update;
mod report;
#[cfg(target_os = "macos")]
mod role_tools;
mod roles;
mod selection;
mod store;
#[cfg(target_os = "macos")]
mod task_chat;
mod task_team;
#[cfg(target_os = "macos")]
pub use task_chat::ChatSettings;
pub use task_team::{ModelSource, SavedTaskTeam, TaskExecution, TaskMember};
mod task_settings;
pub use task_settings::TaskSettings;
mod task_plan;
pub use task_plan::{TaskPlan, TaskPlanChange, TaskPlanChangeKind, TaskPlanDecision, TaskPlanItem};
#[cfg(target_os = "macos")]
pub mod supervisor;
#[cfg(target_os = "macos")]
pub mod task_port;
#[cfg(target_os = "macos")]
mod terminal;
#[cfg(target_os = "macos")]
pub use terminal::{StaleTerminal, TerminalRead, TerminalState};
pub mod thread;
pub mod timeline;
pub mod trash;
mod workspace;
mod workspace_files;
pub use workspace_files::{WorkspaceEntry, WorkspaceFiles, WORKSPACE_FILES_LIMIT};
#[cfg(target_os = "macos")]
mod workspace_observation;

pub use agent_tools::{AgentStop, AgentTool, AgentToolRun, AgentToolStatus};
pub use crews::*;
pub use limits::*;
pub use messages::{StaleMessageQuestion, UserMessage, MESSAGE_LIMIT};
pub use model::*;
pub use native_plan::{NativePlan, NativePlanStatus, NativePlanStep};
pub use policy::*;
pub use roles::*;
pub use selection::*;
pub use store::{NewerStore, Store};
pub use workspace::workspace_revision;

mod speed;
pub use speed::*;

mod role_identity;
pub use role_identity::RoleIdentity;

mod result_checks;
pub use result_checks::{CallRun, ResultChecks, ReviewCheck, TestRun};
mod task_recap;
pub use task_recap::TaskRecap;
mod running_command;
pub use running_command::RunningCommand;
mod connection_retry;
mod lead_stop_reason;
mod quit_stop;
pub use quit_stop::QuitStop;
mod role_stop;
pub use lead_stop_reason::LeadStopReason;
pub use role_stop::{QueuedRole, RunningRole};
#[cfg(target_os = "macos")]
mod role_server;
#[cfg(target_os = "macos")]
pub use role_server::{RoleServer, ServerEndpoint, ServerOwner, ServerRef};
