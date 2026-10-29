use anyhow::Result;
use app_core::conversations::ConversationPermission;
use app_core::work::Question;
use app_core::Store;
use serde::Serialize;

/// Location for navigation and view-side exclusion. Task-wide requests may have
/// no job/conversation; a standalone conversation has no task or job.
#[derive(Clone, Debug, Serialize)]
pub struct WaitingScope {
    pub task_id: Option<i64>,
    pub job_id: Option<i64>,
    pub conversation_id: Option<i64>,
}

/// A tagged request lets later approval/acceptance kinds join the same list.
/// Answer through the owning API; this display record never grants authority.
#[derive(Clone, Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WaitingRequest {
    Question { question: Question },
    Approval { approval: ConversationPermission },
}

#[derive(Clone, Debug, Serialize)]
pub struct WaitingItem {
    pub id: String,
    pub scope: WaitingScope,
    #[serde(flatten)]
    pub request: WaitingRequest,
}

pub(super) fn collect(
    store: &Store,
    approvals: Vec<(i64, ConversationPermission)>,
) -> Result<Vec<WaitingItem>> {
    let mut waiting = Vec::new();
    for question in store.open_work_questions()? {
        let job = store.work_job(question.job_id)?;
        waiting.push(WaitingItem {
            id: format!("question:{}", question.id),
            scope: WaitingScope {
                task_id: Some(question.task_id),
                job_id: Some(question.job_id),
                conversation_id: Some(job.conversation_id),
            },
            request: WaitingRequest::Question { question },
        });
    }
    for (conversation, approval) in approvals {
        let job = store.conversation_work_job(conversation)?;
        waiting.push(WaitingItem {
            id: format!(
                "approval:{conversation}:{}:{}",
                approval.run_id, approval.receipt
            ),
            scope: WaitingScope {
                task_id: job.as_ref().map(|job| job.task_id),
                job_id: job.as_ref().map(|job| job.id),
                conversation_id: Some(conversation),
            },
            request: WaitingRequest::Approval { approval },
        });
    }
    Ok(waiting)
}
