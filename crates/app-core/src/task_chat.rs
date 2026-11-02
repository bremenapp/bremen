use crate::{
    store, Effort, ExecutionPreferences, ExecutionSelection, ModelCapabilities, ModelId,
    Preference, Speed, Store, TaskModelChange,
};
use anyhow::{ensure, Context, Result};
use rusqlite::{params, TransactionBehavior};
use serde::Serialize;

#[derive(Clone, Debug, Serialize)]
pub struct ChatSettings {
    pub task_id: i64,
    pub revision: i64,
    pub model: ModelId,
    pub effort: Effort,
}
impl Store {
    pub fn chat_settings(&self, id: i64) -> Result<ChatSettings> {
        ensure!(self.is_standalone_chat(id)?, "Select a standalone chat");
        let crew = self.task_crew_revision(id)?;
        let lead = crew
            .config
            .orchestrator
            .as_deref()
            .context("The chat model is missing")?;
        let (model, effort) = crew.config.configured_execution(lead, None)?;
        Ok(ChatSettings {
            task_id: id,
            revision: self
                .workflow(id)?
                .context("The chat is not prepared")?
                .revision,
            model,
            effort,
        })
    }
    /// Update the next idle chat turn. Existing messages, timeline identities and
    /// provider receipts remain unchanged, including when returning to a model.
    pub fn set_chat_model(
        &mut self,
        id: i64,
        expected: i64,
        model: ModelId,
        effort: Effort,
        catalog: &[ModelCapabilities],
    ) -> Result<ChatSettings> {
        let previous = self.chat_settings(id)?;
        ensure!(
            previous.revision == expected,
            "The chat changed. Reload it before changing its model"
        );
        let selection = ExecutionSelection::resolve(
            ExecutionPreferences {
                model: Preference::Fixed(model.clone()),
                effort: Preference::Fixed(effort.clone()),
                speed: Speed::Standard,
            },
            &model,
            effort.clone(),
            "The user selected the chat model".into(),
            catalog,
        )?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let task = store::task(&tx, id)?;
        store::workspace_free(&tx, &task.workspace)?;
        ensure!(
            crate::task_plan::is_chat(&tx, id)?,
            "The chat was already promoted to a task"
        );
        let mut flow =
            crate::orchestration::storage::read(&tx, id)?.context("The chat is not prepared")?;
        ensure!(
            flow.revision == expected && flow.active.is_none(),
            "Finish or stop the chat turn before changing its model"
        );
        let role = flow.source.role.clone();
        let change = TaskModelChange {
            function: None,
            speed: Speed::Standard,
            role: role.clone(),
            previous: previous.model,
            model: model.clone(),
            effort: selection.effort,
            at_ms: store::now()?,
            reason: "The user selected the chat model".into(),
        };
        tx.execute(
            "INSERT INTO task_model_changes(task_id,role,data) VALUES(?1,?2,?3)",
            params![id, role, store::encode(&change)?],
        )?;
        flow.source.model = model.clone();
        flow.source.effort = effort.clone();
        flow.source.speed = Speed::Standard;
        if let Some(request) = &mut flow.orchestration_request {
            request.model = model.clone();
            request.effort = effort.clone();
            request.speed = Speed::Standard;
        }
        if let crate::orchestration::Action::Model { request } = &mut flow.action {
            request.model = model;
            request.effort = effort;
            request.speed = Speed::Standard;
        }
        crate::orchestration::storage::update(&tx, &mut flow)?;
        store::audit(&tx, id, None, "chat_model_changed", &change)?;
        tx.commit()?;
        self.chat_settings(id)
    }
}
