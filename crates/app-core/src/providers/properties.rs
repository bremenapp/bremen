//! Application-facing properties of the currently supported CLI/provider pairs.
//! Keep their definitions here so a harness hosting another model supplier can
//! separate harness and supplier properties without changing the callers.
//! Protocol dispatch stays in providers.rs.
use super::catalog::ModelCatalogSource;
use super::{MissingModelReason, ModelCatalogDiagnostics, Provider};

pub struct ProviderProperties {
    pub display_name: &'static str,
    pub cli_name: &'static str,
    pub model_menu_order: u8,
    pub brand_key: &'static str,
    pub executable: &'static str,
    pub multiple_accounts: bool,
    pub(crate) duration_slot_windows: bool,
    pub(crate) unlisted_quota_windows: UnlistedQuotaWindows,
}

/// How admission treats an observed usage window that no saved limit names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UnlistedQuotaWindows {
    /// Every reported window is a real provider limit, so it blocks at 100%
    /// and a model needs no saved limit.
    EnforceAtFullUse,
    /// The parser reports only verified scopes; an unnamed window does not
    /// count, so a model needs at least one saved limit.
    Skip,
}

impl Provider {
    #[must_use]
    pub fn tested_versions(self) -> &'static [&'static str] {
        match self {
            Self::Codex => crate::codex::CLI_VERSIONS,
            Self::Claude => &[crate::claude::CLI_VERSION],
        }
    }

    /// What the user runs in a terminal to sign the CLI in. Bremen never
    /// signs in on the user's behalf.
    #[must_use]
    pub fn login_command(self) -> &'static str {
        match self {
            Self::Codex => "codex login",
            Self::Claude => "claude auth login",
        }
    }

    /// A run found the CLI signed out. The user signs in; Bremen never does.
    #[must_use]
    pub fn signed_out(self) -> String {
        format!(
            "{} signed out. Run \"{}\" in Terminal, then reconnect.",
            self.properties().cli_name,
            self.login_command()
        )
    }

    /// The connection check found the CLI signed in to another account than
    /// the one Bremen registered. The user signs back in; Bremen never does.
    #[must_use]
    pub fn changed_account(self) -> String {
        format!(
            "{} is signed in to a different account than the one Bremen connected. Run \"{}\" in Terminal with that account, then connect again.",
            self.properties().cli_name,
            self.login_command()
        )
    }

    /// What the user runs in a terminal to update the CLI to its latest release.
    pub(crate) fn update_command(self) -> &'static str {
        match self {
            Self::Codex => "codex update",
            Self::Claude => "claude update",
        }
    }

    /// The subscription Bremen runs this CLI with.
    pub(crate) fn subscription_name(self) -> &'static str {
        match self {
            Self::Codex => "ChatGPT",
            Self::Claude => "Claude Pro or Max",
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
                duration_slot_windows: true,
                // Codex's primary and secondary periods are actual provider limits.
                unlisted_quota_windows: UnlistedQuotaWindows::EnforceAtFullUse,
            },
            Self::Claude => &ProviderProperties {
                display_name: "Claude",
                cli_name: "Claude Code",
                brand_key: "anthropic",
                model_menu_order: 0,
                executable: "claude",
                multiple_accounts: true,
                duration_slot_windows: false,
                // Claude's parser keeps unverified model scopes out of observations.
                unlisted_quota_windows: UnlistedQuotaWindows::Skip,
            },
        }
    }

    #[must_use]
    pub(crate) fn usage_snapshot_key(self) -> String {
        self.identity().0.into()
    }

    pub(crate) fn model_catalog(self) -> ModelCatalogDiagnostics {
        ModelCatalogDiagnostics {
            source: match self {
                Self::Codex => ModelCatalogSource::CodexModelList,
                Self::Claude => ModelCatalogSource::ClaudeInitialize,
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
    fn application_properties_preserve_the_two_cli_contracts() {
        let cases = [
            (
                Provider::Codex,
                "codex",
                "Codex",
                "Codex",
                "openai",
                true,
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
                "anthropic",
                ModelCatalogSource::ClaudeInitialize,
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
                }
            );
            assert_eq!(p.multiple_accounts, multiple);
            assert_eq!(p.duration_slot_windows, slots);
            assert_eq!(provider.usage_snapshot_key(), snapshot_key);
            assert_eq!(provider.model_catalog().source, catalog_source);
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
