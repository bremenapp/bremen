//! Sidebar projection over saved facts and this runtime's existing workers.
//! Listing never attaches a controller, starts a worker or inspects project files.
//! Its counts cover every task, not only the listed page.
use super::{
    ensure, CrewRef, Deserialize, Prompt, PullRequestObservation, Result, Serialize, TaskRuntime,
    TaskState,
};
use rusqlite::OptionalExtension;
#[cfg(test)]
use serde_json::json;
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatusKind {
    Running,
    Stopping,
    ResponseNeeded,
    Waiting,
    Stopped,
    Done,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatusReason {
    Approval,
    Question,
    /// The user's direct conversation with a role stopped the Lead's work.
    RolePaused,
    Limit,
    StopConfirmation,
    WorkspaceChanged,
    Queued,
    Recovery,
    Reset,
    Interrupted,
    Error,
    Completed,
    PullRequestOpen,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TaskStatus {
    pub kind: TaskStatusKind,
    pub reason: Option<TaskStatusReason>,
    pub detail: Option<String>,
    pub resets_ms: Option<i64>,
}
/// A PR the task opened, as last observed from its own command output.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct TaskPullRequest {
    pub number: u64,
    pub url: String,
    /// open, merged or closed at the last observation, not necessarily now.
    pub state: String,
    pub title: Option<String>,
    pub additions: Option<u64>,
    pub deletions: Option<u64>,
}
#[derive(Clone, Debug, Serialize)]
pub struct TaskListItem {
    pub id: i64,
    pub request: String,
    /// The lead's saved `team_title` value, otherwise the request's first line is provisional.
    pub title: Option<String>,
    pub workspace: std::path::PathBuf,
    pub project: std::path::PathBuf,
    pub state: TaskState,
    #[serde(rename = "team")]
    pub crew: Option<CrewRef>,
    pub prepared: bool,
    pub status: Option<TaskStatus>,
    /// Oldest first, one per PR URL.
    pub pull_requests: Vec<TaskPullRequest>,
    pub last_activity_ms: Option<i64>,
    /// The role when one role works alone; nil when a team (Lead) works.
    pub alone: Option<crate::RoleIdentity>,
    /// The task runs in a folder Bremen made for it, not the user's.
    pub no_folder: bool,
}
#[derive(Clone, Debug, Serialize)]
pub struct TaskOverview {
    pub tasks: Vec<TaskListItem>,
    /// Live task workers, including tasks outside the current sidebar page.
    /// A quota wait has a worker but no active provider execution.
    pub active_tasks: usize,
    /// All non-trashed projects and pages, including detached tasks.
    pub response_needed: usize,
    /// Compact global observation, independent of the sidebar cursor/limit.
    pub notification_tasks: Vec<TaskNotificationState>,
}

#[derive(Clone, Debug, Serialize)]
pub struct TaskNotificationState {
    pub id: i64,
    pub request: String,
    pub title: Option<String>,
    /// Running, actionable and terminal states, for alerts and the menu bar
    /// item; other states are null baselines.
    pub status: Option<TaskStatus>,
}

#[derive(Default)]
struct Live {
    running: bool,
    stopping: bool,
    pending: Option<Prompt>,
    waiting_until: Option<i64>,
    reset_ms: Option<i64>,
    status: Option<String>,
    changed_ms: Option<i64>,
    result_reason: Option<TaskStatusReason>,
}
struct Saved {
    state: TaskState,
    prepared: bool,
    action: Option<String>,
    question: Option<String>,
    active: bool,
    owner: bool,
    limit: bool,
    pr_open: bool,
    workspace_conflict: bool,
    queued: bool,
    paused: bool,
}
fn status(saved: &Saved, live: Option<&Live>) -> Option<TaskStatus> {
    use TaskStatusKind as K;
    use TaskStatusReason as R;
    let idle = Live::default();
    let live = live.unwrap_or(&idle);
    let (kind, reason, detail) = if let Some(prompt) = &live.pending {
        let cleanup = matches!(
            prompt.kind,
            "command_cleanup" | "agent_cleanup" | "recovery_cleanup"
        );
        (
            K::ResponseNeeded,
            Some(if cleanup {
                R::StopConfirmation
            } else {
                R::Approval
            }),
            None,
        )
    } else if live.stopping && live.running {
        (K::Stopping, None, live.status.clone())
    } else if live.waiting_until.is_some() && live.running {
        (K::Waiting, Some(R::Reset), live.status.clone())
    } else if live.running {
        (K::Running, None, live.status.clone())
    } else if saved.owner || saved.state == TaskState::Blocked {
        (
            K::ResponseNeeded,
            Some(if saved.owner && saved.state == TaskState::Blocked {
                R::StopConfirmation
            } else {
                R::Recovery
            }),
            live.status.clone(),
        )
    } else if saved.workspace_conflict {
        (
            K::ResponseNeeded,
            Some(R::WorkspaceChanged),
            Some("Review the changed files and choose Use current files".into()),
        )
    } else if saved.limit {
        (K::ResponseNeeded, Some(R::Limit), None)
    } else if saved.queued {
        (
            K::ResponseNeeded,
            Some(R::Queued),
            Some("Queued messages are ready. Choose Run.".into()),
        )
    } else if saved.paused
        && !saved.active
        && matches!(saved.state, TaskState::Ready | TaskState::Waiting)
    {
        (K::ResponseNeeded, Some(R::RolePaused), None)
    } else if saved.action.as_deref() == Some("ask")
        && !saved.active
        && matches!(saved.state, TaskState::Ready | TaskState::Waiting)
    {
        (K::ResponseNeeded, Some(R::Question), saved.question.clone())
    } else if saved.state == TaskState::Completed {
        (
            K::Done,
            Some(if saved.pr_open {
                R::PullRequestOpen
            } else {
                R::Completed
            }),
            None,
        )
    } else if saved.state == TaskState::Interrupted {
        (K::Stopped, Some(R::Interrupted), live.status.clone())
    } else if saved.active || live.result_reason.is_some() {
        (
            K::Stopped,
            live.result_reason.or(Some(R::Error)),
            live.status.clone(),
        )
    } else if matches!(saved.state, TaskState::Running | TaskState::Stopping) {
        (K::Stopped, Some(R::Interrupted), None)
    } else {
        // A never-started or historical unclassified row is not an error.
        return None;
    };
    Some(TaskStatus {
        kind,
        reason,
        detail,
        resets_ms: if kind == K::Waiting {
            live.reset_ms
        } else {
            None
        },
    })
}

impl TaskRuntime {
    pub fn overview(&self, before: Option<i64>, limit: usize) -> Result<TaskOverview> {
        ensure!(
            (1..=100).contains(&limit),
            "task page must contain 1–100 entries"
        );
        let live = self
            .tasks
            .iter()
            .map(|(&id, task)| {
                let state = task.execution.shared.lock();
                (
                    id,
                    Live {
                        running: state.running,
                        stopping: state.cancelling || state.recovering,
                        pending: state.pending.clone(),
                        waiting_until: state.waiting_until,
                        reset_ms: state.reset_ms,
                        status: state.status.clone(),
                        changed_ms: state.changed_ms,
                        result_reason: state.result_reason,
                    },
                )
            })
            .collect::<HashMap<_, _>>();
        let tx = self.store.db.unchecked_transaction()?;
        // Scan only compact task/control facts for the global badge. Do not load
        // every transcript, provider state, plan, catalog or project tree.
        let mut scan = tx.prepare(&format!("SELECT t.id,t.state,o.task_id,
            json_extract(o.data,'$.action.kind'),json_extract(o.data,'$.action.question'),
            json_type(o.data,'$.active') IS NOT NULL AND json_type(o.data,'$.active')!='null',
            EXISTS(SELECT 1 FROM leases WHERE task_id=t.id) OR EXISTS(SELECT 1 FROM command_leases WHERE task_id=t.id),
            EXISTS(SELECT 1 FROM task_limits WHERE task_id=t.id),
            EXISTS(SELECT 1 FROM json_each(o.data,'$.pull_requests') WHERE json_extract(value,'$.state')='open'),
            json_extract(o.data,'$.pull_requests'),substr(t.request,1,180),
            1,
            coalesce((SELECT title FROM task_details WHERE task_id=t.id),json_extract(o.data,'$.title')),json_extract(o.data,'$.workspace_conflict') IS NOT NULL,
            EXISTS(SELECT 1 FROM user_messages WHERE task_id=t.id AND status='pending'),
            coalesce(json_type(o.data,'$.paused_for')='integer',0)
            FROM tasks t LEFT JOIN orchestrations o ON o.task_id=t.id
            WHERE NOT EXISTS(SELECT 1 FROM task_trash WHERE task_id=t.id) AND NOT EXISTS(SELECT 1 FROM task_details WHERE task_id=t.id AND archived=1)
            AND t.id NOT IN ({}) ORDER BY t.id DESC", self.store.legacy_conversation_tasks()))?;
        let rows = scan.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                Saved {
                    state: TaskState::Ready,
                    prepared: r.get::<_, Option<i64>>(2)?.is_some(),
                    action: r.get(3)?,
                    question: r.get(4)?,
                    active: r.get(5)?,
                    owner: r.get(6)?,
                    limit: r.get(7)?,
                    pr_open: r.get(8)?,
                    workspace_conflict: r.get(13)?,
                    queued: r.get(14)?,
                    paused: r.get(15)?,
                },
                r.get::<_, Option<String>>(9)?,
                r.get::<_, String>(10)?,
                r.get::<_, bool>(11)?,
                r.get::<_, Option<String>>(12)?,
            ))
        })?;
        let mut tasks = Vec::new();
        let mut response_needed = 0;
        let mut notification_tasks = Vec::new();
        for row in rows {
            let (id, state, mut saved, pull_requests, request, _matches, title) = row?;
            saved.state = crate::store::decode(state)?;
            let status = status(&saved, live.get(&id));
            response_needed += usize::from(status.as_ref().is_some_and(|s| {
                matches!(
                    s.kind,
                    TaskStatusKind::ResponseNeeded | TaskStatusKind::Stopped
                )
            }));
            // Reuse the badge scan and status calculation. No task/controller,
            // history, workspace or file reads for entries outside the page.
            notification_tasks.push(TaskNotificationState {
                id,
                request,
                title: title.clone(),
                status: status
                    .as_ref()
                    .filter(|status| {
                        matches!(
                            status.kind,
                            TaskStatusKind::Running
                                | TaskStatusKind::Stopping
                                | TaskStatusKind::ResponseNeeded
                                | TaskStatusKind::Done
                                | TaskStatusKind::Stopped
                        )
                    })
                    .cloned(),
            });
            if id >= before.unwrap_or(i64::MAX) || tasks.len() == limit {
                continue;
            }
            let task = self.store.task(id)?;
            let location = self.store.workspace_location(id)?;
            let alone = match task.crew {
                Some(crew) if crate::task_plan::is_chat(&tx, id)? => {
                    let config = self.store.crew_revision(crew)?.config;
                    config
                        .roles
                        .iter()
                        .find(|r| config.orchestrator.as_deref() == Some(r.id.as_str()))
                        .map(|r| crate::RoleIdentity {
                            id: r.id.clone(),
                            name: r.name.clone(),
                            symbol: r.symbol,
                        })
                }
                _ => None,
            };
            let no_folder: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM chat_workspaces WHERE task_id=?1)",
                [id],
                |r| r.get(0),
            )?;
            let journal: Option<i64> = tx
                .query_row(
                    "SELECT at_ms FROM timeline_entries WHERE task_id=?1 ORDER BY seq DESC LIMIT 1",
                    [id],
                    |r| r.get(0),
                )
                .optional()?;
            let audit: Option<i64> = tx
                .query_row(
                    "SELECT at_ms FROM events WHERE task_id=?1 ORDER BY id DESC LIMIT 1",
                    [id],
                    |r| r.get(0),
                )
                .optional()?;
            tasks.push(TaskListItem {
                id,
                request: task.request.chars().take(180).collect(),
                title,
                workspace: task.workspace,
                project: location.project,
                alone,
                no_folder,
                state: task.state,
                crew: task.crew,
                prepared: saved.prepared,
                status,
                // Parsed only for the page; the badge scan above needs just pr_open.
                pull_requests: pull_requests
                    .map(|raw| serde_json::from_str::<Vec<PullRequestObservation>>(&raw))
                    .transpose()?
                    .unwrap_or_default()
                    .into_iter()
                    .map(|o| TaskPullRequest {
                        number: o.pr.number,
                        url: o.pr.url,
                        state: o.pr.state,
                        title: o.pr.title,
                        additions: o.pr.additions,
                        deletions: o.pr.deletions,
                    })
                    .collect(),
                last_activity_ms: journal
                    .max(audit)
                    .max(live.get(&id).and_then(|s| s.changed_ms)),
            });
        }
        Ok(TaskOverview {
            tasks,
            active_tasks: live
                .values()
                .filter(|s| s.running && s.waiting_until.is_none())
                .count(),
            response_needed,
            notification_tasks,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Store;
    #[test]
    fn retired_records_survive_reopen_without_exposing_execution_tasks() -> Result<()> {
        let (root, mut original, _) = super::super::tests::fixture()?;
        let path = original.store.path.clone();
        let retired_tables = |store: &Store| -> Result<i64> {
            Ok(store.db.query_row(
                "SELECT count(*) FROM sqlite_master WHERE type='table' AND (name LIKE 'conversation%' OR name GLOB 'work_*')",
                [], |row| row.get(0),
            )?)
        };
        assert_eq!(retired_tables(&original.store)?, 0);
        let hidden = original
            .store
            .create_task("Conversation", &root.path().join("workspace"))?;
        crate::store::state(&original.store.db, hidden.id, TaskState::Blocked)?;
        original.store.db.execute_batch(
            "CREATE TABLE conversations(id INTEGER PRIMARY KEY, execution_task INTEGER NOT NULL UNIQUE REFERENCES tasks(id), data TEXT NOT NULL);
             CREATE TABLE conversation_messages(conversation_id INTEGER NOT NULL REFERENCES conversations(id), seq INTEGER NOT NULL, client_id TEXT, data TEXT NOT NULL, PRIMARY KEY(conversation_id,seq), UNIQUE(conversation_id,client_id));
             CREATE TABLE work_tasks(id INTEGER PRIMARY KEY AUTOINCREMENT, data TEXT NOT NULL);",
        )?;
        original.store.db.execute(
            "INSERT INTO conversations VALUES(1,?1,'saved conversation')",
            [hidden.id],
        )?;
        original.store.db.execute_batch(
            "INSERT INTO conversation_messages VALUES(1,1,'message','saved message');
             INSERT INTO work_tasks VALUES(1,'saved work');",
        )?;
        // Both Store pages and the global scan must hide the retired container,
        // including after another connection or app restart.
        for _ in 0..2 {
            let reopened = Store::open(&path)?;
            assert_eq!(reopened.tasks(None, 1)?[0].id, original.task_id);
            assert!(reopened.tasks(Some(original.task_id), 1)?.is_empty());
            assert_eq!(reopened.task(hidden.id)?.id, hidden.id);
            assert_eq!(retired_tables(&reopened)?, 3);
            assert_eq!(
                reopened
                    .db
                    .pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))?,
                3
            );
            for (table, expected) in [
                ("conversations", "saved conversation"),
                ("conversation_messages", "saved message"),
                ("work_tasks", "saved work"),
            ] {
                assert_eq!(
                    reopened
                        .db
                        .query_row(&format!("SELECT data FROM {table}"), [], |row| row
                            .get::<_, String>(0))?,
                    expected
                );
            }
            let app = TaskRuntime::try_new(&path, original.config.snapshot())?;
            let overview = app.overview(None, 1)?;
            assert_eq!(overview.tasks.len(), 1);
            assert_eq!(overview.tasks[0].id, original.task_id);
            assert!(overview
                .notification_tasks
                .iter()
                .all(|task| task.id != hidden.id));
            assert_eq!(overview.response_needed, 1);
        }
        Ok(())
    }

    #[test]
    fn stopped_tasks_remain_in_the_global_response_list_without_a_view() -> Result<()> {
        let (_root, mut original, _) = super::super::tests::fixture()?;
        original.store.cancel_task(original.task_id)?;
        let app = TaskRuntime::try_new(&original.store.path, original.config.snapshot())?;
        let overview = app.overview(None, 1)?;
        assert_eq!(overview.response_needed, 1);
        let status = overview.notification_tasks[0].status.as_ref().unwrap();
        assert_eq!(status.kind, TaskStatusKind::Stopped);
        assert_eq!(status.reason, Some(TaskStatusReason::Interrupted));
        Ok(())
    }
    #[test]
    fn screen_global_badge_includes_other_projects_pages_and_detached_tasks() -> Result<()> {
        let (root, original, mut flow) = super::super::tests::fixture()?;
        let mut app = TaskRuntime::try_new(&original.store.path, original.config.snapshot())?;
        let project = root.path().join("other-project");
        std::fs::create_dir(&project)?;
        let project = project.canonicalize()?;
        let mut newest = 0;
        for n in 0..53 {
            let task = app.store.create_task(&format!("Question {n}"), &project)?;
            newest = task.id;
            flow["task_id"] = json!(task.id);
            app.store.db.execute(
                "INSERT INTO orchestrations VALUES(?1,1,?2)",
                rusqlite::params![task.id, flow.to_string()],
            )?;
        }
        let first = app.overview(None, 2)?;
        assert_eq!(first.response_needed, 54);
        assert_eq!(first.notification_tasks.len(), 54);
        assert!(first
            .notification_tasks
            .iter()
            .all(|t| t.status.as_ref().unwrap().reason == Some(TaskStatusReason::Question)));
        assert_eq!(first.tasks.len(), 2);
        assert!(first
            .tasks
            .iter()
            .all(|t| t.project == project && t.last_activity_ms.is_some()));
        assert!(app.tasks.is_empty(), "list reads must not attach workers");
        let second = app.overview(Some(first.tasks[1].id), 2)?;
        assert_eq!(second.response_needed, 54);
        assert_eq!(
            serde_json::to_value(&first.notification_tasks)?,
            serde_json::to_value(&second.notification_tasks)?
        );
        assert!(second.tasks[0].id < first.tasks[1].id);
        app.store.trash_task(newest)?;
        assert_eq!(app.overview(None, 1)?.response_needed, 53);
        let view = app.open_task(original.task_id)?;
        {
            let mut state = view.execution.shared.lock();
            state.running = true;
            state.pending = Some(Prompt {
                id: 1,
                kind: "agent_cleanup",
                detail: json!({}),
            });
            state.changed();
        }
        drop(view);
        let last = app.overview(Some(original.task_id + 1), 1)?;
        assert_eq!(last.response_needed, 53);
        let global = app.overview(None, 1)?;
        assert!(global.notification_tasks.iter().all(|t| t.id != newest));
        assert_eq!(
            global
                .notification_tasks
                .iter()
                .find(|t| t.id == original.task_id)
                .unwrap()
                .status
                .as_ref()
                .unwrap()
                .reason,
            Some(TaskStatusReason::StopConfirmation)
        );
        assert_eq!(
            last.tasks[0].status.as_ref().unwrap().reason,
            Some(TaskStatusReason::StopConfirmation)
        );
        let mut state = app.tasks[&original.task_id]
            .execution
            .shared
            .state
            .lock()
            .unwrap();
        state.running = false;
        state.pending = None;
        Ok(())
    }
    #[test]
    fn screen_states_describe_required_action_without_treating_saved_running_as_a_worker() {
        use TaskStatusKind as K;
        use TaskStatusReason as R;
        let mut saved = Saved {
            state: TaskState::Ready,
            prepared: true,
            action: None,
            question: None,
            active: false,
            owner: false,
            limit: false,
            pr_open: false,
            workspace_conflict: false,
            queued: false,
            paused: false,
        };
        assert!(super::status(&saved, None).is_none());
        let mut live = Live {
            running: true,
            ..Live::default()
        };
        assert_eq!(super::status(&saved, Some(&live)).unwrap().kind, K::Running);
        live.stopping = true;
        assert_eq!(
            super::status(&saved, Some(&live)).unwrap().kind,
            K::Stopping
        );
        live.stopping = false;
        live.waiting_until = Some(905);
        live.reset_ms = Some(900);
        let waiting = super::status(&saved, Some(&live)).unwrap();
        assert_eq!(
            (waiting.kind, waiting.reason, waiting.resets_ms),
            (K::Waiting, Some(R::Reset), Some(900))
        );
        // Without the worker, the persisted limit is a question, not an automatic wait.
        saved.limit = true;
        assert_eq!(super::status(&saved, None).unwrap().reason, Some(R::Limit));
        saved.limit = false;
        saved.owner = true;
        assert_eq!(
            super::status(&saved, None).unwrap().reason,
            Some(R::Recovery)
        );
        saved.state = TaskState::Blocked;
        assert_eq!(
            super::status(&saved, None).unwrap().reason,
            Some(R::StopConfirmation)
        );
        saved.owner = false;
        saved.state = TaskState::Interrupted;
        assert_eq!(
            super::status(&saved, None).unwrap().reason,
            Some(R::Interrupted)
        );
        // A direct conversation that stopped the Lead needs the user, ahead of
        // the empty question it leaves behind.
        saved.state = TaskState::Waiting;
        saved.action = Some("ask".into());
        saved.paused = true;
        let paused = super::status(&saved, None).unwrap();
        assert_eq!(
            (paused.kind, paused.reason),
            (K::ResponseNeeded, Some(R::RolePaused))
        );
        saved.paused = false;
        saved.action = None;
        saved.state = TaskState::Ready;
        saved.active = true;
        assert_eq!(super::status(&saved, None).unwrap().reason, Some(R::Error));
        saved.active = false;
        saved.state = TaskState::Completed;
        assert_eq!(
            super::status(&saved, None).unwrap().reason,
            Some(R::Completed)
        );
        saved.pr_open = true;
        assert_eq!(
            super::status(&saved, None).unwrap().reason,
            Some(R::PullRequestOpen)
        );
        saved.pr_open = false;
        assert_eq!(
            super::status(&saved, None).unwrap().reason,
            Some(R::Completed)
        );
    }

    #[test]
    fn rows_carry_every_observed_pull_request_oldest_first() -> Result<()> {
        let (_root, original, _) = super::super::tests::fixture()?;
        let pr = |number: u64, state: &str| {
            serde_json::json!({"tool_id":number,"attempt_id":1,"observed_ms":number,"number":number,
                "url":format!("https://github.com/example/repo/pull/{number}"),"state":state,
                "head_commit":"a".repeat(40),"base":"main"})
        };
        original.store.db.execute(
            "UPDATE orchestrations SET data=json_set(data,'$.pull_requests',json(?2)) WHERE task_id=?1",
            rusqlite::params![
                original.task_id,
                serde_json::json!([pr(1, "merged"), pr(2, "open")]).to_string()
            ],
        )?;
        let app = TaskRuntime::try_new(&original.store.path, original.config.snapshot())?;
        let row = app
            .overview(None, 50)?
            .tasks
            .into_iter()
            .find(|t| t.id == original.task_id)
            .unwrap();
        assert_eq!(
            row.pull_requests
                .iter()
                .map(|pr| (pr.number, pr.state.as_str(), pr.title.is_none()))
                .collect::<Vec<_>>(),
            [(1, "merged", true), (2, "open", true)]
        );
        Ok(())
    }
}
