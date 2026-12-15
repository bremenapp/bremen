//! Codex JSON-RPC envelopes over the shared bounded transport.
use super::cli_text::{CliText, RpcError};
pub(super) use crate::provider_io::rpc_wait;
use crate::provider_io::JsonLines;
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::ops::{Deref, DerefMut};
use std::process::{ChildStderr, ChildStdin, ChildStdout};
use std::time::Instant;
pub(super) struct Wire {
    inner: JsonLines,
    next_id: u64,
    #[cfg(feature = "test-support")]
    pub(super) fresh_index: bool,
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
            #[cfg(feature = "test-support")]
            fresh_index: false,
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
        let wait = rpc_wait();
        // An isolated live server builds its index before answering initialize.
        #[cfg(feature = "test-support")]
        let wait = if method == "initialize" && self.fresh_index {
            std::time::Duration::from_secs(120)
        } else {
            wait
        };
        let deadline = Instant::now() + wait;
        while let Some(value) = self.next(deadline.saturating_duration_since(Instant::now()))? {
            if value.get("method").is_none() && value.get("id").and_then(Value::as_u64) == Some(id)
            {
                return response(value, method);
            }
            event(self, value)?;
            if Instant::now() >= deadline {
                break;
            }
        }
        Err(self.no_answer(method, wait, "Codex RPC response timed out"))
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
/// only its specific errors; permission, protocol and I/O failures remain errors.
#[derive(Debug)]
pub(super) struct MissingThread;
impl std::fmt::Display for MissingThread {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("The Codex conversation was not found in this storage location")
    }
}
impl std::error::Error for MissingThread {}

/// `turn/interrupt` reached a turn that had already ended. Callers wait for
/// the idle or terminal evidence they would wait for after an accepted interrupt.
#[derive(Debug)]
pub(super) struct NoActiveTurn;
impl std::fmt::Display for NoActiveTurn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the Codex turn had already ended before its interrupt")
    }
}
impl std::error::Error for NoActiveTurn {}

/// Accepts a `turn/interrupt` reply. An already-ended turn is not a failure;
/// the caller still waits for the evidence an accepted interrupt would need.
pub(super) fn interrupted(reply: Result<Value>) -> Result<()> {
    match reply {
        Err(error) if !error.is::<NoActiveTurn>() => Err(error),
        _ => Ok(()),
    }
}

/// Codex answered a request with an error reply, as opposed to the connection
/// failing. Only the code is kept; the message may quote user data.
#[derive(Debug)]
pub(super) struct Refused {
    method: String,
    code: i64,
}
impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Codex {} failed (RPC code {})", self.method, self.code)
    }
}
impl std::error::Error for Refused {}

pub(super) fn response(value: Value, method: &str) -> Result<Value> {
    if let Some(error) = value.get("error") {
        match CliText::rpc_error(method, error) {
            Some(RpcError::MissingThread) => return Err(MissingThread.into()),
            Some(RpcError::ArchivedThread) => return Err(ArchivedThread.into()),
            Some(RpcError::NoActiveTurn) => return Err(NoActiveTurn.into()),
            None => {}
        }
        return Err(Refused {
            method: method.into(),
            code: error.get("code").and_then(Value::as_i64).unwrap_or(0),
        }
        .into());
    }
    value
        .get("result")
        .cloned()
        .context("Codex response has no result")
}
