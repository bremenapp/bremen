//! Validated Antigravity CLI subscription transport. Native runs inherit platform
//! configuration and permissions; the app observes lifecycle and enforces the
//! admitted account, billing and read-only workspace boundary.
mod bridge;
mod inheritance;
mod isolation;
mod native;
mod protocol;
mod session;
mod transcript;
use crate::provider_io::RPC_WAIT;
use crate::{
    AgentStop, AgentTool, AgentToolRun, AgentToolStatus, Assignment, Attempt, Outcome,
    StopEvidence, StopScope, Store, Usage,
};
use anyhow::{ensure, Context, Result};
pub use native::AntigravityApproval;

pub use protocol::{
    AntigravityEvent, AntigravityQuota, AntigravityQuotaRejection, AntigravityState, TurnStatus,
};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
mod antigravity_attempt;
#[cfg(test)]
mod tests;
#[cfg(test)]
pub(crate) use antigravity_attempt::git_fixture_sandbox;
pub(crate) use antigravity_attempt::CLI_VERSIONS;
use antigravity_attempt::{now, refresh};
#[cfg(test)]
use antigravity_attempt::{observe_quota, CLI_VERSION};
pub use antigravity_attempt::{AntigravityAttempt, AntigravityDiscovery};

pub(crate) use antigravity_attempt::read_account_usage;
