//! The official Fable plan allowance applies to the Fable family, not every
//! Claude model. Accept the observed CLI projection only when all three views
//! agree; unknown scopes retain the existing unsupported-protocol guard.
use super::*;
use serde_json::Map;
use time::{format_description::well_known::Rfc3339, OffsetDateTime};

pub(super) fn is_fable(row: &Value) -> bool {
    row["kind"] == "weekly_scoped"
        && row["group"] == "weekly"
        && row
            .pointer("/scope/model/display_name")
            .and_then(Value::as_str)
            == Some("Fable")
        && row.pointer("/scope/model/id").is_none_or(Value::is_null)
        && row.pointer("/scope/surface").is_none_or(Value::is_null)
}

pub(super) fn parse(
    account: &str,
    q: &Map<String, Value>,
    at: i64,
) -> Result<Option<QuotaObservation>> {
    let Some(rows) = q.get("limits").and_then(Value::as_array) else {
        return Ok(None);
    };
    let matching: Vec<_> = rows
        .iter()
        .enumerate()
        .filter(|(_, row)| is_fable(row))
        .collect();
    if matching.is_empty() {
        return Ok(None);
    }
    ensure!(matching.len() == 1, "Duplicate Fable weekly allowance");
    // A new scope mixed into either projection must not be mistaken for Fable.
    let Some(models) = q.get("model_scoped").and_then(Value::as_array) else {
        return Ok(None);
    };
    let Some(shares) = q.get("weekly_scoped_shares").and_then(Value::as_array) else {
        return Ok(None);
    };
    if models.len() != 1 || models[0]["display_name"] != "Fable" || shares.len() != 1 {
        return Ok(None);
    }
    let (index, row) = matching[0];
    ensure!(
        shares[0]["limit_index"].as_u64() == Some(index as u64),
        "Fable share refers to another allowance"
    );
    let percent = row["percent"]
        .as_f64()
        .context("Missing Fable usage percentage")?;
    let model_percent = models[0]["utilization"]
        .as_f64()
        .context("Missing Fable model usage percentage")?;
    ensure!(percent == model_percent, "Fable usage projections disagree");
    let reset = |value: &Value| -> Result<i64> {
        Ok(
            (OffsetDateTime::parse(text(value, "resets_at")?, &Rfc3339)?.unix_timestamp_nanos()
                / 1_000_000)
                .try_into()?,
        )
    };
    let row_reset = reset(row)?;
    ensure!(
        row_reset.abs_diff(reset(&models[0])?) <= 1000,
        "Fable reset projections disagree"
    );
    // Shares are descriptive proportions, never a second meter to add to usage.
    for field in ["used_percent_of_weekly", "allowance_percent_of_weekly"] {
        ensure!(
            shares[0][field]
                .as_f64()
                .is_some_and(|v| v.is_finite() && (0.0..=100.0).contains(&v)),
            "Invalid Fable weekly share"
        );
    }
    ensure!(
        shares[0]["allowance_percent_of_weekly"]
            .as_f64()
            .is_some_and(|v| v > 0.0),
        "Missing Fable weekly allowance"
    );
    super::protocol::observation(account, "10080m", percent, row_reset, at).map(Some)
}
