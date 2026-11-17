//! A task's display details: its title, its Archive flag, whether one role works alone and
//! the Plan the Lead saves. Plan items and decisions name roles by id or name; saving checks
//! each against the task's team and keeps the id, name and mark it shows.
use crate::{store, RoleIdentity, Store};
use anyhow::{ensure, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

/// Lead-authored display data. The app never infers a plan or a decision from prose.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskPlan {
    pub goal: String,
    pub items: Vec<TaskPlanItem>,
    pub decisions: Vec<TaskPlanDecision>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskPlanItem {
    pub id: String,
    pub text: String,
    pub done: bool,
    #[serde(default)]
    pub running: bool,
    #[serde(default)]
    pub role_id: Option<String>,
    #[serde(default)]
    pub role: Option<RoleIdentity>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(from = "SavedDecision")]
pub struct TaskPlanDecision {
    pub text: String,
    pub source_role_id: Option<String>,
    pub source_role: Option<RoleIdentity>,
}
#[derive(Deserialize)]
#[serde(untagged)]
enum SavedDecision {
    Legacy(String),
    Current {
        text: String,
        #[serde(default)]
        source_role_id: Option<String>,
        #[serde(default)]
        source_role: Option<RoleIdentity>,
    },
}
impl From<SavedDecision> for TaskPlanDecision {
    fn from(saved: SavedDecision) -> Self {
        match saved {
            SavedDecision::Legacy(text) => Self {
                text,
                source_role_id: None,
                source_role: None,
            },
            SavedDecision::Current {
                text,
                source_role_id,
                source_role,
            } => Self {
                text,
                source_role_id,
                source_role,
            },
        }
    }
}

pub(crate) fn install(db: &Connection) -> Result<()> {
    db.execute_batch("CREATE TABLE IF NOT EXISTS task_details(task_id INTEGER PRIMARY KEY REFERENCES tasks(id) ON DELETE CASCADE,title TEXT,archived INTEGER NOT NULL DEFAULT 0,plan TEXT);")?;
    let has_chat: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('task_details') WHERE name='chat')",
        [],
        |r| r.get(0),
    )?;
    if !has_chat {
        db.execute_batch("ALTER TABLE task_details ADD COLUMN chat INTEGER NOT NULL DEFAULT 0;")?;
    }
    Ok(())
}
/// The `chat` column marks a task where one role works alone, with or
/// without a folder. The name predates Git folders for one role.
pub(crate) fn mark_alone(db: &Connection, id: i64) -> Result<()> {
    db.execute(
        "INSERT INTO task_details(task_id,chat) VALUES(?1,1) ON CONFLICT(task_id) DO UPDATE SET chat=1",
        [id],
    )?;
    Ok(())
}
pub(crate) fn mark_team(db: &Connection, id: i64) -> Result<()> {
    db.execute("UPDATE task_details SET chat=0 WHERE task_id=?1", [id])?;
    Ok(())
}
pub(crate) fn is_chat(db: &Connection, id: i64) -> Result<bool> {
    Ok(db
        .query_row(
            "SELECT chat FROM task_details WHERE task_id=?1",
            [id],
            |r| r.get(0),
        )
        .optional()?
        .unwrap_or(false))
}
impl Store {
    pub fn is_standalone_chat(&self, id: i64) -> Result<bool> {
        is_chat(&self.db, id)
    }

    pub fn save_task_plan(&self, id: i64, plan: &TaskPlan) -> Result<()> {
        self.task(id)?;
        let mut ids = std::collections::BTreeSet::new();
        ensure!(
            plan.items.iter().all(|item| !item.id.trim().is_empty()
                && !item.text.trim().is_empty()
                && ids.insert(&item.id)),
            "Plan items need unique IDs and text"
        );
        let mut plan = plan.clone();
        for item in &mut plan.items {
            ensure!(
                !(item.done && item.running),
                "A completed plan item cannot be running"
            );
            item.role = item
                .role_id
                .as_deref()
                .map(|role| {
                    self.task_role_by_id_or_name(id, role)?
                        .ok_or_else(|| anyhow::anyhow!("The plan role is not in this task's team"))
                })
                .transpose()?;
            item.role_id = item.role.as_ref().map(|role| role.id.clone());
        }
        for decision in &mut plan.decisions {
            decision.source_role = decision
                .source_role_id
                .as_deref()
                .map(|role| {
                    self.task_role_by_id_or_name(id, role)?.ok_or_else(|| {
                        anyhow::anyhow!("The decision source is not in this task's team")
                    })
                })
                .transpose()?;
            decision.source_role_id = decision.source_role.as_ref().map(|role| role.id.clone());
        }
        let data = serde_json::to_string(&plan)?;
        ensure!(
            data.len() <= 256 * 1024,
            "The plan exceeds the native tool input limit"
        );
        self.db.execute("INSERT INTO task_details(task_id,plan) VALUES(?1,?2) ON CONFLICT(task_id) DO UPDATE SET plan=excluded.plan", params![id,data])?;
        Ok(())
    }
    pub fn task_plan(&self, id: i64) -> Result<TaskPlan> {
        let plan: Option<String> = self
            .db
            .query_row(
                "SELECT plan FROM task_details WHERE task_id=?1",
                [id],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        plan.map(store::decode)
            .transpose()
            .map(Option::unwrap_or_default)
    }
    pub fn rename_task(&self, id: i64, title: &str) -> Result<()> {
        self.task(id)?;
        let title = title.trim();
        ensure!(
            !title.is_empty() && title.len() <= 1024,
            "Enter a task name"
        );
        self.db.execute("INSERT INTO task_details(task_id,title) VALUES(?1,?2) ON CONFLICT(task_id) DO UPDATE SET title=excluded.title",params![id,title])?;
        Ok(())
    }
    pub fn set_task_archived(&self, id: i64, archived: bool) -> Result<()> {
        self.task(id)?;
        self.db.execute("INSERT INTO task_details(task_id,archived) VALUES(?1,?2) ON CONFLICT(task_id) DO UPDATE SET archived=excluded.archived",params![id,archived])?;
        Ok(())
    }
    pub fn task_archived(&self, id: i64) -> Result<bool> {
        Ok(self
            .db
            .query_row(
                "SELECT archived FROM task_details WHERE task_id=?1",
                [id],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or(false))
    }
    pub fn archived_tasks(&self) -> Result<Vec<serde_json::Value>> {
        let mut q=self.db.prepare("SELECT t.id,t.request,coalesce(d.title,json_extract(o.data,'$.title')) FROM tasks t JOIN task_details d ON d.task_id=t.id LEFT JOIN orchestrations o ON o.task_id=t.id WHERE d.archived=1 AND NOT EXISTS(SELECT 1 FROM task_trash WHERE task_id=t.id) ORDER BY t.id DESC")?;
        let rows=q.query_map([],|r| Ok(serde_json::json!({"id":r.get::<_,i64>(0)?,"request":r.get::<_,String>(1)?,"title":r.get::<_,Option<String>>(2)?})))?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }
}
