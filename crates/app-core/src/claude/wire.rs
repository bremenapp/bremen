pub(super) use crate::provider_io::rpc_wait;
use crate::provider_io::JsonLines;
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::ops::{Deref, DerefMut};
use std::process::{ChildStderr, ChildStdin, ChildStdout};
use std::time::{Duration, Instant};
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
    pub fn try_new(stdin: ChildStdin, stdout: ChildStdout, stderr: ChildStderr) -> Result<Self> {
        Ok(Self {
            lines: JsonLines::try_new(stdin, stdout, stderr)?,
            next_id: 1,
        })
    }
    pub fn request(&mut self, subtype: &str, mut data: Value) -> Result<String> {
        let id = format!("app-{}", self.next_id);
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
        event: impl FnMut(&mut Self, Value) -> Result<()>,
    ) -> Result<Value> {
        self.call_with_timeout(subtype, data, rpc_wait(), event)
    }
    /// Starts a metadata process's session. These processes never send a
    /// model request, so an unanswered initialize is a session-start stall.
    pub fn initialize(&mut self, data: Value) -> Result<Value> {
        self.call("initialize", data, metadata)
            .map_err(crate::provider_io::session_start)
    }
    pub fn call_with_timeout(
        &mut self,
        subtype: &str,
        data: Value,
        wait: Duration,
        mut event: impl FnMut(&mut Self, Value) -> Result<()>,
    ) -> Result<Value> {
        let id = self.request(subtype, data)?;
        let deadline = Instant::now() + wait;
        while let Some(value) = self.next(deadline.saturating_duration_since(Instant::now()))? {
            if response_id(&value) == Some(id.as_str()) {
                return response(value);
            }
            event(self, value)?;
            if Instant::now() >= deadline {
                break;
            }
        }
        Err(self.no_answer(subtype, wait, "Timed out waiting for Claude"))
    }
    pub fn reply(&mut self, id: &str, data: Value) -> Result<()> {
        self.send(&json!({"type":"control_response","response":{"subtype":"success","request_id":id,"response":data}}))
    }
    pub fn deny(&mut self, id: &str) -> Result<()> {
        self.send(&json!({"type":"control_response","response":{"subtype":"error","request_id":id,"error":"The app does not allow this feature"}}))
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
    // System events (a logged-in CLI asks its UI to redraw before it answers)
    // carry no probe state; working sessions likewise only log unknown ones.
    if value.get("type").and_then(Value::as_str) == Some("system") {
        return Ok(());
    }
    ensure!(
        value.get("type").and_then(Value::as_str) == Some("control_request"),
        "An unexpected event arrived on the Claude metadata connection"
    );
    if tool_metadata(wire, &value, &[])? {
        return Ok(());
    }
    wire.deny(super::protocol::text(&value, "request_id")?)?;
    anyhow::bail!("Claude requested tool execution during metadata discovery");
}

/// SDK MCP is served by the existing control connection; no child server.
pub(super) fn tool_reply(wire: &mut Wire, value: &Value, result: Value) -> Result<()> {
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
pub(super) fn tool_metadata(wire: &mut Wire, value: &Value, specs: &[Value]) -> Result<bool> {
    let request = &value["request"];
    if request["subtype"] != "mcp_message" || request["server_name"] != crate::role_tools::SERVER {
        return Ok(false);
    }
    let message = &request["message"];
    let Some(result) = crate::role_tools::metadata(message, specs) else {
        return Ok(false);
    };
    tool_reply(wire, value, result)?;
    Ok(true)
}
/// SDK registration may not appear in `mcp_status` yet, including on resume.
/// Service its MCP requests until it connects, fails, or the wait expires.
pub(super) fn wait_tools(initial: &Value, refresh: impl FnMut() -> Result<Value>) -> Result<()> {
    wait_tools_until(initial, refresh, Instant::now() + rpc_wait())
}

fn wait_tools_until(
    initial: &Value,
    mut refresh: impl FnMut() -> Result<Value>,
    deadline: Instant,
) -> Result<()> {
    let mut status = initial.clone();
    loop {
        let servers = status["mcpServers"]
            .as_array()
            .context("Claude MCP status is unavailable")?;
        let server = servers.iter().find(|server| {
            server["name"] == crate::role_tools::SERVER && server["source"] == "sdk"
        });
        let last = match server {
            None => "not listed",
            Some(server) => match server["status"].as_str() {
                Some("connected") => return Ok(()),
                Some("pending") => "pending",
                state => anyhow::bail!(
                    "Claude team tools server is unavailable (status: {:?})",
                    state
                        .unwrap_or("unknown")
                        .chars()
                        .take(64)
                        .collect::<String>()
                ),
            },
        };
        ensure!(
            Instant::now() < deadline,
            "Claude did not connect the app team tools before the connection deadline (last state: {last})"
        );
        std::thread::sleep(Duration::from_millis(100));
        status = refresh()?;
    }
}
