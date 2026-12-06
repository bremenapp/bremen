//! What a CLI update needs from the task store: whether any task still runs
//! that CLI, and a line in each task the update happened in the middle of.
use crate::store::Store;
use crate::timeline::{self, TimelineKind, TimelinePayload};
use anyhow::Result;

impl Store {
    /// Whether a CLI process of `provider` ("claude", "codex") is alive for any
    /// task. Bremen replaces that CLI's copy only when none is.
    pub fn cli_running(&self, provider: &str) -> Result<bool> {
        let ids: Vec<i64> = self
            .db
            .prepare("SELECT attempt_id FROM processes")?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        for id in ids {
            if self.attempt(id)?.assignment.model.provider == provider {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Record `text` in every task that holds its workspace between calls and
    /// whose team uses `provider`: the tasks whose next call runs the new CLI.
    pub fn record_cli_update(&mut self, provider: &str, text: &str) -> Result<Vec<i64>> {
        let tx = self.db.transaction()?;
        let ids: Vec<i64> = tx
            .prepare("SELECT task_id FROM leases ORDER BY task_id")?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let mut recorded = Vec::new();
        for id in ids {
            if crate::store::task(&tx, id)?.crew.is_none() {
                continue;
            }
            let crew = crate::limits::effective_execution(&tx, id)?;
            if !crew
                .config
                .selected_models()?
                .iter()
                .any(|model| model.provider == provider)
            {
                continue;
            }
            let mut entry = timeline::entry(TimelineKind::Task, text.to_owned());
            entry.payload = Some(TimelinePayload::CliUpdated);
            timeline::append(&tx, id, entry)?;
            recorded.push(id);
        }
        tx.commit()?;
        Ok(recorded)
    }
}
