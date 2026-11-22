use crate::{Assignment, ModelId};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

/// The app resolves this choice before admission; it is never sent as a CLI default.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", content = "value", rename_all = "snake_case")]
pub enum Preference<T> {
    #[default]
    Auto,
    Fixed(T),
}

/// Trusted user settings. A planning model may propose a resolution, not replace these.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecutionPreferences {
    pub model: Preference<ModelId>,
    pub effort: Preference<Effort>,
    #[serde(default)]
    pub speed: crate::Speed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum Effort {
    Level(String),
    /// This adapter selects a model ID without an independent effort parameter.
    ModelDefined,
}

// Historical fixed effort preferences stored a level string. Keep them readable
// while new records also represent model-defined effort as an explicit choice.
impl<'de> Deserialize<'de> for Effort {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(tag = "kind", content = "value", rename_all = "snake_case")]
        enum Current {
            Level(String),
            ModelDefined,
        }
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Compatible {
            Current(Current),
            Legacy(String),
        }
        Ok(match Compatible::deserialize(deserializer)? {
            Compatible::Current(Current::Level(value)) | Compatible::Legacy(value) => {
                Self::Level(value)
            }
            Compatible::Current(Current::ModelDefined) => Self::ModelDefined,
        })
    }
}
impl From<String> for Effort {
    fn from(value: String) -> Self {
        Self::Level(value)
    }
}
impl From<&str> for Effort {
    fn from(value: &str) -> Self {
        Self::Level(value.into())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "values", rename_all = "snake_case")]
pub enum EffortSupport {
    Levels(Vec<String>),
    ModelDefined,
}

/// Adapter-supported combinations from the connected account's model discovery.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelCapabilities {
    pub model: ModelId,
    pub effort: EffortSupport,
    /// CLI-advertised default; absent in older settings or when not reported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_effort: Option<Effort>,
    /// Provider-advertised values excluded by the app; never selection candidates.
    #[serde(default)]
    pub unavailable_efforts: Vec<UnavailableEffort>,
    /// Empty means the adapter exposes no independent speed control.
    #[serde(default)]
    pub speeds: Vec<crate::Speed>,
    #[serde(default)]
    pub unavailable_speeds: Vec<crate::UnavailableSpeed>,
}

impl ModelCapabilities {
    /// Effort levels a role may select: advertised and not excluded.
    pub(crate) fn offered_efforts(&self) -> Vec<&str> {
        match &self.effort {
            EffortSupport::Levels(levels) => levels
                .iter()
                .filter(|l| !self.unavailable_efforts.iter().any(|u| &u.value == *l))
                .map(String::as_str)
                .collect(),
            EffortSupport::ModelDefined => Vec::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnavailableEffort {
    pub value: String,
    pub reason: EffortUnavailableReason,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EffortUnavailableReason {
    UncontrolledDelegation,
}

/// Aliases and overlapping catalog pages can describe the same concrete model.
/// Merge display-only exclusions, but retain conflicting executable capabilities.
pub(crate) fn normalize_capabilities(
    catalog: impl IntoIterator<Item = ModelCapabilities>,
) -> Vec<ModelCapabilities> {
    let mut result: Vec<ModelCapabilities> = Vec::new();
    for entry in catalog {
        let equivalent = result.iter_mut().find(|existing| {
            existing.model == entry.model
                && existing.default_effort == entry.default_effort
                && existing.speeds == entry.speeds
                && existing.unavailable_speeds == entry.unavailable_speeds
                && match (&existing.effort, &entry.effort) {
                    (EffortSupport::ModelDefined, EffortSupport::ModelDefined) => true,
                    (EffortSupport::Levels(a), EffortSupport::Levels(b)) => {
                        let mut a: Vec<_> = a.iter().collect();
                        let mut b: Vec<_> = b.iter().collect();
                        a.sort_unstable();
                        b.sort_unstable();
                        a == b
                    }
                    _ => false,
                }
        });
        if let Some(existing) = equivalent {
            for unavailable in entry.unavailable_efforts {
                if !existing.unavailable_efforts.contains(&unavailable) {
                    existing.unavailable_efforts.push(unavailable);
                }
            }
        } else {
            result.push(entry);
        }
    }
    result
}

/// The concrete model is Assignment.model. Keep the original choices and the
/// resolved effort alongside it so reconnects cannot silently choose again.
/// A resolved value records what the app sends, not unobservable internal reasoning.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecutionSelection {
    pub preferences: ExecutionPreferences,
    pub effort: Effort,
    pub reason: String,
}

impl Assignment {
    pub(crate) fn selected_effort(&self, catalog: &[ModelCapabilities]) -> Result<&Effort> {
        let selection = self
            .selection
            .as_ref()
            .context("execution selection is missing")?;
        selection.validate_capabilities(&self.model, catalog)?;
        Ok(&selection.effort)
    }
}

impl ExecutionSelection {
    /// Validate a decision from the app's task planning against trusted preferences
    /// and adapter capabilities. This performs no extra model call or ranking;
    /// quota, billing and workspace policy still run at admission and execution.
    pub fn resolve(
        preferences: ExecutionPreferences,
        model: &ModelId,
        effort: Effort,
        reason: String,
        catalog: &[ModelCapabilities],
    ) -> Result<Self> {
        let selection = Self {
            preferences,
            effort,
            reason,
        };
        selection.validate_capabilities(model, catalog)?;
        Ok(selection)
    }

    pub(crate) fn validate(&self, model: &ModelId) -> Result<()> {
        ensure!(
            !self.reason.trim().is_empty(),
            "execution selection reason is required"
        );
        if let Preference::Fixed(requested) = &self.preferences.model {
            ensure!(
                requested == model,
                "execution selection changed the fixed model"
            );
        }
        if let Effort::Level(level) = &self.effort {
            ensure!(!level.trim().is_empty(), "execution effort is empty");
        }
        if let Preference::Fixed(requested) = &self.preferences.effort {
            ensure!(
                &self.effort == requested,
                "execution selection changed the fixed effort"
            );
        }
        Ok(())
    }

    pub(crate) fn validate_capabilities(
        &self,
        model: &ModelId,
        catalog: &[ModelCapabilities],
    ) -> Result<()> {
        self.validate(model)?;
        let mut matches = catalog.iter().filter(|entry| &entry.model == model);
        let capability = matches.next().context("selected model is unavailable")?;
        ensure!(
            matches.next().is_none(),
            "selected model has ambiguous capabilities"
        );
        capability.validate_speed(self.preferences.speed)?;
        if let Effort::Level(level) = &self.effort {
            ensure!(
                !capability
                    .unavailable_efforts
                    .iter()
                    .any(|v| &v.value == level),
                "This effort is unavailable because the app cannot control subagent delegation at this level"
            );
        }
        match (&capability.effort, &self.effort) {
            (EffortSupport::Levels(levels), Effort::Level(level)) => {
                let unique: HashSet<_> = levels.iter().collect();
                ensure!(
                    !levels.is_empty()
                        && unique.len() == levels.len()
                        && levels.iter().all(|value| !value.trim().is_empty()),
                    "model effort capabilities are invalid"
                );
                ensure!(levels.contains(level), "selected effort is unavailable");
            }
            (EffortSupport::ModelDefined, Effort::ModelDefined) => {}
            _ => anyhow::bail!("selected effort is incompatible with this model adapter"),
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aliases_merge_unavailable_efforts_without_blocking_supported_levels() {
        let model = ModelId {
            provider: "openai".into(),
            account: "fixture".into(),
            product: "codex".into(),
            model: "fixture-model".into(),
        };
        let plain = ModelCapabilities {
            default_effort: None,
            speeds: Default::default(),
            unavailable_speeds: Default::default(),
            model: model.clone(),
            effort: EffortSupport::Levels(vec!["high".into()]),
            unavailable_efforts: vec![],
        };
        let mut advertised = plain.clone();
        advertised.unavailable_efforts.push(UnavailableEffort {
            value: "ultra".into(),
            reason: EffortUnavailableReason::UncontrolledDelegation,
        });
        for rows in [
            vec![plain.clone(), advertised.clone()],
            vec![advertised.clone(), plain],
        ] {
            let catalog = super::normalize_capabilities(rows);
            assert_eq!(catalog, vec![advertised.clone()]);
            assert!(ExecutionSelection::resolve(
                ExecutionPreferences::default(),
                &model,
                "high".into(),
                "supported selection".into(),
                &catalog
            )
            .is_ok());
            assert!(ExecutionSelection::resolve(
                ExecutionPreferences::default(),
                &model,
                "ultra".into(),
                "unsupported selection".into(),
                &catalog
            )
            .is_err());
        }
    }
}
