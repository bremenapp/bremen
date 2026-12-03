//! The provider commands still running in a task, with the role running each.
use crate::{store, AgentTool, AgentToolRun, RoleIdentity, Store};
use anyhow::Result;
use rusqlite::Connection;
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
/// The task view reads running commands on every refresh. The query names this
/// index for the same reason as the thread queries (thread/storage.rs).
pub(crate) fn install(db: &Connection) -> Result<()> {
    db.execute_batch("CREATE INDEX IF NOT EXISTS agent_tools_running ON agent_tools(task_id,id) WHERE json_extract(data,'$.status')='Running';")?;
    Ok(())
}
impl Store {
    pub fn running_commands(&self, task_id: i64) -> Result<Vec<RunningCommand>> {
        let mut q = self.db.prepare("SELECT t.id,t.data FROM agent_tools t INDEXED BY agent_tools_running JOIN attempts a ON a.id=t.attempt_id WHERE t.task_id=?1 AND json_extract(t.data,'$.status')='Running' AND json_extract(a.data,'$.ended_ms') IS NULL ORDER BY t.id")?;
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
            ended_ms: None,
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

#[cfg(test)]
mod terminal_tests {
    use super::*;
    use crate::{AgentToolStatus, Outcome, StopEvidence, StopScope};

    #[test]
    fn attempt_end_and_recovery_interrupt_only_unobserved_commands() -> Result<()> {
        for (outcome, recover, confirmed) in [
            (Outcome::Succeeded, false, true),
            (Outcome::Failed, false, true),
            (Outcome::Cancelled, false, true),
            (Outcome::Fallback, false, true),
            (Outcome::Failed, true, true),
            (Outcome::Failed, false, false),
        ] {
            let mut p = crate::supervisor::tests::Project::new();
            let mut expected = vec![];
            for (item, status, exit_code) in [
                ("unknown", AgentToolStatus::Running, None),
                ("success", AgentToolStatus::Completed, Some(0)),
                ("failure", AgentToolStatus::Failed, Some(7)),
                ("denied", AgentToolStatus::Declined, None),
            ] {
                let mut run = p.store.record_agent_tool(AgentToolRun {
                    started_ms: None,
                    ended_ms: None,
                    display: None,
                    id: 0,
                    attempt_id: p.attempt.id,
                    turn_id: "turn".into(),
                    item_id: item.into(),
                    status: AgentToolStatus::Running,
                    tool: AgentTool::Command {
                        command: "fixture".into(),
                        directory: ".".into(),
                        exit_code: None,
                        output: Some("partial output".into()),
                        output_truncated: true,
                    },
                })?;
                if status != AgentToolStatus::Running {
                    run.status = status;
                    if let AgentTool::Command {
                        exit_code: code, ..
                    } = &mut run.tool
                    {
                        *code = exit_code;
                    }
                    run = p.store.record_agent_tool(run)?;
                } else {
                    run.status = AgentToolStatus::Interrupted;
                }
                expected.push(run);
            }
            let evidence = StopEvidence {
                scope: StopScope::OwnedProcesses,
                provider_finished: true,
                owned_processes_stopped: confirmed,
                external_writers_stopped: false,
                confirmed_by: None,
                detail: "fixture stop observation".into(),
            };
            if outcome == Outcome::Succeeded {
                let before = p.store.thread_open(p.task.id, 40)?;
                p.store.db.execute_batch("CREATE TRIGGER fail_command_end BEFORE INSERT ON timeline_entries WHEN json_extract(NEW.data,'$.text')='Command · Result unobserved' BEGIN SELECT RAISE(FAIL,'fixture command persistence failure'); END;")?;
                assert!(p
                    .store
                    .finish_attempt(p.attempt.id, outcome, evidence.clone())
                    .is_err());
                assert!(p.store.attempt(p.attempt.id)?.ended_ms.is_none());
                assert_eq!(
                    p.store.agent_tools(p.task.id, 0, 100)?[0].status,
                    AgentToolStatus::Running
                );
                assert!(p
                    .store
                    .thread_changes(p.task.id, before.head_revision)?
                    .items
                    .is_empty());
                p.store.db.execute_batch("DROP TRIGGER fail_command_end")?;
            }
            if recover {
                p.store.reconcile_stop(p.attempt.id, evidence)?;
            } else {
                p.store.finish_attempt(p.attempt.id, outcome, evidence)?;
            }
            assert_eq!(p.store.agent_tools(p.task.id, 0, 100)?, expected);
            assert!(p.store.running_commands(p.task.id)?.is_empty());
            let reopened = Store::open(&p.root.path().join("tasks.sqlite"))?;
            assert_eq!(reopened.agent_tools(p.task.id, 0, 100)?, expected);
        }
        Ok(())
    }
}
