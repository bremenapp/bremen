//! Replies to Claude permission requests and `AskUserQuestion`. A reply must
//! be one of the choices built from the current request, and question answers
//! are added to the original tool input.
use crate::providers::{ApprovalChoice, ApprovalDecision, ApprovalResponse};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};

pub(crate) fn choices(params: &Value) -> Vec<ApprovalChoice> {
    if params["tool_name"] == "AskUserQuestion" {
        return Vec::new();
    }
    let mut choices = vec![
        ApprovalChoice {
            label: "Allow once".into(),
            response: json!({"behavior":"allow"}),
        },
        ApprovalChoice {
            label: "Decline".into(),
            response: json!({"behavior":"deny"}),
        },
        ApprovalChoice {
            label: "Cancel".into(),
            response: json!({"behavior":"deny","interrupt":true}),
        },
    ];
    if params["suppress_always_allow_rule"] != true && params["suppressAlwaysAllowRule"] != true {
        if let Some(updates) = params["permission_suggestions"]
            .as_array()
            .filter(|v| !v.is_empty())
        {
            choices.insert(
                1,
                ApprovalChoice {
                    label: "Allow and save the suggested permissions".into(),
                    response: json!({"behavior":"allow","updatedPermissions":updates}),
                },
            );
        }
    }
    choices
}
pub(crate) fn response(params: &Value, response: &Value) -> Result<ApprovalResponse> {
    ensure!(
        choices(params).iter().any(|c| &c.response == response),
        "Choose an option from the current platform request"
    );
    let decision = if response["interrupt"] == true {
        ApprovalDecision::Cancel
    } else if response["behavior"] == "allow" {
        ApprovalDecision::Approve
    } else {
        ApprovalDecision::Decline
    };
    Ok(ApprovalResponse {
        decision,
        content: Some(response.clone()),
    })
}

/// `AskUserQuestion` uses the original question text as its answer key. Answers
/// are merged into the original input; the host cannot replace that question.
pub(crate) fn question_input(
    params: &Value,
    decision: ApprovalDecision,
    content: Option<&Value>,
) -> Result<Option<Value>> {
    if decision != ApprovalDecision::Approve {
        ensure!(
            content.is_none(),
            "A skipped question cannot include answers"
        );
        return Ok(None);
    }
    let content = content.context("Choose or write an answer")?;
    let object = content
        .as_object()
        .context("Question answers must be an object")?;
    ensure!(
        object.len() == 1 && object.contains_key("answers"),
        "Only question answers can be submitted"
    );
    let answers = content["answers"]
        .as_object()
        .filter(|a| !a.is_empty())
        .context("Choose or write an answer")?;
    let questions = params["input"]["questions"]
        .as_array()
        .context("Claude did not provide its questions")?;
    for (key, value) in answers {
        ensure!(
            questions
                .iter()
                .any(|question| question["question"].as_str() == Some(key.as_str())),
            "This answer belongs to another question"
        );
        ensure!(
            value.as_str().is_some_and(|s| !s.trim().is_empty()),
            "Choose or write an answer"
        );
    }
    let mut input = params["input"].clone();
    input["answers"] = content["answers"].clone();
    Ok(Some(input))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn questions_keep_original_input_and_reject_empty_or_foreign_answers() -> Result<()> {
        let params = json!({"tool_name":"AskUserQuestion","input":{"questions":[{"question":"Which branch?","header":"Branch","options":[{"label":"main","description":"Default"}]}],"metadata":{"source":"fixture"}}});
        assert!(question_input(&params, ApprovalDecision::Approve, None).is_err());
        assert!(question_input(
            &params,
            ApprovalDecision::Approve,
            Some(&json!({"answers":{"Other question":"main"}}))
        )
        .is_err());
        let input = question_input(
            &params,
            ApprovalDecision::Approve,
            Some(&json!({"answers":{"Which branch?":"feature"}})),
        )?
        .unwrap();
        assert_eq!(input["questions"], params["input"]["questions"]);
        assert_eq!(input["metadata"], params["input"]["metadata"]);
        assert_eq!(input["answers"]["Which branch?"], "feature");
        assert!(question_input(&params, ApprovalDecision::Decline, None)?.is_none());
        let grants = json!({"permission_suggestions":[{"type":"addRules","rules":[{"toolName":"Bash","ruleContent":"git push *"}],"behavior":"allow","destination":"session"}]});
        let choice = choices(&grants)
            .into_iter()
            .find(|c| c.response.get("updatedPermissions").is_some())
            .unwrap();
        assert_eq!(
            response(&grants, &choice.response)?.content.unwrap()["updatedPermissions"],
            grants["permission_suggestions"]
        );
        assert!(response(
            &grants,
            &json!({"behavior":"allow","updatedPermissions":[]})
        )
        .is_err());
        Ok(())
    }
}
