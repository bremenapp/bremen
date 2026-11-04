//! Bounded display facts only. These never count as proof that writing stopped.
use super::{
    json, AgentTool, AgentToolRun, AgentToolStatus, CommandRun, ProcessOwner, Result, Serialize,
    Store, Value,
};

const TARGET_LIMIT: usize = 8;

#[derive(Serialize)]
struct Target {
    tool_id: Option<i64>,
    command_id: Option<i64>,
    command: Option<String>,
    working_directory: Option<String>,
    truncated: bool,
}

fn field(value: &str) -> (Option<String>, bool) {
    if value.trim().is_empty() {
        return (None, false);
    }
    let (value, cut) = crate::timeline::clip(value, 512);
    (Some(value), cut)
}

impl Target {
    fn new(tool_id: Option<i64>, command: &str, directory: &str) -> Self {
        let (command, command_cut) = field(command);
        let (working_directory, directory_cut) = field(directory);
        Self {
            tool_id,
            command_id: None,
            command,
            working_directory,
            truncated: command_cut || directory_cut,
        }
    }
}

fn details(mut targets: Vec<Target>, omitted: bool) -> Value {
    if targets.is_empty() {
        targets.push(Target::new(None, "", ""));
    }
    json!({"targets": targets, "targets_omitted": omitted})
}

/// Processes found still using the workspace, each with its PID and the path it holds.
pub(super) fn survivors(found: &[crate::supervisor::survivors::Survivor]) -> Value {
    let targets = found
        .iter()
        .take(TARGET_LIMIT)
        .map(|s| {
            Target::new(
                None,
                &format!("{} (PID {})", s.command, s.pid),
                &s.path.display().to_string(),
            )
        })
        .collect();
    details(targets, found.len() > TARGET_LIMIT)
}

pub(super) fn agent(tools: &[AgentToolRun]) -> Value {
    let mut count = 0;
    let mut targets = Vec::new();
    for tool in tools.iter().rev() {
        if tool.status == AgentToolStatus::Declined {
            continue;
        }
        if let AgentTool::Command {
            command, directory, ..
        } = &tool.tool
        {
            count += 1;
            if targets.len() < TARGET_LIMIT {
                targets.push(Target::new(Some(tool.id), command, directory));
            }
        }
    }
    details(targets, count > TARGET_LIMIT)
}

pub(super) fn command(run: &CommandRun) -> Value {
    // JSON preserves argument boundaries instead of inventing a shell command.
    let invocation = format!(
        "{}\nArguments: {}",
        run.request.program.display(),
        json!(run.request.args)
    );
    let mut target = Target::new(None, &invocation, &run.working_directory.to_string_lossy());
    target.command_id = Some(run.id);
    details(vec![target], false)
}

pub(super) fn recovered(store: &Store, owner: ProcessOwner) -> Result<Value> {
    match owner {
        ProcessOwner::Command { command_id } => Ok(command(&store.command(command_id)?)),
        ProcessOwner::Attempt { attempt_id } => {
            let attempt = store.attempt(attempt_id)?;
            if attempt
                .stop
                .as_ref()
                .is_some_and(|stop| stop.owned_processes_stopped)
            {
                let workspace = store.task(attempt.task_id)?.workspace;
                if let crate::supervisor::survivors::Scan::Found(found) =
                    crate::supervisor::survivors::scan(&workspace, attempt.started_ms)?
                {
                    return Ok(survivors(&found));
                }
            }
            // Read only a bounded page of command facts, without tool outputs or a
            // full-history count on every blocked-task snapshot.
            let mut query = store.db.prepare(
                "SELECT id,substr(json_extract(data,'$.tool.Command.command'),1,513),substr(json_extract(data,'$.tool.Command.directory'),1,513) FROM agent_tools WHERE attempt_id=?1 AND json_extract(data,'$.status')!='Declined' AND json_type(data,'$.tool.Command') IS NOT NULL ORDER BY id DESC LIMIT ?2"
            )?;
            let mut targets = query
                .query_map(
                    rusqlite::params![attempt_id, (TARGET_LIMIT + 1) as i64],
                    |row| {
                        Ok(Target::new(
                            Some(row.get(0)?),
                            &row.get::<_, String>(1)?,
                            &row.get::<_, String>(2)?,
                        ))
                    },
                )?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let omitted = targets.len() > TARGET_LIMIT;
            targets.truncate(TARGET_LIMIT);
            Ok(details(targets, omitted))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn missing_command_is_unknown_and_long_facts_are_marked() {
        let unknown = super::agent(&[]);
        assert!(unknown["targets"][0]["command"].is_null());
        assert!(unknown["targets"][0]["working_directory"].is_null());
        let target = Target::new(Some(3), &"한".repeat(600), "/tmp/work");
        assert!(target.truncated);
        assert!(target.command.unwrap().len() <= 512);
        assert_eq!(target.working_directory.as_deref(), Some("/tmp/work"));
    }
}
