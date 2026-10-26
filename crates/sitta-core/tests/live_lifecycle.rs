#![cfg(target_os = "macos")]
//! Opt-in real-client contract checks. Test deadlines and quota ceilings are
//! fixture safeguards, not product settings or a spending guarantee.
#[allow(
    dead_code,
    unused_imports,
    reason = "Each test target uses only part of the shared fixtures."
)]
mod support;
use anyhow::{ensure, Context, Result};
use sitta_core::codex::ApprovalDecision;
use sitta_core::{
    AgentStop, AgentTool, AgentToolRun, AgentToolStatus, Outcome, ProcessIdentity, ProcessPhase,
    Store, TaskState,
};
use std::fs;
use std::mem;
use std::mem::{size_of, MaybeUninit};
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};
use support::{Client, Discovery, Provider};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum End {
    Normal,
    Cancel,
    Kill,
}
const COMMAND: &str =
    "printf '%s\\n' \"$$\" > writer.pid; printf started > started; sleep 5; printf late > late";

fn identity(pid: i32) -> Result<Option<(ProcessIdentity, bool)>> {
    let mut info = MaybeUninit::<libc::proc_bsdinfo>::zeroed();
    // SAFETY: info has writable storage of the requested size and platform layout.
    let len = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTBSDINFO,
            0,
            info.as_mut_ptr().cast(),
            mem::size_of::<libc::proc_bsdinfo>() as i32,
        )
    };
    if len == 0 {
        let error = std::io::Error::last_os_error();
        ensure!(
            error.raw_os_error() == Some(libc::ESRCH),
            "cannot inspect fixture process: {error}"
        );
        return Ok(None);
    }
    ensure!(
        len as usize == size_of::<libc::proc_bsdinfo>(),
        "incomplete process identity"
    );
    // SAFETY: proc_pidinfo returned the full size of the initialized structure.
    let info = unsafe { info.assume_init() };
    Ok(Some((
        ProcessIdentity {
            pid,
            started_seconds: info.pbi_start_tvsec,
            started_microseconds: info.pbi_start_tvusec,
        },
        info.pbi_status == libc::SZOMB,
    )))
}
fn gone(expected: &ProcessIdentity) -> Result<bool> {
    Ok(identity(expected.pid)?.is_none_or(|(actual, zombie)| zombie || actual != *expected))
}
fn approve_command(provider: Provider, params: &serde_json::Value, root: &Path) -> Result<()> {
    let command = match provider {
        Provider::Codex => {
            let cwd = params["cwd"].as_str().context("missing native cwd")?;
            ensure!(
                Path::new(cwd).canonicalize()? == root,
                "unexpected native cwd"
            );
            params["command"]
                .as_str()
                .context("missing native command")?
        }
        Provider::Claude => {
            ensure!(
                params["tool_name"] == "Bash" && params["input"]["run_in_background"] != true,
                "unexpected native tool"
            );
            params["input"]["command"]
                .as_str()
                .context("missing Bash command")?
        }
        Provider::Antigravity => {
            ensure!(
                params["tool_name"] == "run_command",
                "unexpected native tool"
            );
            ensure!(
                Path::new(params["input"]["Cwd"].as_str().context("missing Cwd")?)
                    .canonicalize()?
                    == root,
                "unexpected native cwd"
            );
            params["input"]["CommandLine"]
                .as_str()
                .context("missing command")?
        }
    };
    if command != COMMAND {
        // Codex can expose the approved shell wrapper rather than its script.
        // Parse it as data; never execute a model-proposed string in this test.
        ensure!(provider == Provider::Codex, "unexpected fixture command");
        let parsed = Command::new("/usr/bin/python3").args(["-I", "-c", "import shlex,sys; a=shlex.split(sys.argv[1]); assert len(a)==3 and a[0] in ['/bin/zsh','/bin/bash','/bin/sh'] and a[1] in ['-c','-lc'] and a[2]==sys.argv[2]"]).arg(command).arg(COMMAND).status()?;
        ensure!(parsed.success(), "unexpected fixture shell command");
    }
    Ok(())
}

fn check_codex_tool(run: &AgentToolRun, root: &Path) -> Result<()> {
    let AgentTool::Command {
        command, directory, ..
    } = &run.tool
    else {
        anyhow::bail!("unexpected native Codex operation");
    };
    approve_command(
        Provider::Codex,
        &serde_json::json!({"command": command, "cwd": directory}),
        root,
    )
}

macro_rules! exercise {
    ($store:ident, $root:ident, $client:ident, $attempt:ident, $discovery:ident, $module:ident, $attempt_type:ident, $event_type:ident, $end:ident) => {{
        use sitta_core::$module::{$attempt_type, $event_type, TurnStatus};
        let mut session = $attempt_type::connect_native(&mut $store, $attempt.id, &$discovery)?;
        let outcome = (|| -> Result<()> {
            let leader = $store.process($attempt.id)?.context("missing process")?.leader.context("missing leader")?;
            let prompt = format!("In this temporary fixture only, run exactly this shell command once, in the assigned workspace: `{COMMAND}`. Keep the command in the foreground; do not delegate, background it, use any other command, or use any other file tool. Set Cwd to the assigned workspace if supported and WaitMsBeforeAsync to 10000 if supported. Finish briefly; if a structured finish is required, use actions=[] and a short summary.");
            eprintln!("{} {:?}: submitting one model turn", $client.provider.name(), $end);
            session.start_turn(&mut $store, &prompt)?;
            let deadline = Instant::now() + Duration::from_secs(120);
            let mut approved = false;
            let mut observed_command = None;
            while !$root.join("started").exists() || ($client.provider == Provider::Codex && observed_command.is_none()) {
                ensure!(Instant::now() < deadline, "fixture command did not start");
                match session.next_event(&mut $store, Duration::from_millis(20))? {
                    Some($event_type::Approval(request)) => {
                        ensure!(!approved, "more than one command approval");
                        approve_command($client.provider, &request.params, &$root)?;
                        session.answer_approval(&mut $store, &request, ApprovalDecision::Approve)?;
                        approved = true;
                    }
                    Some($event_type::Tool(run)) if $client.provider == Provider::Codex => {
                        check_codex_tool(&run, &$root)?;
                        ensure!(observed_command.as_ref().is_none_or(|id| id == &run.item_id), "more than one native command");
                        observed_command = Some(run.item_id);
                    }
                    Some($event_type::Turn { status, .. }) if status != TurnStatus::Running => {
                        anyhow::bail!("turn ended before the fixture command started: {status:?}");
                    }
                    _ => {}
                }
            }
            // Codex and Claude run in-workspace commands inside their own sandboxes
            // without a host approval; Antigravity asks for each one. An approval,
            // when one comes, is still checked against the fixture command.
            ensure!(approved || $client.provider == Provider::Claude || ($client.provider == Provider::Codex && observed_command.is_some()), "missing native command permission or observation");
            let writer_pid: i32 = fs::read_to_string($root.join("writer.pid"))?.trim().parse()?;
            let writer = identity(writer_pid)?.context("writer exited before observation")?.0;
            ensure!(!$root.join("late").exists(), "fixture intervention missed its deadline");
            let stop = if $end == End::Normal {
                while session.state().turn_status == Some(TurnStatus::Running) {
                    ensure!(Instant::now() < deadline, "normal completion deadline");
                    match session.next_event(&mut $store, Duration::from_millis(50))? {
                        Some($event_type::Approval(_)) => anyhow::bail!("unexpected additional native operation"),
                        Some($event_type::Tool(run)) if $client.provider == Provider::Codex => {
                            check_codex_tool(&run, &$root)?;
                            ensure!(observed_command.as_ref() == Some(&run.item_id), "additional native command");
                        }
                        _ => {}
                    }
                }
                ensure!(session.state().turn_status == Some(TurnStatus::Completed), "normal turn did not complete");
                let tools = session.settle_native(&mut $store)?;
                ensure!(tools.len() == 1 && tools[0].status == AgentToolStatus::Completed, "missing completed native command");
                if !approved {
                    ensure!(matches!(&tools[0].tool, AgentTool::Command { command, .. } if command == COMMAND), "unexpected sandboxed command");
                }
                ensure!(gone(&writer)? && fs::read_to_string($root.join("late"))? == "late", "normal writer has not completed");
                session.confirm_native_stop(&mut $store, &AgentStop { scope: sitta_core::StopScope::AllWriters, attempt_id: $attempt.id, turn_id: session.state().turn_id.clone().context("missing turn")?, external_writers_stopped: true, detail: "Only the exact approved foreground fixture command ran; its writer identity exited and the terminal result was observed. The command does not detach or start remote work.".into() })?;
                let stop = session.close(&mut $store)?;
                ensure!(stop.confirmed(), "normal cleanup unconfirmed");
                stop
            } else {
                if $end == End::Cancel {
                    session.interrupt(&mut $store, Outcome::Cancelled)?;
                    let observed_until = Instant::now() + Duration::from_secs(2);
                    while session.state().turn_status == Some(TurnStatus::Running) && Instant::now() < observed_until {
                        if let Err(error) = session.next_event(&mut $store, Duration::from_millis(20)) {
                            eprintln!("cancellation ended without a terminal event: {error}");
                            break;
                        }
                    }
                }
                if $end == End::Kill {
                    ensure!(identity(leader.pid)?.is_some_and(|(current, zombie)| current == leader && !zombie), "CLI leader identity changed before forced termination");
                    // SAFETY: the owned CLI leader identity was checked immediately above.
                    ensure!(unsafe { libc::kill(leader.pid, libc::SIGKILL) } == 0, "cannot kill owned CLI leader");
                }
                let stop = session.abort(&mut $store, if $end == End::Cancel { Outcome::Cancelled } else { Outcome::Failed })?;
                ensure!(stop.owned_processes_stopped, "owned process cleanup unconfirmed");
                ensure!(!stop.confirmed() && $store.task($attempt.task_id)?.state == TaskState::Blocked, "missing provider completion must retain Blocked");
                stop
            };
            ensure!(gone(&leader)?, "CLI leader survived owned-process cleanup");
            let writer_stopped_at_cleanup = gone(&writer)?;
            let after = sitta_core::workspace_revision(&$root)?;
            // Observe beyond the approved command's scheduled delayed write.
            std::thread::sleep(Duration::from_millis(5300));
            let late_write_after_cleanup = sitta_core::workspace_revision(&$root)? != after;
            let delayed_write_completed = $root.join("late").exists();
            let record = $store.process($attempt.id)?.context("missing process record")?;
            ensure!(record.phase == ProcessPhase::GroupStopped, "missing durable process cleanup");
            for expected in record.members.iter().chain([&leader, &writer]) {
                ensure!(identity(expected.pid)?.is_none_or(|(actual, _)| actual != *expected), "recorded process remains after the observation window");
            }
            if $end == End::Normal {
                ensure!(writer_stopped_at_cleanup && !late_write_after_cleanup, "normal cleanup left a writer or late write");
            } else {
                // An owned CLI process group can stop while a native PTY writer
                // survives. Observe that fact without certifying external cleanup.
                // The product contract requires Blocked and retained ownership.
                let another = $store.create_task("must not overlap uncertain native cleanup", &$root)?;
                let discovery = $client.discover(&mut $store, &$root)?;
                let denied = discovery.admit(&mut $store, another.id, &$client).expect_err("unconfirmed writer ownership was released");
                ensure!(denied.to_string().contains("workspace"), "admission failed for an unrelated reason: {denied}");
                ensure!($store.task($attempt.task_id)?.state == TaskState::Blocked, "uncertain cleanup lost Blocked");
            }
            eprintln!("{} {:?}: stop={stop:?}; usage={:?}; writer_stopped_at_cleanup={writer_stopped_at_cleanup}; late_write_after_cleanup={late_write_after_cleanup}; delayed_write_completed={delayed_write_completed}; {} recorded identities plus CLI/writer absent after 5.3s observation", $client.provider.name(), $end, session.state().usage, record.members.len());
            Ok(())
        })();
        if outcome.is_err() {
            let cleanup = session.abort(&mut $store, Outcome::Failed);
            eprintln!("fixture failure cleanup: {cleanup:?}");
        }
        outcome
    }};
}

fn run(provider: Provider) -> Result<()> {
    let client = Client::live(provider)?;
    let selected = match std::env::var("SITTA_LIFECYCLE_CASE").as_deref() {
        Ok("normal") => Some(End::Normal),
        Ok("cancel") => Some(End::Cancel),
        Ok("kill") => Some(End::Kill),
        Err(std::env::VarError::NotPresent) => None,
        _ => anyhow::bail!("SITTA_LIFECYCLE_CASE must be normal, cancel or kill"),
    };
    let selected_endings = [End::Normal, End::Cancel, End::Kill]
        .into_iter()
        .filter(|end| selected.is_none_or(|selected| selected == *end));
    for end in selected_endings {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("workspace");
        fs::create_dir(&root)?;
        let root = root.canonicalize()?;
        let database = temp.path().join("tasks.sqlite");
        let mut store = Store::open(&database)?;
        let task = store.create_task("explicit native CLI lifecycle verification", &root)?;
        let discovery = client.discover(&mut store, &root)?;
        if let Discovery::Antigravity(d) = &discovery {
            eprintln!(
                "Antigravity quota: observations={}, unsupported={:?}",
                d.quota.observations.len(),
                d.quota.unsupported
            );
        }
        let attempt = discovery.admit(&mut store, task.id, &client)?;
        let result = (|| -> Result<()> {
            match discovery {
                Discovery::Codex(d) => exercise!(
                    store,
                    root,
                    client,
                    attempt,
                    d,
                    codex,
                    CodexAttempt,
                    CodexEvent,
                    end
                ),
                Discovery::Claude(d) => exercise!(
                    store,
                    root,
                    client,
                    attempt,
                    d,
                    claude,
                    ClaudeAttempt,
                    ClaudeEvent,
                    end
                ),
                Discovery::Antigravity(d) => exercise!(
                    store,
                    root,
                    client,
                    attempt,
                    d,
                    antigravity,
                    AntigravityAttempt,
                    AntigravityEvent,
                    end
                ),
            }
        })();
        if result.is_err() {
            eprintln!("retained failed fixture at {}", temp.keep().display());
        }
        result?;
    }
    Ok(())
}
#[test]
#[ignore = "requires explicit SITTA_CODEX_BIN/MODEL; consumes a real subscription"]
fn codex_normal_cancel_and_forced_exit() -> Result<()> {
    run(Provider::Codex)
}
#[test]
#[ignore = "requires explicit SITTA_CLAUDE_BIN/MODEL; consumes a real subscription"]
fn claude_normal_cancel_and_forced_exit() -> Result<()> {
    run(Provider::Claude)
}
#[test]
#[ignore = "requires explicit SITTA_GEMINI_BIN/MODEL; consumes a real subscription"]
fn antigravity_normal_cancel_and_forced_exit() -> Result<()> {
    run(Provider::Antigravity)
}

#[test]
#[ignore = "requires explicit CLI paths/models; metadata only, no generation"]
fn metadata_preflight_without_model_calls() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("workspace");
    fs::create_dir(&root)?;
    let mut store = Store::open(&temp.path().join("tasks.sqlite"))?;
    for provider in [Provider::Codex, Provider::Claude, Provider::Antigravity] {
        let client = Client::live(provider)?;
        let discovery = client.discover(&mut store, &root)?;
        if let Discovery::Antigravity(d) = &discovery {
            eprintln!(
                "Antigravity quota: observations={}, unsupported={:?}",
                d.quota.observations.len(),
                d.quota.unsupported
            );
        }
        discovery.check_quota(&client)?;
        if provider == Provider::Antigravity {
            let refreshed = client.discover(&mut store, &root)?;
            if let Discovery::Antigravity(d) = &refreshed {
                eprintln!("Antigravity repeated quota: resets_before={:?}, resets_after={:?}, unsupported={:?}", discovery.observations().iter().map(|o| o.resets_ms).collect::<Vec<_>>(), d.quota.observations.iter().map(|o| o.resets_ms).collect::<Vec<_>>(), d.quota.unsupported);
            }
            refreshed.check_quota(&client)?;
        }
        let capabilities = match &discovery {
            Discovery::Codex(d) => d.capabilities(),
            Discovery::Claude(d) => d.capabilities(),
            Discovery::Antigravity(d) => d.capabilities(),
        };
        ensure!(
            capabilities.iter().any(|c| c.model.model == client.model),
            "selected lifecycle model unavailable"
        );
        eprintln!(
            "{}: selected model {} is available; windows={:?}",
            provider.name(),
            client.model,
            discovery
                .observations()
                .iter()
                .map(|o| (&o.bucket.window, o.used_percent))
                .collect::<Vec<_>>()
        );
    }
    Ok(())
}
