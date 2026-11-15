use crate::providers::{ApprovalChoice, ApprovalDecision, ApprovalResponse};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};

pub(crate) fn choices(params: &Value) -> Vec<ApprovalChoice> {
    options(params)
        .into_iter()
        .map(|(choice, _)| choice)
        .collect()
}

/// The chosen option in past tense, for the thread's record of the answer.
pub(crate) fn answered(params: &Value, response: &Value) -> Option<&'static str> {
    options(params)
        .into_iter()
        .find(|(choice, _)| &choice.response == response)
        .map(|(_, done)| done)
}

// Each option offered for the tool, with how its answer reads once sent.
fn options(params: &Value) -> Vec<(ApprovalChoice, &'static str)> {
    if params["tool_name"] == "AskUserQuestion" {
        return Vec::new();
    }
    let option = |label: &str, done: &'static str, response: Value| {
        (
            ApprovalChoice {
                label: label.into(),
                response,
            },
            done,
        )
    };
    let mut options = vec![
        option("Allow once", "Allowed once", json!({"behavior":"allow"})),
        option("Decline", "Declined", json!({"behavior":"deny"})),
        option(
            "Cancel",
            "Cancelled",
            json!({"behavior":"deny","interrupt":true}),
        ),
    ];
    if params["suppress_always_allow_rule"] != true && params["suppressAlwaysAllowRule"] != true {
        if let Some(updates) = params["permission_suggestions"]
            .as_array()
            .filter(|v| !v.is_empty())
        {
            options.insert(
                1,
                option(
                    "Allow and save the suggested permissions",
                    "Allowed and saved the suggested permissions",
                    json!({"behavior":"allow","updatedPermissions":updates}),
                ),
            );
        }
    }
    options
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
