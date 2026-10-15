//! Durable usage-limit questions. Only an explicit user decision authorizes a
//! wait or a model change; runtime policy and stop evidence still gate execution.
use crate::{store::*, *};
use anyhow::{ensure, Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LimitQuestion {
    #[serde(default)]
    pub window: Option<String>,
    #[serde(default)]
    pub can_continue: bool,
    pub role: String,
    pub model: ModelId,
    #[serde(default)]
    pub effort: Option<Effort>,
    pub resets_ms: i64,
    pub reason: String,
    pub models: Vec<ModelCapabilities>,
    pub waiting: bool,
}
impl LimitQuestion {
    pub fn text(&self) -> String {
        let minutes = self
            .resets_ms
            .saturating_sub(now().unwrap_or(self.resets_ms))
            .max(0)
            .saturating_add(59_999)
            / 60_000;
        let reset = if minutes == 0 {
            "리셋 시각이 지났으므로 다시 확인합니다".into()
        } else if minutes < 60 {
            format!("약 {minutes}분 뒤 리셋 예정")
        } else {
            format!("약 {}시간 {}분 뒤 리셋 예정", minutes / 60, minutes % 60)
        };
        let mut text = format!("{} 역할의 사용 한도에 닿았습니다. {reset}.\n리셋까지 기다리기 / 다른 모델로 이어 가기 / 멈추기 중 선택하세요.\n답변: 기다리기, 모델 번호, 또는 멈추기. 앱을 다시 열면 자동 실행하지 않습니다.", self.role);
        if self.can_continue {
            text.push_str(
                "\n이 작업만 100%까지 계속할 수도 있습니다. 답변: 이 작업만 100%까지 계속",
            );
        }
        if let Some(effort) = &self.effort {
            text.push_str(&format!("\n현재 effort: {}", effort_label(effort)));
        }
        text.push_str(
            "\n기존 effort를 지원하지 않는 모델은 ‘모델 번호 / effort 값’으로 선택하세요.",
        );
        for (index, model) in self.models.iter().enumerate() {
            text.push_str(&format!(
                "\n모델 {}: {} / {} / {} / {} · effort: {}",
                index + 1,
                model.model.provider,
                model.model.account,
                model.model.product,
                model.model.model,
                match &model.effort {
                    EffortSupport::Levels(levels) => levels.join(", "),
                    EffortSupport::ModelDefined => "model_defined".into(),
                }
            ));
        }
        if self.models.is_empty() {
            text.push_str("\n현재 확인된 다른 모델이 없습니다. 모델 연결을 확인한 뒤 다시 선택할 수 있습니다.");
        }
        text
    }
    fn parse(&self, answer: &str) -> Result<LimitChoice> {
        match answer.trim() {
            "기다리기" | "리셋까지 기다리기" | "wait" => Ok(LimitChoice::Wait),
            "이 작업만 100%까지 계속" | "continue_to_100" => Ok(LimitChoice::ContinueTo100),
            "멈추기" | "stop" => Ok(LimitChoice::Stop),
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
                    .context("기다리기, 모델 번호, 또는 멈추기로 답해주세요")?;
                let model = self
                    .models
                    .get(index)
                    .context("현재 질문에 표시된 모델 번호를 선택하세요")?
                    .model
                    .clone();
                Ok(LimitChoice::Switch { model, effort })
            }
        }
    }
}

fn effort_label(effort: &Effort) -> &str {
    match effort {
        Effort::Level(level) => level,
        Effort::ModelDefined => "model_defined",
    }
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

pub(crate) fn migrate(db: &Connection) -> Result<()> {
    db.execute_batch("CREATE TABLE task_limits(task_id INTEGER PRIMARY KEY REFERENCES tasks(id),data TEXT NOT NULL);
        CREATE TABLE task_model_changes(id INTEGER PRIMARY KEY,task_id INTEGER NOT NULL REFERENCES tasks(id),role TEXT NOT NULL,data TEXT NOT NULL);
        CREATE INDEX task_model_changes_role ON task_model_changes(task_id,role,id);")?;
    // Retain models that were already dispatched under the old fallback policy.
    // Pending alternatives alone do not authorize a new model after upgrade.
    let mut query = db.prepare("SELECT task_id,data FROM orchestrations")?;
    let rows = query.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
    for row in rows {
        let (task_id, data) = row?;
        let value: serde_json::Value = serde_json::from_str(&data)?;
        for key in ["source", "orchestration_request"] {
            let request = &value[key];
            if !request["fallback"].is_string() {
                continue;
            }
            let Some(role) = request["role"].as_str() else {
                continue;
            };
            let model: ModelId = serde_json::from_value(request["model"].clone())?;
            let effort: Effort = serde_json::from_value(request["effort"].clone())?;
            let dispatched: bool = db.query_row("SELECT EXISTS(SELECT 1 FROM attempts WHERE task_id=?1 AND json_extract(data,'$.assignment.role')=?2 AND json_extract(data,'$.assignment.model.provider')=json_extract(?3,'$.provider') AND json_extract(data,'$.assignment.model.account')=json_extract(?3,'$.account') AND json_extract(data,'$.assignment.model.product')=json_extract(?3,'$.product') AND json_extract(data,'$.assignment.model.model')=json_extract(?3,'$.model'))", params![task_id,role,serde_json::to_string(&model)?], |r|r.get(0))?;
            if !dispatched {
                continue;
            }
            let team = crate::teams::revision(
                db,
                task_including_trash(db, task_id)?
                    .team
                    .context("legacy workflow has no team")?,
            )?;
            let previous = match team
                .config
                .execution_preferences(role, request["function"].as_str())?
                .model
            {
                Preference::Fixed(model) => model,
                Preference::Sitta => model.clone(),
            };
            let change = TaskModelChange {
                function: None,
                speed: serde_json::from_value(
                    request
                        .get("speed")
                        .cloned()
                        .unwrap_or(serde_json::json!("standard")),
                )?,
                role: role.into(),
                previous,
                model,
                effort,
                at_ms: now()?,
                reason: "Retained a model already dispatched before the role migration".into(),
            };
            let exists: bool = db.query_row(
                "SELECT EXISTS(SELECT 1 FROM task_model_changes WHERE task_id=?1 AND role=?2)",
                params![task_id, role],
                |r| r.get(0),
            )?;
            if !exists {
                db.execute(
                    "INSERT INTO task_model_changes(task_id,role,data) VALUES(?1,?2,?3)",
                    params![task_id, role, encode(&change)?],
                )?;
            }
        }
    }
    Ok(())
}

pub(crate) fn read(db: &Connection, task: i64) -> Result<Option<LimitQuestion>> {
    db.query_row(
        "SELECT data FROM task_limits WHERE task_id=?1",
        [task],
        |r| r.get(0),
    )
    .optional()?
    .map(decode)
    .transpose()
}

pub(crate) fn effective_execution(db: &Connection, task_id: i64) -> Result<ExecutionSnapshot> {
    let task = task_including_trash(db, task_id)?;
    let mut team = crate::teams::revision(db, task.team.context("task has no configuration")?)?;
    let mut query = db.prepare("SELECT data FROM task_model_changes WHERE id IN (SELECT max(id) FROM task_model_changes WHERE task_id=?1 GROUP BY role,json_extract(data,'$.function'))")?;
    for data in query.query_map([task_id], |r| r.get::<_, String>(0))? {
        let change: TaskModelChange = decode(data?)?;
        team.config.runtime_models.insert(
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
    Ok(team)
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
        let model: ModelId = decode(model)?;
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

    pub fn task_model_changes(&self, task: i64) -> Result<Vec<TaskModelChange>> {
        self.db
            .prepare("SELECT data FROM task_model_changes WHERE task_id=?1 ORDER BY id")?
            .query_map([task], |r| r.get::<_, String>(0))?
            .map(|r| decode(r?))
            .collect()
    }

    /// Effective execution values for this task. `execution_snapshot` remains the
    /// unchanged starting snapshot; explicit model changes are separately saved.
    pub fn task_execution_snapshot(&self, task: i64) -> Result<ExecutionSnapshot> {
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
    let task = task(db, task_id)?;
    ensure!(
        matches!(task.state, TaskState::Ready | TaskState::Waiting),
        "stop and reconcile before answering the limit question"
    );
    workspace_free(db, &task.workspace)?;
    let mut saved = storage::read(db, task_id)?.context("task has no workflow")?;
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
                question.can_continue && question.resets_ms > now()?,
                "현재 한도 질문에서는 100%까지 계속할 수 없습니다. 한도를 다시 확인하세요"
            );
            let window = question.window.as_ref().context("한도 구간이 없습니다")?;
            db.execute("INSERT INTO task_quota_grants(task_id,model,window,resets_ms) VALUES(?1,?2,?3,?4) ON CONFLICT(task_id,model,window) DO UPDATE SET resets_ms=excluded.resets_ms",
                params![task_id, encode(&question.model)?, window, question.resets_ms])?;
            audit(db, task_id, None, "task_quota_granted", &question)?;
            db.execute("DELETE FROM task_limits WHERE task_id=?1", [task_id])?;
        }
        LimitChoice::Wait => {
            question.waiting = true;
            db.execute(
                "UPDATE task_limits SET data=?2 WHERE task_id=?1",
                params![task_id, encode(&question)?],
            )?;
        }
        LimitChoice::Stop => {
            saved.active = Some(flow::ActiveStep::Cancelled);
            state(db, task_id, TaskState::Interrupted)?;
            crate::messages::cancel_outstanding(db, task_id)?;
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
            let function = (request.function.as_deref() == Some(LEAD_CONVERSATION_FUNCTION))
                .then(|| LEAD_CONVERSATION_FUNCTION.to_owned());
            let change = TaskModelChange {
                function: function.clone(),
                speed: request.speed,
                role: request.role.clone(),
                previous: request.model.clone(),
                model: model.clone(),
                effort: effort.clone(),
                at_ms: now()?,
                reason: "User selected another model after reaching a usage limit".into(),
            };
            db.execute(
                "INSERT INTO task_model_changes(task_id,role,data) VALUES(?1,?2,?3)",
                params![task_id, request.role, encode(&change)?],
            )?;
            audit(db, task_id, None, "task_model_changed", &change)?;
            request.model = model.clone();
            request.effort = effort.clone();
            request.reason = "User selected another model after reaching a usage limit".into();
            // Preserve role/function/instructions and all saved work. Every later
            // proposal is checked against this task's explicit role model change.
            for previous in [
                &mut saved.source,
                saved
                    .orchestration_request
                    .as_mut()
                    .unwrap_or(&mut *request),
            ] {
                if previous.role == question.role
                    && (previous.function.as_deref() == Some(LEAD_CONVERSATION_FUNCTION))
                        == function.is_some()
                {
                    previous.model = model.clone();
                    previous.effort = effort.clone();
                }
            }
            db.execute("DELETE FROM task_limits WHERE task_id=?1", [task_id])?;
        }
    }
    storage::update(db, &mut saved)?;
    audit(db, task_id, None, "limit_answered", &choice)?;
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
            crate::orchestration::storage::read(&tx, task)?.context("missing workflow")?;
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
            params![task, encode(&question)?],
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
        reason: String,
    ) -> Result<crate::orchestration::Status> {
        let tx = self
            .db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let task = task(&tx, flow.task_id)?;
        workspace_free(&tx, &task.workspace)?;
        ensure!(
            matches!(task.state, TaskState::Ready | TaskState::Waiting),
            "previous writer cleanup is not confirmed"
        );
        let crate::orchestration::Action::Model { request } = &flow.action else {
            anyhow::bail!("limit needs a model action")
        };
        let question = LimitQuestion {
            window: Some(limit.window.clone()),
            can_continue: limit.can_continue,
            role: request.role.clone(),
            model: request.model.clone(),
            effort: Some(request.effort.clone()),
            resets_ms: limit.resets_ms,
            reason,
            models: catalog
                .iter()
                .filter(|c| c.model != request.model)
                .cloned()
                .collect(),
            waiting: false,
        };
        flow.active = None;
        crate::orchestration::storage::update(&tx, flow)?;
        tx.execute("INSERT INTO task_limits VALUES(?1,?2) ON CONFLICT(task_id) DO UPDATE SET data=excluded.data", params![task.id,encode(&question)?])?;
        state(&tx, task.id, TaskState::Waiting)?;
        audit(&tx, task.id, None, "limit_question", &question)?;
        tx.commit()?;
        Ok(crate::orchestration::Status::AwaitingInput(question.text()))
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
        let saved =
            crate::orchestration::storage::read(&tx, flow.task_id)?.context("missing workflow")?;
        ensure!(
            saved.revision == flow.revision && saved.active.is_none(),
            "limit question changed"
        );
        let task = task(&tx, flow.task_id)?;
        workspace_free(&tx, &task.workspace)?;
        ensure!(
            matches!(task.state, TaskState::Ready | TaskState::Waiting),
            "cleanup remains unconfirmed"
        );
        if !question.waiting {
            return Ok(Some(crate::orchestration::Status::AwaitingInput(
                question.text(),
            )));
        }
        if now()? < question.resets_ms {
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
            allow_claude_credits: Default::default(),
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
            params![one.id, encode(&model)?],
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
        drop(store);
        let store = Store::open(&root.path().join("tasks.sqlite"))?;
        apply_grants(&store.db, one.id, &mut applied)?;
        assert_eq!(applied.models[0].limits[0].continue_until_reset, Some(9000));
        Ok(())
    }
}
