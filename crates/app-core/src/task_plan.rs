//! A task’s display details include its title, Archive flag, last observed diff
//! modification time, whether one role works alone and
//! the Plan the Lead saves. Plan items and decisions name roles by id or name; saving checks
//! each against the task's team and keeps the id, name and mark it shows. A save that changes
//! the goal or the steps, not only their progress, is a new version with its time and the
//! Lead's notes on what changed. While the task works, the Plan's steps with a role that have
//! not started are its planned role calls.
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
    /// The Lead's notes on what this version changed from the one before.
    #[serde(default)]
    pub changes: Vec<TaskPlanChange>,
    /// Set by Bremen when saved: the version, counting from 1, which goes up
    /// when the goal or the steps change but not with their progress alone.
    #[serde(default)]
    pub version: u32,
    /// Set by Bremen: when this version was saved.
    #[serde(default)]
    pub saved_ms: Option<i64>,
}
/// One line of the Lead's notes on a new plan version (E65).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskPlanChange {
    pub kind: TaskPlanChangeKind,
    pub text: String,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskPlanChangeKind {
    Added,
    Changed,
    Removed,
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
    crate::store::add_column_if_missing(db, "task_details", "chat", "INTEGER NOT NULL DEFAULT 0")?;
    // When the task was last archived; null for tasks archived before the
    // column existed and for tasks not archived.
    crate::store::add_column_if_missing(db, "task_details", "archived_ms", "INTEGER")?;
    crate::store::add_column_if_missing(db, "task_details", "latest_edit_ms", "INTEGER")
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
        let previous = self.task_plan(id)?;
        let steps = |plan: &TaskPlan| {
            (
                plan.goal.clone(),
                plan.items
                    .iter()
                    .map(|item| (item.id.clone(), item.text.clone(), item.role_id.clone()))
                    .collect::<Vec<_>>(),
            )
        };
        let saved_before = previous.saved_ms.is_some() || !previous.items.is_empty();
        if !saved_before {
            plan.version = 1;
            plan.saved_ms = Some(store::now()?);
            plan.changes.clear();
        } else if steps(&plan) != steps(&previous) {
            // A plan saved before versions counts as version 1.
            plan.version = previous.version.max(1) + 1;
            plan.saved_ms = Some(store::now()?);
        } else {
            plan.version = previous.version.max(1);
            plan.saved_ms = previous.saved_ms;
            plan.changes = previous.changes;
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
    /// The role calls the Lead's plan names next: steps with a role that are
    /// neither done nor running, in plan order, less those whose role already
    /// has a call queued.
    pub(crate) fn planned_roles(
        &self,
        id: i64,
        queued: &[crate::QueuedRole],
    ) -> Result<Vec<crate::QueuedRole>> {
        Ok(self
            .task_plan(id)?
            .items
            .into_iter()
            .filter(|item| !item.done && !item.running)
            .filter_map(|item| Some((item.role?, item.text)))
            .filter(|(role, _)| {
                !queued
                    .iter()
                    .any(|call| call.role.as_ref().is_some_and(|r| r.id == role.id))
            })
            .map(|(role, text)| crate::QueuedRole {
                role: Some(role),
                instructions: text,
            })
            .collect())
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
        let at = archived.then(crate::store::now).transpose()?;
        self.db.execute("INSERT INTO task_details(task_id,archived,archived_ms) VALUES(?1,?2,?3) ON CONFLICT(task_id) DO UPDATE SET archived=excluded.archived,archived_ms=excluded.archived_ms",params![id,archived,at])?;
        Ok(())
    }
    /// When each archived task was archived, for tasks archived since Bremen
    /// recorded it.
    pub fn archived_times(&self) -> Result<std::collections::BTreeMap<i64, i64>> {
        self.db
            .prepare("SELECT task_id,archived_ms FROM task_details WHERE archived=1 AND archived_ms IS NOT NULL AND task_id NOT IN (SELECT task_id FROM task_trash)")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .map(|r| Ok(r?))
            .collect()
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
}
