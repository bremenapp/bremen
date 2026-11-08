//! Materialized items for the central thread. The journal remains execution evidence;
//! an item is a revisioned display value, independent of journal chunk boundaries.
use crate::timeline::{
    AttemptChapter, AttemptEndReason, CheckState, MessageDelivery, MessageDeliveryState,
    TimelineCheck, TimelineEntry, TimelineKind, TimelinePayload, TimelineReference, TimelineTask,
    ToolActivity, ToolKind, ToolTarget,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
mod projection;
mod render;
mod storage;
pub use render::*;
pub(crate) use storage::{append, command_output, install, refresh};
pub use storage::{ThreadChanges, ThreadMatch, ThreadPage};
mod item;
#[cfg(test)]
mod tests;
pub use item::{
    Block, Branch, BranchState, CommandRecord, Item, Lead, LeadKind, ProseAuthor, RoleReply,
    ThreadItem, ToolTally,
};
use item::{Content, Words};
