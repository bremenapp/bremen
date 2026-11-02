use serde::Serialize;
use serde_json::Value;

/// Exact native response offered by a platform. No entry is selected by default.
#[derive(Clone, Debug, Serialize)]
pub struct ApprovalChoice {
    pub label: String,
    pub response: Value,
}

pub(crate) fn validate_response(
    kind: &str,
    detail: &Value,
    response: &super::ApprovalResponse,
) -> anyhow::Result<()> {
    match kind {
        "codex_user_input" => {
            super::user_input_response(
                &detail["params"],
                response.decision,
                response.content.as_ref(),
            )?;
        }
        "claude_user_input" => {
            super::claude_question_input(
                &detail["params"],
                response.decision,
                response.content.as_ref(),
            )?;
        }
        "mcp_elicitation" => {
            super::elicitation::validate(
                &detail["params"],
                response.decision,
                response.content.as_ref(),
            )?;
        }
        "codex_approval" if response.content.is_some() => {
            let native = super::approval_choice_response(
                detail["method"]
                    .as_str()
                    .ok_or_else(|| anyhow::anyhow!("The platform method is missing"))?,
                &detail["params"],
                response
                    .content
                    .as_ref()
                    .ok_or_else(|| anyhow::anyhow!("Choose a platform option"))?,
            )?;
            anyhow::ensure!(
                native.decision == response.decision,
                "The platform response changed its approval decision"
            );
        }
        "claude_approval" if response.content.is_some() => {
            let native = super::claude_approval_response(
                &detail["params"],
                response
                    .content
                    .as_ref()
                    .ok_or_else(|| anyhow::anyhow!("Choose a platform option"))?,
            )?;
            anyhow::ensure!(
                native.decision == response.decision,
                "The platform response changed its approval decision"
            );
        }
        _ => anyhow::ensure!(
            response.content.is_none(),
            "This approval does not accept form content"
        ),
    }
    Ok(())
}
