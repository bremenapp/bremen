//! User-selected speed is fixed with role settings. Provider observations never
//! rewrite that request, and a configured switch is not proof of inference speed.
use crate::{Cost, CostBasis, ModelCapabilities};
use anyhow::{ensure, Result};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Speed {
    #[default]
    Standard,
    Fast,
    Ultrafast,
}
impl Speed {
    pub(crate) fn codex_tier(self) -> &'static str {
        match self {
            Self::Standard => "default",
            Self::Fast => "priority",
            Self::Ultrafast => "ultrafast",
        }
    }
}
/// A provider-advertised speed Bremen does not offer for this model and
/// account. Saved settings also hold a `reason`, and older ones a
/// `provider_reason`; nothing reads either.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(into = "SavedUnavailableSpeed")]
pub struct UnavailableSpeed {
    pub value: Speed,
}
/// Earlier builds require `reason` when they read settings, so a data folder
/// this build saved still opens in them.
#[derive(Serialize)]
struct SavedUnavailableSpeed {
    value: Speed,
    reason: &'static str,
}
impl From<UnavailableSpeed> for SavedUnavailableSpeed {
    fn from(speed: UnavailableSpeed) -> Self {
        Self {
            value: speed.value,
            reason: "unknown",
        }
    }
}
impl ModelCapabilities {
    pub fn validate_speed(&self, speed: Speed) -> Result<()> {
        ensure!(
            !self.unavailable_speeds.iter().any(|v| v.value == speed)
                && (self.speeds.contains(&speed)
                    || (speed == Speed::Standard && self.speeds.is_empty())),
            "This speed is unavailable for the selected model and account. Select a supported speed."
        );
        Ok(())
    }
}

/// Billing path confirmed for a provider-reported Fast request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpeedBilling {
    ClaudeUsageCredits,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
/// One provider report, distinct from the requested configuration.
pub struct SpeedObservation {
    pub source_id: String,
    pub model: Option<String>,
    pub applied: Option<Speed>,
    pub reason: Option<String>,
    pub estimated_cost: Option<Cost>,
    #[serde(default)]
    pub billing: Option<SpeedBilling>,
}

/// Claude 2.1.286 assistant-message usage is per API request. Its result-level
/// `fast_mode_state` is only a switch and must not be used as applied speed.
#[cfg(target_os = "macos")]
pub(crate) fn claude_speed_observation(message: &serde_json::Value) -> Option<SpeedObservation> {
    let usage = message.get("usage")?;
    let applied = match usage.get("speed")?.as_str()? {
        "standard" => Speed::Standard,
        "fast" => Speed::Fast,
        _ => return None,
    };
    Some(SpeedObservation {
        source_id: message.get("id")?.as_str()?.into(),
        model: message
            .get("model")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned),
        applied: Some(applied),
        billing: (applied == Speed::Fast).then_some(SpeedBilling::ClaudeUsageCredits),
        reason: None,
        estimated_cost: (applied == Speed::Fast)
            .then(|| claude_fast_cost(message.get("model")?.as_str()?, usage))
            .flatten(),
    })
}

/// Official Fast USD/MTok rates, checked 2026-10-14. Unknown models or missing
/// cache TTL counters have no estimate. Integer micros avoid rounding tokens.
#[cfg(target_os = "macos")]
fn claude_fast_cost(model: &str, usage: &serde_json::Value) -> Option<Cost> {
    let input_rate: i64 = match model {
        "claude-opus-5-5" => 8,
        "claude-opus-5" | "claude-opus-4-8" => 10,
        _ => return None,
    };
    let count = |key| usage.get(key)?.as_i64().filter(|n| *n >= 0);
    let input = count("input_tokens")?;
    let output = count("output_tokens")?;
    let cached = count("cache_read_input_tokens")?;
    let created = count("cache_creation_input_tokens")?;
    let (short, long) = if created == 0 {
        (0, 0)
    } else {
        let cache = usage.get("cache_creation")?;
        let short = cache
            .get("ephemeral_5m_input_tokens")?
            .as_i64()
            .filter(|n| *n >= 0)?;
        let long = cache
            .get("ephemeral_1h_input_tokens")?
            .as_i64()
            .filter(|n| *n >= 0)?;
        if short.checked_add(long)? != created {
            return None;
        }
        (short, long)
    };
    // Use twentieths of a micro-dollar for 0.1x reads and 1.25x cache writes.
    let units = input
        .checked_mul(20)?
        .checked_add(output.checked_mul(100)?)?
        .checked_add(cached.checked_mul(2)?)?
        .checked_add(short.checked_mul(25)?)?
        .checked_add(long.checked_mul(40)?)?
        .checked_mul(input_rate)?;
    Some(Cost {
        currency: "USD".into(),
        micros: units.checked_add(10)? / 20,
        basis: CostBasis::Estimated,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_unavailable_speed_reasons_still_read() {
        let saved: UnavailableSpeed = serde_json::from_str(
            r#"{"value":"fast","reason":"credits_not_allowed","provider_reason":"model_not_allowed"}"#,
        )
        .unwrap();
        assert_eq!(saved, UnavailableSpeed { value: Speed::Fast });
    }

    #[test]
    fn saved_unavailable_speed_still_reads_in_earlier_builds() {
        // The shape earlier builds read, with `reason` required.
        #[derive(Deserialize)]
        #[serde(rename_all = "snake_case")]
        enum EarlierReason {
            AdditionalBilling,
            CreditsNotAllowed,
            CreditsDisabled,
            Unknown,
            ProviderDisabled,
        }
        #[derive(Deserialize)]
        struct EarlierUnavailableSpeed {
            value: Speed,
            reason: EarlierReason,
        }
        let saved = serde_json::to_string(&UnavailableSpeed { value: Speed::Fast }).unwrap();
        let earlier: EarlierUnavailableSpeed = serde_json::from_str(&saved).unwrap();
        assert_eq!(earlier.value, Speed::Fast);
        assert!(matches!(earlier.reason, EarlierReason::Unknown));
    }
    use crate::EffortSupport;
    use crate::ExecutionPreferences;
    use crate::ExecutionSelection;
    use crate::ModelId;
    use serde_json::json;

    #[test]
    fn old_preferences_are_standard_and_unsupported_speeds_never_substitute() {
        let old: ExecutionPreferences =
            serde_json::from_value(json!({"model":{"mode":"auto"},"effort":{"mode":"auto"}}))
                .unwrap();
        assert_eq!(old.speed, Speed::Standard);
        let model = ModelId {
            provider: "openai".into(),
            account: "fixture".into(),
            product: "codex".into(),
            model: "test".into(),
        };
        let capability = ModelCapabilities {
            default_effort: None,
            model: model.clone(),
            effort: EffortSupport::Levels(vec!["high".into()]),
            unavailable_efforts: vec![],
            speeds: vec![Speed::Standard],
            unavailable_speeds: vec![UnavailableSpeed { value: Speed::Fast }],
        };
        for speed in [Speed::Fast, Speed::Ultrafast] {
            assert!(ExecutionSelection::resolve(
                ExecutionPreferences {
                    speed,
                    ..old.clone()
                },
                &model,
                "high".into(),
                "user choice".into(),
                std::slice::from_ref(&capability)
            )
            .is_err());
        }
        assert!(ExecutionSelection::resolve(
            old,
            &model,
            "high".into(),
            "legacy standard".into(),
            &[capability]
        )
        .is_ok());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn claude_cost_uses_confirmed_speed_and_known_official_prices() {
        let message = json!({"id":"request-1","model":"claude-opus-5-5","usage":{"speed":"fast","input_tokens":100,"output_tokens":10,"cache_read_input_tokens":50,"cache_creation_input_tokens":20,"cache_creation":{"ephemeral_5m_input_tokens":10,"ephemeral_1h_input_tokens":10}}});
        let observed = super::claude_speed_observation(&message).unwrap();
        assert_eq!(observed.applied, Some(Speed::Fast));
        assert_eq!(
            observed.estimated_cost,
            Some(Cost {
                currency: "USD".into(),
                micros: 1500,
                basis: CostBasis::Estimated
            })
        );
        let mut unknown = message.clone();
        unknown["model"] = "unpriced-model".into();
        assert!(super::claude_speed_observation(&unknown)
            .unwrap()
            .estimated_cost
            .is_none());
        unknown = message.clone();
        unknown["usage"].as_object_mut().unwrap().remove("speed");
        unknown["fast_mode_state"] = "on".into();
        assert!(super::claude_speed_observation(&unknown).is_none());
        unknown = message.clone();
        unknown["usage"]["speed"] = "standard".into();
        assert_eq!(
            super::claude_speed_observation(&unknown).unwrap().applied,
            Some(Speed::Standard)
        );
        assert!(super::claude_speed_observation(&unknown)
            .unwrap()
            .estimated_cost
            .is_none());
        unknown = message;
        unknown["usage"]
            .as_object_mut()
            .unwrap()
            .remove("cache_creation");
        assert!(super::claude_speed_observation(&unknown)
            .unwrap()
            .estimated_cost
            .is_none());
    }
}
