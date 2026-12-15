//! The SQLite task store: tasks, calls, workspace leases, checkpoints, events and
//! the admission that starts a call. An older store may still hold the retired
//! `conversations` table; its hidden execution tasks stay out of task lists.
//! Opening drops the local command tables an older build left.
use crate::policy;
use crate::providers::ConnectionCache;
use crate::{
    Assignment, Attempt, Checkpoint, CrewRef, FileIdentity, GitWorkspace, Outcome, Policy,
    ProcessOwner, ProcessPhase, ProcessRecord, Progress, PromptInput, QuotaObservation,
    StopEvidence, Task, TaskState, Usage,
};
#[cfg(any(test, feature = "test-support"))]
use crate::{Event, Handoff, Verification};
use anyhow::{ensure, Context, Result};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::de::DeserializeOwned;
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock, RwLockReadGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[cfg(target_os = "macos")]
use crate::workspace_observation::{FreeWorkspaceObservation, WorkspaceObservation};

// Admission must reject a policy left behind by a panicking settings update.
fn read_live_policy(source: &RwLock<Policy>) -> Result<RwLockReadGuard<'_, Policy>> {
    source.read().map_err(|_| {
        anyhow::anyhow!("Execution policy is unavailable after a failed settings update")
    })
}

// Stable format identity (ADE1), independent of the product's display name.
pub(crate) const APPLICATION_ID: i64 = 0x41444531;
/// Pre-release baseline: every table, index and trigger is created at once.
/// A store written by an earlier development build is refused, not upgraded.
pub(crate) const SCHEMA_VERSION: i64 = 3;
// Product decision: keep at most 4 MiB of write-ahead log once it is reset.
// That is about one automatic checkpoint (1,000 pages), so ordinary writing
// never shrinks and regrows the file, while a burst that a long reader let
// grow is returned to the disk. SQLite truncates only when the log resets, so
// the file can still exceed this while a reader holds an old snapshot.
pub(crate) const JOURNAL_SIZE_LIMIT: i64 = 4 * 1024 * 1024;

const SCHEMA: &str = "
CREATE TABLE tasks(id INTEGER PRIMARY KEY,request TEXT NOT NULL,workspace TEXT NOT NULL,state TEXT NOT NULL,initial_delivery TEXT);
CREATE TABLE task_sequence(value INTEGER NOT NULL,reclaim_pending INTEGER NOT NULL DEFAULT 0);
INSERT INTO task_sequence(value) VALUES(0);
CREATE TRIGGER task_sequence_insert AFTER INSERT ON tasks BEGIN UPDATE task_sequence SET value=max(value,NEW.id); END;
CREATE TABLE task_trash(task_id INTEGER PRIMARY KEY REFERENCES tasks(id),deleted_ms INTEGER NOT NULL,expires_ms INTEGER NOT NULL,purging INTEGER NOT NULL DEFAULT 0,last_cleanup_ms INTEGER NOT NULL DEFAULT 0);
CREATE INDEX task_trash_expiry ON task_trash(expires_ms);
CREATE TABLE attempts(id INTEGER PRIMARY KEY,task_id INTEGER NOT NULL REFERENCES tasks(id),data TEXT NOT NULL);
CREATE INDEX attempts_task ON attempts(task_id,id);
CREATE TABLE leases(workspace TEXT PRIMARY KEY,task_id INTEGER NOT NULL UNIQUE REFERENCES tasks(id),attempt_id INTEGER NOT NULL UNIQUE REFERENCES attempts(id));
CREATE TABLE checkpoints(id INTEGER PRIMARY KEY,task_id INTEGER NOT NULL REFERENCES tasks(id),data TEXT NOT NULL);
CREATE INDEX checkpoints_task ON checkpoints(task_id,id);
CREATE TABLE usage(attempt_id INTEGER NOT NULL REFERENCES attempts(id),meter TEXT NOT NULL,data TEXT NOT NULL,PRIMARY KEY(attempt_id,meter));
CREATE TABLE speed_observations(attempt_id INTEGER NOT NULL REFERENCES attempts(id),source_id TEXT NOT NULL,data TEXT NOT NULL,PRIMARY KEY(attempt_id,source_id));
CREATE TABLE prompt_inputs(attempt_id INTEGER NOT NULL REFERENCES attempts(id),turn INTEGER NOT NULL,data TEXT NOT NULL,PRIMARY KEY(attempt_id,turn));
CREATE TABLE verifications(id INTEGER PRIMARY KEY,task_id INTEGER NOT NULL REFERENCES tasks(id),data TEXT NOT NULL,valid INTEGER NOT NULL DEFAULT 1);
CREATE TABLE events(id INTEGER PRIMARY KEY,task_id INTEGER NOT NULL REFERENCES tasks(id),attempt_id INTEGER REFERENCES attempts(id),at_ms INTEGER NOT NULL,kind TEXT NOT NULL,data TEXT NOT NULL);
CREATE INDEX events_task ON events(task_id,id);
CREATE INDEX events_attempt_kind ON events(attempt_id,kind,id) WHERE attempt_id IS NOT NULL;
CREATE TABLE processes(attempt_id INTEGER PRIMARY KEY REFERENCES attempts(id),data TEXT NOT NULL);
CREATE TABLE provider_states(attempt_id INTEGER PRIMARY KEY REFERENCES attempts(id),data TEXT NOT NULL);
CREATE TABLE provider_snapshots(provider TEXT NOT NULL,account TEXT NOT NULL,data TEXT NOT NULL,PRIMARY KEY(provider,account));
CREATE TABLE account_labels(provider TEXT NOT NULL,account TEXT NOT NULL,product TEXT NOT NULL,label TEXT NOT NULL,PRIMARY KEY(provider,account,product));
CREATE TABLE task_account_labels(task_id INTEGER NOT NULL REFERENCES tasks(id),provider TEXT NOT NULL,account TEXT NOT NULL,product TEXT NOT NULL,label TEXT NOT NULL,PRIMARY KEY(task_id,provider,account,product));
CREATE TABLE git_workspaces(task_id INTEGER PRIMARY KEY REFERENCES tasks(id),data TEXT NOT NULL);
CREATE TABLE chat_workspaces(task_id INTEGER PRIMARY KEY REFERENCES tasks(id),data TEXT NOT NULL);
CREATE TABLE workspace_baselines(task_id INTEGER PRIMARY KEY REFERENCES tasks(id),data TEXT NOT NULL);
CREATE TABLE workspace_texts(hash TEXT PRIMARY KEY,text TEXT NOT NULL);
CREATE TABLE workspace_files(task_id INTEGER NOT NULL REFERENCES tasks(id),path BLOB NOT NULL,data TEXT NOT NULL,text_hash TEXT REFERENCES workspace_texts(hash),PRIMARY KEY(task_id,path));
CREATE INDEX workspace_files_text ON workspace_files(text_hash);
CREATE TABLE roles(id INTEGER PRIMARY KEY AUTOINCREMENT,revision INTEGER NOT NULL,deleted INTEGER NOT NULL DEFAULT 0);
CREATE TABLE role_revisions(role_id INTEGER NOT NULL REFERENCES roles(id),revision INTEGER NOT NULL,data TEXT NOT NULL,PRIMARY KEY(role_id,revision));
CREATE TABLE teams(id INTEGER PRIMARY KEY AUTOINCREMENT,revision INTEGER NOT NULL,deleted INTEGER NOT NULL DEFAULT 0,ad_hoc INTEGER NOT NULL DEFAULT 0);
CREATE TABLE team_revisions(team_id INTEGER NOT NULL REFERENCES teams(id),revision INTEGER NOT NULL,data TEXT NOT NULL,PRIMARY KEY(team_id,revision));
CREATE TABLE team_default(singleton INTEGER PRIMARY KEY CHECK(singleton=1),team_id INTEGER NOT NULL REFERENCES teams(id));
CREATE TABLE team_roles(team_id INTEGER NOT NULL REFERENCES teams(id),role_id INTEGER NOT NULL REFERENCES roles(id),PRIMARY KEY(team_id,role_id));
CREATE INDEX role_teams ON team_roles(role_id,team_id);
CREATE TABLE task_teams(task_id INTEGER PRIMARY KEY REFERENCES tasks(id),team_id INTEGER NOT NULL,revision INTEGER NOT NULL,FOREIGN KEY(team_id,revision) REFERENCES team_revisions(team_id,revision));
CREATE TABLE orchestrations(task_id INTEGER PRIMARY KEY REFERENCES tasks(id),revision INTEGER NOT NULL,data TEXT NOT NULL);
CREATE TABLE task_limits(task_id INTEGER PRIMARY KEY REFERENCES tasks(id),data TEXT NOT NULL);
CREATE TABLE task_model_changes(id INTEGER PRIMARY KEY,task_id INTEGER NOT NULL REFERENCES tasks(id),role TEXT NOT NULL,data TEXT NOT NULL);
CREATE INDEX task_model_changes_role ON task_model_changes(task_id,role,id);
CREATE TABLE task_quota_grants(task_id INTEGER NOT NULL REFERENCES tasks(id),model TEXT NOT NULL,window TEXT NOT NULL,resets_ms INTEGER NOT NULL,PRIMARY KEY(task_id,model,window));
CREATE TABLE agent_tools(id INTEGER PRIMARY KEY,task_id INTEGER NOT NULL REFERENCES tasks(id),attempt_id INTEGER NOT NULL REFERENCES attempts(id),turn_id TEXT NOT NULL,item_id TEXT NOT NULL,data TEXT NOT NULL,UNIQUE(attempt_id,turn_id,item_id));
CREATE INDEX agent_tools_task ON agent_tools(task_id,id);
CREATE TABLE user_messages(id INTEGER PRIMARY KEY,task_id INTEGER NOT NULL REFERENCES tasks(id),client_id TEXT NOT NULL,at_ms INTEGER NOT NULL,text TEXT NOT NULL,reply_to INTEGER,question TEXT,context_bytes INTEGER NOT NULL,status TEXT NOT NULL CHECK(status IN ('pending','applied','cancelled')),delivery TEXT,delivered_ms INTEGER,delivered_attempt_id INTEGER,deleted INTEGER NOT NULL DEFAULT 0,UNIQUE(task_id,client_id));
CREATE INDEX user_messages_pending ON user_messages(task_id,status,id);
CREATE INDEX user_messages_task ON user_messages(task_id,id);
CREATE TABLE timeline_meta(identity TEXT NOT NULL);
INSERT INTO timeline_meta VALUES(lower(hex(randomblob(16))));
CREATE TABLE timeline_heads(task_id INTEGER PRIMARY KEY REFERENCES tasks(id),seq INTEGER NOT NULL DEFAULT 0,omitted INTEGER NOT NULL DEFAULT 0,prior_history INTEGER NOT NULL DEFAULT 0,capture_open INTEGER NOT NULL DEFAULT 0,capture_start_seq INTEGER NOT NULL DEFAULT 0);
CREATE TABLE timeline_entries(task_id INTEGER NOT NULL REFERENCES tasks(id),seq INTEGER NOT NULL,at_ms INTEGER NOT NULL,data TEXT NOT NULL,PRIMARY KEY(task_id,seq)) WITHOUT ROWID;
CREATE INDEX timeline_chapters ON timeline_entries(task_id,json_extract(data,'$.source.attempt_id'),json_extract(data,'$.payload.kind'),seq) WHERE json_extract(data,'$.payload.kind') IN ('assignment','transition');
";

/// Admission stopped before submission because newer user intent is waiting.
/// This is not evidence of a provider or protocol failure.
#[derive(Debug)]
pub(crate) struct PendingUserMessages;

impl std::fmt::Display for PendingUserMessages {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("new user messages must be applied before another provider turn or approval")
    }
}

impl std::error::Error for PendingUserMessages {}

/// Admission observed external file changes before admitting an execution.
#[derive(Debug)]
pub(crate) struct WorkspaceChanged {
    pub checkpoint: i64,
}
impl std::fmt::Display for WorkspaceChanged {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("workspace changed after checkpoint; explicit reconciliation required")
    }
}
impl std::error::Error for WorkspaceChanged {}

/// The workflow revision a claimed turn runs under. Admission compares the
/// files with the latest checkpoint whatever saved it, so a checkpoint Bremen
/// saved after the claim never blocks it.
#[derive(Clone, Copy)]
pub(crate) struct WorkflowBoundary {
    pub revision: i64,
}
/// Returns the saved direct turn that this admission runs as, if any.
pub(crate) fn check_workflow_boundary(
    db: &Connection,
    task_id: i64,
    boundary: Option<WorkflowBoundary>,
) -> Result<Option<crate::orchestration::direct::DirectTurn>> {
    let Some(boundary) = boundary else {
        return Ok(None);
    };
    let flow =
        crate::orchestration::storage::read_state(db, task_id)?.context("Task has no workflow")?;
    // A saved direct turn was accepted from the oldest pending message, so
    // every message still pending is newer. Like any message during a
    // direct turn (`messages::blocking`), it waits for the turn to end.
    ensure!(
        flow.direct.is_some() || crate::messages::ahead_of_lead(db, task_id)? == 0,
        PendingUserMessages
    );
    ensure!(
        boundary.revision == flow.revision,
        "orchestration changed; reload before continuing"
    );
    Ok(flow.direct)
}

/// SQL for an `attempts` row that is a role call or direct turn writing the workspace.
pub(crate) const WRITING_CALL: &str = "json_extract(data,'$.assignment.writes_workspace')=1 AND (json_extract(data,'$.parent_attempt') IS NOT NULL OR json_extract(data,'$.question_for') IS NOT NULL)";
/// SQL for an `attempts` row that is a role call not yet ended, asked to stop
/// or not: it can stream until it ends, across the Lead's turns.
pub(crate) const RUNNING_ROLE_CALL: &str =
    "json_extract(data,'$.parent_attempt') IS NOT NULL AND json_extract(data,'$.ended_ms') IS NULL";
pub(crate) fn encode(value: &impl Serialize) -> Result<String> {
    Ok(serde_json::to_string(value)?)
}
pub(crate) fn decode<T: DeserializeOwned>(value: String) -> Result<T> {
    Ok(serde_json::from_str(&value)?)
}
/// Adds a column that a store saved before it existed lacks. `table`,
/// `column` and `definition` are Bremen's own constants, never input.
pub(crate) fn add_column_if_missing(
    db: &Connection,
    table: &str,
    column: &str,
    definition: &str,
) -> Result<()> {
    let exists: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info(?1) WHERE name=?2)",
        [table, column],
        |r| r.get(0),
    )?;
    if !exists {
        db.execute_batch(&format!(
            "ALTER TABLE {table} ADD COLUMN {column} {definition};"
        ))?;
    }
    Ok(())
}
pub(crate) fn now() -> Result<i64> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)?
        .as_millis()
        .try_into()?)
}
pub(crate) fn task(db: &Connection, id: i64) -> Result<Task> {
    crate::trash::ensure_active(db, id)?;
    task_including_trash(db, id)
}
pub(crate) fn task_including_trash(db: &Connection, id: i64) -> Result<Task> {
    let (request, workspace, state, crew): (String, String, String, Option<CrewRef>) = db.query_row(
        "SELECT t.request,t.workspace,t.state,s.team_id,s.revision FROM tasks t LEFT JOIN task_teams s ON s.task_id=t.id WHERE t.id=?1",
        [id],
        |r| {
            let crew = match r.get::<_, Option<i64>>(3)? {
                Some(id) => Some(CrewRef { id, revision: r.get(4)? }),
                None => None,
            };
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, crew))
        },
    )?;
    Ok(Task {
        id,
        request,
        workspace: workspace.into(),
        state: decode(state)?,
        crew,
    })
}
pub(crate) fn attempt(db: &Connection, id: i64) -> Result<Attempt> {
    decode(db.query_row("SELECT data FROM attempts WHERE id=?1", [id], |r| r.get(0))?)
}
pub(crate) fn last_attempt(db: &Connection, task: i64) -> Result<Option<Attempt>> {
    let raw: Option<String> = db
        .query_row(
            "SELECT data FROM attempts WHERE task_id=?1 ORDER BY id DESC LIMIT 1",
            [task],
            |r| r.get(0),
        )
        .optional()?;
    raw.map(decode).transpose()
}
pub(crate) fn latest_checkpoint(db: &Connection, task: i64) -> Result<Option<Checkpoint>> {
    let raw: Option<String> = db
        .query_row(
            "SELECT data FROM checkpoints WHERE task_id=?1 ORDER BY id DESC LIMIT 1",
            [task],
            |r| r.get(0),
        )
        .optional()?;
    raw.map(decode).transpose()
}
fn save_attempt(db: &Connection, value: &Attempt) -> Result<()> {
    db.execute(
        "UPDATE attempts SET data=?2 WHERE id=?1",
        params![value.id, encode(value)?],
    )?;
    Ok(())
}
pub(crate) fn state(db: &Connection, id: i64, value: TaskState) -> Result<()> {
    crate::quit_stop::forget_on_state(db, id, value)?;
    db.execute(
        "UPDATE tasks SET state=?2 WHERE id=?1",
        params![id, encode(&value)?],
    )?;
    Ok(())
}
pub(crate) fn audit(
    db: &Connection,
    task: i64,
    run: Option<i64>,
    kind: &str,
    data: &impl Serialize,
) -> Result<()> {
    db.execute(
        "INSERT INTO events(task_id,attempt_id,at_ms,kind,data) VALUES(?1,?2,?3,?4,?5)",
        params![task, run, now()?, kind, encode(data)?],
    )?;
    crate::timeline::audit(db, task, run, kind, data)?;
    if matches!(
        kind,
        "orchestration_updated" | "orchestration_started" | "team_selected"
    ) {
        crate::thread::refresh(db, task)?;
    }
    Ok(())
}
// Managed tasks retain their original comparison boundary even when commands
// move HEAD or remove paths from the current index.
pub(crate) fn task_workspace_revision(db: &Connection, workspace: &Path) -> Result<String> {
    #[cfg(target_os = "macos")]
    {
        crate::git_workspace::revision(db, workspace)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = db;
        workspace_revision(workspace)
    }
}

pub(crate) fn checkpoint(
    db: &Connection,
    task: &Task,
    run: Option<&Attempt>,
    progress: Progress,
) -> Result<Checkpoint> {
    #[cfg(target_os = "macos")]
    crate::git_workspace::validate_managed(db, &task.workspace)?;
    ensure!(
        task.workspace.canonicalize()? == task.workspace,
        "workspace identity changed"
    );
    let revision = task_workspace_revision(db, &task.workspace)?;
    save_checkpoint_record(db, task, run, progress, revision)
}

/// Save a freshly observed revision. Keep observation and persistence in one
/// transaction, or keep the workspace lease and revalidate its workspace context
/// in this transaction. No execution or host callback may intervene.
pub(crate) fn save_checkpoint_record(
    db: &Connection,
    task: &Task,
    run: Option<&Attempt>,
    progress: Progress,
    revision: String,
) -> Result<Checkpoint> {
    // Keep the cheap identity check at persistence even when the just-observed
    // contents are reused. Replacing a managed worktree must still block it.
    #[cfg(target_os = "macos")]
    crate::git_workspace::validate_managed(db, &task.workspace)?;
    ensure!(
        task.workspace.canonicalize()? == task.workspace,
        "workspace identity changed"
    );
    db.execute(
        "INSERT INTO checkpoints(task_id,data) VALUES(?1,'{}')",
        [task.id],
    )?;
    let value = Checkpoint {
        id: db.last_insert_rowid(),
        task_id: task.id,
        attempt_id: run.map(|a| a.id),
        seq: run.map(|a| a.last_seq),
        created_ms: now()?,
        workspace_revision: revision,
        workspace_snapshot: None,
        progress,
        crew: task.crew,
    };
    db.execute(
        "UPDATE checkpoints SET data=?2 WHERE id=?1",
        params![value.id, encode(&value)?],
    )?;
    Ok(value)
}
pub(crate) fn workspace_free(db: &Connection, workspace: &Path) -> Result<()> {
    crate::trash::ensure_workspace_available(db, workspace)?;
    #[cfg(target_os = "macos")]
    crate::git_workspace::validate_managed(db, workspace)?;
    ensure!(
        workspace.canonicalize()? == workspace,
        "workspace identity changed"
    );
    workspace_writers_free(db, workspace)
}

/// Lease-only exclusion also works for retired or trashed workspaces. Their
/// own cleanup paths separately validate the saved directory and Git identities.
pub(crate) fn workspace_writers_free(db: &Connection, workspace: &Path) -> Result<()> {
    workspace_executions_free(db, workspace)?;
    #[cfg(target_os = "macos")]
    crate::git_workspace::ensure_no_workspace_restore(db, workspace, None)?;
    Ok(())
}

/// Only restore recovery may separately exclude its own durable restore lease.
pub(crate) fn workspace_executions_free(db: &Connection, workspace: &Path) -> Result<()> {
    other_executions_free(db, workspace, None)
}

/// Like `workspace_executions_free`, but leaves out the leases of `except`,
/// whose caller ends that task's own execution itself.
pub(crate) fn other_executions_free(
    db: &Connection,
    workspace: &Path,
    except: Option<i64>,
) -> Result<()> {
    let mut query = db.prepare(
        "SELECT t.workspace FROM leases l JOIN tasks t ON t.id=l.task_id WHERE l.task_id IS NOT ?1",
    )?;
    let paths = query.query_map([except], |r| r.get::<_, String>(0))?;
    for path in paths {
        let path = PathBuf::from(path?);
        ensure!(
            !path.starts_with(workspace) && !workspace.starts_with(&path),
            WorkspaceBusy
        );
    }
    Ok(())
}

#[derive(Debug)]
pub(crate) struct WorkspaceBusy;
impl std::fmt::Display for WorkspaceBusy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("workspace overlaps an active or unconfirmed writer")
    }
}
impl std::error::Error for WorkspaceBusy {}

#[derive(Debug)]
pub(crate) struct WorkspaceReadChanged;
impl std::fmt::Display for WorkspaceReadChanged {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("workspace context changed while reading its changes; retry")
    }
}
impl std::error::Error for WorkspaceReadChanged {}

/// Display scans use a read transaction, then recheck this context in a short
/// write transaction. An overlapping execution invalidates the read even if it
/// finishes before the final check and leaves identical file contents.
#[cfg(target_os = "macos")]
#[derive(PartialEq, Eq)]
pub(crate) struct WorkspaceRead {
    task_id: i64,
    workspace: PathBuf,
    state: TaskState,
    crew: Option<CrewRef>,
    identity: FileIdentity,
    checkpoint: Option<i64>,
    activity: Vec<(i64, Option<i64>)>,
    managed: Option<GitWorkspace>,
}

#[cfg(target_os = "macos")]
impl WorkspaceRead {
    pub(crate) fn observe(db: &Connection, id: i64) -> Result<Self> {
        use std::os::unix::fs::MetadataExt;
        let task = task(db, id)?;
        workspace_free(db, &task.workspace)?;
        let metadata = std::fs::symlink_metadata(&task.workspace)?;
        ensure!(metadata.is_dir(), "workspace identity changed");
        let checkpoint = db.query_row(
            "SELECT max(id) FROM checkpoints WHERE task_id=?1",
            [id],
            |row| row.get(0),
        )?;
        let mut query = db.prepare(
            "SELECT t.id,(SELECT max(id) FROM events WHERE task_id=t.id) FROM tasks t WHERE t.workspace=?1 OR t.workspace='/' OR ?1='/' OR substr(t.workspace,1,length(?1)+1)=?1||'/' OR substr(?1,1,length(t.workspace)+1)=t.workspace||'/' ORDER BY t.id",
        )?;
        let activity = query
            .query_map([task.workspace.to_str()], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })?
            .collect::<rusqlite::Result<_>>()?;
        let managed = crate::git_workspace::for_workspace(db, &task.workspace)?;
        Ok(Self {
            task_id: id,
            workspace: task.workspace,
            state: task.state,
            crew: task.crew,
            identity: FileIdentity {
                device: metadata.dev(),
                inode: metadata.ino(),
            },
            checkpoint,
            activity,
            managed,
        })
    }

    pub(crate) fn validate(&self, db: &Connection) -> Result<()> {
        let current = Self::observe(db, self.task_id)?;
        ensure!(
            self.identity == current.identity && self.workspace == current.workspace,
            "workspace identity changed while reading its changes"
        );
        ensure!(*self == current, WorkspaceReadChanged);
        Ok(())
    }
}

/// The predicate of `events_terminal`, unqualified so it binds to the nearest
/// `events` in each query. SQLite uses a partial index only for a query that
/// repeats its predicate.
macro_rules! terminal_events {
    () => {
        "kind IN ('terminal_opened','terminal_closed')"
    };
}
pub(crate) use terminal_events;

/// Terminal lifetimes are a few events among every task's audit rows; the
/// terminal overlap and reconcile queries seek them through this index.
pub(crate) fn install_terminal_index(db: &Connection) -> Result<()> {
    db.execute_batch(concat!(
        "CREATE INDEX IF NOT EXISTS events_terminal ON events(kind,json_extract(data,'$.id'),at_ms) WHERE ",
        terminal_events!(),
        ";"
    ))?;
    Ok(())
}

/// Removes the local command rows an older build left, with the journal
/// entries and thread facts that point at them. A task that showed one loses
/// its thread items, which are rebuilt from its journal when it is next shown.
/// The check and the removal share a write transaction, so two connections
/// opening one store never both remove it and a crash leaves it to the next open.
pub(crate) fn drop_local_commands(db: &mut Connection) -> Result<()> {
    let exists = |db: &Connection| -> Result<bool> {
        Ok(db.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='commands')",
            [],
            |r| r.get(0),
        )?)
    };
    if !exists(db)? {
        return Ok(());
    }
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if exists(&tx)? {
        let tasks = tx
            .prepare(
                "SELECT task_id FROM commands
                UNION SELECT task_id FROM timeline_entries WHERE json_extract(data,'$.reference.kind')='command'
                UNION SELECT task_id FROM thread_facts WHERE kind='check'",
            )?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<i64>>>()?;
        tx.execute(
            "DELETE FROM timeline_entries WHERE json_extract(data,'$.reference.kind')='command'",
            [],
        )?;
        for task in tasks {
            crate::thread::discard(&tx, task)?;
        }
        // Children go first: dropping a table deletes its rows, and the
        // foreign keys are on.
        tx.execute_batch(
            "DROP TABLE IF EXISTS command_output;
            DROP TABLE IF EXISTS command_leases;
            DROP TABLE IF EXISTS commands;",
        )?;
    }
    tx.commit()?;
    Ok(())
}

/// The task's live executions share its workspace lease: `leases` claims the
/// workspace for the task, `lease_holders` names every attempt running under
/// it. A holder stays until its stop is confirmed, as the single lease did.
pub(crate) fn install_holders(db: &Connection) -> Result<()> {
    db.execute_batch("CREATE TABLE IF NOT EXISTS lease_holders(attempt_id INTEGER PRIMARY KEY REFERENCES attempts(id) ON DELETE CASCADE,task_id INTEGER NOT NULL REFERENCES tasks(id) ON DELETE CASCADE);CREATE INDEX IF NOT EXISTS lease_holders_task ON lease_holders(task_id,attempt_id);")?;
    Ok(())
}

pub(crate) fn owns_lease(db: &Connection, value: &Attempt) -> Result<()> {
    ensure!(
        holds(db, value.id, value.task_id)?,
        "attempt does not own this workspace"
    );
    Ok(())
}

pub(crate) fn holds(db: &Connection, attempt_id: i64, task_id: i64) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM lease_holders WHERE attempt_id=?1 AND task_id=?2)",
        params![attempt_id, task_id],
        |r| r.get(0),
    )?)
}

/// Whether any execution holds the task's workspace.
pub(crate) fn leased(db: &Connection, task_id: i64) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM lease_holders WHERE task_id=?1)",
        [task_id],
        |r| r.get(0),
    )?)
}

/// The attempt that took the task's current lease. A lease ended and taken
/// again names a different attempt.
pub(crate) fn lease_attempt(db: &Connection, task_id: i64) -> Result<Option<i64>> {
    Ok(db
        .query_row(
            "SELECT attempt_id FROM leases WHERE task_id=?1",
            [task_id],
            |r| r.get(0),
        )
        .optional()?)
}

/// Every attempt holding the task's workspace, oldest first.
pub(crate) fn holders(db: &Connection, task_id: i64) -> Result<Vec<Attempt>> {
    let mut query = db.prepare(
        "SELECT a.data FROM lease_holders h JOIN attempts a ON a.id=h.attempt_id WHERE h.task_id=?1 ORDER BY h.attempt_id",
    )?;
    let rows = query.query_map([task_id], |r| r.get::<_, String>(0))?;
    rows.map(|row| decode(row?)).collect()
}

/// The task state its holders imply: Blocked while a stop is unconfirmed,
/// Stopping once every holder was asked to stop with the task, otherwise
/// Running. A role call the user stopped alone does not stop the task.
fn held_state(db: &Connection, holders: &[Attempt]) -> Result<TaskState> {
    if holders.iter().any(|a| a.ended_ms.is_some()) {
        return Ok(TaskState::Blocked);
    }
    for holder in holders {
        if holder.stop_requested.is_none() || crate::role_stop::requested(db, holder.id)? {
            return Ok(TaskState::Running);
        }
    }
    Ok(TaskState::Stopping)
}

/// Roles may keep working after the Lead's turn ends. The task is free for a
/// new Lead or direct turn when nothing holds it, or only running role calls do.
pub(crate) fn top_level_free(db: &Connection, task: &Task) -> Result<bool> {
    if !leased(db, task.id)? {
        workspace_free(db, &task.workspace)?;
        return Ok(true);
    }
    roles_only(db, task)
}

/// Whether the task is held, and held only by role calls that are working or
/// that the user stopped alone and that are still exiting.
pub(crate) fn roles_only(db: &Connection, task: &Task) -> Result<bool> {
    let holders = holders(db, task.id)?;
    if holders.is_empty() || task.state != TaskState::Running {
        return Ok(false);
    }
    for holder in &holders {
        if !role_call_working(db, holder)? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// A role call that has not ended and was not stopped with the task.
fn role_call_working(db: &Connection, a: &Attempt) -> Result<bool> {
    if a.parent_attempt.is_none() || a.ended_ms.is_some() {
        return Ok(false);
    }
    Ok(a.stop_requested.is_none() || crate::role_stop::requested(db, a.id)?)
}

/// A role call still working: not ended and not asked to stop.
pub(crate) fn running_role(a: &Attempt) -> bool {
    a.parent_attempt.is_some() && a.ended_ms.is_none() && a.stop_requested.is_none()
}

/// A role call joins its Lead's task lease. The Lead turn that called it may
/// have ended since; a queued call starts when the writer before it finishes.
pub(crate) fn delegated_admission(db: &Connection, task_id: i64, parent: i64) -> Result<()> {
    let owner = attempt(db, parent)?;
    ensure!(
        owner.task_id == task_id && owner.parent_attempt.is_none(),
        "Lead is not available for a role call"
    );
    let crew = crate::limits::effective_execution(db, task_id)?;
    ensure!(
        crew.config.orchestrator.as_deref() == Some(owner.assignment.role.as_str()),
        "Only the lead can delegate roles"
    );
    Ok(())
}

/// One writer at a time: per-attempt checkpoints, diffs and restore points
/// assume the files change under a single execution.
#[derive(Debug)]
pub(crate) struct WriterBusy;
impl std::fmt::Display for WriterBusy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("another role is changing this task's files")
    }
}
impl std::error::Error for WriterBusy {}

/// The execution changing the task's files, if one is running.
pub(crate) fn writer(db: &Connection, task_id: i64) -> Result<Option<i64>> {
    Ok(db
        .query_row(
            "SELECT h.attempt_id FROM lease_holders h JOIN attempts a ON a.id=h.attempt_id WHERE h.task_id=?1 AND json_extract(a.data,'$.assignment.writes_workspace')",
            [task_id],
            |r| r.get(0),
        )
        .optional()?)
}

/// Whether an execution other than `own` is changing the task's files. That
/// writer owns every change until it ends, so a reader does not compare files.
fn other_writer(db: &Connection, task_id: i64, own: i64) -> Result<bool> {
    Ok(writer(db, task_id)?.is_some_and(|id| id != own))
}
pub(crate) fn ensure_releasable(db: &Connection, value: &Attempt) -> Result<()> {
    owns_lease(db, value)?;
    let process: Option<String> = db
        .query_row(
            "SELECT data FROM processes WHERE attempt_id=?1",
            [value.id],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(process) = process {
        let process: ProcessRecord = decode(process)?;
        ensure!(
            matches!(
                process.phase,
                ProcessPhase::NeverExecuted | ProcessPhase::GroupStopped
            ),
            "supervised process cleanup has not been recorded"
        );
    }
    Ok(())
}
fn release(db: &Connection, value: &Attempt, task: &Task, revision: Option<String>) -> Result<()> {
    ensure_releasable(db, value)?;
    db.execute("DELETE FROM lease_holders WHERE attempt_id=?1", [value.id])?;
    // Only a writer moves the checkpoint. Readers cannot change the files, so
    // a change under them alone came from outside the task and stays for the
    // next admission to show as a conflict.
    if value.assignment.writes_workspace {
        let revision = match revision {
            Some(revision) => revision,
            None => task_workspace_revision(db, &task.workspace)?,
        };
        let saved = latest_checkpoint(db, task.id)?.context("missing task checkpoint")?;
        save_checkpoint_record(db, task, Some(value), saved.progress, revision)?;
    }
    let role_only = db.execute(
        "DELETE FROM role_stop_requests WHERE attempt_id=?1",
        [value.id],
    )? != 0;
    let rest = holders(db, task.id)?;
    if !rest.is_empty() {
        return state(db, task.id, held_state(db, &rest)?);
    }
    db.execute("DELETE FROM leases WHERE task_id=?1", [task.id])?;
    state(
        db,
        task.id,
        if value.outcome == Some(Outcome::Cancelled) && !role_only {
            TaskState::Interrupted
        } else {
            TaskState::Waiting
        },
    )
}

#[cfg(target_os = "macos")]
fn put_provider_state<S: crate::providers::State>(
    db: &Connection,
    value: &Attempt,
    data: &S,
) -> Result<()> {
    let id = value.id;
    let previous: Option<String> = db
        .query_row(
            "SELECT data FROM provider_states WHERE attempt_id=?1",
            [id],
            |r| r.get(0),
        )
        .optional()?;
    let previous: Option<S> = previous.map(decode).transpose()?;
    let next = data.transition();
    if previous.as_ref().map(|s| s.transition()).as_ref() != Some(&next) {
        audit(db, value.task_id, Some(id), "provider_transition", &next)?;
    }
    db.execute(
        "INSERT INTO provider_states(attempt_id,data) VALUES(?1,?2)
        ON CONFLICT(attempt_id) DO UPDATE SET data=excluded.data",
        params![id, encode(data)?],
    )?;
    Ok(())
}

#[cfg(any(test, feature = "test-support"))]
pub(crate) fn insert_verification(
    db: &Connection,
    id: i64,
    verification: &Verification,
) -> Result<i64> {
    let task = task(db, id)?;
    ensure!(
        task.state == TaskState::Waiting,
        "task is not awaiting verification"
    );
    workspace_free(db, &task.workspace)?;
    let saved = latest_checkpoint(db, id)?.context("missing checkpoint")?;
    ensure!(
        saved.id == verification.checkpoint_id
            && saved.workspace_revision == verification.workspace_revision
            && task_workspace_revision(db, &task.workspace)? == saved.workspace_revision,
        "verification does not match the current artifacts"
    );
    ensure!(
        !verification.verifier.trim().is_empty()
            && (!verification.checks.is_empty() || verification.assessment.is_some())
            && verification
                .checks
                .iter()
                .all(|c| c.command.first().is_some_and(|s| !s.trim().is_empty())),
        "verification evidence is missing"
    );
    if let Some(evidence) = &verification.assessment {
        evidence.assessment.validate()?;
        let source = attempt(db, evidence.attempt_id)?;
        ensure!(
            source.task_id == id
                && saved.attempt_id == Some(source.id)
                && source.outcome == Some(Outcome::Succeeded)
                && source.stop_requested.is_none()
                && source.stop.as_ref().is_some_and(StopEvidence::confirmed),
            "assessment must come from the completed attempt for this checkpoint"
        );
    }
    db.execute(
        "INSERT INTO verifications(task_id,data) VALUES(?1,?2)",
        params![id, encode(verification)?],
    )?;
    let result = db.last_insert_rowid();
    audit(db, id, None, "verified", &result)?;
    Ok(result)
}

pub struct Store {
    pub(crate) connections: Arc<RwLock<ConnectionCache>>,
    pub(crate) metadata_policy: Option<crate::MetadataPolicy>,
    pub(crate) live_policy: Option<std::sync::Arc<std::sync::RwLock<Policy>>>,
    pub(crate) db: Connection,
    // Last successful live diff per task on this connection. Recaps must
    // never launch Git or scan workspaces just to display test results.
    pub(crate) observed_edits: std::collections::BTreeMap<i64, i64>,
    legacy_conversations: bool,
    pub(crate) path: PathBuf,
    #[cfg(target_os = "macos")]
    pub(crate) capture: crate::timeline::Capture,
    #[cfg(target_os = "macos")]
    pub(crate) notifications: Box<crate::changes::DatabaseNotifications>,
}
/// How long a write waits for another connection's write to finish.
pub(crate) const BUSY_WAIT: Duration = Duration::from_secs(3);

pub(crate) fn stop_attempt(db: &rusqlite::Connection, id: i64, outcome: Outcome) -> Result<()> {
    let mut value = attempt(db, id)?;
    // A stop the quit could not save first carries it.
    crate::quit_stop::save_held(db, value.task_id)?;
    ensure!(
        value.ended_ms.is_none() || outcome == Outcome::Cancelled,
        "attempt already ended"
    );
    owns_lease(db, &value)?;
    if value.stop_requested != Some(Outcome::Cancelled) {
        value.stop_requested = Some(outcome);
    }
    if value.ended_ms.is_some() && outcome == Outcome::Cancelled {
        value.outcome = Some(Outcome::Cancelled);
    }
    save_attempt(db, &value)?;
    state(
        db,
        value.task_id,
        held_state(db, &holders(db, value.task_id)?)?,
    )?;
    audit(
        db,
        value.task_id,
        Some(id),
        "stop_requested",
        &value.stop_requested,
    )?;
    Ok(())
}

/// A newer Bremen saved the task store with a schema this build can't read.
/// The store records no app version, so only the schemas are known.
#[derive(Debug)]
pub struct NewerStore {
    pub saved_schema: i64,
    pub supported_schema: i64,
}

impl std::fmt::Display for NewerStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("A newer version of Bremen saved this task store. Install that version or a later one to open it.")
    }
}

impl std::error::Error for NewerStore {}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent)?;
        }
        let mut db = Connection::open(path)?;
        db.busy_timeout(BUSY_WAIT)?;
        db.pragma_update(None, "foreign_keys", true)?;
        let version: i64 = db.pragma_query_value(None, "user_version", |r| r.get(0))?;
        let app_id: i64 = db.pragma_query_value(None, "application_id", |r| r.get(0))?;
        if version == 0 {
            let tables: i64 = db.query_row(
                "SELECT count(*) FROM sqlite_master WHERE type='table'",
                [],
                |r| r.get(0),
            )?;
            ensure!(
                tables == 0 && app_id == 0,
                "database is not an app task store"
            );
            // Pointer maps must be enabled before the first write transaction.
            db.pragma_update(None, "auto_vacuum", "INCREMENTAL")?;
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            tx.execute_batch(SCHEMA)?;
            crate::report::install(&tx)?;
            crate::roles::seed(&tx)?;
            tx.pragma_update(None, "application_id", APPLICATION_ID)?;
            tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
            tx.commit()?;
        } else {
            ensure!(
                app_id == APPLICATION_ID,
                "database is not an app task store"
            );
            if version > SCHEMA_VERSION {
                return Err(NewerStore {
                    saved_schema: version,
                    supported_schema: SCHEMA_VERSION,
                }
                .into());
            }
            ensure!(
                version == SCHEMA_VERSION,
                "The task store uses schema v{version}, which this build does not open. Delete the pre-release store and start again."
            );
        }
        crate::task_plan::install(&db)?;
        crate::task_settings::install(&db)?;
        crate::roles::install_recommendations(&db)?;
        crate::roles::name_built_in(&db)?;
        crate::roles::fill_descriptions(&db)?;
        install_holders(&db)?;
        install_terminal_index(&db)?;
        crate::running_command::install(&db)?;
        crate::role_stop::install(&db)?;
        crate::lead_stop_reason::install(&db)?;
        crate::quit_stop::install(&db)?;
        crate::messages::install(&db)?;
        crate::task_team::install(&db)?;
        crate::crews::install(&db)?;
        crate::accounts::install(&db)?;
        crate::publication::install(&db)?;
        crate::push_permission::install(&db)?;
        #[cfg(target_os = "macos")]
        crate::git_workspace::install_retries(&db)?;
        crate::git_workspace::install_restores(&db)?;
        #[cfg(target_os = "macos")]
        crate::attachment::install(&db)?;
        crate::thread::install(&db)?;
        crate::record_book::install(&db)?;
        crate::blocking_problem::install(&db)?;
        crate::orchestration::storage::install_facts(&db)?;
        drop_local_commands(&mut db)?;
        // Retain old records without installing the retired conversation/work schema.
        let legacy_conversations: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='conversations')",
            [], |row| row.get(0),
        )?;
        db.pragma_update(None, "journal_mode", "WAL")?;
        db.pragma_update(None, "synchronous", "FULL")?;
        db.pragma_update(None, "journal_size_limit", JOURNAL_SIZE_LIMIT)?;
        // Opening another connection is not proof that another runtime died.
        // Leases survive restart until explicit stop reconciliation.
        let path = path.canonicalize()?;
        #[cfg(target_os = "macos")]
        let notifications = crate::changes::install(&db, &path)?;
        Ok(Self {
            live_policy: None,
            connections: Default::default(),
            metadata_policy: None,
            observed_edits: Default::default(),
            legacy_conversations,
            db,
            path,
            #[cfg(target_os = "macos")]
            notifications,
            #[cfg(target_os = "macos")]
            capture: crate::timeline::Capture::default(),
        })
    }

    /// The SQLite error in `error` that reports a damaged database file.
    #[must_use]
    pub fn damage(error: &anyhow::Error) -> Option<&rusqlite::Error> {
        error
            .chain()
            .filter_map(|cause| cause.downcast_ref::<rusqlite::Error>())
            .find(|cause| {
                matches!(
                    cause.sqlite_error_code(),
                    Some(rusqlite::ErrorCode::DatabaseCorrupt | rusqlite::ErrorCode::NotADatabase)
                )
            })
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn create_task(&mut self, request: &str, workspace: &Path) -> Result<Task> {
        self.create_task_with_saved_crew(request, workspace, None)
    }

    /// Start a test task with a saved team; None uses the tests' default team.
    /// The task pins that revision even if the team is later edited.
    #[cfg(any(test, feature = "test-support"))]
    pub fn create_task_with_saved_crew(
        &mut self,
        request: &str,
        workspace: &Path,
        crew: Option<i64>,
    ) -> Result<Task> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let reference = match crew {
            Some(id) => crate::crews::choose(&tx, id)?,
            None => crate::crews::fixture(&tx)?,
        };
        let value = create_task_in(&tx, &self.path, request, workspace, reference)?;
        tx.commit()?;
        Ok(value)
    }
    pub fn task(&self, id: i64) -> Result<Task> {
        task(&self.db, id)
    }

    /// SQL for hidden execution containers retained from the retired conversation path.
    /// Avoid installing compatibility tables or temporary schemas on fresh stores.
    pub(crate) fn legacy_conversation_tasks(&self) -> &'static str {
        if self.legacy_conversations {
            "SELECT execution_task FROM conversations"
        } else {
            "SELECT NULL WHERE 0"
        }
    }

    #[cfg(test)]
    /// Recent tasks in one committed view. Page by the last returned ID, without
    /// loading execution history or starting a runtime.
    pub fn tasks(&self, before: Option<i64>, limit: usize) -> Result<Vec<Task>> {
        ensure!(
            (1..=100).contains(&limit),
            "task page must contain 1–100 entries"
        );
        let tx = self.db.unchecked_transaction()?;
        let sql = format!("SELECT id FROM tasks WHERE id < ?1 AND id NOT IN (SELECT task_id FROM task_trash) AND id NOT IN (SELECT task_id FROM task_details WHERE archived=1) AND id NOT IN ({}) ORDER BY id DESC LIMIT ?2", self.legacy_conversation_tasks());
        let mut query = tx.prepare(&sql)?;
        let ids = query.query_map(params![before.unwrap_or(i64::MAX), limit as i64], |r| {
            r.get(0)
        })?;
        ids.map(|id| task(&tx, id?)).collect()
    }
    pub fn attempt(&self, id: i64) -> Result<Attempt> {
        attempt(&self.db, id)
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn process_was_prepared(&self, id: i64) -> Result<bool> {
        Ok(self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM events WHERE attempt_id=?1 AND kind='process_prepared')",
            [id],
            |row| row.get(0),
        )?)
    }

    pub fn process(&self, id: i64) -> Result<Option<ProcessRecord>> {
        let raw: Option<String> = self
            .db
            .query_row(
                "SELECT data FROM processes WHERE attempt_id=?1",
                [id],
                |r| r.get(0),
            )
            .optional()?;
        raw.map(decode).transpose()
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn provider_state<T: DeserializeOwned>(&self, id: i64) -> Result<Option<T>> {
        let raw: Option<String> = self
            .db
            .query_row(
                "SELECT data FROM provider_states WHERE attempt_id=?1",
                [id],
                |r| r.get(0),
            )
            .optional()?;
        raw.map(decode).transpose()
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn save_provider_state(
        &mut self,
        id: i64,
        data: &impl crate::providers::State,
    ) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let value = attempt(&tx, id)?;
        owns_lease(&tx, &value)?;
        ensure!(value.ended_ms.is_none(), "provider attempt already ended");
        put_provider_state(&tx, &value, data)?;
        tx.commit()?;
        Ok(())
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn admission_policy(&self, id: i64) -> Result<Policy> {
        let raw: String = self.db.query_row(
            "SELECT data FROM events WHERE attempt_id=?1 AND kind IN ('admitted','policy_applied') ORDER BY id DESC LIMIT 1", [id], |r| r.get(0))?;
        let (mut policy, _): (Policy, Vec<QuotaObservation>) = decode(raw)?;
        crate::limits::apply_grants(&self.db, self.attempt(id)?.task_id, &mut policy)?;
        Ok(policy)
    }

    /// Refresh a cached policy at a turn or tool admission, never on a timer.
    pub(crate) fn refresh_policy(&self, task_id: i64, policy: &mut Policy) -> Result<()> {
        if let Some(source) = &self.live_policy {
            *policy = read_live_policy(source)?.clone();
        }
        crate::limits::apply_grants(&self.db, task_id, policy)
    }

    /// Preserve every quota authorization failure before interrupting the CLI.
    #[cfg(target_os = "macos")]
    pub(crate) fn record_quota_stop(&mut self, id: i64, error: &anyhow::Error) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let value = attempt(&tx, id)?;
        owns_lease(&tx, &value)?;
        stop_attempt(&tx, id, Outcome::Fallback)?;
        if let Some(limit) = error.downcast_ref::<crate::policy::QuotaLimitReached>() {
            audit(&tx, value.task_id, Some(id), "quota_stop", limit)?;
        } else {
            audit(
                &tx,
                value.task_id,
                Some(id),
                "quota_authorization_failed",
                &format!("{error:#}"),
            )?;
        }
        tx.commit()?;
        crate::diagnostic!(
            "quota",
            "attempt {id}: quota authorization failed: {error:#}"
        );
        Ok(())
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn quota_stop_error(&self, id: i64) -> Result<Option<anyhow::Error>> {
        if self.attempt(id)?.stop_requested != Some(Outcome::Fallback) {
            return Ok(None);
        }
        // Preserve the existing precedence of a confirmed usage limit over a
        // generic authorization failure, without reading the attempt twice.
        let saved: Option<(String, String)> = self.db.query_row(
            "SELECT kind,data FROM events WHERE attempt_id=?1 AND kind IN ('quota_stop','quota_authorization_failed') ORDER BY kind='quota_stop' DESC,id DESC LIMIT 1",
            [id], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
        saved
            .map(|(kind, raw)| {
                if kind == "quota_stop" {
                    let limit: crate::policy::QuotaLimitReached = decode(raw)?;
                    Ok(limit.into())
                } else {
                    let message: String = decode(raw)?;
                    Ok(anyhow::anyhow!("Quota authorization failed: {message}"))
                }
            })
            .transpose()
    }

    #[cfg(all(test, target_os = "macos"))]
    pub(crate) fn provider_snapshot<T: DeserializeOwned>(
        &self,
        provider: &str,
        account: &str,
    ) -> Result<Option<T>> {
        let raw: Option<String> = self
            .db
            .query_row(
                "SELECT data FROM provider_snapshots WHERE provider=?1 AND account=?2",
                params![provider, account],
                |row| row.get(0),
            )
            .optional()?;
        raw.map(decode).transpose()
    }

    /// Account observations survive attempts. Merge under the write transaction
    /// so concurrent connections cannot replace newer evidence with an older read.
    #[cfg(target_os = "macos")]
    pub(crate) fn merge_provider_snapshot<T: Serialize + DeserializeOwned>(
        &mut self,
        provider: &str,
        account: &str,
        merge: impl FnOnce(Option<T>) -> Result<T>,
    ) -> Result<T> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let raw: Option<String> = tx
            .query_row(
                "SELECT data FROM provider_snapshots WHERE provider=?1 AND account=?2",
                params![provider, account],
                |r| r.get(0),
            )
            .optional()?;
        let value = merge(raw.map(decode).transpose()?)?;
        tx.execute("INSERT INTO provider_snapshots(provider,account,data) VALUES(?1,?2,?3) ON CONFLICT(provider,account) DO UPDATE SET data=excluded.data", params![provider,account,encode(&value)?])?;
        tx.commit()?;
        Ok(value)
    }

    /// Serialize a model-turn submission with cancellation, as with process exec.
    /// The intent is saved before sending; a commit failure must never replay it.
    #[cfg(target_os = "macos")]
    pub(crate) fn activate_provider_turn<T>(
        &mut self,
        id: i64,
        data: &impl crate::providers::State,
        policy: &Policy,
        observations: &[QuotaObservation],
        submit: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        self.activate_provider_action(id, data, policy, observations, false, submit)
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn activate_provider_action<T>(
        &mut self,
        id: i64,
        data: &impl crate::providers::State,
        policy: &Policy,
        observations: &[QuotaObservation],
        check_artifacts: bool,
        submit: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        let observed = check_artifacts
            .then(|| {
                WorkspaceObservation::attempt(&self.db, id, |_, value| {
                    ensure!(
                        value.ended_ms.is_none() && value.stop_requested.is_none(),
                        "attempt cannot start another provider turn"
                    );
                    Ok(())
                })
            })
            .transpose()?;
        let live = self
            .live_policy
            .as_ref()
            .map(|source| read_live_policy(source))
            .transpose()?;
        let policy = live.as_deref().unwrap_or(policy);
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let value = attempt(&tx, id)?;
        owns_lease(&tx, &value)?;
        ensure!(
            value.ended_ms.is_none() && value.stop_requested.is_none(),
            "attempt cannot start another provider turn"
        );
        let task = task(&tx, value.task_id)?;
        crate::git_workspace::validate_managed(&tx, &task.workspace)?;
        // An attempt's first turn carries the input it was started with; a
        // message that arrived since waits for the next boundary instead of
        // stopping the attempt before it could say anything.
        let first_turn = check_artifacts && data.ledger().turns_started == 1;
        ensure!(
            first_turn || crate::messages::blocking(&tx, &value)? == 0,
            PendingUserMessages
        );
        if let Some(observed) = observed {
            observed.validate(&tx, &task)?;
            let saved =
                latest_checkpoint(&tx, task.id)?.context("missing provider input checkpoint")?;
            ensure!(
                other_writer(&tx, task.id, value.id)?
                    || observed.revision == saved.workspace_revision,
                "artifacts changed before native turn submission; reconcile before continuing"
            );
        }
        let mut policy = policy.clone();
        crate::limits::apply_grants(&tx, value.task_id, &mut policy)?;
        let policy = &policy;
        policy::authorize(policy, &value.assignment, observations, now()?)?;
        let previous: String = tx.query_row(
            "SELECT data FROM events WHERE attempt_id=?1 AND kind IN ('admitted','policy_applied') ORDER BY id DESC LIMIT 1",
            [id], |r| r.get(0))?;
        let (previous, _): (Policy, Vec<QuotaObservation>) = decode(previous)?;
        if encode(&previous)? != encode(policy)? {
            audit(
                &tx,
                value.task_id,
                Some(id),
                "policy_applied",
                &(policy, observations),
            )?;
        }
        put_provider_state(&tx, &value, data)?;
        let result = submit()?;
        tx.commit()?;
        Ok(result)
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn prepare_process(&mut self, id: i64) -> Result<ProcessRecord> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let value = attempt(&tx, id)?;
        owns_lease(&tx, &value)?;
        ensure!(
            value.ended_ms.is_none() && value.stop_requested.is_none(),
            "attempt cannot launch"
        );
        let record = ProcessRecord {
            owner: ProcessOwner { attempt_id: id },
            phase: ProcessPhase::Preparing,
            leader: None,
            members: Vec::new(),
            exit_code: None,
            exit_signal: None,
            exited_alone: false,
        };
        tx.execute(
            "INSERT INTO processes(attempt_id,data) VALUES(?1,?2)",
            params![id, encode(&record)?],
        )?;
        audit(&tx, value.task_id, Some(id), "process_prepared", &record)?;
        tx.commit()?;
        Ok(record)
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn save_process(&mut self, record: &ProcessRecord) -> Result<()> {
        let ProcessOwner { attempt_id } = record.owner;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let value = attempt(&tx, attempt_id)?;
        owns_lease(&tx, &value)?;
        let old: ProcessRecord = decode(tx.query_row(
            "SELECT data FROM processes WHERE attempt_id=?1",
            [value.id],
            |r| r.get(0),
        )?)?;
        ensure!(
            old.leader.is_none() || old.leader == record.leader,
            "process identity cannot change"
        );
        tx.execute(
            "UPDATE processes SET data=?2 WHERE attempt_id=?1",
            params![value.id, encode(record)?],
        )?;
        if old.phase != record.phase {
            audit(
                &tx,
                value.task_id,
                Some(value.id),
                "process_transition",
                record,
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Serialize cancellation with gate release. Identity has already committed.
    /// If the process dies after the gate write but before commit, recovery treats
    /// Registered as possibly executed; it must never replay that launch.
    #[cfg(target_os = "macos")]
    pub(crate) fn activate_process(
        &mut self,
        id: i64,
        activate: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        let observed = WorkspaceObservation::attempt(&self.db, id, |db, value| {
            ensure!(
                value.ended_ms.is_none() && value.stop_requested.is_none(),
                "attempt cannot launch"
            );
            let record: ProcessRecord = decode(db.query_row(
                "SELECT data FROM processes WHERE attempt_id=?1",
                [id],
                |r| r.get(0),
            )?)?;
            ensure!(
                record.phase == ProcessPhase::Registered && record.leader.is_some(),
                "process is not registered"
            );
            Ok(())
        })?;
        let live = self
            .live_policy
            .as_ref()
            .map(|source| read_live_policy(source))
            .transpose()?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let value = attempt(&tx, id)?;
        owns_lease(&tx, &value)?;
        ensure!(
            value.ended_ms.is_none() && value.stop_requested.is_none(),
            "attempt cannot launch"
        );
        let mut record: ProcessRecord = decode(tx.query_row(
            "SELECT data FROM processes WHERE attempt_id=?1",
            [id],
            |r| r.get(0),
        )?)?;
        ensure!(
            record.phase == ProcessPhase::Registered && record.leader.is_some(),
            "process is not registered"
        );
        let admission: String = tx.query_row(
            "SELECT data FROM events WHERE attempt_id=?1 AND kind IN ('admitted','policy_applied') ORDER BY id DESC LIMIT 1",
            [id], |r| r.get(0),
        )?;
        let (policy, observations): (Policy, Vec<QuotaObservation>) = decode(admission)?;
        let policy = live.as_deref().unwrap_or(&policy);
        let task = task(&tx, value.task_id)?;
        observed.validate(&tx, &task)?;
        let input: Checkpoint = decode(tx.query_row(
            "SELECT data FROM checkpoints WHERE id=?1",
            [value.input_checkpoint.context("missing input checkpoint")?],
            |r| r.get(0),
        )?)?;
        ensure!(
            other_writer(&tx, value.task_id, value.id)?
                || observed.revision == input.workspace_revision,
            "workspace changed before process activation"
        );
        let mut policy = policy.clone();
        crate::limits::apply_grants(&tx, value.task_id, &mut policy)?;
        policy::authorize(&policy, &value.assignment, &observations, now()?)?;
        activate()?;
        record.phase = ProcessPhase::Running;
        tx.execute(
            "UPDATE processes SET data=?2 WHERE attempt_id=?1",
            params![id, encode(&record)?],
        )?;
        audit(&tx, value.task_id, Some(id), "process_transition", &record)?;
        tx.commit()?;
        Ok(())
    }
    #[cfg(any(test, feature = "test-support"))]
    pub fn handoff(&self, id: i64) -> Result<Handoff> {
        let tx = self.db.unchecked_transaction()?;
        let task = task(&tx, id)?;
        let crew = task
            .crew
            .map(|reference| crate::crews::revision(&tx, reference))
            .transpose()?;
        Ok(Handoff {
            task,
            checkpoint: latest_checkpoint(&tx, id)?,
            previous_attempt: last_attempt(&tx, id)?,
            crew,
        })
    }
    pub fn checkpoint(&self, id: i64) -> Result<Checkpoint> {
        decode(
            self.db
                .query_row("SELECT data FROM checkpoints WHERE id=?1", [id], |r| {
                    r.get(0)
                })?,
        )
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn start_attempt(
        &mut self,
        task_id: i64,
        assignment: Assignment,
        policy: &Policy,
        observations: &[QuotaObservation],
        reason: &str,
    ) -> Result<Attempt> {
        self.start_attempt_in_workflow(task_id, assignment, policy, observations, reason, None)
    }

    pub(crate) fn start_attempt_in_workflow(
        &mut self,
        task_id: i64,
        assignment: Assignment,
        policy: &Policy,
        observations: &[QuotaObservation],
        reason: &str,
        boundary: Option<WorkflowBoundary>,
    ) -> Result<Attempt> {
        self.start_attempt_with_parent(
            task_id,
            assignment,
            policy,
            observations,
            reason,
            boundary,
            None,
        )
    }

    pub(crate) fn start_role_attempt(
        &mut self,
        parent: i64,
        assignment: Assignment,
        policy: &Policy,
        observations: &[QuotaObservation],
        reason: &str,
    ) -> Result<Attempt> {
        let owner = self.attempt(parent)?;
        self.start_attempt_with_parent(
            owner.task_id,
            assignment,
            policy,
            observations,
            reason,
            None,
            Some(parent),
        )
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "Admission keeps task, policy, evidence, and parent identity explicit."
    )]
    fn start_attempt_with_parent(
        &mut self,
        task_id: i64,
        mut assignment: Assignment,
        policy: &Policy,
        observations: &[QuotaObservation],
        reason: &str,
        boundary: Option<WorkflowBoundary>,
        parent: Option<i64>,
    ) -> Result<Attempt> {
        ensure!(!reason.trim().is_empty(), "assignment reason is required");
        // A model that follows its subscription's default has no account
        // until the subscription has a default.
        ensure!(
            !assignment.model.account.is_empty(),
            "Connect an account for {} in Settings, then try again.",
            assignment.model.provider
        );
        #[cfg(target_os = "macos")]
        {
            // Reject invalid selections and permissions before inspecting files.
            // Drop this policy guard before scanning so live edits can proceed.
            let live = self
                .live_policy
                .as_ref()
                .map(|source| read_live_policy(source))
                .transpose()?;
            let mut policy = live.as_deref().unwrap_or(policy).clone();
            let tx = self.db.unchecked_transaction()?;
            crate::limits::apply_grants(&tx, task_id, &mut policy)?;
            policy::authorize(&policy, &assignment, observations, now()?)?;
        }
        #[cfg(target_os = "macos")]
        let observed =
            crate::workspace_observation::AdmissionObservation::read(&self.db, task_id, parent)?;
        let live = self
            .live_policy
            .as_ref()
            .map(|source| read_live_policy(source))
            .transpose()?;
        let policy = live.as_deref().unwrap_or(policy);
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut policy = policy.clone();
        crate::limits::apply_grants(&tx, task_id, &mut policy)?;
        let policy = &policy;
        #[cfg(not(target_os = "macos"))]
        policy::authorize(policy, &assignment, observations, now()?)?;
        let task = task(&tx, task_id)?;
        crate::crews::bind_assignment(&tx, &task, &mut assignment)?;
        let held = holders(&tx, task_id)?;
        if let Some(parent) = parent {
            delegated_admission(&tx, task_id, parent)?;
        } else {
            ensure!(
                held.iter().all(|a| a.parent_attempt.is_some()),
                "Another turn is running in this task"
            );
        }
        ensure!(
            if held.is_empty() {
                matches!(task.state, TaskState::Ready | TaskState::Waiting)
            } else {
                held_state(&tx, &held)? == TaskState::Running
            },
            "task cannot be assigned in this state"
        );
        // A running writer owns every change until it ends, so the files are
        // compared with the last checkpoint only when none is running.
        let writing = held.iter().any(|a| a.assignment.writes_workspace);
        ensure!(!assignment.writes_workspace || !writing, WriterBusy);
        #[cfg(target_os = "macos")]
        observed.validate(&tx)?;
        #[cfg(not(target_os = "macos"))]
        if held.is_empty() {
            workspace_free(&tx, &task.workspace)?;
        }
        let previous = last_attempt(&tx, task_id)?;
        if let Some(ref prior) = previous {
            ensure!(
                held.iter().any(|a| a.id == prior.id)
                    || (prior.ended_ms.is_some()
                        && prior.stop.as_ref().is_some_and(StopEvidence::confirmed)),
                "previous execution has no confirmed stop evidence"
            );
        }
        let input = match latest_checkpoint(&tx, task_id)? {
            Some(value) => value,
            None => {
                #[cfg(target_os = "macos")]
                {
                    save_checkpoint_record(
                        &tx,
                        &task,
                        None,
                        Progress::default(),
                        observed
                            .initial_revision()
                            .context("missing initial workspace observation")?,
                    )?
                }
                #[cfg(not(target_os = "macos"))]
                {
                    checkpoint(&tx, &task, None, Progress::default())?
                }
            }
        };
        let question = check_workflow_boundary(&tx, task_id, boundary)?;
        if !writing {
            #[cfg(target_os = "macos")]
            let revision = observed.revision().to_owned();
            #[cfg(not(target_os = "macos"))]
            let revision = task_workspace_revision(&tx, &task.workspace)?;
            if revision != input.workspace_revision {
                return Err(WorkspaceChanged {
                    checkpoint: input.id,
                }
                .into());
            }
        }
        // A large workspace scan may outlive a previously fresh quota observation.
        policy::authorize(policy, &assignment, observations, now()?)?;
        tx.execute(crate::record_book::INSERT_ATTEMPT, [task_id])?;
        let value = Attempt {
            question_for: question.as_ref().map(|q| q.call),
            question_id: question.map(|q| q.id),
            id: tx.last_insert_rowid(),
            task_id,
            account_label: crate::accounts::account_label(&tx, &assignment.model)?,
            assignment,
            started_ms: now()?,
            ended_ms: None,
            last_seq: 0,
            outcome: None,
            stop_requested: None,
            stop: None,
            reason: reason.into(),
            previous_attempt: previous.as_ref().map(|a| a.id),
            parent_attempt: parent,
            previous_seq: previous.as_ref().map(|a| a.last_seq),
            input_checkpoint: Some(input.id),
        };
        save_attempt(&tx, &value)?;
        if held.is_empty() {
            tx.execute(
                "INSERT INTO leases(workspace,task_id,attempt_id) VALUES(?1,?2,?3)",
                params![task.workspace.to_str(), task_id, value.id],
            )?;
        }
        tx.execute(
            "INSERT INTO lease_holders(attempt_id,task_id) VALUES(?1,?2)",
            params![value.id, task_id],
        )?;
        state(&tx, task_id, TaskState::Running)?;
        audit(
            &tx,
            task_id,
            Some(value.id),
            "admitted",
            &(policy, observations),
        )?;
        tx.commit()?;
        drop(live);
        #[cfg(target_os = "macos")]
        if let Some(snapshot) = crate::git_workspace::capture_attempt_snapshot(
            &self.db,
            &self.path,
            &value,
            crate::SnapshotPhase::Start,
        )? {
            let tx = self
                .db
                .transaction_with_behavior(TransactionBehavior::Immediate)?;
            let current = attempt(&tx, value.id)?;
            ensure!(current.ended_ms.is_none(), "attempt already ended");
            crate::git_workspace::save_attempt_snapshot(
                &tx,
                &current,
                snapshot,
                input.workspace_revision,
            )?;
            tx.commit()?;
        }
        Ok(value)
    }

    #[cfg(any(test, feature = "test-support"))]
    /// A duplicate/late event is ignored, including after an attempt has ended.
    pub fn save_checkpoint(
        &mut self,
        id: i64,
        seq: i64,
        progress: Progress,
    ) -> Result<Option<Checkpoint>> {
        #[cfg(target_os = "macos")]
        let Some(observed) = WorkspaceObservation::attempt_if(&self.db, id, |_, value| {
            Ok(value.ended_ms.is_none() && seq > value.last_seq)
        })?
        else {
            return Ok(None);
        };
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut value = attempt(&tx, id)?;
        if value.ended_ms.is_some() || seq <= value.last_seq {
            return Ok(None);
        }
        owns_lease(&tx, &value)?;
        let task = task(&tx, value.task_id)?;
        value.last_seq = seq;
        #[cfg(target_os = "macos")]
        let saved = {
            observed.validate(&tx, &task)?;
            save_checkpoint_record(&tx, &task, Some(&value), progress, observed.revision)?
        };
        #[cfg(not(target_os = "macos"))]
        let saved = checkpoint(&tx, &task, Some(&value), progress)?;
        save_attempt(&tx, &value)?;
        tx.commit()?;
        Ok(Some(saved))
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn record_speed_observation(
        &mut self,
        id: i64,
        observation: crate::SpeedObservation,
    ) -> Result<()> {
        ensure!(
            !observation.source_id.is_empty() && observation.source_id.len() <= 1024,
            "invalid speed observation identity"
        );
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let attempt = attempt(&tx, id)?;
        let prior: Option<String> = tx
            .query_row(
                "SELECT data FROM speed_observations WHERE attempt_id=?1 AND source_id=?2",
                params![id, observation.source_id],
                |r| r.get(0),
            )
            .optional()?;
        let data = encode(&observation)?;
        if let Some(prior) = &prior {
            let saved: crate::SpeedObservation = decode(prior.clone())?;
            ensure!(
                saved.applied == observation.applied,
                "provider changed a request's reported speed"
            );
        }
        if prior.as_ref() != Some(&data) {
            tx.execute("INSERT INTO speed_observations VALUES(?1,?2,?3) ON CONFLICT(attempt_id,source_id) DO UPDATE SET data=excluded.data", params![id, observation.source_id, data])?;
            audit(
                &tx,
                attempt.task_id,
                Some(id),
                "speed_observed",
                &observation,
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn record_usage(&mut self, id: i64, seq: i64, usage: Usage) -> Result<bool> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut value = attempt(&tx, id)?;
        if value.ended_ms.is_some() || seq <= value.last_seq {
            return Ok(false);
        }
        owns_lease(&tx, &value)?;
        ensure!(
            !usage.meter.trim().is_empty() && !usage.model.trim().is_empty(),
            "usage identity is missing"
        );
        ensure!(
            [
                usage.input_tokens,
                usage.output_tokens,
                usage.cached_input_tokens,
                usage.cache_creation_input_tokens,
                usage.reasoning_output_tokens
            ]
            .into_iter()
            .flatten()
            .all(|n| n >= 0),
            "negative token count"
        );
        if let Some(cost) = &usage.cost {
            ensure!(
                cost.micros >= 0 && !cost.currency.trim().is_empty(),
                "invalid cost observation"
            );
        }
        let old: Option<String> = tx
            .query_row(
                "SELECT data FROM usage WHERE attempt_id=?1 AND meter=?2",
                params![id, usage.meter],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(old) = old {
            let old: Usage = decode(old)?;
            ensure!(
                old.model == usage.model,
                "meter model changed; a new meter is required"
            );
            ensure!(
                !old.is_final || old == usage,
                "final usage cannot be changed"
            );
            // Incomplete observations cannot erase already known cumulative totals.
            for (before, after) in [
                (old.input_tokens, usage.input_tokens),
                (old.output_tokens, usage.output_tokens),
                (old.cached_input_tokens, usage.cached_input_tokens),
                (
                    old.cache_creation_input_tokens,
                    usage.cache_creation_input_tokens,
                ),
                (old.reasoning_output_tokens, usage.reasoning_output_tokens),
            ] {
                ensure!(
                    before.is_none_or(|before| after.is_some_and(|after| after >= before)),
                    "cumulative usage regressed"
                );
            }
            if let Some(before) = old.cost {
                ensure!(
                    usage
                        .cost
                        .as_ref()
                        .is_some_and(|after| after.currency == before.currency
                            && after.basis == before.basis
                            && after.micros >= before.micros),
                    "cumulative cost regressed or changed basis"
                );
            }
        }
        tx.execute(
            "INSERT INTO usage(attempt_id,meter,data) VALUES(?1,?2,?3)
            ON CONFLICT(attempt_id,meter) DO UPDATE SET data=excluded.data",
            params![id, usage.meter, encode(&usage)?],
        )?;
        value.last_seq = seq;
        save_attempt(&tx, &value)?;
        tx.commit()?;
        Ok(true)
    }

    /// Drop an estimate that a provider's reported total replaces. Final
    /// usage is never removed.
    pub(crate) fn discard_usage(&mut self, id: i64, meter: &str) -> Result<()> {
        self.db.execute(
            "DELETE FROM usage WHERE attempt_id=?1 AND meter=?2 AND json_extract(data,'$.is_final')=0",
            params![id, meter],
        )?;
        Ok(())
    }

    /// Save what one outer turn sent, after the provider accepted it. Only the
    /// live attempt that owns the workspace can add a turn; bytes are facts
    /// about the app's input, never usage or evidence.
    pub(crate) fn record_prompt_input(&mut self, id: i64, input: &PromptInput) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let value = attempt(&tx, id)?;
        ensure!(value.ended_ms.is_none(), "attempt already ended");
        owns_lease(&tx, &value)?;
        ensure!(input.turn >= 1, "turn numbers start at 1");
        tx.execute(
            "INSERT INTO prompt_inputs(attempt_id,turn,data) VALUES(?1,?2,?3)",
            params![id, input.turn as i64, encode(input)?],
        )?;
        audit(&tx, value.task_id, Some(id), "prompt_input", input)?;
        tx.commit()?;
        Ok(())
    }

    /// Persist the reason before requesting external process cancellation.
    /// A user cancellation cannot later be downgraded to automatic fallback.
    pub fn request_stop(&mut self, id: i64, outcome: Outcome) -> Result<()> {
        ensure!(
            outcome != Outcome::Succeeded,
            "success is not a stop request"
        );
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        stop_attempt(&tx, id, outcome)?;
        tx.commit()?;
        Ok(())
    }

    pub fn finish_attempt(
        &mut self,
        id: i64,
        outcome: Outcome,
        evidence: StopEvidence,
    ) -> Result<()> {
        // Only a writer's end saves the files, so only a writer scans them.
        #[cfg(target_os = "macos")]
        let observed = if evidence.confirmed() {
            WorkspaceObservation::attempt_if(&self.db, id, |db, value| {
                ensure!(value.ended_ms.is_none(), "attempt already ended");
                ensure_releasable(db, value)?;
                Ok(value.assignment.writes_workspace)
            })?
        } else {
            None
        };
        #[cfg(target_os = "macos")]
        let snapshot = if observed.is_some() {
            crate::git_workspace::capture_attempt_snapshot(
                &self.db,
                &self.path,
                &attempt(&self.db, id)?,
                crate::SnapshotPhase::End,
            )?
        } else {
            None
        };
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut value = attempt(&tx, id)?;
        ensure!(value.ended_ms.is_none(), "attempt already ended");
        owns_lease(&tx, &value)?;
        let task = task(&tx, value.task_id)?;
        #[cfg(target_os = "macos")]
        if let Some(observed) = &observed {
            observed.validate(&tx, &task)?;
        }
        value.ended_ms = Some(now()?);
        let outcome = value.stop_requested.unwrap_or(outcome);
        value.outcome = Some(outcome);
        value.stop = Some(evidence.clone());
        save_attempt(&tx, &value)?;
        crate::agent_tools::interrupt_commands(&tx, id)?;
        audit(&tx, task.id, Some(id), "ended", &(outcome, &evidence))?;
        if evidence.confirmed() {
            #[cfg(target_os = "macos")]
            let revision = {
                let revision = observed.map(|o| o.revision);
                if let (Some(revision), Some(snapshot)) = (&revision, snapshot) {
                    crate::git_workspace::save_attempt_snapshot(
                        &tx,
                        &value,
                        snapshot,
                        revision.clone(),
                    )?;
                }
                revision
            };
            #[cfg(not(target_os = "macos"))]
            let revision = None;
            release(&tx, &value, &task, revision)?;
        } else {
            state(&tx, task.id, TaskState::Blocked)?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Reconcile a lost/ended execution only after the supervisor obtained NEW evidence.
    /// Also handles restart while an attempt was still active; opening the DB never does.
    pub fn reconcile_stop(&mut self, id: i64, evidence: StopEvidence) -> Result<()> {
        ensure!(
            evidence.confirmed(),
            "writer termination remains unconfirmed"
        );
        #[cfg(target_os = "macos")]
        let observed = WorkspaceObservation::attempt_if(&self.db, id, |db, value| {
            ensure_releasable(db, value)?;
            Ok(value.assignment.writes_workspace)
        })?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut value = attempt(&tx, id)?;
        owns_lease(&tx, &value)?;
        let task = task(&tx, value.task_id)?;
        #[cfg(target_os = "macos")]
        if let Some(observed) = &observed {
            observed.validate(&tx, &task)?;
        }
        value.ended_ms.get_or_insert(now()?);
        value
            .outcome
            .get_or_insert(value.stop_requested.unwrap_or(Outcome::Failed));
        value.stop = Some(evidence.clone());
        save_attempt(&tx, &value)?;
        crate::agent_tools::interrupt_commands(&tx, id)?;
        audit(&tx, task.id, Some(id), "stop_reconciled", &evidence)?;
        #[cfg(target_os = "macos")]
        let revision = observed.map(|o| o.revision);
        #[cfg(not(target_os = "macos"))]
        let revision = None;
        release(&tx, &value, &task, revision)?;
        tx.commit()?;
        Ok(())
    }

    #[cfg(any(test, feature = "test-support"))]
    /// Explicitly accept external file changes. Never called as an automatic retry.
    pub fn reconcile_workspace(&mut self, id: i64, progress: Progress) -> Result<Checkpoint> {
        self.reconcile_workspace_inner(id, Some(progress), None)
    }

    pub(crate) fn reconcile_workflow_workspace(
        &mut self,
        id: i64,
        revision: i64,
        checkpoint: i64,
    ) -> Result<Checkpoint> {
        self.reconcile_workspace_inner(id, None, Some((revision, checkpoint)))
    }

    fn reconcile_workspace_inner(
        &mut self,
        id: i64,
        progress: Option<Progress>,
        expected: Option<(i64, i64)>,
    ) -> Result<Checkpoint> {
        let valid = |task: &Task| {
            ensure!(
                matches!(
                    task.state,
                    TaskState::Ready
                        | TaskState::Waiting
                        | TaskState::Interrupted
                        | TaskState::Completed
                ),
                "task cannot reconcile workspace in this state"
            );
            Ok(())
        };
        #[cfg(target_os = "macos")]
        let observed = FreeWorkspaceObservation::read(&self.db, id, false, valid)?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let task = task(&tx, id)?;
        #[cfg(not(target_os = "macos"))]
        workspace_free(&tx, &task.workspace)?;
        valid(&task)?;
        let mut workflow = None;
        let progress = if let Some((revision, checkpoint)) = expected {
            let mut flow =
                crate::orchestration::storage::read_state(&tx, id)?.context("missing workflow")?;
            let previous = latest_checkpoint(&tx, id)?.context("missing task checkpoint")?;
            ensure!(
                flow.revision == revision
                    && flow.workspace_conflict == Some(checkpoint)
                    && previous.id == checkpoint,
                "The saved workspace changed. Reload the task."
            );
            ensure!(
                crate::limits::read(&tx, id)?.is_none(),
                "Resolve the usage limit first"
            );
            flow.workspace_conflict = None;
            workflow = Some(flow);
            previous.progress
        } else {
            progress.context("missing reconciliation progress")?
        };
        #[cfg(target_os = "macos")]
        let saved = {
            observed.validate(&tx)?;
            save_checkpoint_record(&tx, &task, None, progress, observed.revision)?
        };
        #[cfg(not(target_os = "macos"))]
        let saved = checkpoint(&tx, &task, None, progress)?;
        if let Some(mut flow) = workflow {
            crate::orchestration::storage::update(&tx, &mut flow)?;
        }
        audit(&tx, id, None, "workspace_reconciled", &saved.id)?;
        tx.commit()?;
        Ok(saved)
    }

    #[cfg(any(test, feature = "test-support"))]
    /// User cancellation is sticky; only a new explicit resume request clears it.
    pub fn resume_task(&mut self, id: i64) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let task = task(&tx, id)?;
        ensure!(
            task.state == TaskState::Interrupted,
            "task is not user-interrupted"
        );
        workspace_free(&tx, &task.workspace)?;
        state(&tx, id, TaskState::Waiting)?;
        audit(&tx, id, None, "user_resumed", &())?;
        tx.commit()?;
        Ok(())
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn record_verification(&mut self, id: i64, verification: Verification) -> Result<i64> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let result = insert_verification(&tx, id, &verification)?;
        tx.commit()?;
        Ok(result)
    }

    #[cfg(any(test, feature = "test-support"))]
    /// Read recorded evidence without converting model assessments into command
    /// results. Historical records can still be read after they are invalidated.
    pub fn verification(&self, task_id: i64, verification_id: i64) -> Result<Verification> {
        decode(self.db.query_row(
            "SELECT data FROM verifications WHERE id=?1 AND task_id=?2",
            params![verification_id, task_id],
            |r| r.get(0),
        )?)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn complete_task(&mut self, id: i64, verification_id: i64) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        complete_task(&tx, id, verification_id)?;
        tx.commit()?;
        Ok(())
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn events(&self, id: i64) -> Result<Vec<Event>> {
        let mut query = self.db.prepare(
            "SELECT id,attempt_id,at_ms,kind,data FROM events WHERE task_id=?1 ORDER BY id",
        )?;
        let rows = query
            .query_map([id], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get::<_, String>(4)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows.into_iter()
            .map(|(id, attempt_id, at_ms, kind, data)| {
                Ok(Event {
                    id,
                    attempt_id,
                    at_ms,
                    kind,
                    data: decode(data)?,
                })
            })
            .collect()
    }
}

#[cfg(any(test, feature = "test-support"))]
/// Read the retained-proof marker without depending on a platform adapter.
pub(crate) fn retains_verification(db: &Connection, task_id: i64, id: i64) -> Result<bool> {
    let raw: Option<String> = db
        .query_row(
            "SELECT data FROM orchestrations WHERE task_id=?1",
            [task_id],
            |r| r.get(0),
        )
        .optional()?;
    let flow: serde_json::Value = raw.map(decode).transpose()?.unwrap_or_default();
    Ok(flow["completed_followup"].as_i64() == Some(id))
}

#[cfg(any(test, feature = "test-support"))]
pub(crate) fn complete_task(db: &Connection, id: i64, verification_id: i64) -> Result<()> {
    ensure!(
        !retains_verification(db, id, verification_id)?,
        "follow-up intent must be accepted before retaining completion"
    );
    ensure!(
        crate::messages::pending(db, id)? == 0,
        "new user messages have not been applied"
    );
    let task = task(db, id)?;
    ensure!(
        task.state == TaskState::Waiting,
        "task cannot complete in this state"
    );
    workspace_free(db, &task.workspace)?;
    let verification: Verification = decode(db.query_row(
        "SELECT data FROM verifications WHERE id=?1 AND task_id=?2 AND valid=1",
        params![verification_id, id],
        |r| r.get(0),
    )?)?;
    let latest: i64 = db.query_row(
        "SELECT max(id) FROM verifications WHERE task_id=?1",
        [id],
        |r| r.get(0),
    )?;
    ensure!(
        latest == verification_id,
        "a newer verification supersedes this result"
    );
    let saved = latest_checkpoint(db, id)?.context("missing checkpoint")?;
    ensure!(
        saved.id == verification.checkpoint_id
            && saved.workspace_revision == verification.workspace_revision
            && task_workspace_revision(db, &task.workspace)? == saved.workspace_revision,
        "verified artifacts changed"
    );
    ensure!(
        (!verification.checks.is_empty() || verification.assessment.is_some())
            && verification.checks.iter().all(|c| c.exit_code == 0),
        "verification failed"
    );
    ensure!(
        crate::orchestration::storage::read_state(db, task.id)?.is_none(),
        "Team tasks finish through the lead tool"
    );
    state(db, id, TaskState::Completed)?;
    audit(db, id, None, "completed", &verification_id)?;
    Ok(())
}

pub(crate) fn create_task_in(
    db: &Connection,
    database: &Path,
    request: &str,
    workspace: &Path,
    reference: CrewRef,
) -> Result<Task> {
    ensure!(!request.trim().is_empty(), "request is required");
    let workspace = workspace.canonicalize()?;
    ensure!(workspace.is_dir(), "workspace is not a directory");
    ensure!(
        !database.starts_with(&workspace),
        "task database must be outside the workspace"
    );
    let path = workspace.to_str().context("workspace path is not UTF-8")?;
    crate::trash::ensure_workspace_available(db, &workspace)?;
    db.execute("INSERT INTO tasks(id,request,workspace,state,initial_delivery) VALUES((SELECT value+1 FROM task_sequence),?1,?2,?3,'{\"state\":\"pending\"}')", params![request,path,encode(&TaskState::Ready)?])?;
    let id = db.last_insert_rowid();
    crate::crews::attach(db, id, reference)?;
    crate::accounts::capture_labels(db, id, &crate::crews::revision(db, reference)?.config)?;
    #[cfg(target_os = "macos")]
    crate::current_folder::save(db, id, &workspace, database)?;
    let value = task(db, id)?;
    audit(db, id, None, "created", &value)?;
    Ok(value)
}

/// The exit a failed call's process ended with on its own, as
/// `ProcessRecord::call_exit` reads it; none without a process record.
pub(crate) fn call_exit(db: &Connection, attempt_id: i64) -> Result<Option<i32>> {
    let raw: Option<String> = db
        .query_row(
            "SELECT data FROM processes WHERE attempt_id=?1",
            [attempt_id],
            |r| r.get(0),
        )
        .optional()?;
    Ok(raw
        .map(decode::<ProcessRecord>)
        .transpose()?
        .and_then(|record| record.call_exit()))
}
