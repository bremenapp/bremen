//! User-only PTY sessions. Bytes never enter SQLite, timelines or provider input.
//! One bounded worker owns the PTY and unreaped shell independently of views.
//! The shell leads its own session with the PTY as its controlling terminal.
#[cfg(not(test))]
use crate::login_shell::login_shell;
use crate::{role_server, store, supervisor, ProcessIdentity, RoleServer, ServerRef, Store};
use anyhow::{ensure, Context, Result};
use rusqlite::{Connection, TransactionBehavior};
use serde::Serialize;
use std::collections::{HashMap, VecDeque};
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::Duration;

// Product decision: keep at most 512 KiB per opened terminal and send at most
// 64 KiB per read. Hidden terminals drain continuously; old bytes are discarded.
const OUTPUT_LIMIT: usize = 512 * 1024;
const IO_LIMIT: usize = 64 * 1024;
// A failed refresh, such as cleanup that could not stop the session yet, is
// retried at this pace; a healthy idle terminal does not wake at all.
const RETRY: Duration = Duration::from_secs(1);

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct TerminalState {
    pub id: String,
    pub running: bool,
    pub exit_code: Option<i32>,
    pub signal: Option<i32>,
    pub error: Option<String>,
}
#[derive(Debug, Serialize)]
pub struct TerminalRead {
    pub state: TerminalState,
    pub offset: u64,
    pub next_offset: u64,
    /// Sent to the page as base64 text: a JSON number array costs about four
    /// times the bytes to send and parse.
    #[serde(serialize_with = "as_base64")]
    pub bytes: Vec<u8>,
    pub truncated: bool,
}
fn as_base64<S: serde::Serializer>(bytes: &[u8], serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(&crate::base64::encode(bytes))
}

/// The request named a shell that was restarted or an output cursor past the
/// shell's output. The page rejoins the live shell instead of showing this.
#[derive(Debug)]
pub enum StaleTerminal {
    Restarted,
    Cursor,
}

impl std::fmt::Display for StaleTerminal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Restarted => "The terminal restarted. Reopen it before continuing.",
            Self::Cursor => "The terminal output cursor changed. Reopen the terminal.",
        })
    }
}

impl std::error::Error for StaleTerminal {}

// The database writer serializes registration against durable restore leases.
// These in-process guards also protect destructive Store APIs called outside
// the desktop host. They do not exclude concurrent model work in the folder.
type Workspaces = HashMap<String, PathBuf>;
static WORKSPACES: OnceLock<Mutex<Workspaces>> = OnceLock::new();
struct WorkspaceTerminal(String);
impl Drop for WorkspaceTerminal {
    fn drop(&mut self) {
        WORKSPACES
            .get_or_init(Mutex::default)
            .lock()
            .expect("Terminal workspace ownership must not be poisoned")
            .remove(&self.0);
    }
}
pub(crate) fn ensure_workspace_idle(workspace: &Path) -> Result<()> {
    let owned = WORKSPACES
        .get_or_init(Mutex::default)
        .lock()
        .expect("Terminal workspace ownership must not be poisoned");
    ensure!(
        !owned
            .values()
            .any(|path| path.starts_with(workspace) || workspace.starts_with(path)),
        "Stop the terminal before changing its workspace"
    );
    Ok(())
}

/// Conservative attribution: a shell can write without a child (builtins), so
/// all call boundaries overlapping its lifetime may contain user edits. Only
/// ownership metadata is saved; terminal input and output are never recorded.
pub(crate) fn overlaps(db: &Connection, task_id: i64, attempt_id: i64) -> Result<bool> {
    let task = store::task(db, task_id)?;
    let attempt = store::attempt(db, attempt_id)?;
    let mut query = db.prepare("SELECT json_extract(data,'$.workspace'), (SELECT min(c.at_ms) FROM events c WHERE c.kind='terminal_closed' AND json_extract(c.data,'$.id')=json_extract(o.data,'$.id')) FROM events o WHERE kind='terminal_opened' AND at_ms<=?1")?;
    let rows = query.query_map([attempt.ended_ms.unwrap_or(store::now()?)], |row| {
        Ok((
            PathBuf::from(row.get::<_, String>(0)?),
            row.get::<_, Option<i64>>(1)?,
        ))
    })?;
    for row in rows {
        let (workspace, closed) = row?;
        if (workspace.starts_with(&task.workspace) || task.workspace.starts_with(workspace))
            && closed.is_none_or(|time| time >= attempt.started_ms)
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// A new runtime never resumes a terminal. Close unmatched lifetime metadata
/// left by a previous host, preserving honest attribution for its old calls.
pub(crate) fn reconcile(store: &Store) -> Result<()> {
    let mut query = store.db.prepare("SELECT o.task_id,json_extract(o.data,'$.id') FROM events o WHERE o.kind='terminal_opened' AND NOT EXISTS(SELECT 1 FROM events c WHERE c.kind='terminal_closed' AND json_extract(c.data,'$.id')=json_extract(o.data,'$.id'))")?;
    let ids = query
        .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (task_id, id) in ids {
        let live = WORKSPACES
            .get_or_init(Mutex::default)
            .lock()
            .expect("Terminal workspace ownership must not be poisoned")
            .contains_key(&id);
        if !live {
            store::audit(
                &store.db,
                task_id,
                None,
                "terminal_closed",
                &serde_json::json!({"id": id}),
            )?;
        }
    }
    Ok(())
}

#[derive(Default)]
struct Output {
    bytes: VecDeque<u8>,
    total: u64,
}
impl Output {
    fn append(&mut self, bytes: &[u8]) {
        self.total += bytes.len() as u64;
        self.bytes.extend(bytes);
        let excess = self.bytes.len().saturating_sub(OUTPUT_LIMIT);
        self.bytes.drain(..excess);
    }
    fn read(&self, state: TerminalState, offset: u64) -> Result<TerminalRead> {
        ensure!(offset <= self.total, StaleTerminal::Cursor);
        let first = self.total - self.bytes.len() as u64;
        let start = offset.max(first);
        let bytes: Vec<_> = self
            .bytes
            .iter()
            .skip((start - first) as usize)
            .take(IO_LIMIT)
            .copied()
            .collect();
        Ok(TerminalRead {
            state,
            offset: start,
            next_offset: start + bytes.len() as u64,
            bytes,
            truncated: offset < first,
        })
    }
}

struct Session {
    state: TerminalState,
    child: Option<Child>,
    master: File,
    output: Output,
    store: Store,
    task_id: i64,
    workspace: Option<WorkspaceTerminal>,
    done: bool,
    pending_output: bool,
    shell_executable: (u64, u64),
    // The output total and state the page was last told about.
    noticed: Option<(u64, TerminalState)>,
}
impl Session {
    /// Tells the page to read when output arrived or the state changed since
    /// the last notice, so it reads on change instead of polling.
    fn announce(&mut self) {
        if self
            .noticed
            .as_ref()
            .is_some_and(|(total, state)| *total == self.output.total && *state == self.state)
        {
            return;
        }
        self.noticed = Some((self.output.total, self.state.clone()));
        self.store.change_signal().notify(&crate::changes::Change {
            kind: crate::changes::ChangeKind::Terminal,
            tasks: Some(vec![self.task_id]),
        });
    }
    fn drain(&mut self) -> Result<()> {
        let mut bytes = [0u8; 8192];
        self.pending_output = false;
        // Yield to control requests even when a command produces continuously.
        for _ in 0..32 {
            match self.master.read(&mut bytes) {
                Ok(0) => break,
                Ok(read) => {
                    self.output.append(&bytes[..read]);
                    self.pending_output = true;
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                // Darwin can report EIO once the slave end has closed.
                Err(error) if error.raw_os_error() == Some(libc::EIO) => break,
                Err(error) => return Err(error).context("Could not read terminal output"),
            }
        }
        Ok(())
    }
    fn poll(&mut self) -> Result<()> {
        self.drain()?;
        if let Some(status) = self
            .child
            .as_ref()
            .map(supervisor::peek_exit)
            .transpose()?
            .flatten()
        {
            self.state.exit_code = status.code();
            self.state.signal = status.signal();
            self.finish()?;
        } else if self.child.is_none() && self.workspace.is_some() {
            self.finish()?;
        }
        Ok(())
    }
    fn finish(&mut self) -> Result<()> {
        if let Some(mut child) = self.child.take() {
            if let Err(error) = supervisor::stop_terminal(&mut child, || self.drain()) {
                self.child = Some(child);
                return Err(error);
            }
        }
        self.state.running = false;
        self.drain()?;
        if self.workspace.is_some() {
            store::audit(
                &self.store.db,
                self.task_id,
                None,
                "terminal_closed",
                &serde_json::json!({"id": self.state.id}),
            )?;
            self.workspace = None;
        }
        self.state.error = None;
        Ok(())
    }
    fn refresh(&mut self) {
        if let Err(error) = self.poll() {
            self.state.error = Some(format!("{error:#}"));
        }
    }
    fn members(&self) -> Result<Vec<ProcessIdentity>> {
        self.child
            .as_ref()
            .map(supervisor::terminal_members)
            .transpose()
            .map(Option::unwrap_or_default)
    }
    fn has_work(&self) -> Result<bool> {
        let Some(child) = &self.child else {
            return Ok(false);
        };
        // Executable lookup is advisory: an unlinked running executable can
        // have no proc_pidpath, and unknown still asks for quit confirmation.
        let replaced = supervisor::terminal_executable(child)
            .ok()
            .map(|identity| identity.is_some_and(|identity| identity != self.shell_executable));
        // Foreground group plus every live descendant covers background jobs
        // and stopped jobs. Pure builtins in the same shell executable cannot be observed.
        // SAFETY: master owns a live PTY descriptor for this call.
        let foreground = unsafe { libc::tcgetpgrp(self.master.as_raw_fd()) };
        Ok(replaced != Some(false)
            || foreground > 0 && foreground != child.id() as i32
            || supervisor::terminal_jobs(child)?)
    }
}

fn resize(master: &File, columns: u16, rows: u16) -> Result<()> {
    ensure!(
        columns > 0 && rows > 0,
        "The terminal size must be positive"
    );
    let size = libc::winsize {
        ws_row: rows,
        ws_col: columns,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // SAFETY: size has the TIOCSWINSZ layout and the PTY descriptor is live.
    if unsafe { libc::ioctl(master.as_raw_fd(), libc::TIOCSWINSZ, &size) } != 0 {
        return Err(io::Error::last_os_error()).context("Could not resize the terminal");
    }
    Ok(())
}

// TIOCPTYGNAME from <sys/ttycom.h>: _IOC(IOC_OUT, 't', 83, 128). The libc crate
// does not export it, and Apple's ptsname returns a shared static buffer.
const TIOCPTYGNAME: libc::c_ulong = 0x4080_7453;

/// Opens a nonblocking PTY master and its slave. Both descriptors carry
/// close-on-exec from creation, so a CLI or Git process forked on another
/// thread at the same moment never inherits the user's PTY.
fn open_pty(columns: u16, rows: u16) -> Result<(File, File)> {
    // SAFETY: posix_openpt takes only flags and returns a new descriptor.
    let master = unsafe { libc::posix_openpt(libc::O_RDWR | libc::O_NOCTTY | libc::O_CLOEXEC) };
    if master == -1 {
        return Err(io::Error::last_os_error()).context("Could not open the terminal");
    }
    // SAFETY: posix_openpt returned a new descriptor that nothing else owns.
    let master = unsafe { File::from_raw_fd(master) };
    let mut name = [0 as libc::c_char; 128];
    // SAFETY: grantpt and unlockpt act on the live master. TIOCPTYGNAME
    // writes a NUL-terminated name of at most 128 bytes into name.
    if unsafe {
        libc::grantpt(master.as_raw_fd()) != 0
            || libc::unlockpt(master.as_raw_fd()) != 0
            || libc::ioctl(master.as_raw_fd(), TIOCPTYGNAME, name.as_mut_ptr()) != 0
    } {
        return Err(io::Error::last_os_error()).context("Could not open the terminal");
    }
    // SAFETY: the ioctl succeeded, so name holds a NUL-terminated path.
    let name = unsafe { std::ffi::CStr::from_ptr(name.as_ptr()) };
    // std opens every file with O_CLOEXEC. O_NOCTTY keeps the app from
    // acquiring the PTY; the shell takes it after setsid.
    let slave = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NOCTTY)
        .open(std::ffi::OsStr::from_bytes(name.to_bytes()))
        .context("Could not open the terminal")?;
    // SAFETY: the owned master descriptor accepts the O_NONBLOCK flag.
    if unsafe { libc::fcntl(master.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) } == -1 {
        return Err(io::Error::last_os_error()).context("Could not configure terminal I/O");
    }
    resize(&master, columns, rows)?;
    Ok((master, slave))
}

/// The worker's only wait. An idle shell costs no wakeups: the kernel reports
/// PTY output, shell exit and queued jobs. Darwin poll(2) does not support
/// devices such as a PTY master, and a kqueue is close-on-exec from creation.
struct Events(OwnedFd);
const WAKE: usize = 0;
impl Events {
    fn try_new(master: &File) -> Result<Self> {
        // SAFETY: kqueue takes no arguments and returns a new descriptor.
        let queue = unsafe { libc::kqueue() };
        if queue == -1 {
            return Err(io::Error::last_os_error()).context("Could not watch the terminal");
        }
        // SAFETY: kqueue returned a new descriptor that nothing else owns.
        let events = Self(unsafe { OwnedFd::from_raw_fd(queue) });
        // EV_CLEAR reports each change once, so an end of file after the
        // shell closes its output does not repeat while the shell runs.
        events
            .change(
                master.as_raw_fd() as usize,
                libc::EVFILT_READ,
                libc::EV_ADD | libc::EV_CLEAR,
                0,
            )
            .and_then(|()| events.change(WAKE, libc::EVFILT_USER, libc::EV_ADD | libc::EV_CLEAR, 0))
            .context("Could not watch the terminal")?;
        Ok(events)
    }
    fn watch_exit(&self, pid: u32) -> Result<()> {
        match self.change(
            pid as usize,
            libc::EVFILT_PROC,
            libc::EV_ADD | libc::EV_ONESHOT,
            libc::NOTE_EXIT,
        ) {
            Err(error) if error.raw_os_error() != Some(libc::ESRCH) => {
                Err(error).context("Could not watch the terminal shell")
            }
            _ => Ok(()),
        }
    }
    fn wake(&self) -> Result<()> {
        self.change(WAKE, libc::EVFILT_USER, 0, libc::NOTE_TRIGGER)
            .context("Could not wake the terminal worker")
    }
    fn change(&self, ident: usize, filter: i16, flags: u16, fflags: u32) -> io::Result<()> {
        let change = libc::kevent {
            ident,
            filter,
            flags,
            fflags,
            data: 0,
            udata: std::ptr::null_mut(),
        };
        // SAFETY: one initialized change is read and no events are written.
        let changed = unsafe {
            libc::kevent(
                self.0.as_raw_fd(),
                &change,
                1,
                std::ptr::null_mut(),
                0,
                std::ptr::null(),
            )
        };
        if changed == -1 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
    fn wait(&self, timeout: Option<Duration>) {
        let timeout = timeout.map(|timeout| libc::timespec {
            tv_sec: timeout.as_secs() as libc::time_t,
            tv_nsec: timeout.subsec_nanos().into(),
        });
        // SAFETY: kevent is plain data; the zeroed value is only written to.
        let mut event: libc::kevent = unsafe { std::mem::zeroed() };
        // SAFETY: no changes are read, at most one event is written, and the
        // timeout is null or a live timespec.
        let waited = unsafe {
            libc::kevent(
                self.0.as_raw_fd(),
                std::ptr::null(),
                0,
                &mut event,
                1,
                timeout
                    .as_ref()
                    .map_or(std::ptr::null(), std::ptr::from_ref),
            )
        };
        if waited == -1 {
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                // Never spin: degrade to a slow refresh if the queue breaks.
                crate::diagnostic!("terminal", "terminal wait failed: {error}");
                thread::sleep(RETRY);
            }
        }
    }
}

type Job = Box<dyn FnOnce(&mut Session) + Send>;
pub(crate) struct Terminal {
    pub(crate) id: String,
    // Fields drop in order: the worker sees the closed inbox when woken.
    jobs: mpsc::SyncSender<Job>,
    wake: Wake,
    worker: Option<JoinHandle<()>>,
}
/// Wakes the worker once more when the terminal handle drops, so a worker
/// left running by a failed close observes the closed inbox and cleans up.
struct Wake(Arc<Events>);
impl Drop for Wake {
    fn drop(&mut self) {
        let _ = self.0.wake();
    }
}
impl Terminal {
    pub(crate) fn spawn(store: &mut Store, task_id: i64, columns: u16, rows: u16) -> Result<Self> {
        #[cfg(not(test))]
        let (shell, args): (PathBuf, &[&str]) = (login_shell(), &["-l"]);
        // Unit tests exercise the same PTY path without user startup files.
        #[cfg(test)]
        let (shell, args): (PathBuf, &[&str]) = (PathBuf::from("/bin/zsh"), &["-f", "-i"]);
        Self::spawn_shell(store, task_id, columns, rows, &shell, args)
    }
    pub(crate) fn spawn_shell(
        store: &mut Store,
        task_id: i64,
        columns: u16,
        rows: u16,
        shell: &Path,
        args: &[&str],
    ) -> Result<Self> {
        ensure!(
            columns > 0 && rows > 0,
            "The terminal size must be positive"
        );
        let shell_metadata = std::fs::metadata(shell)?;
        let shell_executable = (shell_metadata.dev(), shell_metadata.ino());
        let id = crate::identity::fresh()?;
        let worker_store = Store::open(&store.path)?;
        let tx = store
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let task = store::task(&tx, task_id)?;
        ensure!(
            std::fs::metadata(&task.workspace)?.is_dir(),
            "The task workspace no longer exists"
        );
        ensure!(
            task.workspace.canonicalize()? == task.workspace,
            "The workspace identity changed"
        );
        let archived: bool = tx.query_row(
            "SELECT coalesce((SELECT archived FROM task_details WHERE task_id=?1),0)",
            [task_id],
            |row| row.get(0),
        )?;
        ensure!(
            !archived,
            "Restore the task from Archive before opening its terminal"
        );
        crate::trash::ensure_workspace_available(&tx, &task.workspace)?;
        crate::git_workspace::validate_managed(&tx, &task.workspace)?;
        crate::git_workspace::ensure_no_workspace_restore(&tx, &task.workspace, None)?;
        let (master, slave) = open_pty(columns, rows)?;
        let mut command = Command::new(shell);
        command
            .args(args)
            .current_dir(&task.workspace)
            .env("SHELL", shell)
            .env("TERM", "xterm-256color")
            .env("COLORTERM", "truecolor")
            .envs(crate::login_shell::character_locale())
            .stdin(Stdio::from(slave.try_clone()?))
            .stdout(Stdio::from(slave.try_clone()?))
            .stderr(Stdio::from(slave));
        // SAFETY: the closure calls only async-signal-safe system calls after
        // fork. Stdio has already installed the PTY slave at fd 0 before it runs.
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() == -1 || libc::ioctl(0, libc::TIOCSCTTY.into(), 0) == -1 {
                    return Err(io::Error::last_os_error());
                }
                for signal in [
                    libc::SIGINT,
                    libc::SIGQUIT,
                    libc::SIGTERM,
                    libc::SIGHUP,
                    libc::SIGPIPE,
                    libc::SIGTSTP,
                    libc::SIGTTIN,
                    libc::SIGTTOU,
                ] {
                    libc::signal(signal, libc::SIG_DFL);
                }
                Ok(())
            });
        }
        // Reserve before spawn while the writer excludes restore admission.
        WORKSPACES
            .get_or_init(Mutex::default)
            .lock()
            .expect("Terminal workspace ownership must not be poisoned")
            .insert(id.clone(), task.workspace.clone());
        let workspace = WorkspaceTerminal(id.clone());
        store::audit(
            &tx,
            task_id,
            None,
            "terminal_opened",
            &serde_json::json!({"id": id, "workspace": task.workspace}),
        )?;
        let child = command.spawn().context("Could not start the login shell")?;
        let mut session = Session {
            state: TerminalState {
                id: id.clone(),
                running: true,
                exit_code: None,
                signal: None,
                error: None,
            },
            child: Some(child),
            master,
            output: Output::default(),
            store: worker_store,
            task_id,
            workspace: Some(workspace),
            done: false,
            pending_output: false,
            shell_executable,
            noticed: None,
        };
        // If metadata publication fails, Session::drop still stops the child.
        tx.commit()?;
        let events = Arc::new(Events::try_new(&session.master)?);
        if let Some(child) = &session.child {
            // A shell that already exited is found by the first refresh.
            events.watch_exit(child.id())?;
        }
        let (jobs, inbox) = mpsc::sync_channel::<Job>(8);
        let worker_events = events.clone();
        let worker = thread::Builder::new()
            .name(format!("terminal-{task_id}"))
            .spawn(move || loop {
                session.refresh();
                session.announce();
                match inbox.try_recv() {
                    Ok(job) => job(&mut session),
                    Err(mpsc::TryRecvError::Disconnected) => break,
                    // Readable bursts continue without a wait, while every
                    // bounded burst yields to a queued input/resize/close
                    // request. Otherwise sleep until output, exit, a job or a retry.
                    Err(mpsc::TryRecvError::Empty) if session.pending_output => (),
                    Err(mpsc::TryRecvError::Empty) => {
                        worker_events.wait(session.state.error.is_some().then_some(RETRY))
                    }
                }
                if session.done {
                    break;
                }
            })?;
        Ok(Self {
            id,
            jobs,
            wake: Wake(events),
            worker: Some(worker),
        })
    }
    fn call<T: Send + 'static>(
        &self,
        action: impl FnOnce(&mut Session) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let (reply, result) = mpsc::sync_channel(1);
        self.jobs
            .send(Box::new(move |session| {
                let _ = reply.send(action(session));
            }))
            .map_err(|_| anyhow::anyhow!("The terminal worker stopped"))?;
        self.wake.0.wake()?;
        result.recv().context("The terminal worker stopped")?
    }
    pub(crate) fn state(&self) -> Result<TerminalState> {
        self.call(|s| {
            s.refresh();
            Ok(s.state.clone())
        })
    }
    pub(crate) fn read(&self, offset: u64) -> Result<TerminalRead> {
        self.call(move |s| {
            s.refresh();
            s.output.read(s.state.clone(), offset)
        })
    }
    pub(crate) fn write(&self, bytes: Vec<u8>) -> Result<usize> {
        ensure!(bytes.len() <= IO_LIMIT, "Terminal input exceeds 64 KiB");
        self.call(move |s| {
            s.poll()?;
            ensure!(
                s.state.running,
                "The terminal shell exited. Restart it to continue."
            );
            match s.master.write(&bytes) {
                Ok(written) => Ok(written),
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                    ) =>
                {
                    Ok(0)
                }
                Err(error) => Err(error).context("Could not write terminal input"),
            }
        })
    }
    pub(crate) fn resize(&self, columns: u16, rows: u16) -> Result<TerminalState> {
        self.call(move |s| {
            resize(&s.master, columns, rows)?;
            Ok(s.state.clone())
        })
    }
    pub(crate) fn has_work(&self) -> Result<bool> {
        self.call(|s| {
            s.poll()?;
            s.has_work()
        })
    }
    pub(crate) fn servers(&self) -> Result<Vec<RoleServer>> {
        self.call(|s| {
            let mut result = Vec::new();
            for process in s.members()? {
                let endpoints = role_server::listeners(process.pid)?;
                if !endpoints.is_empty() {
                    result.push(RoleServer {
                        reference: ServerRef {
                            attempt_id: None,
                            terminal_id: Some(s.state.id.clone()),
                            process,
                        },
                        role: None,
                        owner: crate::ServerOwner::Terminal,
                        endpoints,
                    });
                }
            }
            Ok(result)
        })
    }
    pub(crate) fn stop_server(&self, process: ProcessIdentity) -> Result<()> {
        self.call(move |s| {
            ensure!(
                s.members()?.contains(&process) && !role_server::listeners(process.pid)?.is_empty(),
                "This server is no longer running"
            );
            supervisor::stop_member(&process)
        })
    }
    pub(crate) fn close(&mut self) -> Result<()> {
        if self.worker.is_none() {
            return Ok(());
        }
        self.call(|s| {
            s.finish()?;
            s.done = true;
            Ok(())
        })?;
        self.worker
            .take()
            .context("The terminal worker stopped")?
            .join()
            .map_err(|_| anyhow::anyhow!("The terminal worker exited unexpectedly"))?;
        Ok(())
    }
}
impl Drop for Terminal {
    fn drop(&mut self) {
        let _ = self.close();
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        // Explicit close reports failure and retains the reachable owner. This
        // fallback also runs on a worker panic; no terminal bytes are logged.
        if let Err(error) = self.finish() {
            crate::diagnostic!("terminal", "terminal cleanup failed: {error:#}");
            if let Some(mut child) = self.child.take() {
                let guard = self.workspace.take();
                thread::spawn(move || {
                    let _guard = guard;
                    // The session and its PTY master are gone, so no output waits.
                    while supervisor::stop_terminal(&mut child, || Ok(())).is_err() {
                        thread::sleep(Duration::from_secs(1));
                    }
                });
            }
        }
    }
}

#[cfg(test)]
mod tests;
