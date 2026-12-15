//! Merge into main for a task whose repository has no remote: Bremen brings
//! the task branch into its local starting branch. Files left uncommitted are
//! committed first with the task title. When the starting branch moved on,
//! the branch is rebased onto it in the task's worktree, unless the branch was
//! pushed somewhere, which Bremen does not rewrite. A rebase that conflicts is
//! aborted and everything, the commit Bremen made included, goes back as it
//! was. The starting branch then fast-forwards: through `git merge --ff-only`
//! where it is checked out, which keeps the user's other local changes and is
//! refused only when they touch the merged files, or by moving the ref. The
//! worktree is removed after the merge, and the next message continues on a
//! new branch from the starting branch.
use super::pull_request_plan::{branch_remote, stdout, tail, uncommitted};
use super::workspace::Lock;
use super::{load, PullRequestTools};
use crate::store::Store;
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// What Merge into main would bring into the starting branch now.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergePlan {
    pub branch: String,
    /// The local starting branch the task branch goes into.
    pub base: String,
    /// The remote a PR would go to. The card asks to merge only without one.
    pub remote: Option<String>,
    /// The branch's commit now; the merge request must name the same one.
    pub head: String,
    /// The starting branch's commit now.
    pub base_head: String,
    /// Commits on the branch the starting branch lacks.
    pub commits: usize,
    /// Paths Bremen commits first, as Open PR lists them.
    pub uncommitted: Vec<String>,
    /// The starting branch has commits the task branch lacks.
    pub moved_on: bool,
    /// The branch exists on a remote, so Bremen does not rebase it.
    pub pushed: bool,
    /// The user chose Keep the branch at this commit.
    pub kept: bool,
}

/// Where Merge into main stopped; nothing changed in either branch.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MergeStop {
    /// The starting branch moved on and the task branch was pushed, so it is
    /// not rebased.
    MovedOn,
    /// Rebasing onto the starting branch conflicted in `files`.
    Conflict,
    /// The checkout of the starting branch has uncommitted changes to `files`,
    /// which the merge changes too.
    LocalChanges,
    /// Git refused some other way; `text` has its lines.
    Failed,
}

/// The end of one Merge into main.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergeOutcome {
    pub stop: Option<MergeStop>,
    pub files: Vec<String>,
    pub text: Option<String>,
}

/// A task branch Merge into main brought into its starting branch.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalMerge {
    pub base: String,
    /// The starting branch's commit after the merge.
    pub commit: String,
    /// The branch was rebased first, so the roles' tests ran on an older base.
    pub rebased: bool,
    pub merged_ms: i64,
    /// The next message started a new branch after this merge.
    #[serde(default)]
    pub continued: bool,
}

/// Distinguishes object transfer from a later branch or plan read.
#[derive(Debug)]
pub struct GitSyncFailure(String);

impl std::fmt::Display for GitSyncFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for GitSyncFailure {}

impl Store {
    /// What Merge into main would do for this task now; none when the task
    /// has no worktree on a branch of its own, already merged, or has nothing
    /// the starting branch lacks.
    pub fn merge_plan(&self, task_id: i64, tools: &PullRequestTools) -> Result<Option<MergePlan>> {
        let Some(workspace) = load(&self.db, task_id)? else {
            return Ok(None);
        };
        // Sync even when the task has no starting branch or already merged.
        if workspace.worktree.is_some() && !workspace.retired {
            super::task_objects::import(
                &Lock::acquire(self).map_err(|e| GitSyncFailure(e.to_string()))?,
                &workspace,
            )
            .map_err(|error| {
                GitSyncFailure(format!(
                    "Couldn’t sync task {task_id} with the repository. {error:#}"
                ))
            })?;
        }
        let (Some(branch), Some(base)) = (
            workspace
                .worktree
                .as_ref()
                .map(|w| w.branch.clone())
                .filter(|b| !b.is_empty() && !workspace.retired),
            workspace.base_branch.clone(),
        ) else {
            return Ok(None);
        };
        let flow = self.workflow(task_id)?;
        if flow
            .as_ref()
            .and_then(|f| f.local_merge.as_ref())
            .is_some_and(|m| !m.continued)
        {
            return Ok(None);
        }
        let directory = &workspace.directory;
        let reference = |name: &str| -> Result<String> {
            stdout(
                &tools.git(
                    directory,
                    &[
                        "rev-parse",
                        "--verify",
                        &format!("refs/heads/{name}^{{commit}}"),
                    ],
                )?,
                "Reading the branch",
            )
        };
        let head = reference(&branch)?;
        let base_head = reference(&base)?;
        let current = stdout(
            &tools.git(directory, &["symbolic-ref", "--quiet", "HEAD"])?,
            "Reading the worktree's branch",
        )?;
        ensure!(
            current == format!("refs/heads/{branch}"),
            "The worktree is not on {branch}"
        );
        let commits: usize = stdout(
            &tools.git(
                directory,
                &["rev-list", "--count", &format!("{base_head}..{head}")],
            )?,
            "Counting commits",
        )?
        .parse()?;
        let uncommitted = uncommitted(directory, tools)?;
        if commits == 0 && uncommitted.is_empty() {
            return Ok(None);
        }
        let moved_on = !tools
            .git(
                directory,
                &["merge-base", "--is-ancestor", &base_head, &head],
            )?
            .status
            .success();
        let suffix = format!("/{branch}");
        let pushed = stdout(
            &tools.git(
                directory,
                &["for-each-ref", "--format=%(refname)", "refs/remotes"],
            )?,
            "Reading remote branches",
        )?
        .lines()
        .any(|r| r.ends_with(&suffix));
        let kept = flow.and_then(|f| f.kept_branch).as_deref() == Some(head.as_str());
        Ok(Some(MergePlan {
            remote: branch_remote(directory, &branch, &base, tools)?,
            branch,
            base,
            head,
            base_head,
            commits,
            uncommitted,
            moved_on,
            pushed,
            kept,
        }))
    }

    /// Keep the branch: stop asking to merge it until it moves.
    pub fn keep_branch(&mut self, task_id: i64, head: &str) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let mut flow = crate::orchestration::storage::read(&tx, task_id)?
            .context("This task has no workflow")?;
        flow.kept_branch = Some(head.to_owned());
        crate::orchestration::storage::update(&tx, &mut flow)?;
        tx.commit()?;
        Ok(())
    }

    /// Merge the task branch into its starting branch as the plan the user
    /// saw says, or stop with everything as it was. A merge removes the
    /// worktree. The task must not be working.
    pub fn merge_into_base(
        &mut self,
        task_id: i64,
        allowed: &MergePlan,
        title: &str,
        tools: &PullRequestTools,
    ) -> Result<MergeOutcome> {
        let now = self
            .merge_plan(task_id, tools)?
            .context("There is nothing left to merge")?;
        ensure!(
            now.head == allowed.head
                && now.base_head == allowed.base_head
                && now.uncommitted == allowed.uncommitted,
            "The branches changed since you chose Merge into main. Choose it again."
        );
        let workspace = load(&self.db, task_id)?.context("This task has no Git worktree")?;
        let directory = workspace.directory;
        let lock = Lock::acquire(self)?;
        let git = |args: &[&str]| tools.git(&directory, args);
        let mut head = now.head.clone();
        if !now.uncommitted.is_empty() {
            let message = title.trim();
            ensure!(!message.is_empty(), "The task has no title to commit with");
            stdout(&git(&["add", "--all"])?, "Staging the files")?;
            stdout(
                &git(&["commit", "--quiet", "-m", message])?,
                "Committing the files",
            )?;
            head = stdout(&git(&["rev-parse", "HEAD"])?, "Reading the commit")?;
        }
        // Puts the branch back at what the user saw, the files Bremen
        // committed uncommitted again.
        let restore = |git: &dyn Fn(&[&str]) -> Result<std::process::Output>| -> Result<()> {
            stdout(
                &git(&["reset", "--quiet", "--hard", &head])?,
                "Restoring the branch",
            )?;
            if head != now.head {
                stdout(
                    &git(&["reset", "--quiet", "--mixed", &now.head])?,
                    "Restoring the files",
                )?;
            }
            Ok(())
        };
        let stop = |stop, files, text| MergeOutcome {
            stop: Some(stop),
            files,
            text,
        };
        let rebased = now.moved_on;
        if rebased {
            if now.pushed {
                restore(&git)?;
                return Ok(stop(MergeStop::MovedOn, Vec::new(), None));
            }
            let rebase = git(&[
                "rebase",
                "--quiet",
                "--no-autostash",
                &format!("refs/heads/{}", now.base),
            ])?;
            if !rebase.status.success() {
                let conflicted = git(&["diff", "--name-only", "--diff-filter=U"])?;
                let files: Vec<String> = String::from_utf8_lossy(&conflicted.stdout)
                    .lines()
                    .map(str::to_owned)
                    .collect();
                let text = tail(&rebase);
                let _ = git(&["rebase", "--abort"]);
                restore(&git)?;
                return Ok(if files.is_empty() {
                    stop(MergeStop::Failed, files, text)
                } else {
                    stop(MergeStop::Conflict, files, None)
                });
            }
        }
        let merged = stdout(&git(&["rev-parse", "HEAD"])?, "Reading the branch")?;
        let reference = format!("refs/heads/{}", now.base);
        let fast_forward = match checkout_of(&directory, &reference, tools)? {
            Some(checkout) => {
                let dirty = uncommitted(&checkout, tools)?;
                let changed = stdout(
                    &git(&[
                        "diff",
                        "--name-only",
                        &format!("{}..{merged}", now.base_head),
                    ])?,
                    "Reading the merged files",
                )?;
                let overlap: Vec<String> = changed
                    .lines()
                    .filter(|path| dirty.iter().any(|d| d == path))
                    .map(str::to_owned)
                    .collect();
                if !overlap.is_empty() {
                    restore(&git)?;
                    return Ok(stop(MergeStop::LocalChanges, overlap, None));
                }
                tools.git(&checkout, &["merge", "--quiet", "--ff-only", &merged])?
            }
            None => git(&["update-ref", &reference, &merged, &now.base_head])?,
        };
        if !fast_forward.status.success() {
            let text = tail(&fast_forward);
            restore(&git)?;
            return Ok(stop(MergeStop::Failed, Vec::new(), text));
        }
        drop(lock);
        let value = LocalMerge {
            base: now.base.clone(),
            commit: merged,
            rebased,
            merged_ms: crate::store::now()?,
            continued: false,
        };
        let tx = self
            .db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let mut flow = crate::orchestration::storage::read(&tx, task_id)?
            .context("This task has no workflow")?;
        crate::store::audit(&tx, task_id, None, "branch_merged_locally", &value)?;
        flow.local_merge = Some(value);
        flow.kept_branch = None;
        crate::orchestration::storage::update(&tx, &mut flow)?;
        tx.commit()?;
        self.retire_git_workspace(task_id)?;
        Ok(MergeOutcome {
            stop: None,
            files: Vec::new(),
            text: None,
        })
    }
}

/// The worktree where `reference` is checked out, if any.
fn checkout_of(
    directory: &Path,
    reference: &str,
    tools: &PullRequestTools,
) -> Result<Option<PathBuf>> {
    let list = stdout(
        &tools.git(directory, &["worktree", "list", "--porcelain"])?,
        "Listing worktrees",
    )?;
    let mut path = None;
    for line in list.lines() {
        if let Some(value) = line.strip_prefix("worktree ") {
            path = Some(PathBuf::from(value));
        } else if line.strip_prefix("branch ") == Some(reference) {
            return Ok(path);
        }
    }
    Ok(None)
}
