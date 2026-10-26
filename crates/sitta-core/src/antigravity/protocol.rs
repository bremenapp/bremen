use crate::policy;
use crate::{Assignment, Bucket, Policy, QuotaObservation, Usage, UsageWindow};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use time::format_description::well_known::Rfc3339;
use time::OffsetDateTime;

pub(super) fn text<'a>(v: &'a Value, field: &str) -> Result<&'a str> {
    v.get(field)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .with_context(|| format!("Missing Antigravity field: {field}"))
}
pub(super) fn diagnostic(line: &[u8]) -> Result<Option<Value>> {
    let line = std::str::from_utf8(line)
        .map_err(|_| anyhow::anyhow!("Invalid Antigravity diagnostic encoding"))?;
    let Some((prefix, rest)) = line.split_once(" server_oauth.go:") else {
        return Ok(None);
    };
    // Source line numbers move between builds; authentication fields carry the
    // evidence. Do not accept a different diagnostic or weaken consumer checks.
    let Some((source_line, identity)) = rest.split_once("] applyAuthResult: email=") else {
        return Ok(None);
    };
    ensure!(
        !source_line.is_empty() && source_line.bytes().all(|b| b.is_ascii_digit()),
        "The Antigravity authentication diagnostic location is invalid"
    );
    let fields: Vec<_> = prefix.split_whitespace().collect();
    ensure!(
        fields.len() == 3
            && fields[0].starts_with('I')
            && fields[0][1..].bytes().all(|c| c.is_ascii_digit())
            && fields[1]
                .bytes()
                .all(|c| c.is_ascii_digit() || b":.".contains(&c))
            && fields[2].parse::<u64>().is_ok(),
        "The Antigravity authentication diagnostic format changed"
    );
    let email = identity
        .strip_suffix(", authMethod=consumer, quotaProject=")
        .context("Sign in with a personal Antigravity subscription")?;
    ensure!(
        email.len() <= 320
            && email.contains('@')
            && email.bytes().all(|c| c.is_ascii_graphic() && c != b','),
        "Could not verify the Antigravity account identity"
    );
    let account = format!(
        "{:x}",
        Sha256::digest(format!(
            "gemini-antigravity-account-v1:{}",
            email.to_ascii_lowercase()
        ))
    );
    Ok(Some(json!({"event":"sitta_account","account":account})))
}
pub(super) fn same_account(account: &mut Option<String>, v: &Value) -> Result<()> {
    let next = text(v, "account")?;
    ensure!(
        account.as_deref().is_none_or(|old| old == next),
        "The signed-in Antigravity account changed"
    );
    *account = Some(next.into());
    Ok(())
}
#[cfg(test)]
pub(super) fn settings(v: &Value, native: bool) -> Result<()> {
    settings_with_credits(v, native, false)
}
pub(super) fn settings_with_credits(v: &Value, native: bool, allow_credits: bool) -> Result<()> {
    if native {
        let c = &v["config"];
        ensure!(
            c["useG1Credits"].as_bool() == Some(allow_credits)
                && c["modelProvider"].as_str().is_some_and(str::is_empty)
                && c["gcp"].is_null(),
            "Antigravity did not apply subscription billing settings"
        );
        // Only a policy outside the profile keeps it on; commands would all fail.
        ensure!(
            c["enableTerminalSandbox"].as_bool() != Some(true),
            "Antigravity's terminal sandbox is still on and cannot run inside Bremen's sandbox"
        );
        return Ok(());
    }
    let c = &v["config"];
    ensure!(
        c["useG1Credits"].as_bool() == Some(allow_credits)
            && c["toolPermission"] == "strict"
            && c["modelProvider"].as_str().is_some_and(str::is_empty)
            && c["gcp"].is_null()
            && c["statusLine"].is_null()
            && c["title"].is_null()
            && c["allowNonWorkspaceAccess"].as_bool() == Some(false)
            && c["customModelsConfig"].is_null(),
        "Antigravity did not apply subscription or permission settings"
    );
    let deny = c
        .pointer("/permissions/deny")
        .and_then(Value::as_array)
        .context("Antigravity permission restrictions are missing")?;
    let required = if native {
        &["mcp(*)", "execute_url(*)"][..]
    } else {
        &[
            "command(*)",
            "unsandboxed(*)",
            "write_file(*)",
            "read_url(*)",
            "mcp(*)",
            "execute_url(*)",
        ][..]
    };
    ensure!(
        deny.len() == required.len()
            && required
                .iter()
                .all(|name| deny.iter().any(|v| v.as_str() == Some(name))),
        "Antigravity permission restrictions changed"
    );
    ensure!(
        c.pointer("/permissions/allow")
            .is_none_or(|v| v.is_null() || v.as_array().is_some_and(Vec::is_empty)),
        "Additional Antigravity permissions are enabled"
    );
    Ok(())
}
/// An unsupported topology stays rejected until every reported window expires.
/// Missing reset evidence cannot be cleared by a later cached supported shape.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AntigravityQuotaRejection {
    pub expires_ms: Option<i64>,
}
impl AntigravityQuotaRejection {
    fn observed(v: &Value, at: i64) -> Self {
        let expires_ms = (|| -> Option<i64> {
            let mut expiry = None;
            for group in v["groups"].as_array()? {
                let buckets = group["buckets"].as_array()?;
                if buckets.is_empty() {
                    return None;
                }
                for bucket in buckets {
                    let reset: i64 =
                        (OffsetDateTime::parse(bucket["reset_time"].as_str()?, &Rfc3339)
                            .ok()?
                            .unix_timestamp_nanos()
                            / 1_000_000)
                            .try_into()
                            .ok()?;
                    if reset <= at {
                        return None;
                    }
                    expiry = Some(expiry.map_or(reset, |old: i64| old.max(reset)));
                }
            }
            expiry
        })();
        Self { expires_ms }
    }
    fn active(&self, at: i64) -> bool {
        self.expires_ms.is_none_or(|end| end > at)
    }
}
impl std::fmt::Display for AntigravityQuotaRejection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Unverified Antigravity usage window")
    }
}
impl std::error::Error for AntigravityQuotaRejection {}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AntigravityQuota {
    /// All known meter groups, separate from execution quota mapping.
    #[serde(default)]
    pub display_windows: Option<Vec<UsageWindow>>,
    pub observations: Vec<QuotaObservation>,
    /// Verified effective useG1Credits value, bound to this account observation.
    #[serde(default)]
    pub credits_enabled: bool,
    #[serde(alias = "credits_disabled_ms")]
    pub credits_checked_ms: i64,
    #[serde(default)]
    pub unsupported: Option<AntigravityQuotaRejection>,
}
impl AntigravityQuota {
    /// Check provider-specific subscription evidence and every configured quota cap.
    pub fn authorize(&self, assignment: &Assignment, policy: &Policy, at: i64) -> Result<()> {
        ensure!(
            assignment.model.provider == "google"
                && assignment.model.product == "antigravity-cli"
                && assignment.model.model.starts_with("gemini-"),
            "The Antigravity account or product does not match"
        );
        ensure!(
            self.unsupported.as_ref().is_none_or(|r| !r.active(at)) && self.observations.len() == 1,
            "Refresh the Antigravity usage limits"
        );
        ensure!(
            !self.credits_enabled
                || policy.allows_credits(
                    crate::providers::Provider::Antigravity,
                    &assignment.model.account
                ),
            "Additional Antigravity credit use is not authorized"
        );
        policy::authorize(policy, assignment, &self.observations, at)?;
        let rule = policy
            .models
            .iter()
            .find(|r| r.model == assignment.model)
            .context("The Antigravity model policy is missing")?;
        ensure!(
            rule.limits.len() == 1
                && rule.limits[0].window == "gemini-weekly"
                && self.observations[0].bucket.window == "gemini-weekly"
                && self.credits_checked_ms >= 0
                && self.credits_checked_ms <= at
                && at - self.credits_checked_ms <= rule.limits[0].max_age_ms,
            "Verify the actual Antigravity usage windows and additional billing settings"
        );
        Ok(())
    }
    /// The latest read is the account's usage; a read without the usage
    /// window keeps the last one until it resets. Nothing Sitta inferred from
    /// comparing reads blocks the next one.
    pub(super) fn merge(mut self, old: Option<Self>, at: i64) -> Self {
        if let Some(old) = old {
            crate::presentation::merge_display_windows(
                &mut self.display_windows,
                &self.observations,
                old.display_windows.clone(),
                &old.observations,
            );
            if self.observations.is_empty() {
                self.observations = old
                    .observations
                    .into_iter()
                    .filter(|o| o.resets_ms > at)
                    .collect();
            }
        }
        self
    }
}
pub(super) fn display_windows(value: &Value, at: i64) -> Vec<UsageWindow> {
    value["groups"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|group| {
            // Each group limits one model family, so neither is shared by every
            // model. The scope names the family; Gemini matches the model IDs.
            let scope = match group["name"].as_str() {
                Some("Gemini Models") => Some("Gemini"),
                Some("Claude and GPT models") => Some("Claude & GPT"),
                _ => None,
            };
            group["buckets"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(move |meter| {
                    let id = meter.get("id").and_then(Value::as_str)?;
                    let reset = meter
                        .get("reset_time")
                        .and_then(Value::as_str)
                        .and_then(|s| OffsetDateTime::parse(s, &Rfc3339).ok())
                        .and_then(|t| (t.unix_timestamp_nanos() / 1_000_000).try_into().ok());
                    Some(
                        UsageWindow::observed(
                            "antigravity-cli",
                            id.into(),
                            match meter.get("window").and_then(Value::as_str) {
                                Some("weekly") => Some(10080),
                                _ => None,
                            },
                            meter
                                .get("remaining_fraction")
                                .and_then(Value::as_f64)
                                .map(|n| (1.0 - n) * 100.0),
                            reset,
                            at,
                        )
                        .scoped(scope),
                    )
                })
        })
        .collect()
}
pub(super) fn quota(account: &str, v: &Value, at: i64) -> Result<AntigravityQuota> {
    let groups = v["groups"]
        .as_array()
        .context("The Antigravity account usage limit is missing")?;
    let mut observation = None;
    let mut third_party = false;
    let display_windows = display_windows(v, at);
    for group in groups {
        let (expected, relevant) = match text(group, "name")? {
            "Gemini Models" => ("gemini-weekly", true),
            "Claude and GPT models" => {
                ensure!(!third_party, "Duplicate Antigravity usage limit group");
                third_party = true;
                ("3p-weekly", false)
            }
            _ => return Err(AntigravityQuotaRejection::observed(v, at).into()),
        };
        let buckets = group["buckets"]
            .as_array()
            .context("The Antigravity usage window is missing")?;
        if buckets.len() != 1
            || text(&buckets[0], "id")? != expected
            || text(&buckets[0], "window")? != "weekly"
        {
            return Err(AntigravityQuotaRejection::observed(v, at).into());
        }
        if !relevant {
            continue;
        }
        ensure!(
            observation.is_none(),
            "Duplicate Antigravity weekly usage limit"
        );
        let b = &buckets[0];
        let remaining = b["remaining_fraction"]
            .as_f64()
            .context("The remaining Antigravity allowance is missing")?;
        ensure!(
            remaining.is_finite() && (0.0..=1.0).contains(&remaining),
            "Invalid remaining Antigravity allowance"
        );
        let reset: i64 = (OffsetDateTime::parse(text(b, "reset_time")?, &Rfc3339)?
            .unix_timestamp_nanos()
            / 1_000_000)
            .try_into()?;
        ensure!(reset > at, "The Antigravity usage limit expired");
        observation = Some(QuotaObservation {
            bucket: Bucket {
                provider: "google".into(),
                account: account.into(),
                product: "antigravity-cli".into(),
                window: expected.into(),
            },
            used_percent: (1.0 - remaining) * 100.0,
            observed_ms: at,
            resets_ms: reset,
            window_not_started: false,
        });
    }
    Ok(AntigravityQuota {
        display_windows: Some(display_windows),
        observations: vec![observation.context("The Antigravity weekly usage limit is missing")?],
        credits_checked_ms: at,
        credits_enabled: false,
        unsupported: None,
    })
}
pub(super) fn usage(session: &str, model: &str, v: &Value) -> Result<Option<Usage>> {
    let Some(v) = v.get("usage") else {
        return Ok(None);
    };
    let count = |field: &str| -> Result<i64> {
        let n = v[field]
            .as_i64()
            .context("The Antigravity token count is missing or invalid")?;
        ensure!(n >= 0, "The Antigravity token count is negative");
        Ok(n)
    };
    let uncached = count("input_tokens")?;
    let cached = count("cache_read_tokens")?;
    let output = count("output_tokens")?;
    let thinking = count("thinking_tokens")?;
    ensure!(
        uncached.checked_add(output) == Some(count("total_tokens")?) && thinking <= output,
        "Antigravity token totals do not match"
    );
    // agy reports net (uncached) input; Sitta's input includes cache hits.
    Ok(Some(Usage {
        meter: format!("gemini:{session}"),
        model: model.into(),
        input_tokens: Some(
            uncached
                .checked_add(cached)
                .context("The Antigravity token total overflowed")?,
        ),
        output_tokens: Some(output),
        cached_input_tokens: Some(cached),
        cache_creation_input_tokens: None,
        reasoning_output_tokens: Some(thinking),
        cost: None,
        is_final: false,
        context_tokens: None,
        context_window: None,
    }))
}

/// Headless soft-denies an action that lacks a saved permission and ends the
/// turn without handing the denial back to the model; this result field is
/// its only turn-level trace.
pub(super) fn denied_actions(v: &Value) -> Result<Vec<String>> {
    let Some(list) = v.get("denied_actions") else {
        return Ok(Vec::new());
    };
    list.as_array()
        .context("Invalid Antigravity denied actions")?
        .iter()
        .map(|a| Ok(text(a, "action")?.to_owned()))
        .collect()
}

/// The platform's permission denial of an actual tool step, as opposed to a
/// tool that ran and failed.
pub(super) fn permission_denied(step: &Value) -> bool {
    step.pointer("/tool_info/error/message")
        .and_then(Value::as_str)
        .is_some_and(|m| m.starts_with("permission check failed"))
}

/// The role's report of what the platform refused. Commands come from the
/// denied tool steps; other actions are named by their kind.
pub(super) fn denial_report(actions: &[String], commands: &[String]) -> Option<String> {
    use std::fmt::Write as _;

    if actions.is_empty() {
        return None;
    }
    let mut kinds: Vec<String> = Vec::new();
    for action in actions {
        let kind = match action.as_str() {
            "command" if commands.len() > 1 => "commands".to_owned(),
            "command" => "a command".to_owned(),
            other => format!("a `{other}` action"),
        };
        if !kinds.contains(&kind) {
            kinds.push(kind);
        }
    }
    let mut text = format!(
        "Antigravity denied {} outside the saved permissions",
        kinds.join(" and ")
    );
    if kinds.iter().any(|k| k.contains("command")) && !commands.is_empty() {
        let shown: Vec<String> = commands
            .iter()
            .map(|c| {
                let short: String = c.chars().take(200).collect();
                format!("`{short}`{}", if short.len() < c.len() { "…" } else { "" })
            })
            .collect();
        write!(text, ": {}", shown.join(", ")).expect("Writing to a String cannot fail");
    }
    text.push_str(". Allow it in Antigravity's permissions or change the approach.");
    Some(text)
}
pub use crate::providers::TurnStatus;
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AntigravityState {
    pub attempt_id: i64,
    pub cli_version: String,
    pub account: String,
    pub session_id: String,
    pub turn_status: Option<TurnStatus>,
    pub turns_started: u64,
    pub reported_turns: u64,
    pub quota: AntigravityQuota,
    pub usage: Option<Usage>,
    pub usage_current: bool,
    pub isolation_verified: bool,
    pub protocol_failed: bool,
    #[serde(default)]
    pub turn_id: Option<String>,
    #[serde(default)]
    pub fully_idle: bool,
    #[serde(default)]
    pub settled_turn: Option<String>,
    /// Terminal turns of this connection whose external-writer receipt waits
    /// for the handoff. Only `confirm_native_stop` clears them.
    #[serde(default)]
    pub deferred_turns: Vec<String>,
    /// First attempt in this conversation's account/task profile. Older states
    /// have no durable profile and begin a new conversation.
    #[serde(default)]
    pub profile_id: Option<i64>,
    /// Set only after a successful turn and confirmed process termination.
    #[serde(default)]
    pub session_ready: bool,
    #[serde(default)]
    pub session_workspace: Option<std::path::PathBuf>,
    #[serde(default)]
    pub conversation_usage: Option<Usage>,
    #[serde(default)]
    pub last_tool_step: Option<u64>,
    /// This connection resumed an earlier attempt's saved conversation.
    #[serde(default)]
    pub resumed: bool,
}
#[derive(Clone, Debug)]
pub enum AntigravityEvent {
    Approval(super::AntigravityApproval),
    ApprovalResolved {
        request: super::AntigravityApproval,
        decision: Option<crate::providers::ApprovalDecision>,
    },
    Tool(crate::AgentToolRun),
    Content(crate::content::ContentEvent),
    Quota(AntigravityQuota),
    Text(String),
    Usage(Usage),
    Turn {
        number: u64,
        status: TurnStatus,
        summary: String,
    },
}

/// The account-bound `models` subcommand returns tab-separated IDs and labels.
pub(super) fn model_catalog(
    frames: &[Value],
) -> Result<(Vec<String>, crate::providers::ModelCatalogDiagnostics)> {
    use crate::providers::catalog::valid_model_token;
    use crate::providers::{ModelExclusionReason as Reason, Provider};
    ensure!(
        frames.len() <= 10_000,
        "Antigravity model catalog is too large"
    );
    let mut report = Provider::Antigravity.model_catalog();
    report.observed = true;
    let mut models = Vec::new();
    for frame in frames {
        let Some(line) = frame.as_str() else {
            report.exclude(None, Reason::InvalidMetadata);
            continue;
        };
        if line.is_empty() || line == "Fetching available models..." {
            continue;
        }
        let Some((id, _)) = line.split_once('\t') else {
            report.exclude(None, Reason::InvalidMetadata);
            continue;
        };
        if !valid_model_token(id)
            || !id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b".-_".contains(&c))
        {
            report.exclude(Some(id), Reason::InvalidMetadata);
        } else if !id.starts_with("gemini-") {
            report.exclude(Some(id), Reason::UnsupportedProvider);
        } else if !models.iter().any(|model| model == id) {
            models.push(id.to_owned());
        }
    }
    Ok((models, report))
}
