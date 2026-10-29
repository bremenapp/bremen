//! Codex JSON-RPC envelopes over the shared bounded transport.
use crate::provider_io;
use crate::provider_io::JsonLines;
pub(super) use crate::provider_io::RPC_WAIT;
use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use std::ops::{Deref, DerefMut};
use std::process::{ChildStderr, ChildStdin, ChildStdout};
use std::time::Instant;
pub(super) struct Wire {
    inner: JsonLines,
    next_id: u64,
}
impl Deref for Wire {
    type Target = JsonLines;
    fn deref(&self) -> &JsonLines {
        &self.inner
    }
}
impl DerefMut for Wire {
    fn deref_mut(&mut self) -> &mut JsonLines {
        &mut self.inner
    }
}
impl Wire {
    pub fn try_new(stdin: ChildStdin, stdout: ChildStdout, stderr: ChildStderr) -> Result<Self> {
        Ok(Self {
            inner: JsonLines::try_new(stdin, stdout, stderr)?,
            next_id: 1,
        })
    }
    pub fn request(&mut self, method: &str, params: Value) -> Result<u64> {
        let id = self.next_id;
        self.next_id = id.checked_add(1).context("Codex request ID overflow")?;
        self.send(&json!({"id":id, "method":method, "params":params}))?;
        Ok(id)
    }

    pub fn call(
        &mut self,
        method: &str,
        params: Value,
        mut event: impl FnMut(&mut Self, Value) -> Result<()>,
    ) -> Result<Value> {
        let id = self.request(method, params)?;
        let deadline = Instant::now() + RPC_WAIT;
        loop {
            let value = self
                .next(deadline.saturating_duration_since(Instant::now()))?
                .ok_or_else(|| provider_io::timeout("Codex RPC response timed out"))?;
            if value.get("method").is_none() && value.get("id").and_then(Value::as_u64) == Some(id)
            {
                return response(value, method);
            }
            event(self, value)?;
            if Instant::now() >= deadline {
                return Err(provider_io::timeout("Codex RPC response timed out"));
            }
        }
    }

    pub fn deny_request(&mut self, value: &Value) -> Result<bool> {
        if value.get("method").is_some() {
            if let Some(id) = value.get("id") {
                ensure!(
                    id.is_string() || id.is_u64(),
                    "invalid Codex server request ID"
                );
                self.send(&json!({"id":id, "error":{"code":-32601,
                    "message":"This client request is not yet implemented by the app adapter"}}))?;
                return Ok(true);
            }
        }
        Ok(false)
    }
}
/// The saved conversation was archived outside the app, so it cannot resume.
#[derive(Debug)]
pub(super) struct ArchivedThread;
impl std::fmt::Display for ArchivedThread {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the saved Codex conversation is archived")
    }
}
impl std::error::Error for ArchivedThread {}

/// The official local-store RPC found no persisted conversation. Recognize
/// only its specific errors; permission, protocol and I/O failures must retry.
#[derive(Debug)]
pub(super) struct MissingThread;
impl std::fmt::Display for MissingThread {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("The Codex conversation was not found in this storage location")
    }
}
impl std::error::Error for MissingThread {}

/// These exact official precondition errors certify that no input was queued.
#[derive(Debug)]
pub(super) struct SteerDeferred;
impl std::fmt::Display for SteerDeferred {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("The current Codex turn cannot receive follow-up input")
    }
}
impl std::error::Error for SteerDeferred {}

pub(super) fn response(value: Value, method: &str) -> Result<Value> {
    if let Some(error) = value.get("error") {
        if method == "turn/steer"
            && error.get("code").and_then(Value::as_i64) == Some(-32600)
            && error
                .get("message")
                .and_then(Value::as_str)
                .is_some_and(|message| {
                    matches!(
                        message,
                        "no active turn to steer"
                            | "cannot steer a review turn"
                            | "cannot steer a compact turn"
                    )
                })
        {
            return Err(SteerDeferred.into());
        }
        if error.get("code").and_then(Value::as_i64) == Some(-32600)
            && error
                .get("message")
                .and_then(Value::as_str)
                .is_some_and(|message| {
                    (method == "thread/delete"
                        && message.starts_with("no rollout found for thread id "))
                        || (method == "thread/read" && message.starts_with("thread not loaded: "))
                })
        {
            return Err(MissingThread.into());
        }
        if method == "thread/resume"
            && error
                .get("message")
                .and_then(Value::as_str)
                .is_some_and(|m| m.contains("is archived"))
        {
            return Err(ArchivedThread.into());
        }
        bail!(
            "Codex {method} failed (RPC code {})",
            error.get("code").and_then(Value::as_i64).unwrap_or(0)
        );
    }
    value
        .get("result")
        .cloned()
        .context("Codex response has no result")
}
