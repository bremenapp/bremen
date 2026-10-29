use super::work_store::{read, revision, text};
use super::WorkTask;
use crate::conversations::{Conversation, ConversationMessage};
use crate::store::{decode, encode};
use crate::Store;
use anyhow::Result;
use rusqlite::{params, Connection, TransactionBehavior};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SourceInput {
    /// Supplied by the user through the local host, without fetching the URI.
    Snapshot {
        uri: Option<String>,
        content: String,
    },
    /// Content is copied from the actual message; a caller cannot substitute it.
    ConversationMessage {
        conversation_id: i64,
        message_seq: i64,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SourceOrigin {
    Snapshot {
        uri: Option<String>,
    },
    ConversationMessage {
        conversation_id: i64,
        message_seq: i64,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceVersion {
    pub id: i64,
    pub revision: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Source {
    pub id: i64,
    pub address: String,
    pub revision: i64,
    pub version_address: String,
    /// The task in which this snapshot was captured, not part of its address.
    pub task_id: i64,
    pub title: String,
    pub origin: SourceOrigin,
    pub content: String,
}

pub(super) fn load(db: &Connection, id: i64, version: Option<i64>) -> Result<Source> {
    decode(db.query_row("SELECT data FROM work_source_versions WHERE source_id=?1 AND (?2 IS NULL OR revision=?2) ORDER BY revision DESC LIMIT 1", params![id, version], |r| r.get(0))?)
}

fn capture(db: &Connection, input: SourceInput) -> Result<(SourceOrigin, String)> {
    Ok(match input {
        SourceInput::Snapshot { uri, content } => {
            if let Some(uri) = &uri {
                text(uri, "a source URI")?;
            }
            (SourceOrigin::Snapshot { uri }, content)
        }
        SourceInput::ConversationMessage {
            conversation_id,
            message_seq,
        } => {
            let _: Conversation = read(db, "conversations", conversation_id)?;
            let message: ConversationMessage = decode(db.query_row(
                "SELECT data FROM conversation_messages WHERE conversation_id=?1 AND seq=?2",
                params![conversation_id, message_seq],
                |r| r.get(0),
            )?)?;
            (
                SourceOrigin::ConversationMessage {
                    conversation_id,
                    message_seq,
                },
                message.text,
            )
        }
    })
}

fn append(db: &Connection, source: &Source) -> Result<()> {
    db.execute(
        "INSERT INTO work_source_versions(source_id,revision,data) VALUES(?1,?2,?3)",
        params![source.id, source.revision, encode(source)?],
    )?;
    Ok(())
}

impl Store {
    pub fn create_work_source(
        &mut self,
        task: i64,
        title: String,
        input: SourceInput,
    ) -> Result<Source> {
        text(&title, "a source title")?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let _: WorkTask = read(&tx, "work_tasks", task)?;
        let (origin, content) = capture(&tx, input)?;
        tx.execute("INSERT INTO work_sources(task_id) VALUES(?1)", [task])?;
        let id = tx.last_insert_rowid();
        let source = Source {
            id,
            address: format!("bremen://sources/{id}"),
            revision: 0,
            version_address: format!("bremen://sources/{id}/versions/0"),
            task_id: task,
            title,
            origin,
            content,
        };
        append(&tx, &source)?;
        tx.commit()?;
        Ok(source)
    }

    pub fn update_work_source(
        &mut self,
        id: i64,
        expected: i64,
        title: String,
        input: SourceInput,
    ) -> Result<Source> {
        text(&title, "a source title")?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut source = load(&tx, id, None)?;
        revision(source.revision, expected)?;
        let (origin, content) = capture(&tx, input)?;
        source.revision += 1;
        source.version_address = format!("bremen://sources/{id}/versions/{}", source.revision);
        source.title = title;
        source.origin = origin;
        source.content = content;
        append(&tx, &source)?;
        tx.commit()?;
        Ok(source)
    }

    pub fn work_source(&self, id: i64, revision: Option<i64>) -> Result<Source> {
        load(&self.db, id, revision)
    }

    pub fn work_sources(&self, task: i64) -> Result<Vec<Source>> {
        self.work_task(task)?;
        let mut query = self.db.prepare("SELECT v.data FROM work_sources s JOIN work_source_versions v ON v.source_id=s.id WHERE s.task_id=?1 AND v.revision=(SELECT MAX(revision) FROM work_source_versions WHERE source_id=s.id) ORDER BY s.id")?;
        let rows = query.query_map([task], |r| r.get::<_, String>(0))?;
        rows.map(|r| decode(r?)).collect()
    }
}
