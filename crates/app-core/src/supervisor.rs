//! macOS ownership and bounded cleanup for local process groups.
//!
//! Processes that leave the owned group, existing daemons and remote work
//! remain outside this boundary. This is not a sandbox. PID/start-time
//! checks reduce accidental signalling after PID reuse; macOS has no pidfd here,
//! so recovered-process lookup and signalling are not one atomic kernel operation.
use crate::{
    Outcome, ProcessIdentity, ProcessOwner, ProcessPhase, ProcessRecord, StopEvidence, Store,
    TaskState,
};
use anyhow::{bail, ensure, Context, Result};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::mem::{self, MaybeUninit};
use std::net::Shutdown;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::os::unix::net::UnixStream;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::PathBuf;
use std::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command, ExitStatus, Stdio};
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::{Duration, Instant};

const START_WAIT: Duration = Duration::from_secs(5);
pub(crate) const TERM_WAIT: Duration = Duration::from_secs(2);
pub(crate) const KILL_WAIT: Duration = Duration::from_secs(2);
const STOP_POLL: Duration = Duration::from_millis(20);

/// Waits between checks for a stop: 1 ms first, doubling up to `STOP_POLL`.
/// A signalled process usually exits within a millisecond, so a fixed
/// `STOP_POLL` made every stop take at least that long.
struct StopPoll(Duration);
impl StopPoll {
    fn new() -> Self {
        Self(Duration::from_millis(1))
    }
    fn sleep(&mut self) {
        thread::sleep(self.0);
        self.0 = (self.0 * 2).min(STOP_POLL);
    }
}

fn owner_label(ProcessOwner { attempt_id }: ProcessOwner) -> String {
    format!("attempt {attempt_id}")
}
fn signal_name(signal: i32) -> &'static str {
    match signal {
        libc::SIGTERM => "SIGTERM",
        libc::SIGKILL => "SIGKILL",
        libc::SIGINT => "SIGINT",
        libc::SIGCONT => "SIGCONT",
        _ => "signal",
    }
}

/// Constructed by trusted execution code, not deserialized from a model response.
/// The supervisor owns cwd, stdio and pre-exec setup. No shell is added implicitly.
#[derive(Clone, Debug)]
pub struct ProcessCommand {
    pub program: PathBuf,
    pub args: Vec<OsString>,
    pub env: BTreeMap<OsString, OsString>,
    pub env_remove: Vec<OsString>,
}
impl ProcessCommand {
    #[must_use]
    pub fn new(program: PathBuf) -> Self {
        Self {
            program,
            args: Vec::new(),
            env: BTreeMap::new(),
            env_remove: Vec::new(),
        }
    }
}

/// Fresh adapter evidence for the SAME attempt, including provider queues and
/// detached/remote writers. Default is unknown, never inferred from exit code 0.
#[derive(Clone, Debug, Default)]
pub struct ProviderStop {
    pub scope: crate::StopScope,
    pub attempt_id: Option<i64>,
    pub provider_finished: bool,
    pub external_writers_stopped: bool,
    pub detail: String,
    pub confirmed_by: Option<crate::StopConfirmer>,
}

pub(crate) struct Claim {
    _file: Arc<ClaimFile>,
}
struct ClaimFile {
    file: File,
    owner_pid: u32,
}
impl Drop for ClaimFile {
    fn drop(&mut self) {
        // An unrelated fork may retain this descriptor until exec. Explicitly
        // unlock after the final supervisor/startup-worker owner releases it.
        // Host death skips Drop, preserving ownership for an unreaped child.
        if std::process::id() == self.owner_pid {
            // SAFETY: the File owns a live descriptor for this call. flock has no
            // pointer arguments; std does not expose the required nonblocking advisory lock.
            unsafe { libc::flock(self.file.as_raw_fd(), libc::LOCK_UN) };
        }
    }
}
fn try_lock(file: &File) -> bool {
    // SAFETY: the File owns a live descriptor for this call. flock has no
    // pointer arguments; std does not expose the required nonblocking advisory lock.
    unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) == 0 }
}

impl Claim {
    fn directory(store: &Store) -> PathBuf {
        store.path.with_extension("process-locks")
    }

    /// Remove the lock files of calls whose records were purged. A call needs
    /// its record to take a claim, so no supervisor can open these files
    /// again; a file someone still locks is left in place.
    pub(crate) fn forget(store: &Store, attempt_ids: &[i64]) {
        let dir = Self::directory(store);
        for id in attempt_ids {
            let path = dir.join(format!("{id}.lock"));
            let Ok(file) = OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW)
                .open(&path)
            else {
                continue;
            };
            if !try_lock(&file) {
                continue;
            }
            if let Err(error) = fs::remove_file(&path) {
                crate::diagnostic!("trash", "process lock {id} stays: {error}");
            }
        }
    }

    fn acquire(store: &Store, attempt_id: i64) -> Result<Self> {
        let dir = Self::directory(store);
        let task_id = store.attempt(attempt_id)?.task_id;
        let name = format!("{attempt_id}.lock");
        let workspace = store.task(task_id)?.workspace;
        fs::create_dir_all(&dir)?;
        ensure!(
            !dir.canonicalize()?.starts_with(&workspace),
            "process locks must be outside workspace"
        );
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(dir.join(name))?;
        // Never unlink a live call's lock file: replacing the inode would
        // allow two owners. Only a purge removes it, with the call's record.
        if !try_lock(&file) {
            bail!("process is owned by another active supervisor");
        }
        Ok(Self {
            _file: Arc::new(ClaimFile {
                file,
                owner_pid: std::process::id(),
            }),
        })
    }
}

#[derive(Clone)]
struct Observed {
    identity: ProcessIdentity,
    parent: i32,
    pgid: i32,
    zombie: bool,
}
fn observe(pid: i32) -> Result<Option<Observed>> {
    ensure!(pid > 1, "invalid process identity");
    #[cfg(test)]
    tests::check_observation(pid)?;
    let mut info = MaybeUninit::<libc::proc_bsdinfo>::zeroed();
    // Apple's proc_info.h defines PROC_PIDTBSDINFO and the start-time fields.
    // Nonzero arg also looks up unreaped zombies. They remain in proc_listpids;
    // omitting them would turn a stable exited process into missing evidence.
    // SAFETY: info has exactly the size and alignment requested for
    // PROC_PIDTBSDINFO and stays writable for the call. std has no process identity API.
    let len = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTBSDINFO,
            1,
            info.as_mut_ptr().cast(),
            mem::size_of::<libc::proc_bsdinfo>() as i32,
        )
    };
    if len == 0 {
        let error = io::Error::last_os_error();
        match error.raw_os_error() {
            Some(libc::ESRCH) => return Ok(None),
            Some(libc::EPERM) => return observe_record(pid),
            _ => {}
        }
        return Err(error)
            .with_context(|| format!("cannot inspect process identity for PID {pid}"));
    }
    ensure!(
        len as usize == mem::size_of::<libc::proc_bsdinfo>(),
        "incomplete process observation"
    );
    // SAFETY: proc_pidinfo reported that it wrote the full proc_bsdinfo value.
    let info = unsafe { info.assume_init() };
    Ok(Some(Observed {
        identity: ProcessIdentity {
            pid,
            started_seconds: info.pbi_start_tvsec,
            started_microseconds: info.pbi_start_tvusec,
        },
        parent: info.pbi_ppid as i32,
        pgid: info.pbi_pgid as i32,
        zombie: info.pbi_status == libc::SZOMB,
    }))
}
#[repr(C)]
#[derive(Default)]
struct ProcessRecordC {
    started_seconds: std::ffi::c_long,
    started_microseconds: std::ffi::c_long,
    parent: i32,
    pgid: i32,
    zombie: i32,
}
unsafe extern "C" {
    fn bremen_process(pid: i32, out: *mut ProcessRecordC) -> i32;
}
/// The same observation through sysctl, for a member libproc refuses to
/// describe, such as a setuid `ps`, `top` or `sudo` the user's own run started.
fn observe_record(pid: i32) -> Result<Option<Observed>> {
    let mut record = ProcessRecordC::default();
    // SAFETY: record is a writable C-layout value for the duration of the call.
    let result = unsafe { bremen_process(pid, &mut record) };
    if result == -libc::ESRCH {
        return Ok(None);
    }
    if result < 0 {
        return Err(io::Error::from_raw_os_error(-result))
            .with_context(|| format!("cannot inspect process identity for PID {pid}"));
    }
    Ok(Some(Observed {
        identity: ProcessIdentity {
            pid,
            started_seconds: record.started_seconds.try_into()?,
            started_microseconds: record.started_microseconds.try_into()?,
        },
        parent: record.parent,
        pgid: record.pgid,
        zombie: record.zombie != 0,
    }))
}
fn group_pids(pgid: i32) -> Result<Vec<i32>> {
    ensure!(pgid > 1, "invalid process group");
    // PROC_PGRP_ONLY=2 from Apple's public proc_info.h. Grow until the kernel
    // returns spare capacity; a truncated enumeration is not termination proof.
    list_pids(2, pgid as u32)
}
fn list_pids(kind: u32, value: u32) -> Result<Vec<i32>> {
    let mut capacity = 64usize;
    loop {
        let mut pids = vec![0i32; capacity];
        // libproc maps syscall failure to 0, also the empty-list result.
        // SAFETY: pids is a live writable array, and its byte length is passed
        // to libproc. __error returns this thread's errno slot.
        let bytes = unsafe {
            *libc::__error() = 0;
            libc::proc_listpids(
                kind,
                value,
                pids.as_mut_ptr().cast(),
                (pids.len() * mem::size_of::<i32>()) as i32,
            )
        };
        // SAFETY: __error returns a valid pointer to this thread's errno slot.
        let errno = unsafe { *libc::__error() };
        if bytes == 0 && errno != 0 && errno != libc::ESRCH {
            return Err(io::Error::from_raw_os_error(errno))
                .context("cannot enumerate process group");
        }
        ensure!(
            bytes >= 0 && (bytes as usize).is_multiple_of(mem::size_of::<i32>()),
            "cannot enumerate process group"
        );
        if bytes as usize == pids.len() * mem::size_of::<i32>() {
            capacity = capacity
                .checked_mul(2)
                .context("process group size overflow")?;
            ensure!(
                capacity * mem::size_of::<i32>() <= i32::MAX as usize,
                "process group is too large"
            );
            continue;
        }
        pids.truncate(bytes as usize / mem::size_of::<i32>());
        pids.retain(|pid| *pid > 1);
        #[cfg(test)]
        if kind == 2 {
            tests::after_group_snapshot();
        }
        return Ok(pids);
    }
}

/// Confirm that an unreaped utility child and its owned process group stopped.
/// The caller must retain the child until this succeeds, then reap it.
pub fn utility_group_stopped(child: &Child) -> Result<bool> {
    if peek_exit(child)?.is_none() {
        return Ok(false);
    }
    let pgid = child.id() as i32;
    // The terminal child is still unreaped, so its PID cannot be reused.
    group_stopped(pgid, &group(pgid)?, Some(pgid))
}

/// Stop an owned utility group and reap its leader only after termination is
/// confirmed. On failure the caller retains the child and its ownership anchor.
pub fn stop_utility_child(child: &mut Child) -> Result<()> {
    if !utility_group_stopped(child)? {
        // SAFETY: kill takes no pointers. The unreaped child or verified process
        // identity still anchors this owned process group; std only signals one child.
        let result = unsafe { libc::kill(-(child.id() as i32), libc::SIGKILL) };
        if result != 0 {
            let error = io::Error::last_os_error();
            // XNU can deny the signal as the last live group member exits.
            if error.raw_os_error() != Some(libc::ESRCH) && !utility_group_stopped(child)? {
                return Err(error).context("Could not stop the CLI process");
            }
        }
        let deadline = Instant::now() + KILL_WAIT;
        let mut poll = StopPoll::new();
        while !utility_group_stopped(child)? {
            ensure!(
                Instant::now() < deadline,
                "Could not confirm CLI process group termination"
            );
            poll.sleep();
        }
    }
    child.wait().context("Could not reap the CLI process")?;
    Ok(())
}

fn group(pgid: i32) -> Result<Vec<Observed>> {
    let mut result = Vec::new();
    for pid in group_pids(pgid)? {
        // A snapshot member can call setpgid (as Command::process_group does
        // after fork) or exit and lose its PID before inspection. It is then no
        // longer in this group; failing here blocked a delegated check.sh run
        // and kept its lease after its processes were gone (2026-10-22).
        if let Some(value) = observe(pid)?.filter(|value| value.pgid == pgid) {
            result.push(value);
        }
    }
    Ok(result)
}

/// A PTY shell owns a session, including the separate groups made by job
/// control. Keep the original child unreaped until every session member stops:
/// its allocated PID anchors the session ID against reuse. A process that calls
/// setsid leaves this ownership boundary, just as a detached CLI child does.
pub(crate) fn terminal_members(child: &Child) -> Result<Vec<ProcessIdentity>> {
    Ok(session_members(child)?
        .into_iter()
        .map(|member| member.identity)
        .collect())
}

/// Whether the shell has work of its own: a live descendant of the shell.
/// Helpers that detach from the shell but keep its session (a prompt's git
/// status daemon is reparented to launchd) are not the user's jobs; they stop
/// with the session on cleanup without asking.
pub(crate) fn terminal_jobs(child: &Child) -> Result<bool> {
    let shell = child.id() as i32;
    let members = session_members(child)?;
    let parents: std::collections::HashMap<i32, i32> = members
        .iter()
        .map(|member| (member.identity.pid, member.parent))
        .collect();
    Ok(members.iter().any(|member| {
        let mut pid = member.identity.pid;
        // Each step moves to a recorded parent; the bound rejects a PID cycle.
        for _ in 0..=members.len() {
            if pid == shell {
                return member.identity.pid != shell;
            }
            match parents.get(&pid) {
                Some(&parent) => pid = parent,
                None => return false,
            }
        }
        false
    }))
}

fn session_members(child: &Child) -> Result<Vec<Observed>> {
    peek_exit(child)?;
    let session = child.id() as i32;
    let mut members = Vec::new();
    for pid in list_pids(1, 0)? {
        // SAFETY: getsid takes a PID and retains no memory. The child's PID is
        // still allocated, so this session ID cannot belong to a new session.
        if unsafe { libc::getsid(pid) } != session {
            continue;
        }
        let Some(before) = observe(pid)? else {
            continue;
        };
        // SAFETY: getsid takes only a PID. Rechecking between identity
        // observations prevents classifying a reused PID from another session.
        let still_owned = unsafe { libc::getsid(pid) } == session;
        if !before.zombie
            && still_owned
            && observe(pid)?.is_some_and(|after| after.identity == before.identity)
        {
            members.push(before);
        }
    }
    Ok(members)
}

/// The configured shell's executable can be replaced by exec without changing
/// PID or job-control group. Compare filesystem identities so hardlink aliases
/// of the same executable do not look like a replacement.
pub(crate) fn terminal_executable(child: &Child) -> Result<Option<(u64, u64)>> {
    if peek_exit(child)?.is_some() {
        return Ok(None);
    }
    let path = survivors::executable(child.id() as i32)
        .context("Could not inspect the terminal executable")?;
    let metadata = fs::metadata(path).context("Could not identify the terminal executable")?;
    Ok(Some((metadata.dev(), metadata.ino())))
}

#[cfg(test)]
pub(crate) fn terminal_test_alive(pid: i32) -> Result<bool> {
    Ok(observe(pid)?.is_some_and(|p| !p.zombie))
}

/// `drain` keeps reading the PTY while the session stops: an exiting process
/// waits until its pending terminal output is read, so an unread master would
/// leave the shell exiting past every deadline.
pub(crate) fn stop_terminal(
    child: &mut Child,
    mut drain: impl FnMut() -> Result<()>,
) -> Result<()> {
    // getsid stops reporting a member once it begins exiting, while its files
    // and ports stay open until it becomes a zombie. Wait for every member
    // ever seen, as group cleanup does, so a restart finds its port free.
    let mut seen: Vec<ProcessIdentity> = Vec::new();
    // Interactive shells commonly ignore SIGTERM while awaiting input. HUP is
    // the terminal's normal hangup signal; give it a short graceful first pass.
    for (signal, wait) in [
        (libc::SIGHUP, Duration::from_millis(200)),
        (libc::SIGTERM, TERM_WAIT),
        (libc::SIGKILL, KILL_WAIT),
    ] {
        let deadline = Instant::now() + wait;
        loop {
            drain()?;
            let members = terminal_members(child)?;
            for member in &members {
                if !seen.contains(member) {
                    seen.push(member.clone());
                }
            }
            if members.is_empty() && peek_exit(child)?.is_some() && all_exited(&seen)? {
                // A second enumeration rejects a fork that raced the first.
                if terminal_members(child)?.is_empty() {
                    child.wait().context("Could not reap the terminal shell")?;
                    return Ok(());
                }
            }
            for identity in members {
                // Recheck start time and session immediately before signalling.
                // macOS has no pidfd: inspection and kill are not atomic.
                if observe(identity.pid)?.is_some_and(|p| p.identity == identity && !p.zombie)
                    // SAFETY: getsid takes only a PID and retains no memory.
                    && unsafe { libc::getsid(identity.pid) } == child.id() as i32
                {
                    // SAFETY: kill has no pointer arguments; the same process
                    // identity and owned session were checked immediately above.
                    if unsafe { libc::kill(identity.pid, signal) } != 0 {
                        let error = io::Error::last_os_error();
                        if error.raw_os_error() != Some(libc::ESRCH) {
                            return Err(error).context("Could not stop a terminal process");
                        }
                    }
                    // Wake stopped jobs so their termination is observable.
                    if signal == libc::SIGTERM {
                        // SAFETY: the identity is rechecked before this signal too.
                        if observe(identity.pid)?.is_some_and(|p| p.identity == identity) {
                            // SAFETY: kill takes no pointers; this process's
                            // original start identity was just checked.
                            unsafe { libc::kill(identity.pid, libc::SIGCONT) };
                        }
                    }
                }
            }
            if Instant::now() >= deadline {
                break;
            }
            // Each pass signals the members again, so it keeps the fixed interval.
            thread::sleep(STOP_POLL);
        }
    }
    bail!("Could not confirm that the terminal processes stopped")
}

/// Whether each process is gone, replaced, or an unreaped zombie.
fn all_exited(identities: &[ProcessIdentity]) -> Result<bool> {
    for identity in identities {
        if observe(identity.pid)?.is_some_and(|p| p.identity == *identity && !p.zombie) {
            return Ok(false);
        }
    }
    Ok(true)
}
fn group_stopped(pgid: i32, observed: &[Observed], pinned_terminal: Option<i32>) -> Result<bool> {
    if observed.iter().any(|p| !p.zombie) {
        return Ok(false);
    }
    // An enumerated parent can fork and exit before we inspect its PID. Take
    // another raw snapshot AFTER observing termination. Every PID it contains
    // must already have been a zombie; newly seen or disappearing PIDs require
    // another cleanup pass, not another enumerate-then-inspect success test.
    for pid in group_pids(pgid)? {
        // waitid(WNOWAIT) already proved this exact original child exited and
        // keeps its PID allocated, even when libproc omits its zombie record.
        if pinned_terminal == Some(pid) {
            continue;
        }
        let Some(previous) = observed.iter().find(|p| p.identity.pid == pid) else {
            return Ok(false);
        };
        if !observe(pid)?
            .is_some_and(|p| p.identity == previous.identity && p.pgid == pgid && p.zombie)
        {
            return Ok(false);
        }
    }
    Ok(true)
}
/// The record's group as the kernel reports it now. Writes nothing.
fn observe_group(record: &ProcessRecord, child: Option<&Child>) -> Result<Vec<Observed>> {
    // libproc may omit an exited leader, even while waitid(WNOWAIT) proves it
    // is our unreaped child. The original runtime can still pin that PID; a
    // restarted runtime cannot and must use a persisted live member instead.
    let pinned = if let Some(child) = child {
        peek_exit(child)?;
        true
    } else {
        false
    };
    let leader = record
        .leader
        .as_ref()
        .context("process identity was never registered")?;
    let current = observe(leader.pid)?;
    if let Some(current) = &current {
        ensure!(
            current.identity == *leader && current.pgid == leader.pid,
            "leader PID was reused or changed group; refusing cleanup"
        );
    }
    let mut members = group(leader.pid)?;
    if let Some(current) = &current {
        if !members.iter().any(|p| p.identity == current.identity) {
            members.push(current.clone());
        }
    }
    ensure!(
        pinned
            || current.is_some()
            || members.is_empty()
            || members
                .iter()
                .any(|p| p.identity == *leader || record.members.contains(&p.identity)),
        "process group ownership cannot be established"
    );
    Ok(members)
}

/// Observe the group and keep its members in the record. Only the run's own
/// supervisor, or a recovery that holds its claim, saves the record.
fn refresh(
    store: &mut Store,
    record: &mut ProcessRecord,
    child: Option<&Child>,
) -> Result<Vec<Observed>> {
    let members = observe_group(record, child)?;
    let mut identities: Vec<_> = members.iter().map(|p| p.identity.clone()).collect();
    identities.sort_by_key(|p| (p.pid, p.started_seconds, p.started_microseconds));
    if record.members != identities {
        record.members = identities;
        store.save_process(record)?;
    }
    Ok(members)
}
fn signal_group(record: &ProcessRecord, signal: i32, child: Option<&Child>) -> Result<()> {
    let leader = record.leader.as_ref().context("missing group identity")?;
    // Recheck an observed member immediately before signalling. If all vanished,
    // let the caller obtain a new empty-group observation instead of signalling.
    let anchored = record
        .members
        .iter()
        .chain(std::iter::once(leader))
        .try_fold(false, |found, identity| -> Result<bool> {
            Ok(found
                || observe(identity.pid)?
                    .is_some_and(|p| p.identity == *identity && p.pgid == leader.pid && !p.zombie))
        })?;
    if !anchored {
        return Ok(());
    }
    // SAFETY: kill takes no pointers. The unreaped child or verified process
    // identity still anchors this owned process group; std only signals one child.
    if unsafe { libc::kill(-leader.pid, signal) } != 0 {
        report_signal_error(record, signal, child, io::Error::last_os_error())?;
    } else {
        crate::diagnostic!(
            "process",
            "{} {} sent to group {}",
            owner_label(record.owner),
            signal_name(signal),
            leader.pid
        );
    }
    Ok(())
}

fn report_signal_error(
    record: &ProcessRecord,
    signal: i32,
    child: Option<&Child>,
    error: io::Error,
) -> Result<()> {
    let leader = record.leader.as_ref().context("missing group identity")?;
    let result = signal_error(leader, child, error);
    match &result {
        Ok(()) => crate::diagnostic!(
            "process",
            "{} group {} already stopped before {}",
            owner_label(record.owner),
            leader.pid,
            signal_name(signal)
        ),
        Err(error) => crate::diagnostic!(
            "process",
            "{} {} not delivered to group {}: {error}",
            owner_label(record.owner),
            signal_name(signal),
            leader.pid
        ),
    }
    result
}

/// End runs' process groups without saving anything, for a quit that could
/// not save their stops: TERM to every group, then KILL to what is left. This
/// skips "persist before cancel" on purpose: the records stay live, and the
/// next launch reconciles them as after a crash. Each signal goes only while a
/// member still matches the saved identity.
pub(crate) fn end_groups(records: &[ProcessRecord]) -> Result<()> {
    let ended = |record: &ProcessRecord| -> Result<bool> {
        Ok(observe_group(record, None)?.iter().all(|p| p.zombie))
    };
    let mut left = records.to_vec();
    for (signal, wait) in [(libc::SIGTERM, TERM_WAIT), (libc::SIGKILL, KILL_WAIT)] {
        left.retain(|r| !ended(r).unwrap_or(false));
        for record in &left {
            signal_group(record, signal, None)?;
        }
        let deadline = Instant::now() + wait;
        let mut poll = StopPoll::new();
        while !left.is_empty() && Instant::now() < deadline {
            left.retain(|r| !ended(r).unwrap_or(false));
            poll.sleep();
        }
        if left.is_empty() {
            return Ok(());
        }
    }
    for record in &left {
        ensure!(ended(record)?, "The CLI's processes have not stopped");
    }
    Ok(())
}

/// A running attempt's live group members other than its leader. It reads
/// from any connection and saves nothing: the record belongs to the run's
/// supervisor, and a copy read here can be older than what that has saved.
pub(crate) fn owned_members(store: &Store, attempt_id: i64) -> Result<Vec<ProcessIdentity>> {
    let attempt = store.attempt(attempt_id)?;
    if attempt.ended_ms.is_some() {
        return Ok(Vec::new());
    }
    let Some(record) = store.process(attempt_id)? else {
        return Ok(Vec::new());
    };
    if !record.phase.is_live() {
        return Ok(Vec::new());
    }
    let leader = record
        .leader
        .as_ref()
        .context("missing group identity")?
        .pid;
    Ok(observe_group(&record, None)?
        .into_iter()
        .filter(|p| !p.zombie && p.identity.pid != leader)
        .map(|p| p.identity)
        .collect())
}

pub(crate) fn stop_member(identity: &ProcessIdentity) -> Result<()> {
    for (signal, wait) in [(libc::SIGTERM, TERM_WAIT), (libc::SIGKILL, KILL_WAIT)] {
        let Some(current) = observe(identity.pid)? else {
            return Ok(());
        };
        ensure!(
            current.identity == *identity,
            "The server process changed. Reload it."
        );
        if current.zombie {
            return Ok(());
        }
        // SAFETY: kill takes no pointers; the kernel start identity was checked above.
        if unsafe { libc::kill(identity.pid, signal) } != 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() == Some(libc::ESRCH) {
                return Ok(());
            }
            return Err(error.into());
        }
        let deadline = Instant::now() + wait;
        let mut poll = StopPoll::new();
        loop {
            if observe(identity.pid)?.is_none_or(|p| p.identity != *identity || p.zombie) {
                return Ok(());
            }
            if Instant::now() >= deadline {
                break;
            }
            poll.sleep();
        }
    }
    bail!("The server has not stopped yet")
}
fn signal_error(leader: &ProcessIdentity, child: Option<&Child>, error: io::Error) -> Result<()> {
    if error.raw_os_error() == Some(libc::ESRCH) {
        return Ok(());
    }
    // XNU can return EPERM for a group whose last live member just exited:
    // killpg1 filters out zombies and finds nobody eligible for the signal.
    // Only fresh, repeated termination evidence permits continuing cleanup;
    // a live or unobservable member still propagates the permission failure.
    if error.raw_os_error() == Some(libc::EPERM) {
        let deadline = Instant::now() + TERM_WAIT;
        let mut poll = StopPoll::new();
        loop {
            let members = group(leader.pid)?;
            // The child can exit during enumeration, so sample its terminal
            // state afterward. A stale live-member snapshot needs another pass.
            let terminal = if let Some(child) = child {
                ensure!(
                    child.id() as i32 == leader.pid,
                    "owned child identity differs"
                );
                peek_exit(child)?.is_some()
            } else {
                false
            };
            if group_stopped(leader.pid, &members, terminal.then_some(leader.pid))? {
                return Ok(());
            }
            if Instant::now() >= deadline {
                break;
            }
            poll.sleep();
        }
    }
    Err(error).context("cannot signal owned process group")
}
/// The OS error code beneath any added context.
pub(crate) fn os_error(error: &anyhow::Error) -> Option<i32> {
    error
        .root_cause()
        .downcast_ref::<io::Error>()
        .and_then(io::Error::raw_os_error)
}
fn denied_inspection(error: &anyhow::Error) -> bool {
    os_error(error) == Some(libc::EPERM)
}
/// XNU answers EPERM for a group member that is between exec and exit or is
/// changing credentials (seen on every Claude Code 2.1.303 cleanup, 2026-10-21).
/// Keep observing until the deadline instead of taking a momentary refusal as
/// a failed cleanup; a refusal that outlasts the deadline still fails it.
fn retry_denied<T>(deadline: Instant, mut observe: impl FnMut() -> Result<T>) -> Result<T> {
    let mut poll = StopPoll::new();
    loop {
        match observe() {
            Err(error) if denied_inspection(&error) && Instant::now() < deadline => poll.sleep(),
            result => return result,
        }
    }
}
/// `alone`: the leader exited before Bremen signaled the group.
fn remember_exit(
    store: &mut Store,
    record: &mut ProcessRecord,
    status: ExitStatus,
    alone: bool,
) -> Result<()> {
    crate::diagnostic!(
        "process",
        "{} exited code={:?} signal={:?}",
        owner_label(record.owner),
        status.code(),
        status.signal()
    );
    record.exit_code = status.code();
    record.exit_signal = status.signal();
    record.exited_alone = alone;
    store.save_process(record)
}

pub fn peek_exit(child: &Child) -> Result<Option<ExitStatus>> {
    let mut info = MaybeUninit::<libc::siginfo_t>::zeroed();
    // WNOWAIT keeps the leader's PID allocated until its whole group is cleaned.
    // Reaping it during ordinary polling would lose our ownership anchor while
    // a just-forked background child is still running.
    // SAFETY: the owned child supplies the PID and the siginfo buffer is
    // valid for writes. WNOWAIT observes without reaping the process ownership anchor.
    if unsafe {
        libc::waitid(
            libc::P_PID,
            child.id(),
            info.as_mut_ptr(),
            libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
        )
    } != 0
    {
        return Err(io::Error::last_os_error()).context("cannot observe child exit");
    }
    // SAFETY: siginfo_t contains integer fields and was zero-initialized before
    // the successful waitid call, including the no-event WNOHANG case.
    let info = unsafe { info.assume_init() };
    if info.si_pid == 0 {
        return Ok(None);
    }
    let raw = match info.si_code {
        libc::CLD_EXITED => info.si_status << 8,
        libc::CLD_KILLED => info.si_status,
        libc::CLD_DUMPED => info.si_status | 0x80,
        _ => bail!("unexpected child wait event"),
    };
    Ok(Some(ExitStatus::from_raw(raw)))
}
fn cleanup(
    store: &mut Store,
    record: &mut ProcessRecord,
    child: Option<&mut Child>,
) -> Result<bool> {
    let result = cleanup_group(store, record, child);
    if let Err(error) = &result {
        block_process_failure(store, record.owner, error)?;
    }
    result
}
fn block_process_failure(
    store: &mut Store,
    ProcessOwner { attempt_id }: ProcessOwner,
    error: &anyhow::Error,
) -> Result<()> {
    // An inspection failure is not termination evidence. Keep the active
    // owner and lease so this handle or restart recovery can retry.
    crate::diagnostic!(
        "process",
        "attempt {attempt_id} cleanup failed, task blocked: {error:#}"
    );
    let tx = store.db.transaction()?;
    let attempt = crate::store::attempt(&tx, attempt_id)?;
    crate::store::owns_lease(&tx, &attempt)?;
    crate::store::state(&tx, attempt.task_id, TaskState::Blocked)?;
    crate::store::audit(
        &tx,
        attempt.task_id,
        Some(attempt_id),
        "process_cleanup_failed",
        &format!("{error:#}"),
    )?;
    tx.commit()?;
    Ok(())
}
fn cleanup_group(
    store: &mut Store,
    record: &mut ProcessRecord,
    mut child: Option<&mut Child>,
) -> Result<bool> {
    if record.phase == ProcessPhase::GroupStopped {
        if let Some(child) = child.as_deref_mut() {
            child.try_wait()?;
        }
        return Ok(true);
    }
    // A leader that already exited did so on its own, before any signal.
    if let Some(child) = child.as_deref_mut() {
        if let Some(status) = peek_exit(child)? {
            if record.exit_code.is_none() && record.exit_signal.is_none() {
                remember_exit(store, record, status, true)?;
            }
        }
    }
    for (signal, wait) in [(libc::SIGTERM, TERM_WAIT), (libc::SIGKILL, KILL_WAIT)] {
        let deadline = Instant::now() + wait;
        retry_denied(deadline, || refresh(store, record, child.as_deref()))?;
        signal_group(record, signal, child.as_deref())?;
        // A stopped process cannot handle SIGTERM until resumed.
        if signal == libc::SIGTERM {
            signal_group(record, libc::SIGCONT, child.as_deref())?;
        }
        let mut poll = StopPoll::new();
        loop {
            let members = retry_denied(deadline, || refresh(store, record, child.as_deref()))?;
            let mut leader_finished = child.is_none();
            if let Some(child) = child.as_deref_mut() {
                if let Some(status) = peek_exit(child)? {
                    leader_finished = true;
                    if record.exit_code.is_none() && record.exit_signal.is_none() {
                        remember_exit(store, record, status, false)?;
                    }
                }
            }
            let leader = record.leader.as_ref().context("missing group identity")?;
            if leader_finished
                && retry_denied(deadline, || {
                    group_stopped(leader.pid, &members, child.as_ref().map(|_| leader.pid))
                })?
            {
                let mut stopped = record.clone();
                stopped.phase = ProcessPhase::GroupStopped;
                store.save_process(&stopped)?;
                *record = stopped;
                crate::diagnostic!(
                    "process",
                    "{} group stopped after {}",
                    owner_label(record.owner),
                    signal_name(signal)
                );
                if let Some(child) = child.as_deref_mut() {
                    child.try_wait()?;
                }
                return Ok(true);
            }
            if Instant::now() >= deadline {
                break;
            }
            poll.sleep();
        }
        crate::diagnostic!(
            "process",
            "{} group still running {wait:?} after {}",
            owner_label(record.owner),
            signal_name(signal)
        );
    }
    Ok(false)
}
fn evidence(id: i64, owned: bool, provider: ProviderStop) -> StopEvidence {
    let described = provider.attempt_id == Some(id) && !provider.detail.trim().is_empty();
    crate::diagnostic!(
        "process",
        "attempt {id} stop evidence: owned_processes_stopped={owned} provider_finished={} external_writers_stopped={} scope={:?}",
        provider.provider_finished && described,
        provider.external_writers_stopped && described,
        provider.scope
    );
    StopEvidence {
        scope: provider.scope,
        provider_finished: provider.provider_finished && described,
        owned_processes_stopped: owned,
        external_writers_stopped: provider.external_writers_stopped && described,
        detail: format!(
            "local process group stopped={owned}; provider evidence: {}",
            if described {
                &provider.detail
            } else {
                "unavailable"
            }
        ),
        confirmed_by: provider.confirmed_by.filter(|_| described),
    }
}
fn never_executed(store: &mut Store, attempt_id: i64, record: &mut ProcessRecord) -> Result<()> {
    crate::diagnostic!("process", "{} never executed", owner_label(record.owner));
    record.phase = ProcessPhase::NeverExecuted;
    store.save_process(record)?;
    let proof = StopEvidence {
        scope: crate::StopScope::AllWriters,
        provider_finished: true,
        owned_processes_stopped: true,
        external_writers_stopped: true,
        detail: "launch gate never reached exec; no command or provider work started".into(),
        confirmed_by: None,
    };
    if store.attempt(attempt_id)?.ended_ms.is_none() {
        store.finish_attempt(attempt_id, Outcome::Failed, proof)
    } else {
        store.reconcile_stop(attempt_id, proof)
    }
}

/// Keeps an OS claim until cleanup/Drop, so another connection cannot recover an
/// execution still owned by this runtime. There is no idle polling thread.
pub struct RunningProcess {
    attempt_id: i64,
    record: ProcessRecord,
    child: Option<Child>,
    claim: Option<Claim>,
    pending_finish: Option<(Outcome, StopEvidence)>,
}
impl RunningProcess {
    pub fn spawn(store: &mut Store, id: i64, spec: ProcessCommand) -> Result<Self> {
        Self::spawn_at_gate(store, id, spec, |_| {})
    }

    // Private boundary hook lets tests kill a real supervisor after registration
    // but before exec. Normal callers cannot inject pre-exec work.
    fn spawn_at_gate(
        store: &mut Store,
        attempt_id: i64,
        spec: ProcessCommand,
        registered: impl FnOnce(&ProcessRecord),
    ) -> Result<Self> {
        ensure!(
            spec.program.is_absolute(),
            "executable path must be absolute"
        );
        let claim = Claim::acquire(store, attempt_id)?;
        let mut record = store.prepare_process(attempt_id)?;
        let task_id = store.attempt(attempt_id)?.task_id;
        let workspace = store.task(task_id)?.workspace;
        ensure!(
            workspace.canonicalize()? == workspace,
            "workspace identity changed"
        );
        // Only the executable's name is recorded: arguments and environment
        // can carry profiles and credentials.
        let program = spec
            .program
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let (parent, gate) = UnixStream::pair()?;
        parent.set_read_timeout(Some(START_WAIT))?;
        let parent = Arc::new(parent);
        let parent_fd = parent.as_raw_fd();
        let mut command = Command::new(&spec.program);
        command
            .args(spec.args)
            .envs(spec.env)
            .current_dir(&workspace)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for name in spec.env_remove {
            command.env_remove(name);
        }
        // SAFETY: only async-signal-safe syscalls run between fork and exec. No Rust
        // allocation, SQLite, locks or logging is allowed inside this closure.
        // The gate is owned by the closure; byte buffers remain live for each call.
        unsafe {
            command.pre_exec(move || {
                libc::close(parent_fd); // Do not keep the parent's gate alive after a crash.
                if libc::setsid() == -1 {
                    return Err(io::Error::last_os_error());
                }
                let bytes = libc::getpid().to_ne_bytes();
                if libc::write(gate.as_raw_fd(), bytes.as_ptr().cast(), bytes.len())
                    != bytes.len() as isize
                {
                    return Err(io::Error::from_raw_os_error(libc::EIO));
                }
                let mut go = 0u8;
                loop {
                    let count = libc::read(gate.as_raw_fd(), (&mut go as *mut u8).cast(), 1);
                    if count < 0 && *libc::__error() == libc::EINTR {
                        continue;
                    }
                    if count != 1 || go != 1 {
                        return Err(io::Error::from_raw_os_error(libc::ECANCELED));
                    }
                    break;
                }
                Ok(())
            });
        }
        // std::process::spawn waits for exec, so the parent handles registration
        // while a short-lived thread waits on the child's gated spawn.
        let (send, receive) = mpsc::sync_channel(0);
        let worker_gate = Arc::clone(&parent);
        let worker_claim = Claim {
            _file: Arc::clone(&claim._file),
        };
        thread::Builder::new()
            .name("app-spawn".into())
            .spawn(move || {
                // Keep the parent's FD number and ownership claim alive until spawn
                // settles, even if the caller's bounded startup wait expires.
                let (_gate, _claim) = (worker_gate, worker_claim);
                let spawned = command.spawn();
                drop(command); // Close the parent's child-side gate on early spawn error.
                if let Err(mpsc::SendError(Ok(mut child))) = send.send(spawned) {
                    // Receiver abandoned startup. The unreaped Child pins this PID.
                    // SAFETY: kill takes no pointers. The unreaped child or verified process
                    // identity still anchors this owned process group; std only signals one child.
                    unsafe {
                        libc::kill(-(child.id() as i32), libc::SIGKILL);
                    }
                    let _ = child.wait();
                }
            })
            .context("could not start the thread that starts the CLI")?;
        let activation = (|| -> Result<()> {
            let mut bytes = [0; mem::size_of::<i32>()];
            (&*parent).read_exact(&mut bytes)?;
            let pid = i32::from_ne_bytes(bytes);
            let observed = observe(pid)?.context("gated child disappeared")?;
            ensure!(
                observed.pgid == pid,
                "child did not create an owned process group"
            );
            record.leader = Some(observed.identity.clone());
            record.members = vec![observed.identity];
            record.phase = ProcessPhase::Registered;
            store.save_process(&record)?;
            registered(&record);
            let activate = || {
                (&*parent).write_all(&[1])?;
                Ok(())
            };
            store.activate_process(attempt_id, activate)
        })();
        // EOF aborts a pre-exec child even when registration/cancellation failed.
        let _ = parent.shutdown(Shutdown::Both);
        let spawned = receive
            .recv_timeout(START_WAIT)
            .inspect_err(|_| {
                crate::diagnostic!(
                    "process",
                    "attempt {attempt_id} spawn of {program} did not settle within {START_WAIT:?}"
                )
            })
            .context("spawn has not settled; ownership and recovery are retained")?;
        match spawned {
            Ok(child) => {
                let pid = child.id();
                let mut running = Self {
                    attempt_id,
                    record,
                    child: Some(child),
                    claim: Some(claim),
                    pending_finish: None,
                };
                if let Err(error) = &activation {
                    crate::diagnostic!(
                        "process",
                        "attempt {attempt_id} activation of {program} pid={pid} failed: {error:#}"
                    );
                }
                activation?; // Drop cleans a child even if the activation commit failed.
                crate::diagnostic!(
                    "process",
                    "attempt {attempt_id} started {program} pid={pid}"
                );
                running.record = store
                    .process(attempt_id)?
                    .context("missing process record")?;
                Ok(running)
            }
            Err(error) => {
                crate::diagnostic!(
                    "process",
                    "attempt {attempt_id} could not start {program}: {error}"
                );
                never_executed(store, attempt_id, &mut record)?;
                activation?;
                Err(error).context("command did not execute")
            }
        }
    }

    #[must_use]
    pub fn record(&self) -> &ProcessRecord {
        &self.record
    }
    pub fn take_stdin(&mut self) -> Option<ChildStdin> {
        self.child.as_mut()?.stdin.take()
    }
    pub fn take_stdout(&mut self) -> Option<ChildStdout> {
        self.child.as_mut()?.stdout.take()
    }
    pub fn take_stderr(&mut self) -> Option<ChildStderr> {
        self.child.as_mut()?.stderr.take()
    }

    /// Adapter-driven polling; callers must drain both output pipes while running.
    /// Observes descendants before reaping the leader so their identities survive.
    pub fn poll(&mut self, store: &mut Store) -> Result<Option<ExitStatus>> {
        if self.record.phase == ProcessPhase::GroupStopped {
            return Ok(self
                .record
                .exit_code
                .map(|code| ExitStatus::from_raw(code << 8))
                .or_else(|| self.record.exit_signal.map(ExitStatus::from_raw)));
        }
        let observed = (|| {
            retry_denied(Instant::now() + TERM_WAIT, || {
                refresh(store, &mut self.record, self.child.as_ref())
            })?;
            peek_exit(self.child.as_ref().context("missing process handle")?)
        })();
        let status = match observed {
            Ok(status) => status,
            Err(error) => {
                block_process_failure(store, self.record.owner, &error)?;
                return Err(error);
            }
        };
        if let Some(status) = status {
            if self.record.exit_code.is_none() && self.record.exit_signal.is_none() {
                remember_exit(store, &mut self.record, status, true)?;
            }
        }
        Ok(status)
    }

    /// Terminate owned children without releasing either ownership claim.
    pub(crate) fn cleanup_owned(&mut self, store: &mut Store) -> Result<bool> {
        cleanup(store, &mut self.record, self.child.as_mut())
    }

    /// Normal command exit is not task completion. Remaining group members are
    /// cleaned, and provider evidence determines whether the workspace can pass on.
    pub fn finish(&mut self, store: &mut Store, provider: ProviderStop) -> Result<StopEvidence> {
        self.finish_with(store, provider, |_, _, _| Ok(()))
    }

    pub(crate) fn has_pending_finish(&self) -> bool {
        self.pending_finish.is_some()
    }

    /// Save provider-owned conversation data after physical cleanup, while the
    /// workspace lease still prevents a competing resume or reassignment.
    pub(crate) fn finish_with(
        &mut self,
        store: &mut Store,
        provider: ProviderStop,
        before_release: impl FnOnce(&mut Store, Outcome, &StopEvidence) -> Result<()>,
    ) -> Result<StopEvidence> {
        let id = self.attempt_id;
        let (outcome, proof) = if let Some(pending) = &self.pending_finish {
            pending.clone()
        } else {
            let status = self.poll(store)?.context("command is still running")?;
            let owned = cleanup(store, &mut self.record, self.child.as_mut())?;
            let proof = evidence(id, owned, provider);
            let outcome = if status.success() {
                Outcome::Succeeded
            } else {
                Outcome::Failed
            };
            // Keep the observed receipt and ownership when final persistence fails;
            // retrying must not query a provider whose transport has already closed.
            if owned {
                self.pending_finish = Some((outcome, proof.clone()));
            }
            (outcome, proof)
        };
        before_release(store, outcome, &proof)?;
        store.finish_attempt(id, outcome, proof.clone())?;
        self.pending_finish = None;
        if proof.owned_processes_stopped {
            self.child.take();
            self.claim.take();
        }
        Ok(proof)
    }

    /// A failed cancellation write leaves this handle and its claim alive so the
    /// caller can retry. Do not drop the handle to acknowledge a failed request.
    pub fn stop(
        &mut self,
        store: &mut Store,
        outcome: Outcome,
        provider: ProviderStop,
    ) -> Result<StopEvidence> {
        let id = self.attempt_id;
        store.request_stop(id, outcome)?;
        let (outcome, proof) = if let Some(pending) = &self.pending_finish {
            pending.clone()
        } else {
            let owned = cleanup(store, &mut self.record, self.child.as_mut())?;
            let proof = evidence(id, owned, provider);
            if owned {
                self.pending_finish = Some((outcome, proof.clone()));
            }
            (outcome, proof)
        };
        store.finish_attempt(id, outcome, proof.clone())?;
        self.pending_finish = None;
        if proof.owned_processes_stopped {
            self.child.take(); // cleanup has reaped the leader.
            self.claim.take();
        }
        Ok(proof)
    }
}

/// Runs `work` on a named thread nobody joins. Drops also run while
/// unwinding, where a panic aborts the app, so a thread that cannot start is
/// logged instead and `work` is dropped.
pub(crate) fn spawn_detached(name: &str, work: impl FnOnce() + Send + 'static) {
    if let Err(error) = thread::Builder::new().name(name.into()).spawn(work) {
        crate::diagnostic!("process", "could not start the {name} thread: {error}");
    }
}

/// Waits for `child` on its own thread, so a drop never blocks on an
/// uninterruptible exit; `keep` lives until the child is reaped.
pub(crate) fn reap_later(mut child: Child, keep: impl Send + 'static) {
    spawn_detached("app-reaper", move || {
        let _keep = keep;
        let _ = child.wait();
    });
}

/// Kills a utility child's process group unless it was already reaped, then
/// reaps it off the dropping thread.
pub(crate) fn kill_and_reap_later(child: Child) {
    if peek_exit(&child).is_ok() {
        // SAFETY: kill takes no pointers. The unreaped child or verified process
        // identity still anchors this owned process group; std only signals one child.
        unsafe {
            libc::kill(-(child.id() as i32), libc::SIGKILL);
        }
    }
    reap_later(child, ());
}

impl Drop for RunningProcess {
    fn drop(&mut self) {
        // Best-effort shutdown on caller error/unwind, never evidence for lease
        // release. Explicit stop/finish persists proof; otherwise recovery is required.
        if self.record.phase != ProcessPhase::GroupStopped {
            crate::diagnostic!(
                "process",
                "{} handle dropped without stop evidence; SIGKILL sent to the group",
                owner_label(self.record.owner)
            );
            if let Some(child) = self.child.as_ref().filter(|child| peek_exit(child).is_ok()) {
                // SAFETY: kill takes no pointers. The unreaped child or verified process
                // identity still anchors this owned process group; std only signals one child.
                unsafe {
                    libc::kill(-(child.id() as i32), libc::SIGKILL);
                }
            } else {
                let _ = signal_group(&self.record, libc::SIGKILL, None);
            }
        }
        if let Some(mut child) = self.child.take() {
            let claim = self.claim.take();
            if child.try_wait().ok().flatten().is_none() {
                // Keep the original Child/claim until reaped; do not leak zombies
                // or block the caller indefinitely on an uninterruptible process.
                reap_later(child, claim);
            }
        }
    }
}

/// Explicit restart reconciliation. Never reruns the saved command. Unknown
/// identity, active owner or provider cleanup leaves the core lease in place.
pub fn recover(store: &mut Store, id: i64, provider: ProviderStop) -> Result<StopEvidence> {
    recover_with(store, id, provider, |_| Ok(()))
}

/// Run the caller's durable recovery intent after acquiring ownership, before
/// physical cleanup can release the lease. A live supervisor is never modified.
pub(crate) fn recover_with(
    store: &mut Store,
    id: i64,
    provider: ProviderStop,
    before_cleanup: impl FnOnce(&Store) -> Result<()>,
) -> Result<StopEvidence> {
    crate::diagnostic!("process", "attempt {id} recovery requested");
    let _claim = Claim::acquire(store, id)?;
    let attempt = store.attempt(id)?;
    ensure!(
        !attempt.stop.as_ref().is_some_and(StopEvidence::confirmed),
        "attempt already reconciled"
    );
    before_cleanup(store)?;
    let Some(mut record) = store.process(id)? else {
        ensure!(
            attempt.ended_ms.is_none() && !store.process_was_prepared(id)?,
            "The supervised process record is missing; execution cleanup cannot be confirmed"
        );
        // Admission can commit before a supervisor is created. Holding the
        // same claim as spawn, then ending the attempt, closes that launch gap:
        // prepare_process rejects this attempt even after the claim is released.
        // Its audit event commits with the process record, so a missing record
        // after preparation cannot be mistaken for this pre-launch gap.
        let proof = StopEvidence {
            scope: crate::StopScope::OwnedProcesses,
            provider_finished: true,
            owned_processes_stopped: true,
            external_writers_stopped: false,
            detail: "No supervised launch was registered; no provider work started".into(),
            confirmed_by: None,
        };
        store.finish_attempt(id, Outcome::Failed, proof.clone())?;
        return Ok(proof);
    };
    if matches!(
        record.phase,
        ProcessPhase::Preparing | ProcessPhase::NeverExecuted
    ) {
        never_executed(store, id, &mut record)?;
        return store
            .attempt(id)?
            .stop
            .context("missing launch failure evidence");
    }
    if attempt.ended_ms.is_none() && attempt.stop_requested.is_none() {
        store.request_stop(id, Outcome::Failed)?;
    }
    let owned = cleanup(store, &mut record, None)?;
    let proof = evidence(id, owned, provider);
    if attempt.ended_ms.is_none() {
        store.finish_attempt(id, Outcome::Failed, proof.clone())?;
    } else if proof.confirmed() {
        store.reconcile_stop(id, proof.clone())?;
    }
    Ok(proof)
}

pub mod survivors;
#[cfg(test)]
pub(crate) mod tests;
