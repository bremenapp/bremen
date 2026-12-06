//! What a native approval request shows on the page and which answers it
//! accepts. The prompt kind and detail are the Native contract; the provider
//! wire names behind them stay here and in the adapters. A push or PR request
//! is the one kind a task's push permission answers without asking.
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
                "pushes": self.allowed_for_task().is_some(),
            }),
            Self::Claude(r) => json!({
                "attempt_id": r.attempt_id,
                "turn_id": r.turn_id,
                "params": r.params,
                "request": ApprovalRequest::claude(&r.params),
                "choices": crate::claude::approval_choices(&r.params),
                "pushes": self.allowed_for_task().is_some(),
            }),
        }
    }

    /// The platform's allow-once reply to a push or PR request, recorded as
    /// allowed for the task; None for any other request, or when the platform
    /// offers no allow-once reply.
    pub(crate) fn allowed_for_task(&self) -> Option<ApprovalResponse> {
        let (command, once) = match self {
            Self::Codex(r) if r.method == "item/commandExecution/requestApproval" => (
                r.params["command"].as_str()?,
                crate::codex::approval_choices(&r.method, &r.params)
                    .into_iter()
                    .find(|c| c.response == serde_json::json!({"decision":"accept"}))?,
            ),
            Self::Claude(r) if r.params["tool_name"] == "Bash" => (
                r.params["input"]["command"].as_str()?,
                crate::claude::approval_choices(&r.params)
                    .into_iter()
                    .find(|c| c.response == serde_json::json!({"behavior":"allow"}))?,
            ),
            _ => return None,
        };
        crate::push_permission::covers(command).then_some(ApprovalResponse {
            decision: ApprovalDecision::Approve,
            content: Some(once.response),
            answered: Some(crate::push_permission::ANSWERED),
        })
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
        let codex =
            |method: &str, params| NativeApproval::Codex(CodexApproval::fixture(method, params));
        let claude = |tool: &str, input| {
            NativeApproval::Claude(ClaudeApproval::fixture(
                json!({"tool_name":tool,"input":input}),
            ))
        };
        let questions = json!({"questions":[{"id":"q","question":"Where?"}]});
        let schema = json!({"mode":"form","requestedSchema":{"type":"object",
            "required":["choice"],"properties":{"choice":{"type":"string"}}}});
        // Each form kind accepts only its own provider's answer shape, which
        // shows that `validate_answer` reaches the matching checker.
        let codex_answer = json!({"answers":{"q":{"answers":["Top"]}}});
        let claude_answer = json!({"answers":{"Where?":"Top"}});
        let form_answer = json!({"choice":"Top"});
        for (request, kind, provider_key, accepted) in [
            (
                codex("item/tool/requestUserInput", questions.clone()),
                "codex_user_input",
                ("method", json!("item/tool/requestUserInput")),
                Some(&codex_answer),
            ),
            (
                codex("mcpServer/elicitation/request", schema),
                "mcp_elicitation",
                ("method", json!("mcpServer/elicitation/request")),
                Some(&form_answer),
            ),
            (
                codex("item/fileChange/requestApproval", json!({})),
                "codex_approval",
                ("method", json!("item/fileChange/requestApproval")),
                None,
            ),
            (
                claude("AskUserQuestion", questions),
                "claude_user_input",
                ("turn_id", json!("fixture-turn")),
                Some(&claude_answer),
            ),
            (
                claude("Write", json!({})),
                "claude_approval",
                ("turn_id", json!("fixture-turn")),
                None,
            ),
        ] {
            assert_eq!(request.kind(), kind);
            let detail = request.detail();
            for key in ["attempt_id", "params", "request", "choices"] {
                assert!(detail.get(key).is_some(), "{kind} {key}");
            }
            assert_eq!(detail[provider_key.0], provider_key.1, "{kind}");
            let form = accepted.is_some();
            assert_eq!(request.takes_form(), form);
            for answer in [&codex_answer, &claude_answer, &form_answer] {
                let valid = request
                    .validate_answer(ApprovalDecision::Approve, Some(answer))
                    .is_ok();
                assert_eq!(
                    valid,
                    accepted.is_none_or(|a| a == answer),
                    "{kind} {answer}"
                );
            }
            if form {
                assert!(request.choice_response(&json!("accept")).is_err());
            }
        }
    }
}
