use crate::providers::Provider;
use crate::{Assignment, Billing, ModelId};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bucket {
    pub provider: String,
    pub account: String,
    pub product: String,
    pub window: String,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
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
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct QuotaLimit {
    /// Applied from a task grant; never accepted from settings or model input.
    #[serde(skip)]
    pub continue_until_reset: Option<i64>,
    pub window: String,
    pub max_percent: f64,
    pub max_age_ms: i64,
}

/// Providers report a window's reset to the millisecond and move it slightly
/// between reads of the same window; the next window resets hours later.
const RESET_JITTER_MS: i64 = 60_000;

impl QuotaLimit {
    /// The ceiling for a window that resets at `resets_ms`: 100% when the task
    /// was granted to continue in this window, the configured cap otherwise.
    #[must_use]
    pub fn ceiling(&self, resets_ms: i64) -> f64 {
        match self.continue_until_reset {
            Some(granted) if (granted - resets_ms).abs() <= RESET_JITTER_MS => 100.0,
            _ => self.max_percent,
        }
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ModelPolicy {
    pub model: ModelId,
    pub allow_workspace_write: bool,
    pub limits: Vec<QuotaLimit>,
}
/// Trusted settings for one assignment; model output must not construct this policy.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Policy {
    /// Opt-ins keyed by CLI provider and account identity; absent means false.
    /// They never authorize API-key billing or bypass quota/spending checks.
    #[serde(default)]
    pub account_credits: BTreeMap<Provider, BTreeMap<String, bool>>,
    pub revision: String,
    pub models: Vec<ModelPolicy>,
}

impl Policy {
    /// Preserve caps added by a concurrent metadata read for models still in
    /// these settings. Explicit edits to existing caps take precedence.
    pub fn retain_quota_limits(&mut self, previous: &Self) {
        for rule in &mut self.models {
            if let Some(saved) = previous
                .models
                .iter()
                .find(|saved| saved.model == rule.model)
            {
                for limit in &saved.limits {
                    if !rule
                        .limits
                        .iter()
                        .any(|existing| existing.window == limit.window)
                    {
                        rule.limits.push(limit.clone());
                    }
                }
            }
        }
    }

    #[must_use]
    pub fn has_unconfigured_quota(&self, observations: &[QuotaObservation]) -> bool {
        self.models.iter().any(|rule| {
            observations.iter().any(|observation| {
                let bucket = &observation.bucket;
                bucket.provider == rule.model.provider
                    && bucket.account == rule.model.account
                    && bucket.product == rule.model.product
                    && !rule
                        .limits
                        .iter()
                        .any(|limit| limit.window == bucket.window)
            })
        })
    }

    #[must_use]
    pub fn allows_credits(&self, provider: Provider, account: &str) -> bool {
        !account.is_empty()
            && self
                .account_credits
                .get(&provider)
                .and_then(|accounts| accounts.get(account))
                .copied()
                .unwrap_or(false)
    }
    pub fn set_credits(&mut self, provider: Provider, account: &str, allowed: bool) {
        self.account_credits
            .entry(provider)
            .or_default()
            .insert(account.into(), allowed);
    }
    pub fn remove_credits(&mut self, provider: Provider, account: &str) {
        if let Some(accounts) = self.account_credits.get_mut(&provider) {
            accounts.remove(account);
            if accounts.is_empty() {
                self.account_credits.remove(&provider);
            }
        }
    }
}

/// Admission stopped because a window reached its configured ceiling. The reset
/// time is the provider's observation, not a promise that capacity returns then.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct QuotaLimitReached {
    #[serde(default)]
    pub can_continue: bool,
    pub window: String,
    pub resets_ms: i64,
}
impl std::fmt::Display for QuotaLimitReached {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: quota limit reached", self.window)
    }
}
impl std::error::Error for QuotaLimitReached {}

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
    if let Some(provider) = Provider::for_model(&assignment.model) {
        if provider.properties().credits == crate::providers::CreditRoute::Fast
            && assignment
                .selection
                .as_ref()
                .is_some_and(|s| s.preferences.speed == crate::Speed::Fast)
        {
            ensure!(
                policy.allows_credits(provider, &assignment.model.account),
                "{} Fast requires permission to use additional credits",
                provider.properties().display_name
            );
        }
    }
    ensure!(!assignment.role.trim().is_empty(), "role is required");
    ensure!(
        assignment
            .purpose
            .is_none_or(|purpose| assignment.writes_workspace == (purpose == crate::Purpose::Work)),
        "writes do not match the admitted call purpose"
    );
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
    }
    let mut reached: Option<QuotaLimitReached> = None;
    let mut observed_names = HashSet::new();
    for value in observations {
        let bucket = &value.bucket;
        if bucket.provider != model.provider
            || bucket.account != model.account
            || bucket.product != model.product
        {
            continue;
        }
        ensure!(
            observed_names.insert(&bucket.window),
            "duplicate quota observation"
        );
        let limit = rule
            .limits
            .iter()
            .find(|limit| limit.window == bucket.window)
            .context("The usage policy needs refreshing")?;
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
        let ceiling = limit.ceiling(value.resets_ms);
        if value.used_percent >= ceiling {
            let limit = QuotaLimitReached {
                can_continue: ceiling < 100.0 && value.used_percent < 100.0,
                window: limit.window.clone(),
                resets_ms: value.resets_ms,
            };
            // Validate every window before offering a quota decision. An
            // exhausted window takes precedence over a lower configured cap.
            if reached
                .as_ref()
                .is_none_or(|prior| prior.can_continue && !limit.can_continue)
            {
                reached = Some(limit);
            }
        }
    }
    ensure!(
        !observed_names.is_empty(),
        "quota observations are unavailable"
    );
    if let Some(limit) = reached {
        return Err(limit.into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ExecutionPreferences, ExecutionSelection, Preference};

    #[test]
    fn fast_credit_admission_preserves_each_provider_and_account_boundary() {
        for (provider, requires_credits) in [
            (Provider::Codex, false),
            (Provider::Claude, true),
            (Provider::Antigravity, false),
        ] {
            let (vendor, product) = provider.identity();
            let model = ModelId {
                provider: vendor.into(),
                product: product.into(),
                account: "a".into(),
                model: "m".into(),
            };
            let mut policy = Policy {
                revision: "r".into(),
                account_credits: Default::default(),
                models: vec![ModelPolicy {
                    model: model.clone(),
                    allow_workspace_write: false,
                    limits: vec![QuotaLimit {
                        continue_until_reset: None,
                        window: "window".into(),
                        max_percent: 90.,
                        max_age_ms: 60000,
                    }],
                }],
            };
            let mut assignment = Assignment {
                model: model.clone(),
                role: "work".into(),
                crew: None,
                purpose: None,
                billing: Billing::Subscription,
                writes_workspace: false,
                selection: Some(ExecutionSelection {
                    preferences: ExecutionPreferences {
                        model: Preference::Fixed(model),
                        effort: Preference::Fixed(crate::Effort::ModelDefined),
                        speed: crate::Speed::Fast,
                    },
                    effort: crate::Effort::ModelDefined,
                    reason: "test".into(),
                }),
            };
            let observation = QuotaObservation {
                bucket: Bucket {
                    provider: vendor.into(),
                    product: product.into(),
                    account: "a".into(),
                    window: "window".into(),
                },
                used_percent: 10.,
                observed_ms: 1000,
                resets_ms: 9000,
                window_not_started: false,
            };
            policy.set_credits(provider, "other", true);
            let result = super::authorize(
                &policy,
                &assignment,
                std::slice::from_ref(&observation),
                2000,
            );
            assert_eq!(result.is_err(), requires_credits);
            if requires_credits {
                assert_eq!(
                    result.unwrap_err().to_string(),
                    "Claude Fast requires permission to use additional credits"
                );
            }
            policy.set_credits(provider, "a", true);
            assert!(super::authorize(
                &policy,
                &assignment,
                std::slice::from_ref(&observation),
                2000
            )
            .is_ok());
            policy.set_credits(provider, "a", false);
            assignment.selection.as_mut().unwrap().preferences.speed = crate::Speed::Standard;
            assert!(super::authorize(&policy, &assignment, &[observation], 2000).is_ok());
        }
    }

    #[test]
    fn a_reached_ceiling_reports_its_window_and_reset() {
        let model = ModelId {
            provider: "p".into(),
            account: "a".into(),
            product: "s".into(),
            model: "m".into(),
        };
        let policy = Policy {
            account_credits: Default::default(),
            revision: "r".into(),
            models: vec![ModelPolicy {
                model: model.clone(),
                allow_workspace_write: true,
                limits: vec![QuotaLimit {
                    continue_until_reset: None,
                    window: "five_hour".into(),
                    max_percent: 90.0,
                    max_age_ms: 60_000,
                }],
            }],
        };
        let assignment = Assignment {
            purpose: None,
            role: "work".into(),
            crew: None,
            model: model.clone(),
            selection: Some(ExecutionSelection {
                preferences: ExecutionPreferences {
                    speed: Default::default(),
                    model: Preference::Fixed(model),
                    effort: Preference::Fixed(crate::Effort::ModelDefined),
                },
                effort: crate::Effort::ModelDefined,
                reason: "test".into(),
            }),
            billing: Billing::Subscription,
            writes_workspace: false,
        };
        let observation = QuotaObservation {
            bucket: Bucket {
                provider: "p".into(),
                account: "a".into(),
                product: "s".into(),
                window: "five_hour".into(),
            },
            used_percent: 95.0,
            observed_ms: 1_000,
            resets_ms: 9_000,
            window_not_started: false,
        };
        let error = super::authorize(
            &policy,
            &assignment,
            std::slice::from_ref(&observation),
            2_000,
        )
        .unwrap_err();
        assert_eq!(
            error.downcast_ref::<QuotaLimitReached>(),
            Some(&QuotaLimitReached {
                can_continue: true,
                window: "five_hour".into(),
                resets_ms: 9_000
            })
        );
        assert_eq!(error.to_string(), "five_hour: quota limit reached");
        let mut no_cap = policy.clone();
        no_cap.models[0].limits[0].max_percent = 100.0;
        assert!(super::authorize(
            &no_cap,
            &assignment,
            std::slice::from_ref(&observation),
            2_000
        )
        .is_ok());
        let mut full = observation.clone();
        full.used_percent = 100.0;
        assert!(
            !super::authorize(&no_cap, &assignment, &[full], 2_000)
                .unwrap_err()
                .downcast_ref::<QuotaLimitReached>()
                .unwrap()
                .can_continue
        );
        let mut stale = observation.clone();
        stale.observed_ms = -1;
        assert!(super::authorize(&no_cap, &assignment, &[stale], 2_000).is_err());
        assert!(super::authorize(&no_cap, &assignment, &[], 2_000).is_err());
        let mut api = assignment.clone();
        api.billing = Billing::Api;
        assert!(
            super::authorize(&no_cap, &api, std::slice::from_ref(&observation), 2_000).is_err()
        );
        let mut next_window = observation.clone();
        next_window.resets_ms += 1;
        assert!(super::authorize(&no_cap, &assignment, &[next_window], 2_000).is_ok());
        let mut granted = policy.clone();
        granted.models[0].limits[0].continue_until_reset = Some(9_000);
        assert!(super::authorize(
            &granted,
            &assignment,
            std::slice::from_ref(&observation),
            2_000
        )
        .is_ok());
        let mut full = observation.clone();
        full.used_percent = 100.0;
        let error = super::authorize(&granted, &assignment, &[full], 2_000).unwrap_err();
        assert!(
            !error
                .downcast_ref::<QuotaLimitReached>()
                .unwrap()
                .can_continue
        );
        // A read that moves the same reset by under a second keeps the grant;
        // the next window does not inherit it.
        let mut jitter = observation.clone();
        jitter.resets_ms = 9_000 + 582;
        assert!(super::authorize(&granted, &assignment, &[jitter], 2_000).is_ok());
        let mut reset = observation.clone();
        reset.resets_ms = 9_000 + 18_000_000;
        assert!(super::authorize(&granted, &assignment, &[reset], 2_000).is_err());
        let mut weekly = observation.clone();
        weekly.bucket.window = "weekly".into();
        let mut weekly_limit = policy.models[0].limits[0].clone();
        weekly_limit.window = "weekly".into();
        granted.models[0].limits.push(weekly_limit);
        let error = super::authorize(
            &granted,
            &assignment,
            &[observation.clone(), weekly.clone()],
            2_000,
        )
        .unwrap_err();
        assert_eq!(
            error.downcast_ref::<QuotaLimitReached>().unwrap().window,
            "weekly"
        );
        let mut exhausted = observation.clone();
        exhausted.used_percent = 100.0;
        // An earlier exhausted window cannot mask invalid later evidence.
        let mut expired = weekly.clone();
        expired.resets_ms = 2_000;
        let error =
            super::authorize(&granted, &assignment, &[exhausted, expired], 2_000).unwrap_err();
        assert!(!error.is::<QuotaLimitReached>());
        // A later full window cannot offer continuation of an earlier soft cap.
        granted.models[0].limits[0].continue_until_reset = None;
        weekly.used_percent = 100.0;
        let error =
            super::authorize(&granted, &assignment, &[observation, weekly], 2_000).unwrap_err();
        let limit = error.downcast_ref::<QuotaLimitReached>().unwrap();
        assert_eq!(limit.window, "weekly");
        assert!(!limit.can_continue);
        // Runtime exceptions cannot be imported from settings or serialized as global caps.
        let saved = serde_json::to_value(&granted).unwrap();
        assert_eq!(saved["models"][0]["limits"][0]["max_percent"], 90.0);
        assert!(saved["models"][0]["limits"][0]
            .get("continue_until_reset")
            .is_none());
    }
}
