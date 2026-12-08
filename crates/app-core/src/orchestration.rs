//! A lead CLI session with crew tools. Planning and completion judgment stay in the CLI.
//! Each new Lead run of a team's task is read-only, set when the run starts so restored
//! requests and the pinned team stay as saved. A role working alone writes files itself.
mod activity;
mod auto_team;
pub(crate) mod direct;
mod pool;
mod prompt;
pub(crate) use prompt::fenced;
mod recorded_command;
pub(crate) use recorded_command::{command_steps, unwrap_shell};
mod session;
pub(crate) mod storage;
#[cfg(test)]
pub(crate) mod tests;
use crate::providers::Discovery;
pub use crate::providers::{Client, Provider, ProviderEvent};
use crate::store::{PendingUserMessages, Store};
pub use crate::Purpose;
use crate::{
    AgentStop, AgentToolStatus, Assignment, Attempt, CrewConfig, CrewRevision, Outcome, Progress,
    PromptInput, PromptShape, StopEvidence, StopScope, Task, TaskState,
};
pub use activity::Activity;
use anyhow::{ensure, Context, Result};
pub(crate) use auto_team::{is_approval_receipt, Propose, MOST_PROPOSED_ROLES};
pub use auto_team::{ApprovedRole, AutoTeam, ProposedRole, TeamApproval, TeamProposal};
pub use direct::{direct_exchanges, DirectExchange};
#[cfg(any(test, feature = "short-waits"))]
pub use pool::lengthen_parked_sleep;
pub use pool::QueuedCall;
use serde_json::json;
use std::time::Duration;
mod workflow;
use workflow::observe;
pub use workflow::{
    advance, advance_at, Action, Active, ActiveStep, Asked, Host, ModelRequest, OfflineRole,
    QuestionOption, RoleCall, Status, Workflow,
};
pub(crate) use workflow::{
    question_choices_text, question_seen, session_instructions, session_instructions_in,
    stopped_detail, Prompt,
};
