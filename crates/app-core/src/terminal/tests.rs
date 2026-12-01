use super::*;
use crate::supervisor::tests::written;
use std::fs;
use std::time::Instant;

const TICK: Duration = Duration::from_millis(20);

fn fixture() -> Result<(tempfile::TempDir, Store, crate::Task)> {
    let root = tempfile::tempdir()?;
    let folder = root.path().join("workspace");
    fs::create_dir(&folder)?;
    let mut store = Store::open(&root.path().join("tasks.sqlite"))?;
    let task = store.create_task("Terminal", &folder)?;
    Ok((root, store, task))
}
fn shell(store: &mut Store, task_id: i64) -> Result<Terminal> {
    // Never read user startup files or run a subscription CLI in these tests.
    Terminal::spawn_shell(store, task_id, 80, 24, Path::new("/bin/zsh"), &["-f", "-i"])
}
fn until(mut check: impl FnMut() -> Result<bool>) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(15);
    while !check()? {
        ensure!(
            Instant::now() < deadline,
            "Terminal fixture did not become ready"
        );
        thread::sleep(TICK);
    }
    Ok(())
}
/// The PTY foreground group is a child job rather than the shell.
fn foreground_child(terminal: &Terminal) -> Result<bool> {
    terminal.call(|s| {
        // SAFETY: master owns a live PTY descriptor for this call.
        let foreground = unsafe { libc::tcgetpgrp(s.master.as_raw_fd()) };
        Ok(s.child
            .as_ref()
            .is_some_and(|child| foreground > 0 && foreground != child.id() as i32))
    })
}
fn send(terminal: &Terminal, bytes: &[u8]) -> Result<()> {
    let mut offset = 0;
    until(|| {
        offset += terminal.write(bytes[offset..].to_vec())?;
        Ok(offset == bytes.len())
    })
}

#[test]
fn output_is_bounded_raw_bytes_with_stale_cursor_and_restart_separation() -> Result<()> {
    let state = TerminalState {
        id: "one".into(),
        running: true,
        exit_code: None,
        signal: None,
        error: None,
    };
    let mut output = Output::default();
    let bytes: Vec<_> = (0..OUTPUT_LIMIT * 3).map(|n| (n % 256) as u8).collect();
    output.append(&bytes);
    assert_eq!(output.bytes.len(), OUTPUT_LIMIT);
    let first = output.read(state.clone(), 0)?;
    assert!(first.truncated);
    assert_eq!(first.offset, (bytes.len() - OUTPUT_LIMIT) as u64);
    assert_eq!(first.bytes, bytes[bytes.len() - OUTPUT_LIMIT..][..IO_LIMIT]);
    let next = output.read(state.clone(), first.next_offset)?;
    assert!(!next.truncated);
    assert_eq!(next.offset, first.next_offset);
    assert_eq!(
        next.bytes,
        bytes[next.offset as usize..next.next_offset as usize]
    );
    assert!(matches!(
        output
            .read(state, output.total + 1)
            .unwrap_err()
            .downcast_ref(),
        Some(StaleTerminal::Cursor)
    ));
    Ok(())
}

#[test]
fn foreground_background_and_stopped_jobs_are_owned_beyond_the_shell_group() -> Result<()> {
    let (_root, mut store, task) = fixture()?;
    let mut terminal = shell(&mut store, task.id)?;
    send(
        &terminal,
        b"print -r -- $$ > shell; /bin/sleep 30 & print -r -- $! > background\n",
    )?;
    let background: i32 = written(&task.workspace.join("background"));
    until(|| terminal.has_work())?;
    let shell: i32 = written(&task.workspace.join("shell"));
    // SAFETY: getpgid/getsid inspect PIDs and do not retain memory.
    assert_ne!(unsafe { libc::getpgid(background) }, shell);
    // SAFETY: getsid takes only the fixture PID.
    assert_eq!(unsafe { libc::getsid(background) }, shell);
    // SAFETY: the fixture owns this live PID; SIGSTOP exercises job cleanup.
    assert_eq!(unsafe { libc::kill(background, libc::SIGSTOP) }, 0);
    assert!(terminal.has_work()?);
    send(&terminal, b"/bin/sleep 30\n")?;
    until(|| foreground_child(&terminal))?;
    terminal.close()?;
    // No shell PID can be reused while its child handle remains owned. After
    // cleanup both original identities must be gone or unreaped zombies.
    assert!(!supervisor::terminal_test_alive(background)?);
    assert!(!supervisor::terminal_test_alive(shell)?);
    assert!(ensure_workspace_idle(&task.workspace).is_ok());
    Ok(())
}

#[test]
fn output_and_state_changes_notify_the_page_and_an_idle_shell_does_not() -> Result<()> {
    let (_root, mut store, task) = fixture()?;
    let notices = std::sync::Arc::new(std::sync::Mutex::new(0usize));
    let counted = notices.clone();
    let _subscription = store.observe_changes(move |change| {
        if change.kind == crate::changes::ChangeKind::Terminal {
            assert_eq!(change.tasks.as_deref(), Some(&[task.id][..]));
            *counted.lock().unwrap() += 1;
        }
    });
    let mut terminal = shell(&mut store, task.id)?;
    // The prompt may arrive in several bursts; then an idle shell, with no
    // output and no state change, sends nothing more.
    let mut settled = 0;
    until(|| {
        let now = *notices.lock().unwrap();
        let quiet = now > 0 && now == settled;
        settled = now;
        thread::sleep(TICK * 10);
        Ok(quiet)
    })?;
    thread::sleep(TICK * 10);
    assert_eq!(*notices.lock().unwrap(), settled);
    send(&terminal, b"print -r -- ready\n")?;
    until(|| Ok(*notices.lock().unwrap() > settled))?;
    send(&terminal, b"exit 3\n")?;
    until(|| Ok(!terminal.state()?.running))?;
    let read = terminal.read(0)?;
    assert!(String::from_utf8_lossy(&read.bytes).contains("ready"));
    assert_eq!(
        serde_json::to_value(&read)?["bytes"],
        crate::base64::encode(&read.bytes),
        "the page receives the bytes as base64"
    );
    terminal.close()?;
    Ok(())
}

#[test]
fn shell_exit_cleans_background_jobs_and_reports_exit_status() -> Result<()> {
    let (_root, mut store, task) = fixture()?;
    let mut terminal = shell(&mut store, task.id)?;
    send(
        &terminal,
        b"unsetopt HUP CHECK_JOBS; /bin/sleep 30 & print -r -- $! > child; exit 7\n",
    )?;
    let child: i32 = written(&task.workspace.join("child"));
    until(|| Ok(!terminal.state()?.running))?;
    assert_eq!(terminal.state()?.exit_code, Some(7));
    assert!(!terminal.has_work()?);
    assert!(!supervisor::terminal_test_alive(child)?);
    assert!(terminal.write(b"echo stale\n".to_vec()).is_err());
    terminal.close()?;
    Ok(())
}

#[test]
fn terminal_servers_have_an_owner_and_reject_stale_process_identities() -> Result<()> {
    let (_root, mut store, task) = fixture()?;
    fs::write(task.workspace.join("server.py"), "import socket,time\ns=socket.socket();s.bind(('127.0.0.1',0));s.listen()\nopen('port','w').write(str(s.getsockname()[1]))\nwhile True: time.sleep(.05)\n")?;
    let mut terminal = shell(&mut store, task.id)?;
    send(&terminal, b"/usr/bin/python3 server.py &\n")?;
    let port: u16 = written(&task.workspace.join("port"));
    let servers = terminal.servers()?;
    let server = servers
        .iter()
        .find(|s| s.endpoints.iter().any(|e| e.port == port))
        .context("missing server")?;
    assert!(matches!(server.owner, crate::ServerOwner::Terminal));
    assert!(server.reference.attempt_id.is_none() && server.role.is_none());
    assert_eq!(
        server.reference.terminal_id.as_deref(),
        Some(terminal.id.as_str())
    );
    let mut stale = server.reference.process.clone();
    stale.started_microseconds += 1;
    assert!(terminal.stop_server(stale).is_err());
    terminal.stop_server(server.reference.process.clone())?;
    assert!(terminal.servers()?.is_empty());
    terminal.close()?;
    Ok(())
}

#[test]
fn hidden_output_drains_with_a_bound_and_never_enters_agent_history() -> Result<()> {
    let (_root, mut store, task) = fixture()?;
    let mut terminal = shell(&mut store, task.id)?;
    send(&terminal, br#"print -r -- 'private-terminal-payload'; /usr/bin/python3 -c 'import os; os.write(1, b"Z" * 1800000)'; print done > ready
"#)?;
    // No output reads while the command runs: the worker must drain it itself.
    if let Err(error) = until(|| Ok(task.workspace.join("ready").exists())) {
        let output = terminal.read(0)?;
        anyhow::bail!(
            "{error}; state={:?}; tail={}",
            output.state,
            String::from_utf8_lossy(&output.bytes[..output.bytes.len().min(256)])
        );
    }
    let output = terminal.read(0)?;
    assert!(output.truncated && output.bytes.len() <= IO_LIMIT);
    assert!(output.next_offset > OUTPUT_LIMIT as u64);
    assert!(terminal.write(vec![0; IO_LIMIT + 1]).is_err());
    let history = serde_json::to_string(&store.thread_open(task.id, 50)?)?;
    let events: String = store.db.query_row(
        "SELECT coalesce(group_concat(data),'') FROM events",
        [],
        |row| row.get(0),
    )?;
    assert!(!history.contains("private-terminal-payload"));
    assert!(!events.contains("private-terminal-payload"));
    terminal.close()?;
    Ok(())
}

#[test]
fn workspace_mutation_waits_for_cleanup_and_unmatched_lifetimes_reconcile() -> Result<()> {
    let (_root, mut store, task) = fixture()?;
    let mut terminal = shell(&mut store, task.id)?;
    assert!(ensure_workspace_idle(&task.workspace).is_err());
    assert!(store.trash_task(task.id).is_err());
    terminal.close()?;
    store.trash_task(task.id)?;
    store.restore_task(task.id)?;
    store::audit(
        &store.db,
        task.id,
        None,
        "terminal_opened",
        &serde_json::json!({"id":"old-host", "workspace":task.workspace}),
    )?;
    reconcile(&store)?;
    reconcile(&store)?;
    let closed: i64 = store.db.query_row("SELECT count(*) FROM events WHERE kind='terminal_closed' AND json_extract(data,'$.id')='old-host'", [], |r| r.get(0))?;
    assert_eq!(closed, 1);
    Ok(())
}

#[test]
fn lifetime_queries_search_only_terminal_events_in_every_store() -> Result<()> {
    let (root, store, _task) = fixture()?;
    // A store from a build without the index gains it when it opens.
    store.db.execute_batch("DROP INDEX events_terminal")?;
    drop(store);
    let store = Store::open(&root.path().join("tasks.sqlite"))?;
    for (sql, parameters) in [(OPENED_BY, vec![0i64]), (UNCLOSED, Vec::new())] {
        let mut plan = store.db.prepare(&format!("EXPLAIN QUERY PLAN {sql}"))?;
        let steps = plan
            .query_map(rusqlite::params_from_iter(parameters), |r| {
                r.get::<_, String>(3)
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        // The outer rows and the correlated close lookup both seek the index.
        let tables: Vec<_> = steps
            .iter()
            .filter(|s| s.starts_with("SCAN") || s.starts_with("SEARCH"))
            .collect();
        assert_eq!(tables.len(), 2, "{steps:?}");
        assert!(
            tables
                .iter()
                .all(|s| s.starts_with("SEARCH") && s.contains("INDEX events_terminal")),
            "{steps:?}"
        );
    }
    Ok(())
}

#[test]
fn exec_replacement_is_foreground_work_without_a_new_pid_or_group() -> Result<()> {
    let (_root, mut store, task) = fixture()?;
    let mut terminal = shell(&mut store, task.id)?;
    send(&terminal, b"print -r -- $$ > pid; exec /bin/sleep 30\n")?;
    let pid: i32 = written(&task.workspace.join("pid"));
    until(|| terminal.has_work())?;
    assert!(
        !foreground_child(&terminal)?,
        "exec replacement keeps the shell's PID and group"
    );
    // SAFETY: both functions inspect the fixture's retained, unreaped PID.
    assert_eq!(unsafe { libc::getpgid(pid) }, pid);
    // SAFETY: getsid only inspects the fixture PID.
    assert_eq!(unsafe { libc::getsid(pid) }, pid);
    terminal.close()?;
    Ok(())
}

#[test]
fn hardlink_aliases_of_the_shell_executable_are_idle_at_the_prompt() -> Result<()> {
    let (_root, mut store, task) = fixture()?;
    let executable = task.workspace.join("shell-binary");
    let alias = task.workspace.join("shell-alias");
    crate::test_support::fixture_cache::compiled_copy(
        &executable,
        r#"
#include <stdio.h>
#include <unistd.h>
int main(void) {
    FILE *ready = fopen("prompt-ready", "w");
    if (!ready) return 1;
    fclose(ready);
    char bytes[256];
    while (read(STDIN_FILENO, bytes, sizeof bytes) > 0) {}
    return 0;
}
"#,
    )?;
    fs::hard_link(&executable, &alias)?;
    let mut terminal = Terminal::spawn_shell(&mut store, task.id, 80, 24, &alias, &[])?;
    if let Err(error) = until(|| Ok(task.workspace.join("prompt-ready").exists())) {
        let output = terminal.read(0)?;
        anyhow::bail!(
            "{error}: {:?} {}",
            output.state,
            String::from_utf8_lossy(&output.bytes[..output.bytes.len().min(512)])
        );
    }
    assert!(!terminal.has_work()?);
    terminal.close()?;
    Ok(())
}

#[test]
fn an_unlinked_exec_program_remains_interruptible_and_reaped() -> Result<()> {
    let (_root, mut store, task) = fixture()?;
    let executable = task.workspace.join("waiting");
    crate::test_support::fixture_cache::compiled_copy(
        &executable,
        r#"
#include <signal.h>
#include <stdio.h>
#include <unistd.h>
int main(void) {
    signal(SIGINT, SIG_DFL);
    FILE *ready = fopen("unlinked-ready", "w");
    if (!ready) return 1;
    fclose(ready);
    for (;;) pause();
}
"#,
    )?;
    let mut terminal = shell(&mut store, task.id)?;
    send(&terminal, b"exec ./waiting\n")?;
    until(|| Ok(task.workspace.join("unlinked-ready").exists()))?;
    assert!(terminal.has_work()?);
    fs::remove_file(executable)?;
    assert!(
        terminal.has_work()?,
        "unknown executable remains active for quit"
    );
    assert_eq!(
        terminal.write(vec![3])?,
        1,
        "advisory lookup must not block Ctrl-C"
    );
    until(|| Ok(!terminal.state()?.running))?;
    assert_eq!(terminal.state()?.signal, Some(libc::SIGINT));
    terminal.close()?;
    Ok(())
}

#[test]
fn a_helper_detached_from_the_shell_is_idle_but_still_stopped() -> Result<()> {
    let (_root, mut store, task) = fixture()?;
    let mut terminal = shell(&mut store, task.id)?;
    // The subshell exits at once, so launchd adopts the helper inside the
    // session, as a prompt's git status daemon is.
    send(
        &terminal,
        b"( /bin/sleep 30 & print -r -- $! > helper ); print -r -- done > ready\n",
    )?;
    until(|| Ok(task.workspace.join("ready").exists()))?;
    let helper: i32 = written(&task.workspace.join("helper"));
    until(|| Ok(!terminal.has_work()?))?;
    terminal.close()?;
    assert!(!supervisor::terminal_test_alive(helper)?);
    Ok(())
}

#[test]
fn a_session_with_unread_output_still_stops() -> Result<()> {
    let (_root, mut store, task) = fixture()?;
    let mut terminal = shell(&mut store, task.id)?;
    // A foreground job that ignores hangup keeps the PTY full until it is
    // killed. The exiting shell then waits for that output to be read, which
    // cleanup must keep doing while it waits for the session to stop.
    send(
        &terminal,
        b"print -r -- ok > ready; /bin/sh -c 'trap \"\" HUP TERM; exec /usr/bin/yes'\n",
    )?;
    until(|| Ok(task.workspace.join("ready").exists()))?;
    until(|| foreground_child(&terminal))?;
    let started = Instant::now();
    terminal.close()?;
    assert!(started.elapsed() < Duration::from_secs(4));
    Ok(())
}

#[test]
fn pty_descriptors_close_on_exec_from_creation() -> Result<()> {
    let (master, slave) = open_pty(100, 30)?;
    for file in [&master, &slave] {
        // SAFETY: F_GETFD only reads the flags of a live owned descriptor.
        let flags = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETFD) };
        assert!(flags != -1 && flags & libc::FD_CLOEXEC != 0);
    }
    let mut size = libc::winsize {
        ws_row: 0,
        ws_col: 0,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // SAFETY: size has the TIOCGWINSZ layout and the slave is live.
    let read = unsafe { libc::ioctl(slave.as_raw_fd(), libc::TIOCGWINSZ, &mut size) };
    assert_eq!(read, 0);
    assert_eq!((size.ws_col, size.ws_row), (100, 30));
    Ok(())
}

#[test]
fn a_refresh_error_clears_once_the_terminal_reads_again() -> Result<()> {
    let (_root, mut store, task) = fixture()?;
    let mut terminal = shell(&mut store, task.id)?;
    // Stand in for one failed read while the shell keeps running.
    terminal.call(|s| {
        s.state.error = Some("Could not read terminal output".into());
        Ok(())
    })?;
    until(|| Ok(terminal.state()?.error.is_none()))?;
    assert!(terminal.state()?.running);
    terminal.close()
}

#[test]
fn a_setuid_program_in_the_terminal_still_lists_and_closes() -> Result<()> {
    let (_root, mut store, task) = fixture()?;
    let mut terminal = shell(&mut store, task.id)?;
    send(&terminal, b"/usr/bin/top -l 0 -s 5 >/dev/null\n")?;
    until(|| foreground_child(&terminal))?;
    assert!(terminal.servers()?.is_empty());
    assert!(terminal.has_work()?);
    terminal.close()
}
