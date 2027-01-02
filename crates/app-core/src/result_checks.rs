//! The result card's test and review rows, from what happened rather than from
//! what a model said. Tests are the commands roles ran with a known test
//! runner as one of their steps: the latest run per directory and command, passing when
//! its command finished without an error exit (Claude's command tool reports
//! no exit code, and a failed command comes back failed) and the runner's own
//! summary, when kept, counts no failure, which a pipe like `| tail` would
//! otherwise hide; with the count of passed tests from that summary. Review is the latest finished Review
//! call with the blocking problems Review recorded and later marked fixed.
//! A project's check.sh records a command outcome without inferring test coverage.
//! Each row carries the model and effort its call ran on.
use crate::{
    store, AgentTool, AgentToolRun, AgentToolStatus, Effort, Purpose, RoleIdentity, Store,
};
use anyhow::Result;
use rusqlite::OptionalExtension;
use serde::Serialize;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ResultChecks {
    /// The live diff observation used when selecting the representative run.
    pub latest_edit_ms: Option<i64>,
    /// Distinguish missing command evidence from unrecognized commands.
    pub has_finished_commands: bool,
    /// The last standalone gh pr create failed. A chain has no per-step exit.
    pub pr_create_failed: bool,
    /// One per runner, preferring current failures to narrower successes.
    pub tests: Vec<TestRun>,
    pub review: Option<ReviewCheck>,
}

/// The run representing a test runner on the result card.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct TestRun {
    /// Read this command on demand through `TimelineReference::Tool`.
    pub tool_id: i64,
    /// The runner as a short command, such as `cargo test` or `pytest`.
    pub label: String,
    /// A project check can run lint or other checks without running tests.
    pub project_check: bool,
    /// None when a compound command gives no separate runner outcome.
    pub passed: Option<bool>,
    pub started_ms: Option<i64>,
    /// A recorded edit or applied restore followed this run.
    pub outdated: bool,
    /// Tests the runner's summary says passed; none without that line.
    pub count: Option<u64>,
    pub attempt_id: i64,
    pub role: Option<RoleIdentity>,
    /// The model and effort the call that ran it ran on.
    pub run: CallRun,
}

/// The latest finished Review call and the blocking problems Review recorded.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ReviewCheck {
    pub attempt_id: i64,
    pub role: Option<RoleIdentity>,
    pub run: CallRun,
    /// Problems still open.
    pub open: usize,
    /// Problems a later Review marked fixed.
    pub fixed: usize,
}

/// The model a call ran on and its effort; no effort for calls recorded
/// before it was kept.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CallRun {
    pub model: String,
    pub effort: Option<Effort>,
}

fn priority(passed: Option<bool>) -> u8 {
    match passed {
        Some(false) => 2,
        None => 1,
        Some(true) => 0,
    }
}

impl Store {
    /// Keep the last stable diff across restarts. A recap must not run Git or
    /// scan a workspace. Avoid waking Home on repeated reads of the same diff.
    pub(crate) fn record_diff_edit(&self, task_id: i64, time: Option<i64>) -> Result<()> {
        if self.diff_edit(task_id)? != time {
            self.db.execute(
                "INSERT INTO task_details(task_id,latest_edit_ms) VALUES(?1,?2)
                 ON CONFLICT(task_id) DO UPDATE SET latest_edit_ms=excluded.latest_edit_ms",
                rusqlite::params![task_id, time],
            )?;
        }
        Ok(())
    }

    fn diff_edit(&self, task_id: i64) -> Result<Option<i64>> {
        Ok(self
            .db
            .query_row(
                "SELECT latest_edit_ms FROM task_details WHERE task_id=?1",
                [task_id],
                |row| row.get(0),
            )
            .optional()?
            .flatten())
    }

    fn call_run(&self, attempt_id: i64) -> Result<CallRun> {
        let assignment = self.attempt(attempt_id)?.assignment;
        Ok(CallRun {
            model: assignment.model.model,
            effort: assignment.selection.map(|s| s.effort),
        })
    }

    /// The rows for the task's result card. Reads the task's finished
    /// commands; call it while the task is not working.
    pub fn result_checks(&self, task_id: i64) -> Result<ResultChecks> {
        // Tool ids order observations even when several arrive in the same
        // millisecond. Restores happen between attempts, outside the tool log.
        let restore: Option<i64> = self.db.query_row(
            "SELECT json_extract(data,'$.created_ms') FROM checkpoints WHERE task_id=?1
             AND json_extract(data,'$.workspace_snapshot.restore.applied')=1 ORDER BY id DESC LIMIT 1",
            [task_id], |r| r.get(0)).optional()?;
        let mut query = self.db.prepare(
            "SELECT id,data FROM agent_tools WHERE task_id=?1 AND (json_extract(data,'$.tool.Command') IS NOT NULL OR json_extract(data,'$.tool.FileChange') IS NOT NULL) ORDER BY id",
        )?;
        // A long task can have many megabytes of command output. Decode
        // one row at a time and retain only the evidence for the card.
        let mut rows = query.query([task_id])?;
        let mut last_edit = None;
        // A filtered rerun cannot clear a failure of another command. Keep
        // command text and directories internal, never in the card payload.
        let mut scopes = std::collections::HashMap::new();
        let mut runs: Vec<TestRun> = Vec::new();
        let mut has_finished_commands = false;
        let mut pr_create_failed = false;
        while let Some(row) = rows.next()? {
            let tool_id = row.get(0)?;
            let run: AgentToolRun = store::decode(row.get(1)?)?;
            if matches!(run.tool, AgentTool::FileChange { .. })
                && run.status == AgentToolStatus::Completed
            {
                last_edit = Some(tool_id);
                continue;
            }
            let AgentTool::Command {
                directory,
                command,
                exit_code,
                output,
                ..
            } = run.tool
            else {
                continue;
            };
            if !matches!(
                run.status,
                AgentToolStatus::Completed | AgentToolStatus::Failed
            ) {
                continue;
            }
            has_finished_commands = true;
            let finished =
                run.status == AgentToolStatus::Completed && exit_code.is_none_or(|code| code == 0);
            let text = output.as_deref().unwrap_or("");
            let steps = crate::orchestration::command_steps(&command);
            if let [(_, step)] = steps.as_slice() {
                let mut words = step.split_whitespace();
                if words.next().and_then(|w| w.rsplit('/').next()) == Some("gh")
                    && words.next() == Some("pr")
                    && words.next() == Some("create")
                    && !words.any(|w| matches!(w, "-h" | "--help"))
                {
                    pr_create_failed = !finished;
                }
            }
            let labels: Vec<_> = steps
                .iter()
                .filter_map(|(_, step)| test_label(step))
                .collect();
            // A shell reports one exit status, even for skipped branches.
            // Only attribute a pipeline summary to a single leading runner.
            let succeeded_chain = finished
                && labels.len() == 1
                && steps.iter().skip(1).all(|(sep, _)| *sep == " && ");
            let pipeline = labels.len() == 1
                && steps.first().is_some_and(|(_, s)| test_label(s).is_some())
                && steps.iter().skip(1).all(|(sep, _)| *sep == " | ");
            for label in labels {
                // A project script has no known test summary. Only its own
                // exit status can establish whether it succeeded.
                if label == PROJECT_CHECK && steps.len() != 1 {
                    continue;
                }
                let count = passed_count(&label, text);
                let failed = failed_count(&label, text);
                let passed = if steps.len() == 1 || succeeded_chain {
                    Some(finished && failed.unwrap_or(0) == 0)
                } else if pipeline && failed.is_some_and(|n| n > 0) {
                    Some(false)
                } else if pipeline && finished && count.is_some() && failed == Some(0) {
                    Some(true)
                } else {
                    None
                };
                let value = TestRun {
                    tool_id,
                    outdated: restore
                        .is_some_and(|time| run.started_ms.is_none_or(|start| start <= time)),
                    project_check: label == PROJECT_CHECK,
                    count: passed.and(count),
                    passed,
                    started_ms: run.started_ms,
                    label,
                    attempt_id: run.attempt_id,
                    role: None,
                    run: CallRun {
                        model: String::new(),
                        effort: None,
                    },
                };
                let key = (directory.clone(), command.clone(), value.label.clone());
                let index = *scopes.entry(key).or_insert(runs.len());
                if index == runs.len() {
                    runs.push(value);
                } else {
                    runs[index] = value;
                }
            }
        }
        // Keep the runner order stable. Prefer a current result, then
        // a failure, then the latest observation of equal standing.
        let latest_edit_ms = self.diff_edit(task_id)?;
        let mut tests: Vec<TestRun> = Vec::new();
        for mut test in runs {
            let id = test.tool_id;
            test.outdated |= last_edit.is_some_and(|edit| id < edit)
                || latest_edit_ms
                    .zip(test.started_ms)
                    .is_some_and(|(edit, start)| edit > start);
            match tests.iter_mut().find(|old| old.label == test.label) {
                None => tests.push(test),
                Some(old) => {
                    if (!test.outdated, priority(test.passed), id)
                        > (!old.outdated, priority(old.passed), old.tool_id)
                    {
                        *old = test;
                    }
                }
            }
        }
        for test in &mut tests {
            test.role = self.attempt_role_identity(test.attempt_id)?;
            test.run = self.call_run(test.attempt_id)?;
        }
        let review = match self.workflow(task_id)?.and_then(|flow| {
            flow.calls
                .into_iter()
                .filter(|call| call.purpose == Purpose::Review && call.report.is_some())
                .map(|call| call.attempt_id)
                .max()
        }) {
            Some(attempt_id) => {
                let problems = self.blocking_problems(task_id)?;
                let fixed = problems.iter().filter(|p| p.fixed_in.is_some()).count();
                Some(ReviewCheck {
                    attempt_id,
                    role: self.attempt_role_identity(attempt_id)?,
                    run: self.call_run(attempt_id)?,
                    open: problems.len() - fixed,
                    fixed,
                })
            }
            None => None,
        };
        Ok(ResultChecks {
            latest_edit_ms,
            tests,
            review,
            has_finished_commands,
            pr_create_failed,
        })
    }
}

const PROJECT_CHECK: &str = "check.sh";

/// The test runner a command step runs, as a short label; none for any other
/// step. Leading variable assignments and `env`, `time` and `caffeinate`
/// (with its flags) are skipped.
fn test_label(step: &str) -> Option<String> {
    let mut words = step.split_whitespace().peekable();
    while let Some(word) = words.peek() {
        let wrapper = matches!(*word, "env" | "time" | "caffeinate" | "nice");
        if word.contains('=') || wrapper || (word.starts_with('-') && word.len() > 1) {
            words.next();
        } else {
            break;
        }
    }
    let program = words.next()?;
    let name = program.rsplit('/').next().unwrap_or(program);
    if name == "cargo"
        && words
            .clone()
            .take_while(|w| *w != "--")
            .any(|w| w == "--no-run")
    {
        return None;
    }
    let rest: Vec<&str> = words.filter(|w| !w.starts_with('-')).collect();
    let first = rest.first().copied().unwrap_or("");
    let label = match name {
        "cargo" if first == "test" || first == "nextest" => format!("cargo {first}"),
        "npm" | "pnpm" | "yarn" | "bun" if first == "test" || first == "t" => {
            format!("{name} test")
        }
        "npm" | "pnpm" | "yarn" | "bun"
            if first == "run" && rest.get(1).is_some_and(|s| s.starts_with("test")) =>
        {
            format!("{name} {}", rest[1])
        }
        "npx" | "pnpx" | "bunx" if matches!(first, "jest" | "vitest" | "pytest") => {
            first.to_owned()
        }
        "pytest" | "py.test" | "jest" | "vitest" | "rspec" => name.to_owned(),
        "python" | "python3" if step.contains("-m pytest") || step.contains("-m unittest") => {
            if step.contains("-m pytest") {
                "pytest".to_owned()
            } else {
                "unittest".to_owned()
            }
        }
        "node" if step.split_whitespace().any(|w| w == "--test") => "node --test".to_owned(),
        "go" | "swift" | "deno" | "mix" | "dotnet" | "mvn" | "gradle" | "gradlew" | "make"
            if first == "test" =>
        {
            format!("{name} test")
        }
        "xcodebuild" if rest.contains(&"test") => "xcodebuild test".to_owned(),
        "bundle" if first == "exec" && rest.get(1) == Some(&"rspec") => "rspec".to_owned(),
        // A project's own test script, such as `./run-tests.sh`.
        _ if program.contains('/') && (is_test_script(name) || name == PROJECT_CHECK) => {
            name.to_owned()
        }
        _ => return None,
    };
    Some(label)
}

fn is_test_script(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name);
    let stem = stem
        .strip_prefix("run-")
        .or_else(|| stem.strip_prefix("run_"))
        .unwrap_or(stem);
    stem == "test" || stem == "tests"
}

/// Tests passed, from the runner's own summary line in its output.
fn passed_count(label: &str, output: &str) -> Option<u64> {
    summary_count(label, output, "pass", "passed")
}

/// Tests failed, from the same summary line.
fn failed_count(label: &str, output: &str) -> Option<u64> {
    summary_count(label, output, "fail", "failed")
}

/// The number the runner's summary gives for `word` (`passed` or `failed`);
/// `node --test` writes `ℹ <short> N`.
fn summary_count(label: &str, output: &str, short: &str, word: &str) -> Option<u64> {
    let lines = output.lines().map(str::trim);
    match label {
        PROJECT_CHECK => None,
        // `test result: ok. 14 passed; 0 failed; …`, one per test binary.
        "cargo test" => {
            let counts: Vec<u64> = lines
                .filter(|l| l.starts_with("test result:"))
                .filter_map(|l| number_before(l, word))
                .collect();
            (!counts.is_empty()).then(|| counts.iter().sum())
        }
        // `ℹ pass 9` or `# pass 9`.
        "node --test" => lines
            .filter_map(|l| {
                l.strip_prefix("ℹ ")
                    .or_else(|| l.strip_prefix("# "))
                    .and_then(|l| l.strip_prefix(short))
                    .and_then(|l| l.strip_prefix(' '))
            })
            .filter_map(|n| n.trim().parse().ok())
            .next_back(),
        // pytest's `== 14 passed in 0.2s ==`, jest's `Tests: 212 passed, 212
        // total`, vitest's `Tests  212 passed (212)`, and npm scripts running
        // one of them.
        _ => lines
            .filter(|l| l.contains(" passed") || l.contains(" failed"))
            .filter(|l| l.starts_with("Tests") || l.starts_with('=') || label == "pytest")
            .filter_map(|l| number_before(l, word))
            .next_back(),
    }
}

/// The number written just before `word` in `line`.
fn number_before(line: &str, word: &str) -> Option<u64> {
    let words: Vec<&str> = line.split_whitespace().collect();
    words
        .iter()
        .position(|w| w.trim_end_matches([',', ';', '.']) == word)
        .and_then(|i| i.checked_sub(1))
        .and_then(|i| words[i].trim_start_matches(['(', '=']).parse().ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_runners_are_named_and_other_steps_are_not() {
        let cases = [
            ("cargo test -p app-core", Some("cargo test")),
            ("cargo test --workspace --no-run", None),
            ("RUST_LOG=1 cargo test", Some("cargo test")),
            ("npm test", Some("npm test")),
            ("pnpm run test:unit", Some("pnpm test:unit")),
            ("python -m pytest tests/", Some("pytest")),
            ("python3 -m unittest -v", Some("unittest")),
            ("npx vitest run", Some("vitest")),
            ("node --test --test-force-exit a.mjs", Some("node --test")),
            ("go test ./...", Some("go test")),
            (
                "caffeinate -is ./scripts/run-tests.py",
                Some("run-tests.py"),
            ),
            (
                "npm_config_cache=/tmp/cache ./scripts/check.sh",
                Some("check.sh"),
            ),
            ("echo ./scripts/check.sh", None),
            ("./run-tests.sh", Some("run-tests.sh")),
            ("cargo build", None),
            ("git commit -m test", None),
            ("echo pytest", None),
        ];
        for (step, label) in cases {
            assert_eq!(test_label(step).as_deref(), label, "{step}");
        }
    }

    #[test]
    fn counts_come_from_the_runners_summary_lines() {
        let cargo = "running 3 tests\ntest result: ok. 3 passed; 0 failed\n\nrunning 11 tests\ntest result: ok. 11 passed; 0 failed; 0 ignored";
        assert_eq!(passed_count("cargo test", cargo), Some(14));
        assert_eq!(
            passed_count("pytest", "==== 14 passed in 0.21s ===="),
            Some(14)
        );
        assert_eq!(
            passed_count("npm test", "Tests:       212 passed, 212 total"),
            Some(212)
        );
        assert_eq!(passed_count("vitest", " Tests  12 passed (12)"), Some(12));
        assert_eq!(
            passed_count("node --test", "ℹ tests 9\nℹ pass 9\nℹ fail 0"),
            Some(9)
        );
        assert_eq!(passed_count("go test", "ok  \tpkg\t0.1s"), None);
        assert_eq!(passed_count("npm test", "all good"), None);
    }
}
