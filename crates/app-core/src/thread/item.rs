use super::render::RenderFacts;
use crate::attachment::ATTACHED_FILES;
use crate::timeline::{ApprovalOutcome, AttemptEndReason, TimelineReference, ToolTarget};
use crate::Effort;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ThreadItem {
    pub id: String,
    pub ordinal: i64,
    pub revision: i64,
    pub value: Item,
    pub summary_text: Option<String>,
    pub render: RenderFacts,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct Content {
    pub(super) value: Item,
    pub(super) summary_text: Option<String>,
    pub(super) render: RenderFacts,
}
impl Content {
    pub(super) fn new(value: Item) -> Self {
        let summary_text = match &value {
            Item::Branch { branch } => branch
                .blocks
                .iter()
                .flat_map(|block| match block {
                    Block::Work { steps, .. } => steps.as_slice(),
                    block => std::slice::from_ref(block),
                })
                .rev()
                .find_map(|block| match block {
                    Block::Prose { text, .. } => {
                        let flat = text
                            .split(['\n', '\r'])
                            .filter(|line| !line.is_empty())
                            .collect::<Vec<_>>()
                            .join(" ")
                            .trim()
                            .to_owned();
                        (!flat.is_empty()).then_some(flat)
                    }
                    _ => None,
                }),
            _ => None,
        };
        let render = RenderFacts::new(&value);
        Self {
            value,
            summary_text,
            render,
        }
    }
    pub(super) fn item(self, id: String, ordinal: i64, revision: i64) -> ThreadItem {
        ThreadItem {
            id,
            ordinal,
            revision,
            value: self.value,
            summary_text: self.summary_text,
            render: self.render,
        }
    }
}

// The words of a saved item, read without its render facts: what find counts
// and what copying the whole conversation writes.
#[derive(Deserialize)]
pub(super) struct Words {
    value: Item,
    summary_text: Option<String>,
}

// The page already knows how to read Markdown. Keep those sources separate
// from literal text such as a user's message or an error.
#[derive(Default)]
pub(super) struct Shown<'a> {
    pub plain: Vec<&'a str>,
    pub markdown: Vec<&'a str>,
}

impl Words {
    // The words the thread shows for the item without opening a fold, as the
    // page draws them (rows.tsx, blocks.tsx): what find counts.
    pub(super) fn shown(&self) -> Shown<'_> {
        let mut shown = Shown::default();
        match &self.value {
            Item::Gap { text, .. } | Item::Notice { text, .. } | Item::Problem { text, .. } => {
                shown.plain.push(text);
            }
            Item::Question { text, .. } => shown.markdown.push(text),
            Item::User(message) => shown.plain.push(&message.text),
            Item::Lead { lead } => {
                for block in &lead.blocks {
                    if let Block::Prose { text, .. } = block {
                        shown.markdown.push(text);
                    } else {
                        shown.plain.extend(block.plain_text().into_iter().flatten());
                    }
                }
            }
            Item::Branch { branch } => {
                shown.plain.push(&branch.role);
                shown.plain.extend(ask(branch));
                if let Some(summary) = self.markdown_report(branch) {
                    shown.markdown.push(summary);
                } else {
                    shown.plain.extend(branch.summary.as_deref());
                }
            }
        }
        shown
    }
    // The item as Markdown paragraphs, as a reader copies the conversation:
    // who spoke and their words. `named` holds whether the Lead's name already
    // tops the run of Lead entries this one continues.
    pub(super) fn markdown(&self, lead_name: &str, named: &mut bool, parts: &mut Vec<String>) {
        let words = |texts: &mut dyn Iterator<Item = &str>| -> Vec<String> {
            texts
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .map(str::to_owned)
                .collect()
        };
        let lead_words = match &self.value {
            Item::Lead { lead } => Some(words(&mut lead.blocks.iter().filter_map(|b| match b {
                Block::Prose { text, .. } => Some(text.as_str()),
                _ => None,
            }))),
            Item::Question { text, .. } => Some(words(&mut std::iter::once(text.as_str()))),
            _ => None,
        };
        if let Some(said) = lead_words {
            if !said.is_empty() && !*named {
                parts.push(format!("**{lead_name}**"));
                *named = true;
            }
            parts.extend(said);
            return;
        }
        *named = false;
        match &self.value {
            Item::User(message) => {
                parts.push("**You**".to_owned());
                parts.extend(words(&mut std::iter::once(message.text.as_str())));
                parts.extend(message.files.iter().map(|file| format!("- {}", file.name)));
            }
            Item::Branch { branch } => {
                parts.push(match ask(branch) {
                    Some(ask) => format!("**{}**: {ask}", branch.role),
                    None => format!("**{}**", branch.role),
                });
                let report = self.markdown_report(branch).or(branch.summary.as_deref());
                parts.extend(words(&mut report.into_iter()));
            }
            Item::Gap { text, .. } | Item::Notice { text, .. } | Item::Problem { text, .. } => {
                parts.extend(words(&mut std::iter::once(text.as_str())));
            }
            Item::Lead { .. } | Item::Question { .. } => {}
        }
    }
    // A failed call shows the plain reason it ended instead of its report.
    fn markdown_report(&self, branch: &Branch) -> Option<&str> {
        let failed = branch.end_reason == Some(AttemptEndReason::Error);
        self.summary_text
            .as_deref()
            .filter(|s| !failed && !s.is_empty())
    }
}
// What the Lead asked a role: the first line of its instructions, unless the
// core fell back to the role's name.
fn ask(branch: &Branch) -> Option<&str> {
    branch
        .title
        .split('\n')
        .find(|line| !line.is_empty())
        .filter(|ask| *ask != branch.role)
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MessageFile {
    pub name: String,
    pub path: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(from = "StoredUser")]
pub struct UserMessage {
    pub id: String,
    pub text: String,
    pub files: Vec<MessageFile>,
    pub delivery: Option<UserDelivery>,
}

// Only older rows lack a files field. Never split an already decoded body again.
#[derive(Deserialize)]
struct StoredUser {
    id: String,
    text: String,
    files: Option<Vec<MessageFile>>,
    delivery: Option<UserDelivery>,
}

impl From<StoredUser> for UserMessage {
    fn from(row: StoredUser) -> Self {
        if let Some(files) = row.files {
            Self {
                id: row.id,
                text: row.text,
                files,
                delivery: row.delivery,
            }
        } else {
            Self::new(row.id, row.text, row.delivery)
        }
    }
}

pub(crate) fn message_parts(text: &str) -> (&str, Vec<MessageFile>) {
    if let Some((body, raw)) = text.rsplit_once(ATTACHED_FILES) {
        if let Ok(files) = serde_json::from_str(raw) {
            return (body, files);
        }
    }
    (text, Vec::new())
}

impl UserMessage {
    pub(super) fn new(id: String, mut text: String, delivery: Option<UserDelivery>) -> Self {
        let (body, files) = message_parts(&text);
        text.truncate(body.len());
        Self {
            id,
            text,
            files,
            delivery,
        }
    }
}

// Old cached rows stored the English label instead of the state.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UserDelivery {
    #[serde(alias = "Not sent")]
    Cancelled,
    #[serde(alias = "Not started")]
    Pending,
}

// The enum shape is Swift's Codable representation, which the page's schema
// (`apps/web/src/native/schema.ts`) decodes and saved rows keep. The desktop only
// decodes these values; it never reconstructs them from provider events.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Item {
    Gap {
        id: String,
        text: String,
    },
    User(UserMessage),
    Lead {
        #[serde(rename = "_0")]
        lead: Lead,
    },
    Branch {
        #[serde(rename = "_0")]
        branch: Branch,
    },
    Notice {
        id: String,
        text: String,
    },
    Problem {
        id: String,
        text: String,
        // None in items saved before problems had names.
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        detail: Option<String>,
    },
    Question {
        id: String,
        text: String,
        author: Option<ProseAuthor>,
    },
}

impl Item {
    pub(super) fn id(&self) -> String {
        match self {
            Self::Gap { id, .. }
            | Self::User(UserMessage { id, .. })
            | Self::Notice { id, .. }
            | Self::Problem { id, .. }
            | Self::Question { id, .. } => id.clone(),
            Self::Lead { lead } => format!("lead-{}-{}", lead.attempt_id, lead.segment_id),
            Self::Branch { branch } => format!("branch-{}", branch.attempt_id),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Lead {
    /// Name at execution time, present only for a saved start snapshot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rewind_role: Option<String>,
    #[serde(rename = "attemptID")]
    pub attempt_id: i64,
    pub model: String,
    pub provider: String,
    #[serde(default)]
    pub effort: Option<Effort>,
    pub kind: LeadKind,
    pub started_ms: Option<i64>,
    pub ended_ms: Option<i64>,
    #[serde(rename = "segmentID")]
    pub segment_id: String,
    pub blocks: Vec<Block>,
    pub live: bool,
    pub live_label: Option<String>,
    #[serde(default)]
    pub last_output_ms: Option<i64>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LeadKind {
    Plan,
    Check,
    Final,
    Conversation,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Branch {
    #[serde(default)]
    pub replies: Vec<RoleReply>,
    #[serde(default)]
    pub signed_out: bool,
    #[serde(default)]
    pub role_id: Option<String>,
    #[serde(rename = "attemptID")]
    pub attempt_id: i64,
    pub title: String,
    pub role: String,
    pub symbol: crate::RoleSymbol,
    pub model: String,
    pub provider: String,
    #[serde(default)]
    pub effort: Option<Effort>,
    pub state: BranchState,
    pub started_ms: Option<i64>,
    pub ended_ms: Option<i64>,
    pub end_reason: Option<AttemptEndReason>,
    /// A failed call's own exit code, as the call row shows it.
    #[serde(default)]
    pub exit_code: Option<i32>,
    pub summary: Option<String>,
    pub redo: usize,
    pub blocks: Vec<Block>,
    pub live_label: Option<String>,
    #[serde(default)]
    pub last_output_ms: Option<i64>,
}
/// An accepted question remains visible even before any provider attempt exists.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RoleReply {
    pub id: i64,
    pub question: String,
    pub attempts: Vec<Branch>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BranchState {
    Now,
    Done,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProseAuthor {
    pub model: String,
    pub provider: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Block {
    Prose {
        id: String,
        text: String,
        streaming: bool,
        interrupted: bool,
        author: Option<ProseAuthor>,
    },
    Thinking {
        id: String,
        seconds: Option<i64>,
        text: String,
        streaming: bool,
    },
    Tools {
        id: String,
        tally: ToolTally,
    },
    ModelChange {
        id: String,
        text: String,
    },
    Status {
        id: String,
        text: String,
    },
    /// The answer sent to the turn's approval request or to one of its
    /// questions, as the timeline recorded it (`timeline::ApprovalAnswer`).
    Approval {
        id: String,
        outcome: ApprovalOutcome,
        verb: String,
        asked: String,
        question: bool,
        reply: Option<String>,
    },
    Output {
        id: String,
        text: String,
        streaming: bool,
    },
    Error {
        id: String,
        text: String,
    },
    Files {
        id: String,
        files: Vec<ToolTarget>,
    },
    // Where the Lead handed work to a role. The branch row below draws the
    // call, so the block carries only its place: the Lead's last line before
    // it is not the one still working.
    RoleCall {
        id: String,
    },
    Work {
        id: String,
        steps: Vec<Block>,
    },
}
impl Block {
    // An error shows its first line; the rest opens under Log. An approval
    // answer shows the answer, what it was for and the reply to a question.
    fn plain_text(&self) -> [Option<&str>; 3] {
        match self {
            Self::Status { text, .. } | Self::ModelChange { text, .. } => [Some(text), None, None],
            Self::Approval {
                verb, asked, reply, ..
            } => [Some(verb), Some(asked), reply.as_deref()],
            Self::Error { text, .. } => [
                Some(
                    text.trim()
                        .split('\n')
                        .find(|line| !line.is_empty())
                        .unwrap_or(text),
                ),
                None,
                None,
            ],
            _ => [None, None, None],
        }
    }
    pub(super) fn id(&self) -> String {
        match self {
            Self::Prose { id, .. }
            | Self::Thinking { id, .. }
            | Self::Tools { id, .. }
            | Self::ModelChange { id, .. }
            | Self::Status { id, .. }
            | Self::Approval { id, .. }
            | Self::Output { id, .. }
            | Self::Error { id, .. }
            | Self::Files { id, .. }
            | Self::RoleCall { id }
            | Self::Work { id, .. } => id.clone(),
        }
    }
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ToolTally {
    pub records: Vec<CommandRecord>,
    pub read: BTreeSet<String>,
    pub searches: usize,
    pub modified: BTreeSet<String>,
    pub commands: usize,
    /// Steps in the in-app browser; older saved tallies have none.
    #[serde(default)]
    pub browses: usize,
    pub failed: usize,
    pub declined: usize,
}
impl ToolTally {
    pub(super) fn is_empty(&self) -> bool {
        self.records.is_empty()
            && self.read.is_empty()
            && self.modified.is_empty()
            && self.searches + self.commands + self.browses + self.failed + self.declined == 0
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CommandRecord {
    #[serde(default)]
    pub started_ms: Option<i64>,
    pub id: String,
    pub command: Option<String>,
    pub directory: Option<String>,
    pub reference: Option<TimelineReference>,
    pub running: bool,
    #[serde(default)]
    pub failed: bool,
    /// The call ended before the command reported a result, including a
    /// command Bremen stopped while cleaning up the call. Not a failure.
    #[serde(default)]
    pub unobserved: bool,
}
