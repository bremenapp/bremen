use super::{
    params, presentation, store, AgentTool, AgentToolRun, AgentToolStatus, AttemptEndReason,
    CommandRun, Connection, Context, Outcome, ProblemCause, ProcessOwner, ProcessPhase,
    ProcessRecord, PullRequestObservation, Result, StopEvidence, TimelineKind, TimelinePayload,
    TimelineReference, ToolActivity, ToolMetadata,
};
use serde::Serialize;
use serde_json::Value;

pub(crate) fn audit(
    db: &Connection,
    task_id: i64,
    attempt_id: Option<i64>,
    kind: &str,
    data: &impl Serialize,
) -> Result<()> {
    // Keep existing audit/tool/check records as the authority. The journal holds
    // small presentation records and references, never another full raw log.
    if !matches!(
        kind,
        "created"
            | "user_message"
            | "user_messages_applied"
            | "git_workspace_preparing"
            | "git_workspace_ready"
            | "admitted"
            | "ended"
            | "stop_requested"
            | "stop_reconciled"
            | "completed"
            | "task_finished"
            | "user_cancelled"
            | "user_resumed"
            | "command_admitted"
            | "command_ended"
            | "command_process_transition"
            | "command_stop_requested"
            | "agent_tool"
            | "workspace_reconciled"
            | "restart_stopped"
            | "pull_request_observed"
            | "limit_question"
            | "quota_stop"
            | "quota_authorization_failed"
            | "limit_answered"
            | "task_model_changed"
    ) {
        return Ok(());
    }
    let raw = serde_json::to_value(data)?;
    let mut e = match kind {
        "quota_authorization_failed" => {
            let mut e = super::entry(TimelineKind::Error, "Quota authorization failed".into());
            e.payload = Some(TimelinePayload::Problem {
                cause: ProblemCause::QuotaAuthorization,
            });
            e.detail = serde_json::from_value(raw)?;
            e
        }
        "quota_stop" => super::entry(
            TimelineKind::Waiting,
            "Usage limit reached · awaiting response".into(),
        ),
        "limit_question" => {
            let question: crate::LimitQuestion = serde_json::from_value(raw)?;
            let mut e = super::entry(
                TimelineKind::Waiting,
                "Usage limit · response needed".into(),
            );
            e.detail = question.text();
            e
        }
        "limit_answered" => {
            let choice: crate::LimitChoice = serde_json::from_value(raw)?;
            super::entry(
                TimelineKind::Task,
                (match choice {
                    crate::LimitChoice::ContinueTo100 => {
                        "Authorized this task to continue to 100% of the current window"
                    }
                    crate::LimitChoice::Wait => "Selected waiting until the usage reset",
                    crate::LimitChoice::Switch { .. } => "Selected continuing with another model",
                    crate::LimitChoice::Stop => "Selected stopping at the usage limit",
                    crate::LimitChoice::Retry => "Checked the usage limit again",
                })
                .into(),
            )
        }
        "task_model_changed" => {
            let change: crate::TaskModelChange = serde_json::from_value(raw)?;
            let mut e = super::entry(TimelineKind::Handoff, "Task model changed".into());
            e.payload = Some(TimelinePayload::TaskModelChanged);
            e.detail = format!(
                "{}: {} → {}. The starting configuration is preserved.",
                change.role, change.previous.model, change.model.model
            );
            e
        }
        "user_message" => {
            let mut e = super::entry(TimelineKind::Task, "User message".into());
            let id = raw["id"].as_i64().context("missing message ID")?;
            e.detail = db.query_row(
                "SELECT text FROM user_messages WHERE task_id=?1 AND id=?2",
                params![task_id, id],
                |r| r.get(0),
            )?;
            e.reference = Some(TimelineReference::Message(id));
            e
        }
        "user_messages_applied" => {
            super::entry(TimelineKind::Task, "Follow-up messages applied".into())
        }
        "git_workspace_preparing" => {
            let mut e = super::entry(
                TimelineKind::Task,
                "Task request · preparing workspace".into(),
            );
            e.payload = Some(TimelinePayload::TaskRequested);
            e.detail = store::task(db, task_id)?.request;
            e
        }
        "git_workspace_ready" => super::entry(TimelineKind::Task, "Workspace ready".into()),
        "created" => {
            let mut e = super::entry(TimelineKind::Task, "Task request".into());
            e.payload = Some(TimelinePayload::TaskRequested);
            e.detail = raw
                .get("request")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .into();
            e
        }
        "admitted" => super::entry(TimelineKind::Assignment, "Agent assigned".into()),
        "stop_requested" | "command_stop_requested" | "user_cancelled" => {
            super::entry(TimelineKind::Cleanup, "Stop request saved".into())
        }
        "user_resumed" => {
            let mut e = super::entry(TimelineKind::Task, "Task resumed".into());
            e.payload = Some(TimelinePayload::TaskResumed);
            e
        }
        "workspace_reconciled" => super::entry(TimelineKind::Task, "Current files checked".into()),
        "restart_stopped" => {
            let mut e = super::entry(
                TimelineKind::Error,
                "Interrupted because the app restarted".into(),
            );
            e.payload = Some(TimelinePayload::Problem {
                cause: ProblemCause::Restarted,
            });
            // This note stands for the stop; the thread hides the stop's own rows.
            e.detail = if raw["released"].as_bool() == Some(true) {
                "The app closed while this run was working. Bremen stopped any CLI processes \
                 the run left running and found nothing else using the workspace."
            } else {
                "The app closed while this run was working. Bremen stopped any CLI processes \
                 the run left running. Confirm that file writes stopped before you continue."
            }
            .into();
            e
        }
        "ended" => {
            let evidence: StopEvidence = serde_json::from_value(raw[1].clone())?;
            let mut e = super::entry(
                if evidence.confirmed() {
                    TimelineKind::Cleanup
                } else {
                    TimelineKind::Error
                },
                (if evidence.confirmed() {
                    "Execution termination confirmed"
                } else {
                    "Write termination confirmation needed"
                })
                .into(),
            );
            let outcome: Outcome = serde_json::from_value(raw[0].clone())?;
            e.detail = match outcome {
                Outcome::Succeeded => "The agent execution completed successfully.",
                Outcome::Failed => "The agent execution failed.",
                Outcome::Fallback => {
                    "The current execution ended to continue with the next execution."
                }
                Outcome::Cancelled => "Execution cancelled.",
            }
            .into();
            if !evidence.confirmed() {
                e.detail.push_str(
                    " The next execution cannot start until all file writes are confirmed stopped.",
                );
                e.payload = Some(TimelinePayload::Problem {
                    cause: ProblemCause::StopUnconfirmed,
                });
            }
            e
        }
        "stop_reconciled" => {
            let evidence: StopEvidence = serde_json::from_value(raw)?;
            let mut e = super::entry(
                if evidence.confirmed() {
                    TimelineKind::Cleanup
                } else {
                    TimelineKind::Error
                },
                (if !evidence.confirmed() {
                    "Termination confirmation needed"
                } else if evidence.confirmed_by == Some(crate::StopConfirmer::Scan) {
                    "Stop confirmed by scan"
                } else {
                    "Stop confirmed"
                })
                .into(),
            );
            if !evidence.confirmed() {
                e.payload = Some(TimelinePayload::Problem {
                    cause: ProblemCause::StopUnconfirmed,
                });
            }
            e
        }
        "task_finished" => {
            if crate::task_plan::is_chat(db, task_id)? {
                return Ok(());
            }
            let mut e = super::entry(TimelineKind::Result, "Task complete".into());
            e.payload = Some(TimelinePayload::Transition {
                end_reason: AttemptEndReason::Completed,
                instructions: None,
            });
            e
        }
        "completed" => {
            let mut e = super::entry(TimelineKind::Result, "Task complete".into());
            e.reference = Some(TimelineReference::Verification(
                raw.as_i64().context("missing verification identity")?,
            ));
            e
        }
        "command_process_transition" => {
            let process: ProcessRecord = serde_json::from_value(raw)?;
            if process.phase != ProcessPhase::Running {
                return Ok(());
            }
            let ProcessOwner::Command { command_id } = process.owner else {
                anyhow::bail!("invalid command process identity")
            };
            let mut e = super::entry(TimelineKind::Check, "Check started".into());
            e.reference = Some(TimelineReference::Command(command_id));
            e
        }
        "command_admitted" | "command_ended" => {
            let run: CommandRun = serde_json::from_value(raw)?;
            let mut e = super::entry(
                TimelineKind::Check,
                (if kind == "command_admitted" {
                    "Preparing check"
                } else if run.outcome == Some(Outcome::Succeeded)
                    && run.stop.as_ref().is_some_and(StopEvidence::confirmed)
                {
                    "Check command completed"
                } else {
                    "Check failed or stopped"
                })
                .into(),
            );
            e.reference = Some(TimelineReference::Command(run.id));
            e.detail = run.request.program.to_string_lossy().into_owned();
            e
        }
        "pull_request_observed" => {
            let value: PullRequestObservation = serde_json::from_value(raw)?;
            let mut e = super::entry(TimelineKind::Task, "PR status checked".into());
            e.detail = format!("{} · {}", value.pr.state, value.pr.url);
            e.reference = Some(TimelineReference::Tool(value.tool_id));
            e
        }
        "agent_tool" => {
            let run: AgentToolRun = serde_json::from_value(raw)?;
            let label = match run.status {
                AgentToolStatus::Running => "Running",
                AgentToolStatus::Completed => "Complete",
                AgentToolStatus::Interrupted => "Result unobserved",
                AgentToolStatus::Failed => "Failed",
                AgentToolStatus::Declined => "Denied",
            };
            let mut e = super::entry(
                TimelineKind::Tool,
                format!(
                    "{} · {label}",
                    match run.tool {
                        AgentTool::Command { .. } => "Command",
                        AgentTool::FileChange { .. } => "File changes",
                        AgentTool::Subagent { .. } => "Read-only subagent",
                    }
                ),
            );
            e.payload = Some(TimelinePayload::Tool {
                activity: ToolActivity {
                    started_ms: run.started_ms,
                    turn_id: run.turn_id.clone(),
                    item_id: run.item_id.clone(),
                    status: run.status.clone(),
                    metadata: run
                        .display
                        .clone()
                        .unwrap_or_else(|| ToolMetadata::from_tool(&run.tool)),
                },
            });
            e.reference = Some(TimelineReference::Tool(run.id));
            e
        }
        _ => unreachable!(),
    };
    if let Some(id) = attempt_id {
        e.source = Some(super::source(db, id)?);
    }
    if let Some(s) = &e.source {
        if kind == "admitted" {
            // The role call is saved after its attempt is admitted, so its
            // instructions arrive with "Role session started".
            e.payload = Some(TimelinePayload::Assignment { instructions: None });
        } else if kind == "quota_stop" {
            e.payload = Some(TimelinePayload::Transition {
                end_reason: AttemptEndReason::AwaitingResponse,
                instructions: presentation::assigned(db, task_id, s.attempt_id)?,
            });
        }
    }
    super::append(db, task_id, e)?;
    Ok(())
}
