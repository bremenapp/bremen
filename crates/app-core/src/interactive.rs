//! Application-owned execution with detachable task views. Only an explicit
//! client action starts a worker; pending permissions are never replayed.
mod cleanup;
mod connection_retry;
mod overview;
mod recovery;
mod runtime;
pub use overview::{
    TaskListItem, TaskNotificationState, TaskOverview, TaskStatus, TaskStatusKind, TaskStatusLabel,
    TaskStatusReason,
};
#[cfg(test)]
mod tests;
use crate::{
    orchestration as flow, supervisor, AgentTool, AgentToolRun, AgentToolStatus, CrewRef, ModelId,
    Policy, ProcessOwner, PullRequestObservation, StopEvidence, Store, TaskState,
};
use anyhow::{ensure, Context, Result};
pub use runtime::TaskRuntime;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::thread::{self};
mod approval;
mod snapshot;
mod task_controller;
pub use snapshot::Snapshot;
pub use task_controller::{
    Action, ElicitationDecision, Prompt, RequestRetry, RuntimeConfig, TaskController,
};
use task_controller::{Execution, InteractiveHost, RuntimeSettings, Shared, State};
