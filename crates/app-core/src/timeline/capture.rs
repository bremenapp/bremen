use super::{
    ensure, presentation, store, Attempt, Connection, Duration, Result, Store, TimelineEntry,
    TimelineKind, TimelinePayload, TimelineReference, TimelineSource, TimelineStream, TEXT_LIMIT,
};
use crate::content::{ContentEvent, ContentKind, ContentOperation, ContentStatus};
use crate::orchestration::{Activity, Status};
use crate::providers::EventView;
use rusqlite::OptionalExtension;
use std::collections::{BTreeMap, BTreeSet};
use std::time::Instant;

/// Each open stream has at most one 8 KiB chunk pending, and at most
/// `PENDING_STREAMS` streams wait at once. The Lead and its roles stream into
/// one store, so one shared chunk would commit every delta of interleaved
/// streams on its own. There is no subscriber queue and no background thread;
/// the execution pump flushes every pending chunk together, in arrival order,
/// on time, size and boundaries.
const PENDING_STREAMS: usize = 16;
/// How long `flush_timeline_due` holds streamed text before it commits.
const FLUSH_EVERY: Duration = Duration::from_millis(200);
pub(crate) struct Capture {
    pending: Vec<(i64, String, TimelineEntry)>,
    pub(super) since: Instant,
    active: BTreeMap<String, (i64, TimelineEntry)>,
}
impl Default for Capture {
    fn default() -> Self {
        Self {
            pending: Vec::new(),
            since: Instant::now(),
            active: BTreeMap::new(),
        }
    }
}
/// The task's role calls still running. Their blocks stay open across the
/// Lead's turns.
fn running_role_calls(db: &Connection, task_id: i64) -> Result<BTreeSet<i64>> {
    db.prepare(&format!(
        "SELECT id FROM attempts WHERE task_id=?1 AND {}",
        store::RUNNING_ROLE_CALL
    ))?
    .query_map([task_id], |r| r.get(0))?
    .collect::<rusqlite::Result<_>>()
    .map_err(Into::into)
}
fn interrupt_saved_content(db: &Connection, task_id: i64) -> Result<()> {
    // After a restart there is no in-memory active map. Fold the capture
    // before opening the next one, and persist the missing interruption ends
    // of every block but a running role call's.
    let running = running_role_calls(db, task_id)?;
    let mut open = BTreeMap::new();
    let mut query =
        db.prepare("SELECT data FROM timeline_entries WHERE task_id=?1 AND seq>(SELECT capture_start_seq FROM timeline_heads WHERE task_id=?1) ORDER BY seq")?;
    for raw in query.query_map([task_id], |row| row.get::<_, String>(0))? {
        let e: TimelineEntry = store::decode(raw?)?;
        let Some(stream) = &e.stream else { continue };
        let owner = e.source.as_ref().map(|s| s.attempt_id);
        if owner.is_some_and(|id| running.contains(&id)) {
            continue;
        }
        let key = serde_json::to_string(&(owner, &stream.turn_id, &stream.item_id, e.kind))?;
        if stream.status == ContentStatus::Streaming {
            open.insert(key, e);
        } else {
            open.remove(&key);
        }
    }
    drop(query);
    for (_, mut e) in open {
        e.text.clear();
        e.at_ms = 0;
        let stream = e
            .stream
            .as_mut()
            .expect("Only entries with stream metadata enter the active capture");
        stream.operation = ContentOperation::End;
        stream.status = ContentStatus::Interrupted;
        stream.ended_ms = Some(store::now()?);
        super::append(db, task_id, e)?;
    }
    Ok(())
}
impl Store {
    pub(crate) fn begin_timeline_turn(&mut self, task_id: i64) -> Result<()> {
        self.finish_content(task_id, None, ContentStatus::Interrupted)?;
        self.flush_timeline()?;
        // Reserve the writer before reading the capture head. Independent
        // conversations may commit between a deferred read and its write.
        let tx = self
            .db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let open: bool = tx.query_row(
            "SELECT capture_open FROM timeline_heads WHERE task_id=?1",
            [task_id],
            |r| r.get(0),
        )?;
        interrupt_saved_content(&tx, task_id)?;
        if open {
            super::append(
                &tx,
                task_id,
                super::entry(
                    TimelineKind::Gap,
                    "The last commentary or output from the previous execution may not have been fully saved.".into(),
                ),
            )?;
        }
        tx.execute(
            // A role call still running keeps its blocks open from before
            // this turn, so the next fold starts where they may have begun.
            &format!("UPDATE timeline_heads SET capture_open=1,capture_start_seq=CASE WHEN EXISTS(SELECT 1 FROM attempts WHERE task_id=?1 AND {}) THEN capture_start_seq ELSE seq END WHERE task_id=?1", store::RUNNING_ROLE_CALL),
            [task_id],
        )?;
        tx.commit()?;

        Ok(())
    }
    pub(crate) fn end_timeline_turn(&mut self, task_id: i64) -> Result<()> {
        self.finish_content(task_id, None, ContentStatus::Interrupted)?;
        self.flush_timeline()?;
        self.db.execute(
            "UPDATE timeline_heads SET capture_open=0 WHERE task_id=?1",
            [task_id],
        )?;
        Ok(())
    }
    pub(crate) fn flush_timeline_due(&mut self) -> Result<()> {
        if self.capture.since.elapsed() >= FLUSH_EVERY {
            self.flush_timeline()?;
        }
        Ok(())
    }
    /// How long until held entries fall due for `flush_timeline_due`; None
    /// when nothing is held.
    pub(crate) fn timeline_due_in(&self) -> Option<Duration> {
        (!self.capture.pending.is_empty())
            .then(|| FLUSH_EVERY.saturating_sub(self.capture.since.elapsed()))
    }
    pub(crate) fn flush_timeline(&mut self) -> Result<()> {
        if !self.capture.pending.is_empty() {
            let tx = self.db.transaction()?;
            for (task_id, _, entry) in &self.capture.pending {
                super::append(&tx, *task_id, entry.clone())?;
            }
            tx.commit()?;
            self.capture.pending.clear();
        }
        self.capture.since = Instant::now();
        Ok(())
    }
    pub(crate) fn observe_timeline(&mut self, task_id: i64, value: TimelineEntry) -> Result<()> {
        self.flush_timeline()?;
        let tx = self.db.transaction()?;
        super::append(&tx, task_id, value)?;
        tx.commit()?;
        Ok(())
    }
    fn stream_timeline(
        &mut self,
        a: &Attempt,
        key: String,
        kind: TimelineKind,
        stream: TimelineStream,
        truncated: bool,
        mut text: &str,
    ) -> Result<()> {
        while !text.is_empty() {
            let open = self.capture.pending.iter().position(|(task, k, e)| {
                *task == a.task_id
                    && k == &key
                    && e.source.as_ref().is_some_and(|s| s.attempt_id == a.id)
            });
            let index = if let Some(index) = open {
                index
            } else {
                if self.capture.pending.len() >= PENDING_STREAMS {
                    self.flush_timeline()?;
                }
                let mut e = super::entry(kind, "".into());
                e.stream = Some(stream.clone());
                e.source = Some(TimelineSource {
                    attempt_id: a.id,
                    function: a.assignment.crew.as_ref().and_then(|b| b.function.clone()),
                    role: a.assignment.role.clone(),
                    provider: a.assignment.model.provider.clone(),
                    model: a.assignment.model.model.clone(),
                });
                e.at_ms = store::now()?;
                self.capture.pending.push((a.task_id, key.clone(), e));
                self.capture.pending.len() - 1
            };
            let (_, _, pending) = &mut self.capture.pending[index];
            pending.truncated |= truncated;
            let (part, more) = super::clip(text, TEXT_LIMIT - pending.text.len());
            text = &text[part.len()..];
            pending.text.push_str(&part);
            if pending.text.len() >= TEXT_LIMIT || more {
                self.flush_timeline()?;
            } else {
                self.flush_timeline_due()?;
            }
        }
        Ok(())
    }
    fn capture_content(&mut self, a: &Attempt, content: &ContentEvent) -> Result<()> {
        ensure!(
            !content.turn_id.is_empty()
                && content.turn_id.len() <= 1024
                && !content.item_id.is_empty()
                && content.item_id.len() <= 1024
                && content.part < 256
                && content.text.len() <= 128 * 1024,
            "invalid display content boundary"
        );
        let kind = match content.kind {
            ContentKind::Thinking => TimelineKind::Thinking,
            ContentKind::Commentary => TimelineKind::Explanation,
            ContentKind::Output => TimelineKind::Output,
        };
        let identity =
            serde_json::to_string(&(a.id, &content.turn_id, &content.item_id, content.kind))?;
        let observed = store::now()?;
        let started_ms = self
            .capture
            .active
            .get(&identity)
            .and_then(|(_, e)| e.stream.as_ref())
            .and_then(|s| s.started_ms)
            .or_else(|| (content.operation == ContentOperation::Start).then_some(observed));
        let stream = TimelineStream {
            started_ms,
            ended_ms: (content.status != ContentStatus::Streaming).then_some(observed),
            turn_id: content.turn_id.clone(),
            item_id: content.item_id.clone(),
            part: content.part,
            operation: content.operation,
            status: content.status,
        };
        let mut e = super::entry(kind, "".into());
        e.truncated = content.truncated;
        e.source = Some(TimelineSource {
            attempt_id: a.id,
            function: a.assignment.crew.as_ref().and_then(|b| b.function.clone()),
            role: a.assignment.role.clone(),
            provider: a.assignment.model.provider.clone(),
            model: a.assignment.model.model.clone(),
        });
        e.stream = Some(stream.clone());
        e.at_ms = observed;
        if content.operation == ContentOperation::Start
            && self.capture.active.contains_key(&identity)
        {
            return Ok(());
        }
        if content.operation == ContentOperation::End
            && !self.capture.active.contains_key(&identity)
        {
            return Ok(());
        }
        if content.status == ContentStatus::Streaming {
            ensure!(
                self.capture.active.contains_key(&identity) || self.capture.active.len() < 128,
                "too many open display blocks"
            );
            self.capture
                .active
                .insert(identity.clone(), (a.task_id, e.clone()));
        }
        if content.operation == ContentOperation::Append {
            self.stream_timeline(
                a,
                format!("{identity}:{}", content.part),
                kind,
                stream,
                content.truncated,
                &content.text,
            )?;
        } else {
            self.flush_timeline()?;
            // A completed snapshot may exceed one journal entry. Commit the
            // replacement and continuation chunks together so pages can replay
            // the same block without duplicating the partial stream.
            let tx = self.db.transaction()?;
            let mut remaining = content.text.as_str();
            loop {
                let (part, more) = super::clip(remaining, TEXT_LIMIT);
                remaining = &remaining[part.len()..];
                e.text = part;
                e.stream
                    .as_mut()
                    .expect("Only entries with stream metadata enter the active capture")
                    .status = if more {
                    ContentStatus::Streaming
                } else {
                    content.status
                };
                super::append(&tx, a.task_id, e.clone())?;
                if !more {
                    break;
                }
                e.stream
                    .as_mut()
                    .expect("Only entries with stream metadata enter the active capture")
                    .operation = ContentOperation::Append;
            }
            tx.commit()?;
        }
        if content.status != ContentStatus::Streaming {
            self.capture.active.remove(&identity);
        }
        Ok(())
    }
    /// Ends the open blocks of one attempt, or with `None` every open block of
    /// the task except those of role calls still running: a role call keeps
    /// streaming across the Lead's turns.
    fn finish_content(
        &mut self,
        task_id: i64,
        attempt: Option<i64>,
        status: ContentStatus,
    ) -> Result<()> {
        self.flush_timeline()?;
        if !self
            .capture
            .active
            .values()
            .any(|(task, _)| *task == task_id)
        {
            return Ok(());
        }
        let running = if attempt.is_some() {
            BTreeSet::new()
        } else {
            running_role_calls(&self.db, task_id)?
        };
        let keys: Vec<_> = self
            .capture
            .active
            .iter()
            .filter(|(_, (task, entry))| {
                let owner = entry.source.as_ref().map(|s| s.attempt_id);
                *task == task_id
                    && attempt.map_or_else(
                        || owner.is_none_or(|id| !running.contains(&id)),
                        |attempt| owner == Some(attempt),
                    )
            })
            .map(|(key, _)| key.clone())
            .collect();
        if keys.is_empty() {
            return Ok(());
        }
        let tx = self.db.transaction()?;
        for key in &keys {
            let (_, value) = &self.capture.active[key];
            let mut e = value.clone();
            let stream = e
                .stream
                .as_mut()
                .expect("Only entries with stream metadata enter the active capture");
            stream.operation = ContentOperation::End;
            stream.status = status;
            e.at_ms = store::now()?;
            stream.ended_ms = Some(e.at_ms);
            super::append(&tx, task_id, e)?;
        }
        tx.commit()?;
        for key in keys {
            self.capture.active.remove(&key);
        }
        Ok(())
    }
    pub(crate) fn capture_activity(&mut self, activity: &Activity<'_>) -> Result<()> {
        match activity {
            Activity::Preparing { task_id, request } => {
                let mut e = super::entry(TimelineKind::Task, "Preparing execution".into());
                e.detail = format!(
                    "{} · {} · {}",
                    request.role, request.model.provider, request.model.model
                );
                self.observe_timeline(*task_id, e)?;
            }
            Activity::Settling(a) => {
                let mut e = super::entry(
                    TimelineKind::Cleanup,
                    "Confirming tool and write termination".into(),
                );
                e.source = Some(super::source(&self.db, a.id)?);
                self.observe_timeline(a.task_id, e)?;
            }
            Activity::Status {
                task_id,
                status: Status::QuotaWait { reason, .. },
            } => {
                let mut e = super::entry(
                    TimelineKind::Waiting,
                    "Waiting for usage limit reset".into(),
                );
                e.detail = reason.clone();
                self.observe_timeline(*task_id, e)?;
            }
            Activity::Status {
                task_id,
                status: Status::Paused(cause, reason),
            } => {
                let mut e = super::entry(TimelineKind::Error, "Task paused".into());
                e.payload = Some(TimelinePayload::Problem { cause: *cause });
                // The diagnostic log carries the reason too, for reports without the task.
                crate::diagnostic!("task", "task {task_id} paused: {reason}");
                // A candidate failure just before already says why; say it once.
                self.flush_timeline()?;
                let previous: Option<String> = self
                    .db
                    .query_row(
                        "SELECT json_extract(data,'$.detail') FROM timeline_entries \
                         WHERE task_id=?1 ORDER BY seq DESC LIMIT 1",
                        [task_id],
                        |r| r.get(0),
                    )
                    .optional()?
                    .flatten();
                if !previous.is_some_and(|detail| detail.ends_with(reason.as_str())) {
                    e.detail = reason.clone();
                }
                self.observe_timeline(*task_id, e)?;
            }
            Activity::Assigned(attempt)
                if attempt.parent_attempt.is_some() || attempt.question_for.is_some() =>
            {
                let mut e = super::entry(TimelineKind::Task, "Role session started".into());
                e.source = Some(super::source(&self.db, attempt.id)?);
                e.payload = Some(TimelinePayload::Assignment {
                    instructions: presentation::assigned(&self.db, attempt.task_id, attempt.id)?,
                });
                self.observe_timeline(attempt.task_id, e)?;
            }
            Activity::RoleCall { parent, request } => {
                let crew = self.task_crew_revision(parent.task_id)?;
                let name = &crew.config.role(&request.role)?.name;
                let mut e = super::entry(TimelineKind::Handoff, name.into());
                e.source = Some(super::source(&self.db, parent.id)?);
                e.payload = Some(TimelinePayload::RoleCall {
                    purpose: request.purpose,
                });
                self.observe_timeline(parent.task_id, e)?;
            }
            Activity::Provider { attempt: a, event } => match event.view() {
                EventView::Content(content) => self.capture_content(a, content)?,
                EventView::Plan(plan) => {
                    let mut e = super::entry(TimelineKind::Explanation, "Agent work plan".into());
                    e.detail = plan
                        .iter()
                        .take(16)
                        .map(|(step, status)| {
                            format!(
                                "{} · {}",
                                super::clip(step, 128).0,
                                super::clip(status, 32).0
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("\n");
                    e.source = Some(super::source(&self.db, a.id)?);
                    self.observe_timeline(a.task_id, e)?;
                }
                EventView::ApprovalRequested { title, detail } => {
                    let mut e = super::entry(TimelineKind::Approval, title.into());
                    e.detail = detail;
                    e.source = Some(super::source(&self.db, a.id)?);
                    self.observe_timeline(a.task_id, e)?;
                }
                EventView::ApprovalResolved { title, answers } => {
                    let source = super::source(&self.db, a.id)?;
                    // One entry per answer; a request nothing was recorded for
                    // keeps its title alone.
                    let mut payloads = answers
                        .into_iter()
                        .map(|mut answer| {
                            answer.asked = one_line(&answer.asked);
                            answer.reply = answer.reply.as_deref().map(one_line);
                            Some(TimelinePayload::Approval { answer })
                        })
                        .collect::<Vec<_>>();
                    if payloads.is_empty() {
                        payloads.push(None);
                    }
                    for payload in payloads {
                        let mut e = super::entry(TimelineKind::Approval, title.into());
                        e.source = Some(source.clone());
                        e.payload = payload;
                        self.observe_timeline(a.task_id, e)?;
                    }
                }
                EventView::SubagentProgress { run_id, text } => {
                    let mut e = super::entry(TimelineKind::Tool, "Subagent progress".into());
                    e.detail = text.into();
                    e.source = Some(super::source(&self.db, a.id)?);
                    e.reference = Some(TimelineReference::Tool(run_id));
                    self.observe_timeline(a.task_id, e)?;
                }
                EventView::TurnEnded { completed } => {
                    let status = if completed {
                        ContentStatus::Complete
                    } else {
                        ContentStatus::Interrupted
                    };
                    self.finish_content(a.task_id, Some(a.id), status)?;
                }
                EventView::FinalAnswer {
                    turn_id,
                    item_id,
                    text,
                } => {
                    self.capture_content(
                        a,
                        &ContentEvent::new(
                            turn_id,
                            item_id.into(),
                            ContentKind::Commentary,
                            ContentOperation::Replace,
                            text.into(),
                        ),
                    )?;
                }
                EventView::Pending => {}
                EventView::Other
                | EventView::RequestRetry { .. }
                | EventView::RequestRetryEnded => self.flush_timeline_due()?,
            },
            _ => self.flush_timeline()?,
        }
        Ok(())
    }
}

// The first line of a request's text, bounded like a plan step.
fn one_line(text: &str) -> String {
    let mut lines = text.lines().filter(|l| !l.trim().is_empty());
    let (line, cut) = super::clip(lines.next().unwrap_or_default(), 256);
    if cut || lines.next().is_some() {
        format!("{line} …")
    } else {
        line
    }
}
