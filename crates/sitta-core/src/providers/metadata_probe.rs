use super::Provider;
use std::cell::Cell;
use std::io;
use std::process::{Child, Command};
use std::time::Instant;

thread_local! {
    static PROCESSES: Cell<Option<u32>> = const { Cell::new(None) };
}

/// Counts Bremen-owned CLI launches, not processes started internally by a CLI.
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

#[cfg(test)]
pub(crate) fn process_count() -> u32 {
    PROCESSES.get().unwrap_or(0)
}
