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
                    (Self::Codex, "hooks") => Some("권한 hook이 Sitta의 승인 응답보다 먼저 허용하거나 추적할 수 없는 프로세스를 실행할 수 있어 비활성화합니다."),
                    (Self::Codex, _) => Some("외부 도구의 과금·권한·종료 확인을 집행할 수 없어 플러그인과 MCP를 비활성화합니다."),
                    (Self::Claude, "user_instructions" | "project_instructions") => Some("지원 CLI의 지침 자동 탐색은 일반 설정 출처와 함께 켜집니다. 이 경로가 인증·환경 설정과 플러그인도 불러오므로 격리합니다."),
                    (Self::Claude, "skills") => Some("스킬의 모델·effort 변경과 별도 에이전트 실행을 현재 Sitta 승인 경로에서 중개하지 못해 격리합니다."),
                    (Self::Claude, "hooks") => Some("권한 hook이 Sitta의 승인 응답보다 먼저 허용하거나 별도 프로세스를 실행할 수 있어 비활성화합니다."),
                    (Self::Claude, _) => Some("외부 도구의 과금·권한·종료 확인을 집행할 수 없어 플러그인과 MCP를 비활성화합니다."),
                    (Self::Gemini, _) => Some("사용자·프로젝트 설정이 과금 경로와 승인 hook의 인수·순서를 바꿀 수 있어 별도 설정 디렉터리와 Sitta gate를 사용합니다."),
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
