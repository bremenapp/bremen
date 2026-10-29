use super::tool_connection::ToolConnection;
use super::work_store::{read, text};
use super::{Job, RecordAuthor, ReportInput, WorkTask};
use crate::store::{decode, encode};
use crate::Store;
use anyhow::{bail, ensure, Context, Result};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

// Product decision: bound each returned JSON fragment and page without silently
// dropping content. The caller can continue with next_offset or next_after.
const MAX_BYTES: usize = 32 * 1024;
const MAX_PAGE: usize = 50;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Ask {
    request_id: String,
    question: String,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Report {
    request_id: String,
    report: ReportInput,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Read {
    address: String,
    etag: Option<String>,
    #[serde(default)]
    offset: usize,
    #[serde(default = "page_bytes")]
    max_bytes: usize,
}
fn page_bytes() -> usize {
    8192
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct List {
    kind: String,
    #[serde(default)]
    after: i64,
    #[serde(default = "page_size")]
    limit: usize,
}
fn page_size() -> usize {
    20
}

pub(crate) fn specs() -> Vec<Value> {
    vec![
        json!({"name":"work_ask","description":"Record a question for the user on this job and return its ID immediately. The user answers separately; this does not stop the native execution. Reuse request_id only when retrying the same question.","inputSchema":{"type":"object","properties":{"request_id":{"type":"string"},"question":{"type":"string"}},"required":["request_id","question"],"additionalProperties":false}}),
        json!({"name":"work_report","description":"Record this job's result, plan problem, or progress explanation. This is a report, not execution state or a user decision. Pin source/artifact versions when citing them. Reuse request_id for the same report retry.","inputSchema":{"type":"object","properties":{"request_id":{"type":"string"},"report":{"type":"object","properties":{"kind":{"type":"string","enum":["result","problem","progress"]},"text":{"type":"string"},"sources":{"type":"array","items":{"type":"object","properties":{"id":{"type":"integer"},"revision":{"type":"integer"}},"required":["id","revision"],"additionalProperties":false}},"artifacts":{"type":"array","items":{"type":"object","properties":{"id":{"type":"integer"},"version":{"type":"integer"}},"required":["id","version"],"additionalProperties":false}}},"required":["kind","text"],"additionalProperties":false}},"required":["request_id","report"],"additionalProperties":false}}),
        json!({"name":"work_list","description":"List record addresses in this task. kind may be jobs, questions, reports, decisions, sources, or artifacts. Results are scoped by the actual connection. Continue with next_after; read original JSON through work_read.","inputSchema":{"type":"object","properties":{"kind":{"type":"string","enum":["jobs","questions","reports","decisions","sources","artifacts"]},"after":{"type":"integer","minimum":0},"limit":{"type":"integer","minimum":1,"maximum":MAX_PAGE}},"required":["kind"],"additionalProperties":false}}),
        json!({"name":"work_read","description":"Read a task-scoped Bremen address as bounded UTF-8 JSON text. Use bremen://tasks/current for this task. Follow next_offset with the returned etag until null to obtain all content. Sources and artifacts accept /versions/<version>. Conversations are limited to this job's own conversation.","inputSchema":{"type":"object","properties":{"address":{"type":"string"},"etag":{"type":"string"},"offset":{"type":"integer","minimum":0},"max_bytes":{"type":"integer","minimum":4,"maximum":MAX_BYTES}},"required":["address"],"additionalProperties":false}}),
    ]
}

pub(crate) fn execute(
    store: &mut Store,
    run_id: i64,
    name: &str,
    arguments: Value,
    cancelled: impl Fn() -> bool,
) -> Result<Value> {
    ensure!(!cancelled(), "This execution is stopping");
    let tx = store
        .db
        .transaction_with_behavior(TransactionBehavior::Immediate)?;
    let (connection, job) = ToolConnection::authorize(&tx, run_id)?;
    ensure!(!cancelled(), "This execution is stopping");
    let result = match name {
        "work_ask" => {
            let input: Ask = serde_json::from_value(arguments)?;
            let encoded = serde_json::to_value(&input)?;
            record(&tx, run_id, &input.request_id, name, &encoded, || {
                Ok(
                    json!({"question":super::question::insert(&tx,&job,RecordAuthor::Model {run_id},input.question.clone())?}),
                )
            })?
        }
        "work_report" => {
            let input: Report = serde_json::from_value(arguments)?;
            let encoded = serde_json::to_value(&input)?;
            record(&tx, run_id, &input.request_id, name, &encoded, || {
                Ok(
                    json!({"report":super::job_report::insert(&tx,&job,RecordAuthor::Model {run_id},input.report.clone())?}),
                )
            })?
        }
        "work_read" => {
            let input: Read = serde_json::from_value(arguments)?;
            ensure!(
                (4..=MAX_BYTES).contains(&input.max_bytes),
                "Request between 4 and 32768 bytes"
            );
            let value = resolve(&tx, &connection, &job, &input.address)?;
            let content = serde_json::to_string(&value)?;
            let etag = format!("{:x}", Sha256::digest(content.as_bytes()));
            ensure!(
                input.etag.as_ref().is_none_or(|prior| prior == &etag)
                    && (input.offset == 0 || input.etag.is_some()),
                "The record changed or its continuation tag is missing. Read again from offset 0."
            );
            ensure!(
                input.offset <= content.len() && content.is_char_boundary(input.offset),
                "The offset must be a UTF-8 boundary in this record"
            );
            let mut end = input
                .offset
                .saturating_add(input.max_bytes)
                .min(content.len());
            while !content.is_char_boundary(end) {
                end -= 1;
            }
            json!({"address":input.address,"text":&content[input.offset..end],"etag":etag,"offset":input.offset,"next_offset":(end<content.len()).then_some(end),"total_bytes":content.len()})
        }
        "work_list" => {
            let input: List = serde_json::from_value(arguments)?;
            ensure!(
                input.after >= 0 && (1..=MAX_PAGE).contains(&input.limit),
                "Choose a nonnegative cursor and between 1 and 50 records"
            );
            let table = table(&input.kind)?;
            let mut query = tx.prepare(&format!(
                "SELECT id FROM {table} WHERE task_id=?1 AND id>?2 ORDER BY id LIMIT ?3"
            ))?;
            let rows = query.query_map(
                params![connection.task_id, input.after, input.limit as i64 + 1],
                |r| r.get::<_, i64>(0),
            )?;
            let mut ids = rows.collect::<rusqlite::Result<Vec<_>>>()?;
            let more = ids.len() > input.limit;
            ids.truncate(input.limit);
            let next = if more { ids.last().copied() } else { None };
            json!({"records":ids.iter().map(|id|json!({"id":id,"address":format!("bremen://{}/{id}",input.kind)})).collect::<Vec<_>>(),"next_after":next})
        }
        _ => bail!("This connection cannot call that work tool"),
    };
    ensure!(!cancelled(), "This execution is stopping");
    tx.commit()?;
    Ok(result)
}

fn record(
    db: &Connection,
    run: i64,
    id: &str,
    name: &str,
    args: &Value,
    apply: impl FnOnce() -> Result<Value>,
) -> Result<Value> {
    text(id, "a request ID")?;
    let previous: Option<(String,String,String)> = db.query_row("SELECT name,arguments,result FROM work_tool_requests WHERE run_id=?1 AND request_id=?2",params![run,id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?;
    if let Some((prior_name, prior_args, result)) = previous {
        ensure!(
            prior_name == name && serde_json::from_str::<Value>(&prior_args)? == *args,
            "This request ID was already used with different arguments"
        );
        return Ok(serde_json::from_str(&result)?);
    }
    let result = apply()?;
    db.execute("INSERT INTO work_tool_requests(run_id,request_id,name,arguments,result) VALUES(?1,?2,?3,?4,?5)",params![run,id,name,encode(args)?,encode(&result)?])?;
    Ok(result)
}

fn table(kind: &str) -> Result<&'static str> {
    Ok(match kind {
        "jobs" => "work_jobs",
        "questions" => "work_questions",
        "reports" => "work_reports",
        "decisions" => "work_decisions",
        "sources" => "work_sources",
        "artifacts" => "work_artifacts",
        _ => bail!("Unknown work record kind"),
    })
}

fn resolve(db: &Connection, context: &ToolConnection, job: &Job, address: &str) -> Result<Value> {
    let path = address
        .strip_prefix("bremen://")
        .context("Use a Bremen record address")?;
    let parts: Vec<_> = path.split('/').collect();
    ensure!(
        parts.len() == 2 || (parts.len() == 4 && parts[2] == "versions"),
        "Invalid Bremen record address"
    );
    let kind = parts[0];
    let id = if kind == "tasks" && parts[1] == "current" {
        context.task_id
    } else {
        parts[1].parse::<i64>()?
    };
    let version = if parts.len() == 4 {
        Some(parts[3].parse::<i64>()?)
    } else {
        None
    };
    ensure!(
        version.is_none() || matches!(kind, "sources" | "artifacts"),
        "This record does not have content versions"
    );
    match kind {
        "tasks" => {
            ensure!(
                id == context.task_id,
                "The task is outside this connection's scope"
            );
            let task: WorkTask = read(db, "work_tasks", id)?;
            let task_list: Value = decode(db.query_row(
                "SELECT data FROM work_task_lists WHERE task_id=?1 ORDER BY revision DESC LIMIT 1",
                [id],
                |r| r.get(0),
            )?)?;
            Ok(json!({"task":task,"task_list":task_list}))
        }
        "conversations" => {
            ensure!(
                id == job.conversation_id,
                "Only this job's conversation is available through this connection"
            );
            let conversation: Value = read(db, "conversations", id)?;
            Ok(json!({"conversation":conversation}))
        }
        _ => {
            let table = table(kind)?;
            let task: i64 = db.query_row(
                &format!("SELECT task_id FROM {table} WHERE id=?1"),
                [id],
                |r| r.get(0),
            )?;
            ensure!(
                task == context.task_id,
                "The record is outside this connection's task"
            );
            if kind == "sources" {
                return Ok(serde_json::to_value(super::source::load(db, id, version)?)?);
            }
            let value: Value = read(db, table, id)?;
            if kind == "artifacts" {
                let content:Value=decode(db.query_row("SELECT data FROM work_artifact_versions WHERE artifact_id=?1 AND (?2 IS NULL OR version=?2) ORDER BY version DESC LIMIT 1",params![id,version],|r|r.get(0))?)?;
                return Ok(json!({"artifact":value,"version":content}));
            }
            Ok(value)
        }
    }
}
