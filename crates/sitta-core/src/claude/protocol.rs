use crate::*;
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use time::{format_description::well_known::Rfc3339, OffsetDateTime};

pub(super) fn text<'a>(v: &'a Value, key: &str) -> Result<&'a str> {
    v.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .with_context(|| format!("Missing Claude field: {key}"))
}
pub(super) fn account(v: &Value) -> Result<(String, String)> {
    let a = v
        .get("account")
        .context("Claude account information is missing")?;
    ensure!(
        text(a, "apiProvider")? == "firstParty",
        "Sign in with a Claude subscription"
    );
    ensure!(
        a.get("apiKeySource")
            .is_none_or(|v| v.is_null() || v.as_str() == Some("none")),
        "Claude API billing is unsupported"
    );
    let plan = text(a, "subscriptionType")?;
    ensure!(
        matches!(plan, "Claude Pro" | "Claude Max"),
        "Unverified Claude subscription type"
    );
    // The SDK exposes email and organization, not a stable opaque user ID.
    // Keep only a namespaced digest; never persist the identifying fields.
    let identity = serde_json::to_vec(&(
        "claude-account-v1",
        text(a, "email")?,
        text(a, "organization")?,
    ))?;
    Ok((format!("{:x}", Sha256::digest(identity)), plan.into()))
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ClaudeModel {
    pub alias: String,
    pub model: String,
    pub efforts: Vec<String>,
    #[serde(default)]
    pub supports_fast: bool,
}
pub(super) fn models(v: &Value) -> Result<Vec<ClaudeModel>> {
    let (models, _) = model_catalog(v)?;
    ensure!(!models.is_empty(), "No usable Claude models");
    Ok(models)
}

pub(super) fn model_catalog(
    v: &Value,
) -> Result<(Vec<ClaudeModel>, crate::providers::ModelCatalogDiagnostics)> {
    use crate::providers::{catalog::valid_model_token, ModelExclusionReason as Reason, Provider};
    let items = v
        .get("models")
        .and_then(Value::as_array)
        .context("The Claude model list is missing")?;
    ensure!(items.len() <= 256, "Invalid Claude model list size");
    let mut report = Provider::Claude.model_catalog();
    report.observed = true;
    let mut models = Vec::new();
    for m in items {
        let id = m
            .get("resolvedModel")
            .or_else(|| m.get("value"))
            .and_then(Value::as_str);
        if m.get("disabled").and_then(Value::as_bool) == Some(true) {
            report.exclude(id, Reason::DisabledByCli);
            continue;
        }
        // resolvedModel is optional in the CLI's ModelInfo schema. A concrete
        // value is already a usable ID; aliases need the CLI's resolution.
        let alias = m
            .get("value")
            .and_then(Value::as_str)
            .filter(|s| valid_model_token(s));
        let resolved = match m.get("resolvedModel") {
            None => alias.filter(|s| s.starts_with("claude-") && s.len() > "claude-".len()),
            Some(value) => value.as_str().filter(|s| valid_model_token(s)),
        };
        let (Some(alias), Some(model)) = (alias, resolved) else {
            report.exclude(
                id,
                if alias.is_some() && m.get("resolvedModel").is_none() {
                    Reason::UnresolvedAlias
                } else {
                    Reason::InvalidMetadata
                },
            );
            continue;
        };
        let parsed = (|| -> Result<ClaudeModel> {
            let supports_effort = m
                .get("supportsEffort")
                .map(|value| value.as_bool().context("Invalid Claude effort"))
                .transpose()?;
            let efforts = m
                .get("supportedEffortLevels")
                .map(|value| {
                    value
                        .as_array()
                        .context("Invalid Claude effort")?
                        .iter()
                        .map(|value| {
                            value
                                .as_str()
                                .filter(|level| !level.trim().is_empty())
                                .map(String::from)
                                .context("Invalid Claude effort")
                        })
                        .collect::<Result<Vec<_>>>()
                })
                .transpose()?
                .unwrap_or_default();
            // 2.1.286 omits both fields for Haiku. A model that advertises
            // effort must supply usable levels; malformed metadata must not
            // silently become model-defined effort.
            ensure!(
                if efforts.is_empty() {
                    supports_effort != Some(true)
                        && (m.get("supportedEffortLevels").is_none()
                            || supports_effort == Some(false))
                } else {
                    supports_effort != Some(false)
                        && efforts
                            .iter()
                            .collect::<std::collections::BTreeSet<_>>()
                            .len()
                            == efforts.len()
                },
                "Invalid Claude effort"
            );

            for key in ["disabled", "supportsFastMode"] {
                ensure!(
                    m.get(key).is_none_or(Value::is_boolean),
                    "Invalid Claude model flag"
                );
            }
            Ok(ClaudeModel {
                alias: alias.into(),
                model: model.into(),
                efforts,
                supports_fast: m.get("supportsFastMode").and_then(Value::as_bool) == Some(true),
            })
        })();
        match parsed {
            Ok(model) => models.push(model),
            Err(_) => report.exclude(id, Reason::InvalidMetadata),
        }
    }
    Ok((models, report))
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OverageEvidence {
    pub disabled: bool,
    pub observed_ms: i64,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ClaudeQuota {
    #[serde(default)]
    pub plan: Option<String>,
    /// Explicit get_usage configuration, not inferred from non-use or a switch.
    #[serde(default)]
    pub credits_enabled: Option<bool>,
    /// Display-only meters; never consulted by authorization.
    #[serde(default)]
    pub display_windows: Option<Vec<UsageWindow>>,
    pub observations: Vec<QuotaObservation>,
    /// Documented Fable family allowance within the same weekly plan window.
    /// Kept separate so it never limits unrelated main models.
    #[serde(default)]
    pub fable_weekly: Option<QuotaObservation>,
    pub overage: Option<OverageEvidence>,
    pub blocked: bool,
    /// Explicit ordinary exhaustion; unknown and historical blocks stay generic.
    #[serde(default)]
    pub exhaustion_only: bool,
    pub unsupported: Vec<String>,
    /// Expiry of the rejection evidence, independent of later window renewals.
    #[serde(default)]
    pub rejection_expires_ms: Option<i64>,
    /// Why the account is blocked and since when, kept with the block so a
    /// later read can tell what it is waiting on. Older snapshots have neither.
    #[serde(default)]
    pub block_reason: Option<String>,
    #[serde(default)]
    pub blocked_since_ms: Option<i64>,
    /// Set only on a fresh get_usage read that showed every limit row as
    /// understood and unlocked. Never stored; a saved snapshot is not fresh.
    #[serde(skip)]
    pub complete: bool,
}
/// A clean get_usage read lifts an inherited non-exhaustion block only after
/// this long, so a cached read taken right after the block cannot undo it.
pub(super) const BLOCK_GRACE_MS: i64 = 15 * 60 * 1000;
impl ClaudeQuota {
    fn block(&mut self, reason: &str) {
        if !self.blocked || self.block_reason.is_none() {
            self.block_reason = Some(reason.into());
        }
        self.blocked = true;
    }
    /// Refresh only expired, otherwise usable evidence. A reported rejection,
    /// enabled overage or reached cap still stops work without a metadata retry.
    pub(super) fn refresh_required(&self, a: &Assignment, p: &Policy, now: i64) -> bool {
        let Some(rule) = p.models.iter().find(|m| m.model == a.model) else {
            return false;
        };
        let Some(extra) = &self.overage else {
            return false;
        };
        if self.blocked
            || !self.unsupported.is_empty()
            || (!extra.disabled
                && !(p.allows_credits(crate::providers::Provider::Claude, &a.model.account)
                    && self.credits_enabled == Some(true)))
        {
            return false;
        }
        let mut stale = false;
        for limit in &rule.limits {
            let Some(observation) = self.observations.iter().find(|o| {
                o.bucket.provider == a.model.provider
                    && o.bucket.account == a.model.account
                    && o.bucket.product == a.model.product
                    && o.bucket.window == limit.window
            }) else {
                return false;
            };
            let ceiling = if limit.continue_until_reset == Some(observation.resets_ms) {
                100.0
            } else {
                limit.max_percent
            };
            if observation.used_percent >= ceiling {
                return false;
            }
            stale |= (observation.observed_ms >= 0
                && observation.observed_ms <= now
                && now - observation.observed_ms > limit.max_age_ms)
                || (observation.resets_ms > 0 && observation.resets_ms <= now)
                || (extra.observed_ms >= 0
                    && extra.observed_ms <= now
                    && now - extra.observed_ms > limit.max_age_ms);
        }
        if a.model.model.starts_with("claude-fable-") && self.plan.as_deref() == Some("max") {
            let Some(scoped) = &self.fable_weekly else {
                return true;
            };
            stale |= scoped.resets_ms <= now
                || rule.limits.iter().any(|limit| {
                    limit.window == "10080m" && now - scoped.observed_ms > limit.max_age_ms
                });
        }
        stale
    }

    /// Check provider-specific subscription evidence and every configured quota cap.
    pub fn authorize(&self, a: &Assignment, p: &Policy, now: i64) -> Result<()> {
        ensure!(
            a.model.provider == "anthropic" && a.model.product == "claude-code",
            "The Claude account or product does not match"
        );
        ensure!(
            self.unsupported.is_empty(),
            "Claude reported usage limits Sitta cannot interpret: {}",
            self.unsupported.join(", ")
        );
        ensure!(
            !self.blocked || self.exhaustion_only,
            "Claude usage is blocked: {}",
            self.block_reason
                .as_deref()
                .unwrap_or("reason not recorded")
        );
        let rule = p
            .models
            .iter()
            .find(|m| m.model == a.model)
            .context("The Claude model policy is missing")?;
        for name in ["300m", "10080m"] {
            ensure!(
                rule.limits.iter().any(|l| l.window == name),
                "Both the Claude five-hour and weekly usage caps are required"
            );
        }
        ensure!(
            self.observations
                .iter()
                .all(|o| o.bucket.account == a.model.account
                    && o.bucket.provider == a.model.provider
                    && o.bucket.product == a.model.product
                    && rule.limits.iter().any(|l| l.window == o.bucket.window)),
            "The Claude usage limit has no matching policy"
        );
        if a.selection
            .as_ref()
            .is_some_and(|s| s.preferences.speed == Speed::Fast)
        {
            ensure!(
                p.allows_credits(crate::providers::Provider::Claude, &a.model.account)
                    && self.credits_enabled == Some(true),
                "Could not verify usage credit availability for Claude Fast"
            );
        }
        let extra = self
            .overage
            .as_ref()
            .context("Could not verify Claude additional billing status")?;
        ensure!(
            (extra.disabled
                || (p.allows_credits(crate::providers::Provider::Claude, &a.model.account)
                    && self.credits_enabled == Some(true)))
                && extra.observed_ms <= now
                && extra.observed_ms >= 0
                && rule
                    .limits
                    .iter()
                    .all(|l| now - extra.observed_ms <= l.max_age_ms),
            "Claude additional billing is enabled or its status needs refreshing"
        );
        let mut scoped_observations;
        let observations = if a.model.model.starts_with("claude-fable-") {
            ensure!(
                self.plan.as_deref() == Some("max")
                    || (p.allows_credits(crate::providers::Provider::Claude, &a.model.account)
                        && self.credits_enabled == Some(true)),
                "Fable is not included in this plan; usage credit permission is required"
            );
            if self.plan.as_deref() == Some("max") {
                let scoped = self
                    .fable_weekly
                    .as_ref()
                    .context("The Fable weekly allowance is unavailable")?;
                scoped_observations = self.observations.clone();
                let weekly = scoped_observations
                    .iter_mut()
                    .find(|o| o.bucket.window == "10080m")
                    .context("The Claude weekly allowance is unavailable")?;
                ensure!(
                    scoped.bucket == weekly.bucket
                        && scoped.resets_ms.abs_diff(weekly.resets_ms) <= 1000,
                    "The Fable and plan allowances do not share a verified weekly window"
                );
                weekly.used_percent = weekly.used_percent.max(scoped.used_percent);
                weekly.observed_ms = weekly.observed_ms.min(scoped.observed_ms);
                weekly.resets_ms = weekly.resets_ms.min(scoped.resets_ms);
                &scoped_observations
            } else {
                &self.observations
            }
        } else {
            &self.observations
        };
        let admission = authorize(p, a, observations, now);
        if self.blocked {
            let exhausted = admission.as_ref().err().is_some_and(|error| {
                error
                    .downcast_ref::<QuotaLimitReached>()
                    .is_some_and(|limit| {
                        !limit.can_continue
                            && self
                                .observations
                                .iter()
                                .any(|o| o.bucket.window == limit.window && o.used_percent == 100.0)
                    })
            });
            ensure!(
                exhausted,
                "Claude usage is blocked or a usage window could not be interpreted"
            );
        }
        admission?;
        Ok(())
    }
    fn rejection_expiry(&self) -> Option<i64> {
        if self.blocked
            || !self.unsupported.is_empty()
            || self.overage.as_ref().is_some_and(|e| !e.disabled)
        {
            // Older saved snapshots have no separate expiry. Anchor them once
            // to their saved windows; subsequent reads must keep that anchor.
            self.rejection_expires_ms
                .or_else(|| {
                    (self.blocked
                        && self.exhaustion_only
                        && self.unsupported.is_empty()
                        && self.overage.as_ref().is_none_or(|e| e.disabled))
                    .then(|| {
                        self.observations
                            .iter()
                            .filter(|o| o.used_percent == 100.0 && o.resets_ms > o.observed_ms)
                            .map(|o| o.resets_ms)
                            .max()
                    })
                    .flatten()
                })
                .or_else(|| self.observations.iter().map(|o| o.resets_ms).max())
        } else {
            None
        }
    }
    /// Keep a same-window high-water mark across connections. A smaller cached
    /// read cannot undo an observed limit. This does not prove server freshness.
    pub(super) fn merge(mut self, previous: Option<Self>, now: i64) -> Self {
        let mut rejection_expiry = self.rejection_expiry();
        let mut since = None;
        if let Some(old) = previous {
            if self.plan.is_none() {
                self.plan = old.plan.clone();
            }
            if self.credits_enabled.is_none() {
                self.credits_enabled = old.credits_enabled;
            }
            let validated_scopes = self.fable_weekly.is_some() && self.credits_enabled.is_some();
            match (&mut self.fable_weekly, &old.fable_weekly) {
                (None, Some(previous)) => self.fable_weekly = Some(previous.clone()),
                (Some(current), Some(previous)) if previous.resets_ms > now => {
                    if current.resets_ms.abs_diff(previous.resets_ms) <= 1000 {
                        current.used_percent = current.used_percent.max(previous.used_percent);
                        current.resets_ms = current.resets_ms.min(previous.resets_ms);
                    } else {
                        // An incompatible new window cannot erase a live limit.
                        *current = previous.clone();
                    }
                }
                _ => {}
            }
            let old_expiry = old.rejection_expiry();
            crate::presentation::merge_display_windows(
                &mut self.display_windows,
                &self.observations,
                old.display_windows.clone(),
                &old.observations,
            );
            let rejection_active = old_expiry.is_some_and(|expires| expires > now);
            // A complete, clean read past the grace period answers a block
            // that was not exhaustion. Exhaustion waits for its window reset.
            let lifted = old.blocked
                && !old.exhaustion_only
                && self.complete
                && old
                    .blocked_since_ms
                    .is_none_or(|t| now.saturating_sub(t) >= BLOCK_GRACE_MS);
            if rejection_active && !lifted {
                if old.blocked {
                    self.exhaustion_only =
                        old.exhaustion_only && (!self.blocked || self.exhaustion_only);
                    if !self.blocked || self.block_reason.is_none() {
                        self.block_reason = old.block_reason.clone();
                    }
                    since = old.blocked_since_ms;
                }
                self.blocked |= old.blocked;
                for name in &old.unsupported {
                    if validated_scopes
                        && matches!(
                            name.as_str(),
                            "limits.weekly_scoped" | "model_scoped" | "weekly_scoped_shares"
                        )
                    {
                        continue;
                    }
                    if !self.unsupported.contains(name) {
                        self.unsupported.push(name.clone());
                    }
                }
                rejection_expiry = rejection_expiry.max(old_expiry);
            } else if rejection_active {
                // Only what the lifted block leaves behind keeps the old anchor.
                for name in &old.unsupported {
                    if !self.unsupported.contains(name) {
                        self.unsupported.push(name.clone());
                    }
                }
                if !old.unsupported.is_empty() {
                    rejection_expiry = rejection_expiry.max(old_expiry);
                }
            }
            let mut anomaly = None;
            for o in &mut self.observations {
                if let Some(p) = old
                    .observations
                    .iter()
                    .find(|p| p.bucket == o.bucket && p.resets_ms > now)
                {
                    if o.window_not_started {
                        // A cached dormant row cannot erase an observed active
                        // window, even when its last reported usage was zero.
                        anomaly = Some("a usage window reported as not started was active before");
                        self.exhaustion_only = false;
                        rejection_expiry = rejection_expiry.max(Some(p.resets_ms));
                        *o = p.clone();
                        continue;
                    }
                    if p.resets_ms.abs_diff(o.resets_ms) > 1000 {
                        anomaly = Some("a usage window's reset time changed within the window");
                        self.exhaustion_only = false;
                        rejection_expiry = rejection_expiry.max(Some(p.resets_ms));
                    }
                    if p.used_percent > o.used_percent {
                        o.used_percent = p.used_percent;
                    }
                    o.resets_ms = o.resets_ms.min(p.resets_ms);
                }
            }
            if let Some(reason) = anomaly {
                self.block(reason);
            }
            // Missing is not fresh disabled evidence, even after expiry. Keep
            // its original anchor so later reads cannot renew an old rejection.
            if self.overage.is_none()
                || (old.overage.as_ref().is_some_and(|e| !e.disabled) && rejection_active)
            {
                if old.overage.as_ref().is_some_and(|e| !e.disabled) {
                    rejection_expiry = rejection_expiry.max(old_expiry);
                }
                self.overage = old.overage;
            }
        }
        self.rejection_expires_ms = rejection_expiry;
        self.blocked_since_ms = self.blocked.then(|| since.unwrap_or(now));
        if !self.blocked {
            self.block_reason = None;
        }
        self
    }
}
pub(super) fn observation(
    account: &str,
    key: &str,
    used: f64,
    reset: i64,
    now: i64,
) -> Result<QuotaObservation> {
    ensure!(
        used.is_finite() && (0.0..=100.0).contains(&used) && reset > 0,
        "Invalid Claude usage limit value"
    );
    Ok(QuotaObservation {
        bucket: Bucket {
            provider: "anthropic".into(),
            account: account.into(),
            product: "claude-code".into(),
            window: key.into(),
        },
        used_percent: used,
        observed_ms: now,
        resets_ms: reset,
        window_not_started: false,
    })
}
pub(super) fn quota(account: &str, v: &Value, now: i64) -> Result<ClaudeQuota> {
    ensure!(
        v.get("rate_limits_available").and_then(Value::as_bool) == Some(true),
        "Could not query Claude subscription limits"
    );
    ensure!(
        matches!(
            v.get("subscription_type").and_then(Value::as_str),
            Some("pro" | "max")
        ),
        "This is not a Claude subscription billing path"
    );
    let q = v.get("rate_limits").and_then(Value::as_object).context(
        "Claude subscription limit results are missing. Refresh usage percentages and reset times.",
    )?;
    let mut result = ClaudeQuota {
        plan: v
            .get("subscription_type")
            .and_then(Value::as_str)
            .map(str::to_owned),
        ..ClaudeQuota::default()
    };
    for (name, key) in [("five_hour", "300m"), ("seven_day", "10080m")] {
        let w = q
            .get(name)
            .context("A required Claude usage window is missing")?;
        let used = w
            .get("utilization")
            .and_then(Value::as_f64)
            .context("The Claude usage percentage is missing")?;
        let dormant = name == "five_hour"
            && used == 0.0
            && w.get("resets_at") == Some(&Value::Null)
            && w.get("locked_reason").is_none_or(Value::is_null)
            && q.get("limits")
                .and_then(Value::as_array)
                .is_some_and(|rows| {
                    let matches: Vec<_> = rows
                        .iter()
                        .filter(|r| r.get("kind").and_then(Value::as_str) == Some("session"))
                        .collect();
                    matches.len() == 1
                        && matches[0].get("group").and_then(Value::as_str) == Some("session")
                        && matches[0].get("percent").and_then(Value::as_f64) == Some(0.0)
                        && matches[0].get("resets_at") == Some(&Value::Null)
                        && matches[0].get("scope").is_none_or(Value::is_null)
                        && matches[0].get("is_active").and_then(Value::as_bool) == Some(false)
                });
        let observed = if dormant {
            QuotaObservation {
                bucket: Bucket {
                    provider: "anthropic".into(),
                    account: account.into(),
                    product: "claude-code".into(),
                    window: key.into(),
                },
                used_percent: 0.0,
                observed_ms: now,
                resets_ms: 0,
                window_not_started: true,
            }
        } else {
            let reset = OffsetDateTime::parse(text(w, "resets_at")?, &Rfc3339)?
                .unix_timestamp_nanos()
                / 1_000_000;
            observation(account, key, used, reset.try_into()?, now)?
        };
        result.observations.push(observed);
        if let Some(reason) = w.get("locked_reason").filter(|v| !v.is_null()) {
            result.block(&format!(
                "Claude locked the {} window ({})",
                if key == "300m" { "five-hour" } else { "weekly" },
                reason.as_str().unwrap_or("no reason given")
            ));
        }
    }
    let validated_fable = super::scoped_quota::parse(account, q, now)?;
    result.fable_weekly = validated_fable.clone();
    for (name, value) in q {
        if value.is_null() {
            continue;
        } // Nullable plan windows report no applicable meter.
        match name.as_str() {
            "five_hour"
            | "seven_day"
            | "extra_usage"
            | "spend"
            | "member_dashboard_available"
            | "seven_day_breakdown" => {}
            "limits" => {
                // New CLI replies also carry server-defined rows. Only accept
                // rows equivalent to the two supported account-wide meters.
                let rows = value
                    .as_array()
                    .context("Invalid Claude usage limit row format")?;
                let mut seen = std::collections::BTreeSet::new();
                for row in rows {
                    let kind = text(row, "kind")?;
                    if kind == "weekly_scoped"
                        && validated_fable.is_some()
                        && super::scoped_quota::is_fable(row)
                    {
                        continue;
                    }
                    let (key, group) = match kind {
                        "session" => ("300m", "session"),
                        "weekly_all" => ("10080m", "weekly"),
                        _ => {
                            result.unsupported.push(format!("limits.{kind}"));
                            continue;
                        }
                    };
                    ensure!(seen.insert(key), "Duplicate Claude usage limit row");
                    if !row.get("scope").is_none_or(Value::is_null)
                        || row.get("group").and_then(Value::as_str) != Some(group)
                    {
                        result.unsupported.push(format!("limits.{kind}.scope"));
                        continue;
                    }
                    let percent = row
                        .get("percent")
                        .and_then(Value::as_f64)
                        .context("The Claude usage limit row has no usage percentage")?;
                    if result
                        .observations
                        .iter()
                        .any(|o| o.bucket.window == key && o.window_not_started)
                    {
                        // The exact inactive session row was checked together
                        // with the legacy window above; no reset is invented.
                        continue;
                    }
                    let reset = OffsetDateTime::parse(text(row, "resets_at")?, &Rfc3339)?
                        .unix_timestamp_nanos()
                        / 1_000_000;
                    let observed = observation(account, key, percent, reset.try_into()?, now)?;
                    let legacy = result
                        .observations
                        .iter_mut()
                        .find(|o| o.bucket.window == key)
                        .expect("required meter parsed above");
                    ensure!(
                        legacy.resets_ms.abs_diff(observed.resets_ms) <= 1000,
                        "The Claude usage limit row and window have different reset times"
                    );
                    legacy.used_percent = legacy.used_percent.max(observed.used_percent);
                    legacy.resets_ms = legacy.resets_ms.min(observed.resets_ms);
                    // is_active selects the displayed headline; false does not
                    // mean the weekly limit has stopped applying.
                }
            }
            "model_scoped" | "weekly_scoped_shares" if validated_fable.is_some() => {}
            "model_scoped" | "weekly_scoped_shares"
                if value.as_array().is_some_and(Vec::is_empty) => {}
            _ => result.unsupported.push(name.clone()),
        }
    }
    if let Some(extra) = q.get("extra_usage").filter(|v| !v.is_null()) {
        result.credits_enabled = extra.get("is_enabled").and_then(Value::as_bool);
        result.overage = Some(OverageEvidence {
            disabled: extra.get("is_enabled").and_then(Value::as_bool) == Some(false),
            observed_ms: now,
        });
    }
    if q.get("spend")
        .and_then(|s| s.get("enabled"))
        .and_then(Value::as_bool)
        == Some(true)
    {
        result.overage = Some(OverageEvidence {
            disabled: false,
            observed_ms: now,
        });
    }
    result.display_windows = Some(display_quota(v, now, &result.observations));
    result.complete = !result.blocked
        && result.unsupported.is_empty()
        && result.overage.is_some()
        && result.observations.iter().all(|o| !o.window_not_started);
    Ok(result)
}

/// Display facts remain available even when execution evidence is incomplete.
pub(super) fn display_quota(
    v: &Value,
    now: i64,
    observations: &[QuotaObservation],
) -> Vec<UsageWindow> {
    let Some(q) = v.get("rate_limits").and_then(Value::as_object) else {
        return Vec::new();
    };
    let mut windows: Vec<_> = observations
        .iter()
        .map(UsageWindow::from_observation)
        .collect();
    let timestamp = |v: &Value| -> Option<i64> {
        (OffsetDateTime::parse(v.as_str()?, &Rfc3339)
            .ok()?
            .unix_timestamp_nanos()
            / 1_000_000)
            .try_into()
            .ok()
    };
    for (name, value) in q {
        let key = match name.as_str() {
            "five_hour" => "300m",
            "seven_day" => "10080m",
            _ => name,
        };
        if value.is_object()
            && (value.get("utilization").is_some()
                || (matches!(name.as_str(), "five_hour" | "seven_day")
                    && value.get("resets_at").is_some()))
            && !windows.iter().any(|w| w.window == key)
        {
            windows.push(UsageWindow::observed(
                "claude-code",
                key.into(),
                match name.as_str() {
                    "five_hour" => Some(300),
                    "seven_day" | "seven_day_opus" | "seven_day_sonnet" => Some(10080),
                    _ => None,
                },
                value.get("utilization").and_then(Value::as_f64),
                value.get("resets_at").and_then(timestamp),
                now,
            ));
        }
    }
    for row in q
        .get("limits")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let kind = row.get("kind").and_then(Value::as_str).unwrap_or("unknown");
        let common = match (kind, row.get("scope").is_none_or(Value::is_null)) {
            ("session", true) => Some(("300m", 300)),
            ("weekly_all", true) => Some(("10080m", 10080)),
            _ => None,
        };
        let (key, duration) = if let Some((key, duration)) = common {
            if windows.iter().any(|w| w.window == key) {
                continue;
            }
            (key.into(), Some(duration))
        } else {
            (
                format!(
                    "limits.{}",
                    serde_json::json!([kind, row.get("group"), row.get("scope")])
                ),
                match row.get("group").and_then(Value::as_str) {
                    Some("weekly") => Some(10080),
                    Some("session") => Some(300),
                    _ => None,
                },
            )
        };
        windows.push(UsageWindow::observed(
            "claude-code",
            key,
            duration,
            row.get("percent").and_then(Value::as_f64),
            row.get("resets_at").and_then(timestamp),
            now,
        ));
    }
    windows
}
pub(super) fn display_rate_event(
    v: &Value,
    now: i64,
    observations: &[QuotaObservation],
) -> Vec<UsageWindow> {
    let Some(windows) = v.get("unifiedWindows").and_then(Value::as_object) else {
        return Vec::new();
    };
    let mut display: Vec<_> = observations
        .iter()
        .map(UsageWindow::from_observation)
        .collect();
    for (name, window) in windows {
        let key = match name.as_str() {
            "five_hour" => "300m",
            "seven_day" => "10080m",
            _ => name,
        };
        if !window.is_object() || display.iter().any(|w| w.window == key) {
            continue;
        }
        display.push(UsageWindow::observed(
            "claude-code",
            key.into(),
            match name.as_str() {
                "five_hour" => Some(300),
                "seven_day" | "seven_day_opus" | "seven_day_sonnet" => Some(10080),
                _ => None,
            },
            window
                .get("utilization")
                .and_then(Value::as_f64)
                .map(|n| n * 100.0),
            window
                .get("resetsAt")
                .and_then(Value::as_i64)
                .and_then(|n| n.checked_mul(1000)),
            now,
        ));
    }
    display
}

pub(super) fn rate_event(account: &str, v: &Value, now: i64) -> Result<ClaudeQuota> {
    let mut result = ClaudeQuota {
        exhaustion_only: v.get("status").and_then(Value::as_str) == Some("rejected"),
        blocked: !matches!(
            v.get("status").and_then(Value::as_str),
            Some("allowed" | "allowed_warning")
        ),
        ..ClaudeQuota::default()
    };
    if result.blocked {
        result.block_reason = Some(format!(
            "a Claude rate limit event reported status {}",
            v.get("status").and_then(Value::as_str).unwrap_or("missing")
        ));
    }
    if !matches!(
        v.get("rateLimitType").and_then(Value::as_str),
        Some("five_hour" | "seven_day")
    ) {
        result.unsupported.push("rateLimitType".into());
    }
    let windows = v
        .get("unifiedWindows")
        .and_then(Value::as_object)
        .context("The combined Claude usage limit event is missing")?;
    for (name, key) in [("five_hour", "300m"), ("seven_day", "10080m")] {
        let w = windows
            .get(name)
            .context("A required usage window is missing from the Claude event")?;
        let used = w
            .get("utilization")
            .and_then(Value::as_f64)
            .filter(|n| (0.0..=1.0).contains(n))
            .context("Invalid Claude event usage unit")?;
        let reset = w
            .get("resetsAt")
            .and_then(Value::as_i64)
            .and_then(|s| s.checked_mul(1000))
            .context("The Claude event reset time is missing")?;
        result
            .observations
            .push(observation(account, key, used * 100.0, reset, now)?);
    }
    result.unsupported.extend(
        windows
            .keys()
            .filter(|k| !matches!(k.as_str(), "five_hour" | "seven_day"))
            .cloned(),
    );
    result.display_windows = Some(display_rate_event(v, now, &result.observations));
    let not_using = v.get("isUsingOverage").and_then(Value::as_bool) == Some(false)
        && v.get("overageInUse")
            .is_none_or(|v| v.as_bool() == Some(false));
    // Ordinary subscription updates can omit the overage configuration. Keep
    // the previous evidence and its original expiry; non-use alone cannot
    // establish that overage is disabled or refresh that authorization.
    if not_using && v.get("overageStatus").is_none() && v.get("overageDisabledReason").is_none() {
        return Ok(result);
    }
    // Out-of-credit and temporary rejections are not proof that overage is off.
    let disabled = v.get("overageStatus").and_then(Value::as_str) == Some("rejected")
        && not_using
        && matches!(
            v.get("overageDisabledReason").and_then(Value::as_str),
            Some("org_level_disabled" | "member_level_disabled" | "overage_not_provisioned")
        );
    if disabled || (!not_using && v.get("isUsingOverage").and_then(Value::as_bool) != Some(true)) {
        result.credits_enabled = Some(false);
    }
    result.overage = Some(OverageEvidence {
        disabled,
        observed_ms: now,
    });
    Ok(result)
}
pub(super) fn usage(session: &str, v: &Value) -> Result<Vec<Usage>> {
    let data = v
        .get("modelUsage")
        .and_then(Value::as_object)
        .context("Per-model Claude usage is missing")?;
    ensure!(data.len() <= 256, "Invalid Claude usage model count");
    data.iter()
        .map(|(model, m)| {
            let num = |key| {
                m.get(key)
                    .and_then(Value::as_i64)
                    .filter(|n| *n >= 0)
                    .with_context(|| format!("Missing Claude token value: {key}"))
            };
            let cached = num("cacheReadInputTokens")?;
            let created = num("cacheCreationInputTokens")?;
            let input = num("inputTokens")?
                .checked_add(cached)
                .and_then(|n| n.checked_add(created))
                .context("Invalid Claude input token value")?;
            let cost = match m.get("costUSD").filter(|v| !v.is_null()) {
                None => None,
                Some(v) => {
                    let n = v
                        .as_f64()
                        .filter(|n| n.is_finite() && *n >= 0.0 && *n < (i64::MAX as f64) / 1e6)
                        .context("Invalid Claude cost estimate")?;
                    Some(Cost {
                        currency: "USD".into(),
                        micros: (n * 1e6).round() as i64,
                        basis: CostBasis::Estimated,
                    })
                }
            };
            Ok(Usage {
                meter: format!("claude:{session}:{model}"),
                model: model.clone(),
                input_tokens: Some(input),
                output_tokens: Some(num("outputTokens")?),
                cached_input_tokens: Some(cached),
                cache_creation_input_tokens: Some(created),
                reasoning_output_tokens: m
                    .get("thinkingTokens")
                    .and_then(Value::as_i64)
                    .filter(|n| *n >= 0),
                cost,
                is_final: false,
            })
        })
        .collect()
}

pub use crate::providers::TurnStatus;
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ClaudeState {
    pub attempt_id: i64,
    pub cli_version: String,
    pub account: String,
    pub session_id: String,
    pub turn_id: Option<String>,
    pub turn_status: Option<TurnStatus>,
    pub turns_started: u64,
    pub quota: ClaudeQuota,
    pub usage: Vec<Usage>,
    pub usage_turn_id: Option<String>,
    pub isolation_verified: bool,
    pub protocol_failed: bool,
    pub external_writers_possible: bool,
    pub queue_cleared: bool,
    #[serde(default)]
    pub native_tools: bool,
    #[serde(default)]
    pub settled_turn: Option<String>,
    /// Terminal turns of this connection whose external-writer receipt waits
    /// for the handoff. Only `confirm_native_stop` clears them.
    #[serde(default)]
    pub deferred_turns: Vec<String>,
    /// Old native attempts did not save transcripts and cannot be resumed.
    #[serde(default)]
    pub session_persisted: bool,
    #[serde(default)]
    pub conversation_usage: Vec<Usage>,
}
#[derive(Clone, Debug)]
pub enum ClaudeEvent {
    Approval(super::ClaudeApproval),
    ApprovalResolved {
        request: super::ClaudeApproval,
        decision: Option<crate::providers::ApprovalDecision>,
    },
    Tool(crate::AgentToolRun),
    SubagentProgress {
        run_id: i64,
        text: String,
    },
    Content(crate::content::ContentEvent),
    /// The completed result body, separate from partial streaming text.
    FinalAnswer {
        text: String,
    },
    Message {
        text: String,
    },
    Quota(ClaudeQuota),
    Usage(Usage),
    Turn {
        id: String,
        status: TurnStatus,
    },
    FileChange {
        paths: Vec<String>,
    },
    RequestDenied {
        method: String,
    },
}
