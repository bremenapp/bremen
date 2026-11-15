use serde::Serialize;
use serde_json::Value;

/// Exact native response offered by a platform. No entry is selected by default.
#[derive(Clone, Debug, Serialize)]
pub struct ApprovalChoice {
    pub label: String,
    pub response: Value,
    /// How the answer reads in the thread once sent, such as "Allowed once".
    #[serde(skip)]
    pub answered: &'static str,
}
