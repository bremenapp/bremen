use super::{
    AttemptChapter, AttemptEndReason, BTreeMap, Block, Branch, BranchState, CommandRecord,
    Deserialize, Item, Lead, LeadKind, MessageDelivery, MessageDeliveryState, ProblemCause,
    ProseAuthor, Serialize, TimelineEntry, TimelineKind, TimelinePayload, TimelineReference,
    TimelineTask, ToolActivity, ToolKind, ToolTally, ToolTarget,
};
use crate::content::{ContentOperation, ContentStatus};
use crate::{AgentToolStatus, RoleSymbol};
#[cfg(test)]
use std::collections::BTreeSet;

pub(super) const BLOCK_BYTES: usize = 16_384;
// The former native row window bounded an active chapter's progress. Keep that
// bound inside the item; it is no longer a limit on the visible thread history.
pub(super) const PROGRESS_ROWS: usize = 200;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Row {
    pub id: String,
    pub kind: TimelineKind,
    pub text: String,
    pub detail: String,
    pub reference: Option<TimelineReference>,
    #[serde(rename = "attemptID")]
    pub attempt_id: Option<i64>,
    pub model: Option<String>,
    pub provider: Option<String>,
    pub payload: Option<TimelinePayload>,
    pub started_ms: Option<i64>,
    pub ended_ms: Option<i64>,
    pub status: Option<ContentStatus>,
    pub partial: bool,
    pub truncated: bool,
    pub last_sequence: i64,
    pub parts: BTreeMap<u32, String>,
    pub bytes: usize,
    /// When the row last recorded output from its call; see `Row::is_output`.
    #[serde(default)]
    pub output_ms: Option<i64>,
}
impl Row {
    pub fn key(entry: &TimelineEntry) -> String {
        if let Some(TimelinePayload::Tool { activity }) = &entry.payload {
            return Self::tool_key(entry.source.as_ref().map(|s| s.attempt_id), activity);
        }
        entry.stream.as_ref().map_or_else(
            || format!("event-{}", entry.seq),
            |stream| {
                // Preserve existing row IDs, including Foundation's pretty JSON spacing.
                let values = [
                    serde_json::to_string(&entry.source.as_ref().map(|s| s.attempt_id))
                        .expect("Timeline identity fields serialize without failure"),
                    serde_json::to_string(&stream.turn_id)
                        .expect("Timeline identity fields serialize without failure"),
                    serde_json::to_string(&stream.item_id)
                        .expect("Timeline identity fields serialize without failure"),
                    serde_json::to_string(&entry.kind)
                        .expect("Timeline identity fields serialize without failure"),
                ];
                format!("[\n  {}\n]", values.join(",\n  "))
            },
        )
    }
    pub fn tool_key(attempt: Option<i64>, activity: &ToolActivity) -> String {
        format!(
            "tool-{}",
            serde_json::to_string(&(attempt, &activity.turn_id, &activity.item_id))
                .expect("Tool identity fields serialize without failure")
        )
    }
    #[cfg(test)]
    pub fn new(entry: &TimelineEntry) -> Self {
        Self::with_id(entry, Self::key(entry))
    }

    pub(super) fn with_id(entry: &TimelineEntry, id: String) -> Self {
        Self {
            id,
            kind: entry.kind,
            text: String::new(),
            detail: entry.detail.clone(),
            reference: entry.reference.clone(),
            attempt_id: entry.source.as_ref().map(|s| s.attempt_id),
            model: entry.source.as_ref().map(|s| s.model.clone()),
            provider: entry.source.as_ref().map(|s| s.provider.clone()),
            payload: entry.payload.clone(),
            started_ms: None,
            ended_ms: None,
            status: None,
            partial: entry.stream.as_ref().is_some_and(|s| {
                !matches!(
                    s.operation,
                    ContentOperation::Start | ContentOperation::Replace
                )
            }),
            truncated: false,
            last_sequence: 0,
            parts: BTreeMap::new(),
            bytes: 0,
            output_ms: None,
        }
    }
    pub fn apply(&mut self, entry: &TimelineEntry) {
        self.last_sequence = entry.seq;
        if self.is_output(entry) {
            self.output_ms = self.output_ms.max(Some(entry.at_ms));
        }
        if let Some(mut payload) = entry.payload.clone() {
            if let (
                Some(TimelinePayload::Tool { activity: previous }),
                TimelinePayload::Tool { activity },
            ) = (&self.payload, &mut payload)
            {
                activity.started_ms = previous.started_ms.or(activity.started_ms);
            }
            self.payload = Some(payload);
        }
        if entry.reference.is_some() {
            self.reference = entry.reference.clone();
        }
        let Some(stream) = &entry.stream else {
            let (text, cut) = crate::timeline::clip(&entry.text, BLOCK_BYTES);
            self.text = text;
            self.truncated = cut || entry.truncated;
            return;
        };
        self.started_ms = stream.started_ms.or(self.started_ms);
        self.ended_ms = stream.ended_ms.or(self.ended_ms);
        if stream.operation == ContentOperation::Replace {
            self.parts.clear();
            self.bytes = 0;
            self.partial = false;
            self.truncated = false;
        }
        if matches!(
            stream.operation,
            ContentOperation::Append | ContentOperation::Replace
        ) {
            let separator =
                usize::from(!self.parts.is_empty() && !self.parts.contains_key(&stream.part)) * 2;
            if let Some(available) = BLOCK_BYTES.checked_sub(self.bytes + separator) {
                let (text, cut) = crate::timeline::clip(&entry.text, available);
                self.bytes += separator + text.len();
                self.parts.entry(stream.part).or_default().push_str(&text);
                self.truncated |= cut;
            } else {
                self.truncated = true;
            }
        }
        self.text = self
            .parts
            .values()
            .cloned()
            .collect::<Vec<_>>()
            .join("\n\n");
        self.status = Some(stream.status);
        self.truncated |= entry.truncated;
    }
    // What a call said or did, as opposed to Bremen's own notes about it:
    // new thinking, commentary, answers or output text (not a repeated
    // snapshot, nor the end marks Bremen adds when a turn stops), its work
    // plan, tool and subagent progress, role calls and approval requests and
    // answers. Keep-alives and retries never reach the journal.
    fn is_output(&self, entry: &TimelineEntry) -> bool {
        if entry.source.is_none() {
            return false;
        }
        if let Some(stream) = &entry.stream {
            return match stream.operation {
                ContentOperation::Replace => entry.text != self.text,
                ContentOperation::End => false,
                _ => !entry.text.is_empty(),
            };
        }
        matches!(
            entry.kind,
            TimelineKind::Tool | TimelineKind::Approval | TimelineKind::Explanation
        ) || matches!(entry.payload, Some(TimelinePayload::RoleCall { .. }))
    }
    fn author(&self) -> Option<ProseAuthor> {
        Some(ProseAuthor {
            model: self.model.clone()?,
            provider: self.provider.clone()?,
        })
    }
}

// Narrow SQL facts for a single streaming chapter. Full replay uses the maps below.
#[derive(Default)]
pub(super) struct ChapterSummary {
    pub conversation: bool,
    pub first: Option<i64>,
    pub last_lead: Option<i64>,
    pub redo: usize,
}
#[derive(Default)]
pub(super) struct Input {
    pub summary: Option<ChapterSummary>,
    pub task: Option<TimelineTask>,
    pub rows: Vec<Row>,
    pub chapters: BTreeMap<i64, AttemptChapter>,
    pub messages: BTreeMap<i64, MessageDelivery>,
    pub lead_role: Option<String>,
    pub running: bool,
    pub question: Option<String>,
}
impl Input {
    pub fn is_lead(&self, chapter: &AttemptChapter) -> bool {
        self.lead_role.as_ref() == Some(&chapter.source.role) && chapter.parent_attempt.is_none()
    }
    fn has_conversation(&self) -> bool {
        if let Some(summary) = &self.summary {
            return summary.conversation;
        }
        self.chapters
            .values()
            .any(|c| c.source.function.as_deref() == Some("__lead_conversation"))
    }
    /// The chapters whose items read `running` or `question`: an unended
    /// chapter shows as live only while the task runs, and the last Lead
    /// chapter hides the rows that repeat the pending question. A new read of
    /// either in `section` or `trunk_level` must be listed here.
    pub fn turn_dependents(&self) -> Vec<i64> {
        let last_lead = self.last_lead();
        self.chapters
            .values()
            .filter(|c| c.ended_ms.is_none() || Some(c.attempt_id) == last_lead)
            .map(|c| c.attempt_id)
            .collect()
    }
    pub fn last_lead(&self) -> Option<i64> {
        if let Some(summary) = &self.summary {
            return summary.last_lead;
        }
        self.chapters
            .values()
            .filter(|c| self.is_lead(c))
            .map(|c| c.attempt_id)
            .max()
    }
    pub fn first(&self, role: &str) -> Option<i64> {
        if let Some(summary) = &self.summary {
            return summary.first;
        }
        self.chapters
            .values()
            .filter(|c| c.source.role == role)
            .min_by_key(|c| (c.started_ms, c.attempt_id))
            .map(|c| c.attempt_id)
    }
    fn redo(&self, chapter: &AttemptChapter) -> usize {
        if let Some(summary) = &self.summary {
            return summary.redo;
        }
        if chapter.instructions.is_none() {
            return 0;
        }
        self.chapters
            .values()
            .filter(|c| {
                c.source.role == chapter.source.role
                    && c.instructions == chapter.instructions
                    && c.started_ms < chapter.started_ms
            })
            .count()
    }
    pub fn question(&self) -> Option<Item> {
        let text = self.question.as_ref().filter(|q| !q.trim().is_empty())?;
        let asked =
            self.rows.iter().rev().find(|r| {
                r.kind == TimelineKind::Waiting && &r.text == text && r.attempt_id.is_some()
            });
        Some(Item::Question {
            // A direct role answer resumes this Lead turn's question. A new Lead
            // turn gets its own identity even when it asks the same words.
            id: self
                .last_lead()
                .map(|attempt| format!("question-lead-{attempt}"))
                .unwrap_or_else(|| "question".into()),
            text: text.clone(),
            author: if self.has_conversation() {
                asked.and_then(Row::author)
            } else {
                None
            },
        })
    }
    pub fn trunk_level(&self, row: &Row) -> Option<Item> {
        let id = row.id.clone();
        let text = if row.detail.is_empty() {
            row.text.clone()
        } else {
            row.detail.clone()
        };
        match row.kind {
            TimelineKind::Task => {
                if let Some(TimelineReference::Message(message)) = row.reference {
                    let message = self.messages.get(&message);
                    // A direct message shows under its role call, not as Lead input.
                    if message.is_some_and(|m| {
                        m.state == Some(MessageDeliveryState::Pending)
                            || m.deleted
                            || m.to_attempt.is_some()
                    }) {
                        return None;
                    }
                    return Some(Item::User {
                        id,
                        text: message
                            .and_then(|m| m.text.clone())
                            .unwrap_or(row.detail.clone()),
                        delivery: delivery_label(message.and_then(|m| m.state)),
                    });
                }
                match row.payload {
                    Some(TimelinePayload::TaskRequested) => {
                        // The journal keeps a short detail; the task holds the
                        // request at the full text limit.
                        let text = if row.detail.is_empty() || row.truncated {
                            self.task
                                .as_ref()
                                .map(|t| t.request.clone())
                                .unwrap_or_default()
                        } else {
                            row.detail.clone()
                        };
                        if text.is_empty() {
                            return None;
                        }
                        let state = self
                            .task
                            .as_ref()
                            .and_then(|t| t.initial_delivery.as_ref())
                            .and_then(|r| r.state);
                        Some(Item::User {
                            id,
                            text,
                            delivery: if state == Some(MessageDeliveryState::Pending) {
                                Some("Not started".into())
                            } else {
                                delivery_label(state)
                            },
                        })
                    }
                    Some(
                        TimelinePayload::TaskResumed
                        | TimelinePayload::TeamSwitched
                        | TimelinePayload::CliUpdated,
                    ) => Some(Item::Notice {
                        id,
                        text: row.text.clone(),
                    }),
                    _ => None,
                }
            }
            TimelineKind::Waiting => Some(Item::Notice { id, text }),
            TimelineKind::Error => Some(Item::Problem {
                id,
                text,
                title: Some(problem_title(row)),
                detail: (!row.detail.is_empty()).then(|| row.detail.clone()),
            }),
            TimelineKind::Gap => Some(Item::Gap {
                id,
                text: row.text.clone(),
            }),
            _ => None,
        }
    }
    pub fn section(
        &self,
        chapter: &AttemptChapter,
        rows: &[&Row],
        first: bool,
        final_segment: bool,
    ) -> Item {
        let live = chapter.ended_ms.is_none() && self.running;
        if self.is_lead(chapter) {
            let rows: Vec<_> = rows
                .iter()
                .copied()
                .filter(|r| {
                    !(Some(chapter.attempt_id) == self.last_lead()
                        && !live
                        && matches_question(r, self.question.as_deref())
                        && matches!(
                            r.kind,
                            TimelineKind::Explanation
                                | TimelineKind::Answer
                                | TimelineKind::Response
                                | TimelineKind::Result
                        ))
                })
                .collect();
            let kind = if chapter.source.function.as_deref() == Some("__lead_conversation") {
                LeadKind::Conversation
            } else if chapter.end_reason == Some(AttemptEndReason::Completed)
                && Some(chapter.attempt_id) == self.last_lead()
                && final_segment
            {
                LeadKind::Final
            } else if Some(chapter.attempt_id) == self.first(&chapter.source.role) && first {
                LeadKind::Plan
            } else {
                LeadKind::Check
            };
            Item::Lead {
                lead: Lead {
                    attempt_id: chapter.attempt_id,
                    model: chapter.source.model.clone(),
                    provider: chapter.source.provider.clone(),
                    effort: chapter.effort.clone(),
                    kind,
                    started_ms: Some(chapter.started_ms),
                    ended_ms: chapter.ended_ms,
                    segment_id: rows
                        .first()
                        .map_or_else(|| "pending".into(), |r| r.id.clone()),
                    blocks: attribute(
                        blocks(
                            &rows,
                            chapter.ended_ms.is_some(),
                            chapter.end_reason == Some(AttemptEndReason::Cancelled),
                            vec![],
                        ),
                        self.has_conversation()
                            && matches!(kind, LeadKind::Final | LeadKind::Conversation),
                    ),
                    live,
                    live_label: if live { live_label(&rows) } else { None },
                    last_output_ms: last_output(&rows),
                },
            }
        } else {
            Item::Branch {
                branch: Branch {
                    replies: vec![],
                    signed_out: signed_out(rows),
                    role_id: Some(chapter.source.role.clone()),
                    attempt_id: chapter.attempt_id,
                    title: chapter
                        .instructions
                        .clone()
                        .or(chapter.role_name.clone())
                        .unwrap_or(chapter.source.role.clone()),
                    role: chapter
                        .role_name
                        .clone()
                        .unwrap_or(chapter.source.role.clone()),
                    symbol: chapter.role_symbol.unwrap_or(RoleSymbol::Sparkles),
                    model: chapter.source.model.clone(),
                    provider: chapter.source.provider.clone(),
                    effort: chapter.effort.clone(),
                    state: if live {
                        BranchState::Now
                    } else {
                        BranchState::Done
                    },
                    started_ms: Some(chapter.started_ms),
                    ended_ms: chapter.ended_ms,
                    end_reason: chapter.end_reason,
                    exit_code: chapter.exit_code,
                    summary: end_label(chapter.end_reason).map(str::to_owned),
                    redo: self.redo(chapter),
                    blocks: attribute(
                        blocks(
                            rows,
                            chapter.ended_ms.is_some(),
                            chapter.end_reason == Some(AttemptEndReason::Cancelled),
                            vec![],
                        ),
                        false,
                    ),
                    live_label: if live { live_label(rows) } else { None },
                    last_output_ms: last_output(rows),
                },
            }
        }
    }
    pub fn merge(&self, branch: &mut Branch, rows: &[&Row]) {
        branch.signed_out |= signed_out(rows);
        let before = std::mem::take(&mut branch.blocks);
        let cancelled = branch.end_reason == Some(AttemptEndReason::Cancelled);
        branch.blocks = attribute(
            blocks(rows, branch.ended_ms.is_some(), cancelled, before),
            false,
        );
        if branch.state == BranchState::Now {
            branch.live_label = live_label(rows).or(branch.live_label.take());
        }
        branch.last_output_ms = branch.last_output_ms.max(last_output(rows));
    }
}

// Runs from the same worker join at its first slot. Lead runs remain separate
// in journal order. Storage calls section/merge only for the affected chapter.
#[cfg(test)]
pub(super) fn items(input: &Input) -> Vec<Item> {
    let mut out = vec![];
    let mut runs: Vec<(Option<i64>, Vec<&Row>)> = vec![];
    for row in &input.rows {
        if let Some((id, rows)) = runs.last_mut() {
            if row.attempt_id.is_some() && *id == row.attempt_id {
                rows.push(row);
                continue;
            }
        }
        runs.push((row.attempt_id, vec![row]));
    }
    let mut seen = BTreeSet::new();
    for (index, (attempt, rows)) in runs.iter().enumerate() {
        let Some(chapter) = attempt.and_then(|id| input.chapters.get(&id)) else {
            out.extend(rows.iter().filter_map(|r| input.trunk_level(r)));
            continue;
        };
        let first = seen.insert(chapter.attempt_id);
        if !first && !input.is_lead(chapter) {
            if let Some(Item::Branch { branch }) = out.iter_mut().rev().find(|item| matches!(item, Item::Branch { branch } if branch.attempt_id == chapter.attempt_id)) {
                input.merge(branch, rows);
            }
        } else {
            let final_segment = !runs[index + 1..].iter().any(|(id, _)| id == attempt);
            out.push(input.section(chapter, rows, first, final_segment));
        }
    }
    let mut pending: Vec<_> = input
        .chapters
        .values()
        .filter(|c| !seen.contains(&c.attempt_id) && c.ended_ms.is_none())
        .collect();
    pending.sort_by_key(|c| (c.started_ms, c.attempt_id));
    for chapter in pending {
        out.push(input.section(chapter, &[], true, true));
    }
    out.extend(input.question());
    out
}

fn attribute(mut blocks: Vec<Block>, keep: bool) -> Vec<Block> {
    if !keep {
        for block in &mut blocks {
            if let Block::Prose { author, .. } = block {
                *author = None;
            }
        }
    }
    blocks
}
fn matches_question(row: &Row, question: Option<&str>) -> bool {
    let Some(question) = question else {
        return false;
    };
    row.text == question
        || (row.truncated
            && !row.partial
            && [8192, BLOCK_BYTES].iter().any(|limit| {
                question.len() > *limit && row.text == crate::timeline::clip(question, *limit).0
            }))
}
fn signed_out(rows: &[&Row]) -> bool {
    rows.iter().any(|row| {
        matches!(
            row.payload,
            Some(TimelinePayload::Problem {
                cause: ProblemCause::SignedOut
            })
        )
    })
}
fn last_output(rows: &[&Row]) -> Option<i64> {
    rows.iter().filter_map(|r| r.output_ms).max()
}
// A problem's name. Entries saved before causes were recorded keep the
// label they were saved with.
fn problem_title(row: &Row) -> String {
    let Some(TimelinePayload::Problem { cause }) = row.payload else {
        return row.text.clone();
    };
    match cause {
        ProblemCause::SignedOut => "Signed out",
        ProblemCause::Disconnected => "Connection lost",
        ProblemCause::Unresponsive => "CLI stopped responding",
        ProblemCause::UsageLimit => "Usage limit reached",
        ProblemCause::SignInMethod => "Not a subscription sign-in",
        ProblemCause::Plan => "Plan not supported",
        ProblemCause::NotStarted => "CLI didn't start",
        ProblemCause::Unverified => "Unexpected CLI response",
        ProblemCause::QuotaAuthorization => "Usage check failed",
        ProblemCause::Interrupted => "Response interrupted",
        ProblemCause::Restarted => "Interrupted by restart",
        ProblemCause::StopUnconfirmed => "Stop not confirmed",
        ProblemCause::KeptExiting => "CLI keeps exiting",
        ProblemCause::KeptNotResponding => "CLI still not responding",
        ProblemCause::Stopped => "Task stopped",
    }
    .into()
}
fn delivery_label(state: Option<MessageDeliveryState>) -> Option<String> {
    (state == Some(MessageDeliveryState::Cancelled)).then(|| "Not sent".into())
}
fn end_label(reason: Option<AttemptEndReason>) -> Option<&'static str> {
    Some(match reason? {
        AttemptEndReason::Completed => "Back to the Lead",
        AttemptEndReason::Continuing => "Continued",
        AttemptEndReason::ChecksFailedReturn => "Returned after failed checks",
        AttemptEndReason::AwaitingResponse => "Waiting for a response",
        AttemptEndReason::Cancelled => "Stopped",
        AttemptEndReason::Error => "Stopped on an error",
    })
}

/// The last failed command of a stopped call is the one the stop killed.
fn cut_off(out: &mut [Block]) {
    let last = out.iter_mut().rev().find_map(|block| match block {
        Block::Tools { tally, .. } if tally.records.iter().any(|r| r.failed) => Some(tally),
        _ => None,
    });
    let Some(tally) = last else {
        return;
    };
    if let Some(record) = tally.records.iter_mut().rev().find(|r| r.failed) {
        record.failed = false;
        record.unobserved = true;
        tally.failed -= 1;
    }
}

#[derive(Default)]
struct Tools {
    id: Option<String>,
    order: Vec<String>,
    items: BTreeMap<String, ToolActivity>,
    references: BTreeMap<String, TimelineReference>,
}
impl Tools {
    fn flush(&mut self, out: &mut Vec<Block>, ended: bool) {
        let Some(id) = self.id.take() else {
            return;
        };
        let mut tally = ToolTally::default();
        for key in &self.order {
            let activity = &self.items[key];
            if activity.metadata.kind == ToolKind::Command || activity.metadata.command.is_some() {
                tally.records.push(CommandRecord {
                    started_ms: activity.started_ms,
                    id: key.clone(),
                    command: activity.metadata.command.clone(),
                    directory: activity.metadata.working_directory.clone(),
                    reference: self.references.get(key).cloned(),
                    running: !ended && activity.status == AgentToolStatus::Running,
                    failed: activity.status == AgentToolStatus::Failed,
                    unobserved: activity.status == AgentToolStatus::Interrupted
                        || (ended && activity.status == AgentToolStatus::Running),
                });
            }
            let paths = if activity.metadata.targets.is_empty() {
                vec![key.clone()]
            } else {
                activity
                    .metadata
                    .targets
                    .iter()
                    .map(|t| t.path.clone())
                    .collect()
            };
            match activity.status {
                AgentToolStatus::Failed => tally.failed += 1,
                AgentToolStatus::Declined => tally.declined += 1,
                AgentToolStatus::Running | AgentToolStatus::Interrupted => (),
                AgentToolStatus::Completed => match activity.metadata.kind {
                    ToolKind::Read => tally.read.extend(paths),
                    ToolKind::Search => tally.searches += 1,
                    ToolKind::Modify => tally.modified.extend(paths),
                    ToolKind::Command | ToolKind::Other => tally.commands += 1,
                    ToolKind::Browse => tally.browses += 1,
                },
            }
        }
        if ended {
            tally.modified.clear();
        }
        if !tally.is_empty() {
            out.push(Block::Tools { id, tally });
        }
        self.order.clear();
        self.items.clear();
        self.references.clear();
    }
}
/// `cancelled`: the call ended on a stop. The CLI reports the command the stop
/// killed as failed, so its last failed command reads as cut off instead.
pub(super) fn blocks(
    rows: &[&Row],
    ended: bool,
    cancelled: bool,
    before: Vec<Block>,
) -> Vec<Block> {
    let mut files: Vec<ToolTarget> = vec![];
    let mut out = before
        .into_iter()
        .filter_map(|block| match block {
            Block::Files {
                files: previous, ..
            } => {
                files.extend(previous);
                None
            }
            block => Some(block),
        })
        .collect();
    let mut tools = Tools::default();
    let stop_confirmed = rows
        .iter()
        .any(|r| r.kind == TimelineKind::Cleanup && r.text.starts_with("Stop confirmed"));
    // A restart note explains its stop, so the stop's own rows are not repeated.
    let restarted = rows.iter().any(|r| {
        r.kind == TimelineKind::Error && r.text == "Interrupted because the app restarted"
    });
    for row in rows {
        let id = row.id.clone();
        if let Some(TimelinePayload::Tool { activity }) = &row.payload {
            tools.id.get_or_insert_with(|| format!("tools-{id}"));
            let key = format!("{}\0{}", activity.turn_id, activity.item_id);
            if !tools.items.contains_key(&key) {
                tools.order.push(key.clone());
            }
            let mut observed = activity.clone();
            observed.started_ms = tools
                .items
                .get(&key)
                .and_then(|p| p.started_ms)
                .or(observed.started_ms);
            tools.items.insert(key.clone(), observed);
            if let Some(reference) = &row.reference {
                tools.references.insert(key, reference.clone());
            }
            if activity.status == AgentToolStatus::Completed
                && activity.metadata.kind == ToolKind::Modify
            {
                for target in &activity.metadata.targets {
                    if let Some(file) = files.iter_mut().find(|f| f.path == target.path) {
                        file.additions = file.additions.zip(target.additions).map(|(a, b)| a + b);
                        file.deletions = file.deletions.zip(target.deletions).map(|(a, b)| a + b);
                    } else {
                        files.push(target.clone());
                    }
                }
            }
            continue;
        }
        if let Some(TimelinePayload::RoleCall { .. }) = &row.payload {
            tools.flush(&mut out, ended);
            out.push(Block::RoleCall { id });
            continue;
        }
        let text = row.text.clone();
        let streaming = row.status == Some(ContentStatus::Streaming);
        match row.kind {
            TimelineKind::Thinking => {
                tools.flush(&mut out, ended);
                out.push(Block::Thinking {
                    id,
                    seconds: row
                        .started_ms
                        .zip(row.ended_ms)
                        .map(|(a, b)| (b - a).max(0) / 1000),
                    text,
                    streaming,
                });
            }
            TimelineKind::Output => {
                tools.flush(&mut out, ended);
                if !text.trim().is_empty() {
                    out.push(Block::Output {
                        id,
                        text,
                        streaming,
                    });
                }
            }
            TimelineKind::Explanation
            | TimelineKind::Answer
            | TimelineKind::Response
            | TimelineKind::Result => {
                tools.flush(&mut out, ended);
                if text.trim().is_empty() {
                    continue;
                }
                // A team proposal's detail already opens with its question as a heading.
                let text = if row.kind != TimelineKind::Response || row.detail.is_empty() {
                    text
                } else if row
                    .detail
                    .strip_prefix(text.trim_end())
                    .is_some_and(|rest| rest.starts_with(':'))
                {
                    row.detail.clone()
                } else {
                    format!("{text}\n\n{}", row.detail)
                };
                out.push(Block::Prose {
                    id,
                    text,
                    streaming,
                    interrupted: row.status == Some(ContentStatus::Interrupted),
                    author: row.author(),
                });
            }
            TimelineKind::Handoff => {
                tools.flush(&mut out, ended);
                out.push(
                    if matches!(row.payload, Some(TimelinePayload::TaskModelChanged)) {
                        Block::ModelChange {
                            id,
                            text: if row.detail.is_empty() {
                                text
                            } else {
                                row.detail.clone()
                            },
                        }
                    } else {
                        Block::Status { id, text }
                    },
                );
            }
            // Only answers recorded with their request or question.
            TimelineKind::Approval => {
                if let Some(TimelinePayload::Approval { answer }) = &row.payload {
                    tools.flush(&mut out, ended);
                    out.push(Block::Approval {
                        id,
                        outcome: answer.outcome,
                        verb: answer.verb.clone(),
                        asked: answer.asked.clone(),
                        question: answer.question,
                        reply: answer.reply.clone(),
                    });
                }
            }
            TimelineKind::Cleanup if text.starts_with("Stop confirmed") => {
                tools.flush(&mut out, ended);
                if restarted && text == "Stop confirmed by scan" {
                    continue;
                }
                out.push(Block::Status {
                    id,
                    text: if text == "Stop confirmed by scan" {
                        "The app checked that the run stopped"
                    } else {
                        "You confirmed the run stopped"
                    }
                    .into(),
                });
            }
            TimelineKind::Error => {
                tools.flush(&mut out, ended);
                if (stop_confirmed || restarted) && text == "Write termination confirmation needed"
                {
                    continue;
                }
                out.push(Block::Error {
                    id,
                    text: if row.detail.is_empty() {
                        text
                    } else {
                        row.detail.clone()
                    },
                });
            }
            _ => (),
        }
    }
    tools.flush(&mut out, ended);
    if cancelled {
        cut_off(&mut out);
    }
    let mut out = group(out);
    if ended && !files.is_empty() {
        out.push(Block::Files {
            id: "files".into(),
            files,
        });
    }
    out
}
fn group(blocks: Vec<Block>) -> Vec<Block> {
    let mut out = vec![];
    let mut run: Vec<Block> = vec![];
    fn close(out: &mut Vec<Block>, run: &mut Vec<Block>) {
        if run.len() > 1 {
            out.push(Block::Work {
                id: format!("work-{}", run[0].id()),
                steps: std::mem::take(run),
            });
        } else {
            out.append(run);
        }
    }
    let flattened_blocks = blocks.into_iter().flat_map(|b| match b {
        Block::Work { steps, .. } => steps,
        b => vec![b],
    });
    for block in flattened_blocks {
        if matches!(
            block,
            Block::Thinking { .. } | Block::Tools { .. } | Block::Output { .. }
        ) {
            run.push(block);
        } else {
            close(&mut out, &mut run);
            out.push(block);
        }
    }
    close(&mut out, &mut run);
    out
}
fn live_label(rows: &[&Row]) -> Option<String> {
    let mut latest = BTreeMap::new();
    let mut order = vec![];
    for row in rows {
        let Some(TimelinePayload::Tool { activity }) = &row.payload else {
            continue;
        };
        let key = format!("{}\0{}", activity.turn_id, activity.item_id);
        if !latest.contains_key(&key) {
            order.push(key.clone());
        }
        latest.insert(key, activity);
    }
    let activity = order
        .iter()
        .rev()
        .filter_map(|k| latest.get(k))
        .find(|a| a.status == AgentToolStatus::Running)?;
    let name = activity.metadata.targets.first().map(|t| {
        t.path
            .rsplit('/')
            .find(|s| !s.is_empty())
            .unwrap_or(&t.path)
    });
    Some(match activity.metadata.kind {
        ToolKind::Modify => {
            name.map_or_else(|| "Writing a file".into(), |n| format!("Writing {n}"))
        }
        ToolKind::Read => name.map_or_else(|| "Reading a file".into(), |n| format!("Reading {n}")),
        ToolKind::Search => "Searching".into(),
        ToolKind::Browse => activity.metadata.targets.first().map_or_else(
            || "Using the browser".into(),
            |t| format!("Opening {}", crate::browser::host(&t.path)),
        ),
        ToolKind::Command | ToolKind::Other => match activity
            .metadata
            .command
            .as_ref()
            .and_then(|s| s.lines().find(|l| !l.is_empty()))
        {
            Some(command) => format!(
                "Running {}",
                if command.chars().count() > 48 {
                    command.chars().take(47).collect::<String>() + "…"
                } else {
                    command.into()
                }
            ),
            None => "Running a command".into(),
        },
    })
}
