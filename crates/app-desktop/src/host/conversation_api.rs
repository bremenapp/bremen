//! Conversation requests use the existing C bridge envelope:
//! {"op":"conversation","request":{"action":"list"}}.
//! Mutations return accepted state; execution and approval protocol errors are
//! observed through `read`. No request attaches a view or starts a group/Lead.
use super::app_host::AppHost;
use anyhow::{ensure, Context, Result};
use app_core::conversations::{
    Conversation, ConversationExecution, ConversationMessage, ConversationSettings,
};
use app_core::providers::{ApprovalDecision, ApprovalResponse};
use app_core::Store;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::PathBuf;

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum ConversationRequest {
    Create {
        /// Omit to allocate a private workspace inside application storage.
        workspace: Option<PathBuf>,
        settings: ConversationSettings,
    },
    List {},
    Read {
        conversation_id: i64,
    },
    /// Acceptance queues input; read message receipts to observe delivery.
    /// `execution.follow_up` identifies the connected adapter's current route.
    /// During finishing/stopping, input stays pending for an explicit start.
    Send {
        conversation_id: i64,
        /// Stable across request retries; a reused ID cannot change its content.
        client_id: String,
        text: String,
        source: Option<String>,
    },
    /// Start pending input or paused work. Never resends an uncertain submission.
    Start {
        conversation_id: i64,
    },
    Update {
        conversation_id: i64,
        revision: i64,
        settings: ConversationSettings,
        group: Option<String>,
    },
    Answer {
        conversation_id: i64,
        run_id: i64,
        receipt: String,
        decision: ConversationDecision,
        content: Option<Value>,
    },
    Interrupt {
        conversation_id: i64,
    },
    /// Cleanup only. Targets the observed latest run; never resends input.
    Recover {
        conversation_id: i64,
        previous_run: i64,
    },
    RetryMessage {
        conversation_id: i64,
        message_seq: i64,
        previous_run: i64,
    },
    RetryContinuation {
        conversation_id: i64,
        previous_run: i64,
    },
    History {
        conversation_id: i64,
        cursor: Option<i64>,
        limit: usize,
    },
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ConversationDecision {
    Approve,
    Decline,
    Cancel,
}

#[derive(Debug, Serialize)]
pub struct ConversationSnapshot {
    /// `settings` are the next-run settings; execution.run.settings are applied.
    pub conversation: Conversation,
    pub execution: ConversationExecution,
    /// (conversation.id, seq) is the durable message identity.
    pub messages: Vec<ConversationMessage>,
}

impl ConversationRequest {
    pub(super) fn read_only(&self) -> bool {
        matches!(
            self,
            Self::List {} | Self::Read { .. } | Self::History { .. }
        )
    }
    pub(super) fn observes_or_stops(&self) -> bool {
        matches!(
            self,
            Self::List {}
                | Self::Read { .. }
                | Self::History { .. }
                | Self::Interrupt { .. }
                | Self::Answer { .. }
                | Self::Recover { .. }
        )
    }
}

impl AppHost {
    pub(super) fn start_conversation(
        &mut self,
        conversation_id: i64,
        start: Option<&app_core::work::JobStart>,
    ) -> Result<()> {
        self.runtime
            .refresh_configuration(&mut self.settings.runtime)?;
        // Work requests keep reads and stop controls outside host maintenance.
        // Starting must consume completed setup and retry durable removals first.
        self.finish_connection();
        self.finish_cli_checks()?;
        self.finish_cli_update();
        self.finish_account_removal()?;
        ensure!(
            !self.connection.login_active(),
            "Finish or cancel account sign-in before starting a conversation"
        );
        let conversation = self.store.conversation(conversation_id)?;
        let config = self.runtime.configuration()?;
        let client = config
            .clients
            .into_iter()
            .find(|c| c.matches(&conversation.settings.model))
            .context("Connect the selected model's account before starting this conversation")?;
        ensure!(
            !self.cli_update.blocks(client.provider),
            "Wait for this CLI update and reconnection to finish"
        );
        let mut store = Store::open(&self.directory.join("tasks.sqlite"))?;
        self.runtime.attach_metadata_store(&mut store);
        if let Some(start) = start {
            self.conversations
                .start_work_job(store, start, client, config.policy)?;
        } else {
            self.conversations
                .start(store, conversation_id, client, config.policy)?;
        }
        Ok(())
    }

    fn conversation_snapshot(&mut self, id: i64) -> Result<ConversationSnapshot> {
        Ok(ConversationSnapshot {
            conversation: self.store.conversation(id)?,
            execution: self.conversations.execution(&self.store, id)?,
            messages: self.store.conversation_messages(id)?,
        })
    }

    pub(super) fn conversation_request(&mut self, request: ConversationRequest) -> Result<Value> {
        let notify = !request.read_only();
        let id = match request {
            ConversationRequest::Create {
                workspace,
                settings,
            } => {
                let managed = if workspace.is_none() {
                    let root = self.directory.join("conversations");
                    std::fs::create_dir_all(&root)?;
                    Some(tempfile::Builder::new().prefix("chat-").tempdir_in(root)?)
                } else {
                    None
                };
                let workspace = workspace
                    .as_deref()
                    .or_else(|| managed.as_ref().map(|d| d.path()))
                    .context("The conversation workspace is missing")?;
                let conversation = self.store.create_conversation(workspace, settings)?;
                if let Some(directory) = managed {
                    let _ = directory.keep();
                }
                conversation.id
            }
            ConversationRequest::List {} => {
                let mut conversations = Vec::new();
                for conversation in self.store.conversations()? {
                    let execution = self.conversations.execution(&self.store, conversation.id)?;
                    conversations.push(json!({"conversation":conversation,"execution":execution}));
                }
                return Ok(json!({"conversations":conversations}));
            }
            ConversationRequest::Read { conversation_id } => conversation_id,
            ConversationRequest::Send {
                conversation_id,
                client_id,
                text,
                source,
            } => {
                self.conversations.send(
                    &mut self.store,
                    conversation_id,
                    &client_id,
                    &text,
                    source,
                )?;
                conversation_id
            }
            ConversationRequest::Start { conversation_id } => {
                self.start_conversation(conversation_id, None)?;
                conversation_id
            }
            ConversationRequest::Update {
                conversation_id,
                revision,
                settings,
                group,
            } => {
                self.store
                    .update_conversation(conversation_id, revision, settings, group)?;
                conversation_id
            }
            ConversationRequest::Answer {
                conversation_id,
                run_id,
                receipt,
                decision,
                content,
            } => {
                let decision = match decision {
                    ConversationDecision::Approve => ApprovalDecision::Approve,
                    ConversationDecision::Decline => ApprovalDecision::Decline,
                    ConversationDecision::Cancel => ApprovalDecision::Cancel,
                };
                self.conversations.answer(
                    conversation_id,
                    &receipt,
                    run_id,
                    ApprovalResponse { decision, content },
                )?;
                conversation_id
            }
            ConversationRequest::Interrupt { conversation_id } => {
                self.conversations.interrupt(conversation_id)?;
                conversation_id
            }
            ConversationRequest::Recover {
                conversation_id,
                previous_run,
            } => {
                self.conversations.recover(
                    Store::open(&self.directory.join("tasks.sqlite"))?,
                    conversation_id,
                    previous_run,
                )?;
                conversation_id
            }
            ConversationRequest::RetryMessage {
                conversation_id,
                message_seq,
                previous_run,
            } => {
                ensure!(
                    !self
                        .conversations
                        .execution(&self.store, conversation_id)?
                        .active,
                    "Stop this conversation before retrying its message"
                );
                self.store.retry_conversation_message(
                    conversation_id,
                    message_seq,
                    previous_run,
                )?;
                conversation_id
            }
            ConversationRequest::RetryContinuation {
                conversation_id,
                previous_run,
            } => {
                ensure!(
                    !self
                        .conversations
                        .execution(&self.store, conversation_id)?
                        .active,
                    "Stop this conversation before retrying its continuation"
                );
                self.store
                    .retry_conversation_continuation(conversation_id, previous_run)?;
                conversation_id
            }
            ConversationRequest::History {
                conversation_id,
                cursor,
                limit,
            } => {
                ensure!(
                    (1..=200).contains(&limit),
                    "Request between 1 and 200 history entries"
                );
                return Ok(serde_json::to_value(self.store.conversation_timeline(
                    conversation_id,
                    cursor.as_ref(),
                    limit,
                )?)?);
            }
        };
        if notify {
            crate::bridge::changed();
        }
        Ok(serde_json::to_value(self.conversation_snapshot(id)?)?)
    }
}

#[cfg(test)]
mod tests;
