//! Durable usage-limit questions. Only an explicit user decision authorizes a
//! wait or a model change; runtime policy and stop evidence still gate execution.
//! One answer may also go to the other tasks stopped by the same cause: the
//! same provider, account and window (E40).
use crate::store;
use crate::store::Store;
use crate::{
    CrewRevision, Effort, ExecutionPreferences, ModelCapabilities, ModelId, Policy, Preference,
    Speed, TaskState,
};
use anyhow::{ensure, Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

/// A role and the model and effort it continues on for this task.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoleModelChoice {
    pub role: String,
    pub model: ModelId,
    pub effort: Effort,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LimitQuestion {
    #[serde(default)]
    pub window: Option<String>,
    #[serde(default)]
    pub can_continue: bool,
    pub role: String,
    /// The role's name in the task's team, for the sentence the user reads;
    /// older questions without it fall back to the role id.
    #[serde(default)]
    pub role_name: Option<String>,
    pub model: ModelId,
    #[serde(default)]
    pub effort: Option<Effort>,
    pub resets_ms: i64,
    pub reason: String,
    pub models: Vec<ModelCapabilities>,
    pub waiting: bool,
    /// The stopped model was chosen for this task alone, so a new default
    /// account would not move the role's next call. Read fresh, never saved.
    #[serde(default, skip_deserializing)]
    pub chosen_for_task: bool,
}
impl LimitQuestion {
    #[must_use]
    pub fn text(&self) -> String {
        let role = self.role_name.as_deref().unwrap_or(&self.role);
        match self.window.as_deref() {
            Some(window) => format!(
                "{role} reached the usage limit for the {} window.",
                window_label(window)
            ),
            None => format!("{role} reached a usage limit."),
        }
    }
    pub(crate) fn parse(&self, answer: &str) -> Result<LimitChoice> {
        match answer.trim() {
            "기다리기" | "리셋까지 기다리기" | "wait" => Ok(LimitChoice::Wait),
            "이 작업만 100%까지 계속" | "continue_to_100" => Ok(LimitChoice::ContinueTo100),
            "멈추기" | "stop" => Ok(LimitChoice::Stop),
            "다시 확인" | "retry" => Ok(LimitChoice::Retry),
            value => {
                let (value, effort) = match value.split_once(" / effort ") {
                    Some((model, "model_defined")) => (model, Some(Effort::ModelDefined)),
                    Some((model, level)) => (model, Some(Effort::Level(level.trim().into()))),
                    None => (value, None),
                };
                let index = value
                    .strip_prefix("모델 ")
                    .or_else(|| value.strip_prefix("model "))
                    .unwrap_or(value)
                    .parse::<usize>()
                    .ok()
                    .and_then(|v| v.checked_sub(1))
                    .context("Reply with wait, continue_to_100, a model number, or stop")?;
                let model = self
                    .models
                    .get(index)
                    .context("Select a model number from the current question")?
                    .model
                    .clone();
                Ok(LimitChoice::Switch { model, effort })
            }
        }
    }
}

/// A provider window as people say it: `300m` and `five_hour` are the 5-hour
/// window, `10080m` and `seven_day` the 7-day one.
fn window_label(window: &str) -> String {
    if let Some(minutes) = window.strip_suffix('m').and_then(|m| m.parse::<u64>().ok()) {
        return if minutes > 0 && minutes % 1440 == 0 {
            format!("{}-day", minutes / 1440)
        } else {
            format!("{}-hour", (minutes / 60).max(1))
        };
    }
    match window {
        "five_hour" => "5-hour".into(),
        "seven_day" => "7-day".into(),
        other => other.replace('_', " "),
    }
}

/// What stopped a task on a limit, for one alert per cause: the provider,
/// account and window `same_cause` compares, and when the window resets.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct LimitCause {
    pub provider: String,
    pub account: String,
    pub window: Option<String>,
    /// The window as people say it, such as `5-hour`.
    pub window_label: Option<String>,
    pub resets_ms: i64,
}
impl LimitQuestion {
    #[must_use]
    pub fn cause(&self) -> LimitCause {
        LimitCause {
            provider: self.model.provider.clone(),
            account: self.model.account.clone(),
            window: self.window.clone(),
            window_label: self.window.as_deref().map(window_label),
            resets_ms: self.resets_ms,
        }
    }
}

/// Another task waiting on a limit with the same cause as the asking task's:
/// the same provider, account and window.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SameCauseLimit {
    pub task_id: i64,
    pub title: String,
    /// The model that stopped there.
    pub model: ModelId,
    /// The models its question offers instead.
    pub models: Vec<ModelId>,
    pub resets_ms: i64,
    /// It already waits for the reset.
    pub waiting: bool,
    /// Its stopped model was chosen for that task alone.
    pub chosen_for_task: bool,
}
impl SameCauseLimit {
    /// What this task takes from the asking task's answer. A switch maps the
    /// asking task's stopped model to the chosen one, so a task stopped on
    /// that model switches when its question offers the chosen model, and
    /// any other waits. A new default account carries over the same way,
    /// to a task stopped on that model whose question offers it on the new
    /// account. Only Wait, a switch and a new default carry over.
    #[must_use]
    pub fn answer(&self, stopped: &ModelId, choice: &LimitChoice) -> Option<LimitChoice> {
        match choice {
            LimitChoice::Switch { model, .. }
                if &self.model == stopped && self.models.contains(model) =>
            {
                Some(choice.clone())
            }
            LimitChoice::DefaultAccount { account }
                if &self.model == stopped
                    && !self.chosen_for_task
                    && self.models.contains(&ModelId {
                        account: account.clone(),
                        ..stopped.clone()
                    }) =>
            {
                Some(choice.clone())
            }
            LimitChoice::Switch { .. } | LimitChoice::DefaultAccount { .. } | LimitChoice::Wait
                if !self.waiting =>
            {
                Some(LimitChoice::Wait)
            }
            _ => None,
        }
    }
}

/// The other tasks waiting on a limit with the same cause, oldest first.
pub(crate) fn same_cause(
    db: &Connection,
    task: i64,
    question: &LimitQuestion,
) -> Result<Vec<SameCauseLimit>> {
    let Some(window) = &question.window else {
        return Ok(Vec::new());
    };
    let mut query = db.prepare_cached(
        "SELECT l.task_id,l.data,coalesce((SELECT title FROM task_details WHERE task_id=t.id),
            (SELECT title FROM orchestration_facts WHERE task_id=t.id),substr(t.request,1,180))
         FROM task_limits l JOIN tasks t ON t.id=l.task_id
         WHERE l.task_id<>?1 AND NOT EXISTS(SELECT 1 FROM task_trash WHERE task_id=t.id)
         ORDER BY l.task_id",
    )?;
    let rows = query.query_map([task], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
        ))
    })?;
    let mut same = Vec::new();
    for row in rows {
        let (task_id, data, title) = row?;
        let other: LimitQuestion = store::decode(data)?;
        if other.model.provider == question.model.provider
            && other.model.account == question.model.account
            && other.window.as_ref() == Some(window)
        {
            let chosen_for_task = task_changes(db, task_id)?
                .iter()
                .any(|change| change.role == other.role && change.model == other.model);
            same.push(SameCauseLimit {
                task_id,
                title,
                models: other.models.into_iter().map(|c| c.model).collect(),
                model: other.model,
                resets_ms: other.resets_ms,
                waiting: other.waiting,
                chosen_for_task,
            });
        }
    }
    Ok(same)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "choice", rename_all = "snake_case")]
pub enum LimitChoice {
    #[serde(rename = "continue_to_100")]
    ContinueTo100,
    Wait,
    Switch {
        model: ModelId,
        #[serde(default)]
        effort: Option<Effort>,
    },
    Stop,
    /// Try the same model again now; admission reads usage fresh and asks
    /// again if the limit still holds.
    Retry,
    /// Make another account of the stopped model's subscription its default
    /// (E49). The stopped call runs the same model on it; the task records
    /// no model change of its own.
    DefaultAccount {
        account: String,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TaskModelChange {
    #[serde(default)]
    pub function: Option<String>,
    #[serde(default)]
    pub speed: Speed,
    pub role: String,
    pub previous: ModelId,
    pub model: ModelId,
    pub effort: Effort,
    pub at_ms: i64,
    pub reason: String,
}

pub(crate) fn read(db: &Connection, task: i64) -> Result<Option<LimitQuestion>> {
    let Some(data) = db
        .query_row(
            "SELECT data FROM task_limits WHERE task_id=?1",
            [task],
            |r| r.get::<_, String>(0),
        )
        .optional()?
    else {
        return Ok(None);
    };
    let mut question: LimitQuestion = store::decode(data)?;
    question.chosen_for_task = task_changes(db, task)?
        .iter()
        .any(|change| change.role == question.role && change.model == question.model);
    Ok(Some(question))
}

/// The task's model changes that still apply: the latest per role and
/// function, after the task last switched teams.
fn task_changes(db: &Connection, task_id: i64) -> Result<Vec<TaskModelChange>> {
    db.prepare_cached("SELECT data FROM task_model_changes WHERE id IN (SELECT max(id) FROM task_model_changes WHERE task_id=?1 AND id>coalesce((SELECT models_after FROM task_teams WHERE task_id=?1),0) GROUP BY role,json_extract(data,'$.function'))")?
        .query_map([task_id], |r| r.get::<_, String>(0))?
        .map(|data| store::decode(data?))
        .collect()
}

pub(crate) fn effective_execution(db: &Connection, task_id: i64) -> Result<CrewRevision> {
    let task = store::task_including_trash(db, task_id)?;
    let mut crew = crate::crews::revision(db, task.crew.context("task has no configuration")?)?;
    // Changes made before the task switched teams belong to the old team.
    for change in task_changes(db, task_id)? {
        crew.config.runtime_models.insert(
            change
                .function
                .as_ref()
                .map_or_else(|| change.role.clone(), |f| format!("{}/{f}", change.role)),
            ExecutionPreferences {
                speed: change.speed,
                model: Preference::Fixed(change.model),
                effort: Preference::Fixed(change.effort),
            },
        );
    }
    Ok(crew)
}

/// Bind fresh task-only exceptions to an otherwise unchanged global policy.
pub(crate) fn apply_grants(db: &Connection, task_id: i64, policy: &mut Policy) -> Result<()> {
    for model in &mut policy.models {
        for limit in &mut model.limits {
            limit.continue_until_reset = None;
        }
    }
    let mut query =
        db.prepare_cached("SELECT model,window,resets_ms FROM task_quota_grants WHERE task_id=?1")?;
    let rows = query.query_map([task_id], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, i64>(2)?,
        ))
    })?;
    for row in rows {
        let (model, window, reset) = row?;
        let model: ModelId = store::decode(model)?;
        if let Some(rule) = policy.models.iter_mut().find(|r| r.model == model) {
            if let Some(limit) = rule.limits.iter_mut().find(|l| l.window == window) {
                limit.continue_until_reset = Some(reset);
            }
        }
    }
    Ok(())
}

impl Store {
    pub fn limit_question(&self, task: i64) -> Result<Option<LimitQuestion>> {
        read(&self.db, task)
    }

    /// The other tasks waiting on a limit with the same cause as this task's.
    pub fn same_cause_limits(&self, task: i64) -> Result<Vec<SameCauseLimit>> {
        read(&self.db, task)?.map_or_else(|| Ok(Vec::new()), |q| same_cause(&self.db, task, &q))
    }

    pub fn task_model_changes(&self, task: i64) -> Result<Vec<TaskModelChange>> {
        self.db
            .prepare("SELECT data FROM task_model_changes WHERE task_id=?1 ORDER BY id")?
            .query_map([task], |r| r.get::<_, String>(0))?
            .map(|r| store::decode(r?))
            .collect()
    }

    /// Effective execution values for this task. `execution_snapshot` remains the
    /// unchanged starting snapshot; explicit model changes are separately saved.
    pub fn task_crew_revision(&self, task: i64) -> Result<CrewRevision> {
        effective_execution(&self.db, task)
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn answer_in(
    db: &Connection,
    task_id: i64,
    revision: i64,
    choice: LimitChoice,
) -> Result<()> {
    use crate::orchestration::{self as flow, storage};
    let task = store::task(db, task_id)?;
    ensure!(
        matches!(task.state, TaskState::Ready | TaskState::Waiting),
        "stop and reconcile before answering the limit question"
    );
    store::workspace_free(db, &task.workspace)?;
    let mut saved = storage::read_state(db, task_id)?.context("task has no workflow")?;
    ensure!(
        saved.revision == revision && saved.active.is_none(),
        "limit question changed; reload before answering"
    );
    let mut question = read(db, task_id)?.context("task is not awaiting a limit decision")?;
    let flow::Action::Model { request } = &mut saved.action else {
        anyhow::bail!("limit question has no pending model request");
    };
    ensure!(
        request.role == question.role && request.model == question.model,
        "limit question belongs to another execution"
    );
    match &choice {
        LimitChoice::ContinueTo100 => {
            ensure!(
                question.can_continue && question.resets_ms > store::now()?,
                "Continuing to 100% is unavailable for this question. Refresh the usage limits."
            );
            let window = question
                .window
                .as_ref()
                .context("The usage window is missing")?;
            db.execute("INSERT INTO task_quota_grants(task_id,model,window,resets_ms) VALUES(?1,?2,?3,?4) ON CONFLICT(task_id,model,window) DO UPDATE SET resets_ms=excluded.resets_ms",
                params![task_id, store::encode(&question.model)?, window, question.resets_ms])?;
            store::audit(db, task_id, None, "task_quota_granted", &question)?;
            db.execute("DELETE FROM task_limits WHERE task_id=?1", [task_id])?;
        }
        LimitChoice::Wait => {
            question.waiting = true;
            db.execute(
                "UPDATE task_limits SET data=?2 WHERE task_id=?1",
                params![task_id, store::encode(&question)?],
            )?;
        }
        LimitChoice::Retry => {
            db.execute("DELETE FROM task_limits WHERE task_id=?1", [task_id])?;
        }
        LimitChoice::Stop => {
            saved.stop();
            crate::quit_stop::forget(db, task_id)?;
            store::state(db, task_id, TaskState::Interrupted)?;
            crate::messages::cancel_outstanding(db, task_id, false)?;
            db.execute("DELETE FROM task_limits WHERE task_id=?1", [task_id])?;
        }
        LimitChoice::DefaultAccount { account } => {
            let stopped = question.model.clone();
            ensure!(
                *account != stopped.account,
                "select another account or wait for the reset"
            );
            // Another task stopped by the same cause may have moved the
            // default already.
            ensure!(
                crate::accounts::defaults(db)?
                    .get(&stopped.provider)
                    .is_none_or(|current| *current == stopped.account || current == account),
                "The stopped account is not the default; select another model"
            );
            ensure!(
                !question.chosen_for_task,
                "This role's model was chosen for this task; select another model"
            );
            let model = ModelId {
                account: account.clone(),
                ..stopped.clone()
            };
            ensure!(
                question.models.iter().any(|c| c.model == model),
                "That account does not offer {}",
                model.model
            );
            crate::accounts::set_default_in(db, &stopped.provider, account)?;
            for request in std::iter::once(&mut *request)
                .chain([&mut saved.source])
                .chain(saved.orchestration_request.as_mut())
            {
                if request.model == stopped {
                    request.model = model.clone();
                }
            }
            db.execute("DELETE FROM task_limits WHERE task_id=?1", [task_id])?;
        }
        LimitChoice::Switch { model, effort } => {
            ensure!(
                model != &question.model,
                "select another model or wait for the reset"
            );
            let previous = ExecutionPreferences {
                speed: request.speed,
                model: Preference::Fixed(request.model.clone()),
                effort: Preference::Fixed(effort.clone().unwrap_or(request.effort.clone())),
            };
            let choices = crate::roles::model_execution(model, &previous, &question.models)?;
            let Preference::Fixed(effort) = choices.effort else {
                unreachable!()
            };
            let function = request.function.clone();
            let change = TaskModelChange {
                function,
                speed: request.speed,
                role: request.role.clone(),
                previous: request.model.clone(),
                model: model.clone(),
                effort,
                at_ms: store::now()?,
                reason: "User selected another model after reaching a usage limit".into(),
            };
            request.reason = change.reason.clone();
            save_model_change(db, task_id, &mut saved, &change)?;
            db.execute("DELETE FROM task_limits WHERE task_id=?1", [task_id])?;
        }
    }
    storage::update(db, &mut saved)?;
    store::audit(db, task_id, None, "limit_answered", &choice)?;
    Ok(())
}

/// Saves a user's model change for one of this task's roles and gives it to
/// the saved requests that would start that role next, keeping their
/// instructions and all saved work. Every later proposal is checked against
/// this task's model changes.
#[cfg(target_os = "macos")]
pub(crate) fn save_model_change(
    db: &Connection,
    task_id: i64,
    saved: &mut crate::orchestration::Workflow,
    change: &TaskModelChange,
) -> Result<()> {
    db.execute(
        "INSERT INTO task_model_changes(task_id,role,data) VALUES(?1,?2,?3)",
        params![task_id, change.role, store::encode(change)?],
    )?;
    store::audit(db, task_id, None, "task_model_changed", change)?;
    let pending = match &mut saved.action {
        crate::orchestration::Action::Model { request } => Some(request),
        _ => None,
    };
    for request in pending
        .into_iter()
        .chain([&mut saved.source])
        .chain(saved.orchestration_request.as_mut())
    {
        if request.role == change.role && request.function == change.function {
            request.model = change.model.clone();
            request.effort = change.effort.clone();
        }
    }
    Ok(())
}

#[cfg(target_os = "macos")]
pub(crate) fn answer_text_in(db: &Connection, task: i64, revision: i64, text: &str) -> Result<()> {
    let question = read(db, task)?.context("limit question disappeared")?;
    answer_in(db, task, revision, question.parse(text)?)
}

#[cfg(target_os = "macos")]
impl Store {
    pub fn answer_limit(&mut self, task: i64, revision: i64, choice: LimitChoice) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        answer_in(&tx, task, revision, choice)?;
        tx.commit()?;
        Ok(())
    }

    /// Explicit model refresh while the question stays pending. A changed
    /// catalog invalidates replies to the previous list of model numbers.
    pub fn refresh_limit_models(
        &mut self,
        task: i64,
        revision: i64,
        catalog: &[ModelCapabilities],
    ) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let mut saved =
            crate::orchestration::storage::read_state(&tx, task)?.context("missing workflow")?;
        ensure!(
            saved.revision == revision && saved.active.is_none(),
            "limit question changed"
        );
        let mut question = read(&tx, task)?.context("missing limit question")?;
        question.models = catalog
            .iter()
            .filter(|c| c.model != question.model)
            .cloned()
            .collect();
        question.waiting = false;
        tx.execute(
            "UPDATE task_limits SET data=?2 WHERE task_id=?1",
            params![task, store::encode(&question)?],
        )?;
        crate::orchestration::storage::update(&tx, &mut saved)?;
        tx.commit()?;
        Ok(())
    }
}

#[cfg(target_os = "macos")]
impl Store {
    pub(crate) fn ask_limit(
        &mut self,
        flow: &mut crate::orchestration::Workflow,
        catalog: &[ModelCapabilities],
        limit: &crate::policy::QuotaLimitReached,
    ) -> Result<crate::orchestration::Status> {
        let crate::orchestration::Action::Model { request } = &flow.action else {
            anyhow::bail!("limit needs a model action")
        };
        let role_name = self
            .task_role_identity(flow.task_id, &request.role)?
            .map(|role| role.name);
        let tx = self
            .db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let task = store::task(&tx, flow.task_id)?;
        store::workspace_free(&tx, &task.workspace)?;
        ensure!(
            matches!(task.state, TaskState::Ready | TaskState::Waiting),
            "previous writer cleanup is not confirmed"
        );
        let question = LimitQuestion {
            window: Some(limit.window.clone()),
            can_continue: limit.can_continue,
            role: request.role.clone(),
            role_name,
            model: request.model.clone(),
            effort: Some(request.effort.clone()),
            resets_ms: limit.resets_ms,
            reason: if limit.can_continue {
                "The app usage cap has been reached."
            } else {
                "The provider's usage limit has been reached."
            }
            .into(),
            models: catalog
                .iter()
                .filter(|c| c.model != request.model)
                .cloned()
                .collect(),
            waiting: false,
            chosen_for_task: false,
        };
        // Waiting for the reset is the default while this app session runs.
        // A limit that returns with the same window and reset after one wait
        // stays with the user, so a cached read cannot start a retry loop.
        let waited: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM events WHERE task_id=?1 AND kind='limit_question' \
             AND json_extract(data,'$.waiting')=1 AND json_extract(data,'$.window') IS ?2 \
             AND json_extract(data,'$.resets_ms')=?3)",
            params![task.id, question.window, question.resets_ms],
            |r| r.get(0),
        )?;
        let mut question = question;
        question.waiting = !limit.can_continue || (!waited && question.resets_ms > store::now()?);
        flow.active = None;
        crate::orchestration::storage::update(&tx, flow)?;
        tx.execute("INSERT INTO task_limits VALUES(?1,?2) ON CONFLICT(task_id) DO UPDATE SET data=excluded.data", params![task.id,store::encode(&question)?])?;
        store::state(&tx, task.id, TaskState::Waiting)?;
        store::audit(&tx, task.id, None, "limit_question", &question)?;
        tx.commit()?;
        Ok(if question.waiting {
            crate::orchestration::Status::QuotaWait {
                resets_ms: question.resets_ms,
                reason: question.reason,
            }
        } else {
            crate::orchestration::Status::AwaitingInput(question.text())
        })
    }

    /// A limit wait belongs to the app session that started it. At launch,
    /// hand any wait a crash left behind back to the user, as a quit does.
    pub(crate) fn release_limit_waits(&mut self) -> Result<()> {
        let waiting = self
            .db
            .prepare("SELECT task_id FROM task_limits WHERE json_extract(data,'$.waiting')=1")?
            .query_map([], |r| r.get::<_, i64>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for task in waiting {
            if let Err(error) = self.cancel_task_on_shutdown(task) {
                crate::diagnostic!("limits", "task {task} still waits for its limit: {error:#}");
            }
        }
        Ok(())
    }

    pub(crate) fn limit_status(
        &mut self,
        flow: &mut crate::orchestration::Workflow,
    ) -> Result<Option<crate::orchestration::Status>> {
        let tx = self
            .db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let Some(question) = read(&tx, flow.task_id)? else {
            return Ok(None);
        };
        let saved = crate::orchestration::storage::read_state(&tx, flow.task_id)?
            .context("missing workflow")?;
        ensure!(
            saved.revision == flow.revision && saved.active.is_none(),
            "limit question changed"
        );
        let task = store::task(&tx, flow.task_id)?;
        store::workspace_free(&tx, &task.workspace)?;
        ensure!(
            matches!(task.state, TaskState::Ready | TaskState::Waiting),
            "cleanup remains unconfirmed"
        );
        if !question.waiting {
            return Ok(Some(crate::orchestration::Status::AwaitingInput(
                question.text(),
            )));
        }
        if store::now()? < question.resets_ms {
            return Ok(Some(crate::orchestration::Status::QuotaWait {
                resets_ms: question.resets_ms,
                reason: question.reason,
            }));
        }
        // The user-approved wait has ended. Admission rechecks fresh usage. A
        // remaining limit produces another question, never a silent retry loop.
        tx.execute("DELETE FROM task_limits WHERE task_id=?1", [task.id])?;
        crate::orchestration::storage::update(&tx, flow)?;
        tx.commit()?;
        Ok(None)
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use crate::store;
    use crate::ModelPolicy;
    use crate::QuotaLimit;

    #[test]
    fn a_same_cause_task_takes_a_switch_of_its_own_model_and_otherwise_waits() {
        let id = |model: &str| ModelId {
            provider: "codex".into(),
            account: "a".into(),
            product: "subscription".into(),
            model: model.into(),
        };
        let mut other = SameCauseLimit {
            task_id: 2,
            title: "Other".into(),
            model: id("sol"),
            models: vec![id("opus")],
            resets_ms: 1,
            waiting: false,
            chosen_for_task: false,
        };
        let switch = |model: &str| LimitChoice::Switch {
            model: id(model),
            effort: None,
        };
        let kind = |choice: Option<LimitChoice>| choice.map(|c| store::encode(&c).unwrap());
        assert_eq!(
            kind(other.answer(&id("sol"), &switch("opus"))),
            kind(Some(switch("opus")))
        );
        // Another stopped model, or a model its question does not offer: wait.
        assert_eq!(
            kind(other.answer(&id("astra"), &switch("opus"))),
            kind(Some(LimitChoice::Wait))
        );
        assert_eq!(
            kind(other.answer(&id("sol"), &switch("fable"))),
            kind(Some(LimitChoice::Wait))
        );
        assert_eq!(
            kind(other.answer(&id("sol"), &LimitChoice::Wait)),
            kind(Some(LimitChoice::Wait))
        );
        // The other answers stay with the asking task.
        for choice in [
            LimitChoice::Stop,
            LimitChoice::Retry,
            LimitChoice::ContinueTo100,
        ] {
            assert!(other.answer(&id("sol"), &choice).is_none());
        }
        // A task already waiting needs no second wait, but still switches.
        other.waiting = true;
        assert!(other.answer(&id("sol"), &LimitChoice::Wait).is_none());
        assert!(other.answer(&id("astra"), &switch("opus")).is_none());
        assert!(other.answer(&id("sol"), &switch("opus")).is_some());
    }

    #[test]
    fn limit_sentence_names_the_role_and_window() {
        assert_eq!(window_label("300m"), "5-hour");
        assert_eq!(window_label("10080m"), "7-day");
        assert_eq!(window_label("five_hour"), "5-hour");
        assert_eq!(window_label("seven_day_opus"), "seven day opus");
        let mut question: LimitQuestion = serde_json::from_value(serde_json::json!({
            "window": "300m", "role": "role-1",
            "model": {"provider": "anthropic", "account": "a", "product": "claude-code", "model": "claude-haiku-5-5"},
            "resets_ms": 0, "reason": "", "models": [], "waiting": true
        }))
        .expect("a question saved before role names parses");
        assert_eq!(
            question.text(),
            "role-1 reached the usage limit for the 5-hour window."
        );
        question.role_name = Some("Lead".into());
        assert_eq!(
            question.text(),
            "Lead reached the usage limit for the 5-hour window."
        );
    }

    #[test]
    fn grants_are_task_model_window_scoped_and_live_policy_keeps_its_caps() -> Result<()> {
        let root = tempfile::tempdir()?;
        let mut store = Store::open(&root.path().join("tasks.sqlite"))?;
        let workspace = root.path().join("workspace");
        std::fs::create_dir(&workspace)?;
        let one = store.create_task("one", &workspace)?;
        let two = store.create_task("two", &workspace)?;
        let model = ModelId {
            provider: "p".into(),
            account: "a".into(),
            product: "s".into(),
            model: "m".into(),
        };
        let policy = Policy {
            revision: "initial".into(),
            models: ["m", "other"]
                .into_iter()
                .map(|name| ModelPolicy {
                    model: ModelId {
                        model: name.into(),
                        ..model.clone()
                    },
                    allow_workspace_write: true,
                    limits: ["short", "weekly"]
                        .into_iter()
                        .map(|window| QuotaLimit {
                            window: window.into(),
                            max_percent: 90.0,
                            max_age_ms: 60_000,
                            continue_until_reset: None,
                        })
                        .collect(),
                })
                .collect(),
        };
        store.db.execute(
            "INSERT INTO task_quota_grants VALUES(?1,?2,'short',9000)",
            params![one.id, store::encode(&model)?],
        )?;
        let source = std::sync::Arc::new(std::sync::RwLock::new(policy.clone()));
        store.live_policy = Some(source.clone());
        let mut applied = policy.clone();
        store.refresh_policy(one.id, &mut applied)?;
        assert_eq!(applied.models[0].limits[0].continue_until_reset, Some(9000));
        assert_eq!(applied.models[0].limits[1].continue_until_reset, None);
        assert_eq!(applied.models[1].limits[0].continue_until_reset, None);
        store.refresh_policy(two.id, &mut applied)?;
        assert_eq!(applied, policy);
        source.write().unwrap().models[0].limits[0].max_percent = 70.0;
        store.refresh_policy(one.id, &mut applied)?;
        assert_eq!(applied.models[0].limits[0].max_percent, 70.0);
        assert_eq!(applied.models[0].limits[0].continue_until_reset, Some(9000));
        assert_eq!(
            source.read().unwrap().models[0].limits[0].continue_until_reset,
            None
        );
        let before_failure = applied.clone();
        let updating = source;
        let failed_update = std::thread::spawn(move || {
            let mut policy = updating.write().unwrap();
            policy.models.clear();
            panic!("settings update interrupted before completion");
        });
        assert!(failed_update.join().is_err());
        let error = store.refresh_policy(one.id, &mut applied).unwrap_err();
        assert!(
            error.to_string().contains("failed settings update"),
            "{error:#}"
        );
        assert_eq!(
            applied, before_failure,
            "A failed refresh must not apply partial policy state"
        );
        drop(store);
        let store = Store::open(&root.path().join("tasks.sqlite"))?;
        super::apply_grants(&store.db, one.id, &mut applied)?;
        assert_eq!(applied.models[0].limits[0].continue_until_reset, Some(9000));
        Ok(())
    }
}
