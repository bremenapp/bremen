use super::work_store::{read, revision, save, text};
use crate::conversations::ConversationSettings;
use crate::store::decode;
use crate::Store;
use anyhow::{ensure, Context, Result};
use rusqlite::{Connection, TransactionBehavior};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TeamRole {
    pub id: String,
    pub name: String,
    pub settings: ConversationSettings,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TeamDefinition {
    pub name: String,
    pub coordinator_role_id: String,
    pub roles: Vec<TeamRole>,
}

impl TeamDefinition {
    fn validate(&self) -> Result<()> {
        text(&self.name, "a team name")?;
        let mut ids = HashSet::new();
        for role in &self.roles {
            text(&role.id, "a role ID")?;
            text(&role.name, "a role name")?;
            ensure!(
                ids.insert(&role.id),
                "Role IDs must be unique within a team"
            );
            role.settings.validate()?;
            text(&role.settings.model.provider, "a model provider")?;
            text(&role.settings.model.account, "a model account")?;
            text(&role.settings.model.model, "a model ID")?;
        }
        ensure!(
            ids.contains(&self.coordinator_role_id),
            "Choose a coordinator from the team's roles"
        );
        Ok(())
    }

    pub(super) fn role(&self, id: &str) -> Result<TeamRole> {
        self.roles
            .iter()
            .find(|r| r.id == id)
            .cloned()
            .context("The role is not in this task's team")
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Team {
    pub id: i64,
    pub address: String,
    pub revision: i64,
    pub definition: TeamDefinition,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TeamVersion {
    pub id: i64,
    pub revision: i64,
}

pub(super) fn snapshot(db: &Connection, version: TeamVersion) -> Result<Team> {
    let team: Team = read(db, "work_teams", version.id)?;
    revision(team.revision, version.revision)?;
    Ok(team)
}

impl Store {
    pub fn create_work_team(&mut self, definition: TeamDefinition) -> Result<Team> {
        definition.validate()?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute("INSERT INTO work_teams(data) VALUES('{}')", [])?;
        let id = tx.last_insert_rowid();
        let team = Team {
            id,
            address: format!("bremen://teams/{id}"),
            revision: 0,
            definition,
        };
        save(&tx, "work_teams", id, &team)?;
        tx.commit()?;
        Ok(team)
    }

    pub fn work_team(&self, id: i64) -> Result<Team> {
        read(&self.db, "work_teams", id)
    }

    pub fn work_teams(&self) -> Result<Vec<Team>> {
        let mut query = self.db.prepare("SELECT data FROM work_teams ORDER BY id")?;
        let rows = query.query_map([], |r| r.get::<_, String>(0))?;
        rows.map(|r| decode(r?)).collect()
    }

    pub fn update_work_team(
        &mut self,
        id: i64,
        expected: i64,
        definition: TeamDefinition,
    ) -> Result<Team> {
        definition.validate()?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut team = snapshot(
            &tx,
            TeamVersion {
                id,
                revision: expected,
            },
        )?;
        team.definition = definition;
        team.revision += 1;
        save(&tx, "work_teams", id, &team)?;
        tx.commit()?;
        Ok(team)
    }
}
