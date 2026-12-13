//! Validate a provider reply before consuming the pending request.
use super::task_controller::{Action, State};
use crate::providers::{ApprovalDecision, ApprovalResponse};
use crate::Store;
use anyhow::{bail, ensure, Context, Result};

impl State {
    pub(super) fn respond(
        &mut self,
        store: &mut Store,
        task_id: i64,
        session: &str,
        action: Action,
    ) -> Result<()> {
        let prompt = self
            .pending
            .as_ref()
            .context("This request has already been handled")?;
        let answer = match action {
            Action::RespondNative {
                request_id,
                response,
                instructions,
                for_task,
                ..
            } => {
                ensure!(
                    prompt.id == request_id && self.answer.is_none(),
                    "This request belongs to another execution"
                );
                ensure!(!self.cancelling, "A cancelled execution cannot be approved");
                let approval = prompt
                    .approval
                    .as_ref()
                    .context("Choose a native approval option for this request")?;
                let response = if for_task {
                    approval
                        .allowed_for_task()
                        .context("Allow for this task covers only a push or a PR request")?
                } else {
                    approval.choice_response(&response)?
                };
                if let Some(text) = instructions.filter(|text| !text.trim().is_empty()) {
                    ensure!(
                        response.decision == ApprovalDecision::Decline,
                        "Instructions can accompany only a declined request"
                    );
                    store.send_message_at(
                        task_id,
                        &format!("approval-{session}-{request_id}"),
                        &text,
                        None,
                    )?;
                }
                if for_task {
                    crate::push_permission::allow(&store.db, task_id)?;
                }
                response
            }
            Action::RespondElicitation {
                request_id,
                decision,
                content,
                ..
            } => {
                let approval = prompt
                    .approval
                    .as_ref()
                    .filter(|approval| approval.takes_form());
                ensure!(
                    approval.is_some() && prompt.id == request_id && self.answer.is_none(),
                    "This form response belongs to another request"
                );
                ensure!(!self.cancelling, "A cancelled execution cannot be answered");
                ensure!(
                    serde_json::to_vec(&content)?.len() <= 256 * 1024,
                    "The form response exceeds the input limit"
                );
                let decision = decision.into();
                if let Some(approval) = approval {
                    approval.validate_answer(decision, content.as_ref())?;
                }
                ApprovalResponse {
                    decision,
                    content,
                    answered: None,
                }
            }
            Action::Respond {
                request_id, accept, ..
            } => {
                ensure!(
                    prompt.id == request_id && self.answer.is_none(),
                    "This request was already handled or belongs to another execution"
                );
                ensure!(!self.cancelling, "A cancelled execution cannot be approved");
                let decision = if accept {
                    ApprovalDecision::Approve
                } else {
                    ApprovalDecision::Decline
                };
                if let Some(approval) = &prompt.approval {
                    approval.validate_answer(decision, None)?;
                }
                decision.into()
            }
            _ => bail!("Expected a provider response"),
        };
        self.pending = None;
        self.answer = Some(answer);
        self.changed();
        Ok(())
    }
}
