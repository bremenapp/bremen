//! The desktop process shares one port assignment per running task across
//! CLI launches, model instructions and the browser. The worker holds the
//! assignment through retries and releases it when the run ends.
use crate::supervisor::ProcessCommand;
use anyhow::{Context, Result};
use std::collections::BTreeMap;
use std::sync::Mutex;

/// The variable that carries the first port to the task's CLI processes.
const ENV: &str = "BREMEN_PORT";

// Product decision: tasks get ten ports each from 20000 to 39999, below the
// macOS ephemeral range (49152 and up) and clear of common dev-server
// defaults such as 3000, 5173 and 8080. Check the ID's block first, then
// the next available block, wrapping at the end of the range.
const FIRST: i64 = 20_000;
/// Ports per task: a dev server plus a few helpers such as an API or a
/// preview of a second build.
const SPAN: u16 = 10;
const BLOCKS: i64 = 2_000;

fn preferred(task_id: i64) -> u16 {
    let block = (task_id - 1).rem_euclid(BLOCKS);
    u16::try_from(FIRST + block * i64::from(SPAN)).expect("task ports stay below 40000")
}

static RUNNING: Mutex<BTreeMap<i64, u16>> = Mutex::new(BTreeMap::new());

pub(crate) struct Reservation(i64);

pub(crate) fn reserve(task_id: i64) -> Result<Reservation> {
    let mut running = RUNNING.lock().expect("port assignments must be consistent");
    anyhow::ensure!(
        !running.contains_key(&task_id),
        "This task already has a running worker."
    );
    let first = (0..BLOCKS)
        .map(|offset| preferred(task_id.rem_euclid(BLOCKS) + offset))
        .find(|port| !running.values().any(|used| used == port))
        .context("All task port ranges are in use. Stop another task and try again.")?;
    running.insert(task_id, first);
    Ok(Reservation(task_id))
}

impl Drop for Reservation {
    fn drop(&mut self) {
        RUNNING
            .lock()
            .expect("port assignments must be consistent")
            .remove(&self.0);
    }
}

/// The running task's first port, or its usual port before it starts.
#[must_use]
pub fn port(task_id: i64) -> u16 {
    RUNNING
        .lock()
        .expect("port assignments must be consistent")
        .get(&task_id)
        .copied()
        .unwrap_or_else(|| preferred(task_id))
}

/// Hands the port to a CLI process and everything it starts.
pub(crate) fn environment(spec: &mut ProcessCommand, task_id: i64) {
    spec.env
        .insert(ENV.into(), port(task_id).to_string().into());
}

/// One line for the model's instructions.
pub(crate) fn instruction(task_id: i64) -> String {
    let first = port(task_id);
    let last = first + SPAN - 1;
    format!("For dev servers the user runs, use ports {first}–{last} (${ENV}).")
}

/// The task's development server, as the browser opens it.
#[must_use]
pub fn home(task_id: i64) -> String {
    format!("http://localhost:{}", port(task_id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn concurrent_tasks_share_one_assignment_across_consumers() -> Result<()> {
        let first = reserve(2_000)?;
        let second = reserve(4_000)?;
        assert_eq!(port(2_000), 39_990);
        assert_eq!(port(4_000), 20_000);
        let mut command = ProcessCommand::new("fixture".into());
        environment(&mut command, 4_000);
        assert_eq!(command.env[std::ffi::OsStr::new(ENV)], "20000");
        assert!(instruction(4_000).contains("20000–20009"));
        assert_eq!(home(4_000), "http://localhost:20000");
        drop(first);
        assert_eq!(port(4_000), 20_000);
        let _third = reserve(1)?;
        assert_eq!(port(1), 20_010);
        drop(second);
        let _again = reserve(4_000)?;
        assert_eq!(port(4_000), 39_990);
        Ok(())
    }

    #[test]
    fn preferred_ranges_wrap_after_two_thousand_tasks() {
        assert_eq!(preferred(1), 20_000);
        assert_eq!(preferred(2), 20_010);
        assert_eq!(preferred(2_000), 39_990);
        assert_eq!(preferred(2_001), 20_000, "blocks wrap after 2,000 tasks");
        let ports: std::collections::HashSet<_> = (1..=2_000).map(preferred).collect();
        assert_eq!(ports.len(), 2_000);
        assert!((1..=2_000).all(|id| preferred(id) >= 20_000 && preferred(id) + SPAN - 1 <= 39_999));
    }
}
