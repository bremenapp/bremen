//! Bounded, task-scoped evidence read directly from SQLite, without execution.
//! With an `attempt_id`, `report_offset` pages through that call's full saved report by byte.
//! A task's only session reads a note instead of the timeline it already holds.
use crate::Store;
use anyhow::{ensure, Context, Result};
use rusqlite::params;
use serde::Deserialize;
use serde_json::{json, Value};

pub(crate) const HISTORY: &str = "team_history";
const MAX_BYTES: usize = 48 * 1024;

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub(crate) struct History {
    pub attempt_id: Option<i64>,
    #[serde(default)]
    pub offset: usize,
    pub max_bytes: Option<usize>,
    pub report_offset: Option<usize>,
}

impl History {
    pub fn read(&self, store: &Store, task: i64) -> Result<String> {
        store.task(task)?;
        if let Some(id) = self.attempt_id {
            ensure!(
                store.attempt(id)?.task_id == task,
                "The call belongs to another task"
            );
        }
        ensure!(
            self.offset <= i64::MAX as usize,
            "The history offset is too large"
        );
        let budget = self.max_bytes.unwrap_or(32 * 1024).clamp(4096, MAX_BYTES);
        if let Some(offset) = self.report_offset {
            ensure!(
                self.offset == 0,
                "Use report_offset without a history offset"
            );
            let attempt = self.attempt_id.context("Report pages require attempt_id")?;
            let (_, report) = crate::orchestration::storage::call_texts(&store.db, task, attempt)?
                .context("The role call was not found")?;
            let report = report.context("The role call has no completed report")?;
            ensure!(
                report.is_char_boundary(offset),
                "Invalid report byte offset"
            );
            // JSON can escape one source byte as six bytes. Leave room for the
            // envelope while keeping pages valid UTF-8 and losslessly resumable.
            let (text, more) = crate::timeline::clip(&report[offset..], (budget - 256) / 6);
            return Ok(serde_json::to_string(&json!({
                "attempt_id":attempt,
                "report_offset":offset,
                "next_report_offset":more.then_some(offset + text.len()),
                "report":text,
            }))?);
        }
        if self.attempt_id.is_none() && self.offset == 0 && only_caller(store, task)? {
            return page(&[], None, LONE);
        }
        // Each source retains its own identity. The cursor indexes this stable
        // source order; callers should read finished calls for a stable snapshot.
        let mut query = store.db.prepare(
            "SELECT kind,id,data FROM (
             SELECT 0 AS ordering,'call' AS kind,CAST(j.key AS INTEGER) AS id,j.value AS data,json_extract(j.value,'$.attempt_id') AS attempt FROM orchestrations o,json_each(o.data,'$.calls') j WHERE o.task_id=?1
             UNION ALL SELECT 1,'tool',id,data,attempt_id FROM agent_tools WHERE task_id=?1
             UNION ALL SELECT 2,'command',id,data,json_extract(data,'$.after_attempt_id') FROM commands WHERE task_id=?1
             UNION ALL SELECT 3,'timeline',seq,data,json_extract(data,'$.source.attempt_id') FROM timeline_entries WHERE task_id=?1
             UNION ALL SELECT 4,'notes',id,json_extract(data,'$.progress'),json_extract(data,'$.attempt_id') FROM checkpoints WHERE task_id=?1
             ) WHERE (?2 IS NULL OR attempt=?2 OR attempt IN (SELECT id FROM attempts WHERE task_id=?1 AND json_extract(data,'$.question_for')=?2) OR kind='notes') ORDER BY ordering,id LIMIT 201 OFFSET ?3"
        )?;
        let rows = query.query_map(params![task, self.attempt_id, self.offset as i64], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?;
        let mut records = Vec::new();
        let mut bytes = 256;
        let mut more = false;
        for row in rows {
            let (kind, id, raw) = row?;
            let mut value: Value = serde_json::from_str(&raw)?;
            // A received call's texts are saved outside the workflow row.
            if kind == "call" && value["instructions"] == "" {
                let attempt = value["attempt_id"].as_i64().unwrap_or_default();
                if let Some((instructions, report)) =
                    crate::orchestration::storage::call_texts(&store.db, task, attempt)?
                {
                    value["instructions"] = json!(instructions);
                    value["report"] = json!(report);
                }
            }
            if kind == "command" {
                let mut outputs = store.db.prepare(
                    "SELECT stream,substr(bytes,-4096),total_bytes FROM command_output WHERE command_id=?1",
                )?;
                let rows = outputs.query_map([id], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, Vec<u8>>(1)?,
                        r.get::<_, i64>(2)?,
                    ))
                })?;
                let mut tails = Vec::new();
                for row in rows {
                    let (stream, bytes, total) = row?;
                    tails.push(json!({"stream":stream,"output":String::from_utf8_lossy(&bytes),"output_truncated":total > bytes.len() as i64}));
                }
                value["outputs"] = json!(tails);
            }
            let mut truncated = Vec::new();
            clip(&mut value, "", (budget / 8).min(4096), &mut truncated);
            let mut record = json!({"kind":kind,"id":id,"data":value,"truncated_fields":truncated});
            let mut size = serde_json::to_vec(&record)?.len() + 1;
            if records.is_empty() && size + bytes > budget {
                // Even a single record with many fields cannot break the cap.
                let raw = serde_json::to_string(&record["data"])?;
                record = json!({"kind":kind,"id":id,"truncated":true,"excerpt":crate::timeline::clip(&raw, (budget - 512) / 6).0});
                size = serde_json::to_vec(&record)?.len() + 1;
            }
            if bytes + size > budget || records.len() == 200 {
                more = true;
                break;
            }
            bytes += size;
            records.push(record);
        }
        page(
            &records,
            more.then_some(self.offset + records.len()),
            "Saved observations only; missing records are not evidence that an action did not occur.",
        )
    }
}

const LONE: &str = "Only your session has worked on this task; your input already holds everything recorded. Read history after a role reports.";

fn page(records: &[Value], next: Option<usize>, scope: &str) -> Result<String> {
    Ok(serde_json::to_string(&json!({
        "records":records,"truncated":next.is_some(),"next_offset":next,"scope":scope,
    }))?)
}

/// The caller is the task's one attempt and no role call or saved command
/// exists, so its own context already holds the record. Checkpoints do not
/// count: the app saves one when the workspace is ready, before any session.
/// Indexed checks run before the call list parse.
fn only_caller(store: &Store, task: i64) -> Result<bool> {
    Ok(store.db.query_row(
        "SELECT EXISTS(SELECT 1 FROM attempts WHERE task_id=?1)
         AND NOT EXISTS(SELECT 1 FROM attempts WHERE task_id=?1 LIMIT 1 OFFSET 1)
         AND NOT EXISTS(SELECT 1 FROM commands WHERE task_id=?1)
         AND NOT EXISTS(SELECT 1 FROM orchestrations o,json_each(o.data,'$.calls') WHERE o.task_id=?1)",
        [task],
        |row| row.get(0),
    )?)
}

fn clip(value: &mut Value, path: &str, limit: usize, cut: &mut Vec<String>) {
    match value {
        Value::String(text) if text.len() > limit => {
            cut.push(path.into());
            if path.ends_with("output") || path.ends_with("text") {
                let mut start = text.len() - limit;
                while !text.is_char_boundary(start) {
                    start += 1;
                }
                *text = format!("[truncated; tail follows]\n{}", &text[start..]);
            } else {
                *text = format!("{}\n[truncated]", crate::timeline::clip(text, limit).0);
            }
        }
        Value::Object(map) => {
            for (key, value) in map {
                clip(value, &format!("{path}/{key}"), limit, cut);
            }
        }
        Value::Array(items) => {
            for (index, value) in items.iter_mut().enumerate() {
                clip(value, &format!("{path}/{index}"), limit, cut);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_stay_bounded_and_preserve_utf8_tails() -> Result<()> {
        let root = tempfile::tempdir()?;
        let mut store = Store::open(&root.path().join("tasks.sqlite"))?;
        let workspace = root.path().join("workspace");
        std::fs::create_dir(&workspace)?;
        let task = store.create_task("Inspect the history", &workspace)?;
        store
            .db
            .execute("DELETE FROM timeline_entries WHERE task_id=?1", [task.id])?;
        // Timeline fixtures do not require admitted provider attempts.
        for seq in 1..=240 {
            store.db.execute(
                "INSERT INTO timeline_entries(task_id,seq,at_ms,data) VALUES(?1,?2,0,?3)",
                params![
                    task.id,
                    seq,
                    json!({"text":format!("{}tail-{seq}", "한\n\"".repeat(1000))}).to_string()
                ],
            )?;
        }
        for budget in [4096, 8192, MAX_BYTES, usize::MAX] {
            let mut offset = 0;
            let mut seen = Vec::new();
            loop {
                let text = History {
                    offset,
                    max_bytes: Some(budget),
                    ..History::default()
                }
                .read(&store, task.id)?;
                assert!(
                    text.len() <= budget.min(MAX_BYTES),
                    "{} > {budget}",
                    text.len()
                );
                let page: Value = serde_json::from_str(&text)?;
                for row in page["records"].as_array().unwrap() {
                    seen.push(row["id"].as_i64().unwrap());
                    assert!(!row["truncated_fields"].as_array().unwrap().is_empty());
                    assert!(row["data"]["text"]
                        .as_str()
                        .unwrap()
                        .ends_with(&format!("tail-{}", row["id"])));
                }
                if let Some(next) = page["next_offset"].as_u64() {
                    assert!(next as usize > offset);
                    offset = next as usize;
                } else {
                    break;
                }
            }
            assert_eq!(seen, (1..=240).collect::<Vec<_>>());
        }
        Ok(())
    }
    /// An attempt row without an admitted provider run.
    fn insert_attempt(store: &Store, id: i64, task: i64, role: &str) -> Result<()> {
        let attempt = json!({"id":id,"task_id":task,"assignment":{
            "model":{"provider":"openai","account":"fixture","product":"codex","model":"fixture"},
            "role":role,"billing":"Subscription","writes_workspace":false},
            "started_ms":0,"last_seq":0,"reason":"Fixture call"});
        store.db.execute(
            "INSERT INTO attempts(id,task_id,data) VALUES(?1,?2,?3)",
            params![id, task, attempt.to_string()],
        )?;
        Ok(())
    }

    #[test]
    fn a_received_calls_saved_texts_read_and_page_whole() -> Result<()> {
        let root = tempfile::tempdir()?;
        let mut store = Store::open(&root.path().join("tasks.sqlite"))?;
        let workspace = root.path().join("workspace");
        std::fs::create_dir(&workspace)?;
        let task = store.create_task("Fix the cart", &workspace)?;
        insert_attempt(&store, 1, task.id, "orchestrator")?;
        insert_attempt(&store, 2, task.id, "implementation")?;
        let report = "Fixed the cart and its tests. ".repeat(1000);
        // The row keeps the call with its texts moved to the saved event.
        let call = json!({"role":"implementation","purpose":"work","instructions":"","attempt_id":2,"report":"","undelivered":false});
        store.db.execute(
            "INSERT INTO orchestrations(task_id,revision,data) VALUES(?1,1,?2)",
            params![task.id, json!({"calls":[call]}).to_string()],
        )?;
        crate::store::audit(
            &store.db,
            task.id,
            Some(2),
            crate::orchestration::storage::CALL_TEXT,
            &json!({"instructions":"Fix the cart","report":report}),
        )?;
        let mut paged = String::new();
        let mut offset = Some(0);
        while let Some(at) = offset {
            let page = History {
                attempt_id: Some(2),
                report_offset: Some(at),
                ..History::default()
            }
            .read(&store, task.id)?;
            let page: Value = serde_json::from_str(&page)?;
            paged.push_str(page["report"].as_str().unwrap());
            offset = page["next_report_offset"].as_u64().map(|o| o as usize);
        }
        assert_eq!(paged, report);
        let page: Value = serde_json::from_str(
            &History {
                attempt_id: Some(2),
                ..History::default()
            }
            .read(&store, task.id)?,
        )?;
        let call = page["records"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["kind"] == "call")
            .unwrap();
        assert_eq!(call["data"]["instructions"], "Fix the cart");
        assert!(call["data"]["report"]
            .as_str()
            .unwrap()
            .starts_with("Fixed the cart"));
        Ok(())
    }

    #[test]
    fn a_lone_session_reads_a_note_until_another_acts() -> Result<()> {
        let root = tempfile::tempdir()?;
        let mut store = Store::open(&root.path().join("tasks.sqlite"))?;
        let workspace = root.path().join("workspace");
        std::fs::create_dir(&workspace)?;
        let task = store.create_task("Fix the cart", &workspace)?;
        let read = || -> Result<Value> {
            Ok(serde_json::from_str(
                &History::default().read(&store, task.id)?,
            )?)
        };
        // The app saves a checkpoint when the workspace is ready.
        store.db.execute(
            "INSERT INTO checkpoints(task_id,data) VALUES(?1,?2)",
            params![
                task.id,
                json!({"attempt_id":null,"progress":{"completed":[],"remaining":[]}}).to_string()
            ],
        )?;
        insert_attempt(&store, 1, task.id, "orchestrator")?;
        assert_eq!(read()?["records"], json!([]));
        insert_attempt(&store, 2, task.id, "implementation")?;
        assert!(!read()?["records"].as_array().unwrap().is_empty());
        Ok(())
    }

    #[test]
    fn scope_and_oversized_records_cannot_escape_the_budget() -> Result<()> {
        let root = tempfile::tempdir()?;
        let mut store = Store::open(&root.path().join("tasks.sqlite"))?;
        let workspace = root.path().join("workspace");
        std::fs::create_dir(&workspace)?;
        let task = store.create_task("Read this task", &workspace)?;
        let other = store.create_task("Another task", &workspace)?;
        insert_attempt(&store, 42, other.id, "review")?;
        assert!(History {
            attempt_id: Some(42),
            ..History::default()
        }
        .read(&store, task.id)
        .is_err());
        assert!(History {
            offset: usize::MAX,
            ..History::default()
        }
        .read(&store, task.id)
        .is_err());
        store
            .db
            .execute("DELETE FROM timeline_entries WHERE task_id=?1", [task.id])?;
        let paths = vec!["\\\"한".repeat(2000); 100];
        store.db.execute(
            "INSERT INTO timeline_entries(task_id,seq,at_ms,data) VALUES(?1,1,0,?2)",
            params![task.id, json!({"paths":paths}).to_string()],
        )?;
        let text = History {
            max_bytes: Some(4096),
            ..History::default()
        }
        .read(&store, task.id)?;
        assert!(text.len() <= 4096);
        let page: Value = serde_json::from_str(&text)?;
        assert_eq!(page["records"][0]["truncated"], true);
        assert!(page["next_offset"].is_null());
        Ok(())
    }
}
