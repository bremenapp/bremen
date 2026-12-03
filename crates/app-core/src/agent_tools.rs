//! Provider-observed tools, separate from host-supervised commands and model prose.
use crate::store;
use crate::store::Store;
use anyhow::{ensure, Result};
use rusqlite::{params, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AgentToolStatus {
    Running,
    Completed,
    /// The owning attempt ended without an observed tool result.
    Interrupted,
    Failed,
    Declined,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AgentTool {
    Command {
        command: String,
        directory: String,
        exit_code: Option<i32>,
        output: Option<String>,
        output_truncated: bool,
    },
    FileChange {
        paths: Vec<String>,
    },
    /// A platform-managed helper within its parent's role. Reported child tokens
    /// are observational; accounting uses the adapter's provider usage meters.
    Subagent {
        role: String,
        model: String,
        effort: String,
        description: String,
        prompt: String,
        provider_id: Option<String>,
        result: Option<String>,
        result_truncated: bool,
        reported_tokens: Option<i64>,
    },
}

/// An adapter observation, not a claim that this tool independently verified the
/// final artifacts. Native tools run inside their owning model attempt.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentToolRun {
    /// First command/tool observation, preserved across later status updates.
    #[serde(default)]
    pub started_ms: Option<i64>,
    /// When the provider reported the tool finished; absent while running,
    /// for tools an attempt end interrupted, and in records saved before it
    /// was kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display: Option<crate::timeline::ToolMetadata>,
    pub id: i64,
    pub attempt_id: i64,
    pub turn_id: String,
    pub item_id: String,
    pub status: AgentToolStatus,
    pub tool: AgentTool,
}

/// Trusted handoff evidence from provider terminal results and local process
/// observations, or a host receipt when those cannot establish cleanup. Never
/// deserialize model text into it. It covers the named turn.
#[derive(Clone, Debug)]
pub struct AgentStop {
    pub scope: crate::StopScope,
    pub attempt_id: i64,
    pub turn_id: String,
    pub external_writers_stopped: bool,
    pub detail: String,
}

#[cfg(target_os = "macos")]
#[derive(Serialize, Deserialize)]
pub(crate) struct ObservedFile {
    pub path: Vec<u8>,
    pub state: Option<crate::workspace::FileState>,
}

#[cfg(target_os = "macos")]
pub(crate) fn observe_files(root: &std::path::Path, paths: &[String]) -> Vec<ObservedFile> {
    use std::collections::HashSet;
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;
    let mut seen = HashSet::new();
    paths
        .iter()
        .filter_map(|reported| {
            let path = crate::workspace::relative_path(root, reported)?;
            if !seen.insert(path.clone()) {
                return None;
            }
            let state = crate::current_folder::observe_file(
                root,
                Path::new(std::ffi::OsStr::from_bytes(&path)),
            )
            .ok()?;
            Some(ObservedFile { path, state })
        })
        .collect()
}

/// End unobserved commands in the same transaction as their owning attempt.
/// Preserve outputs and exit codes; attempt success is not command success.
pub(crate) fn interrupt_commands(db: &rusqlite::Connection, attempt: i64) -> Result<()> {
    let mut query = db.prepare(
        "SELECT id,task_id,data FROM agent_tools WHERE attempt_id=?1 AND json_extract(data,'$.status')='Running' AND json_type(data,'$.tool.Command')='object' ORDER BY id",
    )?;
    let commands = query
        .query_map([attempt], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (id, task, raw) in commands {
        let mut run: AgentToolRun = store::decode(raw)?;
        run.id = id;
        run.status = AgentToolStatus::Interrupted;
        db.execute(
            "UPDATE agent_tools SET data=json_set(data,'$.status','Interrupted') WHERE id=?1",
            [id],
        )?;
        crate::timeline::audit(db, task, Some(attempt), "agent_tool", &run)?;
    }
    Ok(())
}

impl Store {
    /// Read a bounded page of provider tools in execution order. Pass the last
    /// returned ID as `after`; a tool's status may change until its attempt ends.
    pub fn agent_tools(&self, task_id: i64, after: i64, limit: usize) -> Result<Vec<AgentToolRun>> {
        ensure!(
            (1..=1000).contains(&limit),
            "agent tool page size is invalid"
        );
        self.tool_rows(
            "SELECT id,data FROM agent_tools WHERE task_id=?1 AND id>?2 ORDER BY id LIMIT ?3",
            params![task_id, after, limit as i64],
        )
    }

    /// One attempt's provider tools in execution order.
    pub(crate) fn attempt_tools(&self, attempt_id: i64) -> Result<Vec<AgentToolRun>> {
        self.tool_rows(
            "SELECT id,data FROM agent_tools WHERE attempt_id=?1 ORDER BY id",
            [attempt_id],
        )
    }

    fn tool_rows(&self, sql: &str, params: impl rusqlite::Params) -> Result<Vec<AgentToolRun>> {
        let mut query = self.db.prepare(sql)?;
        let rows = query.query_map(params, |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
        })?;
        rows.map(|r| {
            let (id, raw) = r?;
            let mut value: AgentToolRun = store::decode(raw)?;
            value.id = id;
            Ok(value)
        })
        .collect()
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn record_agent_tool(&mut self, mut run: AgentToolRun) -> Result<AgentToolRun> {
        ensure!(
            !run.turn_id.is_empty() && !run.item_id.is_empty(),
            "agent tool identity is missing"
        );
        // Capture only this completed tool's paths, before taking the writer
        // lock. Duplicate terminal observations must never refresh old proof.
        let observations = if let (AgentToolStatus::Completed, AgentTool::FileChange { paths }) =
            (&run.status, &run.tool)
        {
            let owner = store::attempt(&self.db, run.attempt_id)?;
            store::owns_lease(&self.db, &owner)?;
            ensure!(
                owner.ended_ms.is_none(),
                "agent tool arrived after attempt end"
            );
            let running: bool = self.db.query_row(
                "SELECT EXISTS(SELECT 1 FROM agent_tools WHERE attempt_id=?1 AND turn_id=?2 AND item_id=?3 AND json_extract(data,'$.status')='Running')",
                params![run.attempt_id, run.turn_id, run.item_id], |row| row.get(0))?;
            if running {
                Some(observe_files(
                    &store::task(&self.db, owner.task_id)?.workspace,
                    paths,
                ))
            } else {
                None
            }
        } else {
            None
        };
        let mut settled_command = false;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let owner = store::attempt(&tx, run.attempt_id)?;
        store::owns_lease(&tx, &owner)?;
        ensure!(
            owner.ended_ms.is_none(),
            "agent tool arrived after attempt end"
        );
        let old: Option<(i64, String)> = tx
            .query_row(
                "SELECT id,data FROM agent_tools WHERE attempt_id=?1 AND turn_id=?2 AND item_id=?3",
                params![run.attempt_id, run.turn_id, run.item_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        if let Some((id, raw)) = old {
            let mut previous: AgentToolRun = store::decode(raw)?;
            previous.id = id;
            run.id = id;
            run.started_ms = previous.started_ms;
            run.ended_ms = previous.ended_ms;
            ensure!(
                std::mem::discriminant(&previous.tool) == std::mem::discriminant(&run.tool),
                "agent tool kind changed"
            );
            if let (
                AgentTool::Command {
                    command: before,
                    directory: old_directory,
                    ..
                },
                AgentTool::Command {
                    command: after,
                    directory: new_directory,
                    ..
                },
            ) = (&previous.tool, &run.tool)
            {
                ensure!(
                    before == after && old_directory == new_directory,
                    "agent command identity changed"
                );
            }
            if let (
                AgentTool::Subagent {
                    role,
                    model,
                    effort,
                    description,
                    prompt,
                    provider_id,
                    ..
                },
                AgentTool::Subagent {
                    role: next_role,
                    model: next_model,
                    effort: next_effort,
                    description: next_description,
                    prompt: next_prompt,
                    provider_id: next_id,
                    ..
                },
            ) = (&previous.tool, &run.tool)
            {
                ensure!(
                    role == next_role
                        && (model == next_model
                            || (model == "unreported" && !next_model.is_empty()))
                        && effort == next_effort
                        && description == next_description
                        && prompt == next_prompt
                        && provider_id
                            .as_ref()
                            .is_none_or(|id| Some(id) == next_id.as_ref()),
                    "subagent identity changed"
                );
            }
            ensure!(
                previous.status == AgentToolStatus::Running || previous == run,
                "completed agent tool changed"
            );
            if previous.status == AgentToolStatus::Running {
                if run.status != AgentToolStatus::Running {
                    run.ended_ms = Some(store::now()?);
                }
                settled_command = matches!(run.tool, AgentTool::Command { .. })
                    && run.status != AgentToolStatus::Running
                    && owner.assignment.writes_workspace;
                let mut data = serde_json::to_value(&run)?;
                if let Some(observations) = observations {
                    data["observed_files"] = serde_json::to_value(observations)?;
                }
                tx.execute(
                    "UPDATE agent_tools SET data=?2 WHERE id=?1",
                    params![id, store::encode(&data)?],
                )?;
            }
        } else {
            ensure!(
                run.status == AgentToolStatus::Running,
                "agent tool completion has no start"
            );
            run.started_ms = Some(store::now()?);
            tx.execute(
                "INSERT INTO agent_tools(task_id,attempt_id,turn_id,item_id,data) VALUES(?1,?2,?3,?4,?5)",
                params![owner.task_id, run.attempt_id, run.turn_id, run.item_id, store::encode(&run)?],
            )?;
            run.id = tx.last_insert_rowid();
        }
        crate::timeline::audit(&tx, owner.task_id, Some(owner.id), "agent_tool", &run)?;
        tx.commit()?;
        // A finished command may have committed in a managed worktree. Import
        // now so the repository's own Git sees the task branch; a busy lock or
        // a failure leaves it to the next import.
        if settled_command {
            self.try_import_task_objects(owner.task_id);
        }
        Ok(run)
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn agent_turn_tools(
        &self,
        attempt_id: i64,
        turn_id: &str,
    ) -> Result<Vec<AgentToolRun>> {
        self.tool_rows(
            "SELECT id,data FROM agent_tools WHERE attempt_id=?1 AND turn_id=?2 ORDER BY id",
            params![attempt_id, turn_id],
        )
    }
}
