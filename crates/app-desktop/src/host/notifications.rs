use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum NotificationDelivery {
    Off,
    Silent,
    Sound,
}

// Persisted locally, independent of provider settings and macOS authorization.
// Preserve saved values and use defaults for older settings. Settings writes
// them through `set_notifications`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct NotificationPreferences {
    pub response_needed: NotificationDelivery,
    pub completed: NotificationDelivery,
    pub failed: NotificationDelivery,
}

impl Default for NotificationPreferences {
    fn default() -> Self {
        Self {
            response_needed: NotificationDelivery::Sound,
            completed: NotificationDelivery::Sound,
            failed: NotificationDelivery::Silent,
        }
    }
}
