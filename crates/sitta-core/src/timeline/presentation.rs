//! Structured display facts. None means the source did not establish the value.
use super::*;
use rusqlite::OptionalExtension;
use std::collections::BTreeSet;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AssignedWork {
    pub plan_revision: i64,
    pub responsibility: RoleResponsibility,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttemptEndReason {
    Completed,
    Continuing,
    ChecksFailedReturn,
    AwaitingResponse,
    Cancelled,
    Error,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RoleHandoff {
    #[serde(default)]
    pub note_refs: Vec<i64>,
    pub from: String,
    pub to: String,
    pub reason: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TimelinePayload {
    TaskRequested,
    TaskResumed,
    TaskModelChanged,
    Assignment {
        planned_work: Option<AssignedWork>,
    },
    Transition {
        end_reason: AttemptEndReason,
        assessment: Option<Assessment>,
        handoff: Option<RoleHandoff>,
        planned_work: Option<AssignedWork>,
    },
    MessageDelivery {
        ids: Vec<i64>,
    },
    Tool {
        activity: ToolActivity,
    },
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolKind {
    Read,
    Modify,
    Search,
    Command,
    Other,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolTarget {
    pub path: String,
    pub additions: Option<u64>,
    pub deletions: Option<u64>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolMetadata {
    pub kind: ToolKind,
    pub targets: Vec<ToolTarget>,
    pub working_directory: Option<String>,
    pub command: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ToolActivity {
    pub turn_id: String,
    pub item_id: String,
    pub status: AgentToolStatus,
    pub metadata: ToolMetadata,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AttemptChapter {
    pub attempt_id: i64,
    pub source: TimelineSource,
    pub role_name: Option<String>,
    pub role_symbol: Option<RoleSymbol>,
    pub planned_work: Option<AssignedWork>,
    pub started_ms: i64,
    pub ended_ms: Option<i64>,
    pub end_reason: Option<AttemptEndReason>,
    pub assessment: Option<Assessment>,
    pub handoff: Option<RoleHandoff>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckState {
    Running,
    Passed,
    Failed,
    Cancelled,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CheckCounts {
    pub passed: u64,
    pub failed: u64,
    pub skipped: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CheckOutput {
    pub text: String,
    pub truncated: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TimelineCheck {
    pub command_id: i64,
    pub after_attempt_id: Option<i64>,
    pub command: CommandRequest,
    pub working_directory: std::path::PathBuf,
    pub state: CheckState,
    pub counts: Option<CheckCounts>,
    pub started_ms: i64,
    pub ended_ms: Option<i64>,
    pub duration_ms: Option<i64>,
    pub exit_code: Option<i32>,
    pub stdout: CheckOutput,
    pub stderr: CheckOutput,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageDeliveryState {
    Pending,
    Delivered,
    Handled,
    Cancelled,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MessageReceipt {
    pub state: Option<MessageDeliveryState>,
    pub delivered_ms: Option<i64>,
    pub attempt_id: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MessageDelivery {
    /// Current authoritative text, including edits; empty for deleted messages.
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub editable: bool,
    #[serde(default)]
    pub deleted: bool,
    pub message_id: i64,
    pub state: Option<MessageDeliveryState>,
    pub delivered_ms: Option<i64>,
    pub attempt_id: Option<i64>,
}

pub(super) fn assigned(db: &Connection, task: i64, role: &str) -> Result<Option<AssignedWork>> {
    Ok(crate::task_plan::read(db, task)?.and_then(|p| {
        p.plan
            .responsibilities
            .into_iter()
            .find(|r| r.role == role)
            .map(|responsibility| AssignedWork {
                plan_revision: p.revision,
                responsibility,
            })
    }))
}

pub(crate) fn chapter(db: &Connection, a: &Attempt, version: i64) -> Result<AttemptChapter> {
    let id = a.id;
    let role = a
        .assignment
        .team
        .as_ref()
        .map(|b| crate::teams::revision(db, b.team))
        .transpose()?
        .and_then(|s| {
            s.config
                .roles
                .into_iter()
                .find(|r| r.id == a.assignment.role)
        });
    let mut c = AttemptChapter {
        attempt_id: id,
        source: source(db, id)?,
        role_name: role.as_ref().map(|r| r.name.clone()),
        role_symbol: role.map(|r| r.symbol),
        planned_work: None,
        started_ms: a.started_ms,
        ended_ms: a.ended_ms,
        end_reason: None,
        assessment: None,
        handoff: None,
    };
    let mut rejected_for_response = false;
    if version >= 24 {
        // At most the latest assignment and transition, using the partial index.
        for kind in ["assignment", "transition"] {
            let raw: Option<String> = db.query_row("SELECT data FROM timeline_entries INDEXED BY timeline_chapters WHERE task_id=?1 AND json_extract(data,'$.source.attempt_id')=?2 AND json_extract(data,'$.payload.kind') IN ('assignment','transition') AND json_extract(data,'$.payload.kind')=?3 ORDER BY seq DESC LIMIT 1", params![a.task_id,id,kind], |r| r.get(0)).optional()?;
            if let Some(raw) = raw {
                let e: TimelineEntry = decode(raw)?;
                match e.payload {
                    Some(TimelinePayload::Assignment { planned_work }) => {
                        c.planned_work = planned_work
                    }
                    Some(TimelinePayload::Transition {
                        end_reason,
                        assessment,
                        handoff,
                        planned_work,
                    }) => {
                        // A rejected execution can end as Failed while its
                        // confirmed limit boundary asks for a user response.
                        // An accepted question does not override a later failure.
                        rejected_for_response = e.kind == TimelineKind::Error
                            && end_reason == AttemptEndReason::AwaitingResponse;
                        c.planned_work = planned_work.or(c.planned_work);
                        c.end_reason = a.ended_ms.map(|_| end_reason);
                        c.assessment = assessment;
                        c.handoff = handoff;
                    }
                    _ => {}
                }
            }
        }
    }
    if a.ended_ms.is_some() {
        match a.outcome {
            Some(Outcome::Cancelled) => c.end_reason = Some(AttemptEndReason::Cancelled),
            Some(Outcome::Failed)
                if !rejected_for_response
                    || !a.stop.as_ref().is_some_and(StopEvidence::confirmed) =>
            {
                c.end_reason = Some(AttemptEndReason::Error)
            }
            _ => {}
        }
    }
    Ok(c)
}
fn tail(db: &Connection, id: i64, stream: &str) -> Result<CheckOutput> {
    let raw: Option<(Vec<u8>, i64)> = db.query_row("SELECT coalesce(substr(bytes,-4096),x''),total_bytes FROM command_output WHERE command_id=?1 AND stream=?2", params![id,stream], |r| Ok((r.get(0)?,r.get(1)?))).optional()?;
    Ok(match raw {
        Some((bytes, total)) => CheckOutput {
            text: String::from_utf8_lossy(&bytes).into_owned(),
            truncated: total > bytes.len() as i64,
        },
        None => CheckOutput {
            text: String::new(),
            truncated: false,
        },
    })
}
pub(super) fn check(db: &Connection, id: i64) -> Result<Option<TimelineCheck>> {
    let run: CommandRun =
        decode(db.query_row("SELECT data FROM commands WHERE id=?1", [id], |r| r.get(0))?)?;
    if run.publication.is_some() {
        return Ok(None);
    }
    let after_attempt_id = match run.after_attempt_id {
        Some(id) => Some(id),
        None => {
            let raw: Option<String> = db
                .query_row(
                    "SELECT data FROM checkpoints WHERE id=?1",
                    [run.input_checkpoint],
                    |r| r.get(0),
                )
                .optional()?;
            raw.map(decode::<Checkpoint>)
                .transpose()?
                .and_then(|c| c.attempt_id)
        }
    };
    let state = match run.outcome {
        None => CheckState::Running,
        Some(Outcome::Cancelled) => CheckState::Cancelled,
        Some(Outcome::Succeeded) if run.stop.as_ref().is_some_and(StopEvidence::confirmed) => {
            CheckState::Passed
        }
        _ => CheckState::Failed,
    };
    Ok(Some(TimelineCheck {
        command_id: id,
        after_attempt_id,
        command: run.request,
        working_directory: run.working_directory,
        state,
        counts: None,
        started_ms: run.started_ms,
        ended_ms: run.ended_ms,
        duration_ms: run
            .ended_ms
            .and_then(|end| end.checked_sub(run.started_ms))
            .filter(|d| *d >= 0),
        exit_code: run.process.and_then(|p| p.exit_code),
        stdout: tail(db, id, "stdout")?,
        stderr: tail(db, id, "stderr")?,
    }))
}

pub(super) fn page_facts(
    db: &Connection,
    task: i64,
    entries: &[TimelineEntry],
    version: i64,
) -> Result<(
    Vec<AttemptChapter>,
    Vec<TimelineCheck>,
    Vec<MessageDelivery>,
)> {
    let mut attempts = BTreeSet::new();
    let mut commands = BTreeSet::new();
    let mut messages = BTreeSet::new();
    for e in entries {
        if let Some(s) = &e.source {
            attempts.insert(s.attempt_id);
        }
        match &e.reference {
            Some(TimelineReference::Command(id)) => {
                commands.insert(*id);
            }
            Some(TimelineReference::Message(id)) => {
                messages.insert(*id);
            }
            _ => {}
        }
        if let Some(TimelinePayload::MessageDelivery { ids }) = &e.payload {
            messages.extend(ids);
        }
    }
    // Polls with no new journal entries still refresh the active output and chapter.
    if let Some(a) = store::last_attempt(db, task)? {
        attempts.insert(a.id);
    }
    let last: Option<(i64, String)> = db
        .query_row(
            "SELECT id,data FROM commands WHERE task_id=?1 ORDER BY id DESC LIMIT 1",
            [task],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    if let Some((id, raw)) = last {
        let run: CommandRun = decode(raw)?;
        if run.ended_ms.is_none() {
            commands.insert(id);
        }
    }
    let checks = commands
        .into_iter()
        .map(|id| check(db, id))
        .collect::<Result<Vec<_>>>()?
        .into_iter()
        .flatten()
        .collect::<Vec<_>>();
    attempts.extend(checks.iter().filter_map(|c| c.after_attempt_id));
    let mut chapters = Vec::new();
    for id in attempts {
        let raw: Option<String> = db
            .query_row(
                "SELECT data FROM attempts WHERE task_id=?1 AND id=?2",
                params![task, id],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(raw) = raw {
            chapters.push(chapter(db, &decode(raw)?, version)?);
        }
    }
    let mut receipts = Vec::new();
    if version >= 15 {
        for id in messages {
            let (status, delivery, at, attempt, text, deleted): (
                String,
                Option<String>,
                Option<i64>,
                Option<i64>,
                Option<String>,
                bool,
            ) = if version >= 33 {
                db.query_row("SELECT status,delivery,delivered_ms,delivered_attempt_id,text,deleted FROM user_messages WHERE task_id=?1 AND id=?2", params![task,id], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?)))?
            } else if version >= 24 {
                db.query_row("SELECT status,delivery,delivered_ms,delivered_attempt_id FROM user_messages WHERE task_id=?1 AND id=?2", params![task,id], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,None,false)))?
            } else {
                (
                    db.query_row(
                        "SELECT status FROM user_messages WHERE task_id=?1 AND id=?2",
                        params![task, id],
                        |r| r.get(0),
                    )?,
                    None,
                    None,
                    None,
                    None,
                    false,
                )
            };
            let state = if status == "cancelled" {
                Some(MessageDeliveryState::Cancelled)
            } else {
                match delivery.as_deref() {
                    Some("pending") => Some(MessageDeliveryState::Pending),
                    Some("delivered") => Some(MessageDeliveryState::Delivered),
                    Some("handled") => Some(MessageDeliveryState::Handled),
                    _ => None,
                }
            };
            receipts.push(MessageDelivery {
                text,
                deleted,
                editable: version >= 33
                    && matches!(status.as_str(), "pending" | "applied")
                    && delivery.as_deref() == Some("pending")
                    && !deleted,
                message_id: id,
                state,
                delivered_ms: at,
                attempt_id: attempt,
            });
        }
    }
    Ok((chapters, checks, receipts))
}

impl ToolMetadata {
    pub(crate) fn from_tool(tool: &AgentTool) -> Self {
        let (kind, paths, working_directory, command) = match tool {
            AgentTool::Command {
                command, directory, ..
            } => (
                ToolKind::Command,
                Vec::new(),
                Some(directory.clone()),
                Some(command.clone()),
            ),
            AgentTool::FileChange { paths } => (ToolKind::Modify, paths.clone(), None, None),
            AgentTool::Subagent { .. } => (ToolKind::Other, Vec::new(), None, None),
        };
        Self {
            kind,
            targets: paths
                .into_iter()
                .map(|path| ToolTarget {
                    path,
                    additions: None,
                    deletions: None,
                })
                .collect(),
            working_directory,
            command,
        }
    }
    pub(crate) fn native_input(name: &str, input: &serde_json::Value) -> Option<Self> {
        let (kind, key) = match name {
            "Read" => (ToolKind::Read, "file_path"),
            "Glob" | "Grep" => (ToolKind::Search, "path"),
            "view_file" => (ToolKind::Read, "AbsolutePath"),
            "list_dir" => (ToolKind::Read, "DirectoryPath"),
            "find_by_name" => (ToolKind::Search, "SearchDirectory"),
            "grep_search" => (ToolKind::Search, "SearchPath"),
            "webSearch" | "WebSearch" | "WebFetch" | "read_url_content" => (ToolKind::Search, ""),
            _ => (ToolKind::Other, ""),
        };
        let targets = input
            .get(key)
            .and_then(serde_json::Value::as_str)
            .filter(|p| !p.is_empty() && p.len() <= 8192)
            .map(|p| ToolTarget {
                path: p.into(),
                additions: None,
                deletions: None,
            })
            .into_iter()
            .collect();
        Some(Self {
            kind,
            targets,
            working_directory: None,
            command: None,
        })
    }
}
#[cfg(target_os = "macos")]
impl Store {
    pub(crate) fn observe_native_tool(
        &mut self,
        attempt: i64,
        turn: &str,
        item: &str,
        name: &str,
        input: &serde_json::Value,
        status: AgentToolStatus,
    ) -> Result<()> {
        let Some(metadata) = ToolMetadata::native_input(name, input) else {
            return Ok(());
        };
        let a = self.attempt(attempt)?;
        let mut e = entry(TimelineKind::Tool, name);
        e.source = Some(source(&self.db, attempt)?);
        e.payload = Some(TimelinePayload::Tool {
            activity: ToolActivity {
                turn_id: turn.into(),
                item_id: item.into(),
                status,
                metadata,
            },
        });
        self.observe_timeline(a.task_id, e)
    }
}

/// Count only a complete, internally consistent unified patch. Opaque provider
/// edit descriptions and incomplete hunks deliberately have no line counts.
pub(crate) fn patch_counts(patch: &str) -> Option<(u64, u64)> {
    let mut counts = (0u64, 0u64);
    let mut remaining = (0u64, 0u64);
    let mut hunks = 0;
    for line in patch.lines() {
        if line.starts_with("@@ ") {
            if remaining != (0, 0) {
                return None;
            }
            let mut parts = line.split_whitespace();
            if parts.next()? != "@@" {
                return None;
            }
            let parse = |s: &str, prefix| -> Option<u64> {
                let range = s.strip_prefix(prefix)?;
                let mut pair = range.split(',');
                pair.next()?.parse::<u64>().ok()?;
                let count = pair
                    .next()
                    .map(str::parse::<u64>)
                    .transpose()
                    .ok()?
                    .unwrap_or(1);
                if pair.next().is_some() {
                    return None;
                }
                Some(count)
            };
            remaining = (parse(parts.next()?, '-')?, parse(parts.next()?, '+')?);
            if parts.next()? != "@@" {
                return None;
            }
            hunks += 1;
        } else if remaining != (0, 0) {
            match line.as_bytes().first()? {
                b' ' => {
                    remaining.0 = remaining.0.checked_sub(1)?;
                    remaining.1 = remaining.1.checked_sub(1)?;
                }
                b'-' => {
                    remaining.0 = remaining.0.checked_sub(1)?;
                    counts.1 += 1;
                }
                b'+' => {
                    remaining.1 = remaining.1.checked_sub(1)?;
                    counts.0 += 1;
                }
                b'\\' if line == "\\ No newline at end of file" => {}
                _ => return None,
            }
        } else if !(line.starts_with("diff --git ")
            || line.starts_with("index ")
            || line.starts_with("--- ")
            || line.starts_with("+++ ")
            || line.starts_with("new file mode ")
            || line.starts_with("deleted file mode ")
            || line == "\\ No newline at end of file")
        {
            return None;
        }
    }
    (hunks > 0 && remaining == (0, 0)).then_some(counts)
}

#[cfg(target_os = "macos")]
pub(crate) fn check_handoff(
    db: &Connection,
    task: i64,
    ids: &[i64],
    request: &crate::orchestration::ModelRequest,
    failed: bool,
) -> Result<()> {
    let Some(id) = ids.last() else { return Ok(()) };
    let Some(check) = check(db, *id)? else {
        return Ok(());
    };
    let Some(attempt) = check.after_attempt_id else {
        return Ok(());
    };
    let previous = chapter(db, &store::attempt(db, attempt)?, 24)?;
    let mut e = entry(
        TimelineKind::Handoff,
        if failed {
            "Returned to role after failed checks"
        } else {
            "Handed off to role after passed checks"
        },
    );
    e.source = Some(previous.source.clone());
    e.reference = Some(TimelineReference::Command(*id));
    e.payload = Some(TimelinePayload::Transition {
        end_reason: if failed {
            AttemptEndReason::ChecksFailedReturn
        } else {
            previous.end_reason.unwrap_or(AttemptEndReason::Continuing)
        },
        assessment: previous.assessment,
        handoff: Some(RoleHandoff {
            note_refs: request.note_refs.clone(),
            from: previous.source.role,
            to: request.role.clone(),
            reason: request.reason.clone(),
        }),
        planned_work: previous.planned_work,
    });
    append(db, task, e)
}
