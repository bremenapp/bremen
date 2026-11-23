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
    /// The app answered a request, or the request was withdrawn. `answers`
    /// holds one answer for an approval or form and one per question.
    ApprovalResolved {
        title: &'static str,
        answers: Vec<ApprovalAnswer>,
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
    /// A model request failed and goes again, sent by the CLI or by the
    /// adapter: at `at_ms`, or now when the CLI gives no time.
    RequestRetry {
        at_ms: Option<i64>,
    },
    /// The request retry this attempt showed got through or ended.
    RequestRetryEnded,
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
            answers: codex_answers(request, None, None, None),
        },
        CodexEvent::ApprovalResolved {
            request,
            decision,
            choice,
            answers,
        } => EventView::ApprovalResolved {
            title: resolved_title(Provider::Codex, Some(*decision)),
            answers: codex_answers(request, Some(*decision), *choice, answers.as_ref()),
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
        CodexEvent::RequestRetry { at_ms } => EventView::RequestRetry { at_ms: *at_ms },
        CodexEvent::RequestRetryEnded => EventView::RequestRetryEnded,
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
            answers,
        } => EventView::ApprovalResolved {
            title: resolved_title(Provider::Claude, *decision),
            answers: claude_answers(&request.params, *decision, *choice, answers.as_ref()),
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
        ClaudeEvent::RequestRetry { at_ms } => EventView::RequestRetry {
            at_ms: Some(*at_ms),
        },
        ClaudeEvent::RequestRetryEnded => EventView::RequestRetryEnded,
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

// How an approval request ended. A request with no decision was withdrawn
// before the user answered.
fn approval(
    asked: String,
    decision: Option<ApprovalDecision>,
    choice: Option<&str>,
) -> ApprovalAnswer {
    let (outcome, said) = match decision {
        Some(ApprovalDecision::Approve) => (ApprovalOutcome::Allowed, "Allowed"),
        Some(ApprovalDecision::Decline) => (ApprovalOutcome::Declined, "Declined"),
        Some(ApprovalDecision::Cancel) => (ApprovalOutcome::Cancelled, "Cancelled"),
        None => (ApprovalOutcome::Withdrawn, "Request withdrawn"),
    };
    ApprovalAnswer {
        outcome,
        verb: choice.unwrap_or(said).into(),
        asked,
        question: false,
        reply: None,
    }
}

// Product decision: at most this many questions of one request are recorded.
const QUESTIONS: usize = 8;

// How each question ended, given each question and the answer sent to it. A
// question without an answer in an answered request was skipped.
fn questions(
    asked: impl Iterator<Item = (String, Option<String>)>,
    decision: Option<ApprovalDecision>,
) -> Vec<ApprovalAnswer> {
    asked
        .take(QUESTIONS)
        .map(|(asked, reply)| {
            let (outcome, verb) = match (decision, &reply) {
                (Some(ApprovalDecision::Approve), Some(_)) => {
                    (ApprovalOutcome::Answered, "Answered")
                }
                (Some(ApprovalDecision::Approve | ApprovalDecision::Decline), _) => {
                    (ApprovalOutcome::Skipped, "Skipped")
                }
                (Some(ApprovalDecision::Cancel), _) => (ApprovalOutcome::Cancelled, "Cancelled"),
                (None, _) => (ApprovalOutcome::Withdrawn, "Request withdrawn"),
            };
            ApprovalAnswer {
                outcome,
                verb: verb.into(),
                asked,
                question: true,
                reply: reply.filter(|_| outcome == ApprovalOutcome::Answered),
            }
        })
        .collect()
}

// A question's text, or its short header when the text is missing.
fn question_text(question: &Value) -> String {
    ["question", "header"]
        .into_iter()
        .find_map(|key| {
            question[key]
                .as_str()
                .filter(|text| !text.trim().is_empty())
        })
        .unwrap_or("A question")
        .into()
}

fn codex_answers(
    request: &codex::CodexApproval,
    decision: Option<ApprovalDecision>,
    choice: Option<&str>,
    sent: Option<&Value>,
) -> Vec<ApprovalAnswer> {
    let params = &request.params;
    match request.method.as_str() {
        // Answers are keyed by question ID; a secret answer is never kept.
        "item/tool/requestUserInput" => {
            let asked = params["questions"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|q| {
                    let reply = q["id"]
                        .as_str()
                        .and_then(|id| sent?["answers"][id]["answers"].as_array())
                        .map(|answers| {
                            answers
                                .iter()
                                .filter_map(Value::as_str)
                                .collect::<Vec<_>>()
                                .join(", ")
                        })
                        .filter(|reply| !reply.trim().is_empty())
                        .map(|reply| {
                            if q["isSecret"] == true {
                                "hidden".into()
                            } else {
                                reply
                            }
                        });
                    (question_text(q), reply)
                });
            questions(asked, decision)
        }
        // Form values may be private, so a form keeps only its message.
        "mcpServer/elicitation/request" => {
            let (outcome, verb) = match decision {
                Some(ApprovalDecision::Approve) if params["mode"] == "url" => {
                    (ApprovalOutcome::Answered, "Completed")
                }
                Some(ApprovalDecision::Approve) => (ApprovalOutcome::Answered, "Submitted"),
                Some(ApprovalDecision::Decline) => (ApprovalOutcome::Declined, "Declined"),
                Some(ApprovalDecision::Cancel) => (ApprovalOutcome::Cancelled, "Cancelled"),
                None => (ApprovalOutcome::Withdrawn, "Request withdrawn"),
            };
            vec![ApprovalAnswer {
                outcome,
                verb: verb.into(),
                asked: params["message"]
                    .as_str()
                    .filter(|text| !text.trim().is_empty())
                    .unwrap_or("A form")
                    .into(),
                question: true,
                reply: None,
            }]
        }
        _ => codex_asked(request)
            .map(|asked| approval(asked, decision, choice))
            .into_iter()
            .collect(),
    }
}

// AskUserQuestion's answers are keyed by the question text.
fn claude_answers(
    params: &Value,
    decision: Option<ApprovalDecision>,
    choice: Option<&str>,
    sent: Option<&Value>,
) -> Vec<ApprovalAnswer> {
    if let Some(asked) = claude_asked(params) {
        return vec![approval(asked, decision, choice)];
    }
    let asked = params["input"]["questions"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|q| {
            let reply = q["question"]
                .as_str()
                .and_then(|text| sent?["answers"][text].as_str())
                .filter(|reply| !reply.trim().is_empty())
                .map(String::from);
            (question_text(q), reply)
        });
    questions(asked, decision)
}

fn codex_asked(request: &codex::CodexApproval) -> Option<String> {
    ApprovalRequest::codex(&request.method, &request.params).map(|asked| asked.summary())
}

fn claude_asked(params: &Value) -> Option<String> {
    ApprovalRequest::claude(params).map(|asked| asked.summary())
}
