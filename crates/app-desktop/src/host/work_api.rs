//! Work records and explicit job control over the C bridge: `{"op":"work","request":{"action":"list_tasks",...}}`.
//! The local user is the author; this is not a model-authenticated MCP surface.
//! Questions and reports are separate records. Only native work tools create
//! model-authored records; user answers create decisions here.
use super::app_host::AppHost;
use anyhow::Result;
use app_core::work::{
    DecisionChange, Job, SourceInput, SourceVersion, TaskDetails, TaskListItem, TeamDefinition,
    TeamVersion, WorkTask,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::PathBuf;

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum WorkRequest {
    CreateTeam {
        definition: TeamDefinition,
    },
    ListTeams {},
    ReadTeam {
        team_id: i64,
    },
    UpdateTeam {
        team_id: i64,
        revision: i64,
        definition: TeamDefinition,
    },
    CreateTask {
        details: TaskDetails,
        workspace: PathBuf,
        team: TeamVersion,
    },
    ListTasks {
        before: Option<i64>,
        limit: usize,
    },
    ReadTask {
        task_id: i64,
    },
    UpdateTask {
        task_id: i64,
        revision: i64,
        details: TaskDetails,
    },
    UpdateTaskTeam {
        task_id: i64,
        revision: i64,
        team: TeamVersion,
    },
    ReadTaskTeam {
        task_id: i64,
        revision: Option<i64>,
    },
    PromoteConversation {
        conversation_id: i64,
        details: TaskDetails,
        team: TeamVersion,
        role_id: String,
        purpose: String,
    },
    ConversationJob {
        conversation_id: i64,
    },
    CreateJob {
        task_id: i64,
        role_id: String,
        purpose: String,
    },
    StartJob {
        task_id: i64,
        request_id: String,
        role_id: String,
        purpose: String,
    },
    ResumeJob {
        job_id: i64,
    },
    InterruptJob {
        job_id: i64,
    },
    ReadJob {
        job_id: i64,
    },
    UpdateJob {
        job_id: i64,
        revision: i64,
        purpose: String,
    },
    ReadQuestion {
        question_id: i64,
    },
    AnswerQuestion {
        question_id: i64,
        text: String,
    },
    ListWaiting {},
    ListDecisions {
        task_id: i64,
        #[serde(default)]
        include_inactive: bool,
    },
    ReadDecisionHistory {
        decision_id: i64,
    },
    ReadReport {
        report_id: i64,
    },
    AppendDecision {
        task_id: i64,
        change: DecisionChange,
        source: Option<SourceVersion>,
    },
    ReadDecision {
        decision_id: i64,
    },
    ReadTaskList {
        task_id: i64,
        revision: Option<i64>,
    },
    UpdateTaskList {
        task_id: i64,
        revision: i64,
        items: Vec<TaskListItem>,
    },
    CreateSource {
        task_id: i64,
        title: String,
        origin: SourceInput,
    },
    ReadSource {
        source_id: i64,
        revision: Option<i64>,
    },
    UpdateSource {
        source_id: i64,
        revision: i64,
        title: String,
        origin: SourceInput,
    },
    CreateArtifact {
        task_id: i64,
        job_id: Option<i64>,
        title: String,
        media_type: String,
        content: String,
    },
    ReadArtifact {
        artifact_id: i64,
        version: Option<i64>,
    },
    UpdateArtifact {
        artifact_id: i64,
        version: i64,
        media_type: String,
        content: String,
    },
}

impl WorkRequest {
    pub(super) fn read_only(&self) -> bool {
        matches!(
            self,
            Self::ListTeams {}
                | Self::ReadTeam { .. }
                | Self::ListTasks { .. }
                | Self::ReadTask { .. }
                | Self::ReadTaskTeam { .. }
                | Self::ConversationJob { .. }
                | Self::ReadJob { .. }
                | Self::ReadDecision { .. }
                | Self::ReadQuestion { .. }
                | Self::ReadReport { .. }
                | Self::ListWaiting {}
                | Self::ListDecisions { .. }
                | Self::ReadDecisionHistory { .. }
                | Self::ReadTaskList { .. }
                | Self::ReadSource { .. }
                | Self::ReadArtifact { .. }
        )
    }
}

impl AppHost {
    fn work_task_snapshot(&mut self, task: WorkTask) -> Result<Value> {
        let id = task.id;
        let mut jobs = Vec::new();
        for job in self.store.work_jobs(id)? {
            let mut row = serde_json::to_value(&job)?;
            row["execution"] = serde_json::to_value(
                self.conversations
                    .execution(&self.store, job.conversation_id)?,
            )?;
            jobs.push(row);
        }
        Ok(json!({
            "task": task,
            "task_list": self.store.work_task_list(id, None)?,
            "jobs": jobs,
            "questions": self.store.work_questions(id)?,
            "reports": self.store.work_reports(id)?,
            "decisions": self.store.work_decision_histories(id, false)?,
            "sources": self.store.work_sources(id)?,
            "artifacts": self.store.work_artifacts(id)?,
        }))
    }

    fn work_job_snapshot(&mut self, job: Job) -> Result<Value> {
        Ok(json!({
            "starts": self.store.work_job_starts(job.id)?,
            "questions": self.store.work_job_questions(&job)?,
            "reports": self.store.work_job_reports(&job)?,
            "conversation": self.store.conversation(job.conversation_id)?,
            "conversation_address": format!("bremen://conversations/{}", job.conversation_id),
            "execution": self.conversations.execution(&self.store, job.conversation_id)?,
            "job": job,
        }))
    }

    pub(super) fn work_request(&mut self, request: WorkRequest) -> Result<Value> {
        let notify = !request.read_only();
        let value = match request {
            WorkRequest::CreateTeam { definition } => {
                json!({"team": self.store.create_work_team(definition)?})
            }
            WorkRequest::ListTeams {} => json!({"teams": self.store.work_teams()?}),
            WorkRequest::ReadTeam { team_id } => json!({"team": self.store.work_team(team_id)?}),
            WorkRequest::UpdateTeam {
                team_id,
                revision,
                definition,
            } => json!({"team": self.store.update_work_team(team_id, revision, definition)?}),
            WorkRequest::CreateTask {
                details,
                workspace,
                team,
            } => {
                let task = self.store.create_work_task(details, &workspace, team)?;
                self.work_task_snapshot(task)?
            }
            WorkRequest::ListTasks { before, limit } => {
                json!({"tasks": self.store.work_tasks(before, limit)?})
            }
            WorkRequest::ReadTask { task_id } => {
                self.work_task_snapshot(self.store.work_task(task_id)?)?
            }
            WorkRequest::UpdateTask {
                task_id,
                revision,
                details,
            } => {
                let task = self.store.update_work_task(task_id, revision, details)?;
                self.work_task_snapshot(task)?
            }
            WorkRequest::UpdateTaskTeam {
                task_id,
                revision,
                team,
            } => {
                let task = self.store.update_work_task_team(task_id, revision, team)?;
                self.work_task_snapshot(task)?
            }
            WorkRequest::ReadTaskTeam { task_id, revision } => {
                json!({"task_team": self.store.work_task_team(task_id, revision)?})
            }
            WorkRequest::PromoteConversation {
                conversation_id,
                details,
                team,
                role_id,
                purpose,
            } => {
                let (task, job) = self.store.promote_conversation(
                    conversation_id,
                    details,
                    team,
                    &role_id,
                    &purpose,
                )?;
                json!({"task": self.work_task_snapshot(task)?, "job": self.work_job_snapshot(job)?})
            }
            WorkRequest::ConversationJob { conversation_id } => json!({
                "conversation_address": format!("bremen://conversations/{conversation_id}"),
                "job": self.store.conversation_work_job(conversation_id)?,
            }),
            WorkRequest::CreateJob {
                task_id,
                role_id,
                purpose,
            } => {
                let job = self.store.create_work_job(task_id, &role_id, &purpose)?;
                self.work_job_snapshot(job)?
            }
            WorkRequest::StartJob {
                task_id,
                request_id,
                role_id,
                purpose,
            } => {
                let (mut start, created) =
                    self.store
                        .prepare_work_job_start(task_id, &request_id, &role_id, &purpose)?;
                if created {
                    if let Err(error) = self.start_conversation(start.conversation_id, Some(&start))
                    {
                        self.store
                            .fail_work_job_dispatch(&mut start, format!("{error:#}"))?;
                    }
                }
                let mut value = self.work_job_snapshot(self.store.work_job(start.job_id)?)?;
                value["start"] = serde_json::to_value(start)?;
                value
            }
            WorkRequest::ResumeJob { job_id } => {
                let job = self.store.work_job(job_id)?;
                self.start_conversation(job.conversation_id, None)?;
                self.work_job_snapshot(job)?
            }
            WorkRequest::InterruptJob { job_id } => {
                let job = self.store.work_job(job_id)?;
                self.conversations.interrupt(job.conversation_id)?;
                self.work_job_snapshot(job)?
            }
            WorkRequest::ReadJob { job_id } => {
                self.work_job_snapshot(self.store.work_job(job_id)?)?
            }
            WorkRequest::UpdateJob {
                job_id,
                revision,
                purpose,
            } => {
                let job = self.store.update_work_job(job_id, revision, &purpose)?;
                self.work_job_snapshot(job)?
            }
            WorkRequest::ReadQuestion { question_id } => {
                json!({"question":self.store.work_question(question_id)?})
            }
            WorkRequest::AnswerQuestion { question_id, text } => {
                json!({"question":self.store.answer_work_question(question_id,&text)?})
            }
            WorkRequest::ListWaiting {} => {
                json!({"waiting":super::waiting_item::collect(&self.store, self.conversations.pending_approvals()?)?})
            }
            WorkRequest::ListDecisions {
                task_id,
                include_inactive,
            } => json!({"decisions":self.store.work_decision_histories(task_id,include_inactive)?}),
            WorkRequest::ReadDecisionHistory { decision_id } => {
                json!({"decision_history":self.store.work_decision_history(decision_id)?})
            }
            WorkRequest::ReadReport { report_id } => {
                json!({"report":self.store.work_report(report_id)?})
            }
            WorkRequest::AppendDecision {
                task_id,
                change,
                source,
            } => json!({"decision": self.store.append_work_decision(task_id, change, source)?}),
            WorkRequest::ReadDecision { decision_id } => {
                json!({"decision": self.store.work_decision(decision_id)?})
            }
            WorkRequest::ReadTaskList { task_id, revision } => {
                json!({"task_list": self.store.work_task_list(task_id, revision)?})
            }
            WorkRequest::UpdateTaskList {
                task_id,
                revision,
                items,
            } => json!({"task_list": self.store.update_work_task_list(task_id, revision, items)?}),
            WorkRequest::CreateSource {
                task_id,
                title,
                origin,
            } => json!({"source": self.store.create_work_source(task_id, title, origin)?}),
            WorkRequest::ReadSource {
                source_id,
                revision,
            } => {
                json!({"source": self.store.work_source(source_id, revision)?})
            }
            WorkRequest::UpdateSource {
                source_id,
                revision,
                title,
                origin,
            } => {
                json!({"source": self.store.update_work_source(source_id, revision, title, origin)?})
            }
            WorkRequest::CreateArtifact {
                task_id,
                job_id,
                title,
                media_type,
                content,
            } => {
                let (artifact, version) = self
                    .store
                    .create_work_artifact(task_id, job_id, title, media_type, content)?;
                json!({"artifact": artifact, "version": version})
            }
            WorkRequest::ReadArtifact {
                artifact_id,
                version,
            } => {
                json!({"artifact": self.store.work_artifact(artifact_id)?, "version": self.store.work_artifact_version(artifact_id, version)?})
            }
            WorkRequest::UpdateArtifact {
                artifact_id,
                version,
                media_type,
                content,
            } => {
                let version =
                    self.store
                        .update_work_artifact(artifact_id, version, media_type, content)?;
                json!({"artifact": self.store.work_artifact(artifact_id)?, "version": version})
            }
        };
        if notify {
            crate::bridge::changed();
        }
        Ok(value)
    }
}

#[cfg(test)]
mod tests;
