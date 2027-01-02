//! Open PR for a managed task branch: what the push would send,
//! the commit Bremen makes of the files left uncommitted, and the push and
//! `gh pr create` Bremen runs when the user chooses Open PR. The plan and the
//! commit are local and quick; `PullRequestOpening::run` touches the network
//! and runs outside the store, on the caller's thread. Bremen's own Git here
//! runs the user's configuration (identity, credential helpers, signing)
//! without hooks, as every Git Bremen runs; `gh` comes from the login PATH.
use super::load;
use super::workspace::Lock;
use crate::publication::PR_FIELDS;
use crate::store::Store;
use crate::{PublishedPullRequest, PullRequestObservation};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// What Open PR sends, read from the task's worktree.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullRequestPlan {
    pub branch: String,
    /// The branch the PR goes into: the task's starting branch.
    pub base: String,
    /// The remote the branch goes to; none in a repository without one.
    pub remote: Option<String>,
    /// Detect a changed push URL without sending credentials to the page.
    push_target: Option<String>,
    /// Owner and repository parsed from a GitHub push URL, without credentials.
    pub repository: Option<String>,
    /// The branch's commit now; the open request must name the same one.
    pub head: String,
    /// Commits the remote branch lacks, newest first, by subject; the task's
    /// starting branch counts when the remote has no such branch yet.
    pub commits: Vec<String>,
    /// Paths Bremen commits first: changed, deleted or new files Git does
    /// not ignore.
    pub uncommitted: Vec<String>,
    /// The PR's body: the task's whole first message. The screen neither
    /// sees nor sends it; the plan the push uses is read again here.
    #[serde(skip)]
    pub body: String,
}

/// Where opening a PR stopped, for the card's reason line.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PullRequestStop {
    /// The repository has no remote; nothing was pushed.
    NoRemote,
    /// The planned push target could not be confirmed. Read a fresh plan.
    DestinationChanged,
    /// The remote refused the branch, as `git push --porcelain` marks it with
    /// `!` (the remote is ahead, or a rule refused it).
    PushRejected,
    /// The push failed some other way (network, credentials).
    PushFailed,
    /// Pushed; no `gh` on the login PATH.
    GhMissing,
    /// Pushed; `gh auth status` says no account is signed in.
    GhSignedOut,
    /// Pushed; `gh pr create` or `gh pr view` failed.
    CreateFailed,
    /// GitHub could not confirm a merge of the selected PR and commit.
    MergeFailed,
}

/// The end of one Open PR: the PR, opened or already open for the branch,
/// or where it stopped with Git's or gh's last lines.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullRequestOpening {
    /// `gh pr view --json` output for the branch's open PR.
    #[serde(skip)]
    pub observed: Option<String>,
    /// The PR already existed; none was created.
    pub existing: bool,
    pub stop: Option<PullRequestStop>,
    pub text: Option<String>,
}

/// The programs and environment Open PR runs: the user's in the app, a
/// fixture's in tests.
#[derive(Clone, Debug)]
pub struct PullRequestTools {
    pub git: PathBuf,
    pub path: OsString,
    /// Variables set on top of the app's own environment.
    pub env: Vec<(OsString, OsString)>,
}
impl PullRequestTools {
    #[must_use]
    pub fn user() -> Self {
        Self {
            git: "/usr/bin/git".into(),
            path: crate::providers::user_path().to_owned(),
            env: Vec::new(),
        }
    }
    pub(super) fn git(&self, directory: &Path, args: &[&str]) -> Result<Output> {
        let mut command = Command::new(&self.git);
        command
            .current_dir(directory)
            .env("PATH", &self.path)
            .env("GIT_TERMINAL_PROMPT", "0")
            .envs(self.env.iter().map(|(k, v)| (k, v)))
            // Bremen's Git runs no hooks and no filesystem monitor.
            .args([
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "core.fsmonitor=false",
            ])
            .args(args)
            .stdin(std::process::Stdio::null());
        Ok(command.output()?)
    }
    /// GitHub's merge time of the PR at `url`, from one `gh pr view`. None
    /// when gh is missing, signed out or fails, or the PR has no time.
    #[must_use]
    pub fn merge_time(&self, url: &str) -> Option<i64> {
        let output = self
            .gh(Path::new("/"), &["pr", "view", url, "--json", "mergedAt"])
            .ok()
            .filter(|output| output.status.success())?;
        crate::publication::merge_time_from(&String::from_utf8_lossy(&output.stdout))
    }
    fn gh(&self, directory: &Path, args: &[&str]) -> std::io::Result<Output> {
        let program = std::env::split_paths(&self.path)
            .map(|folder| folder.join("gh"))
            .find(|candidate| candidate.is_file())
            .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::NotFound))?;
        Command::new(program)
            .current_dir(directory)
            .env("PATH", &self.path)
            .env("GH_PROMPT_DISABLED", "1")
            .env("NO_COLOR", "1")
            .envs(self.env.iter().map(|(k, v)| (k, v)))
            .args(args)
            .stdin(std::process::Stdio::null())
            .output()
    }
}

/// Git's or gh's last lines, as the card shows them.
pub(super) fn tail(output: &Output) -> Option<String> {
    let text = String::from_utf8_lossy(&output.stderr);
    let text = text.trim();
    let text = if text.is_empty() {
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    } else {
        text.to_owned()
    };
    (!text.is_empty()).then(|| crate::timeline::clip(&text, 2048).0)
}

pub(super) fn stdout(output: &Output, what: &str) -> Result<String> {
    ensure!(
        output.status.success(),
        "{what} failed: {}",
        tail(output).unwrap_or_default()
    );
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn github_repository(url: &str) -> Option<String> {
    let path = url.strip_prefix("git@github.com:").or_else(|| {
        let (host, path) = url
            .strip_prefix("https://")
            .or_else(|| url.strip_prefix("ssh://"))?
            .split_once('/')?;
        (host.rsplit('@').next()? == "github.com").then_some(path)
    })?;
    let path = path.trim_end_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    let (owner, repo) = path.split_once('/')?;
    [owner, repo]
        .iter()
        .all(|s| {
            !s.is_empty()
                && *s != "."
                && *s != ".."
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        })
        .then(|| format!("github.com/{path}"))
}

fn push_target(
    directory: &Path,
    remote: &str,
    tools: &PullRequestTools,
) -> Result<(String, Option<String>)> {
    let urls = tools.git(directory, &["remote", "get-url", "--push", "--all", remote])?;
    ensure!(
        urls.status.success(),
        "Could not read the Git push destination."
    );
    let url = std::str::from_utf8(&urls.stdout)?.trim_end_matches('\n');
    ensure!(
        !url.is_empty() && !url.contains(['\r', '\n']),
        "Open PR needs a single push destination."
    );
    Ok((
        format!("{:x}", Sha256::digest(&urls.stdout)),
        github_repository(url),
    ))
}

impl PullRequestPlan {
    fn check_destination(&self, allowed: &Self) -> Result<()> {
        ensure!(
            self.branch == allowed.branch
                && self.base == allowed.base
                && self.remote == allowed.remote
                && self.push_target == allowed.push_target
                && self.repository == allowed.repository,
            "The push destination or PR base changed. Review the new plan before pushing."
        );
        Ok(())
    }
}

/// The last locally observed remote tip. Never contact a remote to draw a card.
pub(super) fn tracked_head(
    directory: &Path,
    remote: Option<&str>,
    branch: &str,
    tools: &PullRequestTools,
) -> Option<String> {
    let reference = format!("refs/remotes/{}/{branch}", remote?);
    let output = tools
        .git(directory, &["rev-parse", "--verify", "--quiet", &reference])
        .ok()?;
    stdout(&output, "Reading the remote branch").ok()
}

/// The remote a task branch goes to: the branch's own, then the base
/// branch's, then origin, then the only one; none without remotes.
pub(super) fn branch_remote(
    directory: &Path,
    branch: &str,
    base: &str,
    tools: &PullRequestTools,
) -> Result<Option<String>> {
    let remotes = stdout(&tools.git(directory, &["remote"])?, "Listing remotes")?;
    let remotes: Vec<&str> = remotes.lines().filter(|r| !r.is_empty()).collect();
    let configured = |name: &str| -> Result<Option<String>> {
        let out = tools.git(
            directory,
            &["config", "--get", &format!("branch.{name}.remote")],
        )?;
        Ok(out
            .status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
            .filter(|r| remotes.contains(&r.as_str())))
    };
    Ok(match configured(branch)?.or(configured(base)?) {
        Some(remote) => Some(remote),
        None if remotes.contains(&"origin") => Some("origin".to_owned()),
        None if remotes.len() == 1 => Some(remotes[0].to_owned()),
        None => None,
    })
}

/// Changed, deleted or new files Git does not ignore, sorted.
pub(super) fn uncommitted(directory: &Path, tools: &PullRequestTools) -> Result<Vec<String>> {
    let status = tools.git(
        directory,
        &["status", "--porcelain=v1", "-z", "--untracked-files=all"],
    )?;
    stdout(&status, "Reading uncommitted files")?;
    // Each entry starts with two status columns, the first often a space.
    let status = String::from_utf8_lossy(&status.stdout);
    let mut paths = Vec::new();
    let mut entries = status.split('\0').filter(|e| !e.is_empty());
    while let Some(entry) = entries.next() {
        let (code, path) = entry.split_at(entry.len().min(3));
        // A rename names its old path next; the new one is enough.
        if code.starts_with('R') || code.starts_with('C') {
            entries.next();
        }
        paths.push(path.to_owned());
    }
    paths.sort();
    Ok(paths)
}

impl Store {
    /// What Open PR would push for this task now. Teams and solo roles share this path.
    pub fn pull_request_plan(
        &self,
        task_id: i64,
        tools: &PullRequestTools,
    ) -> Result<PullRequestPlan> {
        let workspace = load(&self.db, task_id)?.context("This task has no Git worktree")?;
        let branch = workspace
            .worktree
            .as_ref()
            .map(|w| w.branch.clone())
            .filter(|b| !b.is_empty() && !workspace.retired)
            .context("This task's worktree was removed")?;
        let base = workspace
            .base_branch
            .clone()
            .context("This task has no starting branch")?;
        let directory = &workspace.directory;
        // A role's commits wait in the task's own object store until Bremen
        // imports them; the commit and the push need them in the repository.
        self.import_task_objects(task_id)?;
        let head = stdout(
            &tools.git(
                directory,
                &[
                    "rev-parse",
                    "--verify",
                    &format!("refs/heads/{branch}^{{commit}}"),
                ],
            )?,
            "Reading the branch",
        )?;
        let current = stdout(
            &tools.git(directory, &["symbolic-ref", "--quiet", "HEAD"])?,
            "Reading the worktree's branch",
        )?;
        ensure!(
            current == format!("refs/heads/{branch}"),
            "The worktree is not on {branch}"
        );
        let remote = branch_remote(directory, &branch, &base, tools)?;
        // Commits the remote branch lacks; before the first push, the ones
        // the starting branch lacks.
        let since = tracked_head(directory, remote.as_deref(), &branch, tools)
            .unwrap_or_else(|| format!("refs/heads/{base}"));
        let log = tools.git(
            directory,
            &[
                "log",
                "--no-merges",
                "--format=%s",
                &format!("{since}..{head}"),
            ],
        )?;
        let commits = if log.status.success() {
            String::from_utf8_lossy(&log.stdout)
                .lines()
                .map(str::to_owned)
                .collect()
        } else {
            Vec::new()
        };
        let uncommitted = uncommitted(directory, tools)?;
        let (push_target, repository) = match remote.as_deref() {
            Some(name) => {
                let (hash, repository) = push_target(directory, name, tools)?;
                (Some(hash), repository)
            }
            None => (None, None),
        };
        Ok(PullRequestPlan {
            branch,
            base,
            push_target,
            repository,
            remote,
            head,
            commits,
            uncommitted,
            body: self.task(task_id)?.request,
        })
    }

    /// Commit what the plan named as uncommitted, with the task title as the
    /// message, and answer the plan the push then sends. A plan that no
    /// longer matches the worktree is refused.
    pub fn commit_for_pull_request(
        &self,
        task_id: i64,
        allowed: &PullRequestPlan,
        title: &str,
        tools: &PullRequestTools,
    ) -> Result<PullRequestPlan> {
        let now = self.pull_request_plan(task_id, tools)?;
        now.check_destination(allowed)?;
        ensure!(
            now.head == allowed.head
                && now.uncommitted == allowed.uncommitted
                && now.commits == allowed.commits,
            "The task's files changed since you chose Open PR. Choose it again."
        );
        if now.uncommitted.is_empty() {
            return Ok(now);
        }
        let workspace = load(&self.db, task_id)?.context("This task has no Git worktree")?;
        let lock = Lock::acquire(self)?;
        stdout(
            &tools.git(&workspace.directory, &["add", "--all"])?,
            "Staging the files",
        )?;
        let message = title.trim();
        ensure!(!message.is_empty(), "The task has no title to commit with");
        stdout(
            &tools.git(&workspace.directory, &["commit", "--quiet", "-m", message])?,
            "Committing the files",
        )?;
        drop(lock);
        let committed = self.pull_request_plan(task_id, tools)?;
        committed.check_destination(allowed)?;
        Ok(committed)
    }

    /// Only the active task's recorded PR can be selected in the result card.
    pub fn reviewed_pull_request(
        &self,
        task_id: i64,
        plan: &PullRequestPlan,
        number: u64,
        tools: &PullRequestTools,
    ) -> Result<PullRequestPlan> {
        let current = self.pull_request_plan(task_id, tools)?;
        current.check_destination(plan)?;
        let repository = current
            .repository
            .as_deref()
            .context("Review this PR on GitHub.")?;
        let flow =
            crate::orchestration::storage::read(&self.db, task_id)?.context("Missing task")?;
        let last = &flow.pull_requests.last().context("This task has no PR")?.pr;
        ensure!(
            flow.active.is_none()
                && last.number == number
                && last
                    .url
                    .eq_ignore_ascii_case(&format!("https://{repository}/pull/{number}"))
                && last.state == "open"
                && last.is_draft != Some(true)
                && current.head == plan.head
                && current.uncommitted.is_empty()
                && plan.uncommitted.is_empty(),
            "The PR or worktree changed. Review the latest changes before merging."
        );
        Ok(current)
    }

    /// Keep the PR Open PR opened, as a role's observed PR is kept, so the
    /// result card, sidebar and Home show it. The task must not be working.
    pub fn record_opened_pull_request(&mut self, task_id: i64, observed: &str) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let mut flow = crate::orchestration::storage::read(&tx, task_id)?
            .context("This task has no workflow")?;
        ensure!(
            flow.active.is_none(),
            "The task started working; open the PR again when it finishes"
        );
        let attempt_id: i64 = tx.query_row(
            "SELECT coalesce(max(id),0) FROM attempts WHERE task_id=?1",
            [task_id],
            |r| r.get(0),
        )?;
        let pr = parse_observed(observed)?;
        let value = PullRequestObservation {
            tool_id: 0,
            attempt_id,
            observed_ms: crate::store::now()?,
            pr,
        };
        crate::store::audit(&tx, task_id, None, "pull_request_opened", &value)?;
        crate::publication::merge(&mut flow.pull_requests, value);
        crate::orchestration::storage::update(&tx, &mut flow)?;
        tx.commit()?;
        Ok(())
    }
}

fn parse_observed(raw: &str) -> Result<PublishedPullRequest> {
    Ok(crate::publication::observation(0, 0, raw)?.pr)
}

impl PullRequestOpening {
    /// The host checks the remote PR against the local branch shown on the
    /// card. GitHub compares the head again atomically when merging.
    pub fn merge(plan: &PullRequestPlan, number: u64, tools: &PullRequestTools) -> Result<Self> {
        let repo = plan
            .repository
            .as_deref()
            .and_then(|name| name.strip_prefix("github.com/"))
            .context("Review this PR on GitHub.")?;
        let url = format!("https://github.com/{repo}/pull/{number}");
        let fields = format!("{PR_FIELDS},headRefName,isCrossRepository");
        let view = tools.gh(Path::new("/"), &["pr", "view", &url, "--json", &fields])?;
        let mut pr: serde_json::Value = serde_json::from_str(&stdout(&view, "Reading the PR")?)?;
        ensure!(
            pr["state"] == "OPEN"
                && pr["isDraft"] == false
                && pr["isCrossRepository"] == false
                && pr["headRefName"] == plan.branch
                && pr["headRefOid"] == plan.head
                && pr["baseRefName"] == plan.base
                && pr["number"] == number
                && pr["url"]
                    .as_str()
                    .is_some_and(|value| value.eq_ignore_ascii_case(&url)),
            "The PR, branch or commit changed. Review it on GitHub."
        );
        let endpoint = format!("repos/{repo}/pulls/{number}/merge");
        let sha = format!("sha={}", plan.head);
        let result = tools.gh(
            Path::new("/"),
            &[
                "api",
                "--hostname",
                "github.com",
                "--method",
                "PUT",
                &endpoint,
                "-f",
                &sha,
            ],
        )?;
        let result: serde_json::Value = serde_json::from_str(&stdout(&result, "Merging the PR")?)?;
        ensure!(
            result["merged"] == true,
            "Check the merge status on GitHub."
        );
        pr["state"] = "MERGED".into();
        Ok(Self {
            observed: Some(pr.to_string()),
            existing: true,
            stop: None,
            text: None,
        })
    }

    /// Push the plan's branch and open its PR into the starting branch, or
    /// find the one already open. The branch goes only at the commit returned
    /// by `commit_for_pull_request`. The PR takes the task's short title and, as its body,
    /// the task's whole first message. Runs Git and gh over the network; no store is held.
    pub fn run(
        directory: &Path,
        plan: &PullRequestPlan,
        title: &str,
        tools: &PullRequestTools,
    ) -> Self {
        let stop = |stop, text| Self {
            observed: None,
            existing: false,
            stop: Some(stop),
            text,
        };
        let Some(remote) = plan.remote.as_deref() else {
            return stop(PullRequestStop::NoRemote, None);
        };
        if !push_target(directory, remote, tools).is_ok_and(|(target, repo)| {
            Some(&target) == plan.push_target.as_ref() && repo == plan.repository
        }) {
            return stop(PullRequestStop::DestinationChanged, None);
        }
        let reference = format!("refs/heads/{}", plan.branch);
        if !plan.uncommitted.is_empty()
            || !tools
                .git(directory, &["rev-parse", "--verify", &reference])
                .is_ok_and(|out| {
                    out.status.success() && String::from_utf8_lossy(&out.stdout).trim() == plan.head
                })
        {
            return stop(PullRequestStop::DestinationChanged, None);
        }
        let refspec = format!("{}:refs/heads/{}", plan.head, plan.branch);
        let push = match tools.git(
            directory,
            &[
                "-c",
                &format!("remote.{remote}.mirror=false"),
                "push",
                "--porcelain",
                "--no-follow-tags",
                "--recurse-submodules=no",
                "--",
                remote,
                &refspec,
            ],
        ) {
            Ok(out) => out,
            Err(error) => return stop(PullRequestStop::PushFailed, Some(format!("{error:#}"))),
        };
        if !push.status.success() {
            // `--porcelain` marks a refused ref with `!` in its first column.
            let rejected = String::from_utf8_lossy(&push.stdout)
                .lines()
                .any(|line| line.starts_with('!'));
            let kind = if rejected {
                PullRequestStop::PushRejected
            } else {
                PullRequestStop::PushFailed
            };
            return stop(kind, tail(&push));
        }
        // The branch tracks what it was pushed to, as `push -u` leaves it.
        let _ = tools.git(
            directory,
            &[
                "branch",
                "--set-upstream-to",
                &format!("{remote}/{}", plan.branch),
                &plan.branch,
            ],
        );
        let mut scoped = tools.clone();
        if let Some(repo) = &plan.repository {
            scoped.env.push(("GH_REPO".into(), repo.into()));
        }
        let tools = &scoped;
        match tools.gh(directory, &["auth", "status"]) {
            Err(_) => return stop(PullRequestStop::GhMissing, None),
            Ok(out) if !out.status.success() => {
                return stop(PullRequestStop::GhSignedOut, tail(&out))
            }
            Ok(_) => {}
        }
        let created = |text| stop(PullRequestStop::CreateFailed, text);
        let listed = match tools.gh(
            directory,
            &[
                "pr",
                "list",
                "--base",
                &plan.base,
                "--head",
                &plan.branch,
                "--state",
                "open",
                "--json",
                PR_FIELDS,
                "--limit",
                "1",
            ],
        ) {
            Ok(out) if out.status.success() => out,
            Ok(out) => return created(tail(&out)),
            Err(error) => return created(Some(error.to_string())),
        };
        let open: Vec<serde_json::Value> = match serde_json::from_slice(&listed.stdout) {
            Ok(list) => list,
            Err(error) => return created(Some(error.to_string())),
        };
        if let Some(existing) = open.into_iter().next() {
            return Self {
                observed: Some(existing.to_string()),
                existing: true,
                stop: None,
                text: None,
            };
        }
        let create = match tools.gh(
            directory,
            &[
                "pr",
                "create",
                "--base",
                &plan.base,
                "--head",
                &plan.branch,
                "--title",
                title,
                "--body",
                &plan.body,
            ],
        ) {
            Ok(out) if out.status.success() => out,
            Ok(out) => return created(tail(&out)),
            Err(error) => return created(Some(error.to_string())),
        };
        // gh prints the new PR's URL last.
        let url = String::from_utf8_lossy(&create.stdout)
            .lines()
            .rev()
            .find(|line| line.starts_with("https://"))
            .map(str::to_owned);
        let Some(url) = url else {
            return created(tail(&create));
        };
        match tools.gh(directory, &["pr", "view", &url, "--json", PR_FIELDS]) {
            Ok(out) if out.status.success() => Self {
                observed: Some(String::from_utf8_lossy(&out.stdout).trim().to_owned()),
                existing: false,
                stop: None,
                text: None,
            },
            Ok(out) => created(tail(&out)),
            Err(error) => created(Some(error.to_string())),
        }
    }
}
