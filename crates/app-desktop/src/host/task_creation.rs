//! Create a task and keep the worktree job until its result is acknowledged.
use super::app_host::RECENT_PROJECTS;
use super::AppHost;
use anyhow::{ensure, Context, Result};
use app_core::orchestration as flow;
use app_core::{CrewSelection, GitStart, Task};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
impl AppHost {
    /// Auto: the Lead alone, proposing the team for the user to approve.
    pub(super) fn auto_crew(&self) -> Result<CrewSelection> {
        let lead = self.store.lead_role()?;
        ensure!(
            self.store.role_revision(lead)?.runnable(),
            "Connect Claude or Codex to configure the Lead model"
        );
        Ok(CrewSelection::Auto { lead })
    }

    pub(super) fn create_task(
        &mut self,
        project: Option<PathBuf>,
        base: String,
        request: String,
        selection: CrewSelection,
    ) -> Result<Value> {
        ensure!(
            !request.trim().is_empty() && request.len() <= 16 * 1024,
            "Enter a task request of 1–16,384 bytes"
        );
        ensure!(base.len() <= 1024, "The starting branch name is too long");
        ensure!(
            self.creation.as_ref().is_none_or(|c| c.response.is_some()),
            "Workspace creation is in progress"
        );
        if let CrewSelection::Saved { crew } = &selection {
            let selected = self
                .store
                .saved_crews()?
                .into_iter()
                .find(|t| t.reference == *crew)
                .context("The team configuration changed. Select it again.")?;
            let role = selected
                .config
                .orchestrator
                .as_deref()
                .context("Select the team's orchestration role")?;
            flow::ModelRequest::configured(
                &selected,
                role,
                None,
                (&request).into(),
                "New user task".into(),
            )?;
        }
        let project = if let Some(project) = project {
            let project = project.canonicalize()?;
            ensure!(project.is_dir(), "Select a project folder");
            ensure!(
                !self.internal_workspace(&project),
                "Choose No folder instead of a folder inside Bremen's data"
            );
            self.remember_project(&project)?;
            Some(project)
        } else {
            None
        };
        let creation = self.creation.insert(crate::task_creation::Creation::start(
            self.directory.join("tasks.sqlite"),
            project,
            base,
            request,
            selection,
            self.settings.task_execution.clone(),
        )?);
        Ok(
            json!({"operation_id": creation.id, "state": "preparing", "progress": creation.control.snapshot()}),
        )
    }

    /// The folder a task was just started in leads the recent projects.
    pub(super) fn remember_project(&mut self, project: &Path) -> Result<()> {
        if self.settings.projects.first().map(PathBuf::as_path) == Some(project) {
            return Ok(());
        }
        let mut next = self.settings.clone();
        next.projects.retain(|p| p != project);
        next.projects.insert(0, project.to_path_buf());
        next.projects.truncate(RECENT_PROJECTS);
        self.save_settings(&next)?;
        self.replace_settings(next)
    }

    pub(super) fn activate_created(
        &mut self,
        task: Task,
        start: Option<GitStart>,
        project: Option<&Path>,
    ) -> Result<Value> {
        if let Some(project) = project {
            self.update_project_preferences(project, |preferences| preferences.hidden = false)?;
        }
        if self.store.workflow(task.id)?.is_none() {
            self.prepare(task.id).with_context(|| {
                format!(
                    "Task {} was saved, but execution preparation failed",
                    task.id
                )
            })?;
        }
        self.open_task(task.id)?;
        // Sending a new request runs it. A failed start keeps the saved task;
        // reopening a task never runs it.
        let run_error = self.run_current(task.id).err().map(|e| format!("{e:#}"));
        Ok(
            json!({ "task_id": task.id, "view": self.current(task.id, None, None)?,
            "home": self.home(None)?, "run_error": run_error, "git_start": start }),
        )
    }

    pub(super) fn stop_creation(&mut self, id: &str) -> Result<Value> {
        let creation = self
            .creation
            .as_mut()
            .filter(|c| c.id == id)
            .context("Check the workspace creation request again")?;
        ensure!(
            creation.response.is_none(),
            "This creation request has already finished"
        );
        ensure!(!creation.cancelled, "A stop has already been requested");
        creation.cancelled = true;
        creation.control.cancel();
        self.poll_creation(id)
    }

    pub(super) fn poll_creation(&mut self, id: &str) -> Result<Value> {
        self.finish_creation(id, false)
    }

    pub(super) fn finish_creation(&mut self, id: &str, wait: bool) -> Result<Value> {
        let creation = self
            .creation
            .as_ref()
            .filter(|c| c.id == id)
            .context("Check the workspace creation request again")?;
        if let Some(response) = &creation.response {
            return Ok(response.clone());
        }
        if !wait && !creation.finished() {
            return Ok(
                json!({"operation_id": id, "state": if creation.cancelled { "stopping" } else { "creating" }, "progress": creation.control.snapshot()}),
            );
        }
        let mut creation = self
            .creation
            .take()
            .expect("The matching workspace creation was checked above");
        let outcome = creation.join();
        let snapshot = creation.control.snapshot();
        let retained_task_id = outcome
            .as_ref()
            .ok()
            .map(|(t, _)| t.id)
            .or(snapshot.task_id);
        let result = (|| -> Result<Value> {
            if creation.cancelled {
                if let Some(task_id) = retained_task_id.filter(|_| !creation.retains_task) {
                    self.store.trash_task(task_id)?;
                }
                Ok(
                    json!({"operation_id": id, "state": "cancelled", "retained_task_id": retained_task_id}),
                )
            } else {
                // A task kept after a failed checkout gets its attachments now:
                // Try Again knows only the task, and its first turn reads them.
                // The checkout's error, if any, is the one to report.
                let claimed = retained_task_id
                    .map(|task| {
                        self.store
                            .claim_initial_attachments(task, &creation.attachments)
                    })
                    .transpose();
                let (task, start) = outcome?;
                claimed?;
                Ok(
                    json!({"operation_id": id, "state": "ready", "result": self.activate_created(task, start, creation.project.as_deref())?}),
                )
            }
        })();
        let response = match result {
            Ok(value) => value,
            // The snapshot's stage is where creation stopped; a host failure
            // after the worker finished is in start_lead.
            Err(error) => json!({
                "operation_id": id, "state": "failed", "error": format!("{error:#}"),
                "git_error": app_core::GitCommandError::text(&error),
                "git_failure": app_core::GitCommandError::failure(&error),
                "retained_task_id": retained_task_id, "progress": snapshot,
            }),
        };
        creation.response = Some(response.clone());
        self.creation = Some(creation);
        Ok(response)
    }

    pub(super) fn ensure_creation_released(&self, task_id: i64) -> Result<()> {
        // Read after commit before inspecting the reservation that the worker
        // records before commit; an unpublished task cannot pass this check.
        self.store.task(task_id)?;
        ensure!(
            self.creation.as_ref().is_none_or(|creation| {
                let progress = creation.control.snapshot();
                progress.task_id != Some(task_id) || creation.response.is_some()
            }),
            "Check the workspace creation result first"
        );
        Ok(())
    }
}
