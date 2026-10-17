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
                    (Self::Claude, "skills") => Some("연결할 때 확인한 사용자·작업 경로의 지침형 스킬을 상속합니다. 중첩 경로의 자동 탐색과 모델·effort·권한 변경, 별도 실행, hook·명령 치환은 허용하지 않습니다."),
                    (_, "user_instructions" | "project_instructions" | "skills") => None,
                    (_, "hooks") => Some("사용자 hook이 Sitta의 승인보다 먼저 실행을 허용하거나 추적할 수 없는 프로세스를 만들 수 있어 비활성화합니다."),
                    (_, _) => Some("외부 도구의 과금·권한·종료 확인을 집행할 수 없어 플러그인과 MCP를 비활성화합니다."),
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
