//! Bounded JSONL over the owned child's pipes. No idle reader or polling thread.
use anyhow::{anyhow, ensure, Context, Result};
use serde_json::Value;
use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::marker::PhantomData;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd};
use std::process::{ChildStderr, ChildStdin, ChildStdout};
use std::time::{Duration, Instant};

const MAX_FRAME: usize = 4 * 1024 * 1024;
const MAX_QUEUED: usize = 1024;
/// Product decision: the CLI has 20 seconds to answer one request.
const RPC_WAIT: Duration = Duration::from_secs(20);
#[cfg(any(test, feature = "short-waits"))]
static SHORT_DEADLINES: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// How long the CLI has to answer one request.
pub(crate) fn rpc_wait() -> Duration {
    deadline(RPC_WAIT)
}

/// A deadline a working CLI must beat. Tests keep the full time, so a fixture
/// that starts late on a loaded Mac still finishes in time; only a test whose
/// CLI never finishes shortens it with `shorten_deadlines`.
pub(crate) fn deadline(production: Duration) -> Duration {
    deadline_or(production, production / 5)
}

pub(crate) fn deadline_or(production: Duration, _stalled_fixture: Duration) -> Duration {
    #[cfg(any(test, feature = "short-waits"))]
    if SHORT_DEADLINES.load(std::sync::atomic::Ordering::Relaxed) {
        return _stalled_fixture;
    }
    production
}

/// For a test whose CLI never answers, starts its turn or ends it after Stop:
/// later deadlines use the stalled fixture budget. `scripts/run-tests.py`
/// runs each test in its own process; under plain `cargo test` the binary's
/// other tests get the short deadlines too.
#[cfg(any(test, feature = "short-waits"))]
pub fn shorten_deadlines() {
    SHORT_DEADLINES.store(true, std::sync::atomic::Ordering::Relaxed);
}
/// The CLI's latest stderr bytes kept for one diagnostics line when it stops
/// answering or exits. Nothing else reads them.
const STDERR_TAIL: usize = 2 * 1024;
/// The longest stderr excerpt one diagnostics line carries.
const STDERR_NOTE: usize = 300;

/// Cuts a delay tests sit out, such as a retry backoff. Test builds use a
/// fifth; a shorter delay changes no outcome. A deadline uses `deadline`.
pub(crate) const fn test_scaled(wait: Duration) -> Duration {
    if cfg!(any(test, feature = "short-waits")) {
        Duration::from_millis(wait.as_millis() as u64 / 5)
    } else {
        wait
    }
}

/// Preserve a deadline failure for pre-submission recovery while keeping
/// diagnostics and the existing bounded, static message.
pub(crate) fn timeout(message: &'static str) -> anyhow::Error {
    crate::diagnostic!("protocol", "{message}");
    timeout_error(message)
}
fn timeout_error(message: &'static str) -> anyhow::Error {
    anyhow::Error::new(io::Error::new(io::ErrorKind::TimedOut, message))
        .context(crate::providers::ConnectionLost(message))
}
/// Marks `error` as an unresponsive CLI when the CLI did not answer a request
/// that starts its session. Callers pass only requests sent before any model
/// request of the process, so the network is not involved. Other failures
/// pass through unchanged.
pub(crate) fn session_start(error: anyhow::Error) -> anyhow::Error {
    let no_answer = error.is::<crate::providers::ConnectionLost>()
        && error
            .downcast_ref::<io::Error>()
            .is_some_and(|e| e.kind() == io::ErrorKind::TimedOut);
    if no_answer {
        error.context(crate::LeadStopReason::Unresponsive)
    } else {
        error
    }
}
/// The last non-empty stderr line for a diagnostics line. Escape sequences
/// are dropped, the home folder becomes `~`, and a word that could be an
/// account or a secret is masked.
fn stderr_note(tail: &[u8]) -> String {
    let text = String::from_utf8_lossy(tail);
    let Some(line) = text.lines().rev().find(|line| !line.trim().is_empty()) else {
        return "none".into();
    };
    masked_line(line)
}
/// Text masked and bounded as `stderr_note` is, on one line, for a screen
/// that shows the error underneath a failed check.
pub(crate) fn masked_text(text: &str) -> String {
    let lines: Vec<_> = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    masked_line(&lines.join(" "))
}
fn masked_line(line: &str) -> String {
    let mut plain = String::with_capacity(line.len());
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            // An escape sequence ends at its first letter.
            chars.by_ref().find(char::is_ascii_alphabetic);
        } else {
            plain.push(c);
        }
    }
    if let Some(home) = std::env::var("HOME").ok().filter(|h| !h.is_empty()) {
        plain = plain.replace(&home, "~");
    }
    let masked: Vec<_> = plain
        .split(' ')
        .map(|word| {
            if word.contains('@') {
                "<redacted>".into()
            } else {
                masked_runs(word)
            }
        })
        .collect();
    crate::timeline::clip(masked.join(" ").trim(), STDERR_NOTE).0
}
/// Masks each run of token characters long enough to be a key or token,
/// including one inside a JWT, a URL query or `name=value`.
fn masked_runs(word: &str) -> String {
    let token = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_');
    let mut out = String::with_capacity(word.len());
    let mut rest = word;
    while !rest.is_empty() {
        let end = rest.find(|c| !token(c)).unwrap_or(rest.len());
        let (run, tail) = rest.split_at(end);
        out.push_str(if run.len() >= 24 { "<redacted>" } else { run });
        let gap = tail.find(token).unwrap_or(tail.len());
        out.push_str(&tail[..gap]);
        rest = &tail[gap..];
    }
    out
}
fn frame_failure(message: &'static str, bytes: usize) -> anyhow::Error {
    crate::diagnostic!("protocol", "{message} ({bytes} bytes)");
    anyhow!(message)
}

/// One wait over a wake descriptor and the pipes of every provider added
/// with `watch_output`, so one thread sleeps until any of them is readable.
/// It borrows every descriptor it watches until the wait ends.
pub(crate) struct OutputWait<'a> {
    fds: Vec<libc::pollfd>,
    ready: bool,
    watched: PhantomData<BorrowedFd<'a>>,
}
impl<'a> OutputWait<'a> {
    pub(crate) fn new(wake: BorrowedFd<'a>) -> Self {
        let mut wait = Self {
            fds: Vec::new(),
            ready: false,
            watched: PhantomData,
        };
        wait.watch(wake);
        wait
    }
    fn watch(&mut self, fd: BorrowedFd<'a>) {
        self.fds.push(libc::pollfd {
            fd: fd.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        });
    }
    /// Output already in hand: `wait` returns at once.
    pub(crate) fn ready(&mut self) {
        self.ready = true;
    }
    /// Wait until a watched descriptor becomes readable or closes, or
    /// `timeout` passes.
    pub(crate) fn wait(mut self, timeout: Duration) -> Result<()> {
        if self.ready {
            return Ok(());
        }
        // SAFETY: the poll descriptor buffer is live and writable for the
        // reported element count, and poll does not retain it.
        let ready = unsafe {
            libc::poll(
                self.fds.as_mut_ptr(),
                self.fds.len() as libc::nfds_t,
                timeout.as_millis().min(i32::MAX as u128) as i32,
            )
        };
        if ready < 0 {
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                return Err(error).context("cannot wait for provider pipes");
            }
        }
        Ok(())
    }
}

pub(crate) struct JsonLines {
    stdin: Option<ChildStdin>,
    stdout: Option<ChildStdout>,
    stderr: Option<ChildStderr>,
    bytes: Vec<u8>,
    frames: VecDeque<(Value, usize)>,
    queued_bytes: usize,
    text_output: bool,
    stderr_tail: Vec<u8>,
    close_reported: bool,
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
            text_output: false,
            stderr_tail: Vec::with_capacity(2 * STDERR_TAIL),
            close_reported: false,
        })
    }

    /// The CLI did not answer `request` within `waited`. Records the request,
    /// the wait and the CLI's last stderr line, then fails as `timeout` does.
    pub(crate) fn no_answer(
        &mut self,
        request: &str,
        waited: Duration,
        message: &'static str,
    ) -> anyhow::Error {
        // Collect stderr already written; a read failure must not hide the timeout.
        let _ = self.drain(Duration::ZERO, false);
        crate::diagnostic!(
            "protocol",
            "{message}: {request} after {}s; stderr: {}",
            waited.as_secs(),
            stderr_note(&self.stderr_tail)
        );
        timeout_error(message)
    }

    pub(crate) fn read_text_lines(&mut self) {
        self.text_output = true;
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
                        // A CLI killed mid-line lost its connection like one
                        // that exited between lines.
                        if !self.bytes.is_empty() {
                            return Err(frame_failure(
                                "truncated provider frame",
                                self.bytes.len(),
                            )
                            .context(crate::providers::ConnectionLost(
                                "truncated provider frame",
                            )));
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
                    }
                    // Keep only a bounded tail for diagnostics; never interpret it.
                    Ok(n) => {
                        self.stderr_tail
                            .extend(&buffer[n.saturating_sub(STDERR_TAIL)..n]);
                        let excess = self.stderr_tail.len().saturating_sub(STDERR_TAIL);
                        self.stderr_tail.drain(..excess);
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
        Ok(())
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
        let deadline = Instant::now() + rpc_wait();
        let mut offset = 0;
        while offset < bytes.len() {
            if Instant::now() >= deadline {
                return Err(self.no_answer(
                    "request write",
                    rpc_wait(),
                    "provider request write timed out",
                ));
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
                    self.drain(deadline.saturating_duration_since(Instant::now()), true)?;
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
        let deadline = Instant::now() + wait;
        loop {
            if let Some((value, len)) = self.frames.pop_front() {
                self.queued_bytes -= len;
                return Ok(Some(value));
            }
            // A close Bremen asked for with `close_input` is not news.
            if self.stdout.is_none() && self.stdin.is_some() && !self.close_reported {
                self.close_reported = true;
                // The CLI's last words often follow its stdout closing.
                let until = Instant::now() + Duration::from_millis(200);
                while self.stderr.is_some() && Instant::now() < until {
                    if self
                        .drain(until.saturating_duration_since(Instant::now()), false)
                        .is_err()
                    {
                        break;
                    }
                }
                crate::diagnostic!(
                    "protocol",
                    "provider event stream closed; stderr: {}",
                    stderr_note(&self.stderr_tail)
                );
            }
            ensure!(
                self.stdout.is_some(),
                anyhow::Error::new(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "provider event stream closed"
                ))
                .context(crate::providers::ConnectionLost(
                    "provider event stream closed"
                ))
            );
            self.drain(deadline.saturating_duration_since(Instant::now()), false)?;
            if self.frames.is_empty() && Instant::now() >= deadline {
                return Ok(None);
            }
        }
    }

    /// Add this provider's pipes to `wait`, or end it at once when output is
    /// already read or the output closed. Reads nothing; the next `next` does.
    pub(crate) fn watch_output<'a>(&'a self, wait: &mut OutputWait<'a>) {
        match &self.stdout {
            Some(stdout) if self.frames.is_empty() => {
                wait.watch(stdout.as_fd());
                if let Some(stderr) = &self.stderr {
                    wait.watch(stderr.as_fd());
                }
            }
            _ => wait.ready(),
        }
    }

    pub fn has_partial_frame(&self) -> bool {
        !self.bytes.is_empty()
    }

    /// Metadata requests can bring new input after the caller's last idle poll.
    /// Preserve it for normal event delivery instead of consuming it here.
    pub(crate) fn ensure_input_idle(&mut self) -> Result<()> {
        if self.frames.is_empty() {
            self.drain(Duration::ZERO, false)?;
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
        self.stdout.is_none() && self.frames.is_empty() && self.bytes.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::{stderr_note, JsonLines};
    use crate::providers::compatibility::FailureCause;
    use crate::LeadStopReason;
    use std::process::{Command, Stdio};
    use std::time::Duration;

    #[test]
    fn a_stderr_note_keeps_the_last_line_and_masks_accounts_and_secrets() {
        let home = std::env::var("HOME").unwrap();
        let tail = format!(
            "starting\n\u{1b}[31mERROR\u{1b}[0m for user@example.com key sk_abcdefghijklmnopqrstuvwx under {home}/.codex\n\n"
        );
        assert_eq!(
            stderr_note(tail.as_bytes()),
            "ERROR for <redacted> key <redacted> under ~/.codex"
        );
        assert_eq!(stderr_note(b"\n \n"), "none");
        // Tokens inside a JWT, a URL query and name=value are masked too;
        // ordinary paths and words are kept.
        let jwt = "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.SflKxwRJSMeKKF2QT4fwpMeJf36POk6yJV_adQssw5c";
        assert_eq!(
            stderr_note(
                format!("failed Bearer:{jwt} at https://x.test/cb?code=abcdefghijklmnopqrstuvwxyz1234&state=ok token=ABCDEFGHIJKLMNOPQRSTUVWXYZ0123 in ~/.codex/config.toml").as_bytes()
            ),
            "failed Bearer:<redacted>.<redacted>.<redacted> at https://x.test/cb?code=<redacted>&state=ok token=<redacted> in ~/.codex/config.toml"
        );
        // A cut never splits a character.
        assert_eq!(
            stderr_note(format!("a{}", "é".repeat(400)).as_bytes()).len(),
            299
        );
    }

    #[test]
    fn a_cli_that_exits_before_answering_leaves_its_last_stderr_line() {
        let path = crate::diagnostics::install_for_tests();
        let mut child = Command::new("/bin/sh")
            .args([
                "-c",
                "echo 'Error: failed to initialize sqlite state runtime under fixture-home' >&2",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut lines = JsonLines::try_new(
            child.stdin.take().unwrap(),
            child.stdout.take().unwrap(),
            child.stderr.take().unwrap(),
        )
        .unwrap();
        child.wait().unwrap();
        lines.next(Duration::from_secs(5)).unwrap_err();
        crate::diagnostics::flush(Duration::from_secs(5));
        let text = std::fs::read_to_string(path).unwrap();
        assert!(text.contains(
            "provider event stream closed; stderr: Error: failed to initialize sqlite state runtime under fixture-home"
        ));
    }

    fn exit_error(script: &str) -> anyhow::Error {
        let mut child = Command::new("/bin/sh")
            .args(["-c", script])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut lines = JsonLines::try_new(
            child.stdin.take().unwrap(),
            child.stdout.take().unwrap(),
            child.stderr.take().unwrap(),
        )
        .unwrap();
        child.wait().unwrap();
        lines.next(Duration::from_secs(5)).unwrap_err()
    }

    #[test]
    fn a_cli_that_exits_mid_line_lost_its_connection_like_a_clean_exit() {
        for script in ["exit 0", r#"printf '%s' '{"type":'"#] {
            let error = exit_error(script);
            assert!(
                LeadStopReason::retryable_error(&error),
                "{script}: {error:#}"
            );
            assert_eq!(
                FailureCause::of(&error),
                FailureCause::Disconnected,
                "{script}: {error:#}"
            );
        }
    }
}
