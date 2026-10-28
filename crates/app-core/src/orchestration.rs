//! A lead CLI session with crew tools. Planning and completion judgment stay in the CLI.
mod activity;
mod prompt;
mod role_question;
mod session;
pub(crate) mod storage;
#[cfg(test)]
mod tests;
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
use serde_json::json;
use std::time::Duration;
mod workflow;
pub use workflow::{
    advance, advance_at, Action, Active, ActiveStep, Host, ModelRequest, QuestionOption, RoleCall,
    Status, Workflow,
};
use workflow::{finish_guard, observe};
pub(crate) use workflow::{session_instructions, Prompt};
