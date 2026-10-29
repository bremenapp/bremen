use super::rehearsal::Rehearsal;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Executable-only connection results. Account, billing and settings are read again at admission.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConnectionEvidence {
    pub(crate) identity: Rehearsal,
    pub(crate) models: Value,
    pub(crate) role_tools: bool,
    pub(crate) source_tag_supported: bool,
    #[serde(default)]
    pub(crate) steering: bool,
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
