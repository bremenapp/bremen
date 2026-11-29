//! Startup recovery for local command rows that older builds left behind.
//!
//! Current builds never start a local command, but an older build could have
//! died while one ran. `recover` stops that row's owned process group, settles
//! the row without replaying the command or accepting it as a passing check,
//! and keeps its retained output. A process-group exit cannot prove external
//! cleanup, so that evidence still comes from the caller.
use crate::supervisor;
use crate::{CommandRun, CommandStop, Outcome, ProcessPhase, StopEvidence, StopScope, Store};
use anyhow::Result;

fn proof(id: i64, owned: bool, finished: bool, external: CommandStop) -> StopEvidence {
    let described = external.command_id == Some(id) && !external.detail.trim().is_empty();
    StopEvidence {
        scope: if described {
            external.scope
        } else {
            StopScope::AllWriters
        },
        provider_finished: finished,
        owned_processes_stopped: owned,
        external_writers_stopped: described && external.external_writers_stopped,
        detail: format!(
            "local command {id}: terminal={finished}, group stopped={owned}; cleanup evidence: {}",
            if described {
                &external.detail
            } else {
                "unconfirmed"
            }
        ),
        confirmed_by: external.confirmed_by.filter(|_| described),
    }
}

/// Reconcile an abandoned command without replaying it or accepting it as a
/// passing check. Retained output survives; lost pipe data stays incomplete.
pub(crate) fn recover(store: &mut Store, id: i64, external: CommandStop) -> Result<CommandRun> {
    let (_claim, owned) = supervisor::recover_command_group(store, id)?;
    let value = store.command(id)?;
    let never_executed = value
        .process
        .as_ref()
        .is_none_or(|p| p.phase == ProcessPhase::NeverExecuted);
    let stop = if never_executed {
        StopEvidence {
            scope: StopScope::AllWriters,
            provider_finished: true,
            owned_processes_stopped: true,
            external_writers_stopped: true,
            detail: "command launch never passed the exec gate".into(),
            confirmed_by: None,
        }
    } else {
        proof(id, owned, owned, external)
    };
    store.finish_command(id, Outcome::Failed, stop)
}
