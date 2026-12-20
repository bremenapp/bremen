//! Materialized items for the central thread. The journal remains execution evidence;
//! an item is a revisioned display value, independent of journal chunk boundaries.
//! A tool's observations merge into one item keyed by call, turn and item ID,
//! which keeps its first position and shows the latest state. Opening a task
//! merges duplicate tool rows left by older caches; the journal stays as it is.
use crate::timeline::{
    AttemptChapter, AttemptEndReason, MessageDelivery, MessageDeliveryState, ProblemCause,
    TimelineEntry, TimelineKind, TimelinePayload, TimelineReference, TimelineTask, ToolActivity,
    ToolKind, ToolTarget,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
mod projection;
mod render;
mod storage;
pub use render::*;
pub(crate) use storage::{append, discard, install, refresh};
pub use storage::{QueuedMessage, ThreadChanges, ThreadMatch, ThreadMatches, ThreadPage};
mod item;
#[cfg(test)]
mod tests;
pub(crate) use item::message_parts;
pub use item::{
    Block, Branch, BranchState, CommandRecord, Item, Lead, LeadKind, MessageFile, ProseAuthor,
    RoleReply, ThreadItem, ToolTally, UserDelivery, UserMessage,
};
use item::{Content, Words};
