//! The official Fable plan allowance applies to the Fable family, not every
//! Claude model. Check every supplied projection. Claude's cached `get_usage`
//! reply omits limits; its named model projection still carries the meter.
//! Unknown scopes retain the existing unsupported-protocol guard.
use super::{ensure, Context, QuotaObservation, Result, Value};
use crate::claude::protocol;
use serde_json::Map;
use time::format_description::well_known::Rfc3339;
use time::OffsetDateTime;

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
    let Some(models) = q.get("model_scoped").and_then(Value::as_array) else {
        return Ok(None);
    };
    if models.len() != 1 || models[0]["display_name"] != "Fable" {
        return Ok(None);
    }
    let row = match q.get("limits") {
        Some(value) => {
            let Some(rows) = value.as_array() else {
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
            Some(matching[0])
        }
        None => None,
    };
    let shares = match q.get("weekly_scoped_shares") {
        Some(value) => {
            let Some(shares) = value.as_array() else {
                return Ok(None);
            };
            if shares.len() != 1 {
                return Ok(None);
            }
            Some(&shares[0])
        }
        // A header-seeded reply has no share projection. A full reply must
        // still supply all the views that the existing protocol checks.
        None if row.is_none() => None,
        None => return Ok(None),
    };
    let percent = models[0]["utilization"]
        .as_f64()
        .context("Missing Fable model usage percentage")?;
    let reset = |value: &Value| -> Result<i64> {
        Ok(
            (OffsetDateTime::parse(protocol::text(value, "resets_at")?, &Rfc3339)?
                .unix_timestamp_nanos()
                / 1_000_000)
                .try_into()?,
        )
    };
    let model_reset = reset(&models[0])?;
    let resets = if let Some((_, row)) = row {
        ensure!(
            row["percent"].as_f64() == Some(percent),
            "Fable usage projections disagree"
        );
        let row_reset = reset(row)?;
        ensure!(
            row_reset.abs_diff(model_reset) <= 1000,
            "Fable reset projections disagree"
        );
        row_reset
    } else {
        model_reset
    };
    // Shares are descriptive proportions, never a second meter to add to usage.
    if let Some(share) = shares {
        let index = share["limit_index"]
            .as_u64()
            .context("Invalid Fable share index")?;
        if let Some((expected, _)) = row {
            ensure!(
                index == expected as u64,
                "Fable share refers to another allowance"
            );
        }
        // A cached reply has no limits array for this index. Do not invent
        // a row or use the share as a usage observation.
        for field in ["used_percent_of_weekly", "allowance_percent_of_weekly"] {
            ensure!(
                share[field]
                    .as_f64()
                    .is_some_and(|v| v.is_finite() && (0.0..=100.0).contains(&v)),
                "Invalid Fable weekly share"
            );
        }
        ensure!(
            share["allowance_percent_of_weekly"]
                .as_f64()
                .is_some_and(|v| v > 0.0),
            "Missing Fable weekly allowance"
        );
    }
    super::protocol::observation(account, "10080m", percent, resets, at).map(Some)
}
