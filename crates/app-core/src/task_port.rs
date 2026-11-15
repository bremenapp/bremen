//! Each task's own ports for development servers, so tasks that run at the
//! same time do not take each other's. The port follows from the task's ID,
//! so it stays the same across restarts without a stored copy. What runs on
//! it, if anything, is the role's call.
//! Claude and Codex launches pass the first port in `BREMEN_PORT`, the session
//! instructions name the range, and the browser opens the first port by default.
use crate::supervisor::ProcessCommand;

/// The variable that carries the first port to the task's CLI processes.
const ENV: &str = "BREMEN_PORT";

// Product decision: tasks get ten ports each from 20000 to 39999, below the
// macOS ephemeral range (49152 and up) and clear of common dev-server
// defaults such as 3000, 5173 and 8080. The 2,001st task reuses the first
// block, long after that task has stopped.
const FIRST: i64 = 20_000;
/// Ports per task: a dev server plus a few helpers such as an API or a
/// preview of a second build.
const SPAN: u16 = 10;
const BLOCKS: i64 = 2_000;

/// The first of the task's ports; the next `SPAN - 1` are the task's too.
#[must_use]
pub fn port(task_id: i64) -> u16 {
    let block = (task_id - 1).rem_euclid(BLOCKS);
    u16::try_from(FIRST + block * i64::from(SPAN)).expect("task ports stay below 40000")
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
    format!("Dev servers: use ports {first}–{last} (${ENV}).")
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
    fn each_task_has_its_own_lasting_ports() {
        assert_eq!(port(1), 20_000);
        assert_eq!(port(2), 20_010);
        assert_eq!(port(2_000), 39_990);
        assert_eq!(port(2_001), 20_000, "blocks wrap after 2,000 tasks");
        let ports: std::collections::HashSet<_> = (1..=2_000).map(port).collect();
        assert_eq!(ports.len(), 2_000);
        assert!((1..=2_000).all(|id| port(id) >= 20_000 && port(id) + SPAN - 1 <= 39_999));
    }
}
