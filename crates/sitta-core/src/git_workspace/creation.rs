use super::*;
use serde::{Deserialize, Serialize};
use std::{
    process::{Child, ExitStatus},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GitCreationPhase {
    Preparing,
    CheckingOut,
    Ready,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GitCreationSnapshot {
    pub phase: GitCreationPhase,
    pub task_id: Option<i64>,
    pub stop_requested: bool,
    pub termination_uncertain: bool,
}

/// Shared only with a creation worker. Cancellation is acknowledged after Git
/// and its output readers finish; the host must join before starting a fallback.
#[derive(Clone)]
pub struct GitCreationControl {
    state: Arc<Mutex<GitCreationSnapshot>>,
    cancelled: Arc<AtomicBool>,
    pub(super) uncertain: Arc<AtomicBool>,
    notify: fn(),
}
impl GitCreationControl {
    pub fn new(notify: fn()) -> Self {
        Self {
            state: Arc::new(Mutex::new(GitCreationSnapshot {
                phase: GitCreationPhase::Preparing,
                task_id: None,
                stop_requested: false,
                termination_uncertain: false,
            })),
            cancelled: Arc::new(AtomicBool::new(false)),
            uncertain: Arc::new(AtomicBool::new(false)),
            notify,
        }
    }
    pub fn snapshot(&self) -> GitCreationSnapshot {
        let mut state = self.state.lock().unwrap().clone();
        state.stop_requested = self.cancelled.load(Ordering::SeqCst);
        state.termination_uncertain = self.uncertain.load(Ordering::SeqCst);
        state
    }
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        (self.notify)();
    }
    /// A worker panic or failed process observation must never enable fallback.
    pub fn mark_termination_uncertain(&self) {
        self.uncertain.store(true, Ordering::SeqCst);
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
        self.state.lock().unwrap().task_id = task_id;
        (self.notify)();
    }
    pub(super) fn phase(&self, phase: GitCreationPhase) -> Result<()> {
        self.check()?;
        self.state.lock().unwrap().phase = phase;
        (self.notify)();
        Ok(())
    }
}

pub(super) fn wait_git(child: &mut Child, lock: &Lock) -> std::io::Result<ExitStatus> {
    // Checkout/registration finish before acknowledging a stop so their durable
    // ownership record remains usable by the existing trash path.
    let result = (|| -> Result<ExitStatus> {
        let started = Instant::now();
        let mut stopping = None;
        loop {
            if crate::supervisor::utility_group_stopped(child)? {
                return Ok(child.wait()?);
            }
            if stopping.is_none()
                && (crate::supervisor::peek_exit(child)?.is_some()
                    || started.elapsed() > Duration::from_secs(30)
                    || lock
                        .creation
                        .as_ref()
                        .is_some_and(|c| c.cancelled.load(Ordering::SeqCst)))
            {
                // WNOWAIT keeps the leader PID allocated until its whole group stops.
                let result = unsafe { libc::kill(-(child.id() as i32), libc::SIGKILL) };
                if result != 0
                    && std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
                {
                    return Err(std::io::Error::last_os_error().into());
                }
                stopping = Some(Instant::now());
            }
            ensure!(
                !stopping.is_some_and(|at| at.elapsed() > Duration::from_secs(2)),
                "Could not confirm Git transfer process termination"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    })();
    if result.is_err() {
        if let Some(control) = &lock.creation {
            control.uncertain.store(true, Ordering::SeqCst);
        }
    }
    result.map_err(std::io::Error::other)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GitStart {
    pub base_branch: String,
    pub base_reference: String,
    pub commit: String,
    /// refreshed, local_only, or local_fallback. A failed fetch never silently
    /// substitutes another branch. The local commit is pinned before fetching.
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
        let Some(summary) = self.git_source_summary(source)? else {
            return Ok(None);
        };
        let mut lock = Lock::acquire(self)?;
        lock.creation = Some(control.clone());
        let mut selected = if base.trim().is_empty() {
            summary
                .branches
                .iter()
                .find(|b| b.default)
                .map(|b| b.reference.clone())
                .context("The default branch was not found. Select a starting branch.")?
        } else {
            base.to_owned()
        };
        ensure!(
            selected.len() <= 1024 && !selected.starts_with('-'),
            "Check the starting branch"
        );
        if selected != "HEAD" && !selected.starts_with("refs/") {
            let local_ref = format!("refs/heads/{selected}");
            selected = if metadata(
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
        let symbolic = metadata(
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
        let local = oid(&metadata(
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
                metadata(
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
                metadata(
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
                .unwrap()
                .to_owned(),
            commit: local,
            source: "local_only".into(),
            fetch_error: None,
            uncommitted: summary.uncommitted,
        };
        if metadata(&lock, source, false, &["remote", "get-url", &remote]).is_ok() {
            // Private ref prevents parallel fetches from racing through FETCH_HEAD.
            let temporary = tempfile::Builder::new()
                .prefix("fetch-")
                .tempfile_in(self.path.parent().context("missing store parent")?)?;
            let reference = format!(
                "refs/sitta/fetch/{}",
                temporary.path().file_name().unwrap().to_string_lossy()
            );
            let refspec = format!("+{remote_branch}:{reference}");
            // Only this private destination is written. Network waits must not
            // hold the store-wide lock needed by already running workspaces.
            drop(lock);
            let mut lock = Lock::at(temporary.path())?;
            lock.creation = Some(control.clone());
            let fetched = git_in(
                &lock,
                source,
                GitContext::Fetch,
                &args(&[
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
            );
            // Cleanup queries must run even after cancellation, once the process stopped.
            lock.creation = None;
            if control.snapshot().termination_uncertain {
                return Err(fetched.err().unwrap_or_else(|| {
                    anyhow::anyhow!("Could not confirm Git transfer termination")
                }))
                .context("Confirm Git transfer termination before trying again");
            }
            match fetched {
                Ok(_) => {
                    start.commit = oid(&metadata(
                        &lock,
                        source,
                        false,
                        &["rev-parse", "--verify", &reference],
                    )?)?;
                    start.source = "refreshed".into();
                }
                Err(error) => {
                    start.source = "local_fallback".into();
                    start.fetch_error = Some(format!("{error:#}"));
                }
            }
            let _ = metadata(&lock, source, false, &["update-ref", "-d", &reference]);
        }
        control.check()?;
        Ok(Some(start))
    }

    pub fn create_git_task_controlled(
        &mut self,
        request: &str,
        source: &Path,
        start: &GitStart,
        crew: &CrewSelection,
        control: &GitCreationControl,
    ) -> Result<Task> {
        let task = self.create_git_task_with_configuration(
            request,
            source,
            &start.commit,
            Some(control),
            |db| crate::crews::select(db, crew),
        )?;
        let mut workspace = self
            .git_workspace(task.id)?
            .context("missing created workspace")?;
        workspace.base_branch = Some(start.base_branch.clone());
        workspace.base_reference = Some(start.base_reference.clone());
        save(&self.db, &workspace)?;
        control.phase(GitCreationPhase::Ready)?;
        Ok(task)
    }
}
