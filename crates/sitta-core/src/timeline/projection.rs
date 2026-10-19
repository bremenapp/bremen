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
            | "user_cancelled"
            | "user_resumed"
            | "command_admitted"
            | "command_ended"
            | "command_process_transition"
            | "command_stop_requested"
            | "decision_accepted"
            | "conversation_response"
            | "decision_rejected"
            | "agent_tool"
            | "workspace_reconciled"
            | "publication"
            | "pull_request_observed"
            | "limit_question"
            | "quota_stop"
            | "limit_answered"
            | "task_model_changed"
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
            if attempt_id
                .map(|id| source(db, id))
                .transpose()?
                .is_some_and(|s| s.provider == "google")
            {
                e.detail = "Gemini thought summaries appear after each model response ends. File operation progress and final responses are also shown.".into();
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
                    "Recheck termination"
                } else {
                    "Termination confirmation needed"
                },
            )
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
            let run: CommandRun = store::decode(db.query_row(
                "SELECT data FROM commands WHERE id=?1",
                [command_id],
                |r| r.get(0),
            )?)?;
            let mut e = if run.publication.is_some() {
                entry(TimelineKind::Tool, "Publication command started")
            } else {
                entry(TimelineKind::Check, "Check started")
            };
            e.reference = Some(TimelineReference::Command(command_id));
            e
        }
        "command_admitted" | "command_ended" => {
            let run: CommandRun = serde_json::from_value(raw.clone())?;
            let mut e = entry(
                if run.publication.is_some() {
                    TimelineKind::Tool
                } else {
                    TimelineKind::Check
                },
                if run.publication.is_some() {
                    if kind == "command_admitted" {
                        "Preparing publication command"
                    } else if run.outcome == Some(Outcome::Succeeded)
                        && run.stop.as_ref().is_some_and(StopEvidence::confirmed)
                    {
                        "Publication command completed"
                    } else {
                        "Publication command failed or stopped"
                    }
                } else if kind == "command_admitted" {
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
        "publication" => {
            let value: GitPublication = serde_json::from_value(raw.clone())?;
            let mut e = if let Some(error) = &value.last_error {
                let mut e = entry(TimelineKind::Error, "Publication confirmation needed");
                e.detail = error.clone();
                e
            } else if value.cancelled {
                entry(TimelineKind::Waiting, "Publication cancelled")
            } else if let Some(pr) = &value.pull_request {
                let mut e = entry(
                    TimelineKind::Result,
                    match pr.state.as_str() {
                        "merged" => "PR merge confirmed",
                        "closed" => "Closed PR confirmed",
                        _ => "PR publication confirmed",
                    },
                );
                e.detail = pr.url.clone();
                e
            } else if let Some(commit) = &value.commit {
                let mut e = entry(TimelineKind::Tool, "Publication commit confirmed");
                e.detail = commit.clone();
                e
            } else {
                entry(TimelineKind::Tool, "Preparing publication")
            };
            e.reference = Some(TimelineReference::Publication(value.id));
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
        "decision_rejected" => {
            let mut e = entry(
                TimelineKind::Error,
                if raw["repeated"].as_bool() == Some(true) {
                    "Repeated response error · awaiting follow-up"
                } else {
                    "Response repair requested · same assigned model continues"
                },
            );
            e.detail = raw["reason"].as_str().unwrap_or_default().into();
            e
        }
        "conversation_response" => {
            let mut e = if let Some(question) = raw["question"].as_str() {
                entry(TimelineKind::Waiting, question)
            } else {
                entry(TimelineKind::Handoff, "Lead conversation written")
            };
            if let Some(failure) = raw["failure"].as_str() {
                e.detail = format!("Used the Lead's original response because the conversation call failed: {failure}");
            }
            e
        }
        "decision_accepted" => {
            let action = &raw["action"];
            match action["kind"].as_str() {
                Some("model") => {
                    let mut e = entry(
                        TimelineKind::Handoff,
                        if raw["continuing"].as_bool() == Some(true) {
                            "The same agent continues"
                        } else {
                            "Handoff to the next role"
                        },
                    );
                    e.detail = format!(
                        "{} · {}",
                        action["request"]["role"].as_str().unwrap_or_default(),
                        action["request"]["reason"].as_str().unwrap_or_default()
                    );
                    e
                }
                Some("ask") => entry(
                    TimelineKind::Waiting,
                    if raw["response_pending"] == true {
                        "Writing the user question"
                    } else {
                        action["question"]
                            .as_str()
                            .unwrap_or("Awaiting user response")
                    },
                ),
                Some("publish") => entry(
                    TimelineKind::Handoff,
                    "Accepted PR publication request for verified results",
                ),
                Some("reply") => entry(
                    TimelineKind::Handoff,
                    "Accepted response for completed results",
                ),
                Some("check") => entry(TimelineKind::Handoff, "Accepted check execution request"),
                Some("complete") => entry(
                    TimelineKind::Handoff,
                    "Accepted completion assessment · awaiting final state confirmation",
                ),
                _ => anyhow::bail!("unknown accepted timeline action"),
            }
        }
        _ => unreachable!(),
    };
    if let Some(id) = attempt_id {
        e.source = Some(source(db, id)?);
    }
    if let Some(s) = &e.source {
        if kind == "admitted" {
            e.payload = Some(TimelinePayload::Assignment {
                planned_work: presentation::assigned(db, task_id, &s.role)?,
            });
        } else if kind == "decision_accepted" {
            let action = &raw["action"];
            // Same-conversation continuation supersedes its contribution in
            // task_plan; presentation must not revive discarded evidence.
            let assessment = raw
                .get("contribution")
                .filter(|_| raw["continuing"] != true)
                .filter(|v| !v.is_null())
                .or_else(|| action.get("assessment"))
                .cloned()
                .map(serde_json::from_value)
                .transpose()?;
            let end_reason = if action["kind"] == "ask" {
                AttemptEndReason::AwaitingResponse
            } else if assessment.is_some() {
                AttemptEndReason::Completed
            } else {
                AttemptEndReason::Continuing
            };
            let handoff =
                (action["kind"] == "model" && raw["continuing"] != true).then(|| RoleHandoff {
                    note_refs: serde_json::from_value(action["request"]["note_refs"].clone())
                        .unwrap_or_default(),
                    from: s.role.clone(),
                    to: action["request"]["role"]
                        .as_str()
                        .unwrap_or_default()
                        .into(),
                    reason: action["request"]["reason"]
                        .as_str()
                        .unwrap_or_default()
                        .into(),
                });
            e.payload = Some(TimelinePayload::Transition {
                end_reason,
                assessment,
                handoff,
                planned_work: presentation::assigned(db, task_id, &s.role)?,
            });
        } else if kind == "quota_stop" {
            e.payload = Some(TimelinePayload::Transition {
                end_reason: AttemptEndReason::AwaitingResponse,
                assessment: None,
                handoff: None,
                planned_work: presentation::assigned(db, task_id, &s.role)?,
            });
        } else if kind == "decision_rejected" {
            e.payload = Some(TimelinePayload::Transition {
                end_reason: if raw["repeated"] == true {
                    AttemptEndReason::AwaitingResponse
                } else {
                    AttemptEndReason::Error
                },
                assessment: None,
                handoff: None,
                planned_work: presentation::assigned(db, task_id, &s.role)?,
            });
        }
    }
    let response_source = e.source.clone();
    append(db, task_id, e)?;
    if (kind == "decision_accepted" && raw["response_pending"] != true)
        || kind == "conversation_response"
    {
        let legacy_answer = if raw["action"]["kind"] == "complete"
            && raw.get("response").is_none_or(Value::is_null)
        {
            let assessment: Assessment =
                serde_json::from_value(raw["action"]["assessment"].clone())?;
            Some(format!(
                "{}\n\n{}{}",
                assessment.summary,
                assessment.evidence,
                if assessment.limitations.is_empty() {
                    String::new()
                } else {
                    format!(
                        "\n\nUnverified scope: {}",
                        assessment.limitations.join("; ")
                    )
                }
            ))
        } else {
            None
        };
        if let Some(response) = raw
            .get("response")
            .and_then(Value::as_str)
            .or(legacy_answer.as_deref())
            .filter(|s| !s.trim().is_empty())
        {
            // Split the response without clipping it. The common block identity
            // lets readers reconstruct a long answer as one display item.
            let seq: i64 = db.query_row(
                "SELECT seq FROM timeline_heads WHERE task_id=?1",
                [task_id],
                |r| r.get(0),
            )?;
            let mut remaining = response;
            let mut operation = crate::content::ContentOperation::Replace;
            loop {
                let (part, more) = clip(remaining, TEXT_LIMIT);
                remaining = &remaining[part.len()..];
                let mut answer = entry(TimelineKind::Answer, part);
                answer.source = response_source.clone();
                answer.stream = Some(TimelineStream {
                    started_ms: None,
                    ended_ms: None,
                    turn_id: format!("decision-{seq}"),
                    item_id: "response".into(),
                    part: 0,
                    operation,
                    status: if more {
                        crate::content::ContentStatus::Streaming
                    } else {
                        crate::content::ContentStatus::Complete
                    },
                });
                append(db, task_id, answer)?;
                if !more {
                    break;
                }
                operation = crate::content::ContentOperation::Append;
            }
        }
    }
    Ok(())
}
