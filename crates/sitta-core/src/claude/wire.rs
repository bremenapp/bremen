use crate::provider_io::protocol_failure;
use crate::provider_io::JsonLines;
pub(super) use crate::provider_io::RPC_WAIT;
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::{
    ops::{Deref, DerefMut},
    process::{ChildStderr, ChildStdin, ChildStdout},
    time::{Duration, Instant},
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
                .ok_or_else(|| protocol_failure("Timed out waiting for Claude"))?;
            if response_id(&value) == Some(id.as_str()) {
                return response(value);
            }
            event(self, value)?;
            if Instant::now() >= deadline {
                return Err(protocol_failure("Timed out waiting for Claude"));
            }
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
/// A metadata connection never executes tools: any control request during a
/// probe is denied and ends the check.
pub(super) fn metadata(wire: &mut Wire, value: Value) -> Result<()> {
    ensure!(
        value.get("type").and_then(Value::as_str) == Some("control_request"),
        "An unexpected event arrived on the Claude metadata connection"
    );
    if decision_metadata(wire, &value)? {
        return Ok(());
    }
    wire.deny(super::protocol::text(&value, "request_id")?)?;
    anyhow::bail!("Claude requested tool execution during metadata discovery");
}

/// SDK MCP is served by the existing control connection; no child server.
pub(super) fn decision_reply(wire: &mut Wire, value: &Value, result: Value) -> Result<()> {
    let id = super::protocol::text(value, "request_id")?;
    let message = &value["request"]["message"];
    wire.reply(
        id,
        if let Some(id) = message.get("id") {
            json!({"mcp_response":{"jsonrpc":"2.0","id":id,"result":result}})
        } else {
            json!({})
        },
    )
}
pub(super) fn decision_metadata(wire: &mut Wire, value: &Value) -> Result<bool> {
    let request = &value["request"];
    if request["subtype"] != "mcp_message" || request["server_name"] != crate::decision_tool::SERVER
    {
        return Ok(false);
    }
    let message = &request["message"];
    let result = match message["method"].as_str() {
        Some("initialize") => {
            json!({"protocolVersion":message["params"]["protocolVersion"],"capabilities":{"tools":{}},"serverInfo":{"name":crate::decision_tool::SERVER,"version":env!("CARGO_PKG_VERSION")}})
        }
        Some("tools/list") => json!({"tools":[crate::decision_tool::claude_spec()]}),
        Some("notifications/initialized" | "notifications/cancelled" | "ping") => json!({}),
        _ => return Ok(false),
    };
    decision_reply(wire, value, result)?;
    Ok(true)
}
pub(super) fn decision_available(value: &Value) -> Result<()> {
    ensure!(
        value["mcpServers"]
            .as_array()
            .is_some_and(|servers| servers.iter().any(|server| {
                server["name"] == crate::decision_tool::SERVER
                    && server["source"] == "sdk"
                    && server["status"] == "connected"
            })),
        "Claude did not connect the Sitta decision tool"
    );
    Ok(())
}

/// SDK servers connect asynchronously after initialize, including on resume.
/// Keep servicing their MCP requests before admitting the first model turn.
pub(super) fn wait_decision(
    initial: &Value,
    mut refresh: impl FnMut() -> Result<Value>,
) -> Result<()> {
    let deadline = Instant::now() + RPC_WAIT;
    let mut status = initial.clone();
    loop {
        if decision_available(&status).is_ok() {
            return Ok(());
        }
        ensure!(
            status["mcpServers"]
                .as_array()
                .is_some_and(|servers| servers
                    .iter()
                    .any(|server| server["name"] == crate::decision_tool::SERVER
                        && server["source"] == "sdk"
                        && server["status"] == "pending")),
            "Claude did not connect the Sitta decision tool"
        );
        ensure!(
            Instant::now() < deadline,
            "Claude did not connect the Sitta decision tool before the connection deadline"
        );
        std::thread::sleep(Duration::from_millis(100));
        status = refresh()?;
    }
}
