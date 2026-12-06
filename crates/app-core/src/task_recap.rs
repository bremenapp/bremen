//! What Home's Since you left says about a task beside its status: the roles
//! that ran calls, the result card's test and review checks, and the role of
//! the latest call that failed. Read for the few listed tasks only, so the
//! Home overview stays a scan of compact task facts.
use crate::{ResultChecks, RoleIdentity, Store};
use anyhow::Result;
use rusqlite::OptionalExtension;
use serde::Serialize;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct TaskRecap {
    pub task_id: i64,
    /// Each role that ran a call, in the order it first worked.
    pub roles: Vec<RoleIdentity>,
    pub checks: ResultChecks,
    /// The role of the latest call that failed, if any did.
    pub failed: Option<RoleIdentity>,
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
        let failed: Option<String> = self
            .db
            .query_row(
                "SELECT json_extract(data,'$.assignment.role') FROM attempts WHERE task_id=?1 AND json_extract(data,'$.outcome')='Failed' ORDER BY id DESC LIMIT 1",
                [task_id],
                |r| r.get(0),
            )
            .optional()?;
        Ok(TaskRecap {
            task_id,
            roles,
            checks: self.result_checks(task_id)?,
            failed: failed
                .map(|role| self.task_role_identity(task_id, &role))
                .transpose()?
                .flatten(),
        })
    }
}
