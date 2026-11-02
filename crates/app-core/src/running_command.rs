use crate::{store, AgentTool, AgentToolRun, RoleIdentity, Store};
use anyhow::Result;
use serde::Serialize;

#[derive(Clone, Debug, Serialize)]
pub struct RunningCommand {
    pub tool_id: i64,
    /// Matches the command record ID inside this attempt's thread branch.
    pub record_id: String,
    pub attempt_id: i64,
    pub role: Option<RoleIdentity>,
    pub command: String,
    pub directory: String,
    /// First observed start; missing in historical records.
    pub started_ms: Option<i64>,
}
impl Store {
    pub fn running_commands(&self, task_id: i64) -> Result<Vec<RunningCommand>> {
        let mut q = self.db.prepare("SELECT t.id,t.data FROM agent_tools t JOIN attempts a ON a.id=t.attempt_id WHERE t.task_id=?1 AND json_extract(t.data,'$.status')='Running' AND json_extract(a.data,'$.ended_ms') IS NULL ORDER BY t.id")?;
        let commands = q
            .query_map([task_id], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
            })?
            .filter_map(|row| {
                let result = (|| -> Result<Option<RunningCommand>> {
                    let (id, data) = row?;
                    let run: AgentToolRun = store::decode(data)?;
                    let AgentTool::Command {
                        command, directory, ..
                    } = run.tool
                    else {
                        return Ok(None);
                    };
                    Ok(Some(RunningCommand {
                        tool_id: id,
                        record_id: format!("{}\0{}", run.turn_id, run.item_id),
                        attempt_id: run.attempt_id,
                        role: self.attempt_role_identity(run.attempt_id)?,
                        command,
                        directory,
                        started_ms: run.started_ms,
                    }))
                })();
                result.transpose()
            })
            .collect();
        commands
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::AgentToolStatus;
    #[test]
    fn command_start_is_stable_and_completed_commands_leave_the_running_list() -> Result<()> {
        let mut p = crate::supervisor::tests::Project::new();
        let first = p.store.record_agent_tool(AgentToolRun {
            started_ms: None,
            display: None,
            id: 0,
            attempt_id: p.attempt.id,
            turn_id: "turn".into(),
            item_id: "command".into(),
            status: AgentToolStatus::Running,
            tool: AgentTool::Command {
                command: "echo fixture".into(),
                directory: ".".into(),
                exit_code: None,
                output: None,
                output_truncated: false,
            },
        })?;
        let started = p.store.running_commands(p.task.id)?;
        assert_eq!(started.len(), 1);
        assert!(started[0].started_ms.is_some());
        let mut update = first.clone();
        update.started_ms = Some(1);
        p.store.record_agent_tool(update)?;
        assert_eq!(
            p.store.running_commands(p.task.id)?[0].started_ms,
            first.started_ms
        );
        let mut complete = first;
        complete.status = AgentToolStatus::Completed;
        p.store.record_agent_tool(complete)?;
        assert!(p.store.running_commands(p.task.id)?.is_empty());
        Ok(())
    }
}
