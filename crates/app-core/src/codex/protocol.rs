//! Codex app-server replies: account, models, quota buckets, usage and the
//! saved thread state. A bucket's `primary` and `secondary` durations are its
//! real limit windows. Admission also needs the account's ordinary-usage
//! allowance, only `codex` product buckets, and no explicit block.
use crate::policy;
use crate::{
    Assignment, Bucket, NativePlanStatus, NativePlanStep, Policy, QuotaLimitReached,
    QuotaObservation, Usage, UsageWindow,
};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;

pub(super) fn text<'a>(value: &'a Value, field: &str) -> Result<&'a str> {
    value
        .get(field)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .with_context(|| format!("Codex field {field} is unavailable"))
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CodexModel {
    pub model: String,
    pub efforts: Vec<String>,
    pub default_effort: String,
    #[serde(default)]
    pub service_tiers: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct CodexQuota {
    #[serde(default)]
    pub plan: Option<String>,
    #[serde(default)]
    pub display_windows: Option<Vec<UsageWindow>>,
    pub observations: Vec<QuotaObservation>,
    /// Account-wide permission; bucket events cannot grant or restore it.
    #[serde(default)]
    pub ordinary_usage_allowed: Option<bool>,
    /// Explicit account-scoped credits and spend-control evidence from the CLI.
    #[serde(default)]
    pub credits_available: Option<bool>,
    #[serde(default)]
    pub credits_observed_ms: Option<i64>,
    pub blocked_products: Vec<String>,
    /// Only ordinary quota exhaustion; absent in historical rejection records.
    #[serde(default)]
    pub exhausted_products: Vec<String>,
    /// Fixed expiry for rejection evidence; absent expiry stays blocked.
    #[serde(default)]
    pub rejection_expires_ms: Option<i64>,
}
impl CodexQuota {
    /// Refresh expired observations even above a cap, unless the provider reports a denial.
    pub(super) fn refresh_required(&self, a: &Assignment, p: &Policy, now: i64) -> bool {
        if self.ordinary_usage_allowed != Some(true) || !self.blocked_products.is_empty() {
            return false;
        }
        let Some(rule) = p.models.iter().find(|m| m.model == a.model) else {
            return false;
        };
        let mut stale = false;
        for observation in &self.observations {
            let bucket = &observation.bucket;
            if bucket.provider != a.model.provider
                || bucket.account != a.model.account
                || bucket.product != a.model.product
            {
                continue;
            }
            let max_age_ms = rule
                .limits
                .iter()
                .find(|limit| limit.window == bucket.window)
                .map_or(policy::DEFAULT_QUOTA_MAX_AGE_MS, |limit| limit.max_age_ms);
            stale |= (observation.observed_ms >= 0
                && observation.observed_ms <= now
                && now - observation.observed_ms > max_age_ms)
                || (observation.resets_ms > 0 && observation.resets_ms <= now);
        }
        stale
    }

    /// Check billing and mapping evidence, then every reported quota window.
    pub fn authorize(&self, assignment: &Assignment, policy: &Policy, now: i64) -> Result<()> {
        self.check_usage()?;
        ensure!(
            assignment.model.product == "codex"
                && self
                    .observations
                    .iter()
                    .all(|o| o.bucket.product == "codex")
                && self.blocked_products.iter().all(|p| p == "codex"),
            "unsupported Codex product buckets; model quota mapping is required"
        );
        if self.ordinary_usage_allowed != Some(true)
            || assignment.selection.as_ref().is_some_and(|selection| {
                !super::included_speed(
                    selection.preferences.speed,
                    self.plan.as_deref().unwrap_or(""),
                    self.ordinary_usage_allowed,
                )
            })
        {
            anyhow::bail!("The selected Codex speed is not included in this plan; Bremen 0.1 does not use additional credits");
        }
        let blocked = self.blocked_products.contains(&assignment.model.product);
        ensure!(
            !blocked || self.exhausted_products.contains(&assignment.model.product),
            "Codex provider quota is blocked"
        );
        let admission = policy::authorize(policy, assignment, &self.observations, now);
        if blocked {
            // The provider rejection remains a denial. Only a fully validated
            // exhausted window can expose wait/switch/stop to the user.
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
            ensure!(exhausted, "Codex provider quota is blocked");
        }
        admission?;
        Ok(())
    }

    pub(super) fn credits_ready(&self) -> bool {
        self.credits_available == Some(true) && self.plan.as_deref().is_some_and(super::credit_plan)
    }

    /// Bremen runs on included usage only, never additional credits.
    pub(super) fn check_usage(&self) -> Result<()> {
        match self.ordinary_usage_allowed {
            Some(true) => Ok(()),
            // The window that ran out, so a stopped task waits for its reset.
            Some(false) => Err(self
                .observations
                .iter()
                .filter(|o| o.used_percent >= 100.0 && o.resets_ms > 0)
                .max_by_key(|o| o.resets_ms)
                .map_or_else(
                    || crate::providers::Refusal::UsageLimit.into(),
                    |o| {
                        crate::providers::compatibility::UsageExhausted {
                            window: o.bucket.window.clone(),
                            resets_ms: o.resets_ms,
                        }
                        .into()
                    },
                )),
            // Null means the backend gave no answer; an older CLI omits it.
            None => anyhow::bail!("Could not verify included Codex usage"),
        }
    }

    fn block(&mut self, product: &str, expiry: Option<i64>) {
        self.exhausted_products.retain(|p| p != product);
        self.block_with_expiry(product, expiry);
    }

    fn exhaust(&mut self, product: &str, expiry: Option<i64>) {
        if !self.blocked_products.iter().any(|p| p == product) {
            self.exhausted_products.push(product.into());
        }
        self.block_with_expiry(product, expiry);
    }

    fn block_with_expiry(&mut self, product: &str, expiry: Option<i64>) {
        self.rejection_expires_ms = if self.blocked_products.is_empty() {
            expiry
        } else {
            match (self.rejection_expires_ms, expiry) {
                (Some(a), Some(b)) => Some(a.max(b)),
                _ => None,
            }
        };
        if !self.blocked_products.iter().any(|p| p == product) {
            self.blocked_products.push(product.into());
        }
    }

    /// The latest read is the account's usage. A bucket the read leaves out
    /// keeps its last value until it resets. The only thing carried across
    /// reads is an exhaustion Codex reported: it holds until its reset, so a
    /// cached read cannot restart work Codex just refused, unless the read
    /// shows that window replaced by a new one below its limit.
    pub(super) fn merge(mut self, previous: Option<Self>, now: i64) -> Self {
        if let Some(mut old) = previous {
            if self.plan.is_none() {
                self.plan = old.plan.clone();
            }
            let windows = self.display_windows.take().unwrap_or_else(|| {
                self.observations
                    .iter()
                    .map(UsageWindow::from_observation)
                    .collect()
            });
            self.display_windows = old.display_windows.take();
            self.replace_display_windows(windows, &old.observations);
            if let Some(expires) = old.rejection_expires_ms.filter(|end| *end > now) {
                let blocked_products = old
                    .exhausted_products
                    .iter()
                    .filter(|p| old.blocked_products.contains(p));
                for product in blocked_products {
                    if self.blocked_products.contains(product) {
                        continue;
                    }
                    let full: Vec<_> = old
                        .observations
                        .iter()
                        .filter(|o| &o.bucket.product == product && o.used_percent == 100.0)
                        .collect();
                    // Each spent window holds until it resets or this read shows
                    // a new window in its place below the limit.
                    let spent: Vec<_> = full
                        .iter()
                        .filter(|exhausted| {
                            exhausted.resets_ms > now
                                && !self.observations.iter().any(|o| {
                                    o.bucket == exhausted.bucket
                                        && o.resets_ms.abs_diff(exhausted.resets_ms) > 1000
                                        && o.used_percent < 100.0
                                })
                        })
                        .map(|o| (*o).clone())
                        .collect();
                    if !full.is_empty() && spent.is_empty() {
                        continue;
                    }
                    let until = spent.iter().map(|o| o.resets_ms).max().unwrap_or(expires);
                    self.exhaust(product, Some(until));
                    // This read saw the same window, so the refusal is current.
                    for mut exhausted in spent {
                        if let Some(seen) = self
                            .observations
                            .iter()
                            .find(|o| o.bucket == exhausted.bucket)
                        {
                            exhausted.observed_ms = seen.observed_ms;
                        }
                        self.observations.retain(|o| o.bucket != exhausted.bucket);
                        self.observations.push(exhausted);
                    }
                }
            }
            let unexpired_observations = old.observations.into_iter().filter(|o| o.resets_ms > now);
            for missing in unexpired_observations {
                if !self.observations.iter().any(|o| o.bucket == missing.bucket) {
                    self.observations.push(missing);
                }
            }
        }
        self
    }

    /// Refresh display facts without granting or changing execution authority.
    pub(super) fn update_display(&mut self, windows: Vec<UsageWindow>) {
        if self.display_windows.is_none() {
            self.display_windows = Some(
                self.observations
                    .iter()
                    .map(UsageWindow::from_observation)
                    .collect(),
            );
        }
        self.replace_display_windows(windows, &[]);
    }

    fn replace_display_windows(
        &mut self,
        windows: Vec<UsageWindow>,
        previous: &[QuotaObservation],
    ) {
        let mut old = self
            .display_windows
            .take()
            .unwrap_or_else(|| previous.iter().map(UsageWindow::from_observation).collect());
        // Older snapshots used duration as identity. Reconcile only when the
        // new row supplies the same duration; a missing duration proves no match.
        for saved in &mut old {
            if saved
                .duration_minutes
                .is_some_and(|minutes| saved.window == format!("{minutes}m"))
            {
                let mut matches = windows.iter().filter(|w| {
                    w.product == saved.product && w.duration_minutes == saved.duration_minutes
                });
                if let (Some(current), None) = (matches.next(), matches.next()) {
                    saved.window = current.window.clone();
                }
            }
        }
        self.display_windows = Some(windows);
        crate::presentation::merge_display_windows(&mut self.display_windows, &[], Some(old), &[]);
    }

    pub(super) fn update_bucket(&mut self, account: &str, value: &Value, now: i64) -> Result<()> {
        let product = text(value, "limitId")?;
        let (observations, blocked, exhausted) = bucket(account, product, value, now)?;
        let mut next = Self {
            plan: value
                .get("planType")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .or_else(|| self.plan.clone()),
            display_windows: Some(display_bucket(value, now)),
            observations,
            ordinary_usage_allowed: self.ordinary_usage_allowed,
            // Only the Codex bucket can revoke its credits. No bucket event can
            // grant credits or renew account evidence.
            credits_available: if product != "codex" || credits(value) == Some(true) {
                self.credits_available
            } else {
                credits(value)
            },
            credits_observed_ms: self.credits_observed_ms,
            blocked_products: Vec::new(),
            exhausted_products: Vec::new(),
            rejection_expires_ms: None,
        };
        if blocked {
            let expiry = rejection_expiry(&next.observations, exhausted);
            if exhausted {
                next.exhaust(product, expiry);
            } else {
                next.block(product, expiry);
            }
        }
        *self = next.merge(Some(self.clone()), now);
        Ok(())
    }
}

fn credits(bucket: &Value) -> Option<bool> {
    let credit = bucket.get("credits")?;
    let available = credit.get("hasCredits")?.as_bool()?;
    let unlimited = credit.get("unlimited")?.as_bool()?;
    let spending_blocked = bucket.get("spendControlReached")?.as_bool()?;
    // An unlimited/usage-based billing path is not evidence of purchased
    // subscription credits. This observation never authorizes spending outside the plan.
    Some(available && !unlimited && !spending_blocked)
}

fn rejection_expiry(observations: &[QuotaObservation], exhausted: bool) -> Option<i64> {
    // A known exhausted window expires independently of other active windows.
    // A reported exhaustion without a full window waits for the longest one.
    exhausted
        .then(|| {
            observations
                .iter()
                .filter(|o| o.used_percent == 100.0 && o.resets_ms > o.observed_ms)
                .map(|o| o.resets_ms)
                .max()
        })
        .flatten()
        .or_else(|| observations.iter().map(|o| o.resets_ms).max())
}

fn bucket(
    account: &str,
    product: &str,
    value: &Value,
    now: i64,
) -> Result<(Vec<QuotaObservation>, bool, bool)> {
    ensure!(
        text(value, "limitId")? == product,
        "Codex quota bucket identity mismatch"
    );
    // Keep unsupported identities even when no windows are reported. Otherwise
    // they disappear from both observations and the admission decision.
    let blocked = product != "codex"
        || !value.get("rateLimitReachedType").is_none_or(Value::is_null)
        || value.get("spendControlReached").and_then(Value::as_bool) == Some(true);
    let exhausted = product == "codex"
        && value.get("rateLimitReachedType").and_then(Value::as_str) == Some("rate_limit_reached")
        && value
            .get("spendControlReached")
            .is_none_or(|v| v.is_null() || v.as_bool() == Some(false));
    let mut result = Vec::new();
    let mut windows = HashSet::new();
    for slot in ["primary", "secondary"] {
        let Some(window) = value.get(slot).filter(|v| !v.is_null()) else {
            continue;
        };
        let minutes = window
            .get("windowDurationMins")
            .and_then(Value::as_i64)
            .filter(|n| *n > 0)
            .context("Codex quota duration is unavailable")?;
        ensure!(windows.insert(minutes), "duplicate Codex quota duration");
        let used = window
            .get("usedPercent")
            .and_then(Value::as_f64)
            .filter(|n| n.is_finite() && (0.0..=100.0).contains(n))
            .context("Codex quota percentage is unavailable")?;
        let reset = window
            .get("resetsAt")
            .and_then(Value::as_i64)
            .and_then(|n| n.checked_mul(1000))
            .context("Codex quota reset is unavailable")?;
        result.push(QuotaObservation {
            bucket: Bucket {
                provider: "openai".into(),
                account: account.into(),
                product: product.into(),
                window: format!("{minutes}m"),
            },
            used_percent: used,
            observed_ms: now,
            resets_ms: reset,
            window_not_started: false,
        });
    }
    Ok((result, blocked, exhausted))
}

pub(super) fn account(value: &Value) -> Result<(String, String)> {
    let account = value
        .get("account")
        .filter(|value| !value.is_null())
        .ok_or(crate::LeadStopReason::SignedOut)?;
    // An API key or Amazon Bedrock reports its own account type.
    if text(account, "type")? != "chatgpt" {
        return Err(crate::providers::Refusal::SignInMethod.into());
    }
    let id = text(
        value
            .get("workspaceRouting")
            .context("Codex workspace identity is unavailable")?,
        "chatgptAccountId",
    )?;
    Ok((id.into(), text(account, "planType")?.into()))
}

pub(super) fn stop_reason(error: &Value) -> crate::LeadStopReason {
    use crate::LeadStopReason;
    let info = &error["codexErrorInfo"];
    if info.as_str() == Some("unauthorized") {
        return LeadStopReason::SignedOut;
    }
    for key in [
        "httpConnectionFailed",
        "responseStreamConnectionFailed",
        "responseStreamDisconnected",
    ] {
        if let Some(info) = info.get(key) {
            return match info["httpStatusCode"].as_u64() {
                Some(401) => LeadStopReason::SignedOut,
                Some(400..=499) => LeadStopReason::Other,
                _ => LeadStopReason::Disconnected,
            };
        }
    }
    LeadStopReason::Other
}

pub(super) fn quota(account: &str, value: &Value, now: i64) -> Result<CodexQuota> {
    ensure!(
        text(value, "accountId")? == account,
        crate::providers::compatibility::AccountChanged(crate::providers::Provider::Codex)
    );
    let mut result = CodexQuota {
        plan: value
            .pointer("/rateLimits/planType")
            .and_then(Value::as_str)
            .filter(|plan| !plan.is_empty() && *plan != "unknown")
            .map(str::to_owned),
        display_windows: None,
        observations: Vec::new(),
        ordinary_usage_allowed: value.get("ordinaryUsageAllowed").and_then(Value::as_bool),
        credits_available: credits(
            value
                .pointer("/rateLimitsByLimitId/codex")
                .unwrap_or(&value["rateLimits"]),
        ),
        credits_observed_ms: Some(now),
        blocked_products: Vec::new(),
        exhausted_products: Vec::new(),
        rejection_expires_ms: None,
    };
    if let Some(buckets) = value.get("rateLimitsByLimitId").filter(|v| !v.is_null()) {
        let buckets = buckets.as_object().context("invalid Codex quota map")?;
        ensure!(!buckets.is_empty(), "Codex quota buckets are unavailable");
        for (product, value) in buckets {
            let (observations, blocked, exhausted) = bucket(account, product, value, now)?;
            if blocked {
                let expiry = rejection_expiry(&observations, exhausted);
                if exhausted {
                    result.exhaust(product, expiry);
                } else {
                    result.block(product, expiry);
                }
            }
            result.observations.extend(observations);
        }
    } else {
        let value = value
            .get("rateLimits")
            .context("Codex quota is unavailable")?;
        let product = text(value, "limitId")?;
        let (observations, blocked, exhausted) = bucket(account, product, value, now)?;
        result.observations = observations;
        if blocked {
            let expiry = rejection_expiry(&result.observations, exhausted);
            if exhausted {
                result.exhaust(product, expiry);
            } else {
                result.block(product, expiry);
            }
        }
    }
    result.display_windows = Some(display_quota(account, value, now));
    Ok(result)
}

/// Independently collect nullable display fields from the same provider reply.
/// Account and bucket identity still have to match before attributing usage.
pub(super) fn display_quota(account: &str, value: &Value, now: i64) -> Vec<UsageWindow> {
    if value.get("accountId").and_then(Value::as_str) != Some(account) {
        return Vec::new();
    }
    if let Some(buckets) = value.get("rateLimitsByLimitId").filter(|v| !v.is_null()) {
        buckets
            .as_object()
            .into_iter()
            .flatten()
            .filter(|(product, bucket)| {
                bucket.get("limitId").and_then(Value::as_str) == Some(product.as_str())
            })
            .flat_map(|(_, bucket)| display_bucket(bucket, now))
            .collect()
    } else {
        value
            .get("rateLimits")
            .map(|bucket| display_bucket(bucket, now))
            .unwrap_or_default()
    }
}

pub(super) fn display_bucket(value: &Value, now: i64) -> Vec<UsageWindow> {
    let Some(product) = value
        .get("limitId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    else {
        return Vec::new();
    };
    ["primary", "secondary"]
        .into_iter()
        .filter_map(|slot| {
            let window = value.get(slot)?.as_object()?;
            Some(UsageWindow::observed(
                product,
                slot.into(),
                window
                    .get("windowDurationMins")
                    .and_then(Value::as_i64)
                    .filter(|n| *n > 0),
                window.get("usedPercent").and_then(Value::as_f64),
                window
                    .get("resetsAt")
                    .and_then(Value::as_i64)
                    .and_then(|n| n.checked_mul(1000)),
                now,
            ))
        })
        .collect()
}

pub(super) fn models(
    value: &Value,
) -> Result<(Vec<CodexModel>, crate::providers::ModelCatalogDiagnostics)> {
    use crate::providers::catalog::valid_model_token;
    use crate::providers::{ModelExclusionReason as Reason, Provider};
    let items = value
        .get("data")
        .and_then(Value::as_array)
        .context("Codex model catalog is unavailable")?;
    ensure!(items.len() <= 10_000, "Codex model catalog is too large");
    let mut report = Provider::Codex.model_catalog();
    report.observed = true;
    let mut models = Vec::new();
    for v in items {
        let id = v.get("model").and_then(Value::as_str);
        if v.get("hidden").and_then(Value::as_bool) == Some(true) {
            report.exclude(id, Reason::HiddenByCli);
            continue;
        }
        let parsed = (|| -> Result<CodexModel> {
            let model = text(v, "model")?;
            ensure!(valid_model_token(model), "Invalid Codex model ID");
            ensure!(
                v.get("hidden").is_none_or(Value::is_boolean),
                "Invalid Codex model visibility"
            );
            let efforts = v
                .get("supportedReasoningEfforts")
                .and_then(Value::as_array)
                .context("Codex model efforts are unavailable")?
                .iter()
                .map(|e| text(e, "reasoningEffort").map(String::from))
                .collect::<Result<Vec<_>>>()?;
            let default_effort = text(v, "defaultReasoningEffort")?.to_owned();
            ensure!(
                !efforts.is_empty()
                    && efforts.iter().all(|s| !s.trim().is_empty())
                    && efforts
                        .iter()
                        .collect::<std::collections::BTreeSet<_>>()
                        .len()
                        == efforts.len()
                    && efforts.contains(&default_effort),
                "Invalid Codex model efforts"
            );
            let mut service_tiers: Vec<String> = v
                .get("serviceTiers")
                .and_then(Value::as_array)
                .map(|tiers| {
                    tiers
                        .iter()
                        .filter_map(|t| t.get("id").and_then(Value::as_str).map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default();
            // Catalog pages can reorder tiers without changing capability.
            service_tiers.sort_unstable();
            service_tiers.dedup();
            Ok(CodexModel {
                model: model.into(),
                efforts,
                default_effort,
                service_tiers,
            })
        })();
        match parsed {
            Ok(model) => models.push(model),
            Err(_) => report.exclude(id, Reason::InvalidMetadata),
        }
    }
    Ok((models, report))
}

pub(super) fn usage(thread: &str, model: &str, value: &Value) -> Result<Usage> {
    let total = value
        .get("total")
        .context("Codex cumulative usage is unavailable")?;
    let number = |key| -> Result<Option<i64>> {
        match total.get(key).filter(|v| !v.is_null()) {
            None => Ok(None),
            Some(v) => Ok(Some(
                v.as_i64()
                    .filter(|n| *n >= 0)
                    .context("invalid Codex token count")?,
            )),
        }
    };
    Ok(Usage {
        meter: format!("codex:{thread}"),
        model: model.into(),
        input_tokens: number("inputTokens")?,
        output_tokens: number("outputTokens")?,
        cached_input_tokens: number("cachedInputTokens")?,
        cache_creation_input_tokens: None,
        reasoning_output_tokens: number("reasoningOutputTokens")?,
        cost: None,
        is_final: false,
        context_tokens: value
            .pointer("/last/inputTokens")
            .and_then(Value::as_i64)
            .filter(|n| *n > 0),
        context_window: value
            .get("modelContextWindow")
            .and_then(Value::as_i64)
            .filter(|n| *n > 0),
    })
}

pub use crate::providers::TurnStatus;
pub(super) fn turn_status(value: &str) -> Result<TurnStatus> {
    Ok(match value {
        "inProgress" => TurnStatus::Running,
        "completed" => TurnStatus::Completed,
        "interrupted" => TurnStatus::Interrupted,
        "failed" => TurnStatus::Failed,
        _ => anyhow::bail!("unsupported Codex turn status"),
    })
}

/// Small durable provider state; credentials, raw prompts and output streams are excluded.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CodexState {
    /// The verified thread working directory stays fixed when its task moves.
    #[serde(default)]
    pub(crate) workspace: Option<std::path::PathBuf>,
    pub attempt_id: i64,
    pub cli_version: String,
    pub account: String,
    pub thread_id: Option<String>,
    /// The source tag was echoed. The historical field name does not mean the
    /// desktop hides this thread; missing metadata never prevents resumption.
    #[serde(default)]
    pub hidden_thread: bool,
    #[serde(default)]
    pub(crate) storage: Option<super::cleanup::Storage>,
    #[serde(default)]
    pub(crate) conversation_deleted: bool,
    pub turn_id: Option<String>,
    pub turn_status: Option<TurnStatus>,
    pub plan: Vec<(String, String)>,
    pub usage: Option<Usage>,
    pub usage_turn_id: Option<String>,
    pub quota: CodexQuota,
    pub protocol_failed: bool,
    pub external_writers_possible: bool,
    pub background_cleaned: bool,
    pub turns_started: u64,
    pub isolation_verified: bool,
    /// A terminal turn with idle thread, empty background terminals and fresh
    /// host evidence for writers outside the supervised process group.
    #[serde(default)]
    pub settled_turn: Option<String>,
    /// Terminal turns of this connection whose external-writer receipt waits
    /// for the handoff. Only `confirm_native_stop` clears them.
    #[serde(default)]
    pub deferred_turns: Vec<String>,
    #[serde(default)]
    pub resumed: bool,
    #[serde(default)]
    pub usage_baseline: Option<Usage>,
    #[serde(default)]
    pub conversation_usage: Option<Usage>,
}

#[derive(Clone, Debug)]
pub enum CodexEvent {
    Content(crate::content::ContentEvent),
    /// Provider-published summary text, not a complete internal reasoning trace.
    ReasoningSummaryDelta {
        item_id: String,
        summary_index: i64,
        text: String,
    },
    CommandOutputDelta {
        item_id: String,
        text: String,
    },
    Approval(super::native::CodexApproval),
    /// The provider resolved this request elsewhere; its decision is not reported.
    ApprovalRevoked(super::native::CodexApproval),
    ApprovalResolved {
        request: super::native::CodexApproval,
        decision: crate::providers::ApprovalDecision,
        /// The chosen option in past tense, when the app sent that option.
        choice: Option<&'static str>,
        /// The answers sent to a question, when the app sent the user's own.
        answers: Option<serde_json::Value>,
    },
    Tool(crate::AgentToolRun),
    Message {
        item_id: String,
        text: String,
        complete: bool,
        final_answer: bool,
    },
    Plan(Vec<(String, String)>),
    Usage(Usage),
    Quota(CodexQuota),
    Turn {
        id: String,
        status: TurnStatus,
    },
    RequestDenied {
        method: String,
    },
}

pub(crate) fn native_plan_step(step: &str, status: &str) -> Result<NativePlanStep> {
    ensure!(step.len() <= 4096, "Codex plan step exceeds size limit");
    let status = match status {
        "pending" => NativePlanStatus::Pending,
        "inProgress" | "in_progress" => NativePlanStatus::InProgress,
        "completed" => NativePlanStatus::Completed,
        _ => anyhow::bail!("unknown Codex plan status"),
    };
    Ok(NativePlanStep {
        step: step.into(),
        status,
    })
}

#[cfg(test)]
mod usage_tests {
    use serde_json::json;

    #[test]
    fn usage_keeps_the_latest_prompt_and_the_context_window() {
        let total = json!({"inputTokens":4130111,"cachedInputTokens":4039296,"outputTokens":12908,"reasoningOutputTokens":4857});
        let usage = super::usage(
            "t",
            "m",
            &json!({"total":total,"last":{"inputTokens":94505},"modelContextWindow":475000}),
        )
        .unwrap();
        assert_eq!(
            (usage.context_tokens, usage.context_window),
            (Some(94505), Some(475000))
        );
        assert_eq!(usage.input_tokens, Some(4130111));
        let bare = super::usage("t", "m", &json!({"total":total,"last":{}})).unwrap();
        assert_eq!((bare.context_tokens, bare.context_window), (None, None));
    }
}
