//! Saved adapter data projected at the adapter boundary, without rewriting history.
use super::{
    AntigravityState, ClaudeState, CodexState, Deserialize, Provider, ProviderUsage,
    QuotaObservation, Result, Serialize, TurnStatus, UsageWindow,
};
use serde::de::DeserializeOwned;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct Transition {
    pub conversation_id: Option<String>,
    pub turn_id: Option<String>,
    pub turn_status: Option<TurnStatus>,
    pub protocol_failed: bool,
    /// None means this provider has no equivalent field, not proof of cleanup.
    pub external_writers_possible: Option<bool>,
}

pub(crate) trait State: Serialize + DeserializeOwned {
    fn transition(&self) -> Transition;
}

impl State for CodexState {
    fn transition(&self) -> Transition {
        Transition {
            conversation_id: self.thread_id.clone(),
            turn_id: self.turn_id.clone(),
            turn_status: self.turn_status,
            protocol_failed: self.protocol_failed,
            external_writers_possible: Some(self.external_writers_possible),
        }
    }
}
impl State for ClaudeState {
    fn transition(&self) -> Transition {
        Transition {
            conversation_id: Some(self.session_id.clone()),
            turn_id: self.turn_id.clone(),
            turn_status: self.turn_status,
            protocol_failed: self.protocol_failed,
            external_writers_possible: Some(self.external_writers_possible),
        }
    }
}
impl State for AntigravityState {
    fn transition(&self) -> Transition {
        Transition {
            conversation_id: Some(self.session_id.clone()),
            turn_id: self.turn_id.clone(),
            turn_status: self.turn_status,
            protocol_failed: self.protocol_failed,
            external_writers_possible: None,
        }
    }
}

pub(crate) fn saved_usage(key: &str, account: String, raw: &str) -> Result<Option<ProviderUsage>> {
    // All supported quota snapshots expose these display fields. Keep the
    // historical fallback here; enforcement reads each adapter's full quota.
    #[derive(Deserialize)]
    struct Display {
        #[serde(default)]
        plan: Option<String>,
        observations: Vec<QuotaObservation>,
        #[serde(default)]
        display_windows: Option<Vec<UsageWindow>>,
    }
    let Some(provider) = Provider::ALL
        .into_iter()
        .find(|p| p.usage_snapshot_key() == key)
    else {
        return Ok(None);
    };
    let saved: Display = serde_json::from_str(raw)?;
    let mut windows = saved.display_windows.unwrap_or_else(|| {
        saved
            .observations
            .iter()
            .map(UsageWindow::from_observation)
            .collect()
    });
    // Codex persists slot names so sparse updates can replace the right meter.
    // The screen joins supported meters to policy and limit-question window IDs.
    // Normalize only this projection; keep unknown durations and products intact.
    if provider.properties().duration_slot_windows {
        for index in 0..windows.len() {
            let window = &windows[index];
            if window.product == provider.identity().1
                && matches!(window.window.as_str(), "primary" | "secondary")
            {
                if let Some(minutes) = window.duration_minutes.filter(|n| *n > 0) {
                    if windows
                        .iter()
                        .filter(|w| {
                            w.product == provider.identity().1
                                && w.duration_minutes == Some(minutes)
                        })
                        .count()
                        == 1
                    {
                        windows[index].window = format!("{minutes}m");
                    }
                }
            }
        }
    }
    Ok(Some(ProviderUsage {
        plan: saved.plan,
        provider: provider.identity().0.into(),
        account,
        windows,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn screen_window_mapping_does_not_guess_unknown_or_unrelated_scopes() {
        for (key, product, window, minutes, expected) in [
            ("openai", "codex", "primary", Some(300), "300m"),
            ("openai", "codex", "secondary", Some(10080), "10080m"),
            ("openai", "codex", "primary", None, "primary"),
            ("openai", "codex", "primary", Some(0), "primary"),
            ("openai", "codex", "300m", Some(300), "300m"),
            ("openai", "codex", "custom", Some(300), "custom"),
            ("openai", "other", "primary", Some(300), "primary"),
            ("anthropic", "claude-code", "primary", Some(300), "primary"),
            (
                "google:antigravity-cli",
                "antigravity-cli",
                "3p-weekly",
                Some(10080),
                "3p-weekly",
            ),
        ] {
            let original = UsageWindow::observed(product, window.into(), minutes, None, None, 123);
            let raw = serde_json::json!({"observations":[], "display_windows":[original]});
            let usage = super::saved_usage(key, "fixture".into(), &raw.to_string())
                .unwrap()
                .unwrap();
            let mut projected = original;
            projected.window = expected.into();
            assert_eq!(usage.windows, vec![projected]);
            assert_eq!(raw["display_windows"][0]["window"], window);
        }
        let duplicate: Vec<_> = ["primary", "secondary"]
            .into_iter()
            .map(|slot| {
                UsageWindow::observed("codex", slot.into(), Some(300), Some(90.), None, 123)
            })
            .collect();
        let raw = serde_json::json!({"observations":[], "display_windows":duplicate});
        assert_eq!(
            super::saved_usage("openai", "fixture".into(), &raw.to_string())
                .unwrap()
                .unwrap()
                .windows,
            duplicate
        );
    }

    #[test]
    fn usage_plan_is_only_metadata_and_missing_values_stay_empty() {
        for plan in [None, Some("pro"), Some("max")] {
            let raw = serde_json::json!({"plan":plan,"observations":[],"display_windows":[{"product":"claude-code","window":"300m","duration_minutes":300,"used_percent":null,"resets_ms":null,"observed_ms":123}]}).to_string();
            let usage = super::saved_usage("anthropic", "account-named-max".into(), &raw)
                .unwrap()
                .unwrap();
            assert_eq!(usage.plan.as_deref(), plan);
            assert_eq!(usage.windows[0].observed_ms, 123);
            assert_eq!(usage.windows[0].used_percent, None);
        }
        let old = super::saved_usage("openai", "Pro".into(), r#"{"observations":[]}"#)
            .unwrap()
            .unwrap();
        assert_eq!(old.plan, None);
        assert!(old.windows.is_empty());
    }
}
