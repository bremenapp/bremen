//! Claude Code subscription adapter. The selected official CLI owns authentication
//! and native tools; the app owns admission, permission replies and stop evidence.
mod cli_text;
mod display;
#[cfg(all(feature = "test-support", target_os = "macos"))]
pub(crate) mod fixture_cleanup;
pub(crate) use cli_text::CliText;
mod native;
mod runtime_directory;
mod sandbox;
mod session;
mod subagents;
use crate::providers::ApprovalDecision;
pub use native::ClaudeApproval;
mod protocol;
mod scoped_quota;
mod wire;
use crate::supervisor::ProcessCommand;
use crate::{
    AgentStop, AgentTool, AgentToolRun, AgentToolStatus, Attempt, Cost, Outcome, QuotaObservation,
    StopScope, Store, Usage,
};
use anyhow::{ensure, Context, Result};
pub use protocol::{
    ClaudeEvent, ClaudeModel, ClaudeQuota, ClaudeState, OverageEvidence, TurnStatus,
};
use serde_json::{json, Value};
use std::collections::{BTreeMap, VecDeque};
use std::time::Instant;
use wire::rpc_wait;
mod claude_attempt;
#[cfg(test)]
mod tests;
use claude_attempt::now;
pub(crate) use claude_attempt::CLI_VERSION;
pub use claude_attempt::{ClaudeAttempt, ClaudeDiscovery};

pub(crate) use claude_attempt::{read_usage, sign_in_command};

mod approval_choice;
pub(crate) use approval_choice::{
    choices as approval_choices, question_input, response as approval_choice_response,
};
