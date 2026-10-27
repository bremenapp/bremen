//! Validate the flat MCP form contract before consuming user input. Schemas and
//! values remain provider data; format annotations are left to the MCP server.
use super::ApprovalDecision;
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};

pub(crate) fn validate(
    params: &Value,
    decision: ApprovalDecision,
    content: Option<&Value>,
) -> Result<()> {
    if decision != ApprovalDecision::Approve {
        ensure!(
            content.is_none_or(Value::is_null),
            "Declined or cancelled requests cannot include form content"
        );
        return Ok(());
    }
    if params["mode"] == "url" {
        ensure!(
            content.is_none_or(Value::is_null),
            "URL confirmations cannot include form content"
        );
        return Ok(());
    }
    ensure!(
        matches!(
            params["mode"].as_str(),
            Some("form" | "openai/form" | "openaiForm")
        ),
        "Unsupported MCP elicitation mode"
    );
    let empty = json!({});
    let values = content
        .unwrap_or(&empty)
        .as_object()
        .context("MCP form content must be an object")?;
    let schema = &params["requestedSchema"];
    ensure!(
        schema["type"] == "object",
        "MCP form schema must describe an object"
    );
    let properties = schema["properties"]
        .as_object()
        .context("MCP form properties are missing")?;
    if let Some(required) = schema.get("required").filter(|v| !v.is_null()) {
        for field in required.as_array().context("Invalid MCP required fields")? {
            let name = field.as_str().context("Invalid MCP required field name")?;
            ensure!(
                values.contains_key(name),
                "Complete the required MCP field: {name}"
            );
        }
    }
    for (name, value) in values {
        let field = properties
            .get(name)
            .with_context(|| format!("Unknown MCP field: {name}"))?;
        validate_field(field, value).with_context(|| format!("Invalid MCP field: {name}"))?;
    }
    Ok(())
}

fn validate_field(schema: &Value, value: &Value) -> Result<()> {
    match schema["type"].as_str() {
        Some("string") => {
            let text = value.as_str().context("Expected text")?;
            bounds(
                schema,
                "minLength",
                "maxLength",
                text.chars().count() as f64,
            )?;
        }
        Some("boolean") => ensure!(value.is_boolean(), "Expected a boolean"),
        Some(kind @ ("number" | "integer")) => {
            let number = value.as_f64().context("Expected a number")?;
            ensure!(
                kind != "integer" || number.fract() == 0.0,
                "Expected an integer"
            );
            bounds(schema, "minimum", "maximum", number)?;
        }
        Some("array") => {
            let values = value.as_array().context("Expected a list of choices")?;
            bounds(schema, "minItems", "maxItems", values.len() as f64)?;
            let mut selected = std::collections::HashSet::new();
            for entry in values {
                ensure!(
                    selected.insert(entry.as_str().context("Expected a text choice")?),
                    "Select each choice only once"
                );
                let items = &schema["items"];
                if items.get("type").is_some() {
                    validate_field(items, entry)?;
                } else {
                    ensure!(entry.is_string(), "Expected a text choice");
                    options(items, entry)?;
                }
            }
        }
        _ => anyhow::bail!("Unsupported MCP field type"),
    }
    options(schema, value)
}
fn bounds(schema: &Value, minimum: &str, maximum: &str, value: f64) -> Result<()> {
    ensure!(
        schema[minimum].as_f64().is_none_or(|min| value >= min),
        "Value is below the requested minimum"
    );
    ensure!(
        schema[maximum].as_f64().is_none_or(|max| value <= max),
        "Value exceeds the requested maximum"
    );
    Ok(())
}
fn options(schema: &Value, value: &Value) -> Result<()> {
    if let Some(options) = schema.get("enum").filter(|v| !v.is_null()) {
        ensure!(
            options
                .as_array()
                .context("Invalid MCP choices")?
                .contains(value),
            "Select an offered choice"
        );
    }
    if let Some(options) = schema.get("oneOf").or_else(|| schema.get("anyOf")) {
        ensure!(
            options
                .as_array()
                .context("Invalid MCP choices")?
                .iter()
                .any(|option| option.get("const") == Some(value)),
            "Select an offered choice"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn validates_required_types_ranges_and_choices_without_filling_defaults() {
        let params = json!({"mode":"form","requestedSchema":{"type":"object","required":["name"],"properties":{
            "name":{"type":"string","minLength":2,"default":"not consent"},
            "count":{"type":"integer","minimum":1,"maximum":5},
            "enabled":{"type":"boolean"},
            "choice":{"type":"string","oneOf":[{"const":"a","title":"A"}]},
            "choices":{"type":"array","minItems":1,"items":{"anyOf":[{"const":"a"},{"const":"b"}]}}
        }}});
        for content in [
            json!({}),
            json!({"name":"x"}),
            json!({"name":"ok","count":1.5}),
            json!({"name":"ok","count":6}),
            json!({"name":"ok","enabled":"true"}),
            json!({"name":"ok","choice":"b"}),
            json!({"name":"ok","choices":["a","a"]}),
            json!({"name":"ok","extra":true}),
        ] {
            assert!(super::validate(&params, ApprovalDecision::Approve, Some(&content)).is_err());
        }
        assert!(super::validate(
            &params,
            ApprovalDecision::Approve,
            Some(
                &json!({"name":"한글","count":3,"enabled":false,"choice":"a","choices":["a","b"]})
            )
        )
        .is_ok());
        assert!(super::validate(&params, ApprovalDecision::Decline, None).is_ok());
        assert!(super::validate(&params, ApprovalDecision::Cancel, None).is_ok());
        assert!(super::validate(
            &params,
            ApprovalDecision::Decline,
            Some(&json!({"name":"ok"}))
        )
        .is_err());
        assert!(super::validate(&json!({"mode":"url"}), ApprovalDecision::Approve, None).is_ok());
        assert!(super::validate(
            &json!({"mode":"url"}),
            ApprovalDecision::Approve,
            Some(&json!({}))
        )
        .is_err());
    }
}
