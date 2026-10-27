use crate::store;
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

/// Provider-native progress for the active attempt and turn, separate from the
/// durable responsibility plan. Absence means the provider supplied no list.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NativePlan {
    pub attempt_id: i64,
    pub role: String,
    pub turn_id: String,
    pub steps: Vec<NativePlanStep>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NativePlanStep {
    pub step: String,
    pub status: NativePlanStatus,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NativePlanStatus {
    Pending,
    InProgress,
    Completed,
}

#[cfg(target_os = "macos")]
pub(crate) fn native_plan(
    db: &Connection,
    flow: &crate::orchestration::Workflow,
) -> Result<Option<NativePlan>> {
    let Some(crate::orchestration::ActiveStep::Model(id)) = flow.active else {
        return Ok(None);
    };
    let attempt = store::attempt(db, id)?;
    if attempt.ended_ms.is_some()
        || attempt.stop_requested.is_some()
        || attempt.task_id != flow.task_id
    {
        return Ok(None);
    }
    let state: Option<String> = db
        .query_row(
            "SELECT data FROM provider_states WHERE attempt_id=?1",
            [id],
            |r| r.get(0),
        )
        .optional()?;
    let Some(state) = state else { return Ok(None) };
    crate::providers::native_plan(&attempt, &state)
}
