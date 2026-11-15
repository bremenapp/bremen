use crate::providers::{ApprovalChoice, ApprovalDecision, ApprovalResponse};
use anyhow::{ensure, Result};
use serde_json::{json, Value};

pub(crate) fn choices(method: &str, params: &Value) -> Vec<ApprovalChoice> {
    options(method, params)
        .into_iter()
        .map(|(choice, _)| choice)
        .collect()
}

/// The chosen option in past tense, for the thread's record of the answer.
pub(crate) fn answered(method: &str, params: &Value, response: &Value) -> Option<&'static str> {
    options(method, params)
        .into_iter()
        .find(|(choice, _)| &choice.response == response)
        .map(|(_, done)| done)
}

// Each option the platform offers, with how its answer reads once sent.
fn options(method: &str, params: &Value) -> Vec<(ApprovalChoice, &'static str)> {
    let mut result = Vec::new();
    let mut push = |label: &str, done: &'static str, response: Value| {
        result.push((
            ApprovalChoice {
                label: label.into(),
                response,
            },
            done,
        ));
    };
    match method {
        "item/commandExecution/requestApproval" | "item/fileChange/requestApproval" => {
            for (value, label, done) in [
                ("accept", "Allow once", "Allowed once"),
                (
                    "acceptForSession",
                    "Allow for this session",
                    "Allowed for this session",
                ),
                ("decline", "Decline", "Declined"),
                ("cancel", "Cancel", "Cancelled"),
            ] {
                push(label, done, json!({"decision":value}));
            }
            if method == "item/commandExecution/requestApproval" {
                if let Some(amendment) = params
                    .get("proposedExecpolicyAmendment")
                    .filter(|v| v.is_array())
                {
                    push(
                        "Allow and save this command rule",
                        "Allowed and saved the command rule",
                        json!({"decision":{"acceptWithExecpolicyAmendment":{"execpolicy_amendment":amendment}}}),
                    );
                }
                if let Some(amendments) = params["proposedNetworkPolicyAmendments"].as_array() {
                    for amendment in amendments {
                        let (label, done) = if amendment["action"] == "deny" {
                            (
                                "Deny and save this network rule",
                                "Denied and saved the network rule",
                            )
                        } else {
                            (
                                "Allow and save this network rule",
                                "Allowed and saved the network rule",
                            )
                        };
                        push(
                            label,
                            done,
                            json!({"decision":{"applyNetworkPolicyAmendment":{"network_policy_amendment":amendment}}}),
                        );
                    }
                }
            }
            if let Some(available) = params["availableDecisions"].as_array() {
                result.retain(|(choice, _)| available.contains(&choice.response["decision"]));
            }
        }
        "item/permissions/requestApproval" => {
            if let Some(permissions) = params.get("permissions").filter(|p| p.is_object()) {
                push(
                    "Allow for this turn",
                    "Allowed for this turn",
                    json!({"permissions":permissions,"scope":"turn"}),
                );
                push(
                    "Allow for this session",
                    "Allowed for this session",
                    json!({"permissions":permissions,"scope":"session"}),
                );
                push(
                    "Decline",
                    "Declined",
                    json!({"permissions":{},"scope":"turn"}),
                );
            }
        }
        _ => {}
    }
    result
}

pub(crate) fn response(method: &str, params: &Value, response: &Value) -> Result<ApprovalResponse> {
    ensure!(
        choices(method, params)
            .iter()
            .any(|c| &c.response == response),
        "Choose an option from the current platform request"
    );
    let decision = if response["decision"] == "cancel" {
        ApprovalDecision::Cancel
    } else if response["decision"] == "decline"
        || response["permissions"]
            .as_object()
            .is_some_and(serde_json::Map::is_empty)
        || response
            .pointer("/decision/applyNetworkPolicyAmendment/network_policy_amendment/action")
            .is_some_and(|v| v == "deny")
    {
        ApprovalDecision::Decline
    } else {
        ApprovalDecision::Approve
    };
    Ok(ApprovalResponse {
        decision,
        content: Some(response.clone()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn choices_echo_only_the_platforms_proposed_grants() -> Result<()> {
        let params = json!({"proposedExecpolicyAmendment":["git","push"],"proposedNetworkPolicyAmendments":[{"host":"example.com","action":"allow"}]});
        let options = choices("item/commandExecution/requestApproval", &params);
        assert_eq!(options.len(), 6);
        for option in options {
            assert_eq!(
                response(
                    "item/commandExecution/requestApproval",
                    &params,
                    &option.response
                )?
                .content,
                Some(option.response)
            );
        }
        assert!(response(
            "item/commandExecution/requestApproval",
            &params,
            &json!({"decision":{"acceptWithExecpolicyAmendment":{"execpolicy_amendment":["sh"]}}})
        )
        .is_err());
        let permissions = json!({"permissions":{"network":{"enabled":true}}});
        let options = choices("item/permissions/requestApproval", &permissions);
        assert_eq!(options.len(), 3);
        assert_eq!(options[1].response["scope"], "session");
        assert!(response(
            "item/permissions/requestApproval",
            &permissions,
            &json!({"permissions":{"fileSystem":{"write":["/"]}},"scope":"session"})
        )
        .is_err());
        Ok(())
    }
}
