//! Storage for local command rows that older builds left behind.
//!
//! Current builds never admit a local command. Startup recovery reads a
//! leftover row, saves its process record while the supervisor stops the
//! group, requests its stop and finishes it. A finish with confirmed cleanup
//! rescans the workspace before it releases the command's workspace lease.
use crate::store;
use crate::store::Store;
use crate::{
    CommandRun, Outcome, ProcessOwner, ProcessPhase, ProcessRecord, StopEvidence, TaskState,
};
use anyhow::{ensure, Context, Result};
use rusqlite::{params, Connection, TransactionBehavior};

#[cfg(all(test, target_os = "macos"))]
pub(crate) mod tests;

#[cfg(target_os = "macos")]
fn observe_command_workspace(
    db: &Connection,
    id: i64,
    ready: impl FnOnce(&CommandRun) -> Result<()>,
) -> Result<crate::workspace_observation::WorkspaceObservation> {
    let tx = db.unchecked_transaction()?;
    let value = run(&tx, id)?;
    owns(&tx, &value)?;
    ready(&value)?;
    let task = store::task(&tx, value.task_id)?;
    #[cfg(test)]
    tests::during_scan(id);
    let observed = crate::workspace_observation::WorkspaceObservation::read(&tx, &task)?;
    tx.commit()?;
    #[cfg(test)]
    tests::after_scan(id);
    Ok(observed)
}

#[cfg(target_os = "macos")]
fn ready_to_finish(value: &CommandRun) -> Result<()> {
    ensure!(
        value.process.as_ref().is_none_or(|p| matches!(
            p.phase,
            ProcessPhase::NeverExecuted | ProcessPhase::GroupStopped
        )),
        "command process cleanup has not been recorded"
    );
    Ok(())
}

pub(crate) fn run(db: &Connection, id: i64) -> Result<CommandRun> {
    store::decode(db.query_row("SELECT data FROM commands WHERE id=?1", [id], |r| r.get(0))?)
}

fn save(db: &Connection, value: &CommandRun) -> Result<()> {
    db.execute(
        "UPDATE commands SET data=?2 WHERE id=?1",
        params![value.id, store::encode(value)?],
    )?;
    Ok(())
}

pub(crate) fn owns(db: &Connection, value: &CommandRun) -> Result<()> {
    let owner: i64 = db.query_row(
        "SELECT command_id FROM command_leases WHERE task_id=?1",
        [value.task_id],
        |r| r.get(0),
    )?;
    ensure!(owner == value.id, "command does not own this workspace");
    Ok(())
}

pub(crate) fn stop_command(db: &rusqlite::Connection, id: i64, outcome: Outcome) -> Result<()> {
    let mut value = run(db, id)?;
    owns(db, &value)?;
    if value.stop_requested != Some(Outcome::Cancelled) {
        value.stop_requested = Some(outcome);
    }
    if value.ended_ms.is_some() && outcome == Outcome::Cancelled {
        value.outcome = Some(Outcome::Cancelled);
    }
    save(db, &value)?;
    {
        store::state(
            db,
            value.task_id,
            if value.ended_ms.is_some() {
                TaskState::Blocked
            } else {
                TaskState::Stopping
            },
        )?;
    }
    store::audit(
        db,
        value.task_id,
        None,
        "command_stop_requested",
        &(id, value.stop_requested),
    )?;
    Ok(())
}

impl Store {
    pub fn command(&self, id: i64) -> Result<CommandRun> {
        run(&self.db, id)
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn save_command_process(&mut self, process: &ProcessRecord) -> Result<()> {
        let ProcessOwner::Command { command_id } = process.owner else {
            anyhow::bail!("expected a command process");
        };
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut value = run(&tx, command_id)?;
        owns(&tx, &value)?;
        let old = value
            .process
            .as_ref()
            .context("command process was not prepared")?;
        ensure!(
            old.leader.is_none() || old.leader == process.leader,
            "process identity cannot change"
        );
        if old.phase != process.phase {
            store::audit(
                &tx,
                value.task_id,
                None,
                "command_process_transition",
                process,
            )?;
        }
        value.process = Some(process.clone());
        save(&tx, &value)?;
        tx.commit()?;
        Ok(())
    }

    /// Persist cancellation before the execution layer signals the owned group.
    pub(crate) fn request_command_stop(&mut self, id: i64, outcome: Outcome) -> Result<()> {
        ensure!(
            matches!(outcome, Outcome::Cancelled | Outcome::Failed),
            "invalid command stop outcome"
        );
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        stop_command(&tx, id, outcome)?;
        tx.commit()?;
        Ok(())
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn finish_command(
        &mut self,
        id: i64,
        outcome: Outcome,
        stop: StopEvidence,
    ) -> Result<CommandRun> {
        let observed = stop
            .confirmed()
            .then(|| observe_command_workspace(&self.db, id, ready_to_finish))
            .transpose()?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut value = run(&tx, id)?;
        owns(&tx, &value)?;
        let task = store::task(&tx, value.task_id)?;
        value.ended_ms.get_or_insert(store::now()?);
        value.outcome = Some(value.stop_requested.or(value.outcome).unwrap_or(outcome));
        value.stop = Some(stop);
        if let Some(observed) = observed {
            ready_to_finish(&value)?;
            observed.validate(&tx, &task)?;
            let revision = observed.revision;
            let previous =
                store::latest_checkpoint(&tx, task.id)?.context("missing task checkpoint")?;
            if previous.workspace_revision != revision {
                store::save_checkpoint_record(
                    &tx,
                    &task,
                    None,
                    previous.progress,
                    revision.clone(),
                )?;
            }
            value.final_revision = Some(revision);
            tx.execute("DELETE FROM command_leases WHERE command_id=?1", [id])?;
            store::state(
                &tx,
                task.id,
                if value.outcome == Some(Outcome::Cancelled) {
                    TaskState::Interrupted
                } else {
                    TaskState::Waiting
                },
            )?;
        } else {
            store::state(&tx, task.id, TaskState::Blocked)?;
        }
        save(&tx, &value)?;
        store::audit(&tx, task.id, None, "command_ended", &value)?;
        tx.commit()?;
        Ok(value)
    }
}
