//! Tasks that Bremen's quit stopped, as opposed to the user's Stop. The quit,
//! or a crash found at the next launch, records when it happened and which
//! calls were working. Such a task is the user's turn: it shows the Resume
//! card, whose Resume starts the stopped role calls again with the same
//! instructions and continues the Lead if its turn was cut. Hand back to Lead
//! resumes the Lead alone. A Stop the user gave before the quit stays a quiet
//! stop and gets no record. The quit saves the record before it wakes the
//! workers, whose own stop would otherwise look like the user's. When the
//! database is too busy for that, the quit holds the record in memory and the
//! first stop saved for the task saves it too. The record goes when the task
//! leaves its stopped state, completes, or the user stops it.
use crate::orchestration::{ModelRequest, QueuedCall, Workflow};
use crate::store::{self, Store};
use crate::{CrewRevision, RunningRole, TaskState};
use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use std::sync::{Mutex, MutexGuard, PoisonError};

/// What Bremen's quit stopped in one task.
#[derive(Clone, Debug, Serialize)]
pub struct QuitStop {
    /// When Bremen closed. For a crash, the last activity Bremen saved.
    pub at_ms: i64,
    /// The Lead's turn was under way, or nothing but the Lead was working.
    pub lead: bool,
    /// The role calls that were working, oldest first.
    pub roles: Vec<RunningRole>,
}

pub(crate) fn install(db: &Connection) -> Result<()> {
    db.execute_batch("CREATE TABLE IF NOT EXISTS task_quit_stops(task_id INTEGER PRIMARY KEY REFERENCES tasks(id) ON DELETE CASCADE,at_ms INTEGER NOT NULL,attempts TEXT NOT NULL);")?;
    Ok(())
}

/// Save that the quit stopped `attempts`; none means only the Lead was
/// starting.
pub(crate) fn record(db: &Connection, task_id: i64, at_ms: i64, attempts: &[i64]) -> Result<()> {
    db.execute(
        "INSERT INTO task_quit_stops(task_id,at_ms,attempts) VALUES(?1,?2,?3) ON CONFLICT(task_id) DO UPDATE SET at_ms=excluded.at_ms,attempts=excluded.attempts",
        params![task_id, at_ms, store::encode(&attempts)?],
    )?;
    Ok(())
}

pub(crate) fn forget(db: &Connection, task_id: i64) -> Result<()> {
    db.execute("DELETE FROM task_quit_stops WHERE task_id=?1", [task_id])?;
    Ok(())
}

/// A task leaving its stopped state is no longer stopped by the quit, nor is
/// one that completed while the quit was stopping it.
pub(crate) fn forget_on_state(db: &Connection, task_id: i64, next: TaskState) -> Result<()> {
    if next == TaskState::Completed {
        forget(db, task_id)?;
    } else if next != TaskState::Interrupted {
        db.execute(
            "DELETE FROM task_quit_stops WHERE task_id=?1 AND (SELECT state FROM tasks WHERE id=?1)=?2",
            params![task_id, store::encode(&TaskState::Interrupted)?],
        )?;
    }
    Ok(())
}

/// A quit Bremen could not save before it woke the workers: the database
/// file, the task, when, and which calls were working.
struct Held {
    database: String,
    task_id: i64,
    at_ms: i64,
    attempts: Vec<i64>,
}
static HELD: Mutex<Vec<Held>> = Mutex::new(Vec::new());

/// The quit uses this while it stops; a panic elsewhere must not keep it from
/// saving what it stopped.
#[expect(
    clippy::disallowed_methods,
    reason = "The quit must still reach its held records after a panic."
)]
fn held() -> MutexGuard<'static, Vec<Held>> {
    HELD.lock().unwrap_or_else(PoisonError::into_inner)
}

fn database(db: &Connection) -> String {
    db.path().unwrap_or_default().to_owned()
}

/// Keep the quit's record of `task_id` until a stop saved for it saves it.
pub(crate) fn hold(db: &Connection, task_id: i64, at_ms: i64, attempts: Vec<i64>) {
    held().push(Held {
        database: database(db),
        task_id,
        at_ms,
        attempts,
    });
}

/// Save the quit's held record of `task_id` with a stop being saved in `db`,
/// so the stop never reads as the user's.
pub(crate) fn save_held(db: &Connection, task_id: i64) -> Result<()> {
    let name = database(db);
    let quit = held()
        .iter()
        .find(|h| h.task_id == task_id && h.database == name)
        .map(|h| (h.at_ms, h.attempts.clone()));
    if let Some((at_ms, attempts)) = quit {
        if !recorded(db, task_id)? {
            record(db, task_id, at_ms, &attempts)?;
        }
    }
    Ok(())
}

/// Drop what the quit held for `db` once it has stopped.
pub(crate) fn release(db: &Connection) {
    let name = database(db);
    held().retain(|h| h.database != name);
}

/// Whether Bremen's quit stopped the task and it has not been resumed.
pub(crate) fn recorded(db: &Connection, task_id: i64) -> Result<bool> {
    Ok(read(db, task_id)?.is_some())
}

fn read(db: &Connection, task_id: i64) -> Result<Option<(i64, Vec<i64>)>> {
    db.query_row(
        "SELECT at_ms,attempts FROM task_quit_stops WHERE task_id=?1",
        [task_id],
        |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)),
    )
    .optional()?
    .map(|(at, attempts)| Ok((at, store::decode(attempts)?)))
    .transpose()
}

/// The role calls to start again on Resume, as work queued behind the
/// writer, and whether the Lead's turn was cut. The roles' current settings
/// in this task apply, as for any new call.
pub(crate) fn restarts(
    db: &Connection,
    crew: &CrewRevision,
    flow: &Workflow,
) -> Result<Option<(Vec<QueuedCall>, bool)>> {
    let Some((_, attempts)) = read(db, flow.task_id)? else {
        return Ok(None);
    };
    let mut lead = attempts.is_empty();
    let mut calls = Vec::new();
    for id in attempts {
        let attempt = store::attempt(db, id)?;
        if attempt.is_lead() {
            lead = true;
            continue;
        }
        let (Some(parent), Some(call)) = (
            attempt.parent_attempt,
            flow.calls.iter().find(|call| call.attempt_id == id),
        ) else {
            continue;
        };
        if call.question_for.is_some() {
            continue;
        }
        let mut request = ModelRequest::configured(
            crew,
            &call.role,
            None,
            call.instructions.clone(),
            "Bremen closed while this call was working; the user resumed it".into(),
        )?;
        request.purpose = call.purpose;
        calls.push(QueuedCall {
            request,
            parent,
            previous: Some(id),
        });
    }
    Ok(Some((calls, lead)))
}

impl Store {
    /// What Bremen's quit stopped, while the task is still stopped by it.
    pub fn quit_stop(&self, task_id: i64) -> Result<Option<QuitStop>> {
        if store::task(&self.db, task_id)?.state != TaskState::Interrupted {
            return Ok(None);
        }
        let Some((at_ms, attempts)) = read(&self.db, task_id)? else {
            return Ok(None);
        };
        let mut stop = QuitStop {
            at_ms,
            lead: attempts.is_empty(),
            roles: Vec::new(),
        };
        for id in attempts {
            let attempt = store::attempt(&self.db, id)?;
            if attempt.is_lead() {
                stop.lead = true;
            } else if attempt.question_for.is_none() {
                stop.roles.push(RunningRole {
                    attempt_id: id,
                    role: self.task_role_identity(task_id, &attempt.assignment.role)?,
                    started_ms: attempt.started_ms,
                });
            }
        }
        Ok(Some(stop))
    }
}
