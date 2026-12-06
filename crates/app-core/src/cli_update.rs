//! What a CLI update needs from the task store: whether any task still runs
//! that CLI, and a line in each task the update happened in the middle of.
use crate::model::{ProcessPhase, ProcessRecord};
use crate::store::Store;
use crate::timeline::{self, TimelineKind, TimelinePayload};
use anyhow::Result;

impl Store {
    /// Whether a CLI process of `provider` ("anthropic", "openai") is alive or
    /// about to start for any task. A finished call keeps its row with a
    /// stopped phase, so only the live phases count. Bremen replaces that
    /// CLI's copy only when none is.
    pub fn cli_running(&self, provider: &str) -> Result<bool> {
        let rows: Vec<(i64, String)> = self
            .db
            .prepare("SELECT attempt_id, data FROM processes")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        for (id, data) in rows {
            let process: ProcessRecord = crate::store::decode(data)?;
            if matches!(
                process.phase,
                ProcessPhase::NeverExecuted | ProcessPhase::GroupStopped
            ) {
                continue;
            }
            if self.attempt(id)?.assignment.model.provider == provider {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Record `text` in every task the update changes: not archived or in the
    /// Trash, with a team that uses `provider`, and already run with it, so
    /// its next call runs the new CLI.
    pub fn record_cli_update(&mut self, provider: &str, text: &str) -> Result<Vec<i64>> {
        let tx = self.db.transaction()?;
        let ids: Vec<i64> = tx
            .prepare(
                "SELECT t.id FROM tasks t \
                 WHERE t.id NOT IN (SELECT task_id FROM task_trash) \
                 AND t.id NOT IN (SELECT task_id FROM task_details WHERE archived=1) \
                 AND EXISTS (SELECT 1 FROM attempts a WHERE a.task_id=t.id \
                     AND json_extract(a.data,'$.assignment.model.provider')=?1) \
                 ORDER BY t.id",
            )?
            .query_map([provider], |r| r.get(0))?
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

#[cfg(test)]
mod tests {
    use crate::orchestration::tests::Fixture;
    use crate::timeline::TimelinePayload;
    use anyhow::Result;

    fn set_phase(f: &Fixture, attempt: i64, phase: &str) -> Result<()> {
        let process = serde_json::json!({"attempt_id": attempt, "phase": phase, "leader": null,
            "members": [], "exit_code": null, "exit_signal": null});
        f.store.db.execute(
            "INSERT INTO processes VALUES(?1,?2) ON CONFLICT(attempt_id) DO UPDATE SET data=excluded.data",
            rusqlite::params![attempt, process.to_string()],
        )?;
        Ok(())
    }

    // Found running a copied app: a finished call keeps its process row, and
    // no lease is held between calls, so neither may decide the update.
    #[test]
    fn a_finished_call_neither_blocks_the_update_nor_misses_its_line() -> Result<()> {
        let mut f = Fixture::try_new()?;
        let (lead, _) = f.finished_call()?;
        set_phase(&f, lead, "GroupStopped")?;
        assert!(
            !f.store.cli_running("fixture")?,
            "a stopped call is not running"
        );
        set_phase(&f, lead, "Running")?;
        assert!(f.store.cli_running("fixture")?);
        assert!(!f.store.cli_running("anthropic")?, "another CLI's process");
        set_phase(&f, lead, "GroupStopped")?;

        let task = f.flow.task_id;
        assert_eq!(
            f.store
                .record_cli_update("anthropic", "Updated Claude Code")?,
            Vec::<i64>::new()
        );
        assert_eq!(
            f.store
                .record_cli_update("fixture", "Updated Fixture 1 → 2")?,
            vec![task]
        );
        let page = f.store.timeline(task, None, 200)?;
        let line = page
            .entries
            .iter()
            .rev()
            .find(|e| matches!(e.payload, Some(TimelinePayload::CliUpdated)))
            .expect("the line");
        assert_eq!(line.text, "Updated Fixture 1 → 2");

        f.store.set_task_archived(task, true)?;
        assert!(
            f.store
                .record_cli_update("fixture", "Updated again")?
                .is_empty(),
            "archived tasks are left alone"
        );
        Ok(())
    }
}
