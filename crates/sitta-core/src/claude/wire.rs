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
            .context("Claude 요청 번호가 넘쳤습니다")?;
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
                .context("Claude 응답을 기다리다 시간이 초과됐습니다")?;
            if response_id(&value) == Some(id.as_str()) {
                return response(value);
            }
            event(self, value)?;
            ensure!(
                Instant::now() < deadline,
                "Claude 응답을 기다리다 시간이 초과됐습니다"
            );
        }
    }
    pub fn reply(&mut self, id: &str, data: Value) -> Result<()> {
        self.send(&json!({"type":"control_response","response":{"subtype":"success","request_id":id,"response":data}}))
    }
    pub fn deny(&mut self, id: &str) -> Result<()> {
        self.send(&json!({"type":"control_response","response":{"subtype":"error","request_id":id,"error":"Sitta에서 허용하지 않은 기능입니다"}}))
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
        "Claude 제어 요청이 실패했습니다"
    );
    v.pointer("/response/response")
        .cloned()
        .context("Claude 제어 응답이 없습니다")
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
        .context("Claude MCP 메시지가 없습니다")?;
    let response = if let Some(id) = message.get("id") {
        ensure!(
            id.is_string() || id.is_i64(),
            "Claude MCP 요청 번호가 잘못됐습니다"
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
        "Claude 메타데이터 연결에 예상하지 않은 이벤트가 도착했습니다"
    );
    let request = value
        .get("request")
        .context("Claude 제어 요청이 없습니다")?;
    ensure!(
        super::protocol::text(request, "subtype")? == "mcp_message"
            && super::protocol::text(request, "server_name")? == "sitta",
        "Claude 외부 도구 연결이 감지됐습니다"
    );
    let message = request
        .get("message")
        .context("Claude MCP 메시지가 없습니다")?;
    let result = match super::protocol::text(message, "method")? {
        "initialize" => {
            ensure!(
                message
                    .pointer("/params/protocolVersion")
                    .and_then(Value::as_str)
                    == Some("2025-11-25"),
                "검증하지 않은 MCP 버전입니다"
            );
            json!({"protocolVersion":"2025-11-25","capabilities":{"tools":{}},"serverInfo":{"name":"sitta","version":env!("CARGO_PKG_VERSION")}})
        }
        "tools/list" => json!({"tools":mcp_specs()}),
        "notifications/initialized" | "notifications/cancelled" | "ping" => json!({}),
        _ => {
            wire.deny(super::protocol::text(&value, "request_id")?)?;
            anyhow::bail!("Claude 메타데이터 단계에서 도구 실행을 요청했습니다");
        }
    };
    mcp_reply(wire, &value, result)
}
