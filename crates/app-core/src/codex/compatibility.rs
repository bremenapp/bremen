//! Ask the selected CLI for its protocol, without creating a thread or model turn.
use super::{ensure, json, Path, Result, Value, HIDDEN_THREAD_SOURCE};
use crate::providers::compatibility;
use crate::providers::compatibility::Check;

/// Optional protocol members the schema did or did not declare. Required
/// members refuse the connection inside `validate` instead.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Schema {
    /// `thread/start` accepts a source tag. This does not establish whether
    /// another client receives the tag in listings or filters its sidebar.
    pub source_tag_supported: bool,
    pub role_tools: bool,
    /// `thread/turns/list` can name a child's latest turn without its history.
    pub turns_list: bool,
    /// `thread/revert` can drop an overloaded turn before its resend.
    pub thread_revert: bool,
}

pub(super) fn check(executable: &Path, workspace: &Path, check: &Check) -> Result<Schema> {
    let directory = check.require(
        "app-server protocol schema",
        tempfile::Builder::new()
            .prefix("app-codex-schema-")
            .tempdir()
            .map_err(Into::into),
    )?;
    let mut spec = super::command(executable, true)?;
    spec.args = vec![
        "app-server".into(),
        "generate-json-schema".into(),
        "--experimental".into(),
        "--out".into(),
        directory.path().as_os_str().into(),
    ];
    check.require(
        "app-server protocol schema",
        compatibility::output(spec, workspace),
    )?;
    let read = |file: &str| -> Result<Value> {
        let path = directory.path().join(file);
        ensure!(
            std::fs::metadata(&path)?.len() <= 8 * 1024 * 1024,
            "protocol schema too large"
        );
        Ok(serde_json::from_slice(&std::fs::read(path)?)?)
    };
    let requests = check.require("app-server request schema", read("ClientRequest.json"))?;
    let approvals = check.require("tool approval protocol", read("ServerRequest.json"))?;
    let events = check.require(
        "termination and usage events",
        read("ServerNotification.json"),
    )?;
    validate(&requests, &approvals, &events, check)
}

fn method(schema: &Value, name: &str) -> bool {
    schema
        .get("oneOf")
        .and_then(Value::as_array)
        .is_some_and(|variants| {
            variants.iter().any(|v| {
                v.pointer("/properties/method/enum")
                    .and_then(Value::as_array)
                    .is_some_and(|values| values.iter().any(|v| v == name))
            })
        })
}

// Recognize only the schema forms emitted by the CLI for these scalar/array
// fields; an unfamiliar schema is missing evidence, not an implicit match.
fn accepts(root: &Value, schema: &Value, value: &Value, depth: u8) -> bool {
    matches!(acceptance(root, schema, value, depth), Some(true))
}

// Unknown branches must not count as known nonmatches in an exclusive union.
fn acceptance(root: &Value, schema: &Value, value: &Value, depth: u8) -> Option<bool> {
    // Generated draft-07 schemas ignore assertion siblings of $ref. Do not
    // interpret them as constraints or use them to prove a disjoint type.
    if schema.get("$ref").is_some()
        && !schema.as_object()?.keys().all(|key| {
            matches!(
                key.as_str(),
                "$ref" | "description" | "title" | "default" | "deprecated"
            )
        })
    {
        return None;
    }
    // A disjoint type proves a nonmatch even when that branch describes an
    // object we do not otherwise interpret (such as granular approval rules).
    if let Some(kind) = schema.get("type") {
        let expected = if value.is_string() {
            "string"
        } else if value.is_boolean() {
            "boolean"
        } else if value.is_array() {
            "array"
        } else {
            return None;
        };
        let known = |kind: &Value| {
            kind.as_str().is_some_and(|kind| {
                matches!(
                    kind,
                    "null" | "boolean" | "object" | "array" | "number" | "integer" | "string"
                )
            })
        };
        let types = kind
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or(std::slice::from_ref(kind));
        if types.is_empty() || !types.iter().all(known) {
            return None;
        }
        if !types.iter().any(|kind| kind == expected) {
            return Some(false);
        }
    }
    if depth == 0
        || !schema.as_object().is_some_and(|fields| {
            fields.keys().all(|key| {
                matches!(
                    key.as_str(),
                    "$ref"
                        | "description"
                        | "title"
                        | "default"
                        | "deprecated"
                        | "type"
                        | "anyOf"
                        | "oneOf"
                        | "allOf"
                        | "enum"
                        | "const"
                        | "items"
                )
            })
        })
    {
        return None;
    }
    let mut constrained = schema.get("type").is_some();
    if let Some(reference) = schema.get("$ref") {
        constrained = true;
        let referenced = reference
            .as_str()
            .and_then(|r| r.strip_prefix('#'))
            .and_then(|p| root.pointer(p))?;
        if !acceptance(root, referenced, value, depth - 1)? {
            return Some(false);
        }
    }
    for union in ["anyOf", "oneOf", "allOf"] {
        if let Some(variants) = schema.get(union) {
            constrained = true;
            let variants = variants.as_array()?;
            let mut matches = 0;
            for variant in variants {
                if acceptance(root, variant, value, depth - 1)? {
                    matches += 1;
                }
            }
            if variants.is_empty() {
                return None;
            }
            if match union {
                "oneOf" => matches != 1,
                "allOf" => matches != variants.len(),
                _ => matches == 0,
            } {
                return Some(false);
            }
        }
    }
    if let Some(values) = schema.get("enum") {
        constrained = true;
        let values = values.as_array()?;
        if values.is_empty() {
            return None;
        }
        if !values.contains(value) {
            return Some(false);
        }
    }
    if let Some(expected) = schema.get("const") {
        constrained = true;
        if expected != value {
            return Some(false);
        }
    }
    if let Some(values) = value.as_array() {
        let item = schema.get("items")?;
        for value in values {
            if !acceptance(root, item, value, depth - 1)? {
                return Some(false);
            }
        }
    }
    constrained.then_some(true)
}

fn parameters(schema: &Value, method: &str, definition: &str) -> bool {
    schema
        .get("oneOf")
        .and_then(Value::as_array)
        .is_some_and(|variants| {
            variants.iter().any(|v| {
                v.pointer("/properties/method/enum")
                    .and_then(Value::as_array)
                    .is_some_and(|names| names.iter().any(|name| name == method))
                    && v.pointer("/properties/params/$ref").and_then(Value::as_str)
                        == Some(format!("#/definitions/{definition}").as_str())
            })
        })
}

fn field(schema: &Value, definition: &str, name: &str, value: Value) -> bool {
    schema
        .get("definitions")
        .and_then(|d| d.get(definition))
        .and_then(|d| d.get("properties"))
        .and_then(|p| p.get(name))
        .is_some_and(|s| accepts(schema, s, &value, 8))
}

fn require(check: &Check, feature: &'static str, valid: bool) -> Result<()> {
    check.require(
        feature,
        if valid {
            Ok(())
        } else {
            Err(anyhow::anyhow!("missing protocol member"))
        },
    )
}

fn validate(requests: &Value, approvals: &Value, events: &Value, check: &Check) -> Result<Schema> {
    require(
        check,
        "account and usage queries",
        [
            "account/read",
            "account/rateLimits/read",
            "model/list",
            "config/read",
            "server/diagnostics",
        ]
        .iter()
        .all(|m| method(requests, m)),
    )?;
    require(check, "hook trust query", method(requests, "hooks/list"))?;
    require(
        check,
        "tool approval requests",
        [
            "item/commandExecution/requestApproval",
            "item/fileChange/requestApproval",
            "item/permissions/requestApproval",
        ]
        .iter()
        .all(|m| method(approvals, m)),
    )?;
    for (definition, feature) in [
        (
            "ThreadStartParams",
            "host-controlled permissions on thread creation",
        ),
        (
            "ThreadResumeParams",
            "host-controlled permissions on thread resume",
        ),
    ] {
        require(
            check,
            feature,
            parameters(
                requests,
                if definition == "ThreadStartParams" {
                    "thread/start"
                } else {
                    "thread/resume"
                },
                definition,
            ) && field(requests, definition, "approvalPolicy", json!("untrusted"))
                && field(requests, definition, "approvalsReviewer", json!("user"))
                && field(requests, definition, "permissions", json!("app-probe"))
                && field(
                    requests,
                    definition,
                    "runtimeWorkspaceRoots",
                    json!(["/app-probe"]),
                ),
        )?;
    }
    // Fallback is an opt-in chosen when a thread picks its model. Codex
    // resumes every thread with it off and exposes no resume field for it, so
    // check the fallback option only on thread creation.
    require(
        check,
        "model fallback isolation on thread creation",
        field(
            requests,
            "ThreadStartParams",
            "allowProviderModelFallback",
            json!(false),
        ),
    )?;
    // Require explicit resume overrides; the returned model/provider is also
    // checked before starting a turn.
    require(
        check,
        "explicit model selection on thread resume",
        field(requests, "ThreadResumeParams", "model", json!("app-probe"))
            && field(
                requests,
                "ThreadResumeParams",
                "modelProvider",
                json!("openai"),
            ),
    )?;
    require(
        check,
        "per-turn permissions and billing tier control",
        parameters(requests, "turn/start", "TurnStartParams")
            && field(
                requests,
                "TurnStartParams",
                "permissions",
                json!("app-probe"),
            )
            && field(
                requests,
                "TurnStartParams",
                "approvalsReviewer",
                json!("user"),
            )
            && field(
                requests,
                "TurnStartParams",
                "serviceTierForTurn",
                json!("default"),
            ),
    )?;
    // Resume is required: a role's saved conversation must be reusable.
    // Hiding new threads from the desktop list is a display concern, so a
    // schema without it connects and names the gap instead.
    require(check, "thread resume", method(requests, "thread/resume"))?;
    require(
        check,
        "durable conversation storage",
        field(requests, "ThreadStartParams", "ephemeral", json!(false)),
    )?;
    // The schema and a thread/read echo cannot verify another app's sidebar.
    // Keep this caveat even when the source tag is supported.
    check.prefer::<()>(
        "Codex desktop visibility",
        Err(anyhow::anyhow!("External app visibility is not verified")),
    );
    let source_tag_supported = check
        .prefer(
            "Codex source metadata",
            if field(
                requests,
                "ThreadStartParams",
                "threadSource",
                json!(HIDDEN_THREAD_SOURCE),
            ) {
                Ok(())
            } else {
                Err(anyhow::anyhow!("missing protocol member"))
            },
        )
        .is_some();
    require(
        check,
        "turn interruption and background process cleanup",
        [
            "turn/interrupt",
            "thread/read",
            "thread/backgroundTerminals/list",
            "thread/backgroundTerminals/clean",
        ]
        .iter()
        .all(|m| method(requests, m)),
    )?;
    require(
        check,
        "termination and usage events",
        [
            "turn/completed",
            "item/started",
            "item/completed",
            "thread/tokenUsage/updated",
            "account/rateLimits/updated",
        ]
        .iter()
        .all(|m| method(events, m)),
    )?;
    let role_tools = check
        .prefer(
            crate::role_tools::CAPABILITY,
            (|| {
                ensure!(
                    requests
                        .pointer("/definitions/ThreadStartParams/properties/dynamicTools")
                        .is_some()
                        && method(approvals, "item/tool/call"),
                    "Host tool calls are unavailable"
                );
                Ok(())
            })(),
        )
        .is_some();
    Ok(Schema {
        source_tag_supported,
        role_tools,
        // Without it a full-history read finds the turn; nothing is lost.
        turns_list: method(requests, "thread/turns/list"),
        // Without it an overloaded turn's resend adds another copy of its input.
        thread_revert: method(requests, "thread/revert"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exclusive_union_needs_known_nonmatches() {
        for alternative in [
            json!({"not":{"const":true}}),
            json!({}),
            json!({"anyOf":[{"type":"string"},{"not":{"const":true}}]}),
        ] {
            let schema = json!({"oneOf":[{"type":"boolean"},alternative]});
            assert!(!super::accepts(&schema, &schema, &json!(false), 8));
        }
    }

    #[test]
    fn scalar_approval_policy_excludes_granular_object_alternative() {
        let schema = json!({"oneOf":[
            {"type":"string","enum":["untrusted","on-request","never"]},
            {"type":"object","properties":{"granular":{"type":"object"}},
             "required":["granular"],"additionalProperties":false}
        ]});
        assert!(super::accepts(&schema, &schema, &json!("untrusted"), 8));
        assert!(!super::accepts(&schema, &schema, &json!("auto_review"), 8));
    }

    #[test]
    fn reference_assertion_siblings_cannot_prove_a_union_nonmatch() {
        let root = json!({
            "$schema":"http://json-schema.org/draft-07/schema#",
            "definitions":{"Boolean":{"type":"boolean"}},
            "probe":{"oneOf":[
                {"type":"boolean"},
                {"$ref":"#/definitions/Boolean","type":"string"}
            ]}
        });
        assert!(!super::accepts(&root, &root["probe"], &json!(false), 8));
        assert!(super::accepts(
            &root,
            &json!({"$ref":"#/definitions/Boolean","description":"annotation"}),
            &json!(false),
            8
        ));
    }
}
