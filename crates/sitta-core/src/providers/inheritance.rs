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
                let inherited = matches!(item, "user_instructions" | "project_instructions" | "skills");
                let reason = match (self, item) {
                    (Self::Claude, "skills") => Some("Inherits instruction skills from user and workspace sources verified at connection. Nested discovery, model, effort or permission changes, separate executions, hooks and command substitution are not supported."),
                    (_, "user_instructions" | "project_instructions" | "skills") => None,
                    (_, "hooks") => Some("User hooks are disabled because they can approve actions before Sitta responds or start processes Sitta cannot track."),
                    (_, _) => Some("Plugins and MCP are disabled because Sitta cannot enforce billing, permissions and termination confirmation for external tools."),
                };
                InheritanceItem {
                    item: item.into(),
                    state: if inherited { InheritanceState::Inherited } else { InheritanceState::Isolated },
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
                if item.state == InheritanceState::Isolated {
                    assert!(item.reason.is_some());
                }
                assert!(item
                    .reason
                    .as_ref()
                    .is_none_or(|reason| reason.is_ascii() && !reason.is_empty()));
                assert_eq!(
                    item.state == InheritanceState::Inherited,
                    matches!(
                        item.item.as_str(),
                        "user_instructions" | "project_instructions" | "skills"
                    )
                );
            }
        }
        assert_eq!(
            Provider::Codex.inheritance()[0].state,
            InheritanceState::Inherited
        );
    }
}
