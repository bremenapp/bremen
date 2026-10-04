//! Explicit developer host for completed Git tasks. It uses the same bounded
//! command supervisor as application hosts; it does not run a model or merge PRs.
use anyhow::{ensure, Context, Result};
use sitta_core::{
    orchestration::{Active, Host},
    publication, *,
};
use std::{
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

static CANCELLED: AtomicBool = AtomicBool::new(false);
extern "C" fn interrupt(_: i32) {
    CANCELLED.store(true, Ordering::SeqCst);
}
struct Publisher;
impl Host for Publisher {
    fn command_permission(
        &mut self,
        request: &CommandRequest,
    ) -> Result<Option<CommandPermission>> {
        eprintln!(
            "Publication command: {} {:?}",
            request.program.display(),
            request.args
        );
        Ok(Some(CommandPermission {
            policy_revision: "explicit-publish-cli-v1".into(),
            allowed: !CANCELLED.load(Ordering::SeqCst),
            reason:
                "The operator explicitly invoked run/resume for the inspected publication plan."
                    .into(),
        }))
    }
    fn command_stop(&mut self, command: &CommandRun) -> Result<CommandStop> {
        let acknowledged = command
            .process
            .as_ref()
            .is_some_and(|p| p.exit_code == Some(0) && p.exit_signal.is_none())
            && !CANCELLED.load(Ordering::SeqCst);
        // This example requires reviewed Git/gh transport and credential helpers
        // that do not launch detached task writers. A failed/cancelled operation
        // stays leased until an operator confirms cleanup with recover.
        Ok(CommandStop { command_id: Some(command.id), external_writers_stopped: acknowledged, detail: if acknowledged { "Reviewed synchronous Git/GitHub request acknowledged completion; no detached task writer is configured." } else { "Remote completion or external writer cleanup is unknown; inspect the command and remote before recovery." }.into() })
    }
    fn cancelled(&mut self, _: Active) -> Result<bool> {
        Ok(CANCELLED.load(Ordering::SeqCst))
    }
}
fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().collect();
    ensure!(args.len() == 5, "usage: publish prepare DATABASE TASK_ID REQUEST_JSON | run/resume DATABASE PUBLICATION_ID GH_BINARY | recover DATABASE COMMAND_ID --writers-stopped");
    let mut store = Store::open(Path::new(&args[2]))?;
    let id: i64 = args[3].parse()?;
    match args[1].as_str() {
        "prepare" => {
            let request: PublicationRequest = serde_json::from_slice(&std::fs::read(&args[4])?)?;
            let status = store.git_delivery_status(id)?;
            let value = store.prepare_publication(&status, request)?;
            println!("{}", serde_json::to_string_pretty(&value)?);
        }
        "run" | "resume" => {
            let value = store.publication(id)?;
            eprintln!(
                "Publish task {} to {}: {} -> {}",
                value.task_id, value.remote_url, value.review.task_branch, value.request.base
            );
            if args[1] == "resume" {
                store.resume_publication(id)?;
            }
            unsafe {
                libc::signal(libc::SIGINT, interrupt as *const () as libc::sighandler_t);
            }
            let value = publication::publish(&mut store, id, Path::new(&args[4]), &mut Publisher)?;
            println!("{}", serde_json::to_string_pretty(&value)?);
            let pr = value
                .pull_request
                .context("publication has no observed PR")?;
            eprintln!("PR: {} ({})", pr.url, pr.state);
        }
        "recover" => {
            ensure!(
                args[4] == "--writers-stopped",
                "recovery requires confirmation that this command's external writers stopped"
            );
            let run = store.command(id)?;
            ensure!(
                run.publication.is_some(),
                "this example only recovers publication commands"
            );
            let value = commands::recover(&mut store, id, CommandStop { command_id: Some(id), external_writers_stopped: true, detail: "Operator inspected this publication command and confirmed all external writers stopped.".into() })?;
            println!("{}", serde_json::to_string_pretty(&value)?);
        }
        _ => anyhow::bail!("unknown publication action"),
    }
    Ok(())
}
