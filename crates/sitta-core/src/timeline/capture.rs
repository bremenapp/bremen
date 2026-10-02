use super::*;
use crate::orchestration::{Activity, ProviderEvent, Status};
use std::time::Instant;

/// At most one 8 KiB stream chunk is pending. There is no subscriber queue and
/// no background thread; the execution pump flushes on time, size and boundaries.
pub(crate) struct Capture {
    pending: Option<(i64, String, TimelineEntry)>,
    pub(super) since: Instant,
    response_seen: bool,
}
impl Default for Capture {
    fn default() -> Self {
        Self {
            pending: None,
            since: Instant::now(),
            response_seen: false,
        }
    }
}
impl Store {
    pub(crate) fn begin_timeline_turn(&mut self, task_id: i64) -> Result<()> {
        self.flush_timeline()?;
        let tx = self.db.transaction()?;
        let open: bool = tx.query_row(
            "SELECT capture_open FROM timeline_heads WHERE task_id=?1",
            [task_id],
            |r| r.get(0),
        )?;
        if open {
            append(
                &tx,
                task_id,
                entry(
                    TimelineKind::Gap,
                    "이전 실행의 마지막 설명이나 출력이 덜 저장되었을 수 있습니다.",
                ),
            )?;
        }
        tx.execute(
            "UPDATE timeline_heads SET capture_open=1 WHERE task_id=?1",
            [task_id],
        )?;
        tx.commit()?;
        self.capture.response_seen = false;
        Ok(())
    }
    pub(crate) fn end_timeline_turn(&mut self, task_id: i64) -> Result<()> {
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
            append(&tx, *task_id, entry.clone())?;
            tx.commit()?;
            self.capture.pending = None;
        }
        self.capture.since = Instant::now();
        Ok(())
    }
    pub(crate) fn observe_timeline(&mut self, task_id: i64, value: TimelineEntry) -> Result<()> {
        self.flush_timeline()?;
        let tx = self.db.transaction()?;
        append(&tx, task_id, value)?;
        tx.commit()?;
        Ok(())
    }
    fn stream_timeline(
        &mut self,
        a: &Attempt,
        key: String,
        kind: TimelineKind,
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
                let mut e = entry(kind, "");
                e.source = Some(TimelineSource {
                    attempt_id: a.id,
                    role: a.assignment.role.clone(),
                    provider: a.assignment.model.provider.clone(),
                    model: a.assignment.model.model.clone(),
                });
                e.at_ms = store::now()?;
                self.capture.pending = Some((a.task_id, key.clone(), e));
            }
            let (_, _, pending) = self.capture.pending.as_mut().unwrap();
            let (part, more) = clip(text, TEXT_LIMIT - pending.text.len());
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
    pub(crate) fn capture_activity(&mut self, activity: &Activity<'_>) -> Result<()> {
        match activity {
            Activity::Preparing { task_id, request } => {
                let mut e = entry(TimelineKind::Task, "실행 준비");
                e.detail = format!(
                    "{} · {} · {}",
                    request.role, request.model.provider, request.model.model
                );
                self.observe_timeline(*task_id, e)?;
            }
            Activity::Settling(a) => {
                let mut e = entry(TimelineKind::Cleanup, "도구와 쓰기 종료 확인 중");
                e.source = Some(source(&self.db, a.id)?);
                self.observe_timeline(a.task_id, e)?;
            }
            Activity::Status {
                task_id,
                status: Status::Paused(reason),
            } => {
                let mut e = entry(TimelineKind::Error, "작업 일시 중지");
                e.detail = reason.clone();
                self.observe_timeline(*task_id, e)?;
            }
            Activity::Provider { attempt: a, event } => {
                use crate::codex::CodexEvent as C;
                match event {
                    ProviderEvent::Codex(C::ReasoningSummaryDelta {
                        item_id,
                        summary_index,
                        text,
                    }) => self.stream_timeline(
                        a,
                        format!("summary:{item_id}:{summary_index}"),
                        TimelineKind::Explanation,
                        text,
                    )?,
                    ProviderEvent::Codex(C::CommandOutputDelta { item_id, text }) => self
                        .stream_timeline(
                            a,
                            format!("output:{item_id}"),
                            TimelineKind::Output,
                            text,
                        )?,
                    ProviderEvent::Codex(C::Message {
                        text,
                        complete: true,
                        final_answer: false,
                        ..
                    }) if !text.trim_start().starts_with(['{', '[', '`']) => {
                        let mut e = entry(TimelineKind::Explanation, text.clone());
                        e.source = Some(source(&self.db, a.id)?);
                        self.observe_timeline(a.task_id, e)?;
                    }
                    ProviderEvent::Codex(C::Plan(plan)) => {
                        let mut e = entry(TimelineKind::Explanation, "에이전트 작업 계획");
                        e.detail = plan
                            .iter()
                            .take(16)
                            .map(|(step, status)| {
                                format!("{} · {}", clip(step, 128).0, clip(status, 32).0)
                            })
                            .collect::<Vec<_>>()
                            .join("\n");
                        e.source = Some(source(&self.db, a.id)?);
                        self.observe_timeline(a.task_id, e)?;
                    }
                    ProviderEvent::Codex(C::Approval(request)) => {
                        let mut e = entry(TimelineKind::Approval, "승인 응답 대기");
                        e.detail = request
                            .params
                            .get("command")
                            .or_else(|| request.params.get("reason"))
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or(&request.method)
                            .into();
                        e.source = Some(source(&self.db, a.id)?);
                        self.observe_timeline(a.task_id, e)?;
                    }
                    ProviderEvent::Codex(C::ApprovalResolved { decision, .. }) => {
                        use crate::codex::ApprovalDecision;
                        let mut e = entry(
                            TimelineKind::Approval,
                            match decision {
                                ApprovalDecision::Approve => "승인 전달",
                                ApprovalDecision::Decline => "거절 전달",
                                ApprovalDecision::Cancel => "승인 요청 취소",
                            },
                        );
                        e.source = Some(source(&self.db, a.id)?);
                        self.observe_timeline(a.task_id, e)?;
                    }
                    ProviderEvent::Claude(crate::claude::ClaudeEvent::FileChange { paths })
                    | ProviderEvent::Gemini(crate::gemini::GeminiEvent::FileChange { paths }) => {
                        let mut e =
                            entry(TimelineKind::Tool, format!("파일 변경 · {}개", paths.len()));
                        e.detail = paths
                            .iter()
                            .take(16)
                            .map(|p| clip(p, 128).0)
                            .collect::<Vec<_>>()
                            .join("\n");
                        e.truncated = paths.len() > 16;
                        e.source = Some(source(&self.db, a.id)?);
                        self.observe_timeline(a.task_id, e)?;
                    }
                    ProviderEvent::Codex(C::Message { .. })
                    | ProviderEvent::Claude(
                        crate::claude::ClaudeEvent::Message { .. }
                        | crate::claude::ClaudeEvent::FinalAnswer { .. },
                    )
                    | ProviderEvent::Gemini(crate::gemini::GeminiEvent::Text(_)) => {
                        // These streams may be partial Decision JSON. Do not
                        // guess at JSON fragments or expose them as an answer.
                        if !self.capture.response_seen {
                            let mut e =
                                entry(TimelineKind::Response, "다음 행동을 판단하는 응답 생성 중");
                            e.source = Some(source(&self.db, a.id)?);
                            self.observe_timeline(a.task_id, e)?;
                            self.capture.response_seen = true;
                        }
                    }
                    ProviderEvent::Codex(C::Turn { .. } | C::Tool(_))
                    | ProviderEvent::Claude(crate::claude::ClaudeEvent::Turn { .. })
                    | ProviderEvent::Gemini(crate::gemini::GeminiEvent::Turn { .. }) => {
                        self.flush_timeline()?
                    }
                    _ => self.flush_timeline_due()?,
                }
            }
            _ => self.flush_timeline()?,
        }
        Ok(())
    }
}
