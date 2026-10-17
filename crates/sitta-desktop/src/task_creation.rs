//! One short-lived worker prepares files; the host alone starts model execution.
use anyhow::{ensure, Context, Result};
use sitta_core::*;
use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread::{self, JoinHandle},
};

type CreatedTask = Result<(Task, Option<GitStart>)>;

pub(super) struct Creation {
    pub id: String,
    pub project: Option<PathBuf>,
    pub request: String,
    pub crew: CrewSelection,
    pub control: GitCreationControl,
    pub fallback: bool,
    pub cancelled: bool,
    worker: Option<JoinHandle<CreatedTask>>,
    pub response: Option<serde_json::Value>,
    done: Arc<AtomicBool>,
}
impl Creation {
    pub fn start(
        database: PathBuf,
        project: Option<PathBuf>,
        base: String,
        request: String,
        crew: CrewSelection,
    ) -> Result<Self> {
        let control = GitCreationControl::new(crate::bridge::changed);
        let copy = control.clone();
        let worker_project = project.clone();
        let worker_request = request.clone();
        let worker_crew = crew.clone();
        let id = format!(
            "creation-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_nanos()
        );
        let done = Arc::new(AtomicBool::new(false));
        let completed = done.clone();
        let worker = thread::Builder::new()
            .name("task-creation".into())
            .spawn(move || {
                let result = (|| {
                    let mut store = Store::open(&database)?;
                    let Some(worker_project) = worker_project else {
                        copy.check()?;
                        let task = store.create_chat_task_notified(
                            &worker_request,
                            &worker_crew,
                            |id| copy.record_task(id),
                        )?;
                        return Ok((task, None));
                    };
                    let start = store.git_task_start(&worker_project, &base, &copy)?;
                    copy.check()?;
                    let task = match &start {
                        Some(start) => store.create_git_task_controlled(
                            &worker_request,
                            &worker_project,
                            start,
                            &worker_crew,
                            &copy,
                        )?,
                        None => store.create_task_with_crew_notified(
                            &worker_request,
                            &worker_project,
                            &worker_crew,
                            |id| copy.record_task(id),
                        )?,
                    };
                    Ok((task, start))
                })();
                completed.store(true, Ordering::Release);
                crate::bridge::changed();
                result
            })?;
        Ok(Self {
            id,
            project,
            request,
            crew,
            control,
            fallback: false,
            cancelled: false,
            worker: Some(worker),
            response: None,
            done,
        })
    }
    pub fn finished(&self) -> bool {
        self.done.load(Ordering::Acquire) || self.worker.as_ref().is_none_or(|w| w.is_finished())
    }
    pub fn stop(&mut self) -> Result<Option<i64>> {
        if self.response.is_some() {
            ensure!(
                !self.control.snapshot().termination_uncertain,
                "Could not confirm workspace creation process termination"
            );
            return Ok(None);
        }
        self.control.cancel();
        let task_id = if self.worker.is_some() {
            self.join().ok().map(|(task, _)| task.id)
        } else {
            None
        }
        .or(self.control.snapshot().task_id);
        ensure!(
            !self.control.snapshot().termination_uncertain,
            "Could not confirm workspace creation process termination"
        );
        Ok(task_id)
    }
    pub fn join(&mut self) -> CreatedTask {
        match self
            .worker
            .take()
            .context("The creation result is missing")?
            .join()
        {
            Ok(result) => result,
            Err(_) => {
                self.control.mark_termination_uncertain();
                anyhow::bail!("The workspace creation worker stopped unexpectedly")
            }
        }
    }
}
impl Drop for Creation {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}
