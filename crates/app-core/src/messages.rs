//! Durable user input, separate from replaceable workflow proposals and the
//! bounded display journal. Receiving input never proves an old writer stopped.
//! Delivery to the CLI moves from pending to sending to delivered. Only a definite failure
//! returns a message to pending; one left sending may have reached the CLI.
//! A message the user queued while the task worked is held: it neither stops
//! the Lead nor starts a turn until the Lead next wakes, which releases it.
use crate::store;
use crate::store::Store;
use anyhow::{ensure, Context, Result};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};

/// Maximum UTF-8 bytes in a new task request or a follow-up message.
pub const MESSAGE_LIMIT: usize = 16 * 1024;
const CONTEXT_LIMIT: usize = 64 * 1024;

/// The reply was rejected before receipt because its displayed question changed.
#[derive(Debug)]
pub struct StaleMessageQuestion;

impl std::fmt::Display for StaleMessageQuestion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("The question changed. Check the current question and send your answer again.")
    }
}

impl std::error::Error for StaleMessageQuestion {}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UserMessage {
    pub id: i64,
    pub client_id: String,
    pub at_ms: i64,
    pub text: String,
    pub reply_to: Option<i64>,
    pub question: Option<String>,
    /// pending, applied, or cancelled. Applied means delivered to the workflow,
    /// not that the model finished fulfilling an instruction. Limit answers
    /// are applied directly by the runtime and need no model decision.
    pub status: String,
    /// The role call the user wrote to directly; None is the Lead.
    #[serde(default)]
    pub to_attempt: Option<i64>,
}

pub(crate) fn install(db: &Connection) -> Result<()> {
    crate::store::add_column_if_missing(db, "user_messages", "to_attempt", "INTEGER")?;
    crate::store::add_column_if_missing(db, "user_messages", "held", "INTEGER NOT NULL DEFAULT 0")
}

pub(crate) fn pending(db: &Connection, task_id: i64) -> Result<usize> {
    Ok(db
        .query_row(
            "SELECT count(*) FROM user_messages WHERE task_id=?1 AND status='pending' AND held=0",
            [task_id],
            |r| r.get::<_, i64>(0),
        )?
        .try_into()?)
}

/// New input stops the Lead at a safe boundary. Role calls keep working: the
/// Lead reads the input beside them, and a message to a call waits for it to
/// end. A direct turn is the user's own short exchange, so later input waits
/// for it too. A message to a role call never refuses a Lead turn: it stops
/// the Lead at its next role call instead (`QUEUED_INPUT`).
pub(crate) fn blocking(db: &Connection, attempt: &crate::Attempt) -> Result<usize> {
    if attempt.question_for.is_some() || attempt.parent_attempt.is_some() {
        return Ok(0);
    }
    pending_to_lead(db, attempt.task_id)
}

/// The Lead has applied messages it has not received yet; they go first.
pub(crate) fn lead_waiting(db: &Connection, task_id: i64) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM user_messages WHERE task_id=?1 AND status='applied' AND to_attempt IS NULL AND context_bytes>0 AND delivery='pending')",
        [task_id],
        |r| r.get(0),
    )?)
}

/// Pending messages that must be handled before the Lead's next turn. A
/// message to a role call waits while the Lead still has input to receive.
pub(crate) fn ahead_of_lead(db: &Connection, task_id: i64) -> Result<usize> {
    if !lead_waiting(db, task_id)? {
        return pending(db, task_id);
    }
    pending_to_lead(db, task_id)
}

fn pending_to_lead(db: &Connection, task_id: i64) -> Result<usize> {
    Ok(db
        .query_row(
            "SELECT count(*) FROM user_messages WHERE task_id=?1 AND status='pending' AND held=0 AND to_attempt IS NULL",
            [task_id],
            |r| r.get::<_, i64>(0),
        )?
        .try_into()?)
}

fn consumed(db: &Connection, task_id: i64) -> Result<i64> {
    Ok(db
        .query_row(
            "SELECT json_extract(data,'$.consumed_user_message') FROM orchestrations WHERE task_id=?1",
            [task_id],
            |r| r.get::<_, Option<i64>>(0),
        )
        .optional()?
        .flatten()
        .unwrap_or(0))
}

pub(crate) fn outstanding(db: &Connection, task_id: i64) -> Result<usize> {
    outstanding_after(db, task_id, consumed(db, task_id)?)
}

/// `outstanding` for a caller that already decoded the workflow; reading
/// `consumed_user_message` scans the whole row, even in SQLite.
pub(crate) fn outstanding_after(db: &Connection, task_id: i64, consumed: i64) -> Result<usize> {
    Ok(db.query_row(
        "SELECT (SELECT count(*) FROM user_messages WHERE task_id=?1 AND status='pending') + (SELECT count(*) FROM user_messages WHERE task_id=?1 AND status='applied' AND context_bytes>0 AND id>?2)",
        params![task_id, consumed],
        |r| r.get::<_, i64>(0),
    )?.try_into()?)
}

/// Queued messages go now: the Lead is waking, or nothing else will wake it.
pub(crate) fn release_held(db: &Connection, task_id: i64) -> Result<bool> {
    let ids = db
        .prepare("UPDATE user_messages SET held=0 WHERE task_id=?1 AND held=1 AND status='pending' RETURNING id")?
        .query_map([task_id], |r| r.get::<_, i64>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if ids.is_empty() {
        return Ok(false);
    }
    released(db, task_id, ids)?;
    Ok(true)
}

/// The receipts show the messages as no longer queued.
fn released(db: &Connection, task_id: i64, ids: Vec<i64>) -> Result<()> {
    let mut entry = crate::timeline::entry(
        crate::timeline::TimelineKind::Task,
        "Queued message released".into(),
    );
    entry.payload = Some(crate::timeline::TimelinePayload::MessageDelivery { ids });
    crate::timeline::append(db, task_id, entry)
}

/// Cancel the input not yet received. `keep_held` keeps queued messages, as
/// Bremen's quit does; the user's Stop cancels them too.
pub(crate) fn cancel_outstanding(db: &Connection, task_id: i64, keep_held: bool) -> Result<()> {
    let mut query = db.prepare("UPDATE user_messages SET status='cancelled' WHERE task_id=?1 AND (status='pending' OR (status='applied' AND context_bytes>0 AND id>?2)) AND NOT (?3 AND held=1) RETURNING id")?;
    let ids = query
        .query_map(params![task_id, consumed(db, task_id)?, keep_held], |r| {
            r.get::<_, i64>(0)
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(query);
    let initial = db.execute(
        "UPDATE tasks SET initial_delivery=json_set(initial_delivery,'$.state','cancelled')
        WHERE id=?1 AND json_extract(initial_delivery,'$.state')='pending'",
        [task_id],
    )? != 0;
    if initial || !ids.is_empty() {
        let mut e = crate::timeline::entry(
            crate::timeline::TimelineKind::Task,
            "User message cancelled".into(),
        );
        e.payload = Some(crate::timeline::TimelinePayload::MessageDelivery { ids });
        crate::timeline::append(db, task_id, e)?;
    }
    Ok(())
}

fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<UserMessage> {
    Ok(UserMessage {
        id: r.get(0)?,
        client_id: r.get(1)?,
        at_ms: r.get(2)?,
        text: r.get(3)?,
        status: r.get(4)?,
        reply_to: r.get(5)?,
        question: r.get(6)?,
        to_attempt: r.get(7)?,
    })
}

#[cfg(target_os = "macos")]
pub(crate) struct SendingMessages {
    initial: bool,
    ids: Vec<i64>,
}

impl Store {
    /// Compare the displayed text and queue state in the same write transaction
    /// used by workflow delivery. Admission freezes already-applied input until
    /// its writer has stopped; a stale prompt cannot cross the changed revision.
    pub fn change_pending_message(
        &mut self,
        task_id: i64,
        message_id: i64,
        expected_text: &str,
        text: Option<&str>,
    ) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        crate::trash::ensure_active(&tx, task_id)?;
        let (client_id, old, reply_to, question, old_bytes, status): (String, String, Option<i64>, Option<String>, i64, String) = tx.query_row(
            "SELECT client_id,text,reply_to,question,context_bytes,status FROM user_messages WHERE task_id=?1 AND id=?2 AND status IN ('pending','applied') AND context_bytes>0 AND delivery='pending' AND deleted=0",
            params![task_id, message_id], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?)))
            .optional()?.context("This message is no longer pending. Reload the task.")?;
        ensure!(
            old == expected_text,
            "The message changed. Reload it before editing or deleting."
        );
        ensure!(
            !crate::orchestration::is_approval_receipt(&client_id),
            "A team approval cannot be edited or deleted"
        );
        // Preserve the original file metadata byte for byte, including hashes.
        let edited = text.map(|body| {
            let (previous, _) = crate::thread::message_parts(&old);
            format!("{body}{}", &old[previous.len()..])
        });
        let text = edited.as_deref();
        if let Some(text) = text {
            ensure!(
                !text.trim().is_empty() && text.len() <= MESSAGE_LIMIT,
                "Message is empty or exceeds 16 KiB"
            );
        }
        if status == "applied" {
            let current = store::task(&tx, task_id)?;
            ensure!(
                current.state != crate::TaskState::Running,
                "This message is being prepared for delivery. Try again after execution stops."
            );
            store::workspace_free(&tx, &current.workspace)?;
            // Preparation may have read the old text before admission. Changing
            // the same revision checked by admission makes that prompt unusable.
            let mut flow = crate::orchestration::storage::read_state(&tx, task_id)?
                .context("missing message workflow")?;
            if matches!(
                flow.active,
                Some(crate::orchestration::ActiveStep::Dispatching)
            ) {
                flow.active = None;
            }
            crate::orchestration::storage::update(&tx, &mut flow)?;
        }
        let bytes = text
            .map(|text| {
                serde_json::to_vec(&(&client_id, text, reply_to, &question)).map(|v| v.len() + 192)
            })
            .transpose()?
            .unwrap_or(0);
        let queued: i64 = tx.query_row("SELECT coalesce(sum(context_bytes),0) FROM user_messages WHERE task_id=?1 AND (status='pending' OR (status='applied' AND id>?2))", params![task_id, consumed(&tx, task_id)?], |r|r.get(0))?;
        ensure!(
            queued - old_bytes + bytes as i64 <= CONTEXT_LIMIT as i64,
            "Unconsumed messages exceed 64 KiB of context"
        );
        tx.execute("UPDATE user_messages SET text=?3,context_bytes=?4,status=?5,deleted=?6 WHERE task_id=?1 AND id=?2",
            params![task_id,message_id,text.unwrap_or(""),bytes as i64,if text.is_some() { "pending" } else { "cancelled" },text.is_none()])?;
        // Retained journal rows show current text after reload; the new receipt
        // refreshes a cached earlier row without replaying it as a new message.
        tx.execute("UPDATE timeline_entries SET data=json_set(data,'$.detail',?3) WHERE task_id=?1 AND json_extract(data,'$.reference.kind')='message' AND json_extract(data,'$.reference.id')=?2",
            params![task_id,message_id,text.unwrap_or("")])?;
        let mut entry = crate::timeline::entry(
            crate::timeline::TimelineKind::Task,
            (if text.is_some() {
                "Pending message edited"
            } else {
                "Pending message deleted"
            })
            .into(),
        );
        entry.payload = Some(crate::timeline::TimelinePayload::MessageDelivery {
            ids: vec![message_id],
        });
        crate::timeline::append(&tx, task_id, entry)?;
        tx.commit()?;
        Ok(())
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn record_message_sending(
        &mut self,
        task_id: i64,
        attempt_id: i64,
        ids: &[i64],
    ) -> Result<SendingMessages> {
        let tx = self.db.transaction()?;
        let initial = tx.execute(
            "UPDATE tasks SET initial_delivery=json_set(initial_delivery,'$.state',NULL)
            WHERE id=?1 AND json_extract(initial_delivery,'$.state') IN ('pending','cancelled')",
            [task_id],
        )? != 0;
        let mut changed = Vec::new();
        for id in ids {
            if tx.execute("UPDATE user_messages SET delivery='sending' WHERE task_id=?1 AND id=?2 AND context_bytes>0 AND delivery='pending'", params![task_id,id])? != 0 { changed.push(*id); }
        }
        if initial || !changed.is_empty() {
            let mut entry = crate::timeline::entry(
                crate::timeline::TimelineKind::Task,
                "Preparing user message delivery".into(),
            );
            entry.source = Some(crate::timeline::source(&tx, attempt_id)?);
            entry.payload = Some(crate::timeline::TimelinePayload::MessageDelivery {
                ids: changed.clone(),
            });
            crate::timeline::append(&tx, task_id, entry)?;
        }
        tx.commit()?;
        Ok(SendingMessages {
            initial,
            ids: changed,
        })
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn record_messages_unsent(
        &mut self,
        task_id: i64,
        attempt_id: i64,
        sending: SendingMessages,
    ) -> Result<()> {
        if !sending.initial && sending.ids.is_empty() {
            return Ok(());
        }
        let tx = self.db.transaction()?;
        let initial = sending.initial
            && tx.execute(
                "UPDATE tasks SET initial_delivery=json_set(initial_delivery,'$.state','pending')
            WHERE id=?1 AND json_type(initial_delivery,'$.state')='null'",
                [task_id],
            )? != 0;
        let mut ids = Vec::new();
        // Restore only receipts changed by this submission. A previous uncertain
        // send stays uncertain even if a later retry was definitely not sent.
        for id in sending.ids {
            if tx.execute("UPDATE user_messages SET delivery='pending' WHERE task_id=?1 AND id=?2 AND delivery='sending'", params![task_id,id])? != 0 { ids.push(id); }
        }
        if initial || !ids.is_empty() {
            let mut e = crate::timeline::entry(
                crate::timeline::TimelineKind::Task,
                "User message pending delivery".into(),
            );
            e.source = Some(crate::timeline::source(&tx, attempt_id)?);
            e.payload = Some(crate::timeline::TimelinePayload::MessageDelivery { ids });
            crate::timeline::append(&tx, task_id, e)?;
        }
        tx.commit()?;
        Ok(())
    }
    #[cfg(target_os = "macos")]
    pub(crate) fn record_message_delivery(
        &mut self,
        task_id: i64,
        attempt_id: i64,
        ids: &[i64],
    ) -> Result<()> {
        let tx = self.db.transaction()?;
        let at = store::now()?;
        let initial = tx.execute("UPDATE tasks SET initial_delivery=json_set(initial_delivery,'$.state','delivered','$.delivered_ms',?2,'$.attempt_id',?3)
            WHERE id=?1 AND json_type(initial_delivery,'$.state')='null'", params![task_id,at,attempt_id])? != 0;
        let mut changed = Vec::new();
        for id in ids {
            // Only the exact prompt's messages are acknowledged. Re-sending
            // prior context does not change the first receipt or its identity.
            if tx.execute("UPDATE user_messages SET delivery='delivered',delivered_ms=?4,delivered_attempt_id=?3
                WHERE task_id=?1 AND id=?2 AND context_bytes>0 AND delivery='sending'",
                params![task_id, id, attempt_id, at])? != 0 { changed.push(*id); }
        }
        if initial || !changed.is_empty() {
            let mut entry = crate::timeline::entry(
                crate::timeline::TimelineKind::Task,
                "User message delivered".into(),
            );
            entry.source = Some(crate::timeline::source(&tx, attempt_id)?);
            entry.payload =
                Some(crate::timeline::TimelinePayload::MessageDelivery { ids: changed });
            crate::timeline::append(&tx, task_id, entry)?;
        }
        tx.commit()?;
        Ok(())
    }
    /// Idempotent receipt. Reusing an ID with different text is rejected. The
    /// caller may show a saved receipt after a lost response without running it twice.
    pub fn send_message(&mut self, task_id: i64, client_id: &str, text: &str) -> Result<bool> {
        self.send_message_at(task_id, client_id, text, None)
    }

    /// A reply carries the displayed question revision. General messages do not
    /// need a proposal revision, because they grant no pending execution approval.
    pub fn send_message_at(
        &mut self,
        task_id: i64,
        client_id: &str,
        text: &str,
        reply_to: Option<i64>,
    ) -> Result<bool> {
        self.save_message(task_id, client_id, text, reply_to, None, false)
    }

    /// Save a message to the Lead that waits for it to wake: when its turn
    /// ends, or with the reports of the roles it waits for.
    pub fn queue_message(&mut self, task_id: i64, client_id: &str, text: &str) -> Result<bool> {
        self.save_message(task_id, client_id, text, None, None, true)
    }

    /// Send a queued message now: it stops the Lead at its next safe
    /// boundary, as a message sent while the task works does.
    pub fn send_queued_now(
        &mut self,
        task_id: i64,
        message_id: i64,
        expected_text: &str,
    ) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        crate::trash::ensure_active(&tx, task_id)?;
        let text: String = tx
            .query_row(
                "SELECT text FROM user_messages WHERE task_id=?1 AND id=?2 AND held=1 AND status='pending' AND deleted=0",
                params![task_id, message_id],
                |r| r.get(0),
            )
            .optional()?
            .context("This message is no longer queued. Reload the task.")?;
        ensure!(
            text == expected_text,
            "The message changed. Reload it before sending."
        );
        tx.execute(
            "UPDATE user_messages SET held=0 WHERE task_id=?1 AND id=?2",
            params![task_id, message_id],
        )?;
        released(&tx, task_id, vec![message_id])?;
        tx.commit()?;
        Ok(())
    }

    /// Save a message to one of the Lead's role calls. It waits like any other
    /// input and runs as that role's direct turn at the next safe boundary.
    pub fn send_message_to(
        &mut self,
        task_id: i64,
        client_id: &str,
        text: &str,
        to_attempt: i64,
    ) -> Result<bool> {
        self.save_message(task_id, client_id, text, None, Some(to_attempt), false)
    }

    fn save_message(
        &mut self,
        task_id: i64,
        client_id: &str,
        text: &str,
        reply_to: Option<i64>,
        to_attempt: Option<i64>,
        held: bool,
    ) -> Result<bool> {
        ensure!(
            !client_id.is_empty() && client_id.len() <= 128,
            "invalid message identity"
        );
        ensure!(
            !text.trim().is_empty() && text.len() <= MESSAGE_LIMIT,
            "message is empty or exceeds 16 KiB"
        );
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let inserted = insert(&tx, task_id, client_id, text, reply_to, to_attempt, held)?;
        tx.commit()?;
        Ok(inserted)
    }

    /// Queued messages go now; see `release_held`.
    pub(crate) fn release_held_messages(&self, task_id: i64) -> Result<bool> {
        release_held(&self.db, task_id)
    }

    pub fn pending_messages(&self, task_id: i64) -> Result<usize> {
        pending(&self.db, task_id)
    }

    /// Pending messages that stop this attempt at its next safe boundary.
    pub(crate) fn blocking_messages(&self, attempt: &crate::Attempt) -> Result<usize> {
        blocking(&self.db, attempt)
    }
}

/// Save one user message inside the caller's transaction. A reply carries the
/// displayed question revision and is checked against the saved workflow.
/// A `held` message waits in the queue for the Lead; it is saved held, so
/// the thread's first record of it already shows it queued.
pub(crate) fn insert(
    tx: &Connection,
    task_id: i64,
    client_id: &str,
    text: &str,
    reply_to: Option<i64>,
    to_attempt: Option<i64>,
    held: bool,
) -> Result<bool> {
    crate::trash::ensure_active(tx, task_id)?;
    let previous: Option<(String, Option<i64>, Option<i64>)> = tx
        .query_row(
            "SELECT text,reply_to,to_attempt FROM user_messages WHERE task_id=?1 AND client_id=?2",
            params![task_id, client_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    if let Some(previous) = previous {
        ensure!(
            previous.0 == text && previous.1 == reply_to && previous.2 == to_attempt,
            "message identity already belongs to another message"
        );
        return Ok(false);
    }
    let configured: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM orchestrations WHERE task_id=?1)",
        [task_id],
        |r| r.get(0),
    )?;
    ensure!(configured, "task orchestration has not been initialized");
    let limit = crate::limits::read(tx, task_id)?;
    ensure!(limit.is_none() || reply_to.is_some(), StaleMessageQuestion);
    if let Some(call) = to_attempt {
        ensure!(
            reply_to.is_none(),
            "A message to a role cannot answer the Lead"
        );
        crate::orchestration::direct::check_target(tx, task_id, call)?;
    }
    let question = if let Some(revision) = reply_to {
        let flow = crate::orchestration::storage::read_state(tx, task_id)?
            .context("task orchestration has not been initialized")?;
        let task = store::task(tx, task_id)?;
        // The Lead may ask while its roles still work.
        let lead_idle = (flow.active.is_none()
            && matches!(
                task.state,
                crate::TaskState::Ready | crate::TaskState::Waiting
            ))
            || store::roles_only(tx, &task)?;
        let asked = match &flow.action {
            crate::orchestration::Action::Ask { question } => Some(question),
            _ => None,
        };
        // A reply answers the question it saw. Workflow saves that leave the
        // question in place, such as a role ending, do not outdate it. A limit
        // question is asked only once nothing runs, so it keeps exact revisions.
        let answers = if limit.is_some() {
            flow.revision == revision
        } else {
            asked.is_some()
                && crate::orchestration::question_seen(
                    flow.asked.as_ref().map(|asked| asked.revision),
                    flow.revision,
                    revision,
                )
        };
        ensure!(answers && lead_idle, StaleMessageQuestion);
        Some(if let Some(limit) = &limit {
            limit.text()
        } else {
            let question = asked.context("missing question")?;
            // A label alone may be ambiguous after an unsent edit, another
            // message or a model switch replaces the workflow's feedback.
            // Keep choices in the existing durable reply context and budget.
            if flow.question_options.is_empty() {
                question.clone()
            } else {
                format!(
                    "{question}\nOptions:\n{}",
                    crate::orchestration::question_choices_text(&flow.question_options)
                )
            }
        })
    } else {
        None
    };
    let queued: i64 = tx.query_row("SELECT (SELECT coalesce(sum(context_bytes),0) FROM user_messages WHERE task_id=?1 AND status='pending') + (SELECT coalesce(sum(context_bytes),0) FROM user_messages WHERE task_id=?1 AND status='applied' AND id>?2)", params![task_id, consumed(tx, task_id)?], |r| r.get(0))?;
    // Limit answers are handled in this transaction, not delivered to a
    // model. Zero context bytes marks these receipts as already handled
    // without advancing past any older, still-unseen user instructions.
    let context_bytes = if limit.is_some() {
        0
    } else {
        serde_json::to_vec(&(client_id, text, reply_to, &question))?.len() + 192
    };
    ensure!(
            queued + context_bytes as i64 <= CONTEXT_LIMIT as i64,
            "unconsumed messages exceed 64 KiB of context; wait for a model decision or cancel the outstanding work"
        );
    // A limit answer is handled below in this transaction. Saving it handled
    // before its receipt is recorded keeps it off the Queued line: the thread
    // reads a message's state only when a record names it.
    let (status, delivery) = if limit.is_some() {
        ("applied", "handled")
    } else {
        ("pending", "pending")
    };
    tx.execute("INSERT INTO user_messages(task_id,client_id,at_ms,text,reply_to,question,context_bytes,status,delivery,to_attempt,held) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)", params![task_id,client_id,store::now()?,text,reply_to,question,context_bytes as i64,status,delivery,to_attempt,held])?;
    let id = tx.last_insert_rowid();
    store::audit(
        tx,
        task_id,
        None,
        "user_message",
        &serde_json::json!({"id":id}),
    )?;
    #[cfg(target_os = "macos")]
    if limit.is_some() {
        crate::limits::answer_text_in(
            tx,
            task_id,
            reply_to.context("limit reply needs a revision")?,
            text,
        )?;
    }
    Ok(true)
}

impl Store {
    /// Accepted messages not yet covered by a persisted model decision.
    pub fn outstanding_messages(&self, task_id: i64) -> Result<usize> {
        outstanding(&self.db, task_id)
    }

    /// Read authoritative messages in receipt order, independently of journal retention.
    pub fn user_messages(
        &self,
        task_id: i64,
        after: i64,
        limit: usize,
    ) -> Result<Vec<UserMessage>> {
        ensure!(
            (1..=256).contains(&limit),
            "message page size must be 1..=256"
        );
        let mut query = self.db.prepare("SELECT id,client_id,at_ms,text,status,reply_to,question,to_attempt FROM user_messages WHERE task_id=?1 AND id>?2 ORDER BY id LIMIT ?3")?;
        let messages = query
            .query_map(params![task_id, after, limit as i64], row)?
            .collect::<rusqlite::Result<_>>()?;
        Ok(messages)
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn message_context(
        &self,
        task_id: i64,
        through: Option<i64>,
    ) -> Result<serde_json::Value> {
        let consumed = consumed(&self.db, task_id)?;
        let mut query = self.db.prepare("SELECT id,client_id,at_ms,text,status,reply_to,question,to_attempt FROM user_messages WHERE task_id=?1 AND id<=?2 AND status='applied' AND context_bytes>0 ORDER BY id DESC")?;
        let mut messages: Vec<UserMessage> = Vec::new();
        let mut bytes = 0;
        let mut omitted_before = None;
        for result in query.query_map(params![task_id, through.unwrap_or(0)], row)? {
            let message = result?;
            let cost = serde_json::to_vec(&message)?.len();
            if bytes + cost > CONTEXT_LIMIT {
                ensure!(
                    message.id <= consumed,
                    "unconsumed message history exceeds 64 KiB; cancel the outstanding work before sending a replacement instruction"
                );
                omitted_before = Some(messages.last().context("message exceeds context limit")?.id);
                break;
            }
            bytes += cost;
            messages.push(message);
        }
        messages.reverse();
        Ok(serde_json::json!({"messages":messages,"omitted_before":omitted_before}))
    }
}
