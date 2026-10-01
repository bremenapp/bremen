use crate::*;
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
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CodexQuota {
    pub observations: Vec<QuotaObservation>,
    pub blocked_products: Vec<String>,
}
impl CodexQuota {
    pub(super) fn authorize(
        &self,
        assignment: &Assignment,
        policy: &Policy,
        now: i64,
    ) -> Result<()> {
        ensure!(
            assignment.model.product == "codex"
                && self
                    .observations
                    .iter()
                    .all(|o| o.bucket.product == "codex")
                && self.blocked_products.iter().all(|p| p == "codex"),
            "unsupported Codex product buckets; model quota mapping is required"
        );
        ensure!(
            !self.blocked_products.contains(&assignment.model.product),
            "Codex provider quota is blocked"
        );
        authorize(policy, assignment, &self.observations, now)?;
        let rule = policy
            .models
            .iter()
            .find(|p| p.model == assignment.model)
            .context("missing model policy")?;
        ensure!(
            self.observations
                .iter()
                .filter(|o| o.bucket.product == assignment.model.product)
                .all(|o| rule
                    .limits
                    .iter()
                    .any(|limit| limit.window == o.bucket.window)),
            "a reported Codex quota window has no configured cap"
        );
        Ok(())
    }

    pub(super) fn update_bucket(&mut self, account: &str, value: &Value, now: i64) -> Result<()> {
        let product = text(value, "limitId")?;
        let (observations, blocked) = bucket(account, product, value, now)?;
        self.observations.retain(|o| o.bucket.product != product);
        self.observations.extend(observations);
        self.blocked_products.retain(|p| p != product);
        if blocked {
            self.blocked_products.push(product.into());
        }
        Ok(())
    }
}

fn bucket(
    account: &str,
    product: &str,
    value: &Value,
    now: i64,
) -> Result<(Vec<QuotaObservation>, bool)> {
    ensure!(
        text(value, "limitId")? == product,
        "Codex quota bucket identity mismatch"
    );
    // Keep unsupported identities even when no windows are reported. Otherwise
    // they disappear from both observations and the admission decision.
    let blocked = product != "codex"
        || !value.get("rateLimitReachedType").is_none_or(Value::is_null)
        || value.get("spendControlReached").and_then(Value::as_bool) == Some(true);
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
        });
    }
    Ok((result, blocked))
}

pub(super) fn account(value: &Value) -> Result<(String, String)> {
    let account = value
        .get("account")
        .context("Codex account is unavailable")?;
    ensure!(
        text(account, "type")? == "chatgpt",
        "Sitta requires managed ChatGPT subscription authentication"
    );
    let id = text(
        value
            .get("workspaceRouting")
            .context("Codex workspace identity is unavailable")?,
        "chatgptAccountId",
    )?;
    Ok((id.into(), text(account, "planType")?.into()))
}

pub(super) fn quota(account: &str, value: &Value, now: i64) -> Result<CodexQuota> {
    ensure!(
        text(value, "accountId")? == account,
        "Codex usage belongs to another account"
    );
    ensure!(
        value.get("ordinaryUsageAllowed").and_then(Value::as_bool) == Some(true),
        "Codex included usage is unavailable or disallowed"
    );
    let mut result = CodexQuota {
        observations: Vec::new(),
        blocked_products: Vec::new(),
    };
    if let Some(buckets) = value.get("rateLimitsByLimitId").filter(|v| !v.is_null()) {
        let buckets = buckets.as_object().context("invalid Codex quota map")?;
        ensure!(!buckets.is_empty(), "Codex quota buckets are unavailable");
        for (product, value) in buckets {
            let (observations, blocked) = bucket(account, product, value, now)?;
            result.observations.extend(observations);
            if blocked {
                result.blocked_products.push(product.clone());
            }
        }
    } else {
        let value = value
            .get("rateLimits")
            .context("Codex quota is unavailable")?;
        let product = text(value, "limitId")?;
        let (observations, blocked) = bucket(account, product, value, now)?;
        result.observations = observations;
        if blocked {
            result.blocked_products.push(product.into());
        }
    }
    Ok(result)
}

pub(super) fn models(value: &Value) -> Result<Vec<CodexModel>> {
    value
        .get("data")
        .and_then(Value::as_array)
        .context("Codex model catalog is unavailable")?
        .iter()
        .filter(|v| v.get("hidden").and_then(Value::as_bool) != Some(true))
        .map(|v| {
            let efforts = v
                .get("supportedReasoningEfforts")
                .and_then(Value::as_array)
                .context("Codex model efforts are unavailable")?
                .iter()
                .map(|e| text(e, "reasoningEffort").map(String::from))
                .collect::<Result<Vec<_>>>()?;
            Ok(CodexModel {
                model: text(v, "model")?.into(),
                efforts,
                default_effort: text(v, "defaultReasoningEffort")?.into(),
            })
        })
        .collect()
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
    })
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TurnStatus {
    Running,
    Completed,
    Interrupted,
    Failed,
}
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
    pub attempt_id: i64,
    pub cli_version: String,
    pub account: String,
    pub thread_id: Option<String>,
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
}

#[derive(Clone, Debug)]
pub enum CodexEvent {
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
    FileChange {
        paths: Vec<String>,
    },
    RequestDenied {
        method: String,
    },
}
