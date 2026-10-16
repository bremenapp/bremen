//! A crew is a role or saved team the user can choose for work. Definitions stay
//! distinct; every selection resolves to the same immutable execution snapshot.
use crate::*;
use anyhow::{ensure, Result};
use rusqlite::{Connection, TransactionBehavior};
use serde::{Deserialize, Serialize};
use std::path::Path;

/// IDs are scoped by kind: role 1 and team 1 are different crews.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum Crew {
    Role(RoleRevision),
    Team(ExecutionSnapshot),
}

/// Ad-hoc role selections are task-local and never enter the saved crew list.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum CrewSelection {
    Role {
        role: RoleRef,
    },
    Team {
        team: ExecutionRef,
    },
    AdHoc {
        roles: Vec<RoleRef>,
        planner: Option<i64>,
    },
}

pub(crate) fn select(db: &Connection, crew: &CrewSelection) -> Result<ExecutionRef> {
    match crew {
        CrewSelection::Role { role } => crate::roles::snapshot(db, &[*role], None),
        CrewSelection::Team { team } => {
            ensure!(
                crate::teams::choose(db, Some(team.id))? == *team,
                "crew changed; reload before starting work"
            );
            Ok(*team)
        }
        CrewSelection::AdHoc { roles, planner } => crate::roles::snapshot(db, roles, *planner),
    }
}

impl Store {
    /// One consistent read of reusable roles and saved teams; no execution or discovery.
    pub fn crews(&self) -> Result<Vec<Crew>> {
        let _snapshot = self.db.unchecked_transaction()?;
        Ok(self
            .roles()?
            .into_iter()
            .map(Crew::Role)
            .chain(self.teams()?.into_iter().map(Crew::Team))
            .collect())
    }

    pub fn create_task_with_crew(
        &mut self,
        request: &str,
        workspace: &Path,
        crew: &CrewSelection,
    ) -> Result<Task> {
        self.create_task_with_crew_notified(request, workspace, crew, |_| {})
    }

    /// Notify the creation owner before the saved task becomes visible to other
    /// connections, or clear its reservation if commit fails. The callback must
    /// not read the still-uncommitted task.
    pub fn create_task_with_crew_notified(
        &mut self,
        request: &str,
        workspace: &Path,
        crew: &CrewSelection,
        mut created: impl FnMut(Option<i64>),
    ) -> Result<Task> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let reference = select(&tx, crew)?;
        let task = crate::store::create_task_in(&tx, &self.path, request, workspace, reference)?;
        created(Some(task.id));
        if let Err(error) = tx.commit() {
            created(None);
            return Err(error.into());
        }
        Ok(task)
    }
}
