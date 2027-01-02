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
            .map(|item| {
                let isolated = match item {
                    "hooks" => true,
                    "plugins" | "mcp" if self == Provider::Codex => true,
                    "skills" | "plugins" | "mcp" => self == Provider::Claude && !inherit_extensions,
                    _ => false,
                };
                let reason = match item {
                    "hooks" => Some("Bremen does not run personal hooks."),
                    _ if self == Provider::Codex && isolated => Some("Bremen disables personal Codex integrations."),
                    _ if isolated => Some("Off for new chats. Git tasks always disable Claude extensions."),
                    "mcp" | "plugins" => Some("Only available in one-role chats without Git. External service charges are outside the app's model usage caps."),
                    "skills" if self == Provider::Claude => Some("Only available in one-role chats without Git."),
                    _ => None,
                };
                InheritanceItem {
                    item: item.into(),
                    state: if isolated { InheritanceState::Isolated } else { InheritanceState::Inherited },
                    reason: reason.map(str::to_owned),
                }
            }).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_extension_switch_only_affects_claude_chat_integrations() {
        for provider in Provider::ALL {
            for enabled in [false, true] {
                let items = provider.inheritance(enabled);
                let isolated: Vec<_> = items
                    .iter()
                    .filter(|i| i.state == InheritanceState::Isolated)
                    .map(|i| {
                        assert!(i.reason.is_some());
                        i.item.as_str()
                    })
                    .collect();
                let expected = match provider {
                    Provider::Claude if enabled => vec!["hooks"],
                    Provider::Claude => vec!["skills", "plugins", "mcp", "hooks"],
                    Provider::Codex => vec!["plugins", "mcp", "hooks"],
                };
                assert_eq!(isolated, expected);
                if enabled && provider == Provider::Claude {
                    for item in items
                        .iter()
                        .filter(|i| matches!(i.item.as_str(), "plugins" | "mcp"))
                    {
                        assert!(item
                            .reason
                            .as_deref()
                            .unwrap()
                            .contains("outside the app's model usage caps"));
                    }
                }
            }
        }
    }
}
