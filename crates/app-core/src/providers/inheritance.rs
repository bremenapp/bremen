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
    pub fn inheritance(self) -> Vec<InheritanceItem> {
        ["user_instructions", "project_instructions", "skills", "plugins", "mcp", "hooks"]
            .into_iter()
            .map(|item| InheritanceItem {
                item: item.into(),
                state: InheritanceState::Inherited,
                reason: match item {
                    "mcp" | "plugins" => Some("Uses configured platform integrations. External service charges are outside the app's model usage caps and are unreported unless the service provides them."),
                    "hooks" => self.properties().hooks_note,
                    _ => None,
                }.map(str::to_owned),
            }).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_connections_preserve_platform_customizations_and_explain_cost_scope() {
        for provider in [Provider::Codex, Provider::Claude, Provider::Antigravity] {
            let items = provider.inheritance();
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
