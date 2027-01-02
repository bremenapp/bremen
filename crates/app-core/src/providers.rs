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
#[cfg(all(feature = "test-support", target_os = "macos"))]
pub(crate) mod test_directory;
pub(crate) use compatibility::Refusal;
pub use compatibility::{
    connection_stalled, usage_read_failure, AccountChanged, CliCompatibility, CliMissing,
    CompatibilityError, CompatibilityStatus, ConnectionFailure, ConnectionFailureKind,
};
pub(crate) mod launcher;
pub use launcher::{user_path, AUTOUPDATER};
pub(crate) mod metadata_probe;
pub(crate) mod network;
mod properties;
pub(crate) mod quota_hold;
mod state;
use crate::claude::ClaudeState;
use crate::codex::CodexState;
use crate::{ProviderUsage, QuotaObservation, UsageWindow};
use anyhow::Result;
pub use inheritance::{InheritanceItem, InheritanceState};
pub use properties::ProviderProperties;
pub(crate) use properties::UnlistedQuotaWindows;
use serde::{Deserialize, Serialize};
pub(crate) use state::{conversation_identity, previous_session, saved_usage, State};
mod client;
pub(crate) mod elicitation;
mod event_view;
#[cfg(test)]
pub(crate) mod fixtures;
#[cfg(test)]
pub(crate) use client::Event;
pub(crate) use client::{account_email, deserialize_clients};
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

mod approval_choice;
mod approval_request;
mod native_approval;
pub use approval_choice::ApprovalChoice;
pub use approval_request::{ApprovalRequest, ApprovalRequestKind, AskedLine};
