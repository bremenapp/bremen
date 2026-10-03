use crate::{Assignment, Billing, ModelId};
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bucket {
    pub provider: String,
    pub account: String,
    pub product: String,
    pub window: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct QuotaObservation {
    pub bucket: Bucket,
    pub used_percent: f64,
    pub observed_ms: i64,
    pub resets_ms: i64,
    /// The provider explicitly reports an unused window that has not started.
    /// Such observations require zero usage and a zero (unknown) reset timestamp.
    #[serde(default)]
    pub window_not_started: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct QuotaLimit {
    pub window: String,
    pub max_percent: f64,
    pub max_age_ms: i64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ModelPolicy {
    pub model: ModelId,
    pub allow_workspace_write: bool,
    pub limits: Vec<QuotaLimit>,
}
/// Trusted settings for one assignment; model output must not construct this policy.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Policy {
    pub revision: String,
    pub models: Vec<ModelPolicy>,
}

pub fn authorize(
    policy: &Policy,
    assignment: &Assignment,
    observations: &[QuotaObservation],
    now_ms: i64,
) -> Result<()> {
    ensure!(
        now_ms >= 0 && !policy.revision.trim().is_empty(),
        "invalid policy revision or time"
    );
    ensure!(
        assignment.billing == Billing::Subscription,
        "API budget reservation is not implemented; paid execution is blocked"
    );
    ensure!(!assignment.role.trim().is_empty(), "role is required");
    assignment
        .selection
        .as_ref()
        .context("execution selection is missing; resolve model and effort before admission")?
        .validate(&assignment.model)?;
    let matching: Vec<_> = policy
        .models
        .iter()
        .filter(|p| p.model == assignment.model)
        .collect();
    ensure!(
        matching.len() == 1,
        "model is unconfigured or has duplicate policy entries"
    );
    let rule = matching[0];
    let model = &rule.model;
    ensure!(
        [
            &model.provider,
            &model.account,
            &model.product,
            &model.model
        ]
        .iter()
        .all(|s| !s.trim().is_empty()),
        "model identity is incomplete"
    );
    ensure!(
        !assignment.writes_workspace || rule.allow_workspace_write,
        "workspace writes are not allowed"
    );
    ensure!(!rule.limits.is_empty(), "quota windows are unavailable");
    let mut names = HashSet::new();
    for limit in &rule.limits {
        ensure!(
            !limit.window.trim().is_empty() && names.insert(&limit.window),
            "duplicate or empty quota window"
        );
        ensure!(
            limit.max_percent.is_finite()
                && limit.max_percent > 0.0
                && limit.max_percent <= 100.0
                && limit.max_age_ms >= 0,
            "invalid quota policy"
        );
        let bucket = Bucket {
            provider: model.provider.clone(),
            account: model.account.clone(),
            product: model.product.clone(),
            window: limit.window.clone(),
        };
        let values: Vec<_> = observations.iter().filter(|o| o.bucket == bucket).collect();
        ensure!(
            values.len() == 1,
            "{}: missing or duplicate quota observation",
            limit.window
        );
        let value = values[0];
        ensure!(
            value.used_percent.is_finite() && (0.0..=100.0).contains(&value.used_percent),
            "{}: invalid quota observation",
            limit.window
        );
        ensure!(
            value.observed_ms >= 0
                && value.observed_ms <= now_ms
                && now_ms - value.observed_ms <= limit.max_age_ms
                && if value.window_not_started {
                    value.used_percent == 0.0 && value.resets_ms == 0
                } else {
                    value.resets_ms > now_ms
                },
            "{}: refresh required",
            limit.window
        );
        if value.used_percent >= limit.max_percent {
            bail!("{}: quota limit reached", limit.window);
        }
    }
    Ok(())
}
