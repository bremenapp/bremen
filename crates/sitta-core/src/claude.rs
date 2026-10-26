//! Claude Code subscription adapter. The selected official CLI owns authentication
//! and native tools; Sitta owns admission, permission replies and stop evidence.
mod display;
mod inheritance;
mod native;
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
    StopEvidence, StopScope, Store, Usage,
};
use anyhow::{ensure, Context, Result};
pub use protocol::{
    ClaudeEvent, ClaudeModel, ClaudeQuota, ClaudeState, OverageEvidence, TurnStatus,
};
use serde_json::{json, Value};
use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::time::Instant;
use wire::RPC_WAIT;
mod claude_attempt;
#[cfg(test)]
mod tests;
#[cfg(test)]
pub(crate) use claude_attempt::git_fixture_command;
use claude_attempt::now;
pub(crate) use claude_attempt::{login_command, CLI_VERSION};
pub use claude_attempt::{ClaudeAttempt, ClaudeDiscovery};
