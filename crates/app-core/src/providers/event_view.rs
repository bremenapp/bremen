//! What timeline capture needs from one provider event, without its adapter
//! type: each adapter's event shapes are read here and nowhere else. What an
//! approval asks for comes from `ApprovalRequest`, which the sheet also uses.
use super::{ApprovalDecision, ApprovalRequest, Provider, ProviderEvent};
use crate::claude::{self, ClaudeEvent};
use crate::codex::{self, CodexEvent};
use crate::content::ContentEvent;
use crate::timeline::{ApprovalAnswer, ApprovalOutcome};
use serde_json::Value;

pub(crate) enum EventView<'a> {
    /// Streamed or replaced text, thinking or command output.
    Content(&'a ContentEvent),
    /// Codex's own work plan: each step and its status.
    Plan(&'a [(String, String)]),
    /// A native request now waits for the user; `detail` says what it asks.
    ApprovalRequested {
        title: &'static str,
        detail: String,
    },
    /// The app answered a request, or the request was withdrawn. `answer` is
    /// None for a question, whose answer is not an approval.
    ApprovalResolved {
        title: &'static str,
        answer: Option<ApprovalAnswer>,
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
        }
    }
}

fn codex_view(event: &CodexEvent) -> EventView<'_> {
    match event {
        CodexEvent::Content(content) => EventView::Content(content),
        CodexEvent::Plan(plan) => EventView::Plan(plan),
        CodexEvent::Approval(request) => EventView::ApprovalRequested {
            title: "Awaiting approval",
            detail: codex_asked(request).unwrap_or_else(|| request.method.clone()),
        },
        // The provider settled the request elsewhere without reporting a decision.
        CodexEvent::ApprovalRevoked(request) => EventView::ApprovalResolved {
            title: "Provider resolved approval request",
            answer: answer(codex_asked(request), None, None),
        },
        CodexEvent::ApprovalResolved {
            request,
            decision,
            choice,
        } => EventView::ApprovalResolved {
            title: resolved_title(Provider::Codex, Some(*decision)),
            answer: answer(codex_asked(request), Some(*decision), *choice),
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
            title: "Awaiting Claude tool approval",
            detail: claude_asked(&request.params).unwrap_or_else(|| {
                request.params["tool_name"]
                    .as_str()
                    .unwrap_or_default()
                    .into()
            }),
        },
        ClaudeEvent::ApprovalResolved {
            request,
            decision,
            choice,
        } => EventView::ApprovalResolved {
            title: resolved_title(Provider::Claude, *decision),
            answer: answer(claude_asked(&request.params), *decision, *choice),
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

// What a resolved native request reads as in the timeline.
fn resolved_title(provider: Provider, decision: Option<ApprovalDecision>) -> &'static str {
    use ApprovalDecision::{Approve, Decline};
    match (provider, decision) {
        (Provider::Codex, Some(Approve)) => "Approval sent",
        (Provider::Codex, Some(Decline)) => "Denial sent",
        (Provider::Codex, _) => "Approval request cancelled",
        (Provider::Claude, Some(Approve)) => "Claude approval sent",
        (Provider::Claude, Some(Decline)) => "Claude denial sent",
        (Provider::Claude, _) => "Claude approval request cancelled",
    }
}

// How an approval request ended; None when it was a question. A request with
// no decision was withdrawn before the user answered.
fn answer(
    asked: Option<String>,
    decision: Option<ApprovalDecision>,
    choice: Option<&str>,
) -> Option<ApprovalAnswer> {
    let (outcome, said) = match decision {
        Some(ApprovalDecision::Approve) => (ApprovalOutcome::Allowed, "Allowed"),
        Some(ApprovalDecision::Decline) => (ApprovalOutcome::Declined, "Declined"),
        Some(ApprovalDecision::Cancel) => (ApprovalOutcome::Cancelled, "Cancelled"),
        None => (ApprovalOutcome::Withdrawn, "Request withdrawn"),
    };
    Some(ApprovalAnswer {
        outcome,
        verb: choice.unwrap_or(said).into(),
        asked: asked?,
    })
}

fn codex_asked(request: &codex::CodexApproval) -> Option<String> {
    ApprovalRequest::codex(&request.method, &request.params).map(|asked| asked.summary())
}

fn claude_asked(params: &Value) -> Option<String> {
    ApprovalRequest::claude(params).map(|asked| asked.summary())
}
