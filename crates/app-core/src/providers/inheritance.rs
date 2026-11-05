use super::Provider;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InheritanceState {
    Inherited,
    Isolated,
}

/// Adapter behavior, not an inventory of installed customizations. Inherited
/// means the CLI resolves its own sources; the app does not edit the source configuration.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InheritanceItem {
    pub item: String,
    pub state: InheritanceState,
    pub reason: Option<String>,
}

impl Provider {
    #[must_use]
    pub fn inheritance(self, inherit_extensions: bool) -> Vec<InheritanceItem> {
        ["user_instructions", "project_instructions", "skills", "plugins", "mcp", "hooks"]
            .into_iter()
            .map(|item| InheritanceItem {
                item: item.into(),
                state: if self == Provider::Claude && !inherit_extensions && matches!(item, "skills" | "plugins" | "mcp") {
                    InheritanceState::Isolated
                } else {
                    InheritanceState::Inherited
                },
                reason: match item {
                    "skills" | "plugins" | "mcp" if self == Provider::Claude && !inherit_extensions => Some("Disabled for new tasks in Settings. User instructions, settings and their hooks still load."),
                    "mcp" | "plugins" => Some("Uses configured platform integrations. External service charges are outside the app's model usage caps and are unreported unless the service provides them."),
                    _ => None,
                }.map(str::to_owned),
            }).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn disabled_extensions_keep_instructions_hooks_and_codex_inherited() {
        for provider in Provider::ALL {
            for item in provider.inheritance(false) {
                let isolated = provider == Provider::Claude
                    && matches!(item.item.as_str(), "skills" | "plugins" | "mcp");
                assert_eq!(item.state == InheritanceState::Isolated, isolated);
                assert!(!isolated || item.reason.is_some());
            }
        }
    }

    #[test]
    fn native_connections_preserve_platform_customizations_and_explain_cost_scope() {
        for provider in Provider::ALL {
            let items = provider.inheritance(true);
            assert_eq!(items.len(), 6);
            assert!(items
                .iter()
                .all(|item| item.state == InheritanceState::Inherited));
            let extension_items = items
                .iter()
                .filter(|item| matches!(item.item.as_str(), "mcp" | "plugins"));
            for item in extension_items {
                assert!(item
                    .reason
                    .as_deref()
                    .is_some_and(|r| r.contains("outside the app's model usage caps")));
            }
        }
    }
}
