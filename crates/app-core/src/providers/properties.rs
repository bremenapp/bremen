//! Application-facing properties of the currently supported CLI/provider pairs.
//! Keep their definitions here so a harness hosting another model supplier can
//! separate harness and supplier properties without changing the callers.
//! Protocol dispatch stays in providers.rs.
use super::catalog::ModelCatalogSource;
use super::{MissingModelReason, ModelCatalogDiagnostics, Provider};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecisionChannel {
    Response,
    StructuredSummary,
}

pub struct ProviderProperties {
    pub display_name: &'static str,
    pub cli_name: &'static str,
    pub model_menu_order: u8,
    pub brand_key: &'static str,
    pub executable: &'static str,
    pub multiple_accounts: bool,
    pub effort_in_model_id: bool,
    pub decision_channel: DecisionChannel,
    pub(crate) duration_slot_windows: bool,
    pub(crate) hooks_note: Option<&'static str>,
    pub(crate) admission_note: Option<&'static str>,
}

impl Provider {
    #[must_use]
    pub fn tested_versions(self) -> &'static [&'static str] {
        match self {
            Self::Codex => crate::codex::CLI_VERSIONS,
            Self::Claude => &[crate::claude::CLI_VERSION],
            Self::Antigravity => crate::antigravity::CLI_VERSIONS,
        }
    }

    #[must_use]
    pub fn properties(self) -> &'static ProviderProperties {
        match self {
            Self::Codex => &ProviderProperties {
                display_name: "Codex",
                cli_name: "Codex",
                brand_key: "openai",
                model_menu_order: 1,
                executable: "codex",
                multiple_accounts: true,
                effort_in_model_id: false,
                decision_channel: DecisionChannel::Response,
                duration_slot_windows: true,
                hooks_note: None,
                admission_note: None,
            },
            Self::Claude => &ProviderProperties {
                display_name: "Claude",
                cli_name: "Claude Code",
                brand_key: "anthropic",
                model_menu_order: 0,
                executable: "claude",
                multiple_accounts: true,
                effort_in_model_id: false,
                decision_channel: DecisionChannel::Response,
                duration_slot_windows: false,
                hooks_note: None,
                admission_note: None,
            },
            Self::Antigravity => &ProviderProperties {
                display_name: "Antigravity",
                cli_name: "Antigravity CLI",
                brand_key: "google",
                model_menu_order: 2,
                executable: "agy",
                multiple_accounts: false,
                effort_in_model_id: true,
                decision_channel: DecisionChannel::StructuredSummary,
                duration_slot_windows: false,
                hooks_note: Some("Preserves user hooks and adds a lifecycle observer. The current headless connection uses saved platform permissions; interactive permission prompts are not yet relayed."),
                admission_note: Some("Antigravity thought summaries appear after each model response ends. File operation progress and final responses are also shown."),
            },
        }
    }

    #[must_use]
    pub(crate) fn usage_snapshot_key(self) -> String {
        let (provider, product) = self.identity();
        match self {
            Self::Antigravity => format!("{provider}:{product}"),
            _ => provider.into(),
        }
    }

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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::Client;
    use std::path::PathBuf;

    #[test]
    fn application_properties_preserve_the_three_cli_contracts() {
        let cases = [
            (
                Provider::Codex,
                "codex",
                "Codex",
                "Codex",
                "openai",
                true,
                false,
                DecisionChannel::Response,
                true,
                "openai",
                ModelCatalogSource::CodexModelList,
            ),
            (
                Provider::Claude,
                "claude",
                "Claude",
                "Claude Code",
                "anthropic",
                true,
                false,
                DecisionChannel::Response,
                false,
                "anthropic",
                ModelCatalogSource::ClaudeInitialize,
            ),
            (
                Provider::Antigravity,
                "agy",
                "Antigravity",
                "Antigravity CLI",
                "google",
                false,
                true,
                DecisionChannel::StructuredSummary,
                false,
                "google:antigravity-cli",
                ModelCatalogSource::AntigravityModels,
            ),
        ];
        assert_eq!(Provider::ALL, cases.map(|c| c.0));
        for (
            provider,
            executable,
            name,
            cli_name,
            brand,
            multiple,
            encoded_effort,
            channel,
            slots,
            snapshot_key,
            catalog_source,
        ) in cases
        {
            let p = provider.properties();
            assert_eq!(p.executable, executable);
            assert_eq!(p.display_name, name);
            assert_eq!(p.cli_name, cli_name);
            assert_eq!(p.brand_key, brand);
            assert_eq!(
                p.model_menu_order,
                match provider {
                    Provider::Codex => 1,
                    Provider::Claude => 0,
                    Provider::Antigravity => 2,
                }
            );
            assert_eq!(p.multiple_accounts, multiple);
            assert_eq!(p.effort_in_model_id, encoded_effort);
            assert_eq!(p.decision_channel, channel);
            assert_eq!(p.duration_slot_windows, slots);
            assert_eq!(provider.usage_snapshot_key(), snapshot_key);
            assert_eq!(provider.model_catalog().source, catalog_source);
            assert_eq!(p.hooks_note.is_some(), provider == Provider::Antigravity);
            assert_eq!(
                p.admission_note.is_some(),
                provider == Provider::Antigravity
            );
            assert_eq!(
                Provider::for_usage_provider(provider.identity().0),
                Some(provider)
            );
            let mut client = Client::new(provider, PathBuf::from("/unused/cli"));
            assert!(client.validate().is_ok());
            client.profile = Some(PathBuf::from("/unused/profile"));
            assert_eq!(client.validate().is_ok(), multiple);
        }
        assert_eq!(Provider::for_usage_provider("unknown"), None);
    }
}
