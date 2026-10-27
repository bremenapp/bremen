//! What timeline capture needs from one provider event, without its adapter
//! type: each adapter's event shapes are read here and nowhere else.
use super::{ApprovalDecision, Provider, ProviderEvent};
use crate::antigravity::{self, AntigravityEvent};
use crate::claude::{self, ClaudeEvent};
use crate::codex::{self, CodexEvent};
use crate::content::ContentEvent;
use serde_json::Value;

pub(crate) enum EventView<'a> {
    /// Streamed or replaced text, thinking or command output.
    Content(&'a ContentEvent),
    /// Codex's own work plan: each step and its status.
    Plan(&'a [(String, String)]),
    /// A native request now waits for the user; `detail` says what it asks.
    ApprovalRequested {
        provider: Provider,
        detail: String,
    },
    /// The provider settled a request elsewhere without reporting a decision.
    ApprovalRevoked,
    /// Bremen answered a request; None means it was withdrawn.
    ApprovalResolved {
        provider: Provider,
        decision: Option<ApprovalDecision>,
    },
    SubagentProgress {
        run_id: i64,
        text: &'a str,
    },
    /// The turn ended; its open streams end with it.
    TurnEnded {
        completed: bool,
    },
    /// The complete answer that replaces anything streamed for the same item.
    FinalAnswer {
        turn_id: String,
        item_id: &'a str,
        text: &'a str,
    },
    /// Nothing to record yet: partial text whose complete form comes in another
    /// event, or a turn that is still running.
    Pending,
    /// Anything else, such as usage, quota, tools or denied requests.
    Other,
}

impl<'a> ProviderEvent<'a> {
    pub(crate) fn view(&self) -> EventView<'a> {
        match *self {
            ProviderEvent::Codex(event) => codex_view(event),
            ProviderEvent::Claude(event) => claude_view(event),
            ProviderEvent::Antigravity(event) => antigravity_view(event),
        }
    }
}

fn codex_view(event: &CodexEvent) -> EventView<'_> {
    match event {
        CodexEvent::Content(content) => EventView::Content(content),
        CodexEvent::Plan(plan) => EventView::Plan(plan),
        CodexEvent::Approval(request) => {
            let asked = request
                .params
                .get("command")
                .or_else(|| request.params.get("reason"));
            EventView::ApprovalRequested {
                provider: Provider::Codex,
                detail: asked
                    .and_then(Value::as_str)
                    .unwrap_or(&request.method)
                    .into(),
            }
        }
        CodexEvent::ApprovalRevoked(_) => EventView::ApprovalRevoked,
        CodexEvent::ApprovalResolved { decision, .. } => EventView::ApprovalResolved {
            provider: Provider::Codex,
            decision: Some(*decision),
        },
        CodexEvent::Turn { status, .. } => match status {
            codex::TurnStatus::Running => EventView::Pending,
            status => EventView::TurnEnded {
                completed: *status == codex::TurnStatus::Completed,
            },
        },
        CodexEvent::Message {
            item_id,
            text,
            complete: true,
            final_answer: true,
        } => EventView::FinalAnswer {
            turn_id: "response".into(),
            item_id,
            text,
        },
        // Commentary and command output already arrive as Content events.
        CodexEvent::Message { .. }
        | CodexEvent::ReasoningSummaryDelta { .. }
        | CodexEvent::CommandOutputDelta { .. } => EventView::Pending,
        CodexEvent::Tool(_)
        | CodexEvent::Usage(_)
        | CodexEvent::Quota(_)
        | CodexEvent::RequestDenied { .. } => EventView::Other,
    }
}

fn claude_view(event: &ClaudeEvent) -> EventView<'_> {
    match event {
        ClaudeEvent::Content(content) => EventView::Content(content),
        ClaudeEvent::Approval(request) => EventView::ApprovalRequested {
            provider: Provider::Claude,
            detail: request.params.to_string(),
        },
        ClaudeEvent::ApprovalResolved { decision, .. } => EventView::ApprovalResolved {
            provider: Provider::Claude,
            decision: *decision,
        },
        ClaudeEvent::SubagentProgress { run_id, text } => EventView::SubagentProgress {
            run_id: *run_id,
            text,
        },
        ClaudeEvent::Turn { status, .. } => match status {
            claude::TurnStatus::Running => EventView::Pending,
            status => EventView::TurnEnded {
                completed: *status == claude::TurnStatus::Completed,
            },
        },
        ClaudeEvent::FinalAnswer { text } => EventView::FinalAnswer {
            turn_id: "response".into(),
            item_id: "final",
            text,
        },
        // Partial text without an item identity cannot replace the final answer.
        ClaudeEvent::Message { .. } => EventView::Pending,
        ClaudeEvent::Tool(_)
        | ClaudeEvent::Quota(_)
        | ClaudeEvent::Usage(_)
        | ClaudeEvent::RequestDenied { .. } => EventView::Other,
    }
}

fn antigravity_view(event: &AntigravityEvent) -> EventView<'_> {
    match event {
        AntigravityEvent::Content(content) => EventView::Content(content),
        AntigravityEvent::Approval(request) => EventView::ApprovalRequested {
            provider: Provider::Antigravity,
            detail: request.params.to_string(),
        },
        AntigravityEvent::ApprovalResolved { decision, .. } => EventView::ApprovalResolved {
            provider: Provider::Antigravity,
            decision: *decision,
        },
        // Its completed turn carries the answer; open streams stay open.
        AntigravityEvent::Turn {
            number,
            status: antigravity::TurnStatus::Completed,
            summary,
        } => EventView::FinalAnswer {
            turn_id: number.to_string(),
            item_id: "final",
            text: summary,
        },
        AntigravityEvent::Text(_) => EventView::Pending,
        AntigravityEvent::Turn { .. }
        | AntigravityEvent::Tool(_)
        | AntigravityEvent::Quota(_)
        | AntigravityEvent::Usage(_) => EventView::Other,
    }
}
