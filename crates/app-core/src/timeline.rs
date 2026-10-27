//! A persistent presentation journal. Records describe observations, never grant
//! execution authority. State transitions are appended inside their state transaction.
use crate::store::{self};
use crate::{
    AgentTool, AgentToolRun, AgentToolStatus, Attempt, Checkpoint, CommandRequest, CommandRun,
    Outcome, ProcessOwner, ProcessPhase, ProcessRecord, PullRequestObservation, Purpose,
    RoleSymbol, StopEvidence, Store,
};
use anyhow::{ensure, Context, Result};
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use std::time::Duration;
#[cfg(target_os = "macos")]
mod capture;
mod presentation;
mod projection;
#[cfg(target_os = "macos")]
pub(crate) use capture::Capture;
pub(crate) use presentation::check;
pub(crate) use presentation::page_facts;
pub use presentation::*;
#[cfg(test)]
mod tests;
pub(crate) use projection::audit;
mod journal;
use journal::TEXT_LIMIT;
pub(crate) use journal::{append, clip, entry, source};
pub use journal::{
    TimelineEntry, TimelineKind, TimelinePage, TimelineReader, TimelineReference, TimelineSource,
    TimelineStream, TimelineTask,
};
