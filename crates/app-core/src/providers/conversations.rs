//! Provider conversations a permanently deleted task leaves behind.
use super::Client;
use crate::Store;
use anyhow::Result;
use std::path::Path;

/// Retires the provider conversations recorded for a task marked for
/// permanent deletion: Codex deletes its threads through its official API.
/// Claude keeps its saved conversations. A retry can safely repeat partial work.
pub(crate) fn purge(
    store: &mut Store,
    task_id: i64,
    workspace: &Path,
    clients: &[Client],
) -> Result<()> {
    crate::codex::cleanup::purge(store, task_id, workspace, clients)
}

/// Removes the CLI profiles the app kept for a task marked for permanent
/// deletion: Antigravity's per-task profiles, which hold its conversations.
/// Other providers keep their profiles per account, not per task.
pub(crate) fn remove_profiles(store: &mut Store, task_id: i64) -> Result<()> {
    store.remove_trashed_antigravity_sessions(task_id)
}
