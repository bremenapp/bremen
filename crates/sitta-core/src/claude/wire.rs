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
/// SDK registration may not appear in mcp_status yet, including on resume.
/// Service its MCP requests until it connects, fails, or the wait expires.
pub(super) fn wait_decision(initial: &Value, refresh: impl FnMut() -> Result<Value>) -> Result<()> {
    wait_decision_until(initial, refresh, Instant::now() + RPC_WAIT)
}

fn wait_decision_until(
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
            server["name"] == crate::decision_tool::SERVER && server["source"] == "sdk"
        });
        let last = match server {
            None => "not listed",
            Some(server) => match server["status"].as_str() {
                Some("connected") => return Ok(()),
                Some("pending") => "pending",
                state => anyhow::bail!(
                    "Claude decision tool server is unavailable (status: {:?})",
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
            "Claude did not connect the Sitta decision tool before the connection deadline (last state: {last})"
        );
        std::thread::sleep(Duration::from_millis(100));
        status = refresh()?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server(state: Value) -> Value {
        json!({"mcpServers":[{"name":"sitta_decisions","source":"sdk","status":state}]})
    }

    #[test]
    fn missing_and_pending_sdk_servers_wait_for_the_registered_connection() {
        let foreign =
            json!({"mcpServers":[{"name":"sitta_decisions","source":"user","status":"connected"}]});
        let mut states = [
            json!({"mcpServers":[]}),
            server(json!("pending")),
            server(json!("connected")),
        ]
        .into_iter();
        wait_decision(&foreign, || Ok(states.next().unwrap())).unwrap();
        assert!(states.next().is_none());
    }

    #[test]
    fn failed_or_malformed_sdk_status_never_admits_a_model_turn() {
        for state in [
            json!("failed"),
            json!("disabled"),
            json!("needs-auth"),
            json!("disconnected"),
            Value::Null,
        ] {
            let error = wait_decision(&server(state), || panic!("unavailable server was retried"))
                .unwrap_err();
            assert!(error.to_string().contains("server is unavailable"));
        }
        for malformed in [json!({}), json!({"mcpServers":{}})] {
            let error =
                wait_decision(&malformed, || panic!("malformed status was retried")).unwrap_err();
            assert!(error.to_string().contains("MCP status is unavailable"));
        }
    }

    #[test]
    fn missing_or_pending_sdk_server_stops_at_the_connection_deadline() {
        for status in [
            json!({"mcpServers":[]}),
            server(json!("pending")),
            json!({"mcpServers":[{"name":"sitta_decisions","source":"user","status":"connected"}]}),
        ] {
            let error = wait_decision_until(
                &status,
                || panic!("expired connection was retried"),
                Instant::now(),
            )
            .unwrap_err();
            assert!(error.to_string().contains("connection deadline"));
        }
    }

    #[test]
    fn sdk_status_refresh_failure_is_not_retried() {
        let error = wait_decision(&json!({"mcpServers":[]}), || {
            anyhow::bail!("connection closed")
        })
        .unwrap_err();
        assert_eq!(error.to_string(), "connection closed");
    }
}
