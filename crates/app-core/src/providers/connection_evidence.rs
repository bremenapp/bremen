use super::rehearsal::Rehearsal;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Executable-only connection results. Account, billing and settings are read again at admission.
// Removed capability fields in saved settings are ignored on read.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ConnectionEvidence {
    pub(crate) identity: Rehearsal,
    pub(crate) models: Value,
    pub(crate) role_tools: bool,
    pub(crate) source_tag_supported: bool,
    /// Codex `thread/turns/list`. Evidence saved without it uses the full-history read.
    #[serde(default)]
    pub(crate) turns_list: bool,
    /// Codex `thread/revert`. Evidence saved without it resends without reverting.
    #[serde(default)]
    pub(crate) thread_revert: bool,
}

/// Only a changed executable/version permits a full metadata retry.
#[derive(Debug)]
pub(crate) struct ChangedConnection;
impl std::fmt::Display for ChangedConnection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("The CLI changed after its connection check")
    }
}
impl std::error::Error for ChangedConnection {}
