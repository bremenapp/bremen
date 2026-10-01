//! Bounded JSONL over the owned child's pipes. No idle reader or polling thread.
use anyhow::{anyhow, bail, ensure, Context, Result};
use serde_json::{json, Value};
use std::{
    collections::VecDeque,
    io::{self, Read, Write},
    os::fd::AsRawFd,
    process::{ChildStderr, ChildStdin, ChildStdout},
    time::{Duration, Instant},
};

const MAX_FRAME: usize = 4 * 1024 * 1024;
const MAX_QUEUED: usize = 1024;
pub(super) const RPC_WAIT: Duration = Duration::from_secs(20);

pub(super) struct Wire {
    stdin: Option<ChildStdin>,
    stdout: Option<ChildStdout>,
    stderr: Option<ChildStderr>,
    bytes: Vec<u8>,
    frames: VecDeque<(Value, usize)>,
    queued_bytes: usize,
    next_id: u64,
}
impl Wire {
    pub fn new(stdin: ChildStdin, stdout: ChildStdout, stderr: ChildStderr) -> Result<Self> {
        for fd in [stdin.as_raw_fd(), stdout.as_raw_fd(), stderr.as_raw_fd()] {
            let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
            ensure!(flags >= 0, "cannot inspect Codex pipe flags");
            ensure!(
                unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } >= 0,
                "cannot configure Codex pipes"
            );
        }
        Ok(Self {
            stdin: Some(stdin),
            stdout: Some(stdout),
            stderr: Some(stderr),
            bytes: Vec::new(),
            frames: VecDeque::new(),
            queued_bytes: 0,
            next_id: 1,
        })
    }

    fn drain(&mut self, wait: Duration, writable: bool) -> Result<()> {
        let mut fds = [
            libc::pollfd {
                fd: self.stdout.as_ref().map_or(-1, AsRawFd::as_raw_fd),
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: self.stderr.as_ref().map_or(-1, AsRawFd::as_raw_fd),
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: if writable {
                    self.stdin.as_ref().map_or(-1, AsRawFd::as_raw_fd)
                } else {
                    -1
                },
                events: libc::POLLOUT,
                revents: 0,
            },
        ];
        let ready = unsafe {
            libc::poll(
                fds.as_mut_ptr(),
                fds.len() as libc::nfds_t,
                wait.as_millis().min(i32::MAX as u128) as i32,
            )
        };
        if ready < 0 {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                return Ok(());
            }
            return Err(error).context("cannot wait for Codex pipes");
        }
        let mut buffer = [0; 64 * 1024];
        if fds[0].revents != 0 {
            if let Some(stdout) = &mut self.stdout {
                match stdout.read(&mut buffer) {
                    Ok(0) => {
                        self.stdout.take();
                        ensure!(self.bytes.is_empty(), "truncated Codex frame");
                    }
                    Ok(n) => {
                        for byte in &buffer[..n] {
                            if *byte == b'\n' {
                                ensure!(
                                    self.frames.len() < MAX_QUEUED,
                                    "Codex event queue overflow"
                                );
                                let value = serde_json::from_slice(&self.bytes)
                                    .map_err(|_| anyhow!("invalid Codex JSON frame"))?;
                                self.queued_bytes += self.bytes.len();
                                self.frames.push_back((value, self.bytes.len()));
                                self.bytes.clear();
                            } else {
                                ensure!(
                                    self.queued_bytes + self.bytes.len() < MAX_FRAME,
                                    "Codex output exceeds buffer limit"
                                );
                                self.bytes.push(*byte);
                            }
                        }
                    }
                    Err(e)
                        if matches!(
                            e.kind(),
                            io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                        ) => {}
                    Err(e) => return Err(e).context("cannot read Codex events"),
                }
            }
        }
        if fds[1].revents != 0 {
            if let Some(stderr) = &mut self.stderr {
                match stderr.read(&mut buffer) {
                    Ok(0) => {
                        self.stderr.take();
                    }
                    Ok(_) => {} // Diagnostics can contain credentials or model data; never persist them.
                    Err(e)
                        if matches!(
                            e.kind(),
                            io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                        ) => {}
                    Err(e) => return Err(e).context("cannot drain Codex diagnostics"),
                }
            }
        }
        Ok(())
    }

    pub fn send(&mut self, value: &Value) -> Result<()> {
        let mut bytes = serde_json::to_vec(value)?;
        ensure!(bytes.len() <= MAX_FRAME, "Codex request exceeds size limit");
        bytes.push(b'\n');
        let deadline = Instant::now() + RPC_WAIT;
        let mut offset = 0;
        while offset < bytes.len() {
            ensure!(Instant::now() < deadline, "Codex request write timed out");
            match self
                .stdin
                .as_mut()
                .context("Codex input is closed")?
                .write(&bytes[offset..])
            {
                Ok(0) => bail!("Codex input closed while sending a request"),
                Ok(n) => offset += n,
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                    ) =>
                {
                    self.drain(deadline.saturating_duration_since(Instant::now()), true)?;
                }
                Err(e) => return Err(e).context("cannot send Codex request"),
            }
        }
        Ok(())
    }

    pub fn request(&mut self, method: &str, params: Value) -> Result<u64> {
        let id = self.next_id;
        self.next_id = id.checked_add(1).context("Codex request ID overflow")?;
        self.send(&json!({"id":id, "method":method, "params":params}))?;
        Ok(id)
    }

    pub fn next(&mut self, wait: Duration) -> Result<Option<Value>> {
        let deadline = Instant::now() + wait;
        loop {
            if let Some((value, len)) = self.frames.pop_front() {
                self.queued_bytes -= len;
                return Ok(Some(value));
            }
            ensure!(self.stdout.is_some(), "Codex event stream closed");
            self.drain(deadline.saturating_duration_since(Instant::now()), false)?;
            if self.frames.is_empty() && Instant::now() >= deadline {
                return Ok(None);
            }
        }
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
                .context("Codex RPC response timed out")?;
            if value.get("method").is_none() && value.get("id").and_then(Value::as_u64) == Some(id)
            {
                return response(value, method);
            }
            event(self, value)?;
            ensure!(Instant::now() < deadline, "Codex RPC response timed out");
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
                    "message":"This capability is not enabled by Sitta"}}))?;
                return Ok(true);
            }
        }
        Ok(false)
    }
    pub fn close_input(&mut self) {
        self.stdin.take();
    }
    pub fn output_closed(&self) -> bool {
        self.stdout.is_none() && self.frames.is_empty() && self.bytes.is_empty()
    }
}

pub(super) fn response(value: Value, method: &str) -> Result<Value> {
    if let Some(error) = value.get("error") {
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
