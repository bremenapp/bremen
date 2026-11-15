//! `ChatGPT` app-server adapter with model-free protocol checks.
//!
//! One connection serves sequential turns of an admitted attempt. Orchestration
//! uses native file/search/command tools and resumes the Lead's or a work role's
//! saved thread.
pub(crate) mod cleanup;
mod cli_text;
pub(crate) use cli_text::CliText;
mod compatibility;
mod isolation;
mod native;
mod protocol;
mod resume_guard;
mod runtime;
mod user_input;
mod wire;
pub use crate::providers::ApprovalDecision;
use crate::supervisor::ProcessCommand;
use crate::{
    AgentStop, AgentTool, AgentToolRun, AgentToolStatus, Attempt, Outcome, StopEvidence, StopScope,
    Store, Usage,
};
use anyhow::{ensure, Context, Result};
pub use native::CodexApproval;
pub use protocol::{CodexEvent, CodexModel, CodexQuota, CodexState, TurnStatus};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use wire::{Wire, RPC_WAIT};
mod codex_attempt;
#[cfg(test)]
mod tests;
#[cfg(test)]
pub(crate) use codex_attempt::git_fixture_policy;
use codex_attempt::{
    command, credit_plan, included_speed, metadata_event, now, MetadataProcess, DISABLED,
    HIDDEN_THREAD_SOURCE,
};
pub(crate) use codex_attempt::{saved_native_plan, CLI_VERSIONS};
pub use codex_attempt::{CodexAttempt, CodexDiscovery};

pub(crate) use codex_attempt::read_usage;

pub(crate) use user_input::response as user_input_response;

mod approval_choice;
pub(crate) use approval_choice::{
    choices as approval_choices, response as approval_choice_response,
};
