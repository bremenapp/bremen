//! Branch-backed Git worktrees start from an existing commit. Source working
//! files and index are never copied or changed. Git owns checkout and staging;
//! previews use disposable indexes and object storage.
//! Local Git metadata operations share an inherited OS lock, including after
//! host death; threads of one host take turns before taking it. Fetches use
//! their own lock and private destination refs.
use crate::store::Store;
use crate::{CrewSelection, Task};
use anyhow::{ensure, Context, Result};
use std::path::Path;
mod creation;
mod diff;
mod folder_head;
mod git_setup;
mod line_owners;
mod local_files;
mod local_merge;
mod pull_request_plan;
mod task_objects;
mod workspace_retry;
pub use creation::*;
pub use folder_head::{folder_head, FolderHead};
pub use git_setup::GitSetup;
pub use local_merge::{GitSyncFailure, LocalMerge, MergeOutcome, MergePlan, MergeStop};
pub use pull_request_plan::{
    PullRequestOpening, PullRequestPlan, PullRequestStop, PullRequestTools,
};
pub(crate) use task_objects::{prepare_store, store_alternate};
pub(crate) use workspace_retry::install as install_retries;
pub use workspace_retry::{WorkspaceRetry, WorkspaceRetryInfo};
pub(crate) use workspace_snapshot::install as install_restores;
#[cfg(test)]
mod tests;
mod workspace;
mod workspace_snapshot;
pub(crate) use workspace::{
    alternate_path, current_paths, current_status, ensure_no_nested_git, ensure_removable,
    for_workspace, open_regular, project, revision, validate_managed, GitWorkspaceBusy, Lock,
};
use workspace::{args, git_in, load, metadata, oid, GitContext};
pub(crate) use workspace_snapshot::{
    capture_attempt_snapshot, ensure_no_workspace_restore, save_attempt_snapshot,
};
