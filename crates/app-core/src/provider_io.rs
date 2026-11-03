//! Bounded JSONL over the owned child's pipes. No idle reader or polling thread.
use anyhow::{anyhow, ensure, Context, Result};
use serde_json::Value;
use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, RawFd};
use std::process::{ChildStderr, ChildStdin, ChildStdout};
use std::time::{Duration, Instant};

const MAX_FRAME: usize = 4 * 1024 * 1024;
const MAX_QUEUED: usize = 1024;
pub(crate) const RPC_WAIT: Duration = Duration::from_secs(20);

type DiagnosticParser = fn(&[u8]) -> Result<Option<Value>>;

/// Preserve a deadline failure for pre-submission recovery while keeping
/// diagnostics and the existing bounded, static message.
pub(crate) fn timeout(message: &'static str) -> anyhow::Error {
    crate::diagnostic!("protocol", "{message}");
    anyhow::Error::new(io::Error::new(io::ErrorKind::TimedOut, message))
        .context(crate::providers::ConnectionLost(message))
}
fn frame_failure(message: &'static str, bytes: usize) -> anyhow::Error {
    crate::diagnostic!("protocol", "{message} ({bytes} bytes)");
    anyhow!(message)
}

pub(crate) struct JsonLines {
    stdin: Option<ChildStdin>,
    stdout: Option<ChildStdout>,
    stderr: Option<ChildStderr>,
    bytes: Vec<u8>,
    frames: VecDeque<(Value, usize)>,
    queued_bytes: usize,
    diagnostic_bytes: Vec<u8>,
    diagnostic: Option<DiagnosticParser>,
    text_output: bool,
    poll_fds: Vec<libc::pollfd>,
}
impl JsonLines {
    pub fn try_new(stdin: ChildStdin, stdout: ChildStdout, stderr: ChildStderr) -> Result<Self> {
        for fd in [stdin.as_raw_fd(), stdout.as_raw_fd(), stderr.as_raw_fd()] {
            // SAFETY: fd is an owned child pipe descriptor. F_GETFL takes no
            // variadic argument; std does not expose nonblocking child pipes.
            let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
            ensure!(flags >= 0, "cannot inspect provider pipe flags");
            ensure!(
                // SAFETY: fd is a live child pipe and F_SETFL receives integer flags
                // previously returned by F_GETFL, with O_NONBLOCK added.
                unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } >= 0,
                "cannot configure provider pipes"
            );
        }
        Ok(Self {
            stdin: Some(stdin),
            stdout: Some(stdout),
            stderr: Some(stderr),
            bytes: Vec::new(),
            frames: VecDeque::new(),
            queued_bytes: 0,
            diagnostic_bytes: Vec::new(),
            diagnostic: None,
            text_output: false,
            poll_fds: Vec::with_capacity(3),
        })
    }

    pub(crate) fn observe_diagnostics(&mut self, parser: DiagnosticParser) {
        self.diagnostic = Some(parser);
    }
    pub(crate) fn read_text_lines(&mut self) {
        self.text_output = true;
    }

    fn drain(&mut self, wait: Duration, writable: bool, external: &[RawFd]) -> Result<bool> {
        let fds = &mut self.poll_fds;
        fds.clear();
        fds.extend([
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
        ]);
        fds.extend(external.iter().map(|fd| libc::pollfd {
            fd: *fd,
            events: libc::POLLIN,
            revents: 0,
        }));
        // SAFETY: the poll descriptor buffer is live and writable for the
        // reported element count. poll does not retain it; std has no pipe polling API.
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
                return Ok(false);
            }
            return Err(error).context("cannot wait for provider pipes");
        }
        let mut buffer = [0; 64 * 1024];
        if fds[0].revents != 0 {
            if let Some(stdout) = &mut self.stdout {
                match stdout.read(&mut buffer) {
                    Ok(0) => {
                        self.stdout.take();
                        if !self.bytes.is_empty() {
                            return Err(frame_failure(
                                "truncated provider frame",
                                self.bytes.len(),
                            ));
                        }
                    }
                    Ok(n) => {
                        for byte in &buffer[..n] {
                            if *byte == b'\n' {
                                if self.frames.len() >= MAX_QUEUED {
                                    return Err(frame_failure(
                                        "provider event queue overflow",
                                        self.queued_bytes,
                                    ));
                                }
                                let value = if self.text_output {
                                    Value::String(String::from_utf8(self.bytes.clone()).map_err(
                                        |_| {
                                            frame_failure(
                                                "invalid provider text frame",
                                                self.bytes.len(),
                                            )
                                        },
                                    )?)
                                } else {
                                    serde_json::from_slice(&self.bytes).map_err(|_| {
                                        frame_failure(
                                            "invalid provider JSON frame",
                                            self.bytes.len(),
                                        )
                                    })?
                                };
                                self.queued_bytes += self.bytes.len();
                                self.frames.push_back((value, self.bytes.len()));
                                self.bytes.clear();
                            } else {
                                if self.queued_bytes + self.bytes.len() >= MAX_FRAME {
                                    return Err(frame_failure(
                                        "provider output exceeds buffer limit",
                                        self.queued_bytes + self.bytes.len(),
                                    ));
                                }
                                self.bytes.push(*byte);
                            }
                        }
                    }
                    Err(e)
                        if matches!(
                            e.kind(),
                            io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                        ) => {}
                    Err(e) => return Err(e).context("cannot read provider events"),
                }
            }
        }
        if fds[1].revents != 0 {
            if let Some(stderr) = &mut self.stderr {
                match stderr.read(&mut buffer) {
                    Ok(0) => {
                        self.stderr.take();
                        if !self.diagnostic_bytes.is_empty() {
                            return Err(frame_failure(
                                "truncated provider diagnostic line",
                                self.diagnostic_bytes.len(),
                            ));
                        }
                    }
                    Ok(n) => {
                        // Only a provider-specific parser may retain a sanitized event.
                        // Raw diagnostic lines are bounded, consumed, and never persisted.
                        if let Some(parse) = self.diagnostic {
                            for byte in &buffer[..n] {
                                if *byte == b'\n' {
                                    let event = parse(&self.diagnostic_bytes);
                                    self.diagnostic_bytes.clear();
                                    if let Some(value) = event? {
                                        let len = serde_json::to_vec(&value)?.len();
                                        if self.frames.len() >= MAX_QUEUED
                                            || self.queued_bytes + len >= MAX_FRAME
                                        {
                                            return Err(frame_failure(
                                                "provider diagnostic queue overflow",
                                                self.queued_bytes + len,
                                            ));
                                        }
                                        self.queued_bytes += len;
                                        self.frames.push_back((value, len));
                                    }
                                } else {
                                    if self.diagnostic_bytes.len() >= 64 * 1024 {
                                        return Err(frame_failure(
                                            "provider diagnostic line exceeds buffer limit",
                                            self.diagnostic_bytes.len(),
                                        ));
                                    }
                                    self.diagnostic_bytes.push(*byte);
                                }
                            }
                        }
                    }
                    Err(e)
                        if matches!(
                            e.kind(),
                            io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                        ) => {}
                    Err(e) => return Err(e).context("cannot drain provider diagnostics"),
                }
            }
        }
        Ok(fds[3..].iter().any(|fd| fd.revents != 0))
    }

    pub(crate) fn validate_request(value: &Value) -> Result<()> {
        Self::request_bytes(value).map(|_| ())
    }
    fn request_bytes(value: &Value) -> Result<Vec<u8>> {
        let bytes = serde_json::to_vec(value)?;
        ensure!(
            bytes.len() <= MAX_FRAME,
            "provider request exceeds size limit"
        );
        Ok(bytes)
    }
    pub fn send(&mut self, value: &Value) -> Result<()> {
        let mut bytes = Self::request_bytes(value)?;
        bytes.push(b'\n');
        let deadline = Instant::now() + RPC_WAIT;
        let mut offset = 0;
        while offset < bytes.len() {
            if Instant::now() >= deadline {
                return Err(timeout("provider request write timed out"));
            }
            match self
                .stdin
                .as_mut()
                .context("provider input is closed")?
                .write(&bytes[offset..])
            {
                Ok(0) => {
                    return Err(anyhow::Error::new(io::Error::new(
                        io::ErrorKind::BrokenPipe,
                        "provider input closed while sending a request",
                    )))
                    .context(crate::providers::ConnectionLost(
                        "provider input closed while sending a request",
                    ))
                }
                Ok(n) => offset += n,
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                    ) =>
                {
                    self.drain(
                        deadline.saturating_duration_since(Instant::now()),
                        true,
                        &[],
                    )?;
                }
                // The CLI exited while this session waited, such as for a role.
                Err(e) if e.kind() == io::ErrorKind::BrokenPipe => {
                    return Err(e).context(crate::providers::ConnectionLost(
                        "the provider process had already ended",
                    ))
                }
                Err(e) => return Err(e).context("cannot send provider request"),
            }
        }
        Ok(())
    }

    pub fn next(&mut self, wait: Duration) -> Result<Option<Value>> {
        self.next_with_fds(wait, &[])
    }

    /// Wake on host-owned hook sockets as well as provider output, without an
    /// idle polling thread. The caller drains the external descriptors.
    pub(crate) fn next_with_fds(
        &mut self,
        wait: Duration,
        external: &[RawFd],
    ) -> Result<Option<Value>> {
        let deadline = Instant::now() + wait;
        loop {
            if let Some((value, len)) = self.frames.pop_front() {
                self.queued_bytes -= len;
                return Ok(Some(value));
            }
            ensure!(
                self.stdout.is_some() || (self.diagnostic.is_some() && self.stderr.is_some()),
                anyhow::Error::new(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "provider event stream closed"
                ))
                .context(crate::providers::ConnectionLost(
                    "provider event stream closed"
                ))
            );
            let ready = self.drain(
                deadline.saturating_duration_since(Instant::now()),
                false,
                external,
            )?;
            if self.frames.is_empty() && (ready || Instant::now() >= deadline) {
                return Ok(None);
            }
        }
    }

    pub fn has_partial_frame(&self) -> bool {
        !self.bytes.is_empty() || !self.diagnostic_bytes.is_empty()
    }

    /// Metadata requests can bring new input after the caller's last idle poll.
    /// Preserve it for normal event delivery instead of consuming it here.
    pub(crate) fn ensure_input_idle(&mut self) -> Result<()> {
        if self.frames.is_empty() {
            self.drain(Duration::ZERO, false, &[])?;
        }
        ensure!(
            !self.output_closed(),
            anyhow::Error::new(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "provider event stream closed"
            ))
            .context(crate::providers::ConnectionLost(
                "provider event stream closed"
            ))
        );
        ensure!(
            self.frames.is_empty() && !self.has_partial_frame(),
            crate::providers::ApprovalPendingInput
        );
        Ok(())
    }

    pub fn close_input(&mut self) {
        self.stdin.take();
    }
    pub fn output_closed(&self) -> bool {
        self.stdout.is_none()
            && self.frames.is_empty()
            && self.bytes.is_empty()
            && self.diagnostic_bytes.is_empty()
            && (self.diagnostic.is_none() || self.stderr.is_none())
    }
}
