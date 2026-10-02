use crate::{Assignment, ModelId};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

/// Sitta resolves this choice before admission; it is never sent as a CLI default.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", content = "value", rename_all = "snake_case")]
pub enum Preference<T> {
    #[default]
    Sitta,
    Fixed(T),
}

/// Trusted user settings. A planning model may propose a resolution, not replace these.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecutionPreferences {
    pub model: Preference<ModelId>,
    pub effort: Preference<Effort>,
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
}

/// Aliases and overlapping catalog pages can describe the same concrete model.
/// Keep the first display order and retain conflicting rows for validation.
pub(crate) fn normalize_capabilities(
    catalog: impl IntoIterator<Item = ModelCapabilities>,
) -> Vec<ModelCapabilities> {
    let mut result: Vec<ModelCapabilities> = Vec::new();
    for entry in catalog {
        let equivalent = result.iter().any(|existing| {
            existing.model == entry.model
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
        if !equivalent {
            result.push(entry);
        }
    }
    result
}

/// The concrete model is Assignment.model. Keep the original choices and the
/// resolved effort alongside it so reconnects cannot silently choose again.
/// A resolved value records what Sitta sends, not unobservable internal reasoning.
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
    /// Validate a decision from Sitta's task planning against trusted preferences
    /// and adapter capabilities. This performs no extra model call or ranking;
    /// quota, billing and workspace policy still run at admission and execution.
    pub fn resolve(
        preferences: ExecutionPreferences,
        model: &ModelId,
        effort: Effort,
        reason: impl Into<String>,
        catalog: &[ModelCapabilities],
    ) -> Result<Self> {
        let selection = Self {
            preferences,
            effort,
            reason: reason.into(),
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
