//! Model discovery diagnostics are display evidence, never execution authority.
use super::Provider;
use crate::ModelCapabilities;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelCatalogSource {
    CodexModelList,
    ClaudeInitialize,
    AntigravityModels,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MissingModelReason {
    /// Apps and CLI releases may publish different account-specific catalogs.
    CliVersionAndAccount,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelExclusionReason {
    InvalidMetadata,
    UnresolvedAlias,
    DisabledByCli,
    HiddenByCli,
    UnsupportedProvider,
    NoSupportedEffort,
    ConflictingMetadata,
    NotEnabledInSitta,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelExclusion {
    /// A bounded model token only; malformed rows never expose raw CLI output.
    pub model: Option<String>,
    pub reason: ModelExclusionReason,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ModelCatalogDiagnostics {
    pub source: ModelCatalogSource,
    /// False when connection checks stopped before reading the catalog.
    pub observed: bool,
    pub missing_model_reason: MissingModelReason,
    pub excluded: Vec<ModelExclusion>,
}

impl Provider {
    pub(crate) fn model_catalog(self) -> ModelCatalogDiagnostics {
        ModelCatalogDiagnostics {
            source: match self {
                Self::Codex => ModelCatalogSource::CodexModelList,
                Self::Claude => ModelCatalogSource::ClaudeInitialize,
                Self::Antigravity => ModelCatalogSource::AntigravityModels,
            },
            observed: false,
            missing_model_reason: MissingModelReason::CliVersionAndAccount,
            excluded: Vec::new(),
        }
    }
}

impl ModelCatalogDiagnostics {
    pub(crate) fn exclude(&mut self, model: Option<&str>, reason: ModelExclusionReason) {
        let entry = ModelExclusion {
            model: model.filter(|id| valid_model_token(id)).map(str::to_owned),
            reason,
        };
        if !self.excluded.contains(&entry) {
            self.excluded.push(entry);
        }
    }

    /// Equivalent aliases have already been normalized by capabilities().
    /// Conflicting executable settings exclude only that concrete model.
    pub(crate) fn conflicts(&mut self, capabilities: &[ModelCapabilities]) -> BTreeSet<String> {
        let mut seen = BTreeSet::new();
        let mut conflicts = BTreeSet::new();
        for entry in capabilities {
            if !seen.insert(&entry.model.model) {
                conflicts.insert(entry.model.model.clone());
            }
        }
        for model in &conflicts {
            self.exclude(Some(model), ModelExclusionReason::ConflictingMetadata);
        }
        conflicts
    }
}

pub(crate) fn valid_model_token(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 256
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._:[]".contains(&b))
}
