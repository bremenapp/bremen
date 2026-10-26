use super::{
    ensure, presentation, store, Attempt, Connection, Duration, Result, Store, TimelineEntry,
    TimelineKind, TimelinePayload, TimelineReference, TimelineSource, TimelineStream, TEXT_LIMIT,
};
use crate::content::{ContentEvent, ContentKind, ContentOperation, ContentStatus};
use crate::orchestration::{Activity, ProviderEvent, Status};
use rusqlite::OptionalExtension;
use std::collections::BTreeMap;
use std::time::Instant;

/// At most one 8 KiB stream chunk is pending. There is no subscriber queue and
/// no background thread; the execution pump flushes on time, size and boundaries.
pub(crate) struct Capture {
    pending: Option<(i64, String, TimelineEntry)>,
    pub(super) since: Instant,
    active: BTreeMap<String, (i64, TimelineEntry)>,
}
impl Default for Capture {
    fn default() -> Self {
        Self {
            pending: None,
            since: Instant::now(),
            active: BTreeMap::new(),
        }
    }
}
fn interrupt_saved_content(db: &Connection, task_id: i64) -> Result<()> {
    // After a restart there is no in-memory active map. Fold only the interrupted capture
    // before opening the next capture, and persist the missing interruption ends.
    let mut open = BTreeMap::new();
    let mut query =
        db.prepare("SELECT data FROM timeline_entries WHERE task_id=?1 AND seq>(SELECT capture_start_seq FROM timeline_heads WHERE task_id=?1) ORDER BY seq")?;
    for raw in query.query_map([task_id], |row| row.get::<_, String>(0))? {
        let e: TimelineEntry = store::decode(raw?)?;
        let Some(stream) = &e.stream else { continue };
        let key = serde_json::to_string(&(
            e.source.as_ref().map(|s| s.attempt_id),
            &stream.turn_id,
            &stream.item_id,
            e.kind,
        ))?;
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
        self.finish_content(task_id, ContentStatus::Interrupted)?;
        self.flush_timeline()?;
        let tx = self.db.transaction()?;
        let open: bool = tx.query_row(
            "SELECT capture_open FROM timeline_heads WHERE task_id=?1",
            [task_id],
            |r| r.get(0),
        )?;
        if open {
            interrupt_saved_content(&tx, task_id)?;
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
            "UPDATE timeline_heads SET capture_open=1,capture_start_seq=seq WHERE task_id=?1",
            [task_id],
        )?;
        tx.commit()?;

        Ok(())
    }
    pub(crate) fn end_timeline_turn(&mut self, task_id: i64) -> Result<()> {
        self.finish_content(task_id, ContentStatus::Interrupted)?;
        self.flush_timeline()?;
        self.db.execute(
            "UPDATE timeline_heads SET capture_open=0 WHERE task_id=?1",
            [task_id],
        )?;
        Ok(())
    }
    pub(crate) fn flush_timeline_due(&mut self) -> Result<()> {
        if self.capture.since.elapsed() >= Duration::from_millis(200) {
            self.flush_timeline()?;
        }
        Ok(())
    }
    pub(crate) fn flush_timeline(&mut self) -> Result<()> {
        if let Some((task_id, _, entry)) = &self.capture.pending {
            let tx = self.db.transaction()?;
            super::append(&tx, *task_id, entry.clone())?;
            tx.commit()?;
            self.capture.pending = None;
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
            let same = self.capture.pending.as_ref().is_some_and(|(task, k, e)| {
                *task == a.task_id
                    && k == &key
                    && e.source.as_ref().is_some_and(|s| s.attempt_id == a.id)
            });
            if !same {
                self.flush_timeline()?;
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
                self.capture.pending = Some((a.task_id, key.clone(), e));
            }
            let (_, _, pending) = self
                .capture
                .pending
                .as_mut()
                .expect("The pending capture was initialized for this content block");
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
    fn finish_content(&mut self, task_id: i64, status: ContentStatus) -> Result<()> {
        self.flush_timeline()?;
        let keys: Vec<_> = self
            .capture
            .active
            .iter()
            .filter(|(_, (task, _))| *task == task_id)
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
                status: Status::Paused(reason),
            } => {
                let mut e = super::entry(TimelineKind::Error, "Task paused".into());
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
            Activity::Assigned(attempt) if attempt.parent_attempt.is_some() => {
                let mut e = super::entry(TimelineKind::Task, "Role session started".into());
                e.source = Some(super::source(&self.db, attempt.id)?);
                e.payload = Some(TimelinePayload::Assignment {
                    instructions: presentation::assigned(
                        &self.db,
                        attempt.task_id,
                        &attempt.assignment.role,
                    )?,
                });
                self.observe_timeline(attempt.task_id, e)?;
            }
            Activity::RoleCall { parent, request } => {
                let crew = self.task_crew_revision(parent.task_id)?;
                let name = &crew.config.role(&request.role)?.name;
                let mut e = super::entry(TimelineKind::Handoff, name.into());
                e.detail = request.instructions.clone();
                e.source = Some(super::source(&self.db, parent.id)?);
                e.payload = Some(TimelinePayload::RoleCall {
                    role: name.clone(),
                    instructions: request.instructions.clone(),
                    purpose: request.purpose,
                });
                self.observe_timeline(parent.task_id, e)?;
            }
            Activity::Provider { attempt: a, event } => {
                use crate::codex::CodexEvent as C;
                match event {
                    ProviderEvent::Codex(C::Content(content))
                    | ProviderEvent::Claude(crate::claude::ClaudeEvent::Content(content))
                    | ProviderEvent::Antigravity(crate::antigravity::AntigravityEvent::Content(
                        content,
                    )) => {
                        self.capture_content(a, content)?;
                    }
                    ProviderEvent::Codex(C::Plan(plan)) => {
                        let mut e =
                            super::entry(TimelineKind::Explanation, "Agent work plan".into());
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
                    ProviderEvent::Claude(crate::claude::ClaudeEvent::Approval(request)) => {
                        let mut e = super::entry(
                            TimelineKind::Approval,
                            "Awaiting Claude tool approval".into(),
                        );
                        e.detail = request.params.to_string();
                        e.source = Some(super::source(&self.db, a.id)?);
                        self.observe_timeline(a.task_id, e)?;
                    }
                    ProviderEvent::Claude(crate::claude::ClaudeEvent::SubagentProgress {
                        run_id,
                        text,
                    }) => {
                        let mut e = super::entry(TimelineKind::Tool, "Subagent progress".into());
                        e.detail = text.clone();
                        e.source = Some(super::source(&self.db, a.id)?);
                        e.reference = Some(TimelineReference::Tool(*run_id));
                        self.observe_timeline(a.task_id, e)?;
                    }
                    ProviderEvent::Claude(crate::claude::ClaudeEvent::ApprovalResolved {
                        decision,
                        ..
                    }) => {
                        let mut e = super::entry(
                            TimelineKind::Approval,
                            (match decision {
                                Some(crate::providers::ApprovalDecision::Approve) => {
                                    "Claude approval sent"
                                }
                                Some(crate::providers::ApprovalDecision::Decline) => {
                                    "Claude denial sent"
                                }
                                _ => "Claude approval request cancelled",
                            })
                            .into(),
                        );
                        e.source = Some(super::source(&self.db, a.id)?);
                        self.observe_timeline(a.task_id, e)?;
                    }
                    ProviderEvent::Antigravity(crate::antigravity::AntigravityEvent::Approval(
                        request,
                    )) => {
                        let mut e = super::entry(
                            TimelineKind::Approval,
                            "Awaiting Antigravity tool approval".into(),
                        );
                        e.detail = request.params.to_string();
                        e.source = Some(super::source(&self.db, a.id)?);
                        self.observe_timeline(a.task_id, e)?;
                    }
                    ProviderEvent::Antigravity(
                        crate::antigravity::AntigravityEvent::ApprovalResolved { decision, .. },
                    ) => {
                        let mut e = super::entry(
                            TimelineKind::Approval,
                            (match decision {
                                Some(crate::providers::ApprovalDecision::Approve) => {
                                    "Antigravity approval sent"
                                }
                                Some(crate::providers::ApprovalDecision::Decline) => {
                                    "Antigravity denial sent"
                                }
                                _ => "Antigravity approval request cancelled",
                            })
                            .into(),
                        );
                        e.source = Some(super::source(&self.db, a.id)?);
                        self.observe_timeline(a.task_id, e)?;
                    }
                    ProviderEvent::Codex(C::Approval(request)) => {
                        let mut e =
                            super::entry(TimelineKind::Approval, "Awaiting approval".into());
                        e.detail = request
                            .params
                            .get("command")
                            .or_else(|| request.params.get("reason"))
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or(&request.method)
                            .into();
                        e.source = Some(super::source(&self.db, a.id)?);
                        self.observe_timeline(a.task_id, e)?;
                    }
                    ProviderEvent::Codex(C::ApprovalRevoked(_)) => {
                        let mut e = super::entry(
                            TimelineKind::Approval,
                            "Provider resolved approval request".into(),
                        );
                        e.source = Some(super::source(&self.db, a.id)?);
                        self.observe_timeline(a.task_id, e)?;
                    }
                    ProviderEvent::Codex(C::ApprovalResolved { decision, .. }) => {
                        use crate::providers::ApprovalDecision;
                        let mut e = super::entry(
                            TimelineKind::Approval,
                            (match decision {
                                ApprovalDecision::Approve => "Approval sent",
                                ApprovalDecision::Decline => "Denial sent",
                                ApprovalDecision::Cancel => "Approval request cancelled",
                            })
                            .into(),
                        );
                        e.source = Some(super::source(&self.db, a.id)?);
                        self.observe_timeline(a.task_id, e)?;
                    }
                    ProviderEvent::Codex(C::Turn { status, .. }) => {
                        if *status != crate::codex::TurnStatus::Running {
                            self.finish_content(
                                a.task_id,
                                if *status == crate::codex::TurnStatus::Completed {
                                    ContentStatus::Complete
                                } else {
                                    ContentStatus::Interrupted
                                },
                            )?;
                        }
                    }
                    ProviderEvent::Claude(crate::claude::ClaudeEvent::Turn { status, .. }) => {
                        if *status != crate::claude::TurnStatus::Running {
                            self.finish_content(
                                a.task_id,
                                if *status == crate::claude::TurnStatus::Completed {
                                    ContentStatus::Complete
                                } else {
                                    ContentStatus::Interrupted
                                },
                            )?;
                        }
                    }
                    ProviderEvent::Codex(C::Message {
                        item_id,
                        text,
                        complete: true,
                        final_answer: true,
                    }) => {
                        self.capture_content(
                            a,
                            &ContentEvent::new(
                                "response".into(),
                                item_id.into(),
                                ContentKind::Commentary,
                                ContentOperation::Replace,
                                text.into(),
                            ),
                        )?;
                    }
                    ProviderEvent::Claude(crate::claude::ClaudeEvent::FinalAnswer { text }) => {
                        self.capture_content(
                            a,
                            &ContentEvent::new(
                                "response".into(),
                                "final".into(),
                                ContentKind::Commentary,
                                ContentOperation::Replace,
                                text.into(),
                            ),
                        )?;
                    }
                    ProviderEvent::Antigravity(crate::antigravity::AntigravityEvent::Turn {
                        number,
                        status: crate::antigravity::TurnStatus::Completed,
                        summary,
                    }) => {
                        self.capture_content(
                            a,
                            &ContentEvent::new(
                                number.to_string(),
                                "final".into(),
                                ContentKind::Commentary,
                                ContentOperation::Replace,
                                summary.into(),
                            ),
                        )?;
                    }
                    // Commentary and command output already have Content events.
                    // Partial text without an item identity cannot replace the
                    // completed response saved above.
                    ProviderEvent::Codex(
                        C::Message { .. }
                        | C::ReasoningSummaryDelta { .. }
                        | C::CommandOutputDelta { .. },
                    )
                    | ProviderEvent::Claude(crate::claude::ClaudeEvent::Message { .. })
                    | ProviderEvent::Antigravity(crate::antigravity::AntigravityEvent::Text(_)) => {
                    }
                    _ => self.flush_timeline_due()?,
                }
            }
            _ => self.flush_timeline()?,
        }
        Ok(())
    }
}
