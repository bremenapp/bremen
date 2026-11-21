//! What a native approval request shows on the page and which answers it
//! accepts. The prompt kind and detail are the Native contract; the provider
//! wire names behind them stay here and in the adapters.
use super::{ApprovalDecision, ApprovalRequest, ApprovalResponse, NativeApproval};
use anyhow::Result;
use serde_json::{json, Value};

impl NativeApproval {
    /// The Native prompt kind, which picks the page's approval or form sheet.
    pub(crate) fn kind(&self) -> &'static str {
        match self {
            Self::Codex(r) if r.method == "item/tool/requestUserInput" => "codex_user_input",
            Self::Codex(r) if r.method == "mcpServer/elicitation/request" => "mcp_elicitation",
            Self::Codex(_) => "codex_approval",
            Self::Claude(r) if r.params["tool_name"] == "AskUserQuestion" => "claude_user_input",
            Self::Claude(_) => "claude_approval",
        }
    }

    /// The Native prompt detail the page shows.
    pub(crate) fn detail(&self) -> Value {
        match self {
            Self::Codex(r) => json!({
                "attempt_id": r.attempt_id,
                "method": r.method,
                "params": r.params,
                "request": ApprovalRequest::codex(&r.method, &r.params),
                "choices": crate::codex::approval_choices(&r.method, &r.params),
            }),
            Self::Claude(r) => json!({
                "attempt_id": r.attempt_id,
                "turn_id": r.turn_id,
                "params": r.params,
                "request": ApprovalRequest::claude(&r.params),
                "choices": crate::claude::approval_choices(&r.params),
            }),
        }
    }

    /// Whether the page answers with a form instead of an approval choice.
    pub(crate) fn takes_form(&self) -> bool {
        !matches!(self.kind(), "codex_approval" | "claude_approval")
    }

    /// The response for an option chosen on the approval sheet.
    pub(crate) fn choice_response(&self, choice: &Value) -> Result<ApprovalResponse> {
        match self {
            _ if self.takes_form() => {
                anyhow::bail!("Choose a native approval option for this request")
            }
            Self::Codex(r) => crate::codex::approval_choice_response(&r.method, &r.params, choice),
            Self::Claude(r) => crate::claude::approval_choice_response(&r.params, choice),
        }
    }

    /// Checks a form answer, or a plain accept or decline, before it leaves the
    /// page. An approval choice has nothing to check here.
    pub(crate) fn validate_answer(
        &self,
        decision: ApprovalDecision,
        content: Option<&Value>,
    ) -> Result<()> {
        match (self, self.kind()) {
            (Self::Codex(r), "codex_user_input") => {
                crate::codex::user_input_response(&r.params, decision, content)?;
            }
            (Self::Codex(r), "mcp_elicitation") => {
                super::elicitation::validate(&r.params, decision, content)?;
            }
            (Self::Claude(r), "claude_user_input") => {
                crate::claude::question_input(&r.params, decision, content)?;
            }
            _ => {}
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::claude::ClaudeApproval;
    use crate::codex::CodexApproval;

    #[test]
    fn kinds_and_details_keep_the_native_contract() {
        let codex = |method: &str| NativeApproval::Codex(CodexApproval::fixture(method, json!({})));
        let claude = |tool: &str| {
            NativeApproval::Claude(ClaudeApproval::fixture(
                json!({"tool_name":tool,"input":{}}),
            ))
        };
        for (request, kind, form) in [
            (
                codex("item/tool/requestUserInput"),
                "codex_user_input",
                true,
            ),
            (
                codex("mcpServer/elicitation/request"),
                "mcp_elicitation",
                true,
            ),
            (
                codex("item/fileChange/requestApproval"),
                "codex_approval",
                false,
            ),
            (claude("AskUserQuestion"), "claude_user_input", true),
            (claude("Write"), "claude_approval", false),
        ] {
            assert_eq!(request.kind(), kind);
            assert_eq!(request.takes_form(), form);
            let detail = request.detail();
            for key in ["attempt_id", "params", "request", "choices"] {
                assert!(detail.get(key).is_some(), "{kind} {key}");
            }
            if form {
                assert!(request.choice_response(&json!("accept")).is_err());
            }
        }
    }
}
