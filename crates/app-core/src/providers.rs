//! The supported CLI adapters and their shared application boundary.
//! Protocols, quota evidence and physical cleanup remain adapter-owned.
#[cfg(test)]
mod capture_tests;
pub(crate) mod catalog;
pub(crate) mod compatibility;
pub(crate) mod conversations;
pub use catalog::{
    MissingModelReason, ModelCatalogDiagnostics, ModelCatalogSource, ModelExclusion,
    ModelExclusionReason,
};
mod inheritance;
mod input_submission;
pub use compatibility::{CliCompatibility, CompatibilityError, CompatibilityStatus};
pub(crate) use input_submission::InputSubmission;
pub(crate) mod launcher;
pub use launcher::user_path;
pub(crate) mod metadata_probe;
mod properties;
mod state;
use crate::antigravity::AntigravityState;
use crate::claude::ClaudeState;
use crate::codex::CodexState;
use crate::{
    ModelCapabilities, ProviderUsage, QuotaObservation, Speed, SpeedUnavailableReason, Store,
    UnavailableSpeed, UsageWindow,
};
use anyhow::Result;
pub use inheritance::{InheritanceItem, InheritanceState};
pub use properties::{CreditRoute, DecisionChannel, ProviderProperties};
use serde::{Deserialize, Serialize};
pub(crate) use state::{
    conversation_matches, conversation_target, saved_turn_status, saved_usage, State,
};
mod client;
pub(crate) mod elicitation;
mod event_view;
#[cfg(test)]
pub(crate) mod fixtures;
pub(crate) use client::account_email;
#[cfg(test)]
pub(crate) use client::Event;
pub(crate) use client::{native_plan, NativeSession, ResumeUnavailable, Terminal, WriterCleanup};
pub use client::{
    ApprovalDecision, ApprovalPendingInput, ApprovalResponse, Client, ConnectionStage, Discovery,
    NativeApproval, Provider, ProviderEvent, TurnStatus,
};
pub(crate) use event_view::EventView;

pub(crate) mod usage_session;

mod connection_cache;
mod connection_lost;
pub(crate) use connection_cache::ConnectionCache;
pub(crate) use connection_lost::ConnectionLost;
mod connection_evidence;
pub(crate) use connection_evidence::ChangedConnection;
pub use connection_evidence::ConnectionEvidence;

mod rehearsal;
pub use rehearsal::Rehearsal;

pub(crate) use crate::codex::user_input_response;

pub(crate) use crate::codex::{approval_choice_response, approval_choices};

mod approval_choice;
pub(crate) use crate::claude::{
    approval_choice_response as claude_approval_response,
    approval_choices as claude_approval_choices, question_input as claude_question_input,
};
pub(crate) use approval_choice::validate_response as validate_approval_response;
pub use approval_choice::ApprovalChoice;
