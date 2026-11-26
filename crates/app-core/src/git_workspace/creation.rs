use super::workspace::Capture;
use super::{ensure, Context, CrewSelection, GitContext, Lock, Path, Result, Store, Task};
use serde::{Deserialize, Serialize};
use std::io::Read;
use std::process::{Child, ExitStatus};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GitCreationPhase {
    Preparing,
    CheckingOut,
    Ready,
}

/// The progress screen's name for a phase. `start_lead` begins when the files
/// are ready and lasts until the host has started the Lead or failed to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GitCreationStage {
    Prepare,
    Checkout,
    StartLead,
}
impl From<GitCreationPhase> for GitCreationStage {
    fn from(phase: GitCreationPhase) -> Self {
        match phase {
            GitCreationPhase::Preparing => Self::Prepare,
            GitCreationPhase::CheckingOut => Self::Checkout,
            GitCreationPhase::Ready => Self::StartLead,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GitCreationSnapshot {
    pub phase: GitCreationPhase,
    pub stage: GitCreationStage,
    /// Checkout only, once Git reports it. It never decreases.
    pub percent: Option<u8>,
    pub task_id: Option<i64>,
    pub stop_requested: bool,
}

/// Shared only with a creation worker. Cancellation is acknowledged after Git
/// and its output readers finish; the host must join before starting a fallback.
#[derive(Clone)]
pub struct GitCreationControl {
    state: Arc<Mutex<GitCreationSnapshot>>,
    cancelled: Arc<AtomicBool>,
    notify: fn(),
}
impl GitCreationControl {
    pub fn new(notify: fn()) -> Self {
        Self {
            state: Arc::new(Mutex::new(GitCreationSnapshot {
                phase: GitCreationPhase::Preparing,
                stage: GitCreationStage::Prepare,
                percent: None,
                task_id: None,
                stop_requested: false,
            })),
            cancelled: Arc::new(AtomicBool::new(false)),
            notify,
        }
    }
    #[must_use]
    pub fn snapshot(&self) -> GitCreationSnapshot {
        let mut state = self
            .state
            .lock()
            .expect("Workspace creation state must not be poisoned")
            .clone();
        state.stop_requested = self.cancelled.load(Ordering::SeqCst);
        state
    }
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        (self.notify)();
    }
    pub fn check(&self) -> Result<()> {
        ensure!(
            !self.cancelled.load(Ordering::SeqCst),
            "Workspace creation cancelled"
        );
        Ok(())
    }
    /// Reserve the saved task before commit; clear the reservation on rollback.
    pub fn record_task(&self, task_id: Option<i64>) {
        self.state
            .lock()
            .expect("Workspace creation state must not be poisoned")
            .task_id = task_id;
        (self.notify)();
    }
    pub(super) fn phase(&self, phase: GitCreationPhase) -> Result<()> {
        self.check()?;
        {
            let mut state = self
                .state
                .lock()
                .expect("Workspace creation state must not be poisoned");
            state.phase = phase;
            state.stage = phase.into();
            state.percent = None;
        }
        (self.notify)();
        Ok(())
    }
    /// Record a checkout percentage, notifying only when it rises.
    fn checkout_percent(&self, percent: u8) {
        {
            let mut state = self
                .state
                .lock()
                .expect("Workspace creation state must not be poisoned");
            if state.phase != GitCreationPhase::CheckingOut
                || state.percent.is_some_and(|p| p >= percent)
            {
                return;
            }
            state.percent = Some(percent);
        }
        (self.notify)();
    }
}

/// Why a Git command failed, as far as Bremen can tell. Git's checkout names
/// only the files it could not write, so Bremen reports a full disk itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GitFailure {
    DiskFull,
    Other,
}

/// A Git command that exited unsuccessfully. `stderr` is Git's own text,
/// without checkout progress lines; on a full disk only its first lines.
#[derive(Debug)]
pub struct GitCommandError {
    pub stderr: String,
    pub failure: GitFailure,
}
impl std::fmt::Display for GitCommandError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.failure {
            GitFailure::DiskFull => {
                write!(f, "Git operation failed on a full disk: {}", self.stderr)
            }
            GitFailure::Other => write!(f, "Git operation failed: {}", self.stderr),
        }
    }
}
impl std::error::Error for GitCommandError {}
impl GitCommandError {
    /// Git's trimmed error text when a failed Git command caused `error`.
    #[must_use]
    pub fn text(error: &anyhow::Error) -> Option<&str> {
        Self::find(error)
            .map(|e| e.stderr.trim())
            .filter(|text| !text.is_empty())
    }

    /// Why Git failed when a failed Git command caused `error`, even when
    /// Git printed nothing.
    #[must_use]
    pub fn failure(error: &anyhow::Error) -> Option<GitFailure> {
        Self::find(error).map(|e| e.failure)
    }

    fn find(error: &anyhow::Error) -> Option<&Self> {
        error.chain().find_map(|e| e.downcast_ref::<Self>())
    }
}

const CHECKOUT_PROGRESS: &[u8] = b"Updating files:";
/// Longer than any progress line. A longer fragment is kept as diagnostics.
const PROGRESS_LINE_LIMIT: usize = 256;

/// The percentage in one of `read-tree -v`'s "Updating files:  42% (n/m)"
/// lines. Git ends each with a carriage return and the last with ", done.".
pub(super) fn checkout_progress(line: &[u8]) -> Option<u8> {
    let rest = line.strip_prefix(CHECKOUT_PROGRESS)?.trim_ascii_start();
    let digits = rest.iter().take_while(|b| b.is_ascii_digit()).count();
    if !(1..=3).contains(&digits) || rest.get(digits) != Some(&b'%') {
        return None;
    }
    let value: u16 = std::str::from_utf8(&rest[..digits]).ok()?.parse().ok()?;
    Some(u8::try_from(value.min(100)).expect("A clamped percentage fits in u8"))
}

/// Read a checkout's stderr like `capture`, but send its progress lines to
/// `control` instead of keeping them, so a failure shows only Git's message.
pub(super) fn capture_checkout(
    mut reader: impl Read,
    limit: usize,
    control: &GitCreationControl,
) -> std::io::Result<Capture> {
    let mut result = Capture {
        bytes: Vec::new(),
        total: 0,
    };
    let mut line = Vec::with_capacity(PROGRESS_LINE_LIMIT);
    let end_line = |line: &mut Vec<u8>, kept: &mut Vec<u8>| {
        match checkout_progress(line) {
            Some(percent) => control.checkout_percent(percent),
            None => {
                let room = limit.saturating_sub(kept.len());
                kept.extend_from_slice(&line[..line.len().min(room)]);
            }
        }
        line.clear();
    };
    let mut buffer = [0; 16384];
    loop {
        let count = reader.read(&mut buffer)?;
        if count == 0 {
            end_line(&mut line, &mut result.bytes);
            return Ok(result);
        }
        result.total += count as u64;
        for &byte in &buffer[..count] {
            line.push(byte);
            if matches!(byte, b'\r' | b'\n') || line.len() >= PROGRESS_LINE_LIMIT {
                end_line(&mut line, &mut result.bytes);
            }
        }
    }
}

/// Wait for a fetch, or stop its process group on cancellation or at its
/// deadline. A fetch only
/// adds objects and moves one remote-tracking ref, and Git writes both
/// atomically, so a stopped or straggling transfer cannot damage a worktree
/// created afterwards; waiting for every member to exit adds nothing.
pub(super) fn wait_git(
    child: &mut Child,
    lock: &Lock,
    deadline: Option<Instant>,
) -> std::io::Result<ExitStatus> {
    let cancelled = || {
        deadline.is_some_and(|deadline| Instant::now() >= deadline)
            || lock
                .creation
                .as_ref()
                .is_some_and(|c| c.cancelled.load(Ordering::SeqCst))
    };
    // WNOWAIT keeps the leader unreaped, so its PID still names this group
    // when stragglers are signalled. A failed peek also stops the group, so
    // the leader is always reaped. Signal errors only mean the group left.
    let watched = loop {
        match crate::supervisor::peek_exit(child) {
            Ok(None) if !cancelled() => std::thread::sleep(Duration::from_millis(20)),
            Ok(_) => break Ok(()),
            Err(error) => break Err(error),
        }
    };
    // SAFETY: kill takes no pointers. The unreaped child or verified process
    // identity still anchors this owned process group; std only signals one child.
    unsafe { libc::kill(-(child.id() as i32), libc::SIGKILL) };
    let status = child.wait();
    watched.map_err(std::io::Error::other)?;
    status
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GitStart {
    pub base_branch: String,
    pub base_reference: String,
    pub commit: String,
    /// refreshed, `local_only`, or `local_fallback`. A failed fetch never silently
    /// substitutes another branch. The local commit is pinned before fetching.
    /// A refresh also moves the branch's remote-tracking ref, as `git fetch` does.
    pub source: String,
    pub fetch_error: Option<String>,
    pub uncommitted: usize,
}

impl Store {
    /// Resolve the default or chosen branch and refresh only that remote branch.
    /// Source files, index and local branch refs are left alone.
    pub fn git_task_start(
        &self,
        source: &Path,
        base: &str,
        control: &GitCreationControl,
    ) -> Result<Option<GitStart>> {
        control.check()?;
        let Some(summary) = self.source_summary(source, true)? else {
            return Ok(None);
        };
        let selected = if base.trim().is_empty() {
            summary
                .branches
                .iter()
                .find(|b| b.default)
                .map(|b| b.reference.clone())
                .context("The default branch was not found. Select a starting branch.")?
        } else {
            base.to_owned()
        };
        let mut start = self.refresh_git_start(source, selected, control, None)?;
        start.uncommitted = summary.uncommitted;
        Ok(Some(start))
    }

    /// Resolve a named starting branch and refresh it from its remote, without
    /// reading the rest of the source project. `uncommitted` is left at zero.
    /// A fetch that outlasts `limit` is stopped and counts as failed.
    pub(super) fn refresh_git_start(
        &self,
        source: &Path,
        mut selected: String,
        control: &GitCreationControl,
        limit: Option<Duration>,
    ) -> Result<GitStart> {
        let mut lock = Lock::acquire_waiting(self)?;
        lock.creation = Some(control.clone());
        ensure!(
            selected.len() <= 1024 && !selected.starts_with('-'),
            "Check the starting branch"
        );
        if selected != "HEAD" && !selected.starts_with("refs/") {
            let local_ref = format!("refs/heads/{selected}");
            selected = if super::metadata(
                &lock,
                source,
                false,
                &["show-ref", "--verify", "--quiet", &local_ref],
            )
            .is_ok()
            {
                local_ref
            } else {
                format!("refs/remotes/{selected}")
            };
        }
        let symbolic = super::metadata(
            &lock,
            source,
            false,
            &[
                "rev-parse",
                "--symbolic-full-name",
                "--verify",
                "--end-of-options",
                &selected,
            ],
        )?;
        let symbolic = std::str::from_utf8(&symbolic)?.trim();
        let remote_selection = symbolic
            .strip_prefix("refs/remotes/")
            .and_then(|v| v.split_once('/'));
        let branch = symbolic
            .strip_prefix("refs/heads/")
            .or_else(|| remote_selection.map(|(_, b)| b))
            .context("Select a starting branch")?
            .to_owned();
        let local = super::oid(&super::metadata(
            &lock,
            source,
            false,
            &[
                "rev-parse",
                "--verify",
                "--end-of-options",
                &format!("{selected}^{{commit}}"),
            ],
        )?)?;
        let remote = remote_selection
            .map(|(r, _)| r.to_owned())
            .or_else(|| {
                super::metadata(
                    &lock,
                    source,
                    false,
                    &["config", "--get", &format!("branch.{branch}.remote")],
                )
                .ok()
                .and_then(|v| String::from_utf8(v).ok())
                .map(|v| v.trim().to_owned())
            })
            .unwrap_or_else(|| "origin".into());
        let remote_branch = remote_selection
            .map(|(_, b)| format!("refs/heads/{b}"))
            .or_else(|| {
                super::metadata(
                    &lock,
                    source,
                    false,
                    &["config", "--get", &format!("branch.{branch}.merge")],
                )
                .ok()
                .and_then(|v| String::from_utf8(v).ok())
                .map(|v| v.trim().to_owned())
            })
            .unwrap_or_else(|| format!("refs/heads/{branch}"));
        let mut start = GitStart {
            base_reference: symbolic.to_owned(),
            base_branch: symbolic
                .strip_prefix("refs/heads/")
                .or_else(|| symbolic.strip_prefix("refs/remotes/"))
                .context("Invalid symbolic Git reference")?
                .to_owned(),
            commit: local,
            source: "local_only".into(),
            fetch_error: None,
            uncommitted: 0,
        };
        if super::metadata(&lock, source, false, &["remote", "get-url", &remote]).is_ok() {
            let fetched = match remote_branch.strip_prefix("refs/heads/") {
                Some(name) => {
                    let tracking = format!("refs/remotes/{remote}/{name}");
                    let refspec = format!("+{remote_branch}:{tracking}");
                    if let Err(error) =
                        super::task_objects::import_repository(&lock, &self.db, source)
                    {
                        crate::diagnostic!(
                            "git",
                            "could not import task Git objects before a fetch: {error:#}"
                        );
                    }
                    // Network waits must not hold the store-wide lock needed by
                    // already running workspaces; Git locks the ref it updates.
                    drop(lock);
                    let held = tempfile::NamedTempFile::new_in(
                        self.path.parent().context("missing store parent")?,
                    )?;
                    let mut lock = Lock::at(held.path())?;
                    lock.creation = Some(control.clone());
                    let deadline = limit.map(|limit| Instant::now() + limit);
                    super::git_in(
                        &lock,
                        source,
                        GitContext::Fetch { deadline },
                        &super::args(&[
                            "fetch",
                            "--no-tags",
                            "--no-prune",
                            "--no-prune-tags",
                            "--no-recurse-submodules",
                            "--no-write-fetch-head",
                            "--refmap=",
                            "--",
                            &remote,
                            &refspec,
                        ]),
                        None,
                        None,
                        1024,
                    )
                    .map_err(|error| match (limit, deadline) {
                        (Some(limit), Some(deadline)) if Instant::now() >= deadline => {
                            anyhow::anyhow!(
                                "The fetch did not finish in {} seconds",
                                limit.as_secs()
                            )
                        }
                        _ => error,
                    })
                    .and_then(|_| {
                        lock.creation = None;
                        super::oid(&super::metadata(
                            &lock,
                            source,
                            false,
                            &["rev-parse", "--verify", &tracking],
                        )?)
                    })
                }
                None => Err(anyhow::anyhow!(
                    "The upstream {remote_branch} is not a remote branch"
                )),
            };
            control.check()?;
            match fetched {
                Ok(commit) => {
                    start.commit = commit;
                    start.source = "refreshed".into();
                }
                Err(error) => {
                    start.source = "local_fallback".into();
                    start.fetch_error = Some(format!("{error:#}"));
                }
            }
        }
        control.check()?;
        Ok(start)
    }

    pub fn promote_chat_to_git_task(
        &mut self,
        id: i64,
        source: &Path,
        start: &GitStart,
        crew: &CrewSelection,
        control: &GitCreationControl,
    ) -> Result<Task> {
        let original = self.task(id)?;
        crate::terminal::ensure_workspace_idle(&original.workspace)?;
        let task = self.create_git_task_with_configuration(
            &original.request,
            source,
            &start.commit,
            Some(control),
            Some(id),
            |db| {
                Ok((
                    crate::crews::select(db, crew)?,
                    crate::TaskSettings::default(),
                    false,
                ))
            },
        )?;
        let mut git = self
            .git_workspace(id)?
            .context("The promoted task has no worktree")?;
        git.base_branch = Some(start.base_branch.clone());
        git.base_reference = Some(start.base_reference.clone());
        git.fetch_error = start.fetch_error.clone();
        super::save(&self.db, &git)?;
        let crew = self.task_crew_revision(id)?;
        let mut flow = self.workflow(id)?.context("The chat history is missing")?;
        crate::task_chat::seat_lead(
            &mut flow,
            &crew,
            "Continue the saved conversation as the Lead's task in this Git workspace. Choose the needed roles from the saved team.",
            "The user made this chat a task",
        )?;
        self.save_workflow(&mut flow)?;
        control.phase(GitCreationPhase::Ready)?;
        Ok(task)
    }

    pub fn create_git_task_controlled(
        &mut self,
        request: &str,
        source: &Path,
        start: &GitStart,
        crew: &CrewSelection,
        settings: &crate::TaskSettings,
        control: &GitCreationControl,
    ) -> Result<Task> {
        let task = self.create_git_task_with_configuration(
            request,
            source,
            &start.commit,
            Some(control),
            None,
            |db| {
                Ok((
                    crate::crews::select(db, crew)?,
                    settings.clone(),
                    crew.alone(),
                ))
            },
        )?;
        let mut workspace = self
            .git_workspace(task.id)?
            .context("missing created workspace")?;
        workspace.base_branch = Some(start.base_branch.clone());
        workspace.base_reference = Some(start.base_reference.clone());
        workspace.fetch_error = start.fetch_error.clone();
        super::save(&self.db, &workspace)?;
        control.phase(GitCreationPhase::Ready)?;
        Ok(task)
    }
}
