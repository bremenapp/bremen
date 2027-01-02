//! The saved workflow row and the facts Home reads beside it. A role call's
//! instructions and report leave the row once the Lead has received them and
//! come back when the row is read.
use super::{
    ensure, json, Action, ActiveStep, Context, CrewRevision, ModelRequest, Outcome, Progress,
    Result, RoleCall, Store, Task, TaskState, Workflow,
};
use crate::{store, ProcessOwner};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use std::collections::HashMap;

pub(crate) const WORKSPACE_CHANGED: &str =
    "Files changed outside the saved work. Review them and choose Use current files.";

// The facts Home's task list needs from a saved workflow, computed from `d`:
// the `orchestrations` row's data, or NULL when it is not valid JSON. The
// columns are untyped, so each keeps the JSON value's own SQL type.
const FACT_COLUMNS: [&str; 8] = [
    "action",
    "question",
    "active",
    "pr_open",
    "pull_requests",
    "title",
    "workspace_conflict",
    "paused",
];
const FACT_VALUES: &str = "json_extract(d,'$.action.kind'),json_extract(d,'$.action.question'),
    json_type(d,'$.active') IS NOT NULL AND json_type(d,'$.active')!='null',
    EXISTS(SELECT 1 FROM json_each(d,'$.pull_requests') WHERE json_extract(value,'$.state')='open'),
    json_extract(d,'$.pull_requests'),json_extract(d,'$.title'),
    json_extract(d,'$.workspace_conflict') IS NOT NULL,
    coalesce(json_type(d,'$.paused_for')='integer',0)";

/// Keep an `orchestration_facts` row beside every `orchestrations` row, so
/// Home scans a few small columns instead of parsing each task's whole
/// workflow. Triggers cover every writer,
/// raw SQL included. A save that leaves the facts as they were does not
/// write the facts row. Rows saved before the table existed are filled when
/// it is created.
pub(crate) fn install_facts(db: &rusqlite::Connection) -> Result<()> {
    let installed = |db: &rusqlite::Connection| -> rusqlite::Result<bool> {
        db.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='orchestration_facts')",
            [],
            |r| r.get(0),
        )
    };
    // Most opens find the table; only the first takes the write lock.
    if installed(db)? {
        return Ok(());
    }
    let tx = rusqlite::Transaction::new_unchecked(db, TransactionBehavior::Immediate)?;
    if installed(&tx)? {
        return Ok(());
    }
    create_facts(&tx)?;
    tx.commit()?;
    Ok(())
}

pub(crate) fn create_facts(tx: &rusqlite::Transaction<'_>) -> Result<()> {
    let columns = FACT_COLUMNS.join(",");
    let set = FACT_COLUMNS.map(|c| format!("{c}=excluded.{c}")).join(",");
    let changed = FACT_COLUMNS
        .map(|c| format!("{c} IS NOT excluded.{c}"))
        .join(" OR ");
    // `WHERE true` keeps SQLite from reading ON CONFLICT as a join constraint.
    let upsert = |rows: &str| {
        format!("INSERT INTO orchestration_facts(task_id,{columns}) SELECT task_id,{FACT_VALUES} FROM ({rows}) WHERE true ON CONFLICT(task_id) DO UPDATE SET {set} WHERE {changed};")
    };
    let saved = upsert(
        "SELECT NEW.task_id AS task_id,CASE WHEN json_valid(NEW.data) THEN NEW.data END AS d",
    );
    let existing =
        upsert("SELECT task_id,CASE WHEN json_valid(data) THEN data END AS d FROM orchestrations");
    tx.execute_batch(&format!(
        "CREATE TABLE orchestration_facts(task_id INTEGER PRIMARY KEY REFERENCES tasks(id) ON DELETE CASCADE,{columns});
        CREATE TRIGGER orchestration_facts_insert AFTER INSERT ON orchestrations BEGIN {saved} END;
        CREATE TRIGGER orchestration_facts_update AFTER UPDATE OF data ON orchestrations BEGIN {saved} END;
        CREATE TRIGGER orchestration_facts_delete AFTER DELETE ON orchestrations BEGIN
            DELETE FROM orchestration_facts WHERE task_id=OLD.task_id; END;
        {existing}"
    ))?;
    Ok(())
}

/// Tasks whose facts, as Home's scan reads them, differ from the expressions
/// it once evaluated on the workflow JSON itself. A task without a workflow
/// must have no facts row. Invalid JSON, which that scan could not read, is
/// skipped.
#[cfg(test)]
pub(crate) fn stale_facts(db: &rusqlite::Connection) -> Result<Vec<i64>> {
    let mut query = db.prepare("SELECT t.id FROM tasks t LEFT JOIN orchestrations o ON o.task_id=t.id
        LEFT JOIN orchestration_facts f ON f.task_id=t.id
        WHERE (o.data IS NULL OR json_valid(o.data)) AND (o.task_id,
            json_extract(o.data,'$.action.kind'),json_extract(o.data,'$.action.question'),
            json_type(o.data,'$.active') IS NOT NULL AND json_type(o.data,'$.active')!='null',
            EXISTS(SELECT 1 FROM json_each(o.data,'$.pull_requests') WHERE json_extract(value,'$.state')='open'),
            json_extract(o.data,'$.pull_requests'),json_extract(o.data,'$.title'),
            json_extract(o.data,'$.workspace_conflict') IS NOT NULL,
            coalesce(json_type(o.data,'$.paused_for')='integer',0))
        IS NOT (f.task_id,f.action,f.question,coalesce(f.active,0),coalesce(f.pr_open,0),
            f.pull_requests,f.title,coalesce(f.workspace_conflict,0),coalesce(f.paused,0))
        ORDER BY t.id")?;
    let rows = query.query_map([], |r| r.get(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// The saved workflow with every role call's instructions and report.
pub(crate) fn read(db: &rusqlite::Connection, id: i64) -> Result<Option<Workflow>> {
    read_with(db, id, true)
}

/// The saved workflow for callers that never read `calls[].instructions` or
/// `calls[].report`: calls the Lead received have them empty. Saving it keeps
/// their saved texts.
pub(crate) fn read_state(db: &rusqlite::Connection, id: i64) -> Result<Option<Workflow>> {
    read_with(db, id, false)
}

fn read_with(db: &rusqlite::Connection, id: i64, texts: bool) -> Result<Option<Workflow>> {
    let raw: Option<(i64, String)> = db
        .query_row(
            "SELECT revision,data FROM orchestrations WHERE task_id=?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    raw.map(|(revision, data)| {
        let mut value: Workflow = serde_json::from_str(&data)?;
        value.revision = revision;
        // Only a moved call has empty instructions in the row.
        if value.calls.iter().any(|call| call.instructions.is_empty()) {
            let mut saved = saved_texts(db, id, texts)?;
            for call in value.calls.iter_mut().filter(|c| c.instructions.is_empty()) {
                let Some(text) = saved.remove(&call.attempt_id) else {
                    continue;
                };
                value.saved_texts.insert(call.attempt_id);
                if let Some(text) = text {
                    let text: CallText = store::decode(text)?;
                    call.instructions = text.instructions;
                    call.report = Some(text.report);
                }
            }
        }
        Ok(value)
    })
    .transpose()
}

// Product decision: once the Lead has received a role call's report, the
// call's instructions and report move out of the workflow row into one
// `role_call_text` event, written once. Every save rewrites the row, so its
// size then follows the calls still in flight rather than the task's length.
// The moved fields stay in the row as empty strings and `report` stays
// `Some`, so a build without this split still reads the row and does not take
// a finished call for an interrupted one; it only sees those texts as empty.
// Running and unread calls keep their text in the row.
pub(crate) const CALL_TEXT: &str = "role_call_text";

#[derive(serde::Deserialize)]
struct CallText {
    instructions: String,
    report: String,
}

/// The attempt ids of this task's moved calls, with their saved texts when
/// `texts`.
fn saved_texts(
    db: &rusqlite::Connection,
    task: i64,
    texts: bool,
) -> Result<HashMap<i64, Option<String>>> {
    let mut query = db.prepare_cached(
        "SELECT attempt_id,CASE WHEN ?3 THEN data END FROM events INDEXED BY events_attempt_kind
        WHERE kind=?2 AND attempt_id IN (SELECT id FROM attempts WHERE task_id=?1)",
    )?;
    let rows = query.query_map(params![task, CALL_TEXT, texts], |r| {
        Ok((r.get(0)?, r.get(1)?))
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// One role call's instructions and report, from the row or, for a moved
/// call, from its saved texts. None when the task has no such call.
pub(crate) fn call_texts(
    db: &rusqlite::Connection,
    task: i64,
    attempt: i64,
) -> Result<Option<(String, Option<String>)>> {
    let saved: Option<(String, Option<String>)> = db
        .prepare_cached(
            "SELECT json_extract(j.value,'$.instructions'),json_extract(j.value,'$.report') FROM orchestrations o,json_each(o.data,'$.calls') j WHERE o.task_id=?1 AND json_extract(j.value,'$.attempt_id')=?2",
        )?
        .query_row(params![task, attempt], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    let Some((instructions, report)) = saved else {
        return Ok(None);
    };
    if !instructions.is_empty() {
        return Ok(Some((instructions, report)));
    }
    let moved: Option<String> = db
        .prepare_cached(
            "SELECT data FROM events WHERE attempt_id=?1 AND kind=?2 ORDER BY id DESC LIMIT 1",
        )?
        .query_row(params![attempt, CALL_TEXT], |r| r.get(0))
        .optional()?;
    Ok(Some(match moved {
        Some(moved) => {
            let text: CallText = store::decode(moved)?;
            (text.instructions, Some(text.report))
        }
        None => (instructions, report),
    }))
}

/// Whether the Lead has received this finished call: a role call's report or
/// a direct turn's reply.
fn delivered(flow: &Workflow, call: &RoleCall) -> bool {
    call.report.is_some()
        && match call.question_for {
            Some(_) => call.attempt_id <= flow.delivered_exchange.unwrap_or(0),
            None => !call.undelivered,
        }
}

/// The row's JSON without delivered calls' texts, and the calls whose texts
/// this save moved. A call without a saved attempt keeps its texts in the row.
fn encode_row(db: &rusqlite::Connection, flow: &Workflow) -> Result<(String, Vec<i64>)> {
    let mut value = serde_json::to_value(flow)?;
    let mut moved = Vec::new();
    for (i, call) in flow.calls.iter().enumerate() {
        if !delivered(flow, call) {
            continue;
        }
        if !flow.saved_texts.contains(&call.attempt_id) {
            let (saved, attempt): (bool, bool) = db
                .prepare_cached(
                    "SELECT EXISTS(SELECT 1 FROM events WHERE attempt_id=?1 AND kind=?2),
                    EXISTS(SELECT 1 FROM attempts WHERE id=?1)",
                )?
                .query_row(params![call.attempt_id, CALL_TEXT], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })?;
            if !saved && attempt {
                let text = json!({"instructions":call.instructions,"report":call.report});
                store::audit(db, flow.task_id, Some(call.attempt_id), CALL_TEXT, &text)?;
            }
            if !saved && !attempt {
                continue;
            }
            moved.push(call.attempt_id);
        }
        let saved = &mut value["calls"][i];
        saved["instructions"] = json!("");
        saved["report"] = json!("");
    }
    Ok((value.to_string(), moved))
}

/// A new Lead or direct turn may start beside running role calls.
/// The user stopped the task before this turn could be claimed.
#[derive(Debug)]
pub(super) struct Stopped;
impl std::fmt::Display for Stopped {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("The task was stopped before the turn started")
    }
}
impl std::error::Error for Stopped {}

fn claimable(db: &rusqlite::Connection, id: i64) -> Result<Task> {
    let task = store::task(db, id)?;
    ensure!(task.state != TaskState::Interrupted, Stopped);
    ensure!(
        store::top_level_free(db, &task)?
            && matches!(
                task.state,
                TaskState::Ready | TaskState::Waiting | TaskState::Running
            ),
        "stop and reconcile work, and explicitly resume cancellation before continuing orchestration"
    );
    Ok(task)
}

/// The workflow follows the task's team. The one gap is an addition approved
/// while roles work: the task has the new team at once, and the workflow takes
/// it with the approval's message. Its proposal stays open until then.
fn follows_team(task: &Task, flow: &Workflow) -> bool {
    task.crew == Some(flow.crew) || flow.team_proposal.is_some()
}

pub(super) fn writable(db: &rusqlite::Connection, id: i64) -> Result<Task> {
    let task = store::task(db, id)?;
    ensure!(matches!(task.state, TaskState::Ready | TaskState::Waiting),
        "stop and reconcile work, and explicitly resume cancellation before continuing orchestration");
    store::workspace_free(db, &task.workspace)?;
    Ok(task)
}

/// The saved workflow is newer than the copy being saved.
#[derive(Debug)]
struct Stale;
impl std::fmt::Display for Stale {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("orchestration changed; reload before dispatch")
    }
}
impl std::error::Error for Stale {}

/// Save the running worker's copy. A Stop that found no execution to stop
/// saves the cancellation itself, ahead of that copy; the worker then keeps
/// what its run recorded and takes the Stop instead of failing as changed.
pub(super) fn update_running(db: &rusqlite::Connection, flow: &mut Workflow) -> Result<()> {
    let Err(error) = update(db, flow) else {
        return Ok(());
    };
    if !error.is::<Stale>() {
        return Err(error);
    }
    let saved = read(db, flow.task_id)?.context("workflow disappeared")?;
    if store::task(db, flow.task_id)?.state != TaskState::Interrupted
        || !matches!(saved.active, Some(ActiveStep::Cancelled))
    {
        return Err(error);
    }
    flow.revision = saved.revision;
    flow.workspace_conflict = saved.workspace_conflict;
    flow.discard_queued();
    update(db, flow)
}

pub(crate) fn update(db: &rusqlite::Connection, flow: &mut Workflow) -> Result<()> {
    let next = flow
        .revision
        .checked_add(1)
        .context("workflow revision overflow")?;
    flow.track_question(next);
    let (data, moved) = encode_row(db, flow)?;
    ensure!(
        db.execute(
            "UPDATE orchestrations SET revision=?2,data=?3 WHERE task_id=?1 AND revision=?4",
            params![flow.task_id, next, data, flow.revision]
        )? == 1,
        Stale
    );
    flow.revision = next;
    flow.saved_texts.extend(moved);
    store::audit(
        db,
        flow.task_id,
        None,
        "orchestration_updated",
        &json!({"revision":next,"active":flow.active}),
    )?;
    Ok(())
}

pub(crate) fn lead_request(
    crew: &CrewRevision,
    flow: &Workflow,
    instructions: &str,
) -> Result<ModelRequest> {
    let lead = crew
        .config
        .orchestrator
        .as_deref()
        .context("A task requires a lead")?;
    let function = flow
        .orchestration_request
        .as_ref()
        .filter(|r| r.role == lead)
        .and_then(|r| r.function.as_deref());
    let instructions = if instructions.trim().is_empty() {
        "Continue the user request from the conversation and saved role reports."
    } else {
        instructions
    };
    ModelRequest::configured(
        crew,
        lead,
        function,
        instructions.into(),
        "Continue the lead session".into(),
    )
}

impl Store {
    /// Explicitly resume a stopped task without manufacturing a user message.
    /// Admission still compares the files with the latest checkpoint.
    pub fn resume_workflow(&mut self, task_id: i64, expected: i64) -> Result<()> {
        self.resume_workflow_as(task_id, expected, true)
    }
    /// Resume a task Bremen's quit stopped without starting its role calls
    /// again: the Lead decides how to continue (Hand back to Lead).
    pub fn hand_back_workflow(&mut self, task_id: i64, expected: i64) -> Result<()> {
        self.resume_workflow_as(task_id, expected, false)
    }
    /// `restart` starts again the role calls Bremen's quit stopped, as new
    /// calls with the same instructions, and the Lead waits for their reports
    /// unless the quit cut its own turn too.
    fn resume_workflow_as(&mut self, task_id: i64, expected: i64, restart: bool) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let task = store::task(&tx, task_id)?;
        ensure!(
            task.state == TaskState::Interrupted,
            "This task is not stopped"
        );
        store::workspace_free(&tx, &task.workspace)?;
        let mut flow = read(&tx, task_id)?.context("The task has no saved conversation")?;
        ensure!(
            flow.revision == expected,
            "The task changed. Reload it before resuming"
        );
        let crew = crate::limits::effective_execution(&tx, task_id)?;
        let request = lead_request(
            &crew,
            &flow,
            "Resume the stopped task from the saved conversation and reports.",
        )?;
        flow.crew = crew.reference;
        flow.source = request.clone();
        flow.orchestration_request = Some(request.clone());
        flow.action = Action::Model { request };
        flow.active = None;
        flow.feedback = "The user resumed the stopped task.".into();
        if let Some((calls, lead)) = crate::quit_stop::restarts(&tx, &crew, &flow)? {
            let names = calls
                .iter()
                .map(|call| {
                    crew.config
                        .role(&call.request.role)
                        .map_or_else(|_| call.request.role.clone(), |role| role.name.clone())
                })
                .collect::<Vec<_>>()
                .join(", ");
            flow.feedback = match (calls.is_empty(), restart) {
                (true, _) => "Bremen closed during your turn. The user resumed the task.".into(),
                (false, true) => format!(
                    "Bremen closed while {names} worked. The user resumed: {names} started again with the same instructions, from the files as they were left."
                ),
                (false, false) => format!(
                    "Bremen closed while {names} worked, and those calls stopped. Files they changed are kept. The user handed the task back to you to decide how to continue."
                ),
            };
            if restart && !calls.is_empty() {
                flow.awaiting_roles = !lead;
                let mut queued = calls;
                queued.append(&mut flow.queued);
                flow.queued = queued;
            }
        }
        store::state(&tx, task_id, TaskState::Waiting)?;
        update(&tx, &mut flow)?;
        store::audit(&tx, task_id, None, "user_resumed", &())?;
        tx.commit()?;
        Ok(())
    }

    /// Persist user cancellation for the current owner, or invalidate an idle
    /// proposal atomically. It never supplies evidence that a writer stopped.
    pub fn cancel_task(&mut self, task_id: i64) -> Result<()> {
        self.cancel_task_inner(task_id, false, None, false)
    }
    /// Stop a task's execution for a handoff, an archive or a setting.
    pub(crate) fn cancel_task_on_shutdown(&mut self, task_id: i64) -> Result<()> {
        self.cancel_task_inner(task_id, true, None, false)
    }
    /// Stop a working task because Bremen quits, and remember that the quit,
    /// not the user, stopped it (`quit_stop`).
    pub(crate) fn cancel_task_on_quit(&mut self, task_id: i64) -> Result<()> {
        self.cancel_task_inner(task_id, true, None, true)
    }
    /// The calls Bremen's quit stops in a working task, read without waiting
    /// for writers; none when the user stopped it first, it ended, or the
    /// quit is already saved.
    pub(crate) fn quit_calls(&self, task_id: i64) -> Result<Option<Vec<i64>>> {
        quit_calls(&self.db, task_id)
    }
    /// Before Bremen's quit wakes the workers: remember that the quit, not
    /// the user, stops these tasks, since a woken worker stops its calls
    /// before `cancel_task_on_quit` runs. A task the user already stopped
    /// gets no record. A working task's worker writes often, so this waits
    /// briefly for the database, but never long enough to hold up the stop.
    /// If it gives up, the quit holds the record for the first stop saved.
    pub(crate) fn record_quit(&self, task_ids: &[i64]) -> Result<()> {
        if task_ids.is_empty() {
            return Ok(());
        }
        // Its own connection, so the store's busy handling stays as it is.
        let mut db = Connection::open(&self.path)?;
        // Product decision: the quit waits at most half a second to save
        // this before it stops the workers.
        db.busy_timeout(std::time::Duration::from_millis(500))?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        for &task_id in task_ids {
            if let Some(attempts) = quit_calls(&tx, task_id)? {
                crate::quit_stop::record(&tx, task_id, store::now()?, &attempts)?;
            }
        }
        tx.commit()?;
        Ok(())
    }
    /// After a crash, once the launch stopped the run's processes and found
    /// nothing else using the workspace: stop the task as Bremen's quit would
    /// have, so it shows the Resume card.
    pub(crate) fn stop_after_crash(
        &mut self,
        task_id: i64,
        at_ms: i64,
        attempts: &[i64],
    ) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let current = store::task(&tx, task_id)?;
        if matches!(current.state, TaskState::Completed | TaskState::Interrupted)
            || !store::holders(&tx, task_id)?.is_empty()
        {
            return Ok(());
        }
        let Some(mut flow) = read(&tx, task_id)? else {
            return Ok(());
        };
        flow.stop();
        update(&tx, &mut flow)?;
        // Stopping means the user's Stop or the quit came first; a quit
        // already kept its own record.
        if current.state != TaskState::Stopping {
            crate::quit_stop::record(&tx, task_id, at_ms, attempts)?;
        }
        store::state(&tx, task_id, TaskState::Interrupted)?;
        tx.commit()?;
        Ok(())
    }
    pub(crate) fn cancel_recovered_task(
        &mut self,
        task_id: i64,
        revision: i64,
        owner: ProcessOwner,
    ) -> Result<()> {
        self.cancel_task_inner(task_id, false, Some((revision, owner)), false)
    }
    fn cancel_task_inner(
        &mut self,
        task_id: i64,
        allow_completed: bool,
        expected: Option<(i64, ProcessOwner)>,
        quit: bool,
    ) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if quit {
            crate::quit_stop::save_held(&tx, task_id)?;
        }
        let current = store::task(&tx, task_id)?;
        let mut recovered = None;
        if let Some((revision, _)) = expected {
            let flow = read(&tx, task_id)?.context("missing recovery workflow")?;
            ensure!(
                flow.revision == revision,
                "The task execution record changed. Reload it."
            );
            recovered = Some(flow);
        }
        if allow_completed {
            if let Some(mut question) = crate::limits::read(&tx, task_id)? {
                store::workspace_free(&tx, &current.workspace)?;
                let mut flow = read(&tx, task_id)?.context("missing limited workflow")?;
                ensure!(flow.active.is_none(), "limit wait still owns an execution");
                question.waiting = false;
                tx.execute(
                    "UPDATE task_limits SET data=?2 WHERE task_id=?1",
                    params![task_id, store::encode(&question)?],
                )?;
                update(&tx, &mut flow)?;
                tx.commit()?;
                return Ok(());
            }
        }
        // Completion can commit before the worker clears its in-memory flag.
        if allow_completed
            && current.state == TaskState::Completed
            && crate::messages::outstanding(&tx, task_id)? == 0
        {
            return Ok(());
        }
        ensure!(
            current.state != TaskState::Completed
                || crate::messages::outstanding(&tx, task_id)? != 0
                || read(&tx, task_id)?.is_some_and(|flow| flow.workspace_conflict.is_some()),
            "completed task cannot be cancelled"
        );
        let attempts: Vec<i64> = store::holders(&tx, task_id)?.iter().map(|a| a.id).collect();
        // A Stop the user gave before quitting stays a quiet stop: the quit
        // only waits for those calls to end. A record `record_quit` saved
        // before the worker stopped its calls stands.
        let kept = quit && crate::quit_stop::recorded(&tx, task_id)?;
        let recorded = kept
            || (quit && !matches!(current.state, TaskState::Stopping | TaskState::Interrupted));
        if recorded && !kept {
            crate::quit_stop::record(&tx, task_id, store::now()?, &attempts)?;
        } else if !quit {
            crate::quit_stop::forget(&tx, task_id)?;
        }
        // The quit keeps queued messages for Resume or Hand back to Lead.
        crate::messages::cancel_outstanding(&tx, task_id, recorded)?;
        if let Some((_, ProcessOwner { attempt_id })) = expected {
            ensure!(
                attempts.contains(&attempt_id),
                "The termination confirmation target changed"
            );
        }
        if !attempts.is_empty() {
            tx.execute("DELETE FROM role_stop_requests WHERE task_id=?1", [task_id])?;
            for id in attempts {
                store::stop_attempt(&tx, id, Outcome::Cancelled)?;
            }
        } else {
            store::workspace_free(&tx, &current.workspace)?;
            let mut flow =
                read(&tx, task_id)?.context("task orchestration has not been initialized")?;
            tx.execute("DELETE FROM task_limits WHERE task_id=?1", [task_id])?;
            flow.workspace_conflict = None;
            flow.stop();
            update(&tx, &mut flow)?;
            store::state(&tx, task_id, TaskState::Interrupted)?;
            store::audit(&tx, task_id, None, "user_cancelled", &())?;
        }
        // A live worker owns the saved workflow and discards its queued calls
        // when it stops. A recovered run has no worker, so it is done here.
        if let Some(mut flow) = recovered {
            if flow.discard_queued() {
                update(&tx, &mut flow)?;
            }
        }
        tx.commit()?;
        Ok(())
    }
    pub fn workflow(&self, task_id: i64) -> Result<Option<Workflow>> {
        read(&self.db, task_id)
    }

    pub fn start_workflow(&mut self, task_id: i64, bootstrap: ModelRequest) -> Result<Workflow> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let task = writable(&tx, task_id)?;
        let crew = crate::crews::task_revision(
            &tx,
            task_id,
            task.crew.context("Select a team before starting")?,
        )?;
        ensure!(
            crew.config.orchestrator.as_deref() == Some(bootstrap.role.as_str()),
            "Bootstrap must use the configured lead"
        );
        bootstrap.validate(&crew)?;
        if store::latest_checkpoint(&tx, task_id)?.is_none() {
            store::checkpoint(&tx, &task, None, Progress::default())?;
        }
        let value = Workflow {
            task_id,
            revision: 1,
            crew: crew.reference,
            workspace_conflict: None,
            action: Action::Model {
                request: bootstrap.clone(),
            },
            direct: None,
            delivered_exchange: None,
            paused_for: None,
            source: bootstrap.clone(),
            active: None,
            feedback: String::new(),
            user_message: None,
            last_response: None,
            consumed_user_message: None,
            orchestration_request: Some(bootstrap),
            calls: vec![],
            pull_requests: vec![],
            observed_through: 0,
            push: None,
            local_merge: None,
            kept_branch: None,
            title: None,
            question_options: vec![],
            question_loop_rounds: None,
            next_instruction: None,
            team_proposal: None,
            auto_team: (crew.config.composition == crate::CompositionKind::Auto)
                .then(Default::default),
            roster: None,
            awaiting_roles: false,
            offline_roles: Vec::new(),
            asked: None,
            queued: vec![],
            start_failures: vec![],
            saved_texts: Default::default(),
        };
        tx.execute(
            "INSERT INTO orchestrations VALUES(?1,1,?2)",
            params![task_id, store::encode(&value)?],
        )?;
        store::audit(&tx, task_id, None, "orchestration_started", &value.crew)?;
        tx.commit()?;
        Ok(value)
    }
    /// Persist cancellation at an idle boundary. The revision claim prevents
    /// cancelling a proposal another runner has already dispatched.
    pub(crate) fn cancel_workflow(&mut self, flow: &mut Workflow) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        writable(&tx, flow.task_id)?;
        crate::quit_stop::save_held(&tx, flow.task_id)?;
        let quit = crate::quit_stop::recorded(&tx, flow.task_id)?;
        crate::messages::cancel_outstanding(&tx, flow.task_id, quit)?;
        let mut cancelled = flow.clone();
        cancelled.stop();
        update(&tx, &mut cancelled)?;
        store::state(&tx, flow.task_id, TaskState::Interrupted)?;
        store::audit(&tx, flow.task_id, None, "user_cancelled", &())?;
        tx.commit()?;
        *flow = cancelled;
        Ok(())
    }

    pub(crate) fn claim_workflow(&mut self, flow: &mut Workflow) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let task = claimable(&tx, flow.task_id)?;
        ensure!(
            follows_team(&task, flow),
            "team changed; reload before continuing"
        );
        flow.active = Some(ActiveStep::Dispatching);
        update(&tx, flow)?;
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn save_workflow(&mut self, flow: &mut Workflow) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let task = store::task(&tx, flow.task_id)?;
        ensure!(follows_team(&task, flow), "Team changed during execution");
        if flow.active.is_none() && !store::leased(&tx, task.id)? {
            store::workspace_free(&tx, &task.workspace)?;
        }
        update_running(&tx, flow)?;
        tx.commit()?;
        Ok(())
    }

    pub(super) fn finish_workflow(&mut self, flow: &mut Workflow) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let task = writable(&tx, flow.task_id)?;
        ensure!(
            crate::messages::pending(&tx, task.id)? == 0,
            super::workflow::QUEUED_INPUT
        );
        let mut finished = flow.clone();
        finished.action = Action::Complete;
        finished.active = None;
        update(&tx, &mut finished)?;
        store::state(&tx, task.id, TaskState::Completed)?;
        let parent: Option<i64> = tx.query_row("SELECT max(id) FROM attempts WHERE task_id=?1 AND json_extract(data,'$.parent_attempt') IS NULL", [task.id], |r| r.get(0))?;
        store::audit(&tx, task.id, parent, "task_finished", &())?;
        tx.commit()?;
        *flow = finished;
        Ok(())
    }

    /// Incorporate new user intent only after every prior writer is reconciled.
    /// A message is an explicit request to work again, including after a completed
    /// or user-cancelled turn. It never accepts unexplained external file changes.
    pub(crate) fn apply_pending_messages(&mut self, flow: &mut Workflow) -> Result<bool> {
        if self.pending_messages(flow.task_id)? == 0 {
            return Ok(false);
        }
        // A saved direct turn runs before newer input, as a running one does.
        // It may wait for the running writer or be retried after a failed
        // start; applying a message now would replace it and leave the user's
        // question unanswered. Stop ends that wait, so new input replaces a
        // direct turn that never started. The transaction below rejects a
        // stale `flow`.
        if flow.direct.is_some() && self.task(flow.task_id)?.state != TaskState::Interrupted {
            return Ok(false);
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if crate::limits::read(&tx, flow.task_id)?.is_some()
            || crate::messages::pending(&tx, flow.task_id)? == 0
        {
            return Ok(false);
        }
        let previous = read(&tx, flow.task_id)?.context("workflow disappeared")?;
        ensure!(
            previous.revision == flow.revision,
            "workflow changed before applying user messages"
        );
        let task = store::task(&tx, flow.task_id)?;
        // Role calls may still run; a message to the Lead starts its next turn
        // beside them, and one to a running call waits for it to end.
        let roles_running = store::leased(&tx, task.id)?;
        ensure!(
            store::top_level_free(&tx, &task)?
                && (roles_running
                    || matches!(
                        task.state,
                        TaskState::Ready
                            | TaskState::Waiting
                            | TaskState::Interrupted
                            | TaskState::Completed
                    )),
            "previous execution still needs cleanup"
        );
        ensure!(previous.workspace_conflict.is_none(), WORKSPACE_CHANGED);
        // Messages run in order. A message to a role call becomes that role's
        // direct turn; the Lead's messages before it go to the Lead first.
        let (first, to_attempt, text): (i64, Option<i64>, String) = tx.query_row(
            "SELECT id,to_attempt,text FROM user_messages WHERE task_id=?1 AND status='pending' AND held=0 ORDER BY id LIMIT 1",
            [task.id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        // The Lead receives the messages it was given before a direct message
        // first; its next role call then stops for the direct turn. A running
        // call answers once it ends.
        if let Some(call) = to_attempt {
            if crate::messages::lead_waiting(&tx, task.id)? || store::holds(&tx, call, task.id)? {
                return Ok(false);
            }
        }
        // Only a message that is applied now compares the files: a waiting
        // one is checked again every poll, inside this write transaction. A
        // running writer owns its changes; they are compared after it ends.
        let saved = store::latest_checkpoint(&tx, task.id)?.context("missing task checkpoint")?;
        if store::writer(&tx, task.id)?.is_none()
            && store::task_workspace_revision(&tx, &task.workspace)? != saved.workspace_revision
        {
            let mut next = previous;
            next.workspace_conflict = Some(saved.id);
            update(&tx, &mut next)?;
            tx.commit()?;
            *flow = next;
            anyhow::bail!(WORKSPACE_CHANGED);
        }
        if let Some(call) = to_attempt {
            let mut next = flow.clone();
            next.active = None;
            super::direct::begin(&tx, &mut next, first, call, &text)?;
            update(&tx, &mut next)?;
            tx.commit()?;
            *flow = next;
            return Ok(true);
        }
        // A message sent now wakes the Lead, and the queued ones wait for its
        // wake, so they go with it in the order they came.
        crate::messages::release_held(&tx, task.id)?;
        let crew = crate::limits::effective_execution(&tx, task.id)?;
        let request = lead_request(
            &crew,
            flow,
            "Continue with the new user messages and saved work.",
        )?;
        let next_direct: Option<i64> = tx.query_row(
            "SELECT min(id) FROM user_messages WHERE task_id=?1 AND status='pending' AND held=0 AND to_attempt IS NOT NULL",
            [task.id],
            |r| r.get(0),
        )?;
        let last: i64 = tx.query_row(
            "SELECT max(id) FROM user_messages WHERE task_id=?1 AND status='pending' AND held=0 AND to_attempt IS NULL AND id<?2",
            params![task.id, next_direct.unwrap_or(i64::MAX)],
            |r| r.get(0),
        )?;
        let mut next = flow.clone();
        next.crew = crew.reference;
        // A resumed CLI already holds the Lead response. A new CLI receives it
        // through prompt::build's lead_response piece. New user messages have
        // their own delivery receipts; do not copy either back into instructions.
        next.feedback.clear();
        next.source = request.clone();
        next.orchestration_request = Some(request.clone());
        // Only a direct turn that Stop left unstarted is still saved here.
        next.direct = None;
        next.action = Action::Model { request };
        next.active = None;
        // Re-editing an older applied message must not hide newer unsent input.
        next.user_message = Some(flow.user_message.unwrap_or(0).max(last));
        // A reply to a team proposal that was not approved rejects it; the
        // Lead reads the reply, and Auto's Lead proposes again.
        let replied = next.team_proposal.is_some()
            && tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM user_messages WHERE task_id=?1 AND status='pending' AND held=0 AND substr(client_id,1,length(?2))!=?2)",
                rusqlite::params![task.id, super::auto_team::APPROVAL_RECEIPT],
                |r| r.get::<_, bool>(0),
            )?;
        if replied {
            if let Some(auto) = next.auto_team.as_mut().filter(|auto| !auto.approved) {
                auto.rejected = true;
            }
            store::audit(
                &tx,
                task.id,
                None,
                "team_proposal_rejected",
                &json!({"through": last}),
            )?;
        }
        tx.execute(
            "UPDATE user_messages SET status='applied' WHERE task_id=?1 AND status='pending' AND held=0 AND to_attempt IS NULL AND id<=?2",
            params![task.id, last],
        )?;
        next.awaiting_roles = false;
        if !roles_running {
            store::state(&tx, task.id, TaskState::Waiting)?;
        }
        update(&tx, &mut next)?;
        store::audit(
            &tx,
            task.id,
            None,
            "user_messages_applied",
            &json!({"through":last}),
        )?;
        tx.commit()?;
        *flow = next;
        Ok(true)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn answer_workflow(&mut self, task_id: i64, answer: &str) -> Result<()> {
        self.answer_workflow_at(task_id, None, answer)
    }
    pub fn answer_workflow_at(
        &mut self,
        task_id: i64,
        revision: Option<i64>,
        answer: &str,
    ) -> Result<()> {
        ensure!(!answer.trim().is_empty(), "Answer is empty");
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        writable(&tx, task_id)?;
        let mut flow = read(&tx, task_id)?.context("Task has no workflow")?;
        ensure!(
            revision.is_none_or(|r| r == flow.revision),
            "Question changed; reload before answering"
        );
        if crate::limits::read(&tx, task_id)?.is_some() {
            crate::limits::answer_text_in(&tx, task_id, flow.revision, answer)?;
        } else {
            ensure!(
                flow.active.is_none() && matches!(flow.action, Action::Ask { .. }),
                "Task is not awaiting an answer"
            );
            let crew = crate::limits::effective_execution(&tx, task_id)?;
            let request = lead_request(&crew, &flow, answer)?;
            flow.feedback = answer.into();
            flow.action = Action::Model { request };
            update(&tx, &mut flow)?;
        }
        tx.commit()?;
        Ok(())
    }
}

fn quit_calls(db: &Connection, task_id: i64) -> Result<Option<Vec<i64>>> {
    let state = store::task(db, task_id)?.state;
    if matches!(
        state,
        TaskState::Stopping | TaskState::Interrupted | TaskState::Completed
    ) || crate::quit_stop::recorded(db, task_id)?
    {
        return Ok(None);
    }
    Ok(Some(
        store::holders(db, task_id)?.iter().map(|a| a.id).collect(),
    ))
}
