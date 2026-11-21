//! Metadata CLI processes: how many a read starts, how they start, and who
//! owns them until they end.
use super::Provider;
use crate::supervisor::{self, ProcessCommand};
use anyhow::{Context, Result};
use std::cell::Cell;
use std::io;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::Instant;

thread_local! {
    static PROCESSES: Cell<Option<u32>> = const { Cell::new(None) };
}

/// Counts app-owned CLI launches, not processes started internally by a CLI.
pub(crate) struct MetadataProbe {
    provider: Provider,
    operation: &'static str,
    started: Instant,
    previous: Option<u32>,
    result: &'static str,
}

impl MetadataProbe {
    pub(crate) fn start(provider: Provider, operation: &'static str) -> Self {
        Self {
            provider,
            operation,
            started: Instant::now(),
            previous: PROCESSES.replace(Some(0)),
            result: "error",
        }
    }

    pub(crate) fn finish<T>(mut self, result: anyhow::Result<T>) -> anyhow::Result<T> {
        if result.is_ok() {
            self.result = "ok";
        }
        result
    }
}

impl Drop for MetadataProbe {
    fn drop(&mut self) {
        let processes = PROCESSES.get().unwrap_or(0);
        PROCESSES.set(self.previous.map(|count| count + processes));
        crate::diagnostic!(
            "metadata",
            "provider={} operation={} elapsed_ms={} processes={} result={}",
            self.provider.identity().0,
            self.operation,
            self.started.elapsed().as_millis(),
            processes,
            self.result
        );
    }
}

pub(crate) fn spawn(command: &mut Command) -> io::Result<Child> {
    let child = command.spawn()?;
    PROCESSES.set(PROCESSES.get().map(|count| count + 1));
    Ok(child)
}

/// Starts a metadata CLI in its own process group with piped standard streams.
pub(crate) fn spawn_piped(spec: ProcessCommand, workspace: &Path) -> io::Result<Child> {
    let mut command = Command::new(&spec.program);
    command
        .args(spec.args)
        .envs(spec.env)
        .current_dir(workspace)
        .process_group(0)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for name in spec.env_remove {
        command.env_remove(name);
    }
    spawn(&mut command)
}

/// Owns a metadata CLI until `stop` confirms that it ended. Dropping it kills
/// the process group and reaps the child in the background.
pub(crate) struct MetadataProcess(Option<Child>);
impl MetadataProcess {
    pub(crate) fn new(child: Child) -> Self {
        Self(Some(child))
    }
    pub(crate) fn stop(mut self) -> Result<()> {
        supervisor::stop_utility_child(self.0.as_mut().context("Missing metadata process")?)?;
        self.0.take();
        Ok(())
    }
}
impl Drop for MetadataProcess {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            if supervisor::peek_exit(&child).is_ok() {
                // SAFETY: kill takes no pointers. The unreaped child or verified process
                // identity still anchors this owned process group; std only signals one child.
                unsafe {
                    libc::kill(-(child.id() as i32), libc::SIGKILL);
                }
            }
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        }
    }
}

#[cfg(test)]
pub(crate) fn process_count() -> u32 {
    PROCESSES.get().unwrap_or(0)
}
