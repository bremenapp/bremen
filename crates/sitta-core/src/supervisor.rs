//! macOS ownership and bounded cleanup for local process groups.
//!
//! Local endpoint observations can detect surviving escapes; existing daemons
//! and remote work remain outside this boundary. This is not a sandbox. PID/start-time
//! checks reduce accidental signalling after PID reuse; macOS has no pidfd here,
//! so recovered-process lookup and signalling are not one atomic kernel operation.
use crate::*;
use anyhow::{bail, ensure, Context, Result};
use std::{
    collections::{BTreeMap, HashSet},
    ffi::OsString,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    mem::{size_of, MaybeUninit},
    net::Shutdown,
    os::{
        fd::AsRawFd,
        unix::{
            fs::OpenOptionsExt,
            net::UnixStream,
            process::{CommandExt, ExitStatusExt},
        },
    },
    path::PathBuf,
    process::{Child, ChildStderr, ChildStdin, ChildStdout, Command, ExitStatus, Stdio},
    sync::{mpsc, Arc},
    thread,
    time::{Duration, Instant},
};

const START_WAIT: Duration = Duration::from_secs(5);
const TERM_WAIT: Duration = Duration::from_secs(2);
const KILL_WAIT: Duration = Duration::from_secs(2);
const STOP_POLL: Duration = Duration::from_millis(20);

/// Constructed by trusted execution code, not deserialized from a model response.
/// The supervisor owns cwd, stdio and pre-exec setup. No shell is added implicitly.
#[derive(Clone, Debug)]
pub struct ProcessCommand {
    pub program: PathBuf,
    pub args: Vec<OsString>,
    pub env: BTreeMap<OsString, OsString>,
    pub env_remove: Vec<OsString>,
    pub(crate) working_directory: Option<PathBuf>,
}
impl ProcessCommand {
    pub fn new(program: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
            args: Vec::new(),
            env: BTreeMap::new(),
            env_remove: Vec::new(),
            working_directory: None,
        }
    }
}

/// Fresh adapter evidence for the SAME attempt, including provider queues and
/// detached/remote writers. Default is unknown, never inferred from exit code 0.
#[derive(Clone, Debug, Default)]
pub struct ProviderStop {
    pub attempt_id: Option<i64>,
    pub provider_finished: bool,
    pub external_writers_stopped: bool,
    pub detail: String,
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
            unsafe { libc::flock(self.file.as_raw_fd(), libc::LOCK_UN) };
        }
    }
}
impl Claim {
    fn acquire(store: &Store, id: i64) -> Result<Self> {
        Self::acquire_owner(store, ProcessOwner::Attempt { attempt_id: id })
    }
    pub(crate) fn acquire_owner(store: &Store, owner: ProcessOwner) -> Result<Self> {
        let dir = store.path.with_extension("process-locks");
        let (task_id, name) = match owner {
            ProcessOwner::Attempt { attempt_id } => (
                store.attempt(attempt_id)?.task_id,
                format!("{attempt_id}.lock"),
            ),
            ProcessOwner::Command { command_id } => (
                store.command(command_id)?.task_id,
                format!("command-{command_id}.lock"),
            ),
        };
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
        // Never unlink lock files: replacing the inode would allow two owners.
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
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
    pgid: i32,
    parent: i32,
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
    let len = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTBSDINFO,
            1,
            info.as_mut_ptr().cast(),
            size_of::<libc::proc_bsdinfo>() as i32,
        )
    };
    if len == 0 {
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(libc::ESRCH) {
            return Ok(None);
        }
        return Err(error)
            .with_context(|| format!("cannot inspect process identity for PID {pid}"));
    }
    ensure!(
        len as usize == size_of::<libc::proc_bsdinfo>(),
        "incomplete process observation"
    );
    let info = unsafe { info.assume_init() };
    Ok(Some(Observed {
        identity: ProcessIdentity {
            pid,
            started_seconds: info.pbi_start_tvsec,
            started_microseconds: info.pbi_start_tvusec,
        },
        pgid: info.pbi_pgid as i32,
        parent: info.pbi_ppid as i32,
        zombie: info.pbi_status == libc::SZOMB,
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
        let bytes = unsafe {
            *libc::__error() = 0;
            libc::proc_listpids(
                kind,
                value,
                pids.as_mut_ptr().cast(),
                (pids.len() * size_of::<i32>()) as i32,
            )
        };
        let errno = unsafe { *libc::__error() };
        if bytes == 0 && errno != 0 && errno != libc::ESRCH {
            return Err(io::Error::from_raw_os_error(errno))
                .context("cannot enumerate process group");
        }
        ensure!(
            bytes >= 0 && (bytes as usize).is_multiple_of(size_of::<i32>()),
            "cannot enumerate process group"
        );
        if bytes as usize == pids.len() * size_of::<i32>() {
            capacity = capacity
                .checked_mul(2)
                .context("process group size overflow")?;
            ensure!(
                capacity * size_of::<i32>() <= i32::MAX as usize,
                "process group is too large"
            );
            continue;
        }
        pids.truncate(bytes as usize / size_of::<i32>());
        pids.retain(|pid| *pid > 1);
        #[cfg(test)]
        if kind == 2 {
            tests::after_group_snapshot();
        }
        return Ok(pids);
    }
}
// Endpoint snapshots detect surviving local escapes, including orphaned double
// forks. They cannot observe work sent to an existing daemon or remote machine.
fn user_processes() -> Result<Vec<Observed>> {
    #[cfg(test)]
    if tests::writer_observation_result().is_some() {
        return Ok(Vec::new());
    }
    let mut observed = Vec::new();
    for pid in list_pids(4, unsafe { libc::getuid() })? {
        if let Some(process) = observe(pid)? {
            observed.push(process);
        }
    }
    ensure!(
        observed
            .iter()
            .any(|p| p.identity.pid == std::process::id() as i32),
        "process enumeration omitted the supervisor"
    );
    Ok(observed)
}
fn baseline_origin(
    baseline: &[Observed],
    mut process: Observed,
    mut inspect_parent: impl FnMut(i32) -> Result<Option<Observed>>,
) -> Result<bool> {
    let mut visited = HashSet::new();
    loop {
        if baseline.iter().any(|p| p.identity == process.identity) {
            return Ok(true);
        }
        // Reparenting to launchd loses ancestry. Missing parents, PID reuse
        // and inconsistent/cyclic observations cannot establish provenance.
        if process.parent <= 1 || !visited.insert(process.identity.pid) {
            return Ok(false);
        }
        let Some(parent) = inspect_parent(process.parent)? else {
            return Ok(false);
        };
        if parent.zombie
            || (
                parent.identity.started_seconds,
                parent.identity.started_microseconds,
            ) > (
                process.identity.started_seconds,
                process.identity.started_microseconds,
            )
        {
            return Ok(false);
        }
        process = parent;
    }
}

fn unexplained_processes(baseline: &[Observed], current: &[Observed]) -> Result<bool> {
    for process in current.iter().filter(|p| !p.zombie) {
        if !baseline_origin(baseline, process.clone(), |pid| {
            Ok(current.iter().find(|p| p.identity.pid == pid).cloned())
        })? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn final_user_snapshot(
    baseline: &[Observed],
    current: &[Observed],
    pids: &[i32],
    mut inspect: impl FnMut(i32) -> Result<Option<Observed>>,
) -> Result<bool> {
    for &pid in pids {
        let Some(process) = inspect(pid)? else {
            return Ok(false);
        };
        if let Some(previous) = current.iter().find(|p| p.identity.pid == pid) {
            if process.identity != previous.identity
                || process.parent != previous.parent
                || process.pgid != previous.pgid
                || previous.zombie && !process.zombie
            {
                return Ok(false);
            }
        } else if !baseline_origin(baseline, process, &mut inspect)? {
            // Another app may fork between observations. Trace the new PID's
            // live ancestry to an identity recorded before our execution;
            // never replace the baseline or infer safety from disappearance.
            return Ok(false);
        }
    }
    Ok(true)
}

/// Startup Git transfers have no task attempt yet, but use the same local
/// writer observations before permitting a current-folder fallback.
pub(crate) struct WriterObservation(Vec<Observed>);
impl WriterObservation {
    pub(crate) fn capture() -> Result<Self> {
        Ok(Self(user_processes()?))
    }
    pub(crate) fn stopped(&self) -> Result<bool> {
        writers_stopped(&self.0)
    }
}

fn writers_stopped(baseline: &[Observed]) -> Result<bool> {
    #[cfg(test)]
    if let Some(stopped) = tests::writer_observation_result() {
        return Ok(stopped);
    }
    let current = user_processes()?;
    if unexplained_processes(baseline, &current)? {
        return Ok(false);
    }
    // As with group_stopped, a second enumerate-then-inspect loop can miss
    // successive fork/exit generations. Every PID in this later raw list
    // must have stable observations or freshly established provenance;
    // disappearance remains uncertain.
    let final_pids = list_pids(4, unsafe { libc::getuid() })?;
    ensure!(
        final_pids.contains(&(std::process::id() as i32)),
        "process enumeration omitted the supervisor"
    );
    final_user_snapshot(baseline, &current, &final_pids, observe)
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
        let result = unsafe { libc::kill(-(child.id() as i32), libc::SIGKILL) };
        if result != 0 {
            let error = io::Error::last_os_error();
            // XNU can deny the signal as the last live group member exits.
            if error.raw_os_error() != Some(libc::ESRCH) && !utility_group_stopped(child)? {
                return Err(error).context("Could not stop the CLI process");
            }
        }
        let deadline = Instant::now() + KILL_WAIT;
        while !utility_group_stopped(child)? {
            ensure!(
                Instant::now() < deadline,
                "Could not confirm CLI process group termination"
            );
            thread::sleep(STOP_POLL);
        }
    }
    child.wait().context("Could not reap the CLI process")?;
    Ok(())
}

/// Negative evidence only: these hints never establish that a command stopped.
/// Opaque scripts still need process observations; remote work hidden within one
/// is outside the local observation boundary.
pub(crate) fn external_execution_hint(command: &str) -> bool {
    pending_execution_hint(vec![(command.to_owned(), 0)])
}

pub(crate) fn command_execution_hint(program: &std::path::Path, args: &[String]) -> bool {
    let words = std::iter::once(program.to_string_lossy().into_owned())
        .chain(args.iter().cloned())
        .collect::<Vec<_>>();
    let mut pending = Vec::new();
    invocation_hint(&words, 0, &mut pending) || pending_execution_hint(pending)
}

fn pending_execution_hint(mut pending: Vec<(String, usize)>) -> bool {
    while let Some((command, depth)) = pending.pop() {
        // This bounds parsing of recursively quoted shell payloads, not task
        // execution. Uninspectable nesting stays uncertain rather than safe.
        if depth >= 16 {
            return true;
        }
        for words in shell_invocations(&command) {
            if invocation_hint(&words, depth, &mut pending) {
                return true;
            }
        }
    }
    false
}

fn invocation_hint(words: &[String], depth: usize, pending: &mut Vec<(String, usize)>) -> bool {
    let mut i = 0;
    while let Some(word) = words.get(i) {
        i += 1;
        if word == "\0redirect" {
            i += 1; // A leading redirection target is not the executable.
            continue;
        }
        if word.split_once('=').is_some_and(|(name, _)| {
            !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        }) {
            continue;
        }
        let program = word.rsplit('/').next().unwrap_or(word);
        if matches!(
            program,
            "ssh" | "mosh" | "nohup" | "setsid" | "disown" | "launchctl" | "daemonize"
            // Existing servers, VMs and other users are outside the same-UID tree.
            | "tmux" | "screen" | "dtach" | "docker" | "podman" | "kubectl"
            | "sudo" | "su" | "osascript" | "crontab"
        ) {
            return true;
        }
        match program {
            "env" | "command" | "exec" => {
                while let Some(option) = words.get(i).filter(|w| w.starts_with('-')) {
                    i += 1;
                    if option == "--" {
                        break;
                    }
                    if program == "command" && matches!(option.as_str(), "-v" | "-V") {
                        return false; // These inspect a name; they do not execute it.
                    }
                    if (program == "env"
                        && matches!(option.as_str(), "-u" | "--unset" | "-C" | "--chdir"))
                        || (program == "exec" && option == "-a")
                    {
                        i += 1;
                    } else if program == "env" && matches!(option.as_str(), "-S" | "--split-string")
                    {
                        pending.push((words[i..].join(" "), depth + 1));
                        return false;
                    }
                }
            }
            "if" | "then" | "elif" | "else" | "do" | "while" | "until" | "!" | "{" => {}
            "sh" | "bash" | "zsh" | "dash" | "ksh" | "fish" => {
                while let Some(option) = words.get(i) {
                    if option == "--" || !option.starts_with('-') {
                        break;
                    }
                    if option == "--command" || (!option.starts_with("--") && option.contains('c'))
                    {
                        if let Some(payload) = words.get(i + 1) {
                            pending.push((payload.clone(), depth + 1));
                        }
                        break;
                    }
                    i += if matches!(option.as_str(), "-o" | "-O") {
                        2
                    } else {
                        1
                    };
                }
                return false;
            }
            _ => return false,
        }
    }
    false
}

// Only identify invocation positions. Literal arguments are never execution
// hints. This does not expand variables, aliases, functions or opaque scripts.
fn shell_invocations(command: &str) -> Vec<Vec<String>> {
    #[derive(Default)]
    struct Segment {
        words: Vec<String>,
        word: String,
        quoted_word: bool,
        quote: Option<char>,
        closing: Option<char>,
    }
    impl Segment {
        fn word(&mut self) {
            if self.quoted_word || !self.word.is_empty() {
                self.words.push(std::mem::take(&mut self.word));
                self.quoted_word = false;
            }
        }
        fn finish(&mut self, result: &mut Vec<Vec<String>>) {
            self.word();
            if !self.words.is_empty() {
                result.push(std::mem::take(&mut self.words));
            }
        }
    }
    let mut result = Vec::new();
    let mut stack = vec![Segment::default()];
    let mut chars = command.chars().peekable();
    while let Some(c) = chars.next() {
        let current = stack.last_mut().unwrap();
        if current.quote == Some('\'') {
            if c == '\'' {
                current.quote = None;
            } else {
                current.word.push(c);
            }
            continue;
        }
        if c == '\\' {
            if let Some(escaped) = chars.next() {
                if escaped != '\n' {
                    current.word.push(escaped);
                }
            }
            continue;
        }
        if current.quote.is_none() && current.closing == Some(c) {
            current.finish(&mut result);
            stack.pop();
            continue;
        }
        if (matches!(c, '$' | '<' | '>')
            && chars.peek() == Some(&'(')
            && (c == '$' || current.quote.is_none()))
            || c == '`'
        {
            if c != '`' {
                chars.next();
            }
            current.word.push('\0'); // The expansion result is not a literal executable.
            stack.push(Segment {
                closing: Some(if c == '`' { '`' } else { ')' }),
                ..Segment::default()
            });
            continue;
        }
        if current.quote == Some('"') {
            if c == '"' {
                current.quote = None;
            } else {
                current.word.push(c);
            }
            continue;
        }
        match c {
            '\'' | '"' => {
                current.quote = Some(c);
                current.quoted_word = true;
            }
            '(' => {
                current.finish(&mut result);
                stack.push(Segment {
                    closing: Some(')'),
                    ..Segment::default()
                });
            }
            '<' | '>' => {
                if !current.quoted_word && current.word.chars().all(|c| c.is_ascii_digit()) {
                    current.word.clear(); // Optional descriptor prefix, such as 2>.
                } else {
                    current.word();
                }
                current.words.push("\0redirect".into());
                while chars.peek() == Some(&c) {
                    chars.next();
                }
                if chars.peek() == Some(&'&') {
                    chars.next();
                }
            }
            ';' | '|' | '&' | '\n' | ')' => current.finish(&mut result),
            '#' if !current.quoted_word && current.word.is_empty() => {
                for next in chars.by_ref() {
                    if next == '\n' {
                        break;
                    }
                }
                current.finish(&mut result);
            }
            c if c.is_whitespace() => current.word(),
            _ => current.word.push(c),
        }
    }
    for mut remaining in stack.into_iter().rev() {
        remaining.finish(&mut result);
    }
    result
}

fn group(pgid: i32) -> Result<Vec<Observed>> {
    let mut result = Vec::new();
    for pid in group_pids(pgid)? {
        if let Some(value) = observe(pid)? {
            ensure!(
                value.pgid == pgid,
                "process group changed during observation"
            );
            result.push(value);
        }
    }
    Ok(result)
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
fn refresh(
    store: &mut Store,
    record: &mut ProcessRecord,
    child: Option<&Child>,
) -> Result<Vec<Observed>> {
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
                    .is_some_and(|p| p.identity == *identity && p.pgid == leader.pid))
        })?;
    if !anchored {
        return Ok(());
    }
    if unsafe { libc::kill(-leader.pid, signal) } != 0 {
        signal_error(leader, child, io::Error::last_os_error())?;
    }
    Ok(())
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
            thread::sleep(STOP_POLL);
        }
    }
    Err(error).context("cannot signal owned process group")
}
fn remember_exit(store: &mut Store, record: &mut ProcessRecord, status: ExitStatus) -> Result<()> {
    record.exit_code = status.code();
    record.exit_signal = status.signal();
    store.save_process(record)
}

pub(crate) fn peek_exit(child: &Child) -> Result<Option<ExitStatus>> {
    let mut info = MaybeUninit::<libc::siginfo_t>::zeroed();
    // WNOWAIT keeps the leader's PID allocated until its whole group is cleaned.
    // Reaping it during ordinary polling would lose our ownership anchor while
    // a just-forked background child is still running.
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
    owner: ProcessOwner,
    error: &anyhow::Error,
) -> Result<()> {
    // An inspection failure is not termination evidence. Keep the active
    // owner and lease so this handle or restart recovery can retry.
    let tx = store.db.transaction()?;
    let (task_id, attempt_id) = match owner {
        ProcessOwner::Attempt { attempt_id } => {
            let attempt = crate::store::attempt(&tx, attempt_id)?;
            crate::store::owns_lease(&tx, &attempt)?;
            (attempt.task_id, Some(attempt_id))
        }
        ProcessOwner::Command { command_id } => {
            let command = crate::command_store::run(&tx, command_id)?;
            crate::command_store::owns(&tx, &command)?;
            (command.task_id, None)
        }
    };
    crate::store::state(&tx, task_id, TaskState::Blocked)?;
    crate::store::audit(
        &tx,
        task_id,
        attempt_id,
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
    for (signal, wait) in [(libc::SIGTERM, TERM_WAIT), (libc::SIGKILL, KILL_WAIT)] {
        refresh(store, record, child.as_deref())?;
        signal_group(record, signal, child.as_deref())?;
        // A stopped process cannot handle SIGTERM until resumed.
        if signal == libc::SIGTERM {
            signal_group(record, libc::SIGCONT, child.as_deref())?;
        }
        let deadline = Instant::now() + wait;
        loop {
            let members = refresh(store, record, child.as_deref())?;
            let mut leader_finished = child.is_none();
            if let Some(child) = child.as_deref_mut() {
                if let Some(status) = peek_exit(child)? {
                    leader_finished = true;
                    if record.exit_code.is_none() && record.exit_signal.is_none() {
                        remember_exit(store, record, status)?;
                    }
                }
            }
            let leader = record.leader.as_ref().context("missing group identity")?;
            if leader_finished
                && group_stopped(leader.pid, &members, child.as_ref().map(|_| leader.pid))?
            {
                let mut stopped = record.clone();
                stopped.phase = ProcessPhase::GroupStopped;
                store.save_process(&stopped)?;
                *record = stopped;
                if let Some(child) = child.as_deref_mut() {
                    child.try_wait()?;
                }
                return Ok(true);
            }
            if Instant::now() >= deadline {
                break;
            }
            thread::sleep(STOP_POLL);
        }
    }
    Ok(false)
}
fn evidence(id: i64, owned: bool, provider: ProviderStop) -> StopEvidence {
    let described = provider.attempt_id == Some(id) && !provider.detail.trim().is_empty();
    StopEvidence {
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
    }
}
fn never_executed(store: &mut Store, record: &mut ProcessRecord) -> Result<()> {
    record.phase = ProcessPhase::NeverExecuted;
    store.save_process(record)?;
    let proof = StopEvidence {
        provider_finished: true,
        owned_processes_stopped: true,
        external_writers_stopped: true,
        detail: "launch gate never reached exec; no command or provider work started".into(),
    };
    match record.owner {
        ProcessOwner::Command { command_id } => {
            store.finish_command(command_id, Outcome::Failed, proof)?;
            Ok(())
        }
        ProcessOwner::Attempt { attempt_id } => {
            if store.attempt(attempt_id)?.ended_ms.is_none() {
                store.finish_attempt(attempt_id, Outcome::Failed, proof)
            } else {
                store.reconcile_stop(attempt_id, proof)
            }
        }
    }
}

/// Keeps an OS claim until cleanup/Drop, so another connection cannot recover an
/// execution still owned by this runtime. There is no idle polling thread.
pub struct RunningProcess {
    record: ProcessRecord,
    child: Option<Child>,
    claim: Option<Claim>,
    baseline: Option<Vec<Observed>>,
}
impl RunningProcess {
    fn attempt_id(&self) -> Result<i64> {
        match self.record.owner {
            ProcessOwner::Attempt { attempt_id } => Ok(attempt_id),
            ProcessOwner::Command { .. } => bail!("local commands require command cleanup"),
        }
    }
    /// Persist cancellation before asking a provider with a signal-based protocol to stop.
    pub(crate) fn interrupt(&mut self, store: &mut Store, outcome: Outcome) -> Result<()> {
        store.request_stop(self.attempt_id()?, outcome)?;
        signal_group(&self.record, libc::SIGINT, self.child.as_ref())
    }
    pub fn spawn(store: &mut Store, id: i64, spec: ProcessCommand) -> Result<Self> {
        Self::spawn_at_gate(store, id, spec, |_| {})
    }

    // Private boundary hook lets tests kill a real supervisor after registration
    // but before exec. Normal callers cannot inject pre-exec work.
    fn spawn_at_gate(
        store: &mut Store,
        id: i64,
        spec: ProcessCommand,
        registered: impl FnOnce(&ProcessRecord),
    ) -> Result<Self> {
        Self::spawn_owned_at_gate(
            store,
            ProcessOwner::Attempt { attempt_id: id },
            spec,
            registered,
        )
    }

    pub(crate) fn spawn_command(store: &mut Store, id: i64, spec: ProcessCommand) -> Result<Self> {
        Self::spawn_owned_at_gate(
            store,
            ProcessOwner::Command { command_id: id },
            spec,
            |_| {},
        )
    }

    fn spawn_owned_at_gate(
        store: &mut Store,
        owner: ProcessOwner,
        spec: ProcessCommand,
        registered: impl FnOnce(&ProcessRecord),
    ) -> Result<Self> {
        ensure!(
            spec.program.is_absolute(),
            "executable path must be absolute"
        );
        let claim = Claim::acquire_owner(store, owner)?;
        let (mut record, task_id) = match owner {
            ProcessOwner::Attempt { attempt_id } => (
                store.prepare_process(attempt_id)?,
                store.attempt(attempt_id)?.task_id,
            ),
            ProcessOwner::Command { command_id } => (
                store.prepare_command_process(command_id)?,
                store.command(command_id)?.task_id,
            ),
        };
        let baseline = if store.observed_cleanup(task_id)? {
            user_processes().ok()
        } else {
            None
        };
        let workspace = store.task(task_id)?.workspace;
        ensure!(
            workspace.canonicalize()? == workspace,
            "workspace identity changed"
        );
        let (parent, gate) = UnixStream::pair()?;
        parent.set_read_timeout(Some(START_WAIT))?;
        let parent = Arc::new(parent);
        let parent_fd = parent.as_raw_fd();
        let mut command = Command::new(&spec.program);
        command
            .args(spec.args)
            .envs(spec.env)
            .current_dir(spec.working_directory.as_deref().unwrap_or(&workspace))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for name in spec.env_remove {
            command.env_remove(name);
        }
        // Only async-signal-safe syscalls run between fork and exec. No Rust
        // allocation, SQLite, locks or logging is allowed inside this closure.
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
        thread::spawn(move || {
            // Keep the parent's FD number and ownership claim alive until spawn
            // settles, even if the caller's bounded startup wait expires.
            let (_gate, _claim) = (worker_gate, worker_claim);
            let spawned = command.spawn();
            drop(command); // Close the parent's child-side gate on early spawn error.
            if let Err(mpsc::SendError(Ok(mut child))) = send.send(spawned) {
                // Receiver abandoned startup. The unreaped Child pins this PID.
                unsafe {
                    libc::kill(-(child.id() as i32), libc::SIGKILL);
                }
                let _ = child.wait();
            }
        });
        let activation = (|| -> Result<()> {
            let mut bytes = [0; size_of::<i32>()];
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
            match owner {
                ProcessOwner::Attempt { attempt_id } => {
                    store.activate_process(attempt_id, activate)
                }
                ProcessOwner::Command { command_id } => {
                    store.activate_command_process(command_id, activate)
                }
            }
        })();
        // EOF aborts a pre-exec child even when registration/cancellation failed.
        let _ = parent.shutdown(Shutdown::Both);
        let spawned = receive
            .recv_timeout(START_WAIT)
            .context("spawn has not settled; ownership and recovery are retained")?;
        match spawned {
            Ok(child) => {
                let mut running = Self {
                    record,
                    child: Some(child),
                    claim: Some(claim),
                    baseline,
                };
                activation?; // Drop cleans a child even if the activation commit failed.
                running.record = match owner {
                    ProcessOwner::Attempt { attempt_id } => store.process(attempt_id)?,
                    ProcessOwner::Command { command_id } => store.command(command_id)?.process,
                }
                .context("missing process record")?;
                Ok(running)
            }
            Err(error) => {
                never_executed(store, &mut record)?;
                activation?;
                Err(error).context("command did not execute")
            }
        }
    }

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
            refresh(store, &mut self.record, self.child.as_ref())?;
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
                remember_exit(store, &mut self.record, status)?;
            }
        }
        Ok(status)
    }

    /// Terminate owned children without releasing either ownership claim.
    pub(crate) fn cleanup_owned(&mut self, store: &mut Store) -> Result<bool> {
        cleanup(store, &mut self.record, self.child.as_mut())
    }

    /// Keep both claims while checking. Missing observations never become proof.
    pub(crate) fn observed_writers_stopped(&mut self, store: &mut Store) -> Result<bool> {
        if !self.cleanup_owned(store)? {
            return Ok(false);
        }
        let Some(baseline) = &self.baseline else {
            return Ok(false);
        };
        writers_stopped(baseline)
    }

    /// Normal command exit is not task completion. Remaining group members are
    /// cleaned, and provider evidence determines whether the workspace can pass on.
    pub fn finish(self, store: &mut Store, provider: ProviderStop) -> Result<StopEvidence> {
        self.finish_with(store, provider, |_, _, _| Ok(()))
    }

    /// Save provider-owned conversation data after physical cleanup, while the
    /// workspace lease still prevents a competing resume or reassignment.
    pub(crate) fn finish_with(
        mut self,
        store: &mut Store,
        provider: ProviderStop,
        before_release: impl FnOnce(&mut Store, Outcome, &StopEvidence) -> Result<()>,
    ) -> Result<StopEvidence> {
        let id = self.attempt_id()?;
        let status = self.poll(store)?.context("command is still running")?;
        let owned = cleanup(store, &mut self.record, self.child.as_mut())?;
        let proof = evidence(id, owned, provider);
        let outcome = if status.success() {
            Outcome::Succeeded
        } else {
            Outcome::Failed
        };
        before_release(store, outcome, &proof)?;
        store.finish_attempt(id, outcome, proof.clone())?;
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
        let id = self.attempt_id()?;
        store.request_stop(id, outcome)?;
        let owned = cleanup(store, &mut self.record, self.child.as_mut())?;
        let proof = evidence(id, owned, provider);
        let finished = store.finish_attempt(id, outcome, proof.clone());
        if owned {
            self.child.take(); // cleanup has reaped the leader.
            self.claim.take();
        }
        finished?;
        Ok(proof)
    }

    /// Keeps the ownership claim until the command runner drains output and saves
    /// its final result. A group exit alone cannot release the workspace lease.
    pub(crate) fn cleanup_command(&mut self, store: &mut Store) -> Result<bool> {
        ensure!(
            matches!(self.record.owner, ProcessOwner::Command { .. }),
            "expected a command process"
        );
        cleanup(store, &mut self.record, self.child.as_mut())
    }
}

pub(crate) fn recover_command_group(store: &mut Store, id: i64) -> Result<(Claim, bool)> {
    let claim = Claim::acquire_owner(store, ProcessOwner::Command { command_id: id })?;
    let value = store.command(id)?;
    ensure!(
        !value.stop.as_ref().is_some_and(StopEvidence::confirmed),
        "command already reconciled"
    );
    if value.stop_requested.is_none() {
        store.request_command_stop(id, Outcome::Failed)?;
    }
    let Some(mut record) = value.process else {
        return Ok((claim, true));
    };
    if matches!(
        record.phase,
        ProcessPhase::Preparing | ProcessPhase::NeverExecuted
    ) {
        record.phase = ProcessPhase::NeverExecuted;
        store.save_process(&record)?;
        return Ok((claim, true));
    }
    let stopped = cleanup(store, &mut record, None)?;
    Ok((claim, stopped))
}
impl Drop for RunningProcess {
    fn drop(&mut self) {
        // Best-effort shutdown on caller error/unwind, never evidence for lease
        // release. Explicit stop/finish persists proof; otherwise recovery is required.
        if self.record.phase != ProcessPhase::GroupStopped {
            if let Some(child) = self.child.as_ref().filter(|child| peek_exit(child).is_ok()) {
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
                thread::spawn(move || {
                    let _claim = claim;
                    let _ = child.wait();
                });
            }
        }
    }
}

/// Explicit restart reconciliation. Never reruns the saved command. Unknown
/// identity, active owner or provider cleanup leaves the core lease in place.
pub fn recover(store: &mut Store, id: i64, provider: ProviderStop) -> Result<StopEvidence> {
    let _claim = Claim::acquire(store, id)?;
    let mut record = store
        .process(id)?
        .context("no supervised launch to recover")?;
    let attempt = store.attempt(id)?;
    ensure!(
        !attempt.stop.as_ref().is_some_and(StopEvidence::confirmed),
        "attempt already reconciled"
    );
    if matches!(
        record.phase,
        ProcessPhase::Preparing | ProcessPhase::NeverExecuted
    ) {
        never_executed(store, &mut record)?;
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

#[cfg(test)]
mod tests;
#[cfg(test)]
pub(crate) use tests::WriterObservationFixture;
