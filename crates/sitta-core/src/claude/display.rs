//! Tracks the provider's thinking blocks without treating text/control JSON,
//! signatures or redacted content as reasoning. No extra model request is made.
use super::{ensure, BTreeMap, ClaudeAttempt, ClaudeEvent, Context, Result, TurnStatus, Value};
use crate::claude::protocol;
use crate::content::{ContentEvent, ContentKind, ContentOperation};

#[derive(Default)]
pub(super) struct DisplayState {
    message: Option<String>,
    thinking: BTreeMap<u32, bool>,
    current: Option<u32>,
}
impl ClaudeAttempt {
    pub(super) fn stream_display(&mut self, value: &Value) -> Result<()> {
        if self.state.turn_status != Some(TurnStatus::Running)
            || !value.get("parent_tool_use_id").is_none_or(Value::is_null)
            || value
                .get("user_message_uuid")
                .and_then(Value::as_str)
                .is_some_and(|id| Some(id) != self.state.turn_id.as_deref())
        {
            return Ok(());
        }
        let event = &value["event"];
        match event["type"].as_str() {
            Some("message_start") => {
                let id = protocol::text(&event["message"], "id")?;
                ensure!(id.len() <= 512, "Claude message identity exceeds limit");
                self.display = DisplayState {
                    message: Some(id.into()),
                    ..Default::default()
                };
            }
            Some("content_block_start") => {
                let index = block_index(event)?;
                self.display.current = Some(index);
                if event["content_block"]["type"] == "thinking" {
                    self.display.thinking.insert(index, false);
                    self.emit_thinking(index, ContentOperation::Start, "")?;
                    if let Some(text) = event["content_block"]["thinking"]
                        .as_str()
                        .filter(|t| !t.is_empty())
                    {
                        self.emit_thinking(index, ContentOperation::Append, text)?;
                    }
                }
            }
            Some("content_block_delta") if event["delta"]["type"] == "thinking_delta" => {
                let index = block_index(event)?;
                if self.display.thinking.get(&index) == Some(&false) {
                    let text = event["delta"]["thinking"]
                        .as_str()
                        .context("missing Claude thinking delta")?;
                    self.emit_thinking(index, ContentOperation::Append, text)?;
                }
            }
            Some("content_block_stop") => {
                let index = block_index(event)?;
                if self.display.thinking.get(&index) == Some(&false) {
                    self.emit_thinking(index, ContentOperation::End, "")?;
                    self.display.thinking.insert(index, true);
                }
            }
            _ => {}
        }
        Ok(())
    }
    pub(super) fn completed_display(&mut self, value: &Value) -> Result<()> {
        if !value.get("parent_tool_use_id").is_none_or(Value::is_null)
            || value
                .get("user_message_uuid")
                .and_then(Value::as_str)
                .is_some_and(|id| Some(id) != self.state.turn_id.as_deref())
        {
            return Ok(());
        }
        let Some(id) = value["message"]["id"].as_str() else {
            return Ok(());
        };
        ensure!(id.len() <= 512, "Claude message identity exceeds limit");
        let blocks = value["message"]["content"]
            .as_array()
            .context("missing Claude content")?;
        ensure!(blocks.len() <= 256, "too many Claude content blocks");
        let streamed = self.display.message.as_deref() == Some(id);
        if !streamed {
            self.display = DisplayState {
                message: Some(id.into()),
                ..Default::default()
            };
        }
        for (n, block) in blocks.iter().enumerate() {
            if block["type"] != "thinking" {
                continue;
            }
            // The SDK emits one completed block before its stream stop. Without
            // partial events, the full message's content index identifies it.
            let index = if streamed && blocks.len() == 1 {
                self.display
                    .current
                    .filter(|i| self.display.thinking.contains_key(i))
                    .unwrap_or(n as u32)
            } else {
                n as u32
            };
            let text = block["thinking"]
                .as_str()
                .context("missing completed Claude thinking")?;
            self.emit_thinking(index, ContentOperation::Replace, text)?;
            self.display.thinking.insert(index, true);
        }
        Ok(())
    }
    fn emit_thinking(&mut self, index: u32, operation: ContentOperation, text: &str) -> Result<()> {
        if let (Some(message), Some(turn)) = (&self.display.message, &self.state.turn_id) {
            self.emit(ClaudeEvent::Content(ContentEvent::new(
                turn.into(),
                format!("{message}:{index}"),
                ContentKind::Thinking,
                operation,
                text.into(),
            )))?;
        }
        Ok(())
    }
}
fn block_index(event: &Value) -> Result<u32> {
    Ok(event["index"]
        .as_u64()
        .filter(|i| *i < 256)
        .context("invalid Claude content block index")? as u32)
}
