//! One short-lived worker prepares files; the host alone starts model execution.
//! The worker creates a new task or retries an existing task's interrupted
//! checkout. The worker saves the task and its attachments together. Only the
//! host starts execution. Cancelling or quitting returns a new task's files to
//! its draft and moves it to Trash, leaving a retried task untouched.
use anyhow::{Context, Result};
use app_core::{CrewSelection, GitCreationControl, GitStart, Store, Task, TaskSettings};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};

type CreatedTask = Result<(Task, Option<GitStart>)>;

pub(super) struct Creation {
    pub id: String,
    pub project: Option<PathBuf>,
    pub attachments: Vec<String>,
    pub control: GitCreationControl,
    pub cancelled: bool,
    pub retains_task: bool,
    worker: Option<JoinHandle<CreatedTask>>,
    pub response: Option<serde_json::Value>,
    done: Arc<AtomicBool>,
    #[cfg(test)]
    completion: std::sync::mpsc::Receiver<()>,
}
impl Creation {
    pub fn start(
        database: PathBuf,
        project: Option<PathBuf>,
        base: String,
        request: String,
        attachments: Vec<String>,
        crew: CrewSelection,
        settings: TaskSettings,
    ) -> Result<Self> {
        let control = GitCreationControl::new(crate::bridge::changed);
        let copy = control.clone();
        let worker_project = project.clone();
        let files = attachments.clone();
        let worker_crew = crew;
        let id = format!(
            "creation-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_nanos()
        );
        let done = Arc::new(AtomicBool::new(false));
        let completed = done.clone();
        #[cfg(test)]
        let (notify, completion) = std::sync::mpsc::channel();
        let worker = thread::Builder::new()
            .name("task-creation".into())
            .spawn(move || {
                let result = (|| {
                    let mut store = Store::open(&database)?;
                    let input = app_core::InitialRequest {
                        text: &request,
                        attachments: &files,
                    };
                    let Some(worker_project) = worker_project else {
                        copy.check()?;
                        let task = store.create_chat_task_notified(
                            input,
                            &worker_crew,
                            &settings,
                            |id| copy.record_task(id),
                        )?;
                        return Ok((task, None));
                    };
                    let start = store.git_task_start(&worker_project, &base, &copy)?;
                    copy.check()?;
                    let task = match &start {
                        Some(start) => store.create_git_task_controlled(
                            input,
                            &worker_project,
                            start,
                            &worker_crew,
                            &settings,
                            &copy,
                        )?,
                        // Retained for older headless requests. NewTask rejects
                        // non-Git projects before starting this worker.
                        None => store.create_task_with_crew_notified(
                            input,
                            &worker_project,
                            &worker_crew,
                            &settings,
                            |id| copy.record_task(id),
                        )?,
                    };
                    Ok((task, start))
                })();
                completed.store(true, Ordering::Release);
                #[cfg(test)]
                let _ = notify.send(());
                crate::bridge::changed();
                result
            })?;
        Ok(Self {
            id,
            project,
            attachments,
            control,
            cancelled: false,
            retains_task: false,
            worker: Some(worker),
            response: None,
            done,
            #[cfg(test)]
            completion,
        })
    }
    pub fn finished(&self) -> bool {
        self.done.load(Ordering::Acquire) || self.worker.as_ref().is_none_or(|w| w.is_finished())
    }
    // Tests need the unpublished result, not a deadline for Git process startup.
    // The worker's own Git/SQLite failures still close the channel and surface.
    #[cfg(test)]
    pub fn wait_for_result(&self) -> Result<()> {
        if !self.finished() {
            self.completion
                .recv()
                .context("The creation worker exited before publishing its result")?;
        }
        Ok(())
    }
    pub fn retry(database: PathBuf, task_id: i64, token: String, project: PathBuf) -> Result<Self> {
        let control = GitCreationControl::new(crate::bridge::changed);
        control.record_task(Some(task_id));
        let copy = control.clone();
        let done = Arc::new(AtomicBool::new(false));
        let completed = done.clone();
        #[cfg(test)]
        let (notify, completion) = std::sync::mpsc::channel();
        let id = format!(
            "retry-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_nanos()
        );
        let worker = thread::Builder::new()
            .name("worktree-retry".into())
            .spawn(move || {
                let result = (|| {
                    let mut store = Store::open(&database)?;
                    Ok((store.retry_git_workspace(task_id, &token, &copy)?, None))
                })();
                completed.store(true, Ordering::Release);
                #[cfg(test)]
                let _ = notify.send(());
                crate::bridge::changed();
                result
            })?;
        Ok(Self {
            id,
            project: Some(project),
            attachments: Vec::new(),
            control,
            cancelled: false,
            retains_task: true,
            worker: Some(worker),
            response: None,
            done,
            #[cfg(test)]
            completion,
        })
    }
    pub fn stop(&mut self) -> Result<Option<i64>> {
        if self.response.is_some() {
            return Ok(None);
        }
        self.control.cancel();
        let task_id = if self.worker.is_some() {
            self.join().ok().map(|(task, _)| task.id)
        } else {
            None
        }
        .or(self.control.snapshot().task_id);
        Ok(if self.retains_task { None } else { task_id })
    }
    pub fn join(&mut self) -> CreatedTask {
        match self
            .worker
            .take()
            .context("The creation result is missing")?
            .join()
        {
            Ok(result) => result,
            Err(_) => anyhow::bail!("The workspace creation worker stopped unexpectedly"),
        }
    }
}
impl Drop for Creation {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}
