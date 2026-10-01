//! Bounded JSONL over the owned child's pipes. No idle reader or polling thread.
use anyhow::{anyhow, bail, ensure, Context, Result};
use serde_json::Value;
use std::{
    collections::VecDeque,
    io::{self, Read, Write},
    os::fd::AsRawFd,
    process::{ChildStderr, ChildStdin, ChildStdout},
    time::{Duration, Instant},
};

const MAX_FRAME: usize = 4 * 1024 * 1024;
const MAX_QUEUED: usize = 1024;
pub(crate) const RPC_WAIT: Duration = Duration::from_secs(20);

pub(crate) struct JsonLines {
    stdin: Option<ChildStdin>,
    stdout: Option<ChildStdout>,
    stderr: Option<ChildStderr>,
    bytes: Vec<u8>,
    frames: VecDeque<(Value, usize)>,
    queued_bytes: usize,
}
impl JsonLines {
    pub fn new(stdin: ChildStdin, stdout: ChildStdout, stderr: ChildStderr) -> Result<Self> {
        for fd in [stdin.as_raw_fd(), stdout.as_raw_fd(), stderr.as_raw_fd()] {
            let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
            ensure!(flags >= 0, "cannot inspect provider pipe flags");
            ensure!(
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
            return Err(error).context("cannot wait for provider pipes");
        }
        let mut buffer = [0; 64 * 1024];
        if fds[0].revents != 0 {
            if let Some(stdout) = &mut self.stdout {
                match stdout.read(&mut buffer) {
                    Ok(0) => {
                        self.stdout.take();
                        ensure!(self.bytes.is_empty(), "truncated provider frame");
                    }
                    Ok(n) => {
                        for byte in &buffer[..n] {
                            if *byte == b'\n' {
                                ensure!(
                                    self.frames.len() < MAX_QUEUED,
                                    "provider event queue overflow"
                                );
                                let value = serde_json::from_slice(&self.bytes)
                                    .map_err(|_| anyhow!("invalid provider JSON frame"))?;
                                self.queued_bytes += self.bytes.len();
                                self.frames.push_back((value, self.bytes.len()));
                                self.bytes.clear();
                            } else {
                                ensure!(
                                    self.queued_bytes + self.bytes.len() < MAX_FRAME,
                                    "provider output exceeds buffer limit"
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
                    Err(e) => return Err(e).context("cannot read provider events"),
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
                    Err(e) => return Err(e).context("cannot drain provider diagnostics"),
                }
            }
        }
        Ok(())
    }

    pub fn send(&mut self, value: &Value) -> Result<()> {
        let mut bytes = serde_json::to_vec(value)?;
        ensure!(
            bytes.len() <= MAX_FRAME,
            "provider request exceeds size limit"
        );
        bytes.push(b'\n');
        let deadline = Instant::now() + RPC_WAIT;
        let mut offset = 0;
        while offset < bytes.len() {
            ensure!(
                Instant::now() < deadline,
                "provider request write timed out"
            );
            match self
                .stdin
                .as_mut()
                .context("provider input is closed")?
                .write(&bytes[offset..])
            {
                Ok(0) => bail!("provider input closed while sending a request"),
                Ok(n) => offset += n,
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                    ) =>
                {
                    self.drain(deadline.saturating_duration_since(Instant::now()), true)?;
                }
                Err(e) => return Err(e).context("cannot send provider request"),
            }
        }
        Ok(())
    }

    pub fn next(&mut self, wait: Duration) -> Result<Option<Value>> {
        let deadline = Instant::now() + wait;
        loop {
            if let Some((value, len)) = self.frames.pop_front() {
                self.queued_bytes -= len;
                return Ok(Some(value));
            }
            ensure!(self.stdout.is_some(), "provider event stream closed");
            self.drain(deadline.saturating_duration_since(Instant::now()), false)?;
            if self.frames.is_empty() && Instant::now() >= deadline {
                return Ok(None);
            }
        }
    }

    pub fn close_input(&mut self) {
        self.stdin.take();
    }
    pub fn output_closed(&self) -> bool {
        self.stdout.is_none() && self.frames.is_empty() && self.bytes.is_empty()
    }
}
