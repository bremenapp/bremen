//! Usage-report reads and transactional display invalidation. Revisions never
//! grant execution authority; admission always reads the original records.
//! Task time is the union of call intervals, so overlapping roles and idle gaps add
//! nothing. Tokens are reported input plus output; cache and reasoning counts are
//! not added again.
use crate::store;
use crate::{
    Attempt, AttemptReport, CallSubtotal, ProcessPhase, ProcessRecord, PromptInput,
    ProviderTokenSubtotal, StopEvidence, Store, TaskReport, TaskSummary, TokenSubtotal, Usage,
};
use anyhow::{Context, Result};
use rusqlite::Connection;
use serde::de::DeserializeOwned;
use std::collections::BTreeMap;

pub(crate) fn install(db: &Connection) -> Result<()> {
    db.execute_batch("CREATE TABLE task_report_revisions(task_id INTEGER PRIMARY KEY REFERENCES tasks(id) ON DELETE CASCADE,revision INTEGER NOT NULL);")?;
    // Keep invalidation in the same transaction as every contributing record,
    // including writes from other connections and removal during cleanup.
    for (table, owner, update) in [
        ("tasks", "row.id", "old.request IS NOT new.request OR old.workspace IS NOT new.workspace OR old.state IS NOT new.state"),
        ("task_account_labels", "row.task_id", "old.provider IS NOT new.provider OR old.account IS NOT new.account OR old.product IS NOT new.product OR old.label IS NOT new.label"),
        ("task_teams", "row.task_id", "old.team_id IS NOT new.team_id OR old.revision IS NOT new.revision"),
        ("attempts", "row.task_id", "old.task_id IS NOT new.task_id OR old.data IS NOT new.data"),
        ("usage", "(SELECT task_id FROM attempts WHERE id=row.attempt_id)", "old.data IS NOT new.data"),
        ("speed_observations", "(SELECT task_id FROM attempts WHERE id=row.attempt_id)", "old.data IS NOT new.data"),
        ("prompt_inputs", "(SELECT task_id FROM attempts WHERE id=row.attempt_id)", "old.data IS NOT new.data"),
        ("provider_states", "(SELECT task_id FROM attempts WHERE id=row.attempt_id)", "CASE WHEN json_valid(old.data) AND json_valid(new.data) THEN json_extract(old.data,'$.turns_started','$.protocol_failed') IS NOT json_extract(new.data,'$.turns_started','$.protocol_failed') ELSE old.data IS NOT new.data END"),
        ("processes", "(SELECT task_id FROM attempts WHERE id=row.attempt_id)", "CASE WHEN json_valid(old.data) AND json_valid(new.data) THEN json_extract(old.data,'$.phase') IS NOT json_extract(new.data,'$.phase') ELSE old.data IS NOT new.data END"),
    ] {
        for (operation, row) in [("INSERT", "new"), ("UPDATE", "new"), ("DELETE", "old")] {
            if table == "tasks" && operation == "DELETE" { continue; }
            let old_owner = owner.replace("row.", "old.");
            let owner = owner.replace("row.", &format!("{row}."));
            let condition = if operation == "UPDATE" {
                format!(" WHEN ({update}) OR {old_owner} IS NOT {owner}")
            } else { String::new() };
            let previous = if operation == "UPDATE" {
                format!("INSERT INTO task_report_revisions(task_id,revision) SELECT {old_owner},1 WHERE {old_owner} IS NOT NULL AND {old_owner} IS NOT {owner} ON CONFLICT(task_id) DO UPDATE SET revision=revision+1;")
            } else { String::new() };
            db.execute_batch(&format!("CREATE TRIGGER report_{table}_{operation} AFTER {operation} ON {table}{condition} BEGIN
                INSERT INTO task_report_revisions(task_id,revision) SELECT {owner},1 WHERE {owner} IS NOT NULL
                ON CONFLICT(task_id) DO UPDATE SET revision=revision+1;
                {previous}
                END;"))?;
        }
    }
    Ok(())
}

impl Store {
    pub fn report(&self, id: i64) -> Result<TaskReport> {
        let tx = self.db.unchecked_transaction()?;
        read(&tx, id)
    }

    /// Read the revision and optional report from one committed snapshot.
    /// A matching revision omits only the report; it never validates an action.
    pub fn report_update(&self, id: i64, known: Option<i64>) -> Result<(i64, Option<TaskReport>)> {
        let tx = self.db.unchecked_transaction()?;
        crate::trash::ensure_active(&tx, id)?;
        let revision: i64 = tx.query_row("SELECT coalesce(r.revision,0) FROM tasks t LEFT JOIN task_report_revisions r ON r.task_id=t.id WHERE t.id=?1", [id], |row| row.get(0))?;
        let report = if known == Some(revision) {
            None
        } else {
            Some(read(&tx, id)?)
        };
        Ok((revision, report))
    }
}

fn records<T: DeserializeOwned>(
    db: &Connection,
    sql: &str,
    id: i64,
) -> Result<BTreeMap<i64, Vec<T>>> {
    let mut query = db.prepare(sql)?;
    let rows = query.query_map([id], |row| {
        Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
    })?;
    let mut records: BTreeMap<i64, Vec<T>> = BTreeMap::new();
    for row in rows {
        let (id, raw) = row?;
        records.entry(id).or_default().push(store::decode(raw)?);
    }
    Ok(records)
}

fn read(tx: &Connection, id: i64) -> Result<TaskReport> {
    let mut query = tx.prepare(
        "SELECT a.data,s.data,p.data FROM attempts a
         LEFT JOIN provider_states s ON s.attempt_id=a.id
         LEFT JOIN processes p ON p.attempt_id=a.id
         WHERE a.task_id=?1 ORDER BY a.id",
    )?;
    let raw = query
        .query_map([id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Option<String>>(1)?,
                r.get::<_, Option<String>>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut speeds = records::<crate::SpeedObservation>(tx,
        "SELECT s.attempt_id,s.data FROM speed_observations s JOIN attempts a ON a.id=s.attempt_id WHERE a.task_id=?1 ORDER BY s.attempt_id,s.rowid", id)?;
    let mut meters = records::<Usage>(tx,
        "SELECT u.attempt_id,u.data FROM usage u JOIN attempts a ON a.id=u.attempt_id WHERE a.task_id=?1 ORDER BY u.attempt_id,u.meter", id)?;
    let mut inputs = records::<PromptInput>(tx,
        "SELECT i.attempt_id,i.data FROM prompt_inputs i JOIN attempts a ON a.id=i.attempt_id WHERE a.task_id=?1 ORDER BY i.attempt_id,i.turn", id)?;
    let mut attempts = Vec::with_capacity(raw.len());
    let mut providers = std::collections::BTreeMap::new();
    let mut calls = CallSubtotal::default();
    for (data, provider_state, process) in raw {
        let attempt: Attempt = store::decode(data)?;
        // All three adapters persist these fields. Read only explicit
        // counter evidence so missing historical fields remain unknown.
        #[derive(serde::Deserialize)]
        struct Submissions {
            turns_started: Option<u64>,
            protocol_failed: Option<bool>,
        }
        let saved: Option<Submissions> = provider_state.map(store::decode).transpose()?;
        let process: Option<ProcessRecord> = process.map(store::decode).transpose()?;
        let speed_observations = speeds.remove(&attempt.id).unwrap_or_default();
        let submitted_turns = if process
            .as_ref()
            .is_some_and(|p| p.phase == ProcessPhase::NeverExecuted)
        {
            Some(0)
        } else {
            // A failed wire submission can leave an incremented counter.
            // Without a clean protocol state, its delivery is uncertain.
            saved
                .filter(|s| s.protocol_failed == Some(false))
                .and_then(|s| s.turns_started)
        };
        let tokens = providers
            .entry(attempt.assignment.model.provider.clone())
            .or_insert(TokenSubtotal {
                input_tokens: None,
                output_tokens: None,
                incomplete: false,
            });
        let usage = meters.remove(&attempt.id).unwrap_or_default();
        tokens.incomplete |= tokens_incomplete(&attempt, &usage);
        for item in &usage {
            for (total, value) in [
                (&mut tokens.input_tokens, item.input_tokens),
                (&mut tokens.output_tokens, item.output_tokens),
            ] {
                if let Some(n) = value {
                    *total = Some(
                        total
                            .unwrap_or(0)
                            .checked_add(n)
                            .context("token total overflow")?,
                    );
                }
            }
        }
        let inputs = inputs.remove(&attempt.id).unwrap_or_default();
        // Inputs are saved after the provider accepts a turn and the counter
        // rises before it, so only an attempt with none at all is unmeasured.
        if inputs.is_empty() && submitted_turns != Some(0) {
            calls.incomplete = true;
        }
        for input in &inputs {
            *if input.lead {
                &mut calls.lead
            } else {
                &mut calls.worker
            } += 1;
            calls.repairs += input.decision_repair as u64;
            calls.resumed += input.resumed as u64;
        }
        attempts.push(AttemptReport {
            speed_observations,
            inputs,
            attempt,
            usage,
            submitted_turns,
        });
    }
    let summary = summary(&attempts, &providers, store::now()?)?;
    Ok(TaskReport {
        totals: summary,
        external_service_costs_included: false,
        account_labels: crate::accounts::task_labels(tx, id)?,
        task: store::task(tx, id)?,
        attempts,
        tokens: providers
            .into_iter()
            .map(|(provider, tokens)| ProviderTokenSubtotal { provider, tokens })
            .collect(),
        calls,
    })
}

/// An attempt's reported tokens are a lower bound until it has ended with a
/// confirmed stop and every meter is final with both counts. The task total
/// and the record book on Teams use this one rule.
pub(crate) fn tokens_incomplete(attempt: &Attempt, meters: &[Usage]) -> bool {
    attempt.ended_ms.is_none()
        || !attempt.stop.as_ref().is_some_and(StopEvidence::confirmed)
        || meters.is_empty()
        || meters
            .iter()
            .any(|m| !m.is_final || m.input_tokens.is_none() || m.output_tokens.is_none())
}

fn summary(
    attempts: &[AttemptReport],
    tokens: &BTreeMap<String, TokenSubtotal>,
    now: i64,
) -> Result<TaskSummary> {
    let mut intervals = attempts
        .iter()
        .map(|a| (a.attempt.started_ms, a.attempt.ended_ms.unwrap_or(now)))
        .collect::<Vec<_>>();
    intervals.sort_unstable();
    let mut active_ms = 0_u64;
    let mut end = i64::MIN;
    for (start, stop) in intervals {
        active_ms = active_ms
            .checked_add(stop.saturating_sub(start.max(end)).max(0) as u64)
            .context("Task duration overflow")?;
        end = end.max(stop);
    }
    let mut total_tokens: Option<u64> = None;
    let mut tokens_incomplete = false;
    for subtotal in tokens.values() {
        tokens_incomplete |= subtotal.incomplete;
        for value in [subtotal.input_tokens, subtotal.output_tokens]
            .into_iter()
            .flatten()
        {
            let value = u64::try_from(value).context("Task token counts cannot be negative")?;
            total_tokens = Some(
                total_tokens
                    .unwrap_or(0)
                    .checked_add(value)
                    .context("Task token total overflow")?,
            );
        }
    }
    let running = attempts.iter().any(|a| a.attempt.ended_ms.is_none());
    Ok(TaskSummary {
        active_ms,
        measured_ms: if running {
            now
        } else {
            attempts
                .iter()
                .filter_map(|a| a.attempt.ended_ms)
                .max()
                .unwrap_or(0)
        },
        running,
        total_tokens,
        tokens_incomplete,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::params;
    use serde_json::json;

    #[test]
    #[cfg(target_os = "macos")]
    fn total_work_time_includes_followups_without_idle_gaps_or_overlapping_roles() -> Result<()> {
        let p = crate::supervisor::tests::Project::new();
        let mut lead = p.store.report(p.task.id)?.attempts.remove(0);
        lead.attempt.started_ms = 1_000;
        lead.attempt.ended_ms = Some(5_000);
        let mut child = lead.clone();
        child.attempt.started_ms = 2_000;
        child.attempt.ended_ms = Some(4_000);
        let mut followup = lead.clone();
        followup.attempt.started_ms = 10_000;
        followup.attempt.ended_ms = Some(12_000);
        let totals = summary(&[lead, child, followup], &BTreeMap::new(), 20_000)?;
        assert_eq!(totals.active_ms, 6_000);
        assert!(!totals.running);
        assert_eq!(totals.measured_ms, 12_000);
        Ok(())
    }

    #[test]
    fn report_revisions_follow_committed_facts_across_connections() -> Result<()> {
        let root = tempfile::tempdir()?;
        let workspace = root.path().join("workspace");
        std::fs::create_dir(&workspace)?;
        let mut store = Store::open(&root.path().join("tasks.sqlite"))?;
        let task = store.create_task("usage report", &workspace)?;
        let other = store.create_task("another task", &workspace)?;
        let mut writer = Connection::open(&store.path)?;
        writer.pragma_update(None, "foreign_keys", true)?;
        let (revision, initial) = store.report_update(task.id, None)?;
        assert!(initial.unwrap().attempts.is_empty());
        assert!(store.report_update(task.id, Some(revision))?.1.is_none());
        writer.execute(
            "UPDATE tasks SET request='other changed' WHERE id=?1",
            [other.id],
        )?;
        writer.execute(
            "UPDATE tasks SET initial_delivery='null' WHERE id=?1",
            [task.id],
        )?;
        assert_eq!(store.report_update(task.id, Some(revision))?.0, revision);
        // Rolled-back writes must not invalidate a displayed report.
        let tx = writer.transaction()?;
        tx.execute(
            "UPDATE tasks SET request='rolled back' WHERE id=?1",
            [task.id],
        )?;
        assert!(store.report_update(task.id, Some(revision))?.1.is_none());
        tx.rollback()?;
        assert!(store.report_update(task.id, Some(revision))?.1.is_none());
        writer.execute("UPDATE tasks SET request='updated' WHERE id=?1", [task.id])?;
        let (mut revision, updated) = store.report_update(task.id, Some(revision))?;
        assert_eq!(updated.unwrap().task.request, "updated");
        let raw = json!({"id":1,"task_id":task.id,"assignment":{"model":{"provider":"fixture","account":"fixture","product":"subscription","model":"model"},"role":"implementation","billing":"Subscription","writes_workspace":true},"started_ms":1,"last_seq":0,"reason":"fixture"});
        writer.execute(
            "INSERT INTO attempts(id,task_id,data) VALUES(1,?1,?2)",
            params![task.id, raw.to_string()],
        )?;
        let (next, updated) = store.report_update(task.id, Some(revision))?;
        let report = updated.unwrap();
        assert_eq!(report.attempts[0].submitted_turns, None);
        assert!(report.calls.incomplete);
        revision = next;
        writer.execute(
            "INSERT INTO provider_states VALUES(1,?1)",
            [json!({"turns_started":1,"protocol_failed":false,"quota":0}).to_string()],
        )?;
        let (next, updated) = store.report_update(task.id, Some(revision))?;
        assert_eq!(updated.unwrap().attempts[0].submitted_turns, Some(1));
        revision = next;
        writer.execute(
            "UPDATE provider_states SET data=json_set(data,'$.quota',50) WHERE attempt_id=1",
            [],
        )?;
        assert!(store.report_update(task.id, Some(revision))?.1.is_none());
        writer.execute("UPDATE provider_states SET data=json_set(data,'$.protocol_failed',json('true')) WHERE attempt_id=1", [])?;
        let (next, updated) = store.report_update(task.id, Some(revision))?;
        assert_eq!(updated.unwrap().attempts[0].submitted_turns, None);
        revision = next;
        writer.execute(
            "INSERT INTO processes VALUES(1,?1)",
            [json!({"attempt_id":1,"phase":"NeverExecuted","members":[]}).to_string()],
        )?;
        let (next, updated) = store.report_update(task.id, Some(revision))?;
        let report = updated.unwrap();
        assert_eq!(report.attempts[0].submitted_turns, Some(0));
        assert!(!report.calls.incomplete);
        revision = next;
        writer.execute(
            "UPDATE processes SET data=json_set(data,'$.phase','Running')",
            [],
        )?;
        let (next, updated) = store.report_update(task.id, Some(revision))?;
        assert_eq!(updated.unwrap().attempts[0].submitted_turns, None);
        revision = next;
        let usage = json!({"meter":"turn","model":"model","input_tokens":10,"output_tokens":null,"is_final":false});
        writer.execute("INSERT INTO usage VALUES(1,'turn',?1)", [usage.to_string()])?;
        let (next, updated) = store.report_update(task.id, Some(revision))?;
        let report = updated.unwrap();
        assert_eq!(report.tokens[0].tokens.input_tokens, Some(10));
        assert!(report.tokens[0].tokens.incomplete);
        assert_eq!(report.totals.total_tokens, Some(10));
        assert!(report.totals.tokens_incomplete);
        revision = next;
        writer.execute("UPDATE usage SET data=json_set(data,'$.input_tokens',20,'$.output_tokens',2,'$.is_final',json('true'))", [])?;
        let (next, updated) = store.report_update(task.id, Some(revision))?;
        assert_eq!(updated.unwrap().tokens[0].tokens.input_tokens, Some(20));
        revision = next;
        writer.execute(
            "INSERT INTO speed_observations VALUES(1,'speed',?1)",
            [json!({"source_id":"speed","applied":"standard"}).to_string()],
        )?;
        let (next, updated) = store.report_update(task.id, Some(revision))?;
        assert_eq!(updated.unwrap().attempts[0].speed_observations.len(), 1);
        revision = next;
        let input = json!({"turn":1,"shape":"full","total_bytes":12,"pieces":{"rules":5},"resumed":false,"lead":true,"purpose":"work","decision_repair":false});
        writer.execute(
            "INSERT INTO prompt_inputs VALUES(1,1,?1)",
            [input.to_string()],
        )?;
        let (next, updated) = store.report_update(task.id, Some(revision))?;
        let report = updated.unwrap();
        assert_eq!(report.attempts[0].inputs[0].total_bytes, 12);
        assert_eq!(
            report.calls,
            CallSubtotal {
                lead: 1,
                ..Default::default()
            }
        );
        revision = next;
        let repair = json!({"turn":2,"shape":"delta","total_bytes":8,"pieces":{},"resumed":true,"lead":false,"purpose":"work","decision_repair":true});
        writer.execute(
            "INSERT INTO prompt_inputs VALUES(1,2,?1)",
            [repair.to_string()],
        )?;
        let (next, updated) = store.report_update(task.id, Some(revision))?;
        assert_eq!(
            updated.unwrap().calls,
            CallSubtotal {
                lead: 1,
                worker: 1,
                repairs: 1,
                resumed: 1,
                incomplete: false
            }
        );
        revision = next;
        writer.execute_batch("DELETE FROM speed_observations; DELETE FROM usage; DELETE FROM prompt_inputs; DELETE FROM provider_states; DELETE FROM processes; DELETE FROM attempts;")?;
        let (_, updated) = store.report_update(task.id, Some(revision))?;
        assert!(updated.unwrap().attempts.is_empty());
        // Revision rows cannot keep purged tasks alive or survive ID deletion.
        writer.execute("INSERT INTO tasks(id,request,workspace,state) VALUES(999,'purge fixture','/tmp','\"Ready\"')", [])?;
        writer.execute("DELETE FROM tasks WHERE id=999", [])?;
        let orphaned: i64 = writer.query_row(
            "SELECT count(*) FROM task_report_revisions WHERE task_id=999",
            [],
            |row| row.get(0),
        )?;
        assert_eq!(orphaned, 0);
        assert!(store.report_update(i64::MAX, Some(0)).is_err());
        Ok(())
    }

    #[test]
    fn reports_track_pinned_account_names_without_rewriting_them_on_rename() -> Result<()> {
        let root = tempfile::tempdir()?;
        let workspace = root.path().join("workspace");
        std::fs::create_dir(&workspace)?;
        let mut store = Store::open(&root.path().join("tasks.sqlite"))?;
        let task = store.create_task("account report", &workspace)?;
        let writer = Connection::open(&store.path)?;
        let (revision, _) = store.report_update(task.id, None)?;
        writer.execute("INSERT INTO task_account_labels VALUES(?1,'fixture','account','subscription','Original')", [task.id])?;
        let (revision, report) = store.report_update(task.id, Some(revision))?;
        assert_eq!(report.unwrap().account_labels[0].label, "Original");
        store.set_account_labels(&[crate::AccountLabel {
            provider: "fixture".into(),
            account: "account".into(),
            product: "subscription".into(),
            label: "Renamed".into(),
        }])?;
        assert!(store.report_update(task.id, Some(revision))?.1.is_none());
        assert_eq!(store.report(task.id)?.account_labels[0].label, "Original");
        writer.execute(
            "UPDATE task_account_labels SET label='Corrected' WHERE task_id=?1",
            [task.id],
        )?;
        let (revision, report) = store.report_update(task.id, Some(revision))?;
        assert_eq!(report.unwrap().account_labels[0].label, "Corrected");
        writer.execute(
            "DELETE FROM task_account_labels WHERE task_id=?1",
            [task.id],
        )?;
        assert!(store
            .report_update(task.id, Some(revision))?
            .1
            .unwrap()
            .account_labels
            .is_empty());
        Ok(())
    }
}
