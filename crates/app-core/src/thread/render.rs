//! Small display summaries prepared with the item, never during a UI render.
use super::{
    BTreeMap, BTreeSet, Block, CheckState, CommandRecord, Deserialize, Item, Serialize, ToolTarget,
};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct RenderFacts {
    #[serde(default)]
    pub replies: BTreeMap<i64, RenderFacts>,
    pub role: Option<ThreadRole>,
    pub activity: Vec<ActivityLine>,
    pub work: BTreeMap<String, WorkSummary>,
    pub files: Vec<ToolTarget>,
    pub streaming: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ThreadRole {
    pub id: String,
    pub name: Option<String>,
    pub symbol: Option<crate::RoleSymbol>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ActivityLine {
    pub id: String,
    pub verb: String,
    pub text: String,
    pub mono: bool,
    pub failed: bool,
    pub additions: Option<u64>,
    pub deletions: Option<u64>,
}
impl ActivityLine {
    fn new(id: String, verb: &str, text: String) -> Self {
        Self {
            id,
            verb: verb.into(),
            text,
            mono: false,
            failed: false,
            additions: None,
            deletions: None,
        }
    }
    fn mono(mut self) -> Self {
        self.mono = true;
        self
    }
    fn failed(mut self) -> Self {
        self.failed = true;
        self
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WorkSummary {
    pub phrases: Vec<Phrase>,
    pub commands: Vec<CommandRecord>,
    pub thought: String,
    pub now: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Phrase {
    pub verb: String,
    pub count: usize,
    pub noun: String,
    pub tone: Tone,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tone {
    Plain,
    Failed,
    Declined,
}

fn count(n: usize, noun: &str) -> String {
    format!("{n} {noun}{}", if n == 1 { "" } else { "s" })
}
fn first(text: &str) -> &str {
    text.split(['\n', '\r'])
        .find(|line| !line.is_empty())
        .unwrap_or("")
}
fn steps(blocks: &[Block]) -> impl DoubleEndedIterator<Item = &Block> {
    blocks.iter().flat_map(|block| match block {
        Block::Work { steps, .. } => steps.as_slice(),
        block => std::slice::from_ref(block),
    })
}
fn summarize<'a>(steps: impl DoubleEndedIterator<Item = &'a Block>) -> WorkSummary {
    let mut records = vec![];
    let mut read = BTreeSet::new();
    let mut modified = BTreeSet::new();
    let (mut searches, mut commands, mut browses, mut failed, mut declined) = (0, 0, 0, 0, 0);
    let (mut thinking, mut seconds, mut last_thinking) = (false, 0, false);
    for block in steps {
        last_thinking = matches!(
            block,
            Block::Thinking {
                streaming: true,
                ..
            }
        );
        match block {
            Block::Thinking {
                seconds: elapsed, ..
            } => {
                thinking = true;
                seconds += elapsed.unwrap_or(0);
            }
            Block::Tools { tally, .. } => {
                records.extend(tally.records.iter().filter(|r| !r.running).cloned());
                read.extend(&tally.read);
                modified.extend(&tally.modified);
                searches += tally.searches;
                commands += tally.commands;
                browses += tally.browses;
                failed += tally.failed;
                declined += tally.declined;
            }
            _ => (),
        }
    }
    let mut phrases = vec![];
    for (n, verb, noun, plural) in [
        (read.len(), "Explored", "file", "files"),
        (
            searches,
            if read.is_empty() { "Explored" } else { "" },
            "search",
            "searches",
        ),
        (modified.len(), "Edited", "file", "files"),
        (commands, "Ran", "command", "commands"),
        (browses, "Browsed", "step", "steps"),
    ] {
        if n > 0 {
            phrases.push(Phrase {
                verb: verb.into(),
                count: n,
                noun: if n == 1 { noun } else { plural }.into(),
                tone: Tone::Plain,
            });
        }
    }
    if failed > 0 {
        phrases.push(Phrase {
            verb: String::new(),
            count: failed,
            noun: "failed".into(),
            tone: Tone::Failed,
        });
    }
    if declined > 0 {
        phrases.push(Phrase {
            verb: String::new(),
            count: declined,
            noun: "denied".into(),
            tone: Tone::Declined,
        });
    }
    let thought = if !thinking {
        "Worked".into()
    } else if seconds == 0 {
        "Thought".into()
    } else if seconds < 60 {
        format!("Thought for {seconds}s")
    } else {
        format!("Thought for {}m {}s", seconds / 60, seconds % 60)
    };
    if records.len() > 3 {
        records.drain(..records.len() - 3);
    }
    WorkSummary {
        phrases,
        commands: records,
        thought,
        now: if last_thinking { "Thinking" } else { "Working" }.into(),
    }
}
impl RenderFacts {
    pub(super) fn new(item: &Item) -> Self {
        let blocks = match item {
            Item::Lead { lead } => &lead.blocks,
            Item::Branch { branch } => &branch.blocks,
            _ => return Self::default(),
        };
        let mut facts = Self::default();
        if let Item::Branch { branch } = item {
            for reply in branch.replies.iter().flat_map(|r| &r.attempts) {
                let render = Self::new(&Item::Branch {
                    branch: reply.clone(),
                });
                facts.streaming |= render.streaming;
                facts.replies.insert(reply.attempt_id, render);
            }
        }
        facts.work.insert("all".into(), summarize(steps(blocks)));
        for block in blocks {
            match block {
                Block::Work { id, steps } => {
                    facts.work.insert(id.clone(), summarize(steps.iter()));
                }
                Block::Tools { id, .. } => {
                    facts
                        .work
                        .insert(id.clone(), summarize(std::iter::once(block)));
                }
                _ => (),
            }
        }
        for block in steps(blocks) {
            if let Block::Tools { id, .. } = block {
                facts
                    .work
                    .insert(id.clone(), summarize(std::iter::once(block)));
            }
            facts.streaming |= matches!(
                block,
                Block::Prose {
                    streaming: true,
                    ..
                } | Block::Thinking {
                    streaming: true,
                    ..
                } | Block::Output {
                    streaming: true,
                    ..
                }
            );
            match block {
                Block::Thinking {
                    id,
                    text,
                    streaming,
                    ..
                } => facts.activity.push(ActivityLine::new(
                    id.into(),
                    if *streaming { "Thinking" } else { "Thought" },
                    first(text).into(),
                )),
                Block::Tools { id, tally } => {
                    for path in &tally.modified {
                        if !path.contains('\0') {
                            facts.activity.push(
                                ActivityLine::new(format!("{id}{path}"), "Edited", path.into())
                                    .mono(),
                            );
                        }
                    }
                    for record in &tally.records {
                        // The role's Actions list matches this id to leave
                        // each command to its status-marked command row.
                        facts.activity.push(
                            ActivityLine::new(
                                format!("{id}{}", record.id),
                                if record.running { "Running" } else { "Ran" },
                                // One line, like every activity line; the record
                                // keeps the whole command.
                                first(record.command.as_deref().unwrap_or("a command")).into(),
                            )
                            .mono(),
                        );
                    }
                    if !tally.read.is_empty() {
                        facts.activity.push(ActivityLine::new(
                            format!("{id}-read"),
                            "Read",
                            count(tally.read.len(), "file"),
                        ));
                    }
                    if tally.searches > 0 {
                        facts.activity.push(ActivityLine::new(
                            format!("{id}-search"),
                            "Searched",
                            count(tally.searches, "time"),
                        ));
                    }
                    if tally.browses > 0 {
                        facts.activity.push(ActivityLine::new(
                            format!("{id}-browse"),
                            "Browsed",
                            count(tally.browses, "step"),
                        ));
                    }
                    if tally.failed > 0 {
                        facts.activity.push(
                            ActivityLine::new(
                                format!("{id}-failed"),
                                "Failed",
                                count(tally.failed, "step"),
                            )
                            .failed(),
                        );
                    }
                }
                Block::Files { id, files } => {
                    for file in files {
                        let mut line = ActivityLine::new(
                            format!("{id}{}", file.path),
                            "Edited",
                            (&file.path).into(),
                        )
                        .mono();
                        line.additions = file.additions;
                        line.deletions = file.deletions;
                        facts.activity.push(line);
                        if let Some(existing) = facts.files.iter_mut().find(|f| f.path == file.path)
                        {
                            *existing = file.clone();
                        } else {
                            facts.files.push(file.clone());
                        }
                    }
                }
                Block::Output { id, text, .. } => facts.activity.push(ActivityLine::new(
                    id.into(),
                    "Output",
                    count(
                        text.split(['\n', '\r']).filter(|s| !s.is_empty()).count(),
                        "line",
                    ),
                )),
                Block::Prose { id, text, .. } => {
                    facts
                        .activity
                        .push(ActivityLine::new(id.into(), "Wrote", first(text).into()))
                }
                Block::Check { check } => {
                    let mut line = ActivityLine::new(
                        format!("check-{}", check.command_id),
                        "Checked",
                        std::iter::once(check.command.program.to_string_lossy().into_owned())
                            .chain(check.command.args.clone())
                            .collect::<Vec<_>>()
                            .join(" "),
                    )
                    .mono();
                    line.failed = check.state == CheckState::Failed;
                    facts.activity.push(line);
                }
                Block::Error { id, text } => facts
                    .activity
                    .push(ActivityLine::new(id.into(), "Error", first(text).into()).failed()),
                Block::Status { id, text } | Block::ModelChange { id, text } => facts
                    .activity
                    .push(ActivityLine::new(id.into(), "", text.into())),
                // The role's Actions list draws each answer from its block.
                Block::Approval { .. } | Block::RoleCall { .. } | Block::Work { .. } => (),
            }
            // Keep the same five visible steps, with bounded allocation even
            // when a completed chapter contains a long saved command history.
            if facts.activity.len() > 5 {
                facts.activity.drain(..facts.activity.len() - 5);
            }
        }
        facts
    }
}
