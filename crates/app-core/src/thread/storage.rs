use super::projection::{ChapterSummary, Input, Row, PROGRESS_ROWS};
use super::{
    AttemptChapter, BTreeMap, BTreeSet, Content, Deserialize, Item, MessageDelivery, Serialize,
    ThreadItem, ThreadRole, TimelineEntry, TimelinePayload, TimelineReference, TimelineTask, Words,
};
use crate::store::{self};
#[cfg(test)]
use crate::timeline::TimelinePage;
use crate::{Store, TaskState};
use anyhow::{ensure, Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde::de::DeserializeOwned;

// Older receipts omitted deleted. Keep the predicate identical in the partial
// index and its query so SQLite can use it without scanning delivered messages.
const PENDING_MESSAGE: &str = "kind='message' AND json_extract(data,'$.state')='pending' AND coalesce(json_extract(data,'$.deleted'),0)=0";

// Derived tables have no independent schema version or data migration. A task
// without a head is populated once from its preserved journal when opened.
// Without planner statistics, SQLite may decode every row of a task or attempt
// instead of using a partial or secondary index, so queries name their index
// with INDEXED BY; statistics could flip other plans when the store is small.
pub(crate) fn install(db: &Connection) -> Result<()> {
    db.execute_batch("
        CREATE TABLE IF NOT EXISTS thread_heads(task_id INTEGER PRIMARY KEY REFERENCES tasks(id),revision INTEGER NOT NULL DEFAULT 0,total INTEGER NOT NULL DEFAULT 0,context TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS thread_rows(task_id INTEGER NOT NULL REFERENCES tasks(id),id TEXT NOT NULL,ordinal INTEGER NOT NULL,attempt_id INTEGER,segment INTEGER NOT NULL,data TEXT NOT NULL,PRIMARY KEY(task_id,id)) WITHOUT ROWID;
        CREATE INDEX IF NOT EXISTS thread_rows_order ON thread_rows(task_id,ordinal);
        CREATE INDEX IF NOT EXISTS thread_rows_attempt ON thread_rows(task_id,attempt_id,ordinal);
        CREATE INDEX IF NOT EXISTS thread_rows_streaming ON thread_rows(task_id,attempt_id) WHERE json_extract(data,'$.status')='streaming';
        CREATE INDEX IF NOT EXISTS thread_rows_questions ON thread_rows(task_id,attempt_id,ordinal) WHERE json_extract(data,'$.payload.kind')='role_question';
        CREATE TABLE IF NOT EXISTS thread_facts(task_id INTEGER NOT NULL REFERENCES tasks(id),kind TEXT NOT NULL,id INTEGER NOT NULL,data TEXT NOT NULL,PRIMARY KEY(task_id,kind,id)) WITHOUT ROWID;
        CREATE INDEX IF NOT EXISTS rewind_starts ON checkpoints(task_id,json_extract(data,'$.attempt_id'))
            WHERE json_extract(data,'$.workspace_snapshot.phase')='start' AND json_extract(data,'$.workspace_snapshot.commit') IS NOT NULL;
        CREATE INDEX IF NOT EXISTS thread_chapter_roles ON thread_facts(task_id,json_extract(data,'$.source.role'),json_extract(data,'$.started_ms'),id) WHERE kind='chapter';
        CREATE INDEX IF NOT EXISTS thread_conversations ON thread_facts(task_id) WHERE kind='chapter' AND json_extract(data,'$.source.function')='__lead_conversation';
        CREATE INDEX IF NOT EXISTS thread_question_replies ON thread_facts(task_id,json_extract(data,'$.question_for')) WHERE kind='chapter';
        CREATE TABLE IF NOT EXISTS thread_items(task_id INTEGER NOT NULL REFERENCES tasks(id),id TEXT NOT NULL,ordinal INTEGER NOT NULL,revision INTEGER NOT NULL,unit TEXT NOT NULL,data TEXT,PRIMARY KEY(task_id,id)) WITHOUT ROWID;
        CREATE INDEX IF NOT EXISTS thread_items_order ON thread_items(task_id,ordinal) WHERE data IS NOT NULL;
        CREATE INDEX IF NOT EXISTS thread_items_revision ON thread_items(task_id,revision);
        CREATE INDEX IF NOT EXISTS thread_items_unit ON thread_items(task_id,unit);
        DROP INDEX IF EXISTS thread_check_attempts;
    ")?;
    db.execute_batch(&format!("CREATE INDEX IF NOT EXISTS thread_pending_messages ON thread_facts(task_id,id) WHERE {PENDING_MESSAGE}"))?;
    Ok(())
}

/// Forgets a task's derived thread, which is populated again from its
/// journal when the task is next shown.
pub(crate) fn discard(db: &Connection, task: i64) -> Result<()> {
    for table in [
        "thread_items",
        "thread_rows",
        "thread_facts",
        "thread_heads",
    ] {
        db.execute(&format!("DELETE FROM {table} WHERE task_id=?1"), [task])?;
    }
    Ok(())
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ThreadPage {
    pub items: Vec<ThreadItem>,
    pub deleted: Vec<String>,
    pub total: usize,
    pub head_revision: i64,
    pub has_earlier: bool,
    // Whether items after the page exist; only pages that do not end at the
    // latest item say.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub has_later: Option<bool>,
    // Queue and pane invalidation are facts of the whole task, independent of
    // which display items happened to fit in the requested page.
    pub queued: Vec<QueuedMessage>,
    pub changes_revision: i64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ThreadChanges {
    pub items: Vec<ThreadItem>,
    pub deleted: Vec<String>,
    pub total: usize,
    pub head_revision: i64,
    pub has_earlier: Option<bool>,
    pub queued: Vec<QueuedMessage>,
    pub changes_revision: i64,
}

/// A find result for one item. The page adds matches in rendered Markdown to
/// the literal count. A candidate with no displayed match then drops out.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ThreadMatch {
    pub id: String,
    pub ordinal: i64,
    pub count: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub markdown: Vec<String>,
}

#[derive(Debug, Default, Serialize)]
pub struct ThreadMatches {
    pub matches: Vec<ThreadMatch>,
    pub next: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct ContextFacts {
    task: TimelineTask,
    lead_role: Option<String>,
    running: bool,
    question: Option<String>,
    history_gap: bool,
    changes_revision: i64,
}
fn context(db: &Connection, task_id: i64) -> Result<ContextFacts> {
    let task = store::task(db, task_id)?;
    let (request, request_truncated) =
        crate::timeline::clip(&task.request, crate::timeline::TEXT_LIMIT);
    let receipt: Option<String> = db.query_row(
        "SELECT initial_delivery FROM tasks WHERE id=?1",
        [task_id],
        |r| r.get(0),
    )?;
    let gap = db
        .query_row(
            "SELECT prior_history OR omitted>0 FROM timeline_heads WHERE task_id=?1",
            [task_id],
            |r| r.get(0),
        )
        .optional()?
        .unwrap_or(false);
    let lead_role = task
        .crew
        .map(|reference| crate::crews::revision(db, reference))
        .transpose()?
        .and_then(|r| r.config.orchestrator);
    let running = matches!(task.state, TaskState::Running | TaskState::Stopping);
    #[cfg(target_os = "macos")]
    let question = if !running && matches!(task.state, TaskState::Ready | TaskState::Waiting) {
        let limited: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM task_limits WHERE task_id=?1)",
            [task_id],
            |r| r.get(0),
        )?;
        if limited {
            None
        } else {
            crate::orchestration::storage::read_state(db, task_id)?.and_then(|flow| {
                if flow.active.is_none() {
                    if let crate::orchestration::Action::Ask { question } = flow.action {
                        return Some(question);
                    }
                }
                None
            })
        }
    } else {
        None
    };
    #[cfg(not(target_os = "macos"))]
    let question = None;
    Ok(ContextFacts {
        task: TimelineTask {
            initial_delivery: receipt.map(store::decode).transpose()?,
            id: task_id,
            request,
            request_truncated,
            state: task.state,
        },
        lead_role,
        running,
        question,
        history_gap: gap,
        changes_revision: 0,
    })
}

fn saved_context(db: &Connection, task: i64) -> Result<Option<ContextFacts>> {
    db.prepare_cached("SELECT context FROM thread_heads WHERE task_id=?1")?
        .query_row([task], |r| r.get::<_, String>(0))
        .optional()?
        .map(store::decode)
        .transpose()
}
fn facts<T: DeserializeOwned>(db: &Connection, task: i64, kind: &str) -> Result<BTreeMap<i64, T>> {
    db.prepare_cached("SELECT id,data FROM thread_facts WHERE task_id=?1 AND kind=?2 ORDER BY id")?
        .query_map(params![task, kind], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
        })?
        .map(|r| {
            let (id, raw) = r?;
            Ok((id, store::decode(raw)?))
        })
        .collect()
}
fn save_fact(
    db: &Connection,
    task: i64,
    kind: &str,
    id: i64,
    value: &impl Serialize,
) -> Result<bool> {
    let raw = store::encode(value)?;
    Ok(db.execute("INSERT INTO thread_facts(task_id,kind,id,data) VALUES(?1,?2,?3,?4) ON CONFLICT(task_id,kind,id) DO UPDATE SET data=excluded.data WHERE data<>excluded.data", params![task,kind,id,raw])? > 0)
}
fn input(db: &Connection, task: i64, context: &ContextFacts) -> Result<Input> {
    Ok(Input {
        task: Some(context.task.clone()),
        chapters: facts(db, task, "chapter")?,
        messages: facts(db, task, "message")?,
        lead_role: context.lead_role.clone(),
        running: context.running,
        question: context.question.clone(),
        ..Default::default()
    })
}
// Text fragments need one chapter. Global chapter relationships
// come from indexed facts, without decoding every past chapter or message.
fn stream_input(db: &Connection, task: i64, context: &ContextFacts, attempt: i64) -> Result<Input> {
    let raw: Option<String> = db
        .query_row(
            "SELECT data FROM thread_facts WHERE task_id=?1 AND kind='chapter' AND id=?2",
            params![task, attempt],
            |r| r.get(0),
        )
        .optional()?;
    let Some(chapter) = raw.map(store::decode::<AttemptChapter>).transpose()? else {
        return input(db, task, context);
    };
    if chapter.question_for.is_some() {
        return input(db, task, context);
    }
    let conversation = db.query_row("SELECT EXISTS(SELECT 1 FROM thread_facts WHERE task_id=?1 AND kind='chapter' AND json_extract(data,'$.source.function')='__lead_conversation')", [task], |r| r.get(0))?;
    let first = db.query_row("SELECT id FROM thread_facts WHERE task_id=?1 AND kind='chapter' AND json_extract(data,'$.source.role')=?2 ORDER BY json_extract(data,'$.started_ms'),id LIMIT 1", params![task,chapter.source.role], |r| r.get(0)).optional()?;
    let last_lead = db.query_row("SELECT max(id) FROM thread_facts WHERE task_id=?1 AND kind='chapter' AND json_extract(data,'$.source.role')=?2 AND json_extract(data,'$.parent_attempt') IS NULL", params![task,context.lead_role], |r| r.get(0))?;
    let redo = if let Some(instructions) = &chapter.instructions {
        db.query_row("SELECT count(*) FROM thread_facts WHERE task_id=?1 AND kind='chapter' AND json_extract(data,'$.source.role')=?2 AND json_extract(data,'$.started_ms')<?3 AND json_extract(data,'$.instructions')=?4", params![task,chapter.source.role,chapter.started_ms,instructions], |r| r.get::<_, i64>(0))? as usize
    } else {
        0
    };
    Ok(Input {
        summary: Some(ChapterSummary {
            conversation,
            first,
            last_lead,
            redo,
        }),
        task: Some(context.task.clone()),
        chapters: BTreeMap::from([(attempt, chapter)]),
        lead_role: context.lead_role.clone(),
        running: context.running,
        question: context.question.clone(),
        ..Default::default()
    })
}
fn row(db: &Connection, task: i64, id: &str) -> Result<Option<Row>> {
    db.prepare_cached("SELECT data FROM thread_rows WHERE task_id=?1 AND id=?2")?
        .query_row(params![task, id], |r| r.get::<_, String>(0))
        .optional()?
        .map(store::decode)
        .transpose()
}

// During replay, consecutive chunks often belong to one row. Keep only the
// current row in memory and publish it before a different key can use it.
struct PendingRow {
    ordinal: i64,
    updating: bool,
    value: Row,
}

impl PendingRow {
    fn start(db: &Connection, task: i64, entry: &TimelineEntry, id: String) -> Result<Self> {
        let existing = row(db, task, &id)?;
        let updating = existing.is_some();
        let mut value = existing.unwrap_or_else(|| Row::with_id(entry, id));
        value.apply(entry);
        Ok(Self {
            ordinal: entry.seq,
            updating,
            value,
        })
    }

    fn save(self, db: &Connection, task: i64) -> Result<()> {
        let value = self.value;
        let data = store::encode(&value)?;
        if self.updating {
            db.prepare_cached("UPDATE thread_rows SET data=?3 WHERE task_id=?1 AND id=?2")?
                .execute(params![task, value.id, data])?;
        } else {
            let previous: Option<(Option<i64>, i64)> = db.prepare_cached("SELECT attempt_id,segment FROM thread_rows WHERE task_id=?1 ORDER BY ordinal DESC LIMIT 1")?.query_row([task], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
            let segment = previous
                .filter(|(attempt, _)| attempt.is_some() && *attempt == value.attempt_id)
                .map_or(self.ordinal, |(_, s)| s);
            db.prepare_cached("INSERT INTO thread_rows(task_id,id,ordinal,attempt_id,segment,data) VALUES(?1,?2,?3,?4,?5,?6)")?
                .execute(params![task,value.id,self.ordinal,value.attempt_id,segment,data])?;
        }
        Ok(())
    }
}

fn rows(
    db: &Connection,
    task: i64,
    attempt: Option<i64>,
    limit: usize,
) -> Result<Vec<(i64, i64, Row)>> {
    let mut rows = db.prepare_cached("SELECT ordinal,segment,data FROM thread_rows WHERE task_id=?1 AND attempt_id IS ?2 ORDER BY ordinal DESC LIMIT ?3")?
        .query_map(params![task,attempt,limit as i64], |r| Ok((r.get::<_, i64>(0)?,r.get::<_, i64>(1)?,r.get::<_, String>(2)?)))?
        .map(|r| { let (ordinal, segment, raw) = r?; Ok((ordinal, segment, store::decode(raw)?)) }).collect::<Result<Vec<_>>>()?;
    rows.reverse();
    Ok(rows)
}

struct Update<'a> {
    db: &'a Connection,
    task: i64,
    revision: i64,
    changed: bool,
    count_delta: i64,
}
impl<'a> Update<'a> {
    fn try_new(db: &'a Connection, task: i64) -> Result<Self> {
        let revision: i64 = db
            .prepare_cached("SELECT revision FROM thread_heads WHERE task_id=?1")?
            .query_row([task], |r| r.get(0))?;
        Ok(Self {
            db,
            task,
            revision: revision
                .checked_add(1)
                .context("thread revision overflow")?,
            changed: false,
            count_delta: 0,
        })
    }
    fn unit(&mut self, unit: &str, values: Vec<(i64, Item)>) -> Result<()> {
        let old = self.db.prepare_cached("SELECT id,ordinal,data FROM thread_items INDEXED BY thread_items_unit WHERE task_id=?1 AND unit=?2 AND data IS NOT NULL")?
            .query_map(params![self.task,unit], |r| Ok((r.get::<_, String>(0)?, (r.get::<_, i64>(1)?, r.get::<_, String>(2)?))))?
            .collect::<rusqlite::Result<BTreeMap<_, _>>>()?;
        let role = if let Some(attempt) = unit.strip_prefix("chapter-") {
            let raw: Option<String> = self
                .db
                .query_row(
                    "SELECT data FROM thread_facts WHERE task_id=?1 AND kind='chapter' AND id=?2",
                    params![self.task, attempt],
                    |r| r.get(0),
                )
                .optional()?;
            raw.map(store::decode::<AttemptChapter>)
                .transpose()?
                .map(|chapter| ThreadRole {
                    id: chapter.source.role,
                    name: chapter.role_name,
                    symbol: chapter.role_symbol,
                })
        } else {
            None
        };
        let mut keep = BTreeSet::new();
        for (ordinal, value) in values {
            // A rowless Lead becoming a real segment keeps its item identity.
            // Its blocks still retain the original journal identities.
            let id = if matches!(&value, Item::Question { id, .. } if id == "question") {
                old.keys()
                    .next()
                    .cloned()
                    .unwrap_or_else(|| format!("question-{}", self.revision))
            } else if matches!(value, Item::Lead { .. }) {
                old.iter()
                    .find(|(_, (o, _))| *o == ordinal)
                    .map(|(id, _)| id.clone())
                    .unwrap_or_else(|| value.id())
            } else {
                value.id()
            };
            keep.insert(id.clone());
            let mut content = Content::new(value);
            content.render.role = role.clone();
            let data = store::encode(&content)?;
            if old
                .get(&id)
                .is_some_and(|(o, d)| *o == ordinal && d == &data)
            {
                continue;
            }
            if !old.contains_key(&id) {
                self.count_delta += 1;
            }
            self.db.prepare_cached("INSERT INTO thread_items(task_id,id,ordinal,revision,unit,data) VALUES(?1,?2,?3,?4,?5,?6) ON CONFLICT(task_id,id) DO UPDATE SET ordinal=excluded.ordinal,revision=excluded.revision,unit=excluded.unit,data=excluded.data")?.execute(params![self.task,id,ordinal,self.revision,unit,data])?;
            self.changed = true;
        }
        let removed_items = old.keys().filter(|id| !keep.contains(*id));
        for id in removed_items {
            self.db.execute(
                "UPDATE thread_items SET data=NULL,revision=?3 WHERE task_id=?1 AND id=?2",
                params![self.task, id, self.revision],
            )?;
            self.count_delta -= 1;
            self.changed = true;
        }
        Ok(())
    }
    fn finish(self, context: &ContextFacts, metadata_changed: bool) -> Result<()> {
        if self.changed || metadata_changed {
            if metadata_changed {
                self.db.execute("UPDATE thread_heads SET revision=?2,total=total+?3,context=?4 WHERE task_id=?1",
                    params![self.task,self.revision,self.count_delta,store::encode(context)?])?;
            } else {
                self.db.execute(
                    "UPDATE thread_heads SET revision=?2,total=total+?3 WHERE task_id=?1",
                    params![self.task, self.revision, self.count_delta],
                )?;
            }
        }
        Ok(())
    }
}

fn project_chapter(update: &mut Update<'_>, input: &Input, attempt: i64) -> Result<()> {
    let Some(chapter) = input.chapters.get(&attempt) else {
        return Ok(());
    };
    if let Some(root) = chapter.question_for {
        return project_chapter(update, input, root);
    }
    let limit = if chapter.ended_ms.is_none() && !input.is_lead(chapter) {
        PROGRESS_ROWS
    } else {
        i64::MAX as usize
    };
    let chapter_rows = rows(update.db, update.task, Some(attempt), limit)?;
    let mut runs: Vec<(i64, i64, Vec<&Row>)> = vec![];
    for (ordinal, segment, row) in &chapter_rows {
        if let Some((_, last, rows)) = runs.last_mut() {
            if last == segment {
                rows.push(row);
                continue;
            }
        }
        runs.push((*ordinal, *segment, vec![row]));
    }
    let mut values = vec![];
    for (index, (ordinal, _, rows)) in runs.iter().enumerate() {
        if index > 0 && !input.is_lead(chapter) {
            if let Some((_, Item::Branch { branch })) = values.last_mut() {
                input.merge(branch, rows);
            }
        } else {
            // A bounded running branch stays at its first journal position.
            let ordinal = if !input.is_lead(chapter) {
                update.db.query_row(
                    "SELECT min(ordinal) FROM thread_rows WHERE task_id=?1 AND attempt_id=?2",
                    params![update.task, attempt],
                    |r| r.get(0),
                )?
            } else {
                *ordinal
            };
            values.push((
                ordinal,
                input.section(chapter, rows, index == 0, index == runs.len() - 1),
            ));
        }
    }
    if chapter_rows.is_empty() && chapter.ended_ms.is_none() {
        let ordinal: i64 = update.db.query_row(
            "SELECT seq+1 FROM timeline_heads WHERE task_id=?1",
            [update.task],
            |r| r.get(0),
        )?;
        values.push((ordinal, input.section(chapter, &[], true, true)));
    }
    if let Some((_, Item::Branch { branch })) = values.first_mut() {
        let mut questions = update.db.prepare("SELECT data FROM thread_rows INDEXED BY thread_rows_questions WHERE task_id=?1 AND attempt_id=?2 AND json_extract(data,'$.payload.kind')='role_question' ORDER BY ordinal")?;
        for raw in questions.query_map(params![update.task, attempt], |r| r.get::<_, String>(0))? {
            let row: Row = store::decode(raw?)?;
            if let Some(TimelinePayload::RoleQuestion { id, question }) = row.payload {
                branch.replies.push(super::RoleReply {
                    id,
                    question,
                    attempts: vec![],
                });
            }
        }
        let mut query = update.db.prepare("SELECT data FROM thread_facts INDEXED BY thread_question_replies WHERE task_id=?1 AND kind='chapter' AND json_extract(data,'$.question_for')=?2 ORDER BY id")?;
        let replies = query
            .query_map(params![update.task, attempt], |r| r.get::<_, String>(0))?
            .map(|r| store::decode::<AttemptChapter>(r?))
            .collect::<Result<Vec<_>>>()?;
        for reply in replies {
            let rows = rows(
                update.db,
                update.task,
                Some(reply.attempt_id),
                if reply.ended_ms.is_none() {
                    PROGRESS_ROWS
                } else {
                    i64::MAX as usize
                },
            )?;
            let refs = rows.iter().map(|(_, _, row)| row).collect::<Vec<_>>();
            if let Item::Branch { branch: answer } = input.section(&reply, &refs, true, true) {
                if let Some(question) = reply
                    .question_id
                    .and_then(|id| branch.replies.iter_mut().find(|q| q.id == id))
                {
                    question.attempts.push(answer);
                } else {
                    // Older attempts predate accepted-question identities.
                    branch.replies.push(super::RoleReply {
                        id: -reply.attempt_id,
                        question: answer.title.clone(),
                        attempts: vec![answer],
                    });
                }
            }
        }
    }
    update.unit(&format!("chapter-{attempt}"), values)
}
fn project_question(update: &mut Update<'_>, input: &mut Input) -> Result<()> {
    // A question can cite the most recent matching provider wait, even when its
    // chapter lies outside the opened page. This lookup stays in the core.
    input.rows = if let Some(question) = &input.question {
        update.db.query_row("SELECT data FROM thread_rows WHERE task_id=?1 AND json_extract(data,'$.kind')='waiting' AND json_extract(data,'$.text')=?2 AND attempt_id IS NOT NULL ORDER BY ordinal DESC LIMIT 1", params![update.task,question], |r| r.get::<_, String>(0)).optional()?.map(store::decode).transpose()?.into_iter().collect()
    } else {
        vec![]
    };
    update.unit(
        "question",
        input
            .question()
            .map(|item| (i64::MAX, item))
            .into_iter()
            .collect(),
    )
}

fn refresh_facts(
    db: &Connection,
    task: i64,
    entries: &[TimelineEntry],
    context: &mut ContextFacts,
) -> Result<Refreshed> {
    let (chapters, messages) = crate::timeline::page_facts(db, task, entries)?;
    let mut dirty = BTreeSet::new();
    for chapter in chapters {
        let previous: Option<String> = db
            .query_row(
                "SELECT data FROM thread_facts WHERE task_id=?1 AND kind='chapter' AND id=?2",
                params![task, chapter.attempt_id],
                |r| r.get(0),
            )
            .optional()?;
        if save_fact(db, task, "chapter", chapter.attempt_id, &chapter)? {
            if chapter.ended_ms.is_some()
                && previous
                    .map(store::decode::<AttemptChapter>)
                    .transpose()?
                    .is_none_or(|c| c.ended_ms.is_none())
            {
                context.changes_revision += 1;
            }
            dirty.insert(chapter.attempt_id);
        }
    }
    let mut messages_changed = false;
    for message in messages {
        messages_changed |= save_fact(db, task, "message", message.message_id, &message)?;
    }
    Ok(Refreshed {
        chapters: dirty,
        messages_changed,
    })
}
/// What new facts change: chapters to project again, and whether a message
/// fact changed, which root rows show.
#[derive(Default)]
struct Refreshed {
    chapters: BTreeSet<i64>,
    messages_changed: bool,
}

/// Invoked by `timeline::append` inside its caller's transaction. Existing tasks
/// without materialized items are left for the one-time opening backfill.
pub(crate) fn append(db: &Connection, task: i64, entry: &TimelineEntry) -> Result<()> {
    let before = saved_context(db, task)?;
    if before.is_none() && entry.seq != 1 {
        return Ok(());
    }
    let fresh = before.is_none();
    let mut next = match (&entry.stream, &before) {
        (Some(_), Some(before)) => before.clone(),
        _ => context(db, task)?,
    };
    next.changes_revision = before.as_ref().map_or(0, |c| c.changes_revision);
    if fresh {
        db.execute(
            "INSERT INTO thread_heads(task_id,context) VALUES(?1,?2)",
            params![task, store::encode(&next)?],
        )?;
    }
    PendingRow::start(db, task, entry, Row::key(entry))?.save(db, task)?;
    let refreshed = if entry.stream.is_none() || fresh {
        refresh_facts(db, task, std::slice::from_ref(entry), &mut next)?
    } else {
        Refreshed::default()
    };
    let mut dirty = refreshed.chapters;
    dirty.extend(entry.source.as_ref().map(|s| s.attempt_id));
    let mut input = match (&entry.stream, &entry.source) {
        (Some(_), Some(source)) if !fresh => stream_input(db, task, &next, source.attempt_id)?,
        _ => input(db, task, &next)?,
    };
    let mut update = Update::try_new(db, task)?;
    if fresh
        || before
            .as_ref()
            .is_some_and(|c| c.lead_role != next.lead_role)
    {
        dirty.extend(input.chapters.keys());
    } else if before
        .as_ref()
        .is_some_and(|c| c.running != next.running || c.question != next.question)
    {
        dirty.extend(input.turn_dependents());
    }
    // An admitted Lead chapter changes other Leads only through the last Lead
    // (final-answer form), the role's first chapter (plan form) and, for a
    // conversation chapter, the last Lead's attribution. Redo counts depend
    // only on chapters that started earlier. An admitted child changes no Lead.
    if matches!(entry.payload, Some(TimelinePayload::Assignment { .. })) {
        if let Some(admitted) = entry
            .source
            .as_ref()
            .and_then(|s| input.chapters.get(&s.attempt_id))
            .filter(|c| input.is_lead(c))
        {
            let id = admitted.attempt_id;
            let role = &admitted.source.role;
            if input.last_lead() == Some(id) {
                dirty.extend(
                    input
                        .chapters
                        .range(..id)
                        .rev()
                        .find(|(_, c)| input.is_lead(c))
                        .map(|(id, _)| *id),
                );
            }
            if input.first(role) == Some(id) {
                dirty.extend(
                    input
                        .chapters
                        .values()
                        .filter(|c| c.attempt_id != id && &c.source.role == role)
                        .min_by_key(|c| (c.started_ms, c.attempt_id))
                        .map(|c| c.attempt_id),
                );
            }
            if admitted.source.function.as_deref() == Some("__lead_conversation") {
                dirty.extend(input.last_lead());
            }
        }
    }
    for attempt in dirty {
        project_chapter(&mut update, &input, attempt)?;
    }
    let refresh_opening = fresh
        || refreshed.messages_changed
        || matches!(entry.payload, Some(TimelinePayload::MessageDelivery { .. }))
        || before.as_ref().is_some_and(|c| c.task != next.task);
    if refresh_opening || entry.source.is_none() {
        let roots = if refresh_opening {
            rows(db, task, None, i64::MAX as usize)?
        } else {
            row(db, task, &Row::key(entry))?
                .map(|row| (entry.seq, entry.seq, row))
                .into_iter()
                .collect()
        };
        for (ordinal, _, row) in roots {
            update.unit(
                &format!("row-{}", row.id),
                input
                    .trunk_level(&row)
                    .map(|item| (ordinal, item))
                    .into_iter()
                    .collect(),
            )?;
        }
    }
    update.unit(
        "gap",
        next.history_gap
            .then(|| {
                (
                    0,
                    Item::Gap {
                        id: "gap".into(),
                        text: "Some earlier history isn't shown".into(),
                    },
                )
            })
            .into_iter()
            .collect(),
    )?;
    project_question(&mut update, &mut input)?;
    // Queue receipts may change without producing a visible item.
    let metadata_changed = fresh
        || before.as_ref().is_some_and(|c| c != &next)
        || matches!(entry.payload, Some(TimelinePayload::MessageDelivery { .. }))
        || matches!(entry.reference, Some(TimelineReference::Message(_)));
    update.finish(&next, metadata_changed)
}

/// Workflow-only transitions can change the pending question without appending
/// another journal row. They still publish items in the state transaction.
pub(crate) fn refresh(db: &Connection, task: i64) -> Result<()> {
    let Some(before) = saved_context(db, task)? else {
        return Ok(());
    };
    let mut next = context(db, task)?;
    next.changes_revision = before.changes_revision;
    if before == next {
        return Ok(());
    }
    recontext(db, task, next)
}

fn recontext(db: &Connection, task: i64, next: ContextFacts) -> Result<()> {
    reproject(db, task, next, true)
}
/// Projects the question card and, with `whole`, every chapter and root row;
/// otherwise only the chapters a new running flag or question changes.
fn reproject(db: &Connection, task: i64, next: ContextFacts, whole: bool) -> Result<()> {
    let mut input = input(db, task, &next)?;
    let mut update = Update::try_new(db, task)?;
    let chapters = if whole {
        input.chapters.keys().copied().collect()
    } else {
        input.turn_dependents()
    };
    for attempt in chapters {
        project_chapter(&mut update, &input, attempt)?;
    }
    let roots = if whole {
        rows(db, task, None, i64::MAX as usize)?
    } else {
        Vec::new()
    };
    for (ordinal, _, row) in roots {
        update.unit(
            &format!("row-{}", row.id),
            input
                .trunk_level(&row)
                .map(|item| (ordinal, item))
                .into_iter()
                .collect(),
        )?;
    }
    project_question(&mut update, &mut input)?;
    update.finish(&next, true)
}

// Runtime liveness alone is not evidence that a captured block ended: a host
// snapshot can briefly precede its final stream event. Match the journal page's
// original rule using only the persisted capture boundary and terminal state.
fn interruption_pending(db: &Connection, task: i64) -> Result<bool> {
    db.query_row(
        &format!("SELECT EXISTS(SELECT 1 FROM thread_rows r INDEXED BY thread_rows_streaming JOIN timeline_heads h ON h.task_id=r.task_id WHERE r.task_id=?1 AND json_extract(r.data,'$.status')='streaming' AND {} AND (h.capture_open=0 OR {ENDED_TASK}))", settled_row()),
        [task],
        |r| r.get(0),
    ).map_err(Into::into)
}
/// SQL for a thread row `r` whose task has ended.
const ENDED_TASK: &str = "EXISTS(SELECT 1 FROM tasks t WHERE t.id=r.task_id AND json_extract(t.state,'$') IN ('Blocked','Interrupted','Completed'))";
/// SQL for a thread row `r` that can stop streaming: a role call still running
/// streams across the Lead's turns until it or its task ends.
fn settled_row() -> String {
    format!(
        "({ENDED_TASK} OR NOT EXISTS(SELECT 1 FROM attempts WHERE id=r.attempt_id AND {}))",
        store::RUNNING_ROLE_CALL
    )
}
fn interrupt_rows(db: &Connection, task: i64) -> Result<BTreeSet<i64>> {
    if !interruption_pending(db, task)? {
        return Ok(BTreeSet::new());
    }
    mark_interrupted(db, task)
}
/// Marks the task's streaming rows interrupted and returns their attempts.
fn mark_interrupted(db: &Connection, task: i64) -> Result<BTreeSet<i64>> {
    // The predicate must match the partial index, or INDEXED BY fails.
    let attempts = db.prepare(&format!("UPDATE thread_rows AS r INDEXED BY thread_rows_streaming SET data=json_set(data,'$.status','interrupted') WHERE task_id=?1 AND json_extract(data,'$.status')='streaming' AND {} RETURNING attempt_id", settled_row()))?
        .query_map([task], |r| r.get::<_, Option<i64>>(0))?
        .filter_map(Result::transpose)
        .collect::<rusqlite::Result<BTreeSet<i64>>>()?;
    Ok(attempts)
}
fn interrupt_items(db: &Connection, task: i64) -> Result<()> {
    let attempts = interrupt_rows(db, task)?;
    if attempts.is_empty() {
        return Ok(());
    }
    let context = saved_context(db, task)?.context("missing thread context")?;
    let input = input(db, task, &context)?;
    let mut update = Update::try_new(db, task)?;
    for attempt in attempts {
        project_chapter(&mut update, &input, attempt)?;
    }
    update.finish(&context, false)
}

fn replay_rows(
    db: &Connection,
    task: i64,
    entries: impl Iterator<Item = Result<TimelineEntry>>,
) -> Result<Vec<TimelineEntry>> {
    let mut referenced = vec![];
    let mut pending: Option<PendingRow> = None;
    for entry in entries {
        let entry = entry?;
        let id = Row::key(&entry);
        if let Some(current) = pending.as_mut().filter(|r| r.value.id == id) {
            current.value.apply(&entry);
        } else {
            if let Some(previous) = pending.take() {
                previous.save(db, task)?;
            }
            pending = Some(PendingRow::start(db, task, &entry, id)?);
        }
        if entry.stream.is_none() {
            referenced.push(entry);
        }
    }
    if let Some(last) = pending {
        last.save(db, task)?;
    }
    Ok(referenced)
}

fn initialize(db: &Connection, task: i64) -> Result<()> {
    if saved_context(db, task)?.is_some() {
        return Ok(());
    }
    let mut context = context(db, task)?;
    db.execute(
        "INSERT INTO thread_heads(task_id,context) VALUES(?1,?2)",
        params![task, store::encode(&context)?],
    )?;
    // Read each raw record once. Stream assembly happens before display-item
    // paging, so a page edge never cuts a role or streaming response in half.
    let mut query =
        db.prepare("SELECT data FROM timeline_entries WHERE task_id=?1 ORDER BY seq")?;
    let entries = query.query_map([task], |r| r.get::<_, String>(0))?;
    let referenced = replay_rows(db, task, entries.map(|entry| store::decode(entry?)))?;
    refresh_facts(db, task, &referenced, &mut context)?;
    interrupt_rows(db, task)?;
    recontext(db, task, context.clone())?;
    if context.history_gap {
        let mut update = Update::try_new(db, task)?;
        update.unit(
            "gap",
            vec![(
                0,
                Item::Gap {
                    id: "gap".into(),
                    text: "Some earlier history isn't shown".into(),
                },
            )],
        )?;
        update.finish(&context, false)?;
    }
    Ok(())
}

/// Projects every chapter and root row again from the saved facts.
#[cfg(test)]
pub(super) fn reproject_all(db: &Connection, task: i64) -> Result<()> {
    let context = saved_context(db, task)?.context("missing thread context")?;
    recontext(db, task, context)
}
/// Saves a changed chapter fact and projects that chapter, as an appended
/// entry does through `refresh_facts`.
#[cfg(test)]
pub(super) fn update_chapter_fixture(
    db: &Connection,
    task: i64,
    chapter: &AttemptChapter,
) -> Result<()> {
    save_fact(db, task, "chapter", chapter.attempt_id, chapter)?;
    let context = saved_context(db, task)?.context("missing thread context")?;
    let input = input(db, task, &context)?;
    let mut update = Update::try_new(db, task)?;
    project_chapter(&mut update, &input, chapter.attempt_id)?;
    update.finish(&context, false)
}
#[cfg(test)]
pub(super) fn replay_fixture(
    db: &Connection,
    task: i64,
    page: &TimelinePage,
    lead: &str,
) -> Result<()> {
    discard(db, task)?;
    let mut task_fact = page.task.clone();
    task_fact.id = task;
    let context = ContextFacts {
        task: task_fact,
        lead_role: Some(lead.into()),
        running: false,
        question: None,
        history_gap: page.prior_history_unavailable,
        changes_revision: 0,
    };
    db.execute(
        "INSERT INTO thread_heads(task_id,context) VALUES(?1,?2)",
        params![task, store::encode(&context)?],
    )?;
    replay_rows(db, task, page.entries.iter().cloned().map(Ok))?;
    if !page.capture_unfinished {
        mark_interrupted(db, task)?;
    }
    for chapter in &page.chapters {
        save_fact(db, task, "chapter", chapter.attempt_id, chapter)?;
    }
    for message in &page.messages {
        save_fact(db, task, "message", message.message_id, message)?;
    }
    recontext(db, task, context)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct QueuedMessage {
    #[serde(flatten)]
    pub receipt: MessageDelivery,
    pub files: Vec<super::MessageFile>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_text: Option<String>,
}

fn queued(db: &Connection, task: i64) -> Result<Vec<QueuedMessage>> {
    let mut query = db.prepare_cached(&format!(
        "SELECT data FROM thread_facts INDEXED BY thread_pending_messages WHERE task_id=?1 AND {PENDING_MESSAGE} ORDER BY id"
    ))?;
    let rows = query.query_map([task], |row| row.get::<_, String>(0))?;
    rows.map(|raw| {
        let mut receipt: MessageDelivery = store::decode(raw?)?;
        let text = receipt.text.as_deref().unwrap_or_default();
        let (body, files) = super::message_parts(text);
        let expected_text = (body != text)
            .then(|| body.to_owned())
            .and_then(|body| receipt.text.replace(body));
        Ok(QueuedMessage {
            receipt,
            files,
            expected_text,
        })
    })
    .collect()
}
fn head(db: &Connection, task: i64) -> Result<(i64, usize)> {
    db.query_row(
        "SELECT revision,total FROM thread_heads WHERE task_id=?1",
        [task],
        |r| Ok((r.get(0)?, r.get::<_, i64>(1)? as usize)),
    )
    .map_err(Into::into)
}
fn read_items(
    db: &Connection,
    task: i64,
    filter: &str,
    ordinal: Option<i64>,
    count: usize,
) -> Result<Vec<ThreadItem>> {
    db.prepare(&format!("SELECT id,ordinal,revision,data FROM thread_items WHERE task_id=?1 AND data IS NOT NULL AND {filter} LIMIT ?3"))?
        .query_map(params![task, ordinal, count as i64], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?, r.get::<_, String>(3)?)))?
        .map(|r| { let (id, ordinal, revision, raw) = r?; Ok(store::decode::<Content>(raw)?.item(id, ordinal, revision)) })
        .collect()
}
fn exists(db: &Connection, task: i64, filter: &str, ordinal: i64) -> Result<bool> {
    Ok(db.query_row(
        &format!("SELECT EXISTS(SELECT 1 FROM thread_items WHERE task_id=?1 AND data IS NOT NULL AND {filter})"),
        params![task, ordinal],
        |r| r.get(0),
    )?)
}
// The open question sorts last in existing databases. JavaScript cannot
// round-trip i64::MAX, so pages, changes and find share a safe cursor.
const QUESTION_ORDINAL: i64 = (1 << 53) - 1;
fn display_ordinal(ordinal: i64) -> i64 {
    if ordinal == i64::MAX {
        QUESTION_ORDINAL
    } else {
        ordinal
    }
}
fn stored_ordinal(ordinal: i64) -> i64 {
    if ordinal == QUESTION_ORDINAL {
        i64::MAX
    } else {
        ordinal
    }
}

const BEFORE: &str = "(?2 IS NULL OR ordinal<?2) ORDER BY ordinal DESC";
const FROM: &str = "ordinal>=?2 ORDER BY ordinal";
// Which pages a page shows: `around` holds items both sides of an ordinal, so
// the items after it may also be missing.
#[derive(Clone, Copy)]
enum Reach {
    Before(Option<i64>),
    After(i64),
    Around(i64),
}
// Read snapshot availability for the displayed runs, including thread rows
// written before a solo task was handed to a team. No Git or CLI calls.
fn rewind_roles(db: &Connection, task: i64, items: &mut [ThreadItem]) -> Result<()> {
    let mut lookup = db.prepare_cached(
        "SELECT coalesce(json_extract(f.data,'$.role_name'), json_extract(f.data,'$.source.role'))
         FROM thread_facts f WHERE f.task_id=?1 AND f.kind='chapter' AND f.id=?2
         AND EXISTS(SELECT 1 FROM checkpoints WHERE task_id=?1 AND json_extract(data,'$.attempt_id')=?2
           AND json_extract(data,'$.workspace_snapshot.phase')='start'
           AND json_extract(data,'$.workspace_snapshot.commit') IS NOT NULL)")?;
    for item in items {
        if let Item::Lead { lead } = &mut item.value {
            if lead.ended_ms.is_some() {
                lead.rewind_role = lookup
                    .query_row(params![task, lead.attempt_id], |row| row.get(0))
                    .optional()?;
            }
        }
    }
    Ok(())
}

fn read_page(db: &Connection, task: i64, reach: Reach, count: usize) -> Result<ThreadPage> {
    ensure!(
        (1..=200).contains(&count),
        "thread item count must be between 1 and 200"
    );
    let (head_revision, total) = head(db, task)?;
    let mut items = match reach {
        Reach::Before(before) => {
            let before = before.map(stored_ordinal);
            let mut items = read_items(db, task, BEFORE, before, count)?;
            items.reverse();
            items
        }
        Reach::After(after) => read_items(
            db,
            task,
            "ordinal>?2 ORDER BY ordinal",
            Some(stored_ordinal(after)),
            count,
        )?,
        Reach::Around(ordinal) => {
            let ordinal = stored_ordinal(ordinal);
            let mut items = read_items(db, task, BEFORE, Some(ordinal), count / 2)?;
            items.reverse();
            let rest = count - items.len();
            items.extend(read_items(db, task, FROM, Some(ordinal), rest)?);
            items
        }
    };
    let has_earlier = match items.first() {
        Some(first) => exists(db, task, "ordinal<?2", first.ordinal)?,
        None => false,
    };
    let has_later = match (reach, items.last()) {
        (Reach::Before(_), _) => None,
        (_, Some(last)) => Some(exists(db, task, "ordinal>?2", last.ordinal)?),
        (_, None) => Some(false),
    };
    for item in &mut items {
        item.ordinal = display_ordinal(item.ordinal);
    }
    rewind_roles(db, task, &mut items)?;
    Ok(ThreadPage {
        items,
        deleted: vec![],
        total,
        head_revision,
        has_earlier,
        has_later,
        queued: queued(db, task)?,
        changes_revision: saved_context(db, task)?
            .context("The thread context is missing")?
            .changes_revision,
    })
}
// Reject impossible matches before decoding a row or passing Markdown to the
// page. Formatting can interrupt a word but cannot reorder its characters.
// Entities and URLs can introduce characters, so keep them for the parser.
fn may_show(source: &str, letters: &[char]) -> bool {
    let mut rest = source.chars();
    for &letter in letters {
        if !rest.any(|c| {
            c.eq_ignore_ascii_case(&letter)
                || (!c.is_ascii() && c.to_lowercase().any(|l| l == letter))
        }) {
            return source.contains('&')
                || source.contains('%')
                || (source.contains("--") && source.to_ascii_lowercase().contains("xn--"));
        }
    }
    true
}

// Product decision: hand off at most 256 KiB of Markdown at a time, plus the
// item crossing the limit. A Markdown block must keep its reference links.
const FIND_PAGE_BYTES: usize = 256 * 1024;

fn find(db: &Connection, task: i64, query: &str, after: Option<&str>) -> Result<ThreadMatches> {
    let words = query.trim().to_lowercase();
    let mut page = ThreadMatches::default();
    if words.is_empty() {
        return Ok(page);
    }
    let letters: Vec<char> = words
        .chars()
        // Spaces can come from line breaks and case can depend on surrounding marks.
        .filter(|c| c.is_ascii_graphic() || (c.is_alphanumeric() && c.to_uppercase().eq([*c])))
        .collect();
    // Keep the scan in primary key order. The cursor is the last key read,
    // independent of the display order used for navigation.
    let mut query = db.prepare(
        "SELECT id,ordinal,data FROM thread_items WHERE task_id=?1 AND id>?2 AND data IS NOT NULL ORDER BY id",
    )?;
    let mut rows = query.query(params![task, after.unwrap_or_default()])?;
    let mut bytes = 0;
    while let Some(row) = rows.next()? {
        let raw = row.get_ref(2)?.as_str()?;
        if !may_show(raw, &letters) {
            continue;
        }
        let item = serde_json::from_str::<Words>(raw)?;
        let shown = item.shown();
        let count = shown
            .plain
            .iter()
            .map(|text| text.to_lowercase().matches(words.as_str()).count())
            .sum();
        let mut markdown = Vec::new();
        for text in shown.markdown {
            if may_show(text, &letters) {
                bytes += text.len();
                markdown.push(text.to_owned());
            }
        }
        if count > 0 || !markdown.is_empty() {
            let id: String = row.get(0)?;
            if bytes >= FIND_PAGE_BYTES {
                page.next = Some(id.clone());
            }
            page.matches.push(ThreadMatch {
                id,
                ordinal: display_ordinal(row.get(1)?),
                count,
                markdown,
            });
            if page.next.is_some() {
                break;
            }
        }
    }
    page.matches.sort_by_key(|m| m.ordinal);
    Ok(page)
}
impl Store {
    fn settle_thread_streams(&self, task: i64) -> Result<()> {
        if !interruption_pending(&self.db, task)? {
            return Ok(());
        }
        let tx = rusqlite::Transaction::new_unchecked(
            &self.db,
            rusqlite::TransactionBehavior::Immediate,
        )?;
        interrupt_items(&tx, task)?;
        tx.commit()?;
        Ok(())
    }
    pub fn thread_open(&self, task_id: i64, count: usize) -> Result<ThreadPage> {
        crate::trash::ensure_active(&self.db, task_id)?;
        if saved_context(&self.db, task_id)?.is_none() {
            let tx = rusqlite::Transaction::new_unchecked(
                &self.db,
                rusqlite::TransactionBehavior::Immediate,
            )?;
            initialize(&tx, task_id)?;
            tx.commit()?;
        }
        self.thread_read(task_id, Reach::Before(None), count)
    }
    pub fn thread_earlier(
        &self,
        task_id: i64,
        before_ordinal: i64,
        count: usize,
    ) -> Result<ThreadPage> {
        self.thread_read(task_id, Reach::Before(Some(before_ordinal)), count)
    }
    pub fn thread_later(
        &self,
        task_id: i64,
        after_ordinal: i64,
        count: usize,
    ) -> Result<ThreadPage> {
        self.thread_read(task_id, Reach::After(after_ordinal), count)
    }
    /// Items on both sides of an ordinal, for a match or message far from the loaded pages.
    pub fn thread_around(&self, task_id: i64, ordinal: i64, count: usize) -> Result<ThreadPage> {
        self.thread_read(task_id, Reach::Around(ordinal), count)
    }
    fn thread_read(&self, task_id: i64, reach: Reach, count: usize) -> Result<ThreadPage> {
        crate::trash::ensure_active(&self.db, task_id)?;
        self.settle_thread_streams(task_id)?;
        let tx = self.db.unchecked_transaction()?;
        let page = read_page(&tx, task_id, reach, count)?;
        tx.commit()?;
        Ok(page)
    }
    /// The whole conversation as Markdown, for copying it: every saved item,
    /// loaded on the page or not. `lead_name` signs the Lead's words.
    pub fn thread_markdown(&self, task_id: i64, lead_name: &str) -> Result<String> {
        crate::trash::ensure_active(&self.db, task_id)?;
        let mut query = self.db.prepare(
            "SELECT data FROM thread_items WHERE task_id=?1 AND data IS NOT NULL ORDER BY ordinal",
        )?;
        let mut parts = vec![];
        let mut named = false;
        for raw in query.query_map([task_id], |r| r.get::<_, String>(0))? {
            store::decode::<Words>(raw?)?.markdown(lead_name, &mut named, &mut parts);
        }
        Ok(parts.join("\n\n"))
    }
    pub fn thread_find(
        &self,
        task_id: i64,
        query: &str,
        after: Option<&str>,
    ) -> Result<ThreadMatches> {
        crate::trash::ensure_active(&self.db, task_id)?;
        find(&self.db, task_id, query, after)
    }
    /// The ordinal of the role call an attempt of this task belongs to: the
    /// call itself, or the call a direct reply answers. None for a Lead
    /// attempt, another task's attempt or an unknown id.
    pub fn thread_call(&self, task_id: i64, attempt_id: i64) -> Result<Option<i64>> {
        crate::trash::ensure_active(&self.db, task_id)?;
        Ok(self
            .db
            .query_row(
                "SELECT i.ordinal FROM thread_facts f JOIN thread_items i ON i.task_id=f.task_id
                 AND i.id='branch-'||coalesce(json_extract(f.data,'$.question_for'),f.id)
                 WHERE f.task_id=?1 AND f.kind='chapter' AND f.id=?2 AND i.data IS NOT NULL",
                params![task_id, attempt_id],
                |r| r.get(0),
            )
            .optional()?)
    }
    pub fn thread_changes(&self, task_id: i64, since_revision: i64) -> Result<ThreadChanges> {
        crate::trash::ensure_active(&self.db, task_id)?;
        self.settle_thread_streams(task_id)?;
        let tx = self.db.unchecked_transaction()?;
        let (head_revision, total) = head(&tx, task_id)?;
        ensure!(
            (0..=head_revision).contains(&since_revision),
            "thread revision is outside saved history"
        );
        let mut items = vec![];
        let mut deleted = vec![];
        let mut query = tx.prepare("SELECT id,ordinal,revision,data FROM thread_items WHERE task_id=?1 AND revision>?2 ORDER BY ordinal")?;
        for row in query.query_map(params![task_id, since_revision], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, Option<String>>(3)?,
            ))
        })? {
            let (id, ordinal, revision, raw) = row?;
            if let Some(raw) = raw {
                items.push(store::decode::<Content>(raw)?.item(
                    id,
                    display_ordinal(ordinal),
                    revision,
                ));
            } else {
                deleted.push(id);
            }
        }
        drop(query);
        rewind_roles(&tx, task_id, &mut items)?;
        let changes = ThreadChanges {
            items,
            deleted,
            total,
            head_revision,
            has_earlier: None,
            queued: queued(&tx, task_id)?,
            changes_revision: saved_context(&tx, task_id)?
                .context("The thread context is missing")?
                .changes_revision,
        };
        tx.commit()?;
        Ok(changes)
    }
    /// Runtime liveness is not recoverable from saved `TaskState`. The host supplies
    /// its guarded control snapshot before reading the materialized thread.
    pub fn thread_runtime(
        &self,
        task_id: i64,
        running: bool,
        question: Option<&str>,
    ) -> Result<()> {
        if saved_context(&self.db, task_id)?
            .is_some_and(|c| c.running == running && c.question.as_deref() == question)
            && !interruption_pending(&self.db, task_id)?
        {
            return Ok(());
        }
        let tx = rusqlite::Transaction::new_unchecked(
            &self.db,
            rusqlite::TransactionBehavior::Immediate,
        )?;
        initialize(&tx, task_id)?;
        interrupt_items(&tx, task_id)?;
        let mut next = saved_context(&tx, task_id)?.context("The thread context is missing")?;
        if next.running != running || next.question.as_deref() != question {
            next.running = running;
            next.question = question.map(str::to_owned);
            reproject(&tx, task_id, next, false)?;
        }
        tx.commit()?;
        Ok(())
    }
}
