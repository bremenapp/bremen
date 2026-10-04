//! Local command execution, independent of any model/provider session.
//!
//! The trusted execution layer approves each invocation and supplies fresh
//! evidence for detached/remote writers. Commands inherit the host environment
//! and are not sandboxed. A process-group exit cannot prove external cleanup.
//! Call `poll` while active to drain both pipes; there is no idle worker thread
//! or task-duration limit. Output is a bounded, durable tail of raw bytes.
use crate::{
    store::WorkflowBoundary,
    supervisor::{self, ProcessCommand, RunningProcess},
    *,
};
use anyhow::{ensure, Context, Result};
use std::{
    io::{self, Read},
    os::fd::AsRawFd,
    process::{ChildStderr, ChildStdout},
    time::Duration,
};

const DRAIN_BYTES: usize = 64 * 1024;
const POLL_SLICE: Duration = Duration::from_millis(50);

pub struct RunningCommand {
    id: i64,
    process: RunningProcess,
    stdout: Pipe<ChildStdout>,
    stderr: Pipe<ChildStderr>,
}

fn nonblocking(fd: i32) -> Result<()> {
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    ensure!(
        flags >= 0 && unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } >= 0,
        "cannot configure command output pipe"
    );
    Ok(())
}

struct Pipe<T> {
    reader: Option<T>,
    pending: Vec<u8>,
    eof: bool,
}
impl<T: Read> Pipe<T> {
    fn new(reader: T) -> Self {
        Self {
            reader: Some(reader),
            pending: Vec::new(),
            eof: false,
        }
    }
    fn drain(&mut self, store: &mut Store, id: i64, stream: OutputStream) -> Result<()> {
        let Some(reader) = self.reader.as_mut() else {
            return Ok(());
        };
        // Keep consumed bytes in memory until their transaction commits. Retrying
        // after a storage error must not silently omit output or invent a full log.
        if self.pending.is_empty() && !self.eof {
            let mut buffer = [0u8; 8192];
            while self.pending.len() < DRAIN_BYTES {
                match reader.read(&mut buffer) {
                    Ok(0) => {
                        self.eof = true;
                        break;
                    }
                    Ok(n) => self.pending.extend_from_slice(&buffer[..n]),
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    Err(error) => return Err(error).context("cannot read command output"),
                }
            }
        }
        if !self.pending.is_empty() || self.eof {
            store.append_command_output(id, stream, &self.pending, self.eof)?;
            self.pending.clear();
        }
        if self.eof {
            self.reader.take();
        }
        Ok(())
    }
}

fn proof(id: i64, owned: bool, finished: bool, external: CommandStop) -> StopEvidence {
    let described = external.command_id == Some(id) && !external.detail.trim().is_empty();
    StopEvidence {
        provider_finished: finished,
        owned_processes_stopped: owned,
        external_writers_stopped: described && external.external_writers_stopped,
        detail: format!(
            "local command {id}: terminal={finished}, group stopped={owned}; external cleanup: {}",
            if described {
                &external.detail
            } else {
                "unconfirmed"
            }
        ),
    }
}

impl RunningCommand {
    pub fn start(
        store: &mut Store,
        task_id: i64,
        request: CommandRequest,
        permission: &CommandPermission,
    ) -> Result<Self> {
        Self::start_in_workflow(store, task_id, request, permission, None)
    }

    pub(crate) fn start_in_workflow(
        store: &mut Store,
        task_id: i64,
        request: CommandRequest,
        permission: &CommandPermission,
        boundary: Option<WorkflowBoundary>,
    ) -> Result<Self> {
        let admitted = store.admit_command(task_id, request, permission, boundary)?;
        Self::spawn_admitted(store, admitted)
    }

    pub(crate) fn start_publication(
        store: &mut Store,
        command: &PublicationCommand,
        expected: &GitDeliveryStatus,
        request: CommandRequest,
        permission: &CommandPermission,
    ) -> Result<Self> {
        let admitted = store.admit_command_for(
            expected.task_id,
            request,
            permission,
            None,
            Some((command, expected)),
        )?;
        Self::spawn_admitted(store, admitted)
    }

    fn spawn_admitted(store: &mut Store, admitted: CommandRun) -> Result<Self> {
        let id = admitted.id;
        let mut spec = ProcessCommand::new(admitted.request.program);
        spec.args = admitted.request.args.into_iter().map(Into::into).collect();
        spec.working_directory = Some(admitted.working_directory);
        if admitted.publication.is_some() {
            // Resolve the admitted worktree, not a caller's alternate index/ref.
            // Keep normal login/credential configuration for authorized transport.
            spec.env_remove
                .extend(std::env::vars_os().filter_map(|(key, _)| {
                    (key.to_string_lossy().starts_with("GIT_")
                        || key == "GH_REPO"
                        || key == "GH_HOST"
                        || key == "GH_DEBUG")
                        .then_some(key)
                }));
            for (key, value) in [
                ("GIT_TERMINAL_PROMPT", "0"),
                ("GIT_NO_REPLACE_OBJECTS", "1"),
                ("GIT_NO_LAZY_FETCH", "1"),
                ("GIT_OPTIONAL_LOCKS", "0"),
                ("GIT_ATTR_NOSYSTEM", "1"),
                ("GH_HOST", "github.com"),
                ("GH_PROMPT_DISABLED", "1"),
                ("GH_PAGER", "cat"),
            ] {
                spec.env.insert(key.into(), value.into());
            }
        }
        let mut process = RunningProcess::spawn_command(store, id, spec).with_context(|| {
            format!("command {id} did not start; inspect its record before recovery")
        })?;
        drop(process.take_stdin()); // Non-interactive commands receive EOF, never an unseen prompt.
        let stdout = process.take_stdout().context("command stdout is missing")?;
        let stderr = process.take_stderr().context("command stderr is missing")?;
        nonblocking(stdout.as_raw_fd())?;
        nonblocking(stderr.as_raw_fd())?;
        Ok(Self {
            id,
            process,
            stdout: Pipe::new(stdout),
            stderr: Pipe::new(stderr),
        })
    }

    pub fn id(&self) -> i64 {
        self.id
    }

    fn drain(&mut self, store: &mut Store, wait: Duration) -> Result<()> {
        let mut fds = [
            libc::pollfd {
                fd: self.stdout.reader.as_ref().map_or(-1, AsRawFd::as_raw_fd),
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: self.stderr.reader.as_ref().map_or(-1, AsRawFd::as_raw_fd),
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        let result = unsafe {
            libc::poll(
                fds.as_mut_ptr(),
                fds.len() as _,
                wait.min(POLL_SLICE).as_millis() as i32,
            )
        };
        if result < 0 && io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
            return Err(io::Error::last_os_error()).context("cannot poll command output");
        }
        self.stdout.drain(store, self.id, OutputStream::Stdout)?;
        self.stderr.drain(store, self.id, OutputStream::Stderr)?;
        Ok(())
    }

    /// True means the leader exited; `finish` still has to clean its group and
    /// persist evidence. A stop requested through another connection is honored.
    pub fn poll(&mut self, store: &mut Store, wait: Duration) -> Result<bool> {
        self.drain(store, wait)?;
        if store.command(self.id)?.stop_requested.is_some()
            && self.process.record().phase != ProcessPhase::GroupStopped
        {
            self.process.cleanup_command(store)?;
        }
        if self.process.record().phase == ProcessPhase::GroupStopped {
            return Ok(true);
        }
        Ok(self.process.poll(store)?.is_some())
    }

    /// Stop the owned process group and drain its final output before the host
    /// waits for evidence about detached/remote writers. Retains the OS claim and
    /// database lease; this observation is not permission to reuse the workspace.
    /// A running command must first receive a durable stop request.
    pub fn settle(&mut self, store: &mut Store) -> Result<CommandRun> {
        ensure!(
            self.poll(store, Duration::ZERO)?,
            "command is still running"
        );
        ensure!(
            self.process.cleanup_command(store)?,
            "local command processes remain active"
        );
        // A detached writer can retain a pipe. Bounded draining leaves that
        // stream incomplete until the host supplies fresh external cleanup.
        for _ in 0..8 {
            if self.stdout.reader.is_none() && self.stderr.reader.is_none() {
                break;
            }
            // EOF can trail waitpid, including when another concurrent fork
            // briefly inherited the pipe before exec. Allow readiness to arrive
            // instead of spending all bounded attempts in a tight zero-wait loop.
            self.drain(store, POLL_SLICE)?;
        }
        store.command(self.id)
    }

    fn finish_inner(&mut self, store: &mut Store, external: CommandStop) -> Result<CommandRun> {
        self.settle(store)?;
        let record = self.process.record();
        let exited = record.exit_code.is_some() || record.exit_signal.is_some();
        let outcome = if record.exit_code == Some(0) && record.exit_signal.is_none() {
            Outcome::Succeeded
        } else {
            Outcome::Failed
        };
        let stop = proof(
            self.id,
            true,
            exited && self.stdout.reader.is_none() && self.stderr.reader.is_none(),
            external,
        );
        store.finish_command(self.id, outcome, stop)
    }

    pub fn finish(mut self, store: &mut Store, external: CommandStop) -> Result<CommandRun> {
        ensure!(
            self.poll(store, Duration::ZERO)?,
            "command is still running"
        );
        self.finish_inner(store, external)
    }

    /// Cancellation is committed before signalling. On a failed commit the
    /// caller retains this handle and can retry without acknowledging a stop.
    pub fn cancel(&mut self, store: &mut Store, external: CommandStop) -> Result<CommandRun> {
        store.request_command_stop(self.id, Outcome::Cancelled)?;
        self.finish_inner(store, external)
    }
}

/// Reconcile an abandoned command without replaying it or accepting it as a
/// passing check. Retained output survives; lost pipe data stays incomplete.
pub fn recover(store: &mut Store, id: i64, external: CommandStop) -> Result<CommandRun> {
    let (_claim, owned) = supervisor::recover_command_group(store, id)?;
    let value = store.command(id)?;
    let never_executed = value
        .process
        .as_ref()
        .is_none_or(|p| p.phase == ProcessPhase::NeverExecuted);
    let stop = if never_executed {
        StopEvidence {
            provider_finished: true,
            owned_processes_stopped: true,
            external_writers_stopped: true,
            detail: "command launch never passed the exec gate".into(),
        }
    } else {
        proof(id, owned, owned, external)
    };
    store.finish_command(id, Outcome::Failed, stop)
}

#[cfg(test)]
mod tests;
