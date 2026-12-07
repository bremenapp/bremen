//! A task where one role works alone: the model of its next turn, and handing it to a team in
//! the same folder. Neither runs while a turn is active, and both keep the conversation and its
//! records.
use crate::{
    store, CrewSelection, Effort, ExecutionPreferences, ExecutionSelection, ModelCapabilities,
    ModelId, Preference, Speed, Store, TaskModelChange,
};
use anyhow::{ensure, Context, Result};
use rusqlite::{params, TransactionBehavior};
use serde::Serialize;

const LIMIT_FIRST: &str = "Answer the usage limit question first; it can switch the model";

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
        let mut flow = crate::orchestration::storage::read_state(&tx, id)?
            .context("The chat is not prepared")?;
        ensure!(
            flow.revision == expected && flow.active.is_none(),
            "Finish or stop the chat turn before changing its model"
        );
        // The question answers the request it stopped; a new model would
        // leave no answer, not even stop, that matches it.
        ensure!(crate::limits::read(&tx, id)?.is_none(), LIMIT_FIRST);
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

    /// Hand a task where one role worked alone to a team in the same folder.
    /// The conversation, history and work folder stay; the next Lead turn
    /// starts a new read-only session because its assignment changes.
    pub fn hand_to_team(&mut self, id: i64, expected: i64, crew: &CrewSelection) -> Result<()> {
        ensure!(!crew.alone(), "Choose a team");
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let task = store::task(&tx, id)?;
        store::workspace_free(&tx, &task.workspace)?;
        ensure!(
            crate::task_plan::is_chat(&tx, id)?,
            "A team already works on this task"
        );
        ensure!(
            matches!(
                task.state,
                crate::TaskState::Ready | crate::TaskState::Waiting | crate::TaskState::Completed
            ),
            "Resume or finish the stopped turn before handing the task to a team"
        );
        let mut flow = crate::orchestration::storage::read_state(&tx, id)?
            .context("The task is not prepared")?;
        ensure!(
            flow.revision == expected && flow.active.is_none(),
            "Finish or stop the turn before handing the task to a team"
        );
        ensure!(crate::limits::read(&tx, id)?.is_none(), LIMIT_FIRST);
        let reference = crate::crews::select(&tx, crew)?;
        crate::crews::attach(&tx, id, reference)?;
        let config = crate::crews::revision(&tx, reference)?;
        crate::accounts::capture_labels(&tx, id, &config.config)?;
        crate::task_plan::mark_team(&tx, id)?;
        // No step is active, so the idle or finished task reopens for the Lead.
        store::state(&tx, id, crate::TaskState::Ready)?;
        seat_lead(
            &mut flow,
            &config,
            "Continue the saved conversation as the Lead of this task. Choose the needed roles from the team.",
            "The user handed the task to a team",
        )?;
        crate::orchestration::storage::update(&tx, &mut flow)?;
        store::audit(&tx, id, None, "handed_to_team", &reference)?;
        tx.commit()?;
        Ok(())
    }
}

/// Seat the team's Lead on a conversation one role had alone: the next turn
/// is the Lead's, with the given instruction and no leftover question.
pub(crate) fn seat_lead(
    flow: &mut crate::orchestration::Workflow,
    crew: &crate::CrewRevision,
    feedback: &str,
    reason: &str,
) -> Result<()> {
    let lead = crew
        .config
        .orchestrator
        .as_deref()
        .context("The team has no Lead")?;
    flow.crew = crew.reference;
    flow.feedback = feedback.into();
    flow.source = crate::orchestration::ModelRequest::configured(
        crew,
        lead,
        None,
        flow.feedback.clone(),
        reason.into(),
    )?;
    flow.orchestration_request = Some(flow.source.clone());
    flow.action = crate::orchestration::Action::Model {
        request: flow.source.clone(),
    };
    flow.active = None;
    flow.workspace_conflict = None;
    flow.question_options.clear();
    flow.question_loop_rounds = None;
    flow.team_proposal = None;
    flow.next_instruction = None;
    // An Auto team starts with the Lead alone, which proposes the rest.
    flow.auto_team =
        (crew.config.composition == crate::CompositionKind::Auto).then(Default::default);
    Ok(())
}
