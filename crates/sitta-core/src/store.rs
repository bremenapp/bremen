use crate::*;
use anyhow::{ensure, Context, Result};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::{de::DeserializeOwned, Serialize};
use std::{
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

#[cfg(target_os = "macos")]
use crate::workspace_observation::{FreeWorkspaceObservation, WorkspaceObservation};

const APPLICATION_ID: i64 = 0x53495454;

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

#[derive(Clone, Copy)]
pub(crate) struct WorkflowBoundary {
    pub checkpoint: Option<i64>,
    pub revision: i64,
}
pub(crate) fn check_workflow_boundary(
    db: &Connection,
    task_id: i64,
    checkpoint: i64,
    boundary: Option<WorkflowBoundary>,
) -> Result<()> {
    if let Some(boundary) = boundary {
        ensure!(
            crate::messages::pending(db, task_id)? == 0,
            "new user messages require replanning before dispatch"
        );
        let revision: i64 = db.query_row(
            "SELECT revision FROM orchestrations WHERE task_id=?1",
            [task_id],
            |r| r.get(0),
        )?;
        ensure!(
            boundary.checkpoint == Some(checkpoint) && boundary.revision == revision,
            "orchestration or checkpoint changed; reload before continuing"
        );
    }
    Ok(())
}

pub(crate) fn encode(value: &impl Serialize) -> Result<String> {
    Ok(serde_json::to_string(value)?)
}
pub(crate) fn decode<T: DeserializeOwned>(value: String) -> Result<T> {
    Ok(serde_json::from_str(&value)?)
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
    let (request, workspace, state, team): (String, String, String, Option<ExecutionRef>) = db.query_row(
        "SELECT t.request,t.workspace,t.state,s.team_id,s.revision FROM tasks t LEFT JOIN task_teams s ON s.task_id=t.id WHERE t.id=?1",
        [id],
        |r| {
            let team = match r.get::<_, Option<i64>>(3)? {
                Some(id) => Some(ExecutionRef { id, revision: r.get(4)? }),
                None => None,
            };
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, team))
        },
    )?;
    Ok(Task {
        id,
        request,
        workspace: workspace.into(),
        state: decode(state)?,
        team,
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
    crate::timeline::audit(db, task, run, kind, data)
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
/// transaction, or retain the command lease and revalidate its workspace context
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
        progress,
        team: task.team,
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
    let mut query =
        db.prepare("SELECT workspace FROM leases UNION ALL SELECT workspace FROM command_leases")?;
    let paths = query.query_map([], |r| r.get::<_, String>(0))?;
    for path in paths {
        let path = PathBuf::from(path?);
        ensure!(
            !path.starts_with(workspace) && !workspace.starts_with(&path),
            "workspace overlaps an active or unconfirmed writer"
        );
    }
    Ok(())
}

/// Display scans use a read transaction, then recheck this context in a short
/// write transaction. An overlapping execution invalidates the read even if it
/// finishes before the final check and leaves identical file contents.
#[cfg(target_os = "macos")]
#[derive(PartialEq, Eq)]
pub(crate) struct WorkspaceRead {
    task_id: i64,
    workspace: PathBuf,
    state: TaskState,
    team: Option<ExecutionRef>,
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
            team: task.team,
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
        ensure!(
            *self == Self::observe(db, self.task_id)?,
            "workspace context changed while reading its changes; retry"
        );
        Ok(())
    }
}

pub(crate) fn owns_lease(db: &Connection, value: &Attempt) -> Result<()> {
    let owner: Option<i64> = db
        .query_row(
            "SELECT attempt_id FROM leases WHERE task_id=?1",
            [value.task_id],
            |r| r.get(0),
        )
        .optional()?;
    ensure!(
        owner == Some(value.id),
        "attempt does not own this workspace"
    );
    Ok(())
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
    let revision = match revision {
        Some(revision) => revision,
        None => task_workspace_revision(db, &task.workspace)?,
    };
    let saved = latest_checkpoint(db, task.id)?.context("missing task checkpoint")?;
    // Prose cannot replace the Lead's checkpoint or its completion evidence.
    if crate::orchestration::conversation::is_assignment(&value.assignment) {
        ensure!(
            revision == saved.workspace_revision,
            "conversation changed the workspace; cleanup and reconciliation are required"
        );
    } else {
        save_checkpoint_record(db, task, Some(value), saved.progress, revision)?;
    }
    db.execute("DELETE FROM leases WHERE attempt_id=?1", [value.id])?;
    state(
        db,
        task.id,
        if value.outcome == Some(Outcome::Cancelled) {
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
        let admitted: i64 = db.query_row(
            "SELECT id FROM events WHERE task_id=?1 AND attempt_id=?2 AND kind='admitted' ORDER BY id DESC LIMIT 1",
            params![id, source.id],
            |r| r.get(0),
        )?;
        let newer_command: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM events WHERE task_id=?1 AND kind='command_admitted' AND id>?2)",
            params![id, admitted],
            |r| r.get(0),
        )?;
        ensure!(
            !newer_command,
            "commands ran after this assessment's model input; reassess their results"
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
    pub(crate) live_policy: Option<std::sync::Arc<std::sync::RwLock<Policy>>>,
    pub(crate) db: Connection,
    pub(crate) path: PathBuf,
    #[cfg(target_os = "macos")]
    pub(crate) capture: crate::timeline::Capture,
    #[cfg(target_os = "macos")]
    pub(crate) notifications: Box<crate::changes::DatabaseNotifications>,
}
pub(crate) fn stop_attempt(db: &rusqlite::Connection, id: i64, outcome: Outcome) -> Result<()> {
    let mut value = attempt(db, id)?;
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
        if value.ended_ms.is_some() {
            TaskState::Blocked
        } else {
            TaskState::Stopping
        },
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

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent)?;
        }
        let mut db = Connection::open(path)?;
        db.busy_timeout(Duration::from_secs(3))?;
        db.pragma_update(None, "foreign_keys", true)?;
        let vacuum: i64 = db.pragma_query_value(None, "auto_vacuum", |r| r.get(0))?;
        if vacuum != 2 {
            // Pointer maps must be enabled before the first write transaction.
            // Verify ownership before changing an existing database's format.
            let version: i64 = db.pragma_query_value(None, "user_version", |r| r.get(0))?;
            let app_id: i64 = db.pragma_query_value(None, "application_id", |r| r.get(0))?;
            ensure!(version <= 36, "database requires a newer Sitta version");
            let tables: i64 = db.query_row(
                "SELECT count(*) FROM sqlite_master WHERE type='table'",
                [],
                |r| r.get(0),
            )?;
            ensure!(
                (version == 0 && tables == 0 && app_id == 0)
                    || (version > 0 && app_id == APPLICATION_ID),
                "database is not a Sitta task store"
            );
            db.pragma_update(None, "auto_vacuum", "INCREMENTAL")?;
            if vacuum == 0 && tables != 0 {
                // One format conversion on upgrade, before this store can run
                // work. Later opens and maintenance only reclaim small batches.
                db.execute_batch("VACUUM;")?;
            }
        }
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let version: i64 = tx.pragma_query_value(None, "user_version", |r| r.get(0))?;
        let app_id: i64 = tx.pragma_query_value(None, "application_id", |r| r.get(0))?;
        ensure!(version <= 36, "database requires a newer Sitta version");
        if version == 0 {
            let tables: i64 = tx.query_row(
                "SELECT count(*) FROM sqlite_master WHERE type='table'",
                [],
                |r| r.get(0),
            )?;
            ensure!(tables == 0 && app_id == 0, "not an empty Sitta database");
            tx.execute_batch("CREATE TABLE tasks(id INTEGER PRIMARY KEY,request TEXT NOT NULL,workspace TEXT NOT NULL,state TEXT NOT NULL);
                CREATE TABLE attempts(id INTEGER PRIMARY KEY,task_id INTEGER NOT NULL REFERENCES tasks(id),data TEXT NOT NULL);
                CREATE INDEX attempts_task ON attempts(task_id,id);
                CREATE TABLE leases(workspace TEXT PRIMARY KEY,task_id INTEGER NOT NULL UNIQUE REFERENCES tasks(id),attempt_id INTEGER NOT NULL UNIQUE REFERENCES attempts(id));
                CREATE TABLE checkpoints(id INTEGER PRIMARY KEY,task_id INTEGER NOT NULL REFERENCES tasks(id),data TEXT NOT NULL);
                CREATE INDEX checkpoints_task ON checkpoints(task_id,id);
                CREATE TABLE usage(attempt_id INTEGER NOT NULL REFERENCES attempts(id),meter TEXT NOT NULL,data TEXT NOT NULL,PRIMARY KEY(attempt_id,meter));
                CREATE TABLE verifications(id INTEGER PRIMARY KEY,task_id INTEGER NOT NULL REFERENCES tasks(id),data TEXT NOT NULL);
                CREATE TABLE events(id INTEGER PRIMARY KEY,task_id INTEGER NOT NULL REFERENCES tasks(id),attempt_id INTEGER REFERENCES attempts(id),at_ms INTEGER NOT NULL,kind TEXT NOT NULL,data TEXT NOT NULL);
                CREATE INDEX events_task ON events(task_id,id);
                PRAGMA user_version=1;")?;
            tx.pragma_update(None, "application_id", APPLICATION_ID)?;
        } else {
            ensure!(
                app_id == APPLICATION_ID,
                "database is not a Sitta task store"
            );
        }
        if version < 2 {
            tx.execute_batch("CREATE TABLE processes(attempt_id INTEGER PRIMARY KEY REFERENCES attempts(id),data TEXT NOT NULL);
                PRAGMA user_version=2;")?;
        }
        if version < 3 {
            tx.execute_batch("CREATE TABLE provider_states(attempt_id INTEGER PRIMARY KEY REFERENCES attempts(id),data TEXT NOT NULL);
                PRAGMA user_version=3;")?;
        }
        if version < 4 {
            tx.execute_batch("CREATE TABLE provider_snapshots(provider TEXT NOT NULL,account TEXT NOT NULL,data TEXT NOT NULL,PRIMARY KEY(provider,account)); PRAGMA user_version=4;")?;
        }
        if version < 5 {
            tx.execute_batch("CREATE TABLE commands(id INTEGER PRIMARY KEY,task_id INTEGER NOT NULL REFERENCES tasks(id),data TEXT NOT NULL);
                CREATE INDEX commands_task ON commands(task_id,id);
                CREATE TABLE command_leases(workspace TEXT PRIMARY KEY,task_id INTEGER NOT NULL UNIQUE REFERENCES tasks(id),command_id INTEGER NOT NULL UNIQUE REFERENCES commands(id));
                CREATE TABLE command_output(command_id INTEGER NOT NULL REFERENCES commands(id),stream TEXT NOT NULL,bytes BLOB NOT NULL,total_bytes INTEGER NOT NULL,closed INTEGER NOT NULL,PRIMARY KEY(command_id,stream));
                ALTER TABLE verifications ADD COLUMN valid INTEGER NOT NULL DEFAULT 1;
                PRAGMA user_version=5;")?;
        }
        if version < 6 {
            tx.execute_batch("CREATE TABLE git_workspaces(task_id INTEGER PRIMARY KEY REFERENCES tasks(id),data TEXT NOT NULL); PRAGMA user_version=6;")?;
        }
        if version < 8 {
            // Branch worktrees replace captured snapshots. Keep historical JSON
            // and files intact, but prevent older binaries from resuming new tasks.
            tx.pragma_update(None, "user_version", 8)?;
        }
        if version < 9 {
            crate::teams::migrate(&tx)?;
        }
        if version < 10 {
            tx.execute_batch("CREATE TABLE orchestrations(task_id INTEGER PRIMARY KEY REFERENCES tasks(id),revision INTEGER NOT NULL,data TEXT NOT NULL); PRAGMA user_version=10;")?;
        }
        if version < 11 {
            // Assessments can complete without commands. Older runtimes must not
            // reopen these workflows and apply their command-only contract.
            tx.pragma_update(None, "user_version", 11)?;
        }
        if version < 12 {
            tx.execute_batch("CREATE TABLE task_plans(task_id INTEGER PRIMARY KEY REFERENCES tasks(id),data TEXT NOT NULL); PRAGMA user_version=12;")?;
        }
        if version < 13 {
            tx.execute_batch("CREATE TABLE agent_tools(id INTEGER PRIMARY KEY,task_id INTEGER NOT NULL REFERENCES tasks(id),attempt_id INTEGER NOT NULL REFERENCES attempts(id),turn_id TEXT NOT NULL,item_id TEXT NOT NULL,data TEXT NOT NULL,UNIQUE(attempt_id,turn_id,item_id)); CREATE INDEX agent_tools_task ON agent_tools(task_id,id); PRAGMA user_version=13;")?;
        }
        if version < 14 {
            crate::timeline::migrate(&tx)?;
        }
        if version < 15 {
            crate::messages::migrate(&tx)?;
        }
        if version < 16 {
            tx.execute_batch("CREATE TABLE publications(id INTEGER PRIMARY KEY,task_id INTEGER NOT NULL REFERENCES tasks(id),verification_id INTEGER NOT NULL REFERENCES verifications(id),data TEXT NOT NULL,UNIQUE(task_id,verification_id)); PRAGMA user_version=16;")?;
        }
        if version < 17 {
            // Lookup cost must depend on the requested task/execution, not the
            // total retained history. Existing record JSON remains unchanged.
            tx.execute_batch("CREATE INDEX IF NOT EXISTS user_messages_task ON user_messages(task_id,id);
                CREATE INDEX IF NOT EXISTS events_attempt_kind ON events(attempt_id,kind,id) WHERE attempt_id IS NOT NULL;
                CREATE INDEX IF NOT EXISTS commands_publication ON commands(task_id,json_extract(data,'$.publication.publication_id'),json_extract(data,'$.publication.step')) WHERE json_extract(data,'$.publication.publication_id') IS NOT NULL;
                PRAGMA user_version=17;")?;
        }
        if version < 18 {
            crate::trash::migrate(&tx)?;
        }
        if version < 19 {
            // Pre-team stores receive their first default crew in this migration.
            crate::roles::migrate(&tx, version < 9)?;
            crate::limits::migrate(&tx)?;
        }
        if version < 20 {
            // v19 roles project their saved defaults as role models on read;
            // absent inheritance flags preserve every old team's explicit values.
            tx.pragma_update(None, "user_version", 20)?;
        }
        if version < 21 {
            tx.execute_batch("CREATE TABLE workspace_baselines(task_id INTEGER PRIMARY KEY REFERENCES tasks(id), data TEXT NOT NULL);
                CREATE TABLE workspace_texts(hash TEXT PRIMARY KEY, text TEXT NOT NULL);
                CREATE TABLE workspace_files(task_id INTEGER NOT NULL REFERENCES tasks(id), path BLOB NOT NULL, data TEXT NOT NULL, text_hash TEXT REFERENCES workspace_texts(hash), PRIMARY KEY(task_id,path));
                CREATE INDEX workspace_files_text ON workspace_files(text_hash);
                PRAGMA user_version=21;")?;
        }
        if version < 22 {
            // Explicit effort and independent inheritance are incompatible with old writers.
            tx.pragma_update(None, "user_version", 22)?;
        }
        if version < 23 {
            tx.execute_batch("CREATE TABLE IF NOT EXISTS task_quota_grants(task_id INTEGER NOT NULL REFERENCES tasks(id),model TEXT NOT NULL,window TEXT NOT NULL,resets_ms INTEGER NOT NULL,PRIMARY KEY(task_id,model,window)); PRAGMA user_version=23;")?;
            crate::teams::migrate_permissions(&tx)?;
        }
        if version < 24 {
            tx.execute_batch("ALTER TABLE user_messages ADD COLUMN delivery TEXT;
                ALTER TABLE user_messages ADD COLUMN delivered_ms INTEGER;
                ALTER TABLE user_messages ADD COLUMN delivered_attempt_id INTEGER;
                CREATE INDEX timeline_chapters ON timeline_entries(task_id,json_extract(data,'$.source.attempt_id'),json_extract(data,'$.payload.kind'),seq)
                WHERE json_extract(data,'$.payload.kind') IN ('assignment','transition');
                PRAGMA user_version=24;")?;
        }
        if version < 25 {
            tx.execute_batch(
                "ALTER TABLE tasks ADD COLUMN initial_delivery TEXT; PRAGMA user_version=25;",
            )?;
        }
        if version < 26 {
            // Fresh role schemas already include this flag because importing
            // their definitions uses the same active-role lookup as new writes.
            let has_deleted: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM pragma_table_info('roles') WHERE name='deleted')",
                [],
                |row| row.get(0),
            )?;
            if !has_deleted {
                tx.execute(
                    "ALTER TABLE roles ADD COLUMN deleted INTEGER NOT NULL DEFAULT 0",
                    [],
                )?;
            }
            tx.pragma_update(None, "user_version", 26)?;
        }
        if version < 27 {
            tx.pragma_update(None, "user_version", 27)?;
        }
        if version < 28 {
            tx.execute_batch("ALTER TABLE tasks ADD COLUMN observed_cleanup INTEGER NOT NULL DEFAULT 0; PRAGMA user_version=28;")?;
            crate::roles::migrate_lead(&tx)?;
        }
        if version < 29 {
            // Older writers would discard speed and the Claude credit permission.
            tx.execute_batch("CREATE TABLE IF NOT EXISTS speed_observations(attempt_id INTEGER NOT NULL REFERENCES attempts(id),source_id TEXT NOT NULL,data TEXT NOT NULL,PRIMARY KEY(attempt_id,source_id)); PRAGMA user_version=29;")?;
        }
        if version < 30 {
            tx.execute_batch("CREATE TABLE IF NOT EXISTS shared_notes(id INTEGER PRIMARY KEY,task_id INTEGER NOT NULL REFERENCES tasks(id),attempt_id INTEGER NOT NULL REFERENCES attempts(id),role TEXT NOT NULL,data TEXT NOT NULL);
                CREATE INDEX IF NOT EXISTS shared_notes_task ON shared_notes(task_id,id); PRAGMA user_version=30;")?;
        }
        if version < 31 {
            // Older writers would discard optional conversation settings and pending prose.
            tx.pragma_update(None, "user_version", 31)?;
        }
        if version < 32 {
            // Older writers would discard the Computer Use tool requirement.
            // Identify the old host-owned caption once, so readers need only the
            // stable payload and retain the model names in historical rows.
            tx.execute_batch("UPDATE timeline_entries SET data=json_set(data,'$.payload',json('{\"kind\":\"task_model_changed\"}'))
                WHERE json_extract(data,'$.kind')='handoff'
                AND json_extract(data,'$.text')='작업 모델 변경'
                AND json_extract(data,'$.source') IS NULL
                AND json_extract(data,'$.payload') IS NULL;
                PRAGMA user_version=32;")?;
        }
        if version < 33 {
            tx.execute_batch("CREATE TABLE IF NOT EXISTS chat_workspaces(task_id INTEGER PRIMARY KEY REFERENCES tasks(id),data TEXT NOT NULL);")?;
            let has_deleted: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM pragma_table_info('user_messages') WHERE name='deleted')",
                [], |r| r.get(0),
            )?;
            if !has_deleted {
                tx.execute_batch(
                    "ALTER TABLE user_messages ADD COLUMN deleted INTEGER NOT NULL DEFAULT 0;",
                )?;
            }
            // Remove obsolete recommendation provenance, retaining every pinned choice.
            tx.execute("UPDATE team_revisions SET data=json_remove(data,'$.origin') WHERE json_type(data,'$.origin') IS NOT NULL", [])?;
            // Enrich legacy host events without changing their displayed text.
            tx.execute_batch("UPDATE timeline_entries SET data=json_set(data,'$.payload',json('{\"kind\":\"task_requested\"}'))
                WHERE json_extract(data,'$.kind')='task'
                AND json_extract(data,'$.text') IN ('작업 요청','작업 요청 · 작업 공간 준비')
                AND json_extract(data,'$.source') IS NULL AND json_extract(data,'$.payload') IS NULL;
                UPDATE timeline_entries SET data=json_set(data,'$.payload',json('{\"kind\":\"task_resumed\"}'))
                WHERE json_extract(data,'$.kind')='task' AND json_extract(data,'$.text')='작업 재개'
                AND json_extract(data,'$.source') IS NULL AND json_extract(data,'$.payload') IS NULL;")?;
            tx.pragma_update(None, "user_version", 33)?;
        }
        if version < 34 {
            tx.execute_batch("CREATE TABLE IF NOT EXISTS account_labels(provider TEXT NOT NULL,account TEXT NOT NULL,product TEXT NOT NULL,label TEXT NOT NULL,PRIMARY KEY(provider,account,product));
                CREATE TABLE IF NOT EXISTS task_account_labels(task_id INTEGER NOT NULL REFERENCES tasks(id),provider TEXT NOT NULL,account TEXT NOT NULL,product TEXT NOT NULL,label TEXT NOT NULL,PRIMARY KEY(task_id,provider,account,product));
                PRAGMA user_version=34;")?;
        }
        if version < 35 {
            crate::report::migrate(&tx)?;
        }
        if version < 36 {
            tx.pragma_update(None, "user_version", 36)?;
            crate::roles::migrate_compositions(&tx)?;
        }
        tx.commit()?;
        db.pragma_update(None, "journal_mode", "WAL")?;
        db.pragma_update(None, "synchronous", "FULL")?;
        // Opening another connection is not proof that another runtime died.
        // Leases survive restart until explicit stop reconciliation.
        let path = path.canonicalize()?;
        #[cfg(target_os = "macos")]
        let notifications = crate::changes::install(&db, &path)?;
        Ok(Self {
            live_policy: None,
            db,
            path,
            #[cfg(target_os = "macos")]
            notifications,
            #[cfg(target_os = "macos")]
            capture: crate::timeline::Capture::default(),
        })
    }

    pub fn create_task(&mut self, request: &str, workspace: &Path) -> Result<Task> {
        self.create_task_with_team(request, workspace, None)
    }

    /// Select a team at creation; None uses the current default in the same
    /// transaction. The task pins that revision even if the team is later edited.
    pub fn create_task_with_team(
        &mut self,
        request: &str,
        workspace: &Path,
        team: Option<i64>,
    ) -> Result<Task> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let reference = crate::teams::choose(&tx, team)?;
        let value = create_task_in(&tx, &self.path, request, workspace, reference)?;
        tx.commit()?;
        Ok(value)
    }
    pub fn task(&self, id: i64) -> Result<Task> {
        task(&self.db, id)
    }

    /// Recent tasks in one committed view. Page by the last returned ID, without
    /// loading execution history or starting a runtime.
    pub fn tasks(&self, before: Option<i64>, limit: usize) -> Result<Vec<Task>> {
        ensure!(
            (1..=100).contains(&limit),
            "task page must contain 1–100 entries"
        );
        let tx = self.db.unchecked_transaction()?;
        let mut query =
            tx.prepare("SELECT id FROM tasks WHERE id < ?1 AND id NOT IN (SELECT task_id FROM task_trash) ORDER BY id DESC LIMIT ?2")?;
        let ids = query.query_map(params![before.unwrap_or(i64::MAX), limit as i64], |r| {
            r.get(0)
        })?;
        ids.map(|id| task(&tx, id?)).collect()
    }
    pub fn attempt(&self, id: i64) -> Result<Attempt> {
        attempt(&self.db, id)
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
            *policy = source.read().unwrap().clone();
        }
        crate::limits::apply_grants(&self.db, task_id, policy)
    }

    /// Preserve a quota-only stop separately from permission/protocol failure.
    #[cfg(target_os = "macos")]
    pub(crate) fn record_quota_stop(&mut self, id: i64, error: &anyhow::Error) -> Result<()> {
        let Some(limit) = error.downcast_ref::<crate::policy::QuotaLimitReached>() else {
            return Ok(());
        };
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let value = attempt(&tx, id)?;
        owns_lease(&tx, &value)?;
        stop_attempt(&tx, id, Outcome::Fallback)?;
        audit(&tx, value.task_id, Some(id), "quota_stop", limit)?;
        tx.commit()?;
        Ok(())
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn quota_stop(&self, id: i64) -> Result<Option<crate::policy::QuotaLimitReached>> {
        if self.attempt(id)?.stop_requested != Some(Outcome::Fallback) {
            return Ok(None);
        }
        let raw: Option<String> = self.db.query_row(
            "SELECT data FROM events WHERE attempt_id=?1 AND kind='quota_stop' ORDER BY id DESC LIMIT 1",
            [id], |r| r.get(0)).optional()?;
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

    /// Serialize a synchronous file tool with cancellation and persist its new
    /// checkpoint before acknowledging it. A failed commit never replays a write.
    #[cfg(target_os = "macos")]
    pub(crate) fn provider_file_tool<T>(
        &mut self,
        id: i64,
        changed_path: Option<&str>,
        execute: impl FnOnce(&Path) -> Result<T>,
    ) -> Result<T> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut value = attempt(&tx, id)?;
        owns_lease(&tx, &value)?;
        ensure!(
            value.ended_ms.is_none() && value.stop_requested.is_none(),
            "attempt cannot execute a file tool"
        );
        let task = task(&tx, value.task_id)?;
        let mut previous = latest_checkpoint(&tx, task.id)?.context("missing task checkpoint")?;
        crate::git_workspace::validate_managed(&tx, &task.workspace)?;
        if changed_path.is_some() {
            ensure!(
                value.assignment.writes_workspace,
                "workspace writing is not admitted"
            );
            ensure!(
                task_workspace_revision(&tx, &task.workspace)? == previous.workspace_revision,
                "workspace changed outside the saved checkpoint"
            );
        }
        let result = execute(&task.workspace)?;
        if let Some(path) = changed_path {
            value.last_seq = value
                .last_seq
                .checked_add(1)
                .context("event sequence overflow")?;
            let entry = format!("{} file change: {path}", value.assignment.model.provider);
            if !previous.progress.completed.contains(&entry) {
                previous.progress.completed.push(entry);
            }
            checkpoint(&tx, &task, Some(&value), previous.progress)?;
            save_attempt(&tx, &value)?;
        }
        tx.commit()?;
        Ok(result)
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
        let live = self.live_policy.as_ref().map(|p| p.read().unwrap());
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
        ensure!(
            crate::messages::pending(&tx, task.id)? == 0,
            PendingUserMessages
        );
        if let Some(observed) = observed {
            observed.validate(&tx, &task)?;
            let saved =
                latest_checkpoint(&tx, task.id)?.context("missing provider input checkpoint")?;
            ensure!(
                observed.revision == saved.workspace_revision,
                "artifacts changed before native turn submission; reconcile before continuing"
            );
        }
        let mut policy = policy.clone();
        crate::limits::apply_grants(&tx, value.task_id, &mut policy)?;
        let policy = &policy;
        authorize(policy, &value.assignment, observations, now()?)?;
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
            owner: ProcessOwner::Attempt { attempt_id: id },
            phase: ProcessPhase::Preparing,
            leader: None,
            members: Vec::new(),
            exit_code: None,
            exit_signal: None,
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
        let ProcessOwner::Attempt { attempt_id } = record.owner else {
            return self.save_command_process(record);
        };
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
        let live = self.live_policy.as_ref().map(|p| p.read().unwrap());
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
            observed.revision == input.workspace_revision,
            "workspace changed before process activation"
        );
        let mut policy = policy.clone();
        crate::limits::apply_grants(&tx, value.task_id, &mut policy)?;
        authorize(&policy, &value.assignment, &observations, now()?)?;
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
    pub fn handoff(&self, id: i64) -> Result<Handoff> {
        let tx = self.db.unchecked_transaction()?;
        let task = task(&tx, id)?;
        let team = task
            .team
            .map(|reference| crate::teams::revision(&tx, reference))
            .transpose()?;
        Ok(Handoff {
            task,
            checkpoint: latest_checkpoint(&tx, id)?,
            previous_attempt: last_attempt(&tx, id)?,
            team,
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
        mut assignment: Assignment,
        policy: &Policy,
        observations: &[QuotaObservation],
        reason: &str,
        boundary: Option<WorkflowBoundary>,
    ) -> Result<Attempt> {
        ensure!(!reason.trim().is_empty(), "assignment reason is required");
        #[cfg(target_os = "macos")]
        {
            // Reject invalid selections and permissions before inspecting files.
            // Drop this policy guard before scanning so live edits can proceed.
            let live = self.live_policy.as_ref().map(|p| p.read().unwrap());
            let mut policy = live.as_deref().unwrap_or(policy).clone();
            let tx = self.db.unchecked_transaction()?;
            crate::limits::apply_grants(&tx, task_id, &mut policy)?;
            authorize(&policy, &assignment, observations, now()?)?;
        }
        #[cfg(target_os = "macos")]
        let observed = FreeWorkspaceObservation::read(&self.db, task_id, true, |task| {
            ensure!(
                matches!(task.state, TaskState::Ready | TaskState::Waiting),
                "task cannot be assigned in this state"
            );
            Ok(())
        })?;
        let live = self.live_policy.as_ref().map(|p| p.read().unwrap());
        let policy = live.as_deref().unwrap_or(policy);
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut policy = policy.clone();
        crate::limits::apply_grants(&tx, task_id, &mut policy)?;
        let policy = &policy;
        #[cfg(not(target_os = "macos"))]
        authorize(policy, &assignment, observations, now()?)?;
        let task = task(&tx, task_id)?;
        crate::teams::bind_assignment(&tx, &task, &mut assignment)?;
        ensure!(
            matches!(task.state, TaskState::Ready | TaskState::Waiting),
            "task cannot be assigned in this state"
        );
        #[cfg(target_os = "macos")]
        observed.validate(&tx)?;
        #[cfg(not(target_os = "macos"))]
        workspace_free(&tx, &task.workspace)?;
        let previous = last_attempt(&tx, task_id)?;
        if let Some(ref prior) = previous {
            ensure!(
                prior.ended_ms.is_some()
                    && prior.stop.as_ref().is_some_and(StopEvidence::confirmed),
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
                            .initial_revision
                            .clone()
                            .context("missing initial workspace observation")?,
                    )?
                }
                #[cfg(not(target_os = "macos"))]
                {
                    checkpoint(&tx, &task, None, Progress::default())?
                }
            }
        };
        check_workflow_boundary(&tx, task_id, input.id, boundary)?;
        #[cfg(target_os = "macos")]
        let revision = observed.revision;
        #[cfg(not(target_os = "macos"))]
        let revision = task_workspace_revision(&tx, &task.workspace)?;
        ensure!(
            revision == input.workspace_revision,
            "workspace changed after checkpoint; explicit reconciliation required"
        );
        // A large workspace scan may outlive a previously fresh quota observation.
        authorize(policy, &assignment, observations, now()?)?;
        tx.execute(
            "INSERT INTO attempts(task_id,data) VALUES(?1,'{}')",
            [task_id],
        )?;
        let value = Attempt {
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
            previous_seq: previous.as_ref().map(|a| a.last_seq),
            input_checkpoint: Some(input.id),
        };
        save_attempt(&tx, &value)?;
        #[cfg(target_os = "macos")]
        let preserve_role = crate::orchestration::followup::preserves_completion(
            &tx,
            task_id,
            &value.assignment,
            boundary,
        )?;
        #[cfg(not(target_os = "macos"))]
        let preserve_role = false;
        if !preserve_role && !crate::orchestration::conversation::is_assignment(&value.assignment) {
            crate::task_plan::invalidate_role(&tx, task_id, &value.assignment.role)?;
        }
        tx.execute(
            "INSERT INTO leases(workspace,task_id,attempt_id) VALUES(?1,?2,?3)",
            params![task.workspace.to_str(), task_id, value.id],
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
        Ok(value)
    }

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
                    before.is_none() || after.is_some_and(|n| n >= before.unwrap()),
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
        #[cfg(target_os = "macos")]
        let observed = evidence
            .confirmed()
            .then(|| {
                WorkspaceObservation::attempt(&self.db, id, |db, value| {
                    ensure!(value.ended_ms.is_none(), "attempt already ended");
                    ensure_releasable(db, value)
                })
            })
            .transpose()?;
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
        audit(&tx, task.id, Some(id), "ended", &(outcome, &evidence))?;
        if evidence.confirmed() {
            #[cfg(target_os = "macos")]
            let revision = observed.map(|o| o.revision);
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
        let observed = WorkspaceObservation::attempt(&self.db, id, ensure_releasable)?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut value = attempt(&tx, id)?;
        owns_lease(&tx, &value)?;
        let task = task(&tx, value.task_id)?;
        #[cfg(target_os = "macos")]
        observed.validate(&tx, &task)?;
        value.ended_ms.get_or_insert(now()?);
        value
            .outcome
            .get_or_insert(value.stop_requested.unwrap_or(Outcome::Failed));
        value.stop = Some(evidence.clone());
        save_attempt(&tx, &value)?;
        audit(&tx, task.id, Some(id), "stop_reconciled", &evidence)?;
        #[cfg(target_os = "macos")]
        let revision = Some(observed.revision);
        #[cfg(not(target_os = "macos"))]
        let revision = None;
        release(&tx, &value, &task, revision)?;
        tx.commit()?;
        Ok(())
    }

    /// Explicitly accept external file changes. Never called as an automatic retry.
    pub fn reconcile_workspace(&mut self, id: i64, progress: Progress) -> Result<Checkpoint> {
        #[cfg(target_os = "macos")]
        let observed = FreeWorkspaceObservation::read(&self.db, id, false, |task| {
            ensure!(
                matches!(
                    task.state,
                    TaskState::Ready | TaskState::Waiting | TaskState::Interrupted
                ),
                "task cannot reconcile workspace in this state"
            );
            Ok(())
        })?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let task = task(&tx, id)?;
        #[cfg(not(target_os = "macos"))]
        workspace_free(&tx, &task.workspace)?;
        ensure!(
            matches!(
                task.state,
                TaskState::Ready | TaskState::Waiting | TaskState::Interrupted
            ),
            "task cannot reconcile workspace in this state"
        );
        #[cfg(target_os = "macos")]
        let saved = {
            observed.validate(&tx)?;
            save_checkpoint_record(&tx, &task, None, progress, observed.revision)?
        };
        #[cfg(not(target_os = "macos"))]
        let saved = checkpoint(&tx, &task, None, progress)?;
        audit(&tx, id, None, "workspace_reconciled", &saved.id)?;
        tx.commit()?;
        Ok(saved)
    }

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

    pub fn record_verification(&mut self, id: i64, verification: Verification) -> Result<i64> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let result = insert_verification(&tx, id, &verification)?;
        tx.commit()?;
        Ok(result)
    }

    /// Read recorded evidence without converting model assessments into command
    /// results. Historical records can still be read after they are invalidated.
    pub fn verification(&self, task_id: i64, verification_id: i64) -> Result<Verification> {
        decode(self.db.query_row(
            "SELECT data FROM verifications WHERE id=?1 AND task_id=?2",
            params![verification_id, task_id],
            |r| r.get(0),
        )?)
    }

    pub fn complete_task(&mut self, id: i64, verification_id: i64) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        complete_task(&tx, id, verification_id)?;
        tx.commit()?;
        Ok(())
    }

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
    crate::task_plan::ensure_complete(db, &task, &saved.workspace_revision)?;
    if let Some(flow) = crate::orchestration::storage::read(db, task.id)? {
        let team = crate::teams::revision(db, flow.team)?;
        ensure!(
            team.config.orchestrator.as_deref() == Some(flow.source.role.as_str())
                && flow.checkpoint == Some(saved.id)
                && matches!(
                    flow.action,
                    crate::orchestration::Action::Complete { .. }
                        | crate::orchestration::Action::Check {
                            on_success: None,
                            ..
                        }
                ),
            "completion requires an accepted lead decision for the current checkpoint"
        );
    }
    state(db, id, TaskState::Completed)?;
    audit(db, id, None, "completed", &verification_id)?;
    Ok(())
}

pub(crate) fn create_task_in(
    db: &Connection,
    database: &Path,
    request: &str,
    workspace: &Path,
    reference: ExecutionRef,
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
    db.execute("INSERT INTO tasks(id,request,workspace,state,observed_cleanup,initial_delivery) VALUES((SELECT value+1 FROM task_sequence),?1,?2,?3,1,'{\"state\":\"pending\"}')", params![request,path,encode(&TaskState::Ready)?])?;
    let id = db.last_insert_rowid();
    crate::teams::attach(db, id, reference)?;
    crate::accounts::capture_labels(db, id, &crate::teams::revision(db, reference)?.config)?;
    #[cfg(target_os = "macos")]
    crate::current_folder::save(db, id, &workspace, database)?;
    let value = task(db, id)?;
    audit(db, id, None, "created", &value)?;
    Ok(value)
}

impl Store {
    /// This creation-time contract is independent of saved tool permissions.
    pub(crate) fn observed_cleanup(&self, task_id: i64) -> Result<bool> {
        Ok(self.db.query_row(
            "SELECT observed_cleanup FROM tasks WHERE id=?1",
            [task_id],
            |r| r.get(0),
        )?)
    }
}
