//! Official `request_user_input` replies. Question text and options stay provider
//! data; the host never chooses an answer or resolves the request on a timer.
//! Each answer must name a question ID from the request and hold non-empty text.
use crate::providers::ApprovalDecision;
use anyhow::{ensure, Context, Result};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

pub(super) const METHOD: &str = "item/tool/requestUserInput";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Response {
    answers: BTreeMap<String, Answer>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Answer {
    answers: Vec<String>,
}

pub(crate) fn response(
    params: &Value,
    decision: ApprovalDecision,
    content: Option<&Value>,
) -> Result<Value> {
    if decision != ApprovalDecision::Approve {
        ensure!(
            content.is_none(),
            "A skipped question cannot include answers"
        );
        return Ok(json!({"answers":{}}));
    }
    let questions = params["questions"]
        .as_array()
        .context("Codex did not provide its questions")?;
    let mut ids = BTreeSet::new();
    for question in questions {
        let id = question["id"]
            .as_str()
            .filter(|id| !id.is_empty())
            .context("Codex question ID is missing")?;
        ensure!(ids.insert(id), "Codex repeated a question ID");
    }
    let content = content.context("Choose or write an answer")?;
    let response: Response = serde_json::from_value(content.clone())?;
    ensure!(!response.answers.is_empty(), "Choose or write an answer");
    for (id, answer) in response.answers {
        ensure!(
            ids.contains(id.as_str()),
            "This answer belongs to another question"
        );
        ensure!(
            !answer.answers.is_empty() && answer.answers.iter().all(|text| !text.trim().is_empty()),
            "Choose or write an answer"
        );
    }
    Ok(content.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn answers_keep_question_ids_and_never_fill_missing_input() -> Result<()> {
        let params = json!({"questions":[{"id":"placement","header":"Placement","question":"Where?","options":[{"label":"Top","description":"First screen"}],"isOther":true}]});
        let content = json!({"answers":{"placement":{"answers":["Below the schedule"]}}});
        assert_eq!(
            response(&params, ApprovalDecision::Approve, Some(&content))?,
            content
        );
        assert!(response(&params, ApprovalDecision::Approve, None).is_err());
        assert!(response(
            &params,
            ApprovalDecision::Approve,
            Some(&json!({"answers":{"other":{"answers":["Top"]}}}))
        )
        .is_err());
        assert!(response(
            &params,
            ApprovalDecision::Approve,
            Some(&json!({"answers":{"placement":{"answers":[]}}}))
        )
        .is_err());
        assert_eq!(
            response(&params, ApprovalDecision::Decline, None)?,
            json!({"answers":{}})
        );
        Ok(())
    }
}
