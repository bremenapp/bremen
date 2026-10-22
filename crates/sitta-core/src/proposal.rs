//! Only errors in model-authored content belong here. Storage, policy, ownership
//! and stale-state failures must never acquire this retryable classification.
use serde::{Deserialize, Serialize};
use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Issue {
    Format,
    ArgumentRetries,
    Plan,
    Assessment,
    MissingPlan,
    UnfinishedRole,
}

#[derive(Debug)]
pub(crate) struct Rejected {
    pub issue: Issue,
    pub reason: String,
}

impl Rejected {
    pub fn new(issue: Issue, reason: impl fmt::Display) -> Self {
        Self {
            issue,
            reason: crate::timeline::clip(&reason.to_string(), 2048).0,
        }
    }
}

impl fmt::Display for Rejected {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.reason)
    }
}

impl std::error::Error for Rejected {}
