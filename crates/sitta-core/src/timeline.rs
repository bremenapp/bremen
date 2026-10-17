//! A persistent presentation journal. Records describe observations, never grant
//! execution authority. State transitions are appended inside their state transaction.
use crate::{
    store::{self, decode, encode},
    *,
};
use anyhow::{ensure, Context, Result};
use rusqlite::{params, Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use std::{path::Path, time::Duration};

#[cfg(target_os = "macos")]
mod capture;
mod presentation;
mod projection;
#[cfg(target_os = "macos")]
pub(crate) use capture::Capture;
pub use presentation::*;
#[cfg(test)]
mod tests;

// Per-event display payload limits; the journal never ages out task history.
const TEXT_LIMIT: usize = 8192;
const DETAIL_LIMIT: usize = 2048;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimelineCursor {
    pub journal: String,
    pub task_id: i64,
    pub seq: i64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TimelineSource {
    pub attempt_id: i64,
    pub role: String,
    #[serde(default)]
    pub function: Option<String>,
    pub provider: String,
    pub model: String,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimelineKind {
    Task,
    Assignment,
    Explanation,
    Thinking,
    Answer,
    Output,
    Response,
    Tool,
    Approval,
    Handoff,
    Check,
    Cleanup,
    Waiting,
    Error,
    Result,
    Gap,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", content = "id", rename_all = "snake_case")]
pub enum TimelineReference {
    Message(i64),
    Tool(i64),
    Command(i64),
    Verification(i64),
    Publication(i64),
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TimelineStream {
    #[serde(default)]
    pub started_ms: Option<i64>,
    #[serde(default)]
    pub ended_ms: Option<i64>,
    pub turn_id: String,
    pub item_id: String,
    pub part: u32,
    pub operation: crate::content::ContentOperation,
    pub status: crate::content::ContentStatus,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TimelineEntry {
    /// Public model claims, separate from verification and assessment.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<crate::SharedNote>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload: Option<TimelinePayload>,
    pub seq: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream: Option<TimelineStream>,
    pub at_ms: i64,
    /// None means Sitta itself; provider activity carries its admitted identity.
    pub source: Option<TimelineSource>,
    pub kind: TimelineKind,
    pub text: String,
    pub detail: String,
    pub reference: Option<TimelineReference>,
    pub truncated: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TimelineTask {
    /// The initial request is a task record, separate from follow-up message IDs.
    #[serde(default)]
    pub initial_delivery: Option<MessageReceipt>,
    pub id: i64,
    pub request: String,
    pub request_truncated: bool,
    pub state: TaskState,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TimelinePage {
    #[serde(default)]
    pub chapters: Vec<AttemptChapter>,
    #[serde(default)]
    pub checks: Vec<TimelineCheck>,
    #[serde(default)]
    pub messages: Vec<MessageDelivery>,
    pub cursor: TimelineCursor,
    pub entries: Vec<TimelineEntry>,
    pub has_more: bool,
    /// A cursor predates retained history. Never silently skip expired records.
    pub omitted_through: Option<i64>,
    /// This task already existed before presentation journaling was installed.
    pub prior_history_unavailable: bool,
    /// The last capture did not record a clean end; an in-memory tail may be missing.
    pub capture_unfinished: bool,
    /// Saved state, not evidence that a runtime or provider is still alive.
    pub task: TimelineTask,
}

pub(crate) fn clip(value: &str, limit: usize) -> (String, bool) {
    let mut end = value.len().min(limit);
    while !value.is_char_boundary(end) {
        end -= 1;
    }
    (value[..end].to_owned(), end < value.len())
}
pub(crate) fn entry(kind: TimelineKind, text: impl Into<String>) -> TimelineEntry {
    TimelineEntry {
        notes: vec![],
        seq: 0,
        payload: None,
        stream: None,
        at_ms: 0,
        source: None,
        kind,
        text: text.into(),
        detail: String::new(),
        reference: None,
        truncated: false,
    }
}
pub(crate) fn source(db: &Connection, attempt_id: i64) -> Result<TimelineSource> {
    let a = store::attempt(db, attempt_id)?;
    Ok(TimelineSource {
        attempt_id,
        function: a.assignment.team.as_ref().and_then(|b| b.function.clone()),
        role: a.assignment.role,
        provider: a.assignment.model.provider,
        model: a.assignment.model.model,
    })
}
pub(crate) fn migrate(db: &Connection) -> Result<()> {
    db.execute_batch("CREATE TABLE timeline_meta(identity TEXT NOT NULL); INSERT INTO timeline_meta VALUES(lower(hex(randomblob(16))));
        CREATE TABLE timeline_heads(task_id INTEGER PRIMARY KEY REFERENCES tasks(id),seq INTEGER NOT NULL DEFAULT 0,omitted INTEGER NOT NULL DEFAULT 0,prior_history INTEGER NOT NULL DEFAULT 0,capture_open INTEGER NOT NULL DEFAULT 0);
        INSERT INTO timeline_heads(task_id,prior_history) SELECT id,1 FROM tasks;
        CREATE TABLE timeline_entries(task_id INTEGER NOT NULL REFERENCES tasks(id),seq INTEGER NOT NULL,at_ms INTEGER NOT NULL,data TEXT NOT NULL,PRIMARY KEY(task_id,seq)) WITHOUT ROWID;
        PRAGMA user_version=14;")?;
    Ok(())
}
/// Caller owns the transaction. The sequence and insertion move
/// together, including when the surrounding state change rolls back.
pub(crate) fn append(db: &Connection, task_id: i64, mut value: TimelineEntry) -> Result<()> {
    db.execute(
        "INSERT OR IGNORE INTO timeline_heads(task_id) VALUES(?1)",
        [task_id],
    )?;
    let seq: i64 = db.query_row(
        "SELECT seq FROM timeline_heads WHERE task_id=?1",
        [task_id],
        |r| r.get(0),
    )?;
    value.seq = seq.checked_add(1).context("timeline sequence overflow")?;
    value.at_ms = if value.at_ms == 0 {
        store::now()?
    } else {
        value.at_ms
    };
    let (text, shortened) = clip(&value.text, TEXT_LIMIT);
    value.text = text;
    value.truncated |= shortened;
    let (detail, shortened) = clip(&value.detail, DETAIL_LIMIT);
    value.detail = detail;
    value.truncated |= shortened;
    if let Some(source) = &mut value.source {
        for field in [&mut source.role, &mut source.provider, &mut source.model] {
            let (text, cut) = clip(field, 512);
            *field = text;
            value.truncated |= cut;
        }
    }
    db.execute(
        "INSERT INTO timeline_entries(task_id,seq,at_ms,data) VALUES(?1,?2,?3,?4)",
        params![task_id, value.seq, value.at_ms, encode(&value)?],
    )?;
    db.execute(
        "UPDATE timeline_heads SET seq=?2 WHERE task_id=?1",
        params![task_id, value.seq],
    )?;
    Ok(())
}

pub(crate) use projection::audit;

fn page(
    db: &Connection,
    task_id: i64,
    cursor: Option<&TimelineCursor>,
    limit: usize,
) -> Result<TimelinePage> {
    read_page(db, task_id, cursor, limit, None)
}

fn read_page(
    db: &Connection,
    task_id: i64,
    cursor: Option<&TimelineCursor>,
    limit: usize,
    before: Option<i64>,
) -> Result<TimelinePage> {
    ensure!(
        before.is_none_or(|v| v > 0),
        "timeline boundary must be positive"
    );
    ensure!(
        (1..=200).contains(&limit),
        "timeline page size must be between 1 and 200"
    );
    let tx = db.unchecked_transaction()?;
    let version: i64 = tx.pragma_query_value(None, "user_version", |r| r.get(0))?;
    let task = if version >= 18 {
        store::task(&tx, task_id)?
    } else {
        store::task_including_trash(&tx, task_id)?
    };
    let (request, request_truncated) = clip(&task.request, TEXT_LIMIT);
    let initial_delivery = if version >= 25 {
        tx.query_row(
            "SELECT initial_delivery FROM tasks WHERE id=?1",
            [task_id],
            |r| r.get::<_, Option<String>>(0),
        )?
        .map(decode)
        .transpose()?
    } else {
        None
    };
    let task = TimelineTask {
        initial_delivery,
        id: task.id,
        request,
        request_truncated,
        state: task.state,
    };
    let identity: String = tx.query_row("SELECT identity FROM timeline_meta", [], |r| r.get(0))?;
    let (head, omitted, prior, open): (i64, i64, bool, bool) = tx.query_row(
        "SELECT seq,omitted,prior_history,capture_open FROM timeline_heads WHERE task_id=?1",
        [task_id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )?;
    let end = before.map_or(head, |v| (v - 1).min(head));
    let after = match cursor {
        Some(c) => {
            ensure!(
                c.journal == identity && c.task_id == task_id,
                "timeline cursor belongs to another task or store"
            );
            ensure!(
                c.seq >= 0 && c.seq <= head,
                "timeline cursor is outside saved history"
            );
            c.seq
        }
        None => {
            if before.is_some() {
                (end - limit as i64).max(0)
            } else {
                0
            }
        }
    };
    let mut query = tx.prepare("SELECT data FROM timeline_entries WHERE task_id=?1 AND seq>?2 AND seq<=?3 ORDER BY seq LIMIT ?4")?;
    let entries = query
        .query_map(
            params![task_id, after.max(omitted), end, limit as i64],
            |r| r.get::<_, String>(0),
        )?
        .map(|r| decode(r?))
        .collect::<Result<Vec<TimelineEntry>>>()?;
    let next = entries.last().map_or(after.max(omitted), |e| e.seq);
    drop(query);
    let (chapters, checks, messages) = presentation::page_facts(&tx, task_id, &entries, version)?;
    tx.commit()?;
    Ok(TimelinePage {
        chapters,
        checks,
        messages,
        cursor: TimelineCursor {
            journal: identity,
            task_id,
            seq: next,
        },
        has_more: next < head,
        entries,
        omitted_through: (after < omitted).then_some(omitted),
        prior_history_unavailable: prior,
        capture_unfinished: open,
        task,
    })
}

impl Store {
    pub fn timeline(
        &self,
        task_id: i64,
        cursor: Option<&TimelineCursor>,
        limit: usize,
    ) -> Result<TimelinePage> {
        page(&self.db, task_id, cursor, limit)
    }
}
/// A presentation-only connection. Opening a viewer cannot create, migrate,
/// resume, approve, cancel or otherwise modify a task.
pub struct TimelineReader {
    db: Connection,
}
impl TimelineReader {
    pub fn open(path: &Path) -> Result<Self> {
        let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        db.busy_timeout(Duration::from_millis(100))?;
        let app: i64 = db.pragma_query_value(None, "application_id", |r| r.get(0))?;
        let version: i64 = db.pragma_query_value(None, "user_version", |r| r.get(0))?;
        ensure!(
            app == 0x53495454 && (14..=34).contains(&version),
            "timeline requires a Sitta schema v14 through v34 database"
        );
        Ok(Self { db })
    }
    pub fn page(
        &self,
        task_id: i64,
        cursor: Option<&TimelineCursor>,
        limit: usize,
    ) -> Result<TimelinePage> {
        page(&self.db, task_id, cursor, limit)
    }
    /// A bounded window ending before a sequence, or the latest window.
    pub fn history(&self, task_id: i64, before: Option<i64>, limit: usize) -> Result<TimelinePage> {
        read_page(
            &self.db,
            task_id,
            None,
            limit,
            Some(before.unwrap_or(i64::MAX)),
        )
    }

    pub fn reference(&self, task_id: i64, reference: &TimelineReference) -> Result<String> {
        let version: i64 = self
            .db
            .pragma_query_value(None, "user_version", |r| r.get(0))?;
        if version >= 18 {
            crate::trash::ensure_active(&self.db, task_id)?;
        }
        match reference {
            TimelineReference::Message(id) => Ok(self.db.query_row(
                "SELECT text FROM user_messages WHERE task_id=?1 AND id=?2",
                params![task_id, id],
                |r| r.get(0),
            )?),
            TimelineReference::Tool(id) => {
                let raw: String = self.db.query_row(
                    "SELECT data FROM agent_tools WHERE task_id=?1 AND id=?2",
                    params![task_id, id],
                    |r| r.get(0),
                )?;
                let run: AgentToolRun = decode(raw)?;
                Ok(match run.tool {
                    AgentTool::Command {
                        command,
                        directory,
                        exit_code,
                        output,
                        output_truncated,
                    } => format!(
                        "{command}\n{directory}\nexit: {exit_code:?}\n{}{}",
                        output.unwrap_or_default(),
                        if output_truncated {
                            "\n[Output truncated]"
                        } else {
                            ""
                        }
                    ),
                    AgentTool::FileChange { paths } => paths.join("\n"),
                    AgentTool::Subagent { role, model, effort, description, prompt, provider_id, result, result_truncated, reported_tokens } => format!(
                        "{description}\nParent execution: {} · Turn: {} · Delegation: {}\nRole: {role} · {model} · {effort}\nChild execution: {}\nRead-only · Child tokens: {} (reference only; usage totals follow provider records)\n\n{prompt}\n\n{}{}",
                        run.attempt_id, run.turn_id, run.item_id,
                        provider_id.as_deref().unwrap_or("not reported"),
                        reported_tokens.map(|v| v.to_string()).unwrap_or_else(|| "not reported".into()),
                        result.unwrap_or_default(), if result_truncated { "\n[Result truncated]" } else { "" }
                    ),
                })
            }
            TimelineReference::Command(id) => {
                let raw: String = self.db.query_row(
                    "SELECT data FROM commands WHERE task_id=?1 AND id=?2",
                    params![task_id, id],
                    |r| r.get(0),
                )?;
                let run: CommandRun = decode(raw)?;
                let mut output = format!("{:?}\n{:?}", run.request, run.outcome);
                let mut q = self.db.prepare(
                    "SELECT stream,bytes,total_bytes FROM command_output WHERE command_id=?1",
                )?;
                let rows = q.query_map([id], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, Vec<u8>>(1)?,
                        r.get::<_, i64>(2)?,
                    ))
                })?;
                for row in rows {
                    let (stream, bytes, total) = row?;
                    let text = String::from_utf8_lossy(&bytes);
                    let (text, cut) = clip(&text, 16 * 1024);
                    output.push_str(&format!(
                        "\n{stream}:\n{text}{}",
                        if cut || total > bytes.len() as i64 {
                            "\n[Output truncated]"
                        } else {
                            ""
                        }
                    ));
                }
                Ok(output)
            }
            TimelineReference::Verification(id) => {
                let raw: String = self.db.query_row(
                    "SELECT data FROM verifications WHERE task_id=?1 AND id=?2",
                    params![task_id, id],
                    |r| r.get(0),
                )?;
                let v: Verification = decode(raw)?;
                Ok(if let Some(a) = v.assessment {
                    format!(
                        "{}\n{}\n{}",
                        a.assessment.summary,
                        a.assessment.evidence,
                        a.assessment.limitations.join("\n")
                    )
                } else {
                    format!("{:?}", v.checks)
                })
            }
            TimelineReference::Publication(id) => {
                let raw: String = self.db.query_row(
                    "SELECT data FROM publications WHERE task_id=?1 AND id=?2", params![task_id, id], |r| r.get(0)
                )?;
                let value: GitPublication = decode(raw)?;
                Ok(serde_json::to_string_pretty(&value)?)
            }
        }
        .map(|text| {
            let (text, cut) = clip(&text, 32 * 1024);
            if cut {
                format!("{text}\n[Truncated]")
            } else {
                text
            }
        })
    }
}
