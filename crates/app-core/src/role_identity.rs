//! The role name and mark shown for a run, a pending request or a Plan entry.
use crate::{RoleSymbol, Store};
use anyhow::Result;
use rusqlite::OptionalExtension;
use serde::{Deserialize, Serialize};

/// Role identity from the task's pinned settings, never inferred from prose.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoleIdentity {
    pub id: String,
    pub name: String,
    pub symbol: RoleSymbol,
}
impl Store {
    pub fn task_role_identity(&self, task_id: i64, role: &str) -> Result<Option<RoleIdentity>> {
        let Some(reference) = self.task(task_id)?.crew else {
            return Ok(None);
        };
        let crew = self.crew_revision(reference)?;
        Ok(crew
            .config
            .roles
            .iter()
            .find(|r| r.id == role)
            .map(|r| RoleIdentity {
                id: r.id.clone(),
                name: r.name.clone(),
                symbol: r.symbol,
            }))
    }
    /// A team member by id, or by a name only one member has: the Lead names
    /// roles in its tools so it never learns an id to repeat to the user.
    pub(crate) fn task_role_by_id_or_name(
        &self,
        task_id: i64,
        role: &str,
    ) -> Result<Option<RoleIdentity>> {
        if let Some(identity) = self.task_role_identity(task_id, role)? {
            return Ok(Some(identity));
        }
        let Some(reference) = self.task(task_id)?.crew else {
            return Ok(None);
        };
        let crew = self.crew_revision(reference)?;
        let mut named = crew
            .config
            .roles
            .iter()
            .filter(|r| r.name.eq_ignore_ascii_case(role.trim()));
        Ok(named
            .next()
            .filter(|_| named.next().is_none())
            .map(|r| RoleIdentity {
                id: r.id.clone(),
                name: r.name.clone(),
                symbol: r.symbol,
            }))
    }
    pub fn attempt_role_identity(&self, id: i64) -> Result<Option<RoleIdentity>> {
        let attempt = self.attempt(id)?;
        self.task_role_identity(attempt.task_id, &attempt.assignment.role)
    }
    /// The call's role name, or its role id when the task's team no longer has it.
    pub(crate) fn attempt_role_name(&self, attempt: &crate::Attempt) -> Result<String> {
        Ok(self
            .task_role_identity(attempt.task_id, &attempt.assignment.role)?
            .map_or_else(|| attempt.assignment.role.clone(), |r| r.name))
    }
    pub(crate) fn requesting_role(
        &self,
        task_id: i64,
        attempt: Option<i64>,
    ) -> Result<Option<RoleIdentity>> {
        if let Some(attempt) = attempt {
            return self.attempt_role_identity(attempt);
        }
        let role: Option<String> = self
            .db
            .query_row(
                "SELECT json_extract(data,'$.source.role') FROM orchestrations WHERE task_id=?1",
                [task_id],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        role.map(|role| self.task_role_identity(task_id, &role))
            .transpose()
            .map(Option::flatten)
    }
}
