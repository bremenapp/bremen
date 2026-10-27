//! Provider conversations a permanently deleted task leaves behind.
use super::Client;
use crate::Store;
use anyhow::Result;
use std::path::Path;

/// Retires the provider conversations recorded for a task marked for
/// permanent deletion. Codex deletes its threads through its official API.
/// Claude keeps its saved conversations, and Antigravity's per-task profiles
/// go with the task's own files. A retry can safely repeat partial work.
pub(crate) fn purge(
    store: &mut Store,
    task_id: i64,
    workspace: &Path,
    clients: &[Client],
) -> Result<()> {
    crate::codex::cleanup::purge(store, task_id, workspace, clients)
}
