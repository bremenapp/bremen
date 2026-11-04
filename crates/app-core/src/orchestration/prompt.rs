//! Plain task instructions. The session retains earlier tool calls and reports.
use super::{
    Assignment, CrewConfig, ModelRequest, Prompt, PromptInput, PromptShape, Result, Store, Workflow,
};

pub(super) fn session_rules(assignment: &Assignment, crew: &CrewConfig) -> Result<String> {
    let role = crew.role(&assignment.role)?;
    let mut parts = vec![crew.instructions.clone(), role.instructions.clone()];
    if let Some(function) = assignment.crew.as_ref().and_then(|c| c.function.as_deref()) {
        if let Some(function) = crew.functions.iter().find(|f| f.id == function) {
            parts.push(function.instructions.clone());
        }
    }
    if crew.orchestrator.as_deref() == Some(assignment.role.as_str()) {
        parts.push("Task completion protocol: when the requested work is complete and the evidence is checked, call team_finish before your final report. A prose report alone does not complete the task; it leaves the task waiting for the user. Do not ask for another user turn just to close completed work. Use team_ask only for a decision that blocks further work. After team_finish succeeds, give the final report without starting more work.".into());
    }
    Ok(parts
        .into_iter()
        .filter(|s| !s.trim().is_empty())
        .collect::<Vec<_>>()
        .join("\n\n"))
}

pub(super) fn build(
    store: &Store,
    flow: &Workflow,
    request: &ModelRequest,
    lead: bool,
    resumed: bool,
) -> Result<(Prompt, Vec<i64>)> {
    let mut parts = Vec::new();
    let mut pieces = std::collections::BTreeMap::new();
    let mut push = |key: &str, text: String| {
        if !text.trim().is_empty() {
            pieces.insert(key.to_owned(), text.len() as u64);
            parts.push(text);
        }
    };
    if lead && !resumed {
        push(
            "task",
            format!("Task:\n{}", store.task(flow.task_id)?.request),
        );
        push("attachments", store.initial_attachment_input(flow.task_id)?);
        if let Some(error) = store
            .git_workspace(flow.task_id)?
            .and_then(|git| git.fetch_error)
        {
            push("starting_commit", format!(
                "Starting commit:\nRefreshing the starting branch from its remote failed, so the worktree starts from the local commit; the remote may have newer commits.\nReason: {}",
                error.chars().take(500).collect::<String>(),
            ));
        }
    }
    if !lead && !resumed {
        if let Some(question) = &flow.role_question {
            push(
                "role_history",
                crate::role_tools::History {
                    attempt_id: Some(question.call),
                    ..Default::default()
                }
                .read(store, flow.task_id)?,
            );
            if let Some(id) = flow.checkpoint {
                let notes = serde_json::to_string(&store.checkpoint(id)?.progress)?;
                push("notes", crate::timeline::clip(&notes, 8192).0);
            }
        }
    }
    if !request.instructions.trim().is_empty() {
        push(
            "instructions",
            format!("Instructions:\n{}", request.instructions),
        );
    }
    let mut message_ids = Vec::new();
    if lead {
        if !resumed {
            let reports = flow.calls.iter().filter(|call| call.question_for.is_none()).map(|c| format!("{} ({:?}):\n{}\nReport:\n{}", c.role, c.purpose, c.instructions,
                c.report.as_deref().unwrap_or("Interrupted; no completed report. Inspect actual work before continuing."))).collect::<Vec<_>>().join("\n\n");
            push("reports", reports);
            if let Some(response) = flow.last_response.as_ref().filter(|response| {
                *response != &flow.feedback && *response != &request.instructions
            }) {
                push(
                    "lead_response",
                    format!("Previous lead response:\n{response}"),
                );
            }
        }
        if flow.feedback != request.instructions {
            push("feedback", flow.feedback.clone());
        }
        let context = store.message_context(flow.task_id, flow.user_message)?;
        if let Some(messages) = context["messages"].as_array() {
            let messages: Vec<_> = messages
                .iter()
                .filter(|m| {
                    !resumed
                        || m["id"]
                            .as_i64()
                            .is_some_and(|id| id > flow.consumed_user_message.unwrap_or(0))
                })
                .collect();
            for message in &messages {
                if let Some(id) = message["id"].as_i64() {
                    message_ids.push(id);
                }
            }
            // Message records preserve order and delivery identity; their text
            // is user input, never a decision envelope.
            push(
                "messages",
                messages
                    .iter()
                    .filter_map(|m| m["text"].as_str())
                    .collect::<Vec<_>>()
                    .join("\n\n"),
            );
        }
        // Resumed CLIs retain the original system prompt. Put the completion
        // boundary in every Lead input as well, including a follow-up answer.
        if !store.is_standalone_chat(flow.task_id)? {
            push("completion", "Complete this turn's requested work, then call team_finish before the final report. Use team_ask only if a user decision blocks the work.".into());
        }
    }
    if parts.is_empty() {
        parts.push("Continue from the saved conversation and current task.".into());
    }
    let text = parts.join("\n\n");
    let input = PromptInput {
        turn: 0,
        shape: if resumed {
            PromptShape::Delta
        } else {
            PromptShape::Full
        },
        total_bytes: text.len() as u64,
        session_bytes: 0,
        pieces,
        omitted: vec![],
        held: Default::default(),
        resumed,
        lead,
        purpose: Some(request.purpose),
        decision_repair: false,
    };
    Ok((Prompt { text, input }, message_ids))
}
