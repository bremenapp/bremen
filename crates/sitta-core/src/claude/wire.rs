pub(super) use crate::provider_io::RPC_WAIT;
use crate::{file_tools, provider_io::JsonLines};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::{
    ops::{Deref, DerefMut},
    process::{ChildStderr, ChildStdin, ChildStdout},
    time::Instant,
};
pub(super) struct Wire {
    lines: JsonLines,
    next_id: u64,
}
impl Deref for Wire {
    type Target = JsonLines;
    fn deref(&self) -> &JsonLines {
        &self.lines
    }
}
impl DerefMut for Wire {
    fn deref_mut(&mut self) -> &mut JsonLines {
        &mut self.lines
    }
}
impl Wire {
    pub fn new(i: ChildStdin, o: ChildStdout, e: ChildStderr) -> Result<Self> {
        Ok(Self {
            lines: JsonLines::new(i, o, e)?,
            next_id: 1,
        })
    }
    pub fn request(&mut self, subtype: &str, mut data: Value) -> Result<String> {
        let id = format!("sitta-{}", self.next_id);
        self.next_id = self
            .next_id
            .checked_add(1)
            .context("The Claude request counter overflowed")?;
        data["subtype"] = subtype.into();
        self.send(&json!({"type":"control_request","request_id":id,"request":data}))?;
        Ok(id)
    }
    pub fn call(
        &mut self,
        subtype: &str,
        data: Value,
        mut event: impl FnMut(&mut Self, Value) -> Result<()>,
    ) -> Result<Value> {
        let id = self.request(subtype, data)?;
        let deadline = Instant::now() + RPC_WAIT;
        loop {
            let value = self
                .next(deadline.saturating_duration_since(Instant::now()))?
                .context("Timed out waiting for Claude")?;
            if response_id(&value) == Some(id.as_str()) {
                return response(value);
            }
            event(self, value)?;
            ensure!(Instant::now() < deadline, "Timed out waiting for Claude");
        }
    }
    pub fn reply(&mut self, id: &str, data: Value) -> Result<()> {
        self.send(&json!({"type":"control_response","response":{"subtype":"success","request_id":id,"response":data}}))
    }
    pub fn deny(&mut self, id: &str) -> Result<()> {
        self.send(&json!({"type":"control_response","response":{"subtype":"error","request_id":id,"error":"Sitta does not allow this feature"}}))
    }
}
pub(super) fn response_id(v: &Value) -> Option<&str> {
    (v.get("type").and_then(Value::as_str) == Some("control_response"))
        .then(|| v.pointer("/response/request_id").and_then(Value::as_str))
        .flatten()
}
pub(super) fn response(v: Value) -> Result<Value> {
    ensure!(
        v.pointer("/response/subtype").and_then(Value::as_str) == Some("success"),
        "The Claude control request failed"
    );
    v.pointer("/response/response")
        .cloned()
        .context("The Claude control response is missing")
}
pub(super) fn mcp_specs() -> Value {
    let mut value = file_tools::specs();
    for tool in value.as_array_mut().unwrap() {
        tool.as_object_mut().unwrap().remove("type");
    }
    value
}
pub(super) fn mcp_reply(wire: &mut Wire, value: &Value, result: Value) -> Result<()> {
    let id = super::protocol::text(value, "request_id")?;
    let message = value
        .pointer("/request/message")
        .context("The Claude MCP message is missing")?;
    let response = if let Some(id) = message.get("id") {
        ensure!(
            id.is_string() || id.is_i64(),
            "Invalid Claude MCP request ID"
        );
        json!({"mcp_response":{"jsonrpc":"2.0","id":id,"result":result}})
    } else {
        json!({})
    };
    wire.reply(id, response)
}
pub(super) fn metadata(wire: &mut Wire, value: Value) -> Result<()> {
    ensure!(
        value.get("type").and_then(Value::as_str) == Some("control_request"),
        "An unexpected event arrived on the Claude metadata connection"
    );
    let request = value
        .get("request")
        .context("The Claude control request is missing")?;
    ensure!(
        super::protocol::text(request, "subtype")? == "mcp_message"
            && super::protocol::text(request, "server_name")? == "sitta",
        "An external Claude tool connection was detected"
    );
    let message = request
        .get("message")
        .context("The Claude MCP message is missing")?;
    let result = match super::protocol::text(message, "method")? {
        "initialize" => {
            ensure!(
                message
                    .pointer("/params/protocolVersion")
                    .and_then(Value::as_str)
                    == Some("2025-11-25"),
                "Unverified MCP version"
            );
            json!({"protocolVersion":"2025-11-25","capabilities":{"tools":{}},"serverInfo":{"name":"sitta","version":env!("CARGO_PKG_VERSION")}})
        }
        "tools/list" => json!({"tools":mcp_specs()}),
        "notifications/initialized" | "notifications/cancelled" | "ping" => json!({}),
        _ => {
            wire.deny(super::protocol::text(&value, "request_id")?)?;
            anyhow::bail!("Claude requested tool execution during metadata discovery");
        }
    };
    mcp_reply(wire, &value, result)
}
