use super::{
    Conversation, ConversationConnection, ConversationMessage, ConversationRun,
    ConversationSettings, MessageKind,
};
use crate::store::{self, decode, encode};
use crate::{Attempt, Policy, Progress, Store, TaskState};
use anyhow::{ensure, Context, Result};
use rusqlite::{params, OptionalExtension, TransactionBehavior};
use std::path::Path;

pub(crate) fn install(db: &rusqlite::Connection) -> Result<()> {
    db.execute_batch("CREATE TABLE IF NOT EXISTS conversations(id INTEGER PRIMARY KEY, execution_task INTEGER NOT NULL UNIQUE REFERENCES tasks(id), data TEXT NOT NULL);
    CREATE TABLE IF NOT EXISTS conversation_messages(conversation_id INTEGER NOT NULL REFERENCES conversations(id), seq INTEGER NOT NULL, client_id TEXT, data TEXT NOT NULL, PRIMARY KEY(conversation_id,seq), UNIQUE(conversation_id,client_id));
    CREATE TABLE IF NOT EXISTS conversation_runs(attempt_id INTEGER PRIMARY KEY REFERENCES attempts(id), conversation_id INTEGER NOT NULL REFERENCES conversations(id), data TEXT NOT NULL);
    CREATE TABLE IF NOT EXISTS conversation_recovery(conversation_id INTEGER PRIMARY KEY REFERENCES conversations(id), data TEXT NOT NULL);")?;
    Ok(())
}

// The caller owns a transaction and has validated the canonical workspace and settings.
// This shared insert keeps task/job creation atomic with its empty conversation.
pub(crate) fn insert_conversation(
    db: &rusqlite::Connection,
    workspace: std::path::PathBuf,
    settings: ConversationSettings,
) -> Result<Conversation> {
    crate::trash::ensure_workspace_available(db, &workspace)?;
    db.execute("INSERT INTO tasks(id,request,workspace,state) VALUES((SELECT value+1 FROM task_sequence),'Conversation',?1,?2)", params![workspace.to_str().context("Workspace path is not UTF-8")?, encode(&TaskState::Ready)?])?;
    let task_id = db.last_insert_rowid();
    db.execute(
        "INSERT INTO conversations(execution_task,data) VALUES(?1,'{}')",
        [task_id],
    )?;
    let value = Conversation {
        id: db.last_insert_rowid(),
        group: None,
        workspace,
        settings,
        revision: 0,
    };
    db.execute(
        "UPDATE conversations SET data=?2 WHERE id=?1",
        params![value.id, encode(&value)?],
    )?;
    Ok(value)
}

// The caller owns the transaction. Work admission uses this same message journal.
pub(crate) fn insert_message(
    db: &rusqlite::Connection,
    id: i64,
    client_id: Option<&str>,
    kind: MessageKind,
    text: &str,
    source: Option<String>,
    run: Option<i64>,
) -> Result<ConversationMessage> {
    if let Some(client_id) = client_id {
        let existing: Option<String> = db
            .query_row(
                "SELECT data FROM conversation_messages WHERE conversation_id=?1 AND client_id=?2",
                params![id, client_id],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(existing) = existing {
            let value: ConversationMessage = decode(existing)?;
            ensure!(
                value.text == text && value.source == source,
                "This request ID already belongs to another message"
            );
            return Ok(value);
        }
    }
    let seq: i64 = db.query_row(
        "SELECT COALESCE(MAX(seq),0)+1 FROM conversation_messages WHERE conversation_id=?1",
        [id],
        |r| r.get(0),
    )?;
    let value = ConversationMessage {
        seq,
        kind,
        text: text.into(),
        source,
        submitted_run: run,
        submission_started_run: run,
    };
    db.execute(
        "INSERT INTO conversation_messages VALUES(?1,?2,?3,?4)",
        params![id, seq, client_id, encode(&value)?],
    )?;
    Ok(value)
}

impl Store {
    pub(crate) fn conversation_workspace(&self, workspace: &Path) -> Result<std::path::PathBuf> {
        let workspace = workspace.canonicalize()?;
        ensure!(workspace.is_dir(), "Choose a workspace directory");
        ensure!(
            !self.path.starts_with(&workspace),
            "The conversation database must be outside the workspace"
        );
        Ok(workspace)
    }

    pub fn create_conversation(
        &mut self,
        workspace: &Path,
        settings: ConversationSettings,
    ) -> Result<Conversation> {
        settings.validate()?;
        let workspace = self.conversation_workspace(workspace)?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let value = insert_conversation(&tx, workspace, settings)?;
        tx.commit()?;
        Ok(value)
    }

    pub fn conversations(&self) -> Result<Vec<Conversation>> {
        let mut query = self
            .db
            .prepare("SELECT data FROM conversations ORDER BY id DESC")?;
        let rows = query.query_map([], |row| row.get::<_, String>(0))?;
        rows.map(|row| decode(row?)).collect()
    }

    pub fn conversation_attempt(&self, id: i64) -> Result<Option<Attempt>> {
        let task_id: i64 = self.db.query_row(
            "SELECT execution_task FROM conversations WHERE id=?1",
            [id],
            |r| r.get(0),
        )?;
        store::last_attempt(&self.db, task_id)
    }

    pub fn conversation_timeline(
        &self,
        id: i64,
        cursor: Option<&i64>,
        limit: usize,
    ) -> Result<crate::timeline::TimelinePage> {
        let task_id: i64 = self.db.query_row(
            "SELECT execution_task FROM conversations WHERE id=?1",
            [id],
            |r| r.get(0),
        )?;
        self.timeline(task_id, cursor, limit)
    }

    /// Explicit user retry after checking an uncertain submission. Never called
    /// during startup or automatic recovery: the earlier input may have run.
    pub fn retry_conversation_message(
        &mut self,
        id: i64,
        seq: i64,
        previous_run: i64,
    ) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        ensure!(
            !tx.query_row("SELECT EXISTS(SELECT 1 FROM conversation_recovery WHERE conversation_id=?1 AND json_extract(data,'$.reason')='cleanup_required')", [id], |r| r.get::<_, bool>(0))?,
            "Finish execution cleanup recovery before retrying input"
        );
        let mut message: ConversationMessage = decode(tx.query_row(
            "SELECT data FROM conversation_messages WHERE conversation_id=?1 AND seq=?2",
            params![id, seq],
            |r| r.get(0),
        )?)?;
        ensure!(
            message.kind == MessageKind::User
                && message.submission_started_run == Some(previous_run)
                && message.submitted_run.is_none(),
            "The message delivery state changed. Reload before retrying."
        );
        let attempt = store::attempt(&tx, previous_run)?;
        ensure!(
            attempt.ended_ms.is_some()
                && attempt
                    .stop
                    .as_ref()
                    .is_some_and(crate::StopEvidence::confirmed),
            "Confirm execution cleanup before retrying this message"
        );
        store::audit(
            &tx,
            attempt.task_id,
            Some(previous_run),
            "conversation_message_retry",
            &message,
        )?;
        message.submission_started_run = None;
        tx.execute(
            "UPDATE conversation_messages SET data=?3 WHERE conversation_id=?1 AND seq=?2",
            params![id, seq, encode(&message)?],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn conversation(&self, id: i64) -> Result<Conversation> {
        decode(
            self.db
                .query_row("SELECT data FROM conversations WHERE id=?1", [id], |r| {
                    r.get(0)
                })?,
        )
    }

    pub fn update_conversation(
        &mut self,
        id: i64,
        revision: i64,
        settings: ConversationSettings,
        group: Option<String>,
    ) -> Result<Conversation> {
        settings.validate()?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut value: Conversation = decode(tx.query_row(
            "SELECT data FROM conversations WHERE id=?1",
            [id],
            |r| r.get(0),
        )?)?;
        ensure!(
            value.revision == revision,
            "The conversation settings changed. Reload before editing."
        );
        value.settings = settings;
        value.group = group;
        value.revision += 1;
        tx.execute(
            "UPDATE conversations SET data=?2 WHERE id=?1",
            params![id, encode(&value)?],
        )?;
        tx.commit()?;
        Ok(value)
    }

    pub fn conversation_messages(&self, id: i64) -> Result<Vec<ConversationMessage>> {
        let mut q = self.db.prepare(
            "SELECT data FROM conversation_messages WHERE conversation_id=?1 ORDER BY seq",
        )?;
        let rows = q.query_map([id], |r| r.get::<_, String>(0))?;
        rows.map(|r| decode(r?)).collect()
    }

    pub(super) fn conversation_has_pending_input(&self, id: i64) -> Result<bool> {
        Ok(self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM conversation_messages WHERE conversation_id=?1 AND json_extract(data,'$.kind')='user' AND json_extract(data,'$.submitted_run') IS NULL)",
            [id],
            |row| row.get(0),
        )?)
    }

    pub fn send_conversation_message(
        &mut self,
        id: i64,
        client_id: &str,
        text: &str,
        source: Option<String>,
    ) -> Result<ConversationMessage> {
        ensure!(
            !client_id.trim().is_empty() && !text.trim().is_empty(),
            "Enter a message and a request ID"
        );
        self.append_conversation_message(id, Some(client_id), MessageKind::User, text, source, None)
    }

    pub(super) fn append_conversation_message(
        &mut self,
        id: i64,
        client_id: Option<&str>,
        kind: MessageKind,
        text: &str,
        source: Option<String>,
        run: Option<i64>,
    ) -> Result<ConversationMessage> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let value = insert_message(&tx, id, client_id, kind, text, source, run)?;
        tx.commit()?;
        Ok(value)
    }

    pub fn conversation_runs(&self, id: i64) -> Result<Vec<ConversationRun>> {
        let mut q = self.db.prepare(
            "SELECT data FROM conversation_runs WHERE conversation_id=?1 ORDER BY attempt_id",
        )?;
        let rows = q.query_map([id], |r| r.get::<_, String>(0))?;
        rows.map(|r| decode(r?)).collect()
    }

    pub(crate) fn conversation_run(&self, attempt: i64) -> Result<Option<ConversationRun>> {
        self.db
            .query_row(
                "SELECT data FROM conversation_runs WHERE attempt_id=?1",
                [attempt],
                |r| r.get::<_, String>(0),
            )
            .optional()?
            .map(decode)
            .transpose()
    }

    pub(super) fn save_conversation_run(&self, run: &ConversationRun) -> Result<()> {
        self.db.execute(
            "UPDATE conversation_runs SET data=?2 WHERE attempt_id=?1",
            params![run.attempt_id, encode(run)?],
        )?;
        Ok(())
    }

    pub(super) fn admit_conversation(
        &mut self,
        value: &Conversation,
        connection: ConversationConnection,
        policy: &Policy,
        observations: &[crate::QuotaObservation],
        expected_work: Option<&crate::work::ToolConnection>,
    ) -> Result<Attempt> {
        let assignment = value.settings.assignment();
        crate::policy::authorize(policy, &assignment, observations, store::now()?)?;
        let revision = crate::workspace_revision(&value.workspace)?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let work = crate::work::ToolConnection::bind(&tx, value.id, &value.settings)?;
        ensure!(work.as_ref() == expected_work, "This work connection's authority changed while preparing the execution. Start again after reviewing the task team.");
        // Start owns this settings snapshot; edits apply to the next explicit start.
        let task_id: i64 = tx.query_row(
            "SELECT execution_task FROM conversations WHERE id=?1",
            [value.id],
            |r| r.get(0),
        )?;
        let previous = store::last_attempt(&tx, task_id)?;
        ensure!(
            !tx.query_row("SELECT EXISTS(SELECT 1 FROM conversation_recovery WHERE conversation_id=?1 AND json_extract(data,'$.reason')='cleanup_required')", [value.id], |r| r.get::<_, bool>(0))?,
            "Recover execution cleanup before starting this conversation"
        );
        ensure!(
            previous.as_ref().is_none_or(|p| p.ended_ms.is_some()
                && p.stop.as_ref().is_some_and(crate::StopEvidence::confirmed)),
            "The previous execution has not stopped. Confirm cleanup before resuming."
        );
        let task = store::task(&tx, task_id)?;
        crate::trash::ensure_workspace_available(&tx, &task.workspace)?;
        let checkpoint =
            store::save_checkpoint_record(&tx, &task, None, Progress::default(), revision)?;
        tx.execute(
            "INSERT INTO attempts(task_id,data) VALUES(?1,'{}')",
            [task_id],
        )?;
        let attempt = Attempt {
            id: tx.last_insert_rowid(),
            task_id,
            account_label: None,
            assignment,
            started_ms: store::now()?,
            ended_ms: None,
            last_seq: 0,
            outcome: None,
            stop_requested: None,
            stop: None,
            reason: "User started this conversation".into(),
            previous_attempt: previous.as_ref().map(|p| p.id),
            previous_seq: previous.as_ref().map(|p| p.last_seq),
            input_checkpoint: Some(checkpoint.id),
            question_for: None,
            question_id: None,
            parent_attempt: None,
        };
        tx.execute(
            "UPDATE attempts SET data=?2 WHERE id=?1",
            params![attempt.id, encode(&attempt)?],
        )?;
        // Ownership is per conversation. A shared folder alone is not an observed conflict.
        tx.execute(
            "INSERT INTO leases(workspace,task_id,attempt_id) VALUES(?1,?2,?3)",
            params![format!("conversation:{}", value.id), task_id, attempt.id],
        )?;
        store::state(&tx, task_id, TaskState::Running)?;
        store::audit(
            &tx,
            task_id,
            Some(attempt.id),
            "admitted",
            &(policy, observations),
        )?;
        let run = ConversationRun {
            work,
            attempt_id: attempt.id,
            conversation_id: value.id,
            settings: value.settings.clone(),
            policy: policy.clone(),
            connection,
            session_id: None,
            context_through: 0,
            continuation: None,
        };
        tx.execute(
            "INSERT INTO conversation_runs VALUES(?1,?2,?3)",
            params![attempt.id, value.id, encode(&run)?],
        )?;
        // Transfer a paused continuation to the admitted run in the same
        // transaction, including a crash before the first protocol submission.
        if let Some(previous) = previous {
            tx.execute("UPDATE conversation_recovery SET data=json_set(data,'$.resume_run',?3) WHERE conversation_id=?1 AND json_extract(data,'$.resume_run')=?2", params![value.id, previous.id, attempt.id])?;
        }
        tx.commit()?;
        Ok(attempt)
    }
}
