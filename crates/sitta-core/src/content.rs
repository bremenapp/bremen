//! Provider-published display content. These events describe text, never actions
//! or completion evidence. Control responses remain in the provider's own events.
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContentKind {
    Thinking,
    Commentary,
    Output,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContentOperation {
    Start,
    Append,
    /// Authoritative complete text replaces all previously streamed parts.
    Replace,
    End,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContentStatus {
    Streaming,
    Complete,
    Interrupted,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ContentEvent {
    pub turn_id: String,
    pub item_id: String,
    pub kind: ContentKind,
    pub part: u32,
    pub operation: ContentOperation,
    pub status: ContentStatus,
    pub text: String,
}
impl ContentEvent {
    pub(crate) fn new(
        turn_id: impl Into<String>,
        item_id: impl Into<String>,
        kind: ContentKind,
        operation: ContentOperation,
        text: impl Into<String>,
    ) -> Self {
        Self {
            turn_id: turn_id.into(),
            item_id: item_id.into(),
            kind,
            part: 0,
            operation,
            status: if matches!(operation, ContentOperation::Replace | ContentOperation::End) {
                ContentStatus::Complete
            } else {
                ContentStatus::Streaming
            },
            text: text.into(),
        }
    }
}
