use super::*;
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
            | "pull_request_observed"
            | "limit_question"
            | "quota_stop"
            | "limit_answered"
            | "task_model_changed"
            | "prompt_input"
    ) {
        return Ok(());
    }
    let raw = serde_json::to_value(data)?;
    let mut e = match kind {
        "quota_stop" => entry(
            TimelineKind::Waiting,
            "Usage limit reached · awaiting response",
        ),
        "limit_question" => {
            let question: crate::LimitQuestion = serde_json::from_value(raw.clone())?;
            let mut e = entry(TimelineKind::Waiting, "Usage limit · response needed");
            e.detail = question.text();
            e
        }
        "limit_answered" => {
            let choice: crate::LimitChoice = serde_json::from_value(raw.clone())?;
            entry(
                TimelineKind::Task,
                match choice {
                    crate::LimitChoice::ContinueTo100 => {
                        "Authorized this task to continue to 100% of the current window"
                    }
                    crate::LimitChoice::Wait => "Selected waiting until the usage reset",
                    crate::LimitChoice::Switch { .. } => "Selected continuing with another model",
                    crate::LimitChoice::Stop => "Selected stopping at the usage limit",
                    crate::LimitChoice::Retry => "Checked the usage limit again",
                },
            )
        }
        "prompt_input" => {
            let input: PromptInput = serde_json::from_value(raw.clone())?;
            let mut e = entry(
                TimelineKind::Handoff,
                format!(
                    "Model input · {} bytes · {}",
                    input.total_bytes,
                    match input.shape {
                        PromptShape::Full => "full context",
                        PromptShape::Delta => "changes only",
                        PromptShape::Continuation => "continuation",
                        PromptShape::Conversation => "conversation",
                    }
                ),
            );
            let mut facts = vec![if input.lead { "Lead" } else { "worker" }];
            facts.push(match input.purpose {
                Some(Purpose::Work) => "work",
                Some(Purpose::Review) => "review",
                Some(Purpose::ReadOnly) => "read-only",
                Some(Purpose::FollowUp) => "follow-up",
                None => "prose",
            });
            facts.push(if input.resumed {
                "resumed conversation"
            } else {
                "new conversation"
            });
            if input.decision_repair {
                facts.push("decision repair");
            }
            let pieces: Vec<_> = input
                .pieces
                .iter()
                .map(|(name, bytes)| format!("{name} {bytes}"))
                .collect();
            e.detail = format!(
                "{} · turn {}\n{}",
                facts.join(" · "),
                input.turn,
                pieces.join(" · ")
            );
            if !input.omitted.is_empty() {
                e.detail.push_str(&format!(
                    "\nheld by the conversation: {}",
                    input.omitted.join(" · ")
                ));
            }
            e
        }
        "task_model_changed" => {
            let change: crate::TaskModelChange = serde_json::from_value(raw.clone())?;
            let mut e = entry(TimelineKind::Handoff, "Task model changed");
            e.payload = Some(TimelinePayload::TaskModelChanged);
            e.detail = format!(
                "{}: {} → {}. The starting configuration is preserved.",
                change.role, change.previous.model, change.model.model
            );
            e
        }
        "user_message" => {
            let mut e = entry(TimelineKind::Task, "User message");
            let id = raw["id"].as_i64().context("missing message ID")?;
            e.detail = db.query_row(
                "SELECT text FROM user_messages WHERE task_id=?1 AND id=?2",
                params![task_id, id],
                |r| r.get(0),
            )?;
            e.reference = Some(TimelineReference::Message(id));
            e
        }
        "user_messages_applied" => entry(TimelineKind::Task, "Follow-up messages applied"),
        "git_workspace_preparing" => {
            let mut e = entry(TimelineKind::Task, "Task request · preparing workspace");
            e.payload = Some(TimelinePayload::TaskRequested);
            e.detail = store::task(db, task_id)?.request;
            e
        }
        "git_workspace_ready" => entry(TimelineKind::Task, "Workspace ready"),
        "created" => {
            let mut e = entry(TimelineKind::Task, "Task request");
            e.payload = Some(TimelinePayload::TaskRequested);
            e.detail = raw
                .get("request")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .into();
            e
        }
        "admitted" => {
            let mut e = entry(TimelineKind::Assignment, "Agent assigned");
            if let Some(note) = attempt_id
                .map(|id| source(db, id))
                .transpose()?
                .and_then(|s| crate::providers::Provider::for_usage_provider(&s.provider))
                .and_then(|p| p.properties().admission_note)
            {
                e.detail = note.into();
            }
            e
        }
        "stop_requested" | "command_stop_requested" | "user_cancelled" => {
            entry(TimelineKind::Cleanup, "Stop request saved")
        }
        "user_resumed" => {
            let mut e = entry(TimelineKind::Task, "Task resumed");
            e.payload = Some(TimelinePayload::TaskResumed);
            e
        }
        "workspace_reconciled" => entry(TimelineKind::Task, "Current files checked"),
        "ended" => {
            let evidence: StopEvidence = serde_json::from_value(raw[1].clone())?;
            let mut e = entry(
                if evidence.confirmed() {
                    TimelineKind::Cleanup
                } else {
                    TimelineKind::Error
                },
                if evidence.confirmed() {
                    "Execution termination confirmed"
                } else {
                    "Write termination confirmation needed"
                },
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
            }
            e
        }
        "stop_reconciled" => {
            let evidence: StopEvidence = serde_json::from_value(raw.clone())?;
            entry(
                if evidence.confirmed() {
                    TimelineKind::Cleanup
                } else {
                    TimelineKind::Error
                },
                if evidence.confirmed() {
                    "Stop confirmed"
                } else {
                    "Termination confirmation needed"
                },
            )
        }
        "task_finished" => {
            let mut e = entry(TimelineKind::Result, "Task complete");
            e.payload = Some(TimelinePayload::Transition {
                end_reason: AttemptEndReason::Completed,
                instructions: None,
            });
            e
        }
        "completed" => {
            let mut e = entry(TimelineKind::Result, "Task complete");
            e.reference = Some(TimelineReference::Verification(
                raw.as_i64().context("missing verification identity")?,
            ));
            e
        }
        "command_process_transition" => {
            let process: ProcessRecord = serde_json::from_value(raw.clone())?;
            if process.phase != ProcessPhase::Running {
                return Ok(());
            }
            let ProcessOwner::Command { command_id } = process.owner else {
                anyhow::bail!("invalid command process identity")
            };
            let mut e = entry(TimelineKind::Check, "Check started");
            e.reference = Some(TimelineReference::Command(command_id));
            e
        }
        "command_admitted" | "command_ended" => {
            let run: CommandRun = serde_json::from_value(raw.clone())?;
            let mut e = entry(
                TimelineKind::Check,
                if kind == "command_admitted" {
                    "Preparing check"
                } else if run.outcome == Some(Outcome::Succeeded)
                    && run.stop.as_ref().is_some_and(StopEvidence::confirmed)
                {
                    "Check command completed"
                } else {
                    "Check failed or stopped"
                },
            );
            e.reference = Some(TimelineReference::Command(run.id));
            e.detail = run.request.program.to_string_lossy().into_owned();
            e
        }
        "pull_request_observed" => {
            let value: PullRequestObservation = serde_json::from_value(raw.clone())?;
            let mut e = entry(TimelineKind::Task, "PR status checked");
            e.detail = format!("{} · {}", value.pr.state, value.pr.url);
            e.reference = Some(TimelineReference::Tool(value.tool_id));
            e
        }
        "agent_tool" => {
            let run: AgentToolRun = serde_json::from_value(raw.clone())?;
            let label = match run.status {
                AgentToolStatus::Running => "Running",
                AgentToolStatus::Completed => "Complete",
                AgentToolStatus::Failed => "Failed",
                AgentToolStatus::Declined => "Denied",
            };
            let mut e = entry(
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
        e.source = Some(source(db, id)?);
    }
    if let Some(s) = &e.source {
        if kind == "admitted" {
            e.payload = Some(TimelinePayload::Assignment {
                instructions: presentation::assigned(db, task_id, &s.role)?,
            });
        } else if kind == "quota_stop" {
            e.payload = Some(TimelinePayload::Transition {
                end_reason: AttemptEndReason::AwaitingResponse,
                instructions: presentation::assigned(db, task_id, &s.role)?,
            });
        }
    }
    append(db, task_id, e)?;
    Ok(())
}
