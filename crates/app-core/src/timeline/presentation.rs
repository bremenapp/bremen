//! Structured display facts. None means the source did not establish the value.
use super::{
    params, store, AgentTool, AgentToolStatus, Attempt, Connection, Deserialize, Outcome, Purpose,
    Result, RoleSymbol, Serialize, StopEvidence, Store, TimelineEntry, TimelineKind,
    TimelineReference, TimelineSource,
};
use crate::Effort;
use rusqlite::OptionalExtension;
use std::collections::BTreeSet;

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
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TimelinePayload {
    TaskRequested,
    TaskResumed,
    TaskModelChanged,
    /// The task moved to a saved team; the entry's text names it.
    TeamSwitched,
    /// Bremen replaced a CLI copy between this task's calls; the text says which.
    CliUpdated,
    Assignment {
        instructions: Option<String>,
    },
    Transition {
        end_reason: AttemptEndReason,
        instructions: Option<String>,
    },
    RoleQuestion {
        id: i64,
        question: String,
    },
    // The entry's text is the role's name. The instructions stay with the
    // call in the workflow, which the branch row and team_history read.
    RoleCall {
        purpose: Purpose,
    },
    MessageDelivery {
        ids: Vec<i64>,
    },
    Tool {
        activity: ToolActivity,
    },
    /// How a native approval request or one question in a request ended.
    Approval {
        answer: ApprovalAnswer,
    },
    /// What went wrong, on an Error entry. The thread names it in words.
    Problem {
        cause: ProblemCause,
    },
}
/// Why an Error entry was recorded, decided where it is produced from typed
/// facts, never from its words.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProblemCause {
    SignedOut,
    Disconnected,
    /// The CLI stopped answering.
    Unresponsive,
    /// The subscription has no included usage left.
    UsageLimit,
    /// Not the subscription sign-in Bremen runs on.
    SignInMethod,
    /// A subscription plan Bremen does not support.
    Plan,
    /// The CLI did not start.
    NotStarted,
    /// The CLI did not give the answer Bremen expected.
    Unverified,
    /// The usage limit could not be checked before a call went on.
    QuotaAuthorization,
    /// The model's response ended before it finished.
    Interrupted,
    /// The app closed while the run was working.
    Restarted,
    /// Bremen could not confirm that file writes stopped.
    StopUnconfirmed,
    /// The CLI kept exiting before finishing a turn, so automatic resumes
    /// gave up.
    KeptExiting,
    /// The CLI kept not answering at session start, so automatic resumes
    /// gave up.
    KeptNotResponding,
    /// Any other failure that stopped the task.
    Stopped,
}
impl ProblemCause {
    /// The cause of an error that stopped a task. Only typed connection
    /// facts name a cause; any other error is a plain stop.
    pub(crate) fn of(error: &anyhow::Error) -> Self {
        use crate::providers::compatibility::{FailureCause, Refusal};
        match FailureCause::of(error) {
            FailureCause::SignedOut => Self::SignedOut,
            FailureCause::Disconnected => Self::Disconnected,
            FailureCause::Unresponsive => Self::Unresponsive,
            FailureCause::Refused(Refusal::UsageLimit) => Self::UsageLimit,
            FailureCause::Refused(Refusal::SignInMethod) => Self::SignInMethod,
            FailureCause::Refused(Refusal::Plan) => Self::Plan,
            FailureCause::NotStarted => Self::NotStarted,
            // Unverified is also what an untyped error classifies as.
            FailureCause::Unverified if error.is::<crate::providers::CompatibilityError>() => {
                Self::Unverified
            }
            FailureCause::Unverified => Self::Stopped,
        }
    }
}
/// What a native request asked and the answer it got.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalAnswer {
    pub outcome: ApprovalOutcome,
    /// The chosen option in past tense, such as "Allowed for this session",
    /// or the outcome when no option was chosen or the app sent another one.
    pub verb: String,
    /// The command, file or access the request asked for, or the question or
    /// form message, on one line.
    pub asked: String,
    /// A question or form rather than an approval.
    #[serde(default)]
    pub question: bool,
    /// The answer sent to the question, on one line; "hidden" for a secret.
    /// Form values are never kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply: Option<String>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalOutcome {
    Allowed,
    Declined,
    /// Declined and stopped the call.
    Cancelled,
    /// The provider withdrew the request or its turn ended before an answer.
    Withdrawn,
    /// A question or form got the user's answer.
    Answered,
    /// The user skipped the question.
    Skipped,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolKind {
    Read,
    Modify,
    Search,
    Command,
    /// A step in the in-app browser; its target is the address it opened.
    Browse,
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
    #[serde(default)]
    pub started_ms: Option<i64>,
    pub turn_id: String,
    pub item_id: String,
    pub status: AgentToolStatus,
    pub metadata: ToolMetadata,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AttemptChapter {
    #[serde(default)]
    pub question_for: Option<i64>,
    #[serde(default)]
    pub question_id: Option<i64>,
    pub parent_attempt: Option<i64>,
    pub attempt_id: i64,
    pub source: TimelineSource,
    pub role_name: Option<String>,
    pub role_symbol: Option<RoleSymbol>,
    /// The effort this execution was admitted with; absent in chapters stored before it was recorded.
    #[serde(default)]
    pub effort: Option<Effort>,
    pub instructions: Option<String>,
    pub started_ms: i64,
    pub ended_ms: Option<i64>,
    pub end_reason: Option<AttemptEndReason>,
    /// A failed call's own exit code (128 plus the signal that ended it).
    #[serde(default)]
    pub exit_code: Option<i32>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageDeliveryState {
    Pending,
    Delivered,
    Handled,
    Cancelled,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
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
    /// The role call the user wrote to directly; None is the Lead.
    #[serde(default)]
    pub to_attempt: Option<i64>,
    /// Queued for the Lead's next wake; it can still be sent now.
    #[serde(default)]
    pub held: bool,
}

/// The instructions of the role call that this attempt runs. A Lead attempt
/// has no role call.
pub(super) fn assigned(db: &Connection, task: i64, attempt: i64) -> Result<Option<String>> {
    Ok(
        crate::orchestration::storage::call_texts(db, task, attempt)?
            .map(|(instructions, _)| instructions),
    )
}

pub(crate) fn chapter(db: &Connection, a: &Attempt) -> Result<AttemptChapter> {
    let id = a.id;
    let role = a
        .assignment
        .crew
        .as_ref()
        .map(|b| crate::crews::revision(db, b.crew))
        .transpose()?
        .and_then(|s| {
            s.config
                .roles
                .into_iter()
                .find(|r| r.id == a.assignment.role)
        });
    let mut c = AttemptChapter {
        question_for: a.question_for,
        question_id: a.question_id,
        parent_attempt: a.parent_attempt,
        attempt_id: id,
        source: super::source(db, id)?,
        role_name: role.as_ref().map(|r| r.name.clone()),
        role_symbol: role.map(|r| r.symbol),
        effort: a.assignment.selection.as_ref().map(|s| s.effort.clone()),
        instructions: None,
        started_ms: a.started_ms,
        ended_ms: a.ended_ms,
        end_reason: None,
        exit_code: None,
    };
    let mut rejected_for_response = false;
    // At most the latest assignment and transition, using the partial index.
    for kind in ["assignment", "transition"] {
        let raw: Option<String> = db.query_row("SELECT data FROM timeline_entries INDEXED BY timeline_chapters WHERE task_id=?1 AND json_extract(data,'$.source.attempt_id')=?2 AND json_extract(data,'$.payload.kind') IN ('assignment','transition') AND json_extract(data,'$.payload.kind')=?3 ORDER BY seq DESC LIMIT 1", params![a.task_id,id,kind], |r| r.get(0)).optional()?;
        if let Some(raw) = raw {
            let e: TimelineEntry = store::decode(raw)?;
            match e.payload {
                Some(TimelinePayload::Assignment { instructions }) => c.instructions = instructions,
                Some(TimelinePayload::Transition {
                    end_reason,
                    instructions,
                }) => {
                    // A rejected execution can end as Failed while its
                    // confirmed limit boundary asks for a user response.
                    // An accepted question does not override a later failure.
                    rejected_for_response = e.kind == TimelineKind::Error
                        && end_reason == AttemptEndReason::AwaitingResponse;
                    c.instructions = instructions.or(c.instructions);
                    c.end_reason = a.ended_ms.map(|_| end_reason);
                }
                _ => {}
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
                c.end_reason = Some(AttemptEndReason::Error);
                c.exit_code = crate::store::call_exit(db, id)?;
            }
            _ => {}
        }
    }
    Ok(c)
}
pub(crate) fn page_facts(
    db: &Connection,
    task: i64,
    entries: &[TimelineEntry],
) -> Result<(Vec<AttemptChapter>, Vec<MessageDelivery>)> {
    let mut attempts = BTreeSet::new();
    let mut messages = BTreeSet::new();
    for e in entries {
        if let Some(s) = &e.source {
            attempts.insert(s.attempt_id);
        }
        if let Some(TimelineReference::Message(id)) = &e.reference {
            messages.insert(*id);
        }
        if let Some(TimelinePayload::MessageDelivery { ids }) = &e.payload {
            messages.extend(ids);
        }
    }
    // Polls with no new journal entries still refresh the active output and chapter.
    if let Some(a) = store::last_attempt(db, task)? {
        attempts.insert(a.id);
    }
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
            chapters.push(chapter(db, &store::decode(raw)?)?);
        }
    }
    let mut receipts = Vec::new();
    for id in messages {
        let (status, delivery, client_id, mut receipt): (String, Option<String>, String, MessageDelivery) = db.query_row("SELECT status,delivery,delivered_ms,delivered_attempt_id,text,deleted,to_attempt,client_id,held FROM user_messages WHERE task_id=?1 AND id=?2", params![task,id], |r| Ok((r.get(0)?, r.get(1)?, r.get(7)?, MessageDelivery {
            text: r.get(4)?,
            editable: false,
            deleted: r.get(5)?,
            message_id: id,
            state: None,
            delivered_ms: r.get(2)?,
            attempt_id: r.get(3)?,
            to_attempt: r.get(6)?,
            held: r.get(8)?,
        })))?;
        // Stopping the workflow cannot undo a provider's delivery receipt.
        // Unknown delivery remains unknown, even after cancellation.
        receipt.state = match delivery.as_deref() {
            Some("delivered") => Some(MessageDeliveryState::Delivered),
            Some("handled") => Some(MessageDeliveryState::Handled),
            Some("pending") if status == "cancelled" => Some(MessageDeliveryState::Cancelled),
            Some("pending") => Some(MessageDeliveryState::Pending),
            _ => None,
        };
        receipt.held &= status == "pending";
        receipt.editable = matches!(status.as_str(), "pending" | "applied")
            && delivery.as_deref() == Some("pending")
            && !receipt.deleted
            && !crate::orchestration::is_approval_receipt(&client_id);
        receipts.push(receipt);
    }
    Ok((chapters, receipts))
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
            // The browser's address is its target; the step shows the action.
            "mcp__app_team__team_browser" | "team_browser" => (ToolKind::Browse, "url"),
            // Its answers are recorded as the request's answer, not as a step.
            "AskUserQuestion" => return None,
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
        let mut e = super::entry(TimelineKind::Tool, name.into());
        e.source = Some(super::source(&self.db, attempt)?);
        e.payload = Some(TimelinePayload::Tool {
            activity: ToolActivity {
                started_ms: (status == AgentToolStatus::Running)
                    .then(crate::store::now)
                    .transpose()?,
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
