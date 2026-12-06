//! What Home's Since you left and a task's notification say about a task
//! beside its status: the roles that ran calls, the role working alone, the
//! latest PR, the result card's test and review checks, and the role and
//! exit of the latest call that failed. Read for the few listed or alerting tasks only, so
//! the Home overview stays a scan of compact task facts.
use crate::{ResultChecks, RoleIdentity, Store};
use anyhow::Result;
use rusqlite::OptionalExtension;
use serde::Serialize;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct TaskRecap {
    pub task_id: i64,
    /// Each role that ran a call, in the order it first worked.
    pub roles: Vec<RoleIdentity>,
    /// The role when one role works alone; none when a team (Lead) works.
    pub alone: Option<RoleIdentity>,
    /// The number of the latest PR the task opened.
    pub pull_request: Option<u64>,
    pub checks: ResultChecks,
    /// The role of the latest call that failed, if any did.
    pub failed: Option<RoleIdentity>,
    /// That call's own exit code (128 plus the signal that ended it); none
    /// when it exited cleanly or Bremen stopped it.
    pub failed_exit: Option<i32>,
}

impl Store {
    pub fn task_recaps(&self, task_ids: &[i64]) -> Result<Vec<TaskRecap>> {
        task_ids.iter().map(|&id| self.task_recap(id)).collect()
    }

    fn task_recap(&self, task_id: i64) -> Result<TaskRecap> {
        let worked = self
            .db
            .prepare_cached(
                "SELECT json_extract(data,'$.assignment.role') AS role FROM attempts WHERE task_id=?1 GROUP BY role ORDER BY min(id)",
            )?
            .query_map([task_id], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut roles = Vec::new();
        for role in worked {
            if let Some(identity) = self.task_role_identity(task_id, &role)? {
                roles.push(identity);
            }
        }
        let failed: Option<(i64, String)> = self
            .db
            .query_row(
                "SELECT id,json_extract(data,'$.assignment.role') FROM attempts WHERE task_id=?1 AND json_extract(data,'$.outcome')='Failed' ORDER BY id DESC LIMIT 1",
                [task_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let failed_exit = failed
            .as_ref()
            .map(|(attempt, _)| crate::store::call_exit(&self.db, *attempt))
            .transpose()?
            .flatten();
        Ok(TaskRecap {
            task_id,
            roles,
            alone: self.alone_role(task_id, self.task(task_id)?.crew)?,
            pull_request: self
                .workflow(task_id)?
                .and_then(|flow| flow.pull_requests.last().map(|o| o.pr.number)),
            checks: self.result_checks(task_id)?,
            failed: failed
                .map(|(_, role)| self.task_role_identity(task_id, &role))
                .transpose()?
                .flatten(),
            failed_exit,
        })
    }
}

impl Store {
    /// The role working alone in a one-role task of `crew`: the team's
    /// orchestrator. None for a team task.
    pub(crate) fn alone_role(
        &self,
        task_id: i64,
        crew: Option<crate::CrewRef>,
    ) -> Result<Option<RoleIdentity>> {
        let Some(crew) = crew else { return Ok(None) };
        if !self.is_standalone_chat(task_id)? {
            return Ok(None);
        }
        let config = self.crew_revision(crew)?.config;
        Ok(config
            .roles
            .iter()
            .find(|r| config.orchestrator.as_deref() == Some(r.id.as_str()))
            .map(|r| RoleIdentity {
                id: r.id.clone(),
                name: r.name.clone(),
                symbol: r.symbol,
            }))
    }
}
