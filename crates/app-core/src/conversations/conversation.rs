use crate::{Assignment, Billing, ExecutionSelection, ModelId, Policy, Purpose};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Independent next-run settings. A role preset is copied here, never retained by reference.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConversationSettings {
    pub model: ModelId,
    pub billing: Billing,
    pub selection: ExecutionSelection,
    pub instructions: String,
    pub writes_workspace: bool,
}

impl ConversationSettings {
    pub(crate) fn validate(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.billing == Billing::Subscription,
            "API billing is not available yet"
        );
        self.selection.validate(&self.model)
    }

    pub(super) fn assignment(&self) -> Assignment {
        Assignment {
            model: self.model.clone(),
            selection: Some(self.selection.clone()),
            billing: self.billing,
            writes_workspace: self.writes_workspace,
            purpose: Some(Purpose::Work),
            crew: None,
            role: "conversation".into(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Conversation {
    pub id: i64,
    /// Optional organizational label, independent of execution storage and filesystem location.
    pub group: Option<String>,
    pub workspace: PathBuf,
    pub settings: ConversationSettings,
    pub revision: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageKind {
    User,
    Assistant,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ConversationMessage {
    pub seq: i64,
    pub kind: MessageKind,
    pub text: String,
    pub source: Option<String>,
    /// A protocol submission receipt, not a claim that the model read the message.
    pub submitted_run: Option<i64>,
    /// Persisted before protocol I/O. Without a submission receipt, delivery is
    /// uncertain and this message must not be replayed automatically.
    pub submission_started_run: Option<i64>,
}

/// Delivery path verified for the connected adapter, not a permanent provider limit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FollowUpMode {
    CurrentTurn,
    AfterTurn,
}

/// The selected official CLI connection, separate from conversation identity.
/// This stores paths and account identity, never credentials.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConversationConnection {
    pub provider: crate::providers::Provider,
    pub account: String,
    pub billing: Billing,
    pub executable: PathBuf,
    pub profile: Option<PathBuf>,
    pub cli_version: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContinuationStatus {
    Sending,
    Submitted,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ConversationRun {
    /// Tool authority captured at admission, before the provider is connected.
    #[serde(default)]
    pub work: Option<crate::work::ToolConnection>,
    pub attempt_id: i64,
    pub conversation_id: i64,
    pub settings: ConversationSettings,
    pub policy: Policy,
    pub connection: ConversationConnection,
    pub session_id: Option<String>,
    /// Highest record included in the native session's input or output.
    pub context_through: i64,
    /// Journal for an internal continuation, separate from user message receipts.
    #[serde(default)]
    pub continuation: Option<ContinuationStatus>,
}

impl ConversationRun {
    pub(super) fn shares_native_session(&self, other: &Self) -> bool {
        self.session_id.is_some()
            && self.session_id == other.session_id
            && self.connection == other.connection
            && self.settings.model == other.settings.model
            && self.work == other.work
    }
}
