use super::Provider;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InheritanceState {
    Inherited,
    Isolated,
}

/// Adapter behavior, not an inventory of installed customizations. Inherited
/// means the CLI resolves its own sources; Sitta does not copy or edit them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InheritanceItem {
    pub item: String,
    pub state: InheritanceState,
    pub reason: Option<String>,
}

impl Provider {
    pub fn inheritance(self) -> Vec<InheritanceItem> {
        ["user_instructions", "project_instructions", "skills", "plugins", "mcp", "hooks"]
            .into_iter()
            .map(|item| {
                let reason = match (self, item) {
                    (Self::Codex, "user_instructions" | "project_instructions" | "skills") => None,
                    (Self::Codex, "hooks") => Some("Permission hooks are disabled because they can approve actions before Sitta responds or start processes Sitta cannot track."),
                    (Self::Codex, _) => Some("Plugins and MCP are disabled because Sitta cannot enforce billing, permissions and termination confirmation for external tools."),
                    (Self::Claude, "user_instructions" | "project_instructions") => Some("Instruction discovery in the supported CLI also loads general settings, including authentication, environment settings and plugins. This path remains isolated."),
                    (Self::Claude, "skills") => Some("Skills remain isolated because Sitta's approval path cannot mediate their model and effort changes or separate agent executions."),
                    (Self::Claude, "hooks") => Some("Permission hooks are disabled because they can approve actions before Sitta responds or start separate processes."),
                    (Self::Claude, _) => Some("Plugins and MCP are disabled because Sitta cannot enforce billing, permissions and termination confirmation for external tools."),
                    (Self::Gemini, _) => Some("User and project settings can change billing paths and approval hook arguments or order. Sitta uses a separate settings directory and its own approval gate."),
                };
                InheritanceItem {
                    item: item.into(),
                    state: if reason.is_some() { InheritanceState::Isolated } else { InheritanceState::Inherited },
                    reason: reason.map(str::to_owned),
                }
            }).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn every_isolated_source_explains_its_execution_boundary() {
        for provider in [Provider::Codex, Provider::Claude, Provider::Gemini] {
            let items = provider.inheritance();
            assert_eq!(items.len(), 6);
            for item in items {
                assert!(item
                    .reason
                    .as_ref()
                    .is_none_or(|reason| reason.is_ascii() && !reason.is_empty()));
                assert_eq!(
                    item.reason.is_some(),
                    item.state == InheritanceState::Isolated
                );
            }
        }
        assert_eq!(
            Provider::Codex.inheritance()[0].state,
            InheritanceState::Inherited
        );
    }
}
