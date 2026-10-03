use super::*;
use crate::proposal::{Issue, Rejected};

/// The latest rejected proposal and the causes already seen since the last
/// accepted decision or explicit user direction. Opening it never runs a model.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DecisionRepair {
    pub attempt_id: i64,
    pub reason: String,
    pub rejected_response: String,
    pub repeated: bool,
    seen: Vec<Issue>,
}

impl DecisionRepair {
    pub(super) fn new(
        previous: Option<&Self>,
        attempt_id: i64,
        error: &Rejected,
        response: &str,
    ) -> Self {
        let mut seen = previous.map_or_else(Vec::new, |p| p.seen.clone());
        let repeated = seen.contains(&error.issue);
        if !repeated {
            seen.push(error.issue);
        }
        Self {
            attempt_id,
            reason: error.reason.clone(),
            rejected_response: response.into(),
            repeated,
            seen,
        }
    }

    pub fn status(&self) -> String {
        if self.repeated {
            format!("같은 종류의 응답 오류가 반복돼 보완을 멈췄습니다: {}. 후속 메시지로 작업 방향을 알려 주세요", self.reason)
        } else {
            format!("모델 응답을 보완할 준비가 됐습니다: {}. 실행하면 같은 담당 모델이 저장된 작업을 확인해 이어갑니다", self.reason)
        }
    }
}

pub(super) fn reject(
    store: &mut Store,
    flow: &mut Workflow,
    attempt: i64,
    input_command: Option<i64>,
    response: &str,
    error: anyhow::Error,
) -> Result<Status> {
    let Some(rejected) = error.downcast_ref::<Rejected>() else {
        return Err(error);
    };
    store.reject_workflow_decision(flow, attempt, input_command, response, rejected)?;
    let repair = flow.decision_repair.as_ref().unwrap();
    Ok(if repair.repeated {
        Status::Paused(repair.status())
    } else {
        Status::Advanced
    })
}
