use super::*;
use serde_json::{json, Value};
#[path = "../../tests/support/unclassified_process.rs"]
mod unclassified_process;
use std::{
    io::BufRead,
    process::{Child, Command, Stdio},
    time::Instant,
};
use unclassified_process::UnclassifiedProcess;

struct HostProcess(Child, std::path::PathBuf);
impl Drop for HostProcess {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
        if let Ok(mut store) = sitta_core::Store::open(&self.1) {
            if let Ok(commands) = store.commands(1) {
                for command in commands
                    .into_iter()
                    .filter(|command| command.ended_ms.is_none())
                {
                    let _ = sitta_core::commands::recover(
                        &mut store,
                        command.id,
                        sitta_core::CommandStop::default(),
                    );
                }
            }
        }
    }
}

#[test]
#[ignore = "isolated subprocess entry point for signal handling"]
fn host_process() -> Result<()> {
    let directory = std::env::var("SITTA_SIGNAL_FIXTURE")?;
    run(vec![
        "timeline".into(),
        format!("{directory}/tasks.sqlite"),
        "1".into(),
        "--control".into(),
        format!("{directory}/runtime.json"),
    ])
}

fn exchange(
    host: &str,
    page: Option<&str>,
    token: Option<&str>,
    action: Option<Value>,
) -> Result<String> {
    let mut stream = TcpStream::connect(host)?;
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    let body = action.map(|a| a.to_string());
    write!(
        stream,
        "{} {} HTTP/1.1\r\nHost: {host}\r\n",
        if body.is_some() { "POST" } else { "GET" },
        if page.is_some() { "/api/control" } else { "/" }
    )?;
    if let Some(page) = page {
        write!(stream, "X-Sitta-Page: {page}\r\n")?;
    }
    if let Some(body) = &body {
        write!(stream,"Origin: http://{host}\r\nContent-Type: application/json\r\nX-Sitta-Token: {}\r\nContent-Length: {}\r\n", token.unwrap(), body.len())?;
    }
    write!(stream, "\r\n{}", body.unwrap_or_default())?;
    let mut response = String::new();
    stream.read_to_string(&mut response)?;
    ensure!(response.starts_with("HTTP/1.1 200"), "{response}");
    Ok(response.split_once("\r\n\r\n").unwrap().1.into())
}

#[test]
fn interrupt_and_terminate_stop_owned_writers_before_exiting() -> Result<()> {
    for (signal, unclassified) in [
        (libc::SIGINT, true),
        (libc::SIGTERM, true),
        (libc::SIGINT, false),
        (libc::SIGTERM, false),
    ] {
        let root = tempfile::tempdir()?;
        let workspace = root.path().join("workspace");
        std::fs::create_dir(&workspace)?;
        let database = root.path().join("tasks.sqlite");
        let mut store = sitta_core::Store::open(&database)?;
        let task = store.create_task("Signal shutdown fixture", &workspace)?;
        let source = json!({"role":"orchestrator","function":null,"model":{"provider":"openai","product":"codex","account":"fixture","model":"fixture"},"effort":"low","purpose":"work","instructions":"Fixture","reason":"Fixture"});
        // Begin at an already accepted host check, with no provider generation.
        let workflow = json!({"contract":3,"task_id":task.id,"revision":1,"team":task.crew,"checkpoint":1,
            "source":source,"active":null,"feedback":"","verification":null,
            "action":{"kind":"check","commands":[{"program":"/usr/bin/python3","directory":".","args":["-B","-c","import pathlib,time; pathlib.Path('started').touch(); time.sleep(2); pathlib.Path('late-write').touch(); time.sleep(30)"]}],"on_failure":source,"on_success":null}});
        let db = rusqlite::Connection::open(&database)?;
        let checkpoint = sitta_core::Checkpoint {
            id: 1,
            task_id: task.id,
            attempt_id: None,
            seq: None,
            created_ms: 0,
            workspace_revision: sitta_core::workspace_revision(&workspace)?,
            progress: sitta_core::Progress::default(),
            crew: task.crew,
        };
        db.execute(
            "INSERT INTO checkpoints VALUES(1,?1,?2)",
            rusqlite::params![task.id, serde_json::to_string(&checkpoint)?],
        )?;
        db.execute(
            "INSERT INTO orchestrations VALUES(?1,1,?2)",
            rusqlite::params![task.id, workflow.to_string()],
        )?;
        std::fs::write(
            root.path().join("runtime.json"),
            json!({"clients":[],"policy":{"revision":"fixture","models":[]}}).to_string(),
        )?;
        let mut child = HostProcess(
            Command::new(std::env::current_exe()?)
                .args([
                    "--exact",
                    "shutdown_tests::host_process",
                    "--ignored",
                    "--nocapture",
                ])
                .env("SITTA_SIGNAL_FIXTURE", root.path())
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .spawn()?,
            database.clone(),
        );
        let mut line = String::new();
        let mut errors = std::io::BufReader::new(child.0.stderr.take().unwrap());
        errors.read_line(&mut line)?;
        let host = line
            .split("http://")
            .nth(1)
            .context("missing server address")?
            .split('/')
            .next()
            .unwrap();
        let html = exchange(host, None, None, None)?;
        let page = html
            .split("content=\"")
            .nth(1)
            .unwrap()
            .split('"')
            .next()
            .unwrap();
        let control = || -> Result<Value> {
            Ok(serde_json::from_str(&exchange(
                host,
                Some(page),
                None,
                None,
            )?)?)
        };
        let initial = control()?;
        let token = initial["token"].as_str().unwrap();
        let state = &initial["state"];
        exchange(
            host,
            Some(page),
            Some(token),
            Some(
                json!({"action":"run","session":state["session"],"revision":state["revision"],"workflow_revision":state["workflow_revision"]}),
            ),
        )?;
        let deadline = Instant::now() + Duration::from_secs(10);
        while !workspace.join("started").exists() {
            // Per-call tasks reuse delegation; no command approval is needed.
            assert!(control()?["state"]["pending"].is_null());
            ensure!(
                Instant::now() < deadline,
                "writer did not start: {}; commands: {:?}",
                control()?,
                store.commands(task.id)?
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        let unclassified_process = unclassified.then(UnclassifiedProcess::start).transpose()?;
        assert_eq!(unsafe { libc::kill(child.0.id() as i32, signal) }, 0);
        loop {
            if let Some(status) = child.0.try_wait()? {
                assert!(status.success(), "{status}");
                break;
            }
            ensure!(Instant::now() < deadline, "host did not shut down");
            std::thread::sleep(Duration::from_millis(10));
        }
        let command = store.commands(task.id)?.pop().context("missing command")?;
        let stop = command.stop.as_ref().context("missing stop evidence")?;
        assert!(stop.owned_processes_stopped, "{stop:?}");
        assert!(stop.provider_finished, "{stop:?}");
        assert!(command.ended_ms.is_some());
        assert_eq!(command.outcome, Some(sitta_core::Outcome::Cancelled));
        if unclassified {
            assert!(!stop.external_writers_stopped, "{stop:?}");
        }
        // This host owns the command, not every process of the current user.
        // Other apps can make the external snapshot uncertain even in the case
        // without our orphan. That must retain the lease, never fail shutdown or
        // turn an unconfirmed result into a reusable workspace.
        assert_eq!(
            store.task(task.id)?.state,
            if stop.confirmed() {
                sitta_core::TaskState::Interrupted
            } else {
                sitta_core::TaskState::Blocked
            },
            "signal={signal}, unclassified={unclassified}: {stop:?}"
        );
        let retained: i64 = db.query_row(
            "SELECT COUNT(*) FROM command_leases WHERE task_id=?1 AND command_id=?2",
            rusqlite::params![task.id, command.id],
            |row| row.get(0),
        )?;
        assert_eq!(retained, i64::from(!stop.confirmed()), "{stop:?}");
        assert_eq!(command.final_revision.is_some(), stop.confirmed());
        std::thread::sleep(Duration::from_millis(2200));
        assert!(!workspace.join("late-write").exists());
        if let Some(process) = unclassified_process {
            process.finish()?;
        }
    }
    Ok(())
}
