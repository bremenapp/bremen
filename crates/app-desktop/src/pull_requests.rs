//! Open PR's push and `gh pr create`, run in the background so the screen
//! stays responsive while Git and GitHub answer. The host commits first, on
//! its own thread; the job pushes, opens or finds the PR, keeps it with the
//! task, and Home reports each task's latest job until the next one starts.
//! While a job works, its task takes no new work, so the branch Bremen pushes
//! is the one the user allowed and the PR lands on an idle task.
use app_core::{PullRequestOpening, PullRequestPlan, PullRequestStop, PullRequestTools, Store};
use serde::Serialize;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

/// One Open PR as Home reports it: working, or how it ended.
#[derive(Clone, Debug, Serialize)]
pub(crate) struct PullRequestJob {
    /// Names this job, so a card follows its own and not an older one.
    pub id: u64,
    pub task_id: i64,
    pub branch: String,
    pub remote: Option<String>,
    pub working: bool,
    /// Where it stopped; none once working ends with the PR shown.
    pub stop: Option<PullRequestStop>,
    /// Git's or gh's last lines for a stop.
    pub text: Option<String>,
}

#[derive(Default)]
#[cfg_attr(test, derive(Clone))]
pub(crate) struct PullRequests {
    pub(crate) pending: BTreeMap<i64, (String, PullRequestPlan)>,
    jobs: Arc<Mutex<BTreeMap<i64, PullRequestJob>>>,
    next: Arc<Mutex<u64>>,
}

impl PullRequests {
    pub(crate) fn jobs(&self) -> Vec<PullRequestJob> {
        self.jobs
            .lock()
            .expect("Open PR jobs must not be poisoned")
            .values()
            .cloned()
            .collect()
    }

    /// Whether Bremen is pushing this task's branch or opening its PR now.
    pub(crate) fn working(&self, task_id: i64) -> bool {
        self.jobs
            .lock()
            .expect("Open PR jobs must not be poisoned")
            .get(&task_id)
            .is_some_and(|job| job.working)
    }

    /// Push the committed plan and open its PR on a thread; answers the job's id.
    pub(crate) fn start(
        &self,
        task_id: i64,
        database: PathBuf,
        directory: PathBuf,
        plan: PullRequestPlan,
        title: String,
        tools: PullRequestTools,
    ) -> u64 {
        let id = {
            let mut next = self.next.lock().expect("Open PR jobs must not be poisoned");
            *next += 1;
            *next
        };
        let job = PullRequestJob {
            id,
            task_id,
            branch: plan.branch.clone(),
            remote: plan.remote.clone(),
            working: true,
            stop: None,
            text: None,
        };
        self.jobs
            .lock()
            .expect("Open PR jobs must not be poisoned")
            .insert(task_id, job);
        crate::bridge::changed();
        let jobs = self.jobs.clone();
        std::thread::spawn(move || {
            // Ends the job when the thread does, a panic included, so the task
            // takes work again.
            struct Finish {
                jobs: Arc<Mutex<BTreeMap<i64, PullRequestJob>>>,
                task_id: i64,
                id: u64,
                stop: Option<PullRequestStop>,
                text: Option<String>,
            }
            impl Drop for Finish {
                fn drop(&mut self) {
                    if let Ok(mut jobs) = self.jobs.lock() {
                        if let Some(job) = jobs.get_mut(&self.task_id).filter(|j| j.id == self.id) {
                            job.working = false;
                            job.stop = self.stop.take();
                            job.text = self.text.take();
                        }
                    }
                    crate::bridge::changed();
                }
            }
            let mut finish = Finish {
                jobs,
                task_id,
                id,
                stop: Some(PullRequestStop::CreateFailed),
                text: None,
            };
            let opening = PullRequestOpening::run(&directory, &plan, &title, &tools);
            finish.stop = opening.stop;
            finish.text = opening.text;
            if let Some(observed) = opening.observed {
                let kept = Store::open(&database)
                    .and_then(|mut store| store.record_opened_pull_request(task_id, &observed));
                if let Err(error) = kept {
                    app_core::diagnostic!(
                        "pull_request",
                        "task {task_id}: could not keep the PR: {error:#}"
                    );
                    finish.stop = Some(PullRequestStop::CreateFailed);
                    finish.text = Some(format!("{error:#}"));
                }
            }
        });
        id
    }
}
