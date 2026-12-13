//! Sidebar and Archive rows over saved facts and this runtime's existing workers.
//! Listing never attaches a controller, starts a worker or inspects project files.
use super::task_controller::StatusLine;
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
    /// Bremen closed while the task worked; its Resume card waits for the user.
    Closed,
    /// The Lead's CLI sign-in ended and the account has not been checked
    /// again since; the sign-in card waits for the user.
    SignedOut,
    Interrupted,
    Error,
    Completed,
    PullRequestOpen,
}
/// What the worker's last status says happened, so a screen names it without
/// reading `detail`, which then holds only the underlying error.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatusLabel {
    /// The worker panicked; the run's processes may still need checking.
    WorkerExited,
    /// Waiting out a lost connection failed.
    RetryFailed,
    /// Checking that the run's processes stopped failed.
    StopCheckFailed,
    /// A message was saved, but starting the run for it failed.
    MessageNotStarted,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TaskStatus {
    pub kind: TaskStatusKind,
    pub reason: Option<TaskStatusReason>,
    pub label: Option<TaskStatusLabel>,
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
    /// The branch the PR goes into.
    pub base: String,
    pub title: Option<String>,
    pub additions: Option<u64>,
    pub deletions: Option<u64>,
    /// GitHub's merge time of a merged PR, when a command output carried it.
    pub merged_ms: Option<i64>,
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
    /// What stopped it, while it waits on a usage limit.
    pub limit: Option<crate::LimitCause>,
}

#[derive(Default)]
struct Live {
    running: bool,
    stopping: bool,
    pending: Option<Prompt>,
    waiting_until: Option<i64>,
    reset_ms: Option<i64>,
    status: Option<StatusLine>,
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
    /// Stopped because Bremen closed (`quit_stop`), not by the user.
    closed: bool,
    /// The Lead stopped signed out: `Some(true)` until a later check of the
    /// same account passes, then `Some(false)`.
    signed_out: Option<bool>,
}
fn status(saved: &Saved, live: Option<&Live>) -> Option<TaskStatus> {
    use TaskStatusKind as K;
    use TaskStatusReason as R;
    let idle = Live::default();
    let live = live.unwrap_or(&idle);
    // The worker's label goes only with the worker's own detail.
    let mut label = None;
    let mut shown = || {
        let line = live.status.clone().unwrap_or_default();
        label = line.label;
        line.text
    };
    // As the task screen's sign-in card: only a task that stopped on its own,
    // not one the user stopped, finished, or that waits on a limit.
    let signed_out = saved.signed_out.filter(|_| {
        !saved.limit && !matches!(saved.state, TaskState::Interrupted | TaskState::Completed)
    });
    let (kind, reason, detail) = if let Some(prompt) = &live.pending {
        let cleanup = matches!(prompt.kind, "agent_cleanup" | "recovery_cleanup");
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
        (K::Stopping, None, shown())
    } else if live.waiting_until.is_some() && live.running {
        (K::Waiting, Some(R::Reset), shown())
    } else if live.running {
        (K::Running, None, shown())
    } else if saved.owner || saved.state == TaskState::Blocked {
        (
            K::ResponseNeeded,
            Some(if saved.owner && saved.state == TaskState::Blocked {
                R::StopConfirmation
            } else {
                R::Recovery
            }),
            shown(),
        )
    } else if saved.workspace_conflict {
        (
            K::ResponseNeeded,
            Some(R::WorkspaceChanged),
            Some("Review the changed files and choose Use current files".into()),
        )
    } else if saved.closed && saved.state == TaskState::Interrupted {
        (K::ResponseNeeded, Some(R::Closed), None)
    } else if signed_out == Some(true) {
        (K::ResponseNeeded, Some(R::SignedOut), None)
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
        (K::Stopped, Some(R::Interrupted), shown())
    } else if signed_out == Some(false) {
        // Signed in again: the task waits for Resume like one the user stopped.
        (K::Stopped, Some(R::Interrupted), None)
    } else if saved.active || live.result_reason.is_some() {
        (K::Stopped, live.result_reason.or(Some(R::Error)), shown())
    } else if matches!(saved.state, TaskState::Running | TaskState::Stopping) {
        (K::Stopped, Some(R::Interrupted), None)
    } else {
        // A never-started or historical unclassified row is not an error.
        return None;
    };
    Some(TaskStatus {
        kind,
        reason,
        label,
        detail,
        resets_ms: if kind == K::Waiting {
            live.reset_ms
        } else {
            None
        },
    })
}

const UNARCHIVED: &str = "NOT EXISTS(SELECT 1 FROM task_details WHERE task_id=t.id AND archived=1)";

impl TaskRuntime {
    fn live_tasks(&self) -> HashMap<i64, Live> {
        self.tasks
            .iter()
            .map(|(&id, task)| {
                let state = task.execution.shared.lock();
                (
                    id,
                    Live {
                        running: state.running,
                        stopping: state.cancelling || state.recovering,
                        pending: state.pending.as_ref().map(Prompt::for_display),
                        waiting_until: state.waiting_until,
                        reset_ms: state.reset_ms,
                        status: state.status.clone(),
                        changed_ms: state.changed_ms,
                        result_reason: state.result_reason,
                    },
                )
            })
            .collect()
    }

    /// Fetch folder names only for a palette search beyond the first Home page.
    /// A chat has no user folder. A Git task belongs to its source, not its checkout.
    pub fn task_folders(&self, before: i64) -> Result<HashMap<i64, Option<String>>> {
        let mut query = self.store.db.prepare(&format!(
            "SELECT t.id, CASE WHEN c.task_id IS NULL THEN
                coalesce(json_extract(g.data,'$.source'),t.workspace) END
             FROM tasks t LEFT JOIN git_workspaces g ON g.task_id=t.id
             LEFT JOIN chat_workspaces c ON c.task_id=t.id
             WHERE t.id < ?1 AND {UNARCHIVED}
             AND NOT EXISTS(SELECT 1 FROM task_trash WHERE task_id=t.id)
             AND t.id NOT IN ({})",
            self.store.legacy_conversation_tasks()
        ))?;
        let rows = query.query_map([before], |row| Ok((row.get(0)?, row.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Older sidebar pages need no new global badge or notification snapshot.
    pub fn older_tasks(&self, before: i64, limit: usize) -> Result<Vec<TaskListItem>> {
        ensure!(
            (1..=100).contains(&limit),
            "task page must contain 1–100 entries"
        );
        let live = self.live_tasks();
        let tx = self.store.db.unchecked_transaction()?;
        let sql = self.scan(&format!("t.id < ?1 AND {UNARCHIVED}"));
        let mut scan = tx.prepare(&format!("{sql} LIMIT ?2"))?;
        let rows = scan.query_map([before, i64::try_from(limit)?], saved_row)?;
        let mut tasks = Vec::new();
        for row in rows {
            let (id, state, mut saved, pull_requests, _, _, title) = row?;
            saved.state = crate::store::decode(state)?;
            self.check_sign_in(id, &mut saved)?;
            let current = live.get(&id);
            tasks.push(self.list_item(
                &tx,
                id,
                saved.prepared,
                status(&saved, current),
                pull_requests,
                title,
                current,
            )?);
        }
        Ok(tasks)
    }

    pub fn overview(&self, before: Option<i64>, limit: usize) -> Result<TaskOverview> {
        ensure!(
            (1..=100).contains(&limit),
            "task page must contain 1–100 entries"
        );
        let live = self.live_tasks();
        let tx = self.store.db.unchecked_transaction()?;
        // Scan only compact task/control facts for the global badge. Do not load
        // every saved workflow, transcript, provider state, plan, catalog or
        // project tree.
        let mut scan = tx.prepare(&self.scan(UNARCHIVED))?;
        let rows = scan.query_map([], saved_row)?;
        let mut tasks = Vec::new();
        let mut response_needed = 0;
        let mut notification_tasks = Vec::new();
        for row in rows {
            let (id, state, mut saved, pull_requests, request, _matches, title) = row?;
            saved.state = crate::store::decode(state)?;
            self.check_sign_in(id, &mut saved)?;
            let status = status(&saved, live.get(&id));
            // Tasks waiting for the user's answer, including one stopped on an
            // error (its failure card asks what to do); one the user stopped is not.
            response_needed += usize::from(status.as_ref().is_some_and(|s| {
                s.kind == TaskStatusKind::ResponseNeeded
                    || (s.kind == TaskStatusKind::Stopped
                        && s.reason == Some(TaskStatusReason::Error))
            }));
            // Reuse the badge scan and status calculation. No task/controller,
            // history, workspace or file reads for entries outside the page.
            // Read only for the few tasks stopped on a limit.
            let cause = if saved.limit {
                crate::limits::read(&tx, id)?.map(|question| question.cause())
            } else {
                None
            };
            notification_tasks.push(TaskNotificationState {
                id,
                request,
                title: title.clone(),
                limit: cause,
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
            tasks.push(self.list_item(
                &tx,
                id,
                saved.prepared,
                status,
                pull_requests,
                title,
                live.get(&id),
            )?);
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

    /// Whether a Lead's sign-out still holds: Bremen's account checks are in
    /// memory, so only signed-out rows pay one query for their last Lead.
    fn check_sign_in(&self, id: i64, saved: &mut Saved) -> Result<()> {
        if saved.signed_out.is_some() {
            let (still, _) = self
                .store
                .sign_out(id, Some(crate::LeadStopReason::SignedOut))?;
            saved.signed_out = Some(still);
        }
        Ok(())
    }

    /// One sidebar or Archive row from its saved facts; reads the task's
    /// folder, PRs and last activity, so only rows on the page pay for it.
    #[allow(clippy::too_many_arguments, reason = "the scan's columns for one row")]
    fn list_item(
        &self,
        tx: &rusqlite::Transaction<'_>,
        id: i64,
        prepared: bool,
        status: Option<TaskStatus>,
        pull_requests: Option<String>,
        title: Option<String>,
        live: Option<&Live>,
    ) -> Result<TaskListItem> {
        let task = self.store.task(id)?;
        let project = crate::git_workspace::project(tx, &task)?;
        let alone = self.store.alone_role(id, task.crew)?;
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
        Ok(TaskListItem {
            id,
            request: task.request.chars().take(180).collect(),
            title,
            workspace: task.workspace,
            project,
            alone,
            no_folder,
            state: task.state,
            crew: task.crew,
            prepared,
            status,
            // Parsed only for the page; the badge scan above needs just pr_open.
            pull_requests: pull_requests
                .map(|raw| serde_json::from_str::<Vec<PullRequestObservation>>(&raw))
                .transpose()?
                .unwrap_or_default()
                .into_iter()
                .map(|o| -> Result<_> {
                    // A merged PR whose output carried no time shows the one
                    // Bremen looked up, once found.
                    let merged_ms = match o.pr.merged_ms {
                        None if o.pr.state == "merged" => {
                            crate::publication::looked_up_merge_time(tx, &o.pr.url)?
                        }
                        observed => observed,
                    };
                    Ok(TaskPullRequest {
                        number: o.pr.number,
                        url: o.pr.url,
                        state: o.pr.state,
                        base: o.pr.base,
                        title: o.pr.title,
                        additions: o.pr.additions,
                        deletions: o.pr.deletions,
                        merged_ms,
                    })
                })
                .collect::<Result<_>>()?,
            last_activity_ms: journal.max(audit).max(live.and_then(|s| s.changed_ms)),
        })
    }

    /// Task rows of the scan's shape, newest first, outside Trash and the
    /// retired conversation containers.
    fn scan(&self, filter: &str) -> String {
        format!("SELECT t.id,t.state,f.task_id,f.action,f.question,coalesce(f.active,0),
            EXISTS(SELECT 1 FROM leases WHERE task_id=t.id),
            EXISTS(SELECT 1 FROM task_limits WHERE task_id=t.id),
            coalesce(f.pr_open,0),f.pull_requests,substr(t.request,1,180),
            1,
            coalesce((SELECT title FROM task_details WHERE task_id=t.id),f.title),coalesce(f.workspace_conflict,0),
            EXISTS(SELECT 1 FROM user_messages WHERE task_id=t.id AND status='pending'),
            coalesce(f.paused,0),
            EXISTS(SELECT 1 FROM task_quit_stops WHERE task_id=t.id),
            EXISTS(SELECT 1 FROM task_stop_reasons WHERE task_id=t.id AND data='\"signed_out\"')
            FROM tasks t LEFT JOIN orchestration_facts f ON f.task_id=t.id
            WHERE NOT EXISTS(SELECT 1 FROM task_trash WHERE task_id=t.id) AND {filter}
            AND t.id NOT IN ({}) ORDER BY t.id DESC", self.store.legacy_conversation_tasks())
    }

    /// Archived tasks as Home rows: folder, saved status, PRs and last
    /// activity. Archived tasks have no worker, so the status is the saved one.
    /// The most recently archived come first; tasks archived before Bremen
    /// recorded the time follow, newest task first.
    pub fn archived(&self) -> Result<Vec<TaskListItem>> {
        let tx = self.store.db.unchecked_transaction()?;
        let mut scan = tx.prepare(
            &self.scan("EXISTS(SELECT 1 FROM task_details WHERE task_id=t.id AND archived=1)"),
        )?;
        let rows = scan.query_map([], saved_row)?;
        let mut tasks = Vec::new();
        for row in rows {
            let (id, state, mut saved, pull_requests, _request, _matches, title) = row?;
            saved.state = crate::store::decode(state)?;
            self.check_sign_in(id, &mut saved)?;
            let status = status(&saved, None);
            tasks.push(self.list_item(
                &tx,
                id,
                saved.prepared,
                status,
                pull_requests,
                title,
                None,
            )?);
        }
        let times = self.store.archived_times()?;
        tasks.sort_by_key(|task| std::cmp::Reverse(times.get(&task.id).copied()));
        Ok(tasks)
    }
}

impl TaskRuntime {
    /// Tasks whose checkout Clean up may remove: finished or archived, with
    /// nothing running and nothing waiting on the user, and no activity since
    /// `before_ms`. The branch stays, and running the task again recreates the
    /// checkout. Each comes with its checkout folder; whether it holds
    /// uncommitted changes is not checked here.
    pub fn idle_copies(&self, before_ms: i64) -> Result<Vec<(i64, std::path::PathBuf)>> {
        let busy: std::collections::HashSet<i64> = self
            .tasks
            .iter()
            .filter(|(_, task)| {
                let state = task.execution.shared.lock();
                state.running || state.cancelling || state.recovering
            })
            .map(|(&id, _)| id)
            .collect();
        let tx = self.store.db.unchecked_transaction()?;
        let mut scan = tx.prepare(&self.scan("1"))?;
        let rows = scan.query_map([], saved_row)?;
        let mut idle = Vec::new();
        for row in rows {
            let (id, state, mut saved, ..) = row?;
            saved.state = crate::store::decode(state)?;
            if busy.contains(&id) || matches!(saved.state, TaskState::Running | TaskState::Stopping)
            {
                continue;
            }
            let archived: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM task_details WHERE task_id=?1 AND archived=1)",
                [id],
                |r| r.get(0),
            )?;
            let finished = match status(&saved, None) {
                Some(status) => match status.kind {
                    TaskStatusKind::Done => true,
                    TaskStatusKind::Stopped => {
                        archived && status.reason != Some(TaskStatusReason::Error)
                    }
                    _ => false,
                },
                None => archived,
            };
            if !finished {
                continue;
            }
            let last: Option<i64> = tx.query_row(
                "SELECT max(coalesce((SELECT max(at_ms) FROM timeline_entries WHERE task_id=?1),0),coalesce((SELECT max(at_ms) FROM events WHERE task_id=?1),0))",
                [id],
                |r| r.get(0),
            )?;
            if last.unwrap_or(0) >= before_ms {
                continue;
            }
            if let Some(checkout) = self.store.task_checkout(id)? {
                idle.push((id, checkout));
            }
        }
        Ok(idle)
    }
}

type SavedRow = (
    i64,
    String,
    Saved,
    Option<String>,
    String,
    bool,
    Option<String>,
);

fn saved_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<SavedRow> {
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
            closed: r.get(16)?,
            signed_out: r.get::<_, bool>(17)?.then_some(true),
        },
        r.get::<_, Option<String>>(9)?,
        r.get::<_, String>(10)?,
        r.get::<_, bool>(11)?,
        r.get::<_, Option<String>>(12)?,
    ))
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
    fn a_task_the_user_stopped_leaves_the_badge_but_one_stopped_on_an_error_counts() -> Result<()> {
        let (root, mut original, mut flow) = super::super::tests::fixture()?;
        original.store.cancel_task(original.task_id)?;
        let mut app = TaskRuntime::try_new(&original.store.path, original.config.snapshot())?;
        let overview = app.overview(None, 1)?;
        assert_eq!(overview.response_needed, 0);
        let status = overview.notification_tasks[0].status.as_ref().unwrap();
        assert_eq!(status.kind, TaskStatusKind::Stopped);
        assert_eq!(status.reason, Some(TaskStatusReason::Interrupted));

        // A saved step with no worker left to run it: stopped on an error.
        let project = root.path().join("other-project");
        std::fs::create_dir(&project)?;
        let failed = app.store.create_task("Failed", &project.canonicalize()?)?;
        flow["task_id"] = json!(failed.id);
        flow["active"] = json!({"kind": "role"});
        app.store.db.execute(
            "INSERT INTO orchestrations VALUES(?1,1,?2)",
            rusqlite::params![failed.id, flow.to_string()],
        )?;
        let overview = app.overview(None, 2)?;
        let status = overview.notification_tasks[0].status.as_ref().unwrap();
        assert_eq!(status.kind, TaskStatusKind::Stopped);
        assert_eq!(status.reason, Some(TaskStatusReason::Error));
        assert_eq!(overview.response_needed, 1);
        Ok(())
    }
    #[test]
    fn a_lead_signed_out_shows_the_amber_dot_until_the_user_stops_it() -> Result<()> {
        let (_root, mut original, mut flow) = super::super::tests::fixture()?;
        // A saved step with no worker left, as a stopped Lead leaves it.
        flow["active"] = json!("Dispatching");
        original.store.db.execute(
            "UPDATE orchestrations SET data=?2 WHERE task_id=?1",
            rusqlite::params![original.task_id, flow.to_string()],
        )?;
        let reason = |overview: &TaskOverview| overview.tasks[0].status.as_ref().unwrap().reason;
        // Another stop reason keeps the error.
        original
            .store
            .record_lead_error(original.task_id, &anyhow::anyhow!("boom"))?;
        let app = TaskRuntime::try_new(&original.store.path, original.config.snapshot())?;
        assert_eq!(
            reason(&app.overview(None, 1)?),
            Some(TaskStatusReason::Error)
        );
        original
            .store
            .record_lead_error(original.task_id, &crate::LeadStopReason::SignedOut.into())?;
        let overview = app.overview(None, 1)?;
        assert_eq!(
            overview.tasks[0].status.as_ref().unwrap().kind,
            TaskStatusKind::ResponseNeeded
        );
        assert_eq!(reason(&overview), Some(TaskStatusReason::SignedOut));
        assert_eq!(overview.response_needed, 1);
        // A Stop after the sign-out is the user's: the pause, not counted.
        original.store.cancel_task(original.task_id)?;
        let overview = app.overview(None, 1)?;
        assert_eq!(reason(&overview), Some(TaskStatusReason::Interrupted));
        assert_eq!(overview.response_needed, 0);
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
                approval: None,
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
            closed: false,
            signed_out: None,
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
        // A Lead that stopped signed out waits for the user, not as an error;
        // once the account checks again it waits for Resume.
        saved.signed_out = Some(true);
        let signed_out = super::status(&saved, None).unwrap();
        assert_eq!(
            (signed_out.kind, signed_out.reason),
            (K::ResponseNeeded, Some(R::SignedOut))
        );
        saved.signed_out = Some(false);
        let back = super::status(&saved, None).unwrap();
        assert_eq!((back.kind, back.reason), (K::Stopped, Some(R::Interrupted)));
        saved.signed_out = None;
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

    fn json_merge(mut value: serde_json::Value, extra: serde_json::Value) -> serde_json::Value {
        value
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        value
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
                serde_json::json!([
                    json_merge(pr(1, "merged"), serde_json::json!({"merged_ms": 1_796_569_071_000_i64})),
                    pr(2, "open")
                ])
                .to_string()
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
                .map(|pr| (
                    pr.number,
                    pr.state.as_str(),
                    pr.base.as_str(),
                    pr.merged_ms,
                    pr.title.is_none()
                ))
                .collect::<Vec<_>>(),
            [
                (1, "merged", "main", Some(1_796_569_071_000), true),
                (2, "open", "main", None, true)
            ]
        );
        Ok(())
    }

    #[test]
    fn a_merged_pr_without_a_time_shows_the_one_bremen_looked_up() -> Result<()> {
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
                serde_json::json!([pr(1, "merged"), pr(2, "merged"), pr(3, "open")]).to_string()
            ],
        )?;
        let url = |n: u64| format!("https://github.com/example/repo/pull/{n}");
        assert!(!original.store.merge_time_looked_up(&url(1))?);
        original
            .store
            .record_merge_time(&url(1), Some(1_796_569_071_000))?;
        original.store.record_merge_time(&url(2), None)?;
        // An open PR never shows a looked-up time.
        original.store.record_merge_time(&url(3), Some(1))?;
        // The first answer stays.
        original.store.record_merge_time(&url(1), None)?;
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
                .map(|pr| pr.merged_ms)
                .collect::<Vec<_>>(),
            [Some(1_796_569_071_000), None, None]
        );
        assert!(original.store.merge_time_looked_up(&url(2))?);
        Ok(())
    }

    #[test]
    fn home_facts_match_the_saved_workflow_json_through_raw_writes_and_reopen() -> Result<()> {
        use crate::orchestration::storage::stale_facts;
        let (root, original, flow) = super::super::tests::fixture()?;
        let mut store = Store::open(&original.store.path)?;
        let workspace = root.path().join("workspace");
        let pr = |number: u64, state: &str| {
            json!({"tool_id":number,"attempt_id":1,"observed_ms":number,"number":number,
                "url":format!("https://github.com/example/repo/pull/{number}"),"state":state,
                "head_commit":"a".repeat(40),"base":"main"})
        };
        let variant = |change: &dyn Fn(&mut serde_json::Value)| {
            let mut value = flow.clone();
            change(&mut value);
            value.to_string()
        };
        let workflows = [
            variant(&|_| {}),
            variant(&|v| v["action"] = json!({"kind":"model","request":{}})),
            variant(&|v| v["action"] = json!({"kind":"complete"})),
            variant(&|v| v["action"]["question"] = json!(7)),
            variant(&|v| v["active"] = json!({"Model":1})),
            variant(&|v| v["active"] = json!("Dispatching")),
            variant(&|v| {
                v.as_object_mut().unwrap().remove("active");
            }),
            variant(&|v| v["paused_for"] = json!(3)),
            variant(&|v| v["paused_for"] = json!(null)),
            variant(&|v| v["paused_for"] = json!("3")),
            variant(&|v| v["workspace_conflict"] = json!(2)),
            variant(&|v| v["workspace_conflict"] = json!(null)),
            variant(&|v| v["pull_requests"] = json!([pr(1, "merged"), pr(2, "open")])),
            variant(&|v| v["pull_requests"] = json!([pr(3, "merged")])),
            variant(&|v| v["pull_requests"] = json!([])),
            variant(&|v| v["title"] = json!("Saved title")),
            "{}".into(),
            "[]".into(),
        ];
        let mut ids = vec![original.task_id];
        for data in &workflows {
            let id = store.create_task("Raw workflow", &workspace)?.id;
            store.db.execute(
                "INSERT INTO orchestrations(task_id,revision,data) VALUES(?1,1,?2)",
                rusqlite::params![id, data],
            )?;
            ids.push(id);
        }
        // A task without a saved workflow has no facts.
        let bare = store.create_task("No workflow yet", &workspace)?.id;
        assert_eq!(stale_facts(&store.db)?, Vec::<i64>::new());
        let facts = |id: i64| -> Result<(Option<String>, bool, bool, bool, bool)> {
            Ok(store.db.query_row(
                "SELECT action,active,pr_open,workspace_conflict,paused FROM orchestration_facts WHERE task_id=?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )?)
        };
        // The matrix reaches every fact, so equality is not trivially empty.
        assert!(facts(ids[5])?.1);
        assert!(facts(ids[8])?.4);
        assert!(facts(ids[11])?.3);
        assert!(facts(ids[13])?.2);
        assert_eq!(facts(ids[2])?.0.as_deref(), Some("model"));
        let absent: bool = store.db.query_row(
            "SELECT NOT EXISTS(SELECT 1 FROM orchestration_facts WHERE task_id=?1)",
            [bare],
            |r| r.get(0),
        )?;
        assert!(absent);

        // Each raw writer keeps the facts in step.
        store.db.execute(
            "UPDATE orchestrations SET data=json_set(data,'$.paused_for',5,'$.title','Edited') WHERE task_id=?1",
            [ids[1]],
        )?;
        store.db.execute(
            "UPDATE orchestrations SET data=?2 WHERE task_id=?1",
            rusqlite::params![ids[8], workflows[0]],
        )?;
        store.db.execute(
            "INSERT INTO orchestrations(task_id,revision,data) VALUES(?1,1,?2) ON CONFLICT(task_id) DO UPDATE SET data=excluded.data",
            rusqlite::params![ids[13], workflows[10]],
        )?;
        store
            .db
            .execute("DELETE FROM orchestrations WHERE task_id=?1", [ids[3]])?;
        store.db.execute(
            "UPDATE orchestrations SET revision=revision+1 WHERE task_id=?1",
            [ids[4]],
        )?;
        assert_eq!(stale_facts(&store.db)?, Vec::<i64>::new());
        assert!(facts(ids[1])?.4);
        assert!(facts(ids[13])?.3);

        // Invalid JSON keeps a facts row with no facts, so the task stays prepared.
        store.db.execute(
            "UPDATE orchestrations SET data='invalid JSON' WHERE task_id=?1",
            [ids[6]],
        )?;
        assert_eq!(facts(ids[6])?, (None, false, false, false, false));

        // A save with the same facts does not write the facts row.
        store.db.execute_batch("CREATE TEMP TABLE fact_writes(task_id);
            CREATE TEMP TRIGGER count_fact_writes AFTER UPDATE ON main.orchestration_facts BEGIN INSERT INTO fact_writes VALUES(NEW.task_id); END;")?;
        store.db.execute(
            "UPDATE orchestrations SET data=json_set(data,'$.feedback','More text') WHERE task_id=?1",
            [ids[1]],
        )?;
        let writes: i64 = store
            .db
            .query_row("SELECT count(*) FROM fact_writes", [], |r| r.get(0))?;
        assert_eq!(writes, 0);

        // A store saved before the facts existed gets them, and their
        // triggers, on its next open.
        store.db.execute_batch(
            "DROP TABLE temp.fact_writes; DROP TRIGGER orchestration_facts_insert;
             DROP TRIGGER orchestration_facts_update; DROP TRIGGER orchestration_facts_delete;
             DROP TABLE orchestration_facts;",
        )?;
        store.db.execute(
            "INSERT INTO orchestrations(task_id,revision,data) VALUES(?1,1,?2)",
            rusqlite::params![bare, workflows[12]],
        )?;
        drop(store);
        let store = Store::open(&original.store.path)?;
        assert_eq!(stale_facts(&store.db)?, Vec::<i64>::new());
        store.db.execute(
            "UPDATE orchestrations SET data=?2 WHERE task_id=?1",
            rusqlite::params![bare, workflows[4]],
        )?;
        assert_eq!(stale_facts(&store.db)?, Vec::<i64>::new());
        Ok(())
    }
}
