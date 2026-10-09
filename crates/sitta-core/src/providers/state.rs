//! Saved adapter data projected at the adapter boundary, without rewriting history.
use super::*;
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
impl State for GeminiState {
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
        observations: Vec<QuotaObservation>,
        #[serde(default)]
        display_windows: Option<Vec<UsageWindow>>,
    }
    let provider = match key {
        "openai" => Provider::Codex,
        "anthropic" => Provider::Claude,
        "google:antigravity-cli" => Provider::Gemini,
        _ => return Ok(None),
    };
    let saved: Display = serde_json::from_str(raw)?;
    Ok(Some(ProviderUsage {
        provider: provider.identity().0.into(),
        account,
        windows: saved.display_windows.unwrap_or_else(|| {
            saved
                .observations
                .iter()
                .map(UsageWindow::from_observation)
                .collect()
        }),
    }))
}
