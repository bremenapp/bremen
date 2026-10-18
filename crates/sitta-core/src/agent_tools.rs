//! Provider-observed tools, separate from host-supervised commands and model prose.
use crate::store::*;
use anyhow::{ensure, Context, Result};
use rusqlite::{params, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AgentToolStatus {
    Running,
    Completed,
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
/// deserialize model text into it. It covers the named turn and deferred turns.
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
    use std::{collections::HashSet, os::unix::ffi::OsStrExt, path::Path};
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

impl Store {
    /// Bounded handoff context. Full records remain available through agent_tools.
    pub(crate) fn recent_agent_tools(&self, task_id: i64) -> Result<Vec<AgentToolRun>> {
        let after: i64 = self.db.query_row(
            "SELECT coalesce((SELECT id FROM agent_tools WHERE task_id=?1 ORDER BY id DESC LIMIT 1 OFFSET 4),0)",
            [task_id], |r| r.get(0),
        )?;
        let mut runs = self.agent_tools(task_id, after, 4)?;
        for run in &mut runs {
            run.display = None;
            match &mut run.tool {
                AgentTool::Command {
                    command,
                    output,
                    output_truncated,
                    ..
                } => {
                    *command = command.chars().take(4096).collect();
                    if let Some(text) = output {
                        let clipped: String = text.chars().take(4096).collect();
                        *output_truncated |= clipped.len() < text.len();
                        *text = clipped;
                    }
                }
                AgentTool::FileChange { paths } => {
                    paths.truncate(16);
                    for path in paths {
                        *path = path.chars().take(1024).collect();
                    }
                }
                AgentTool::Subagent {
                    prompt,
                    result,
                    result_truncated,
                    ..
                } => {
                    *prompt = prompt.chars().take(4096).collect();
                    if let Some(text) = result {
                        let clipped: String = text.chars().take(4096).collect();
                        *result_truncated |= clipped.len() < text.len();
                        *text = clipped;
                    }
                }
            }
        }
        Ok(runs)
    }

    /// Read a bounded page of provider tools in execution order. Pass the last
    /// returned ID as `after`; a tool's status may change until its attempt ends.
    pub fn agent_tools(&self, task_id: i64, after: i64, limit: usize) -> Result<Vec<AgentToolRun>> {
        ensure!(
            (1..=1000).contains(&limit),
            "agent tool page size is invalid"
        );
        let mut query = self.db.prepare(
            "SELECT id,data FROM agent_tools WHERE task_id=?1 AND id>?2 ORDER BY id LIMIT ?3",
        )?;
        let rows = query.query_map(params![task_id, after, limit as i64], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
        })?;
        rows.map(|r| {
            let (id, raw) = r?;
            let mut value: AgentToolRun = decode(raw)?;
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
            let owner = attempt(&self.db, run.attempt_id)?;
            owns_lease(&self.db, &owner)?;
            ensure!(
                owner.ended_ms.is_none(),
                "agent tool arrived after attempt end"
            );
            let running: bool = self.db.query_row(
                "SELECT EXISTS(SELECT 1 FROM agent_tools WHERE attempt_id=?1 AND turn_id=?2 AND item_id=?3 AND json_extract(data,'$.status')='Running')",
                params![run.attempt_id, run.turn_id, run.item_id], |row| row.get(0))?;
            if running {
                Some(observe_files(
                    &task(&self.db, owner.task_id)?.workspace,
                    paths,
                ))
            } else {
                None
            }
        } else {
            None
        };
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let owner = attempt(&tx, run.attempt_id)?;
        owns_lease(&tx, &owner)?;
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
            let mut previous: AgentToolRun = decode(raw)?;
            previous.id = id;
            run.id = id;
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
                let mut data = serde_json::to_value(&run)?;
                if let Some(observations) = observations {
                    data["observed_files"] = serde_json::to_value(observations)?;
                }
                tx.execute(
                    "UPDATE agent_tools SET data=?2 WHERE id=?1",
                    params![id, encode(&data)?],
                )?;
            }
        } else {
            ensure!(
                run.status == AgentToolStatus::Running,
                "agent tool completion has no start"
            );
            tx.execute(
                "INSERT INTO agent_tools(task_id,attempt_id,turn_id,item_id,data) VALUES(?1,?2,?3,?4,?5)",
                params![owner.task_id, run.attempt_id, run.turn_id, run.item_id, encode(&run)?],
            )?;
            run.id = tx.last_insert_rowid();
        }
        crate::timeline::audit(&tx, owner.task_id, Some(owner.id), "agent_tool", &run)?;
        tx.commit()?;
        Ok(run)
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn agent_turn_tools(
        &self,
        attempt_id: i64,
        turn_id: &str,
    ) -> Result<Vec<AgentToolRun>> {
        let mut query = self.db.prepare(
            "SELECT id,data FROM agent_tools WHERE attempt_id=?1 AND turn_id=?2 ORDER BY id",
        )?;
        let rows = query.query_map(params![attempt_id, turn_id], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
        })?;
        rows.map(|r| {
            let (id, raw) = r?;
            let mut value: AgentToolRun = decode(raw)?;
            value.id = id;
            Ok(value)
        })
        .collect()
    }
}

pub(crate) fn last_tool(db: &rusqlite::Connection, task_id: i64) -> Result<Option<i64>> {
    db.query_row(
        "SELECT max(id) FROM agent_tools WHERE task_id=?1",
        [task_id],
        |r| r.get(0),
    )
    .context("read last agent tool")
}
