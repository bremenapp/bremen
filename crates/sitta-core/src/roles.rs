//! Independent role definitions. Teams pin a definition revision; editing a role
//! advances only saved teams, never the snapshots already selected by tasks.
use crate::{store::*, *};
use anyhow::{ensure, Context, Result};
use rusqlite::{params, Connection, TransactionBehavior};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoleRef {
    pub id: i64,
    pub revision: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoleDefinition {
    pub name: String,
    pub instructions: String,
    pub kind: RoleKind,
    pub functions: Vec<RoleFunction>,
}

/// Role instructions can describe a function without choosing another model.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoleFunction {
    pub id: String,
    pub name: String,
    pub instructions: String,
    pub calls_model: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoleRevision {
    pub reference: RoleRef,
    pub definition: RoleDefinition,
    /// Product defaults, not an editable role model setting. Existing explicit
    /// execution values are retained when importing a legacy role.
    pub(crate) defaults: ExecutionPreferences,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RoleBinding {
    pub role: RoleRef,
    pub model: ModelId,
    #[serde(default)]
    pub required: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompositionKind {
    #[default]
    SavedTeam,
    AdHoc,
}

fn definition(config: &TeamConfig, role: &TeamRole) -> Result<RoleDefinition> {
    Ok(RoleDefinition {
        name: role.name.clone(),
        instructions: role.instructions.clone(),
        kind: role.kind,
        functions: role
            .functions
            .iter()
            .map(|id| {
                let f = config
                    .functions
                    .iter()
                    .find(|f| &f.id == id)
                    .context("missing role function")?;
                Ok(RoleFunction {
                    id: f
                        .id
                        .strip_prefix(&format!("{}/", role.id))
                        .unwrap_or(&f.id)
                        .to_owned(),
                    name: f.name.clone(),
                    instructions: f.instructions.clone(),
                    calls_model: f.execution.is_some(),
                })
            })
            .collect::<Result<_>>()?,
    })
}

fn validate_definition(definition: &RoleDefinition) -> Result<()> {
    ensure!(!definition.name.trim().is_empty(), "role name is required");
    let mut ids = std::collections::HashSet::new();
    for f in &definition.functions {
        ensure!(
            !f.id.trim().is_empty() && !f.name.trim().is_empty(),
            "role function ID and name are required"
        );
        ensure!(ids.insert(&f.id), "duplicate role function");
    }
    Ok(())
}

fn insert(
    db: &Connection,
    definition: RoleDefinition,
    defaults: ExecutionPreferences,
) -> Result<RoleRevision> {
    validate_definition(&definition)?;
    db.execute("INSERT INTO roles(revision) VALUES(1)", [])?;
    let role = RoleRevision {
        reference: RoleRef {
            id: db.last_insert_rowid(),
            revision: 1,
        },
        definition,
        defaults,
    };
    db.execute(
        "INSERT INTO role_revisions VALUES(?1,1,?2)",
        params![role.reference.id, encode(&role)?],
    )?;
    Ok(role)
}

fn current(db: &Connection, id: i64) -> Result<RoleRevision> {
    decode(db.query_row("SELECT r.data FROM roles a JOIN role_revisions r ON r.role_id=a.id AND r.revision=a.revision WHERE a.id=?1", [id], |r| r.get(0)).context("role does not exist")?)
}

pub(crate) fn normalize(db: &Connection, config: &mut TeamConfig) -> Result<()> {
    config.validate()?;
    ensure!(
        config.runtime_models.is_empty(),
        "task model changes cannot be saved as team settings"
    );
    let mut seen = std::collections::HashSet::new();
    for index in 0..config.roles.len() {
        let role = &config.roles[index];
        let value = definition(config, role)?;
        let reference = if let Some(reference) = role.definition {
            let saved = current(db, reference.id)?;
            ensure!(
                saved.reference == reference,
                "role changed; reload before saving the team"
            );
            ensure!(
                saved.definition == value,
                "edit the independent role instead of its team snapshot"
            );
            reference
        } else {
            insert(db, value, config.execution_preferences(&role.id, None)?)?.reference
        };
        ensure!(
            seen.insert(reference.id),
            "a role can appear only once in a composition"
        );
        config.roles[index].definition = Some(reference);
    }
    Ok(())
}

pub(crate) fn index_team(db: &Connection, team: &TeamRevision) -> Result<()> {
    db.execute(
        "DELETE FROM team_roles WHERE team_id=?1",
        [team.reference.id],
    )?;
    if team.config.composition == CompositionKind::SavedTeam {
        for role in &team.config.roles {
            if let Some(reference) = role.definition {
                db.execute(
                    "INSERT INTO team_roles VALUES(?1,?2)",
                    params![team.reference.id, reference.id],
                )?;
            }
        }
    }
    Ok(())
}

pub(crate) fn migrate(db: &Connection) -> Result<()> {
    db.execute_batch("CREATE TABLE roles(id INTEGER PRIMARY KEY AUTOINCREMENT,revision INTEGER NOT NULL);
        CREATE TABLE role_revisions(role_id INTEGER NOT NULL REFERENCES roles(id),revision INTEGER NOT NULL,data TEXT NOT NULL,PRIMARY KEY(role_id,revision));
        CREATE TABLE team_roles(team_id INTEGER NOT NULL REFERENCES teams(id),role_id INTEGER NOT NULL REFERENCES roles(id),PRIMARY KEY(team_id,role_id));
        CREATE INDEX role_teams ON team_roles(role_id,team_id);
        PRAGMA user_version=19;")?;
    let has_column: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('teams') WHERE name='ad_hoc')",
        [],
        |r| r.get(0),
    )?;
    if !has_column {
        db.execute(
            "ALTER TABLE teams ADD COLUMN ad_hoc INTEGER NOT NULL DEFAULT 0",
            [],
        )?;
    }
    let refs = db
        .prepare("SELECT id,revision FROM teams WHERE deleted=0")?
        .query_map([], |r| {
            Ok(TeamRef {
                id: r.get(0)?,
                revision: r.get(1)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for reference in refs {
        let mut config = crate::teams::revision(db, reference)?.config;
        for role in &mut config.roles {
            role.definition = None;
        }
        normalize(db, &mut config)?;
        // Old task references keep their exact JSON, including retired settings.
        crate::teams::write_revision(db, reference, config)?;
    }
    // A general role is available even when upgrading a customized installation.
    insert(db, RoleDefinition {
        name: "General".into(),
        instructions: "Handle the request from planning through completion. Verify the result with evidence appropriate to the work.".into(),
        kind: RoleKind::Work,
        functions: vec![],
    }, default_execution(db)?)?;
    Ok(())
}

fn default_execution(db: &Connection) -> Result<ExecutionPreferences> {
    let config = crate::teams::revision(db, crate::teams::choose(db, None)?)?.config;
    config
        .orchestrator
        .as_deref()
        .map(|role| config.execution_preferences(role, None))
        .unwrap_or(Ok(config.preferences))
}

/// Effort is an internal supported value. Retain a compatible saved value,
/// otherwise use medium when offered or the provider's first listed level.
pub(crate) fn model_execution(
    model: &ModelId,
    previous: &ExecutionPreferences,
    catalog: &[ModelCapabilities],
) -> Result<ExecutionPreferences> {
    let matches: Vec<_> = catalog.iter().filter(|c| &c.model == model).collect();
    ensure!(
        matches.len() == 1,
        "selected model is unavailable or ambiguous"
    );
    let effort = match &matches[0].effort {
        EffortSupport::ModelDefined => Effort::ModelDefined,
        EffortSupport::Levels(levels) => {
            let saved = match &previous.effort {
                Preference::Fixed(Effort::Level(v))
                    if previous.model == Preference::Fixed(model.clone()) && levels.contains(v) =>
                {
                    Some(v)
                }
                _ => None,
            };
            Effort::Level(
                saved
                    .or_else(|| levels.iter().find(|v| v.as_str() == "medium"))
                    .or_else(|| levels.first())
                    .context("model has no supported effort")?
                    .clone(),
            )
        }
    };
    let choices = ExecutionPreferences {
        model: Preference::Fixed(model.clone()),
        effort: Preference::Fixed(effort.clone()),
    };
    ExecutionSelection::resolve(choices.clone(), model, effort, "saved role model", catalog)?;
    Ok(choices)
}

fn compose(
    db: &Connection,
    name: String,
    selected: &[RoleRef],
    planner: Option<i64>,
    models: Option<&[RoleBinding]>,
    catalog: &[ModelCapabilities],
) -> Result<TeamConfig> {
    ensure!(!selected.is_empty(), "select at least one role");
    let mut config = TeamConfig::recommended(name, &[], &[])?;
    config.roles.clear();
    config.functions.clear();
    config.orchestrator = None;
    for reference in selected {
        let role = current(db, reference.id)?;
        ensure!(
            role.reference == *reference,
            "role changed; reload before selecting it"
        );
        let execution = match models.and_then(|values| values.iter().find(|v| v.role == *reference))
        {
            Some(binding) => model_execution(&binding.model, &role.defaults, catalog)?,
            None if matches!(role.defaults.model, Preference::Sitta) => default_execution(db)?,
            None => role.defaults.clone(),
        };
        let id = format!("role-{}", reference.id);
        if planner == Some(reference.id) || (planner.is_none() && config.orchestrator.is_none()) {
            config.orchestrator = Some(id.clone());
        }
        let mut functions = Vec::new();
        for function in &role.definition.functions {
            let function = TeamFunction {
                id: format!("{id}/{}", function.id),
                name: function.name.clone(),
                instructions: function.instructions.clone(),
                execution: function.calls_model.then(ExecutionOverrides::default),
            };
            functions.push(function.id.clone());
            config.functions.push(function);
        }
        config.roles.push(TeamRole {
            definition: Some(*reference),
            id,
            name: role.definition.name,
            instructions: role.definition.instructions,
            kind: role.definition.kind,
            required: models
                .and_then(|values| values.iter().find(|v| v.role == *reference))
                .is_some_and(|v| v.required),
            execution: ExecutionOverrides {
                model: Some(execution.model),
                effort: Some(execution.effort),
            },
            functions,
        });
    }
    ensure!(
        config.orchestrator.is_some(),
        "planning role is not selected"
    );
    config.validate()?;
    Ok(config)
}

pub(crate) fn snapshot(
    db: &Connection,
    selected: &[RoleRef],
    planner: Option<i64>,
) -> Result<TeamRef> {
    let mut config = compose(db, "Ad hoc roles".into(), selected, planner, None, &[])?;
    config.composition = CompositionKind::AdHoc;
    let team = crate::teams::insert(db, config)?;
    db.execute("UPDATE teams SET ad_hoc=1 WHERE id=?1", [team.reference.id])?;
    Ok(team.reference)
}

impl Store {
    pub fn roles(&self) -> Result<Vec<RoleRevision>> {
        self.db.prepare("SELECT r.data FROM roles a JOIN role_revisions r ON r.role_id=a.id AND r.revision=a.revision ORDER BY a.id")?.query_map([], |r| r.get::<_,String>(0))?.map(|r| decode(r?)).collect()
    }

    pub fn role_revision(&self, reference: RoleRef) -> Result<RoleRevision> {
        decode(self.db.query_row(
            "SELECT data FROM role_revisions WHERE role_id=?1 AND revision=?2",
            params![reference.id, reference.revision],
            |r| r.get(0),
        )?)
    }

    /// Create a reusable role immediately. Its default execution comes from the
    /// default team's planning role; model editing belongs to team bindings.
    pub fn create_role(&mut self, definition: RoleDefinition) -> Result<RoleRevision> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let role = insert(&tx, definition, default_execution(&tx)?)?;
        tx.commit()?;
        Ok(role)
    }

    pub fn update_role(
        &mut self,
        expected: RoleRef,
        definition: RoleDefinition,
    ) -> Result<RoleRevision> {
        validate_definition(&definition)?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut role = current(&tx, expected.id)?;
        ensure!(
            role.reference == expected,
            "role changed; reload before editing"
        );
        role.reference.revision = role
            .reference
            .revision
            .checked_add(1)
            .context("role revision overflow")?;
        role.definition = definition;
        tx.execute(
            "INSERT INTO role_revisions VALUES(?1,?2,?3)",
            params![expected.id, role.reference.revision, encode(&role)?],
        )?;
        tx.execute(
            "UPDATE roles SET revision=?2 WHERE id=?1",
            params![expected.id, role.reference.revision],
        )?;
        let teams = tx.prepare("SELECT t.id,t.revision FROM teams t JOIN team_roles r ON r.team_id=t.id WHERE r.role_id=?1 AND t.deleted=0 AND t.ad_hoc=0")?.query_map([expected.id], |r| Ok(TeamRef { id:r.get(0)?,revision:r.get(1)? }))?.collect::<rusqlite::Result<Vec<_>>>()?;
        for reference in teams {
            let mut config = crate::teams::revision(&tx, reference)?.config;
            let retired: Vec<_> = config
                .roles
                .iter()
                .filter(|r| r.definition.is_some_and(|d| d.id == expected.id))
                .flat_map(|r| r.functions.clone())
                .collect();
            for member in config
                .roles
                .iter_mut()
                .filter(|r| r.definition.is_some_and(|d| d.id == expected.id))
            {
                let previous: Vec<_> = config
                    .functions
                    .iter()
                    .filter(|f| member.functions.contains(&f.id))
                    .cloned()
                    .collect();
                member.functions.clear();
                for function in &role.definition.functions {
                    let id = format!("{}/{}", member.id, function.id);
                    let execution = function.calls_model.then(|| {
                        previous
                            .iter()
                            .find(|f| f.id == function.id || f.id == id)
                            .and_then(|f| f.execution.clone())
                            .unwrap_or_default()
                    });
                    let next = TeamFunction {
                        id: id.clone(),
                        name: function.name.clone(),
                        instructions: function.instructions.clone(),
                        execution,
                    };
                    if let Some(existing) = config.functions.iter_mut().find(|f| f.id == id) {
                        *existing = next;
                    } else {
                        config.functions.push(next);
                    }
                    member.functions.push(id);
                }
                member.definition = Some(role.reference);
                member.name = role.definition.name.clone();
                member.instructions = role.definition.instructions.clone();
                member.kind = role.definition.kind;
            }
            config.functions.retain(|f| {
                !retired.contains(&f.id) || config.roles.iter().any(|r| r.functions.contains(&f.id))
            });
            config.validate()?;
            crate::teams::write_revision(&tx, reference, config)?;
        }
        tx.commit()?;
        Ok(role)
    }

    /// Team model selection is per role. No role definition or other team changes.
    pub fn create_role_team(
        &mut self,
        name: impl Into<String>,
        bindings: &[RoleBinding],
        planner: Option<i64>,
        catalog: &[ModelCapabilities],
    ) -> Result<TeamRevision> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let selected: Vec<_> = bindings.iter().map(|b| b.role).collect();
        let config = compose(
            &tx,
            name.into(),
            &selected,
            planner,
            Some(bindings),
            catalog,
        )?;
        let team = crate::teams::insert(&tx, config)?;
        index_team(&tx, &team)?;
        tx.commit()?;
        Ok(team)
    }

    pub fn set_role_model(
        &mut self,
        expected: TeamRef,
        role: i64,
        model: ModelId,
        catalog: &[ModelCapabilities],
    ) -> Result<TeamRevision> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        ensure!(
            crate::teams::choose(&tx, Some(expected.id))? == expected,
            "team changed; reload before editing"
        );
        let mut config = crate::teams::revision(&tx, expected)?.config;
        let member = config
            .roles
            .iter_mut()
            .find(|r| r.definition.is_some_and(|d| d.id == role))
            .context("role is not in this team")?;
        let previous = ExecutionPreferences {
            model: member
                .execution
                .model
                .clone()
                .unwrap_or(config.preferences.model.clone()),
            effort: member
                .execution
                .effort
                .clone()
                .unwrap_or(config.preferences.effort.clone()),
        };
        let choices = model_execution(&model, &previous, catalog)?;
        member.execution = ExecutionOverrides {
            model: Some(choices.model),
            effort: Some(choices.effort),
        };
        // Retire function-specific model overrides for this binding only. Old
        // task revisions retain them; other roles may still use the old function.
        let old_functions = member.functions.clone();
        member.functions.clear();
        let functions: Vec<_> = config
            .functions
            .iter()
            .filter(|f| old_functions.contains(&f.id))
            .cloned()
            .collect();
        for mut function in functions {
            let local = function
                .id
                .strip_prefix(&format!("{}/", member.id))
                .unwrap_or(&function.id);
            function.id = format!("{}/{}", member.id, local);
            if function.execution.is_some() {
                function.execution = Some(ExecutionOverrides::default());
            }
            member.functions.push(function.id.clone());
            if let Some(previous) = config.functions.iter_mut().find(|f| f.id == function.id) {
                *previous = function;
            } else {
                config.functions.push(function);
            }
        }
        config.functions.retain(|f| {
            !old_functions.contains(&f.id)
                || config.roles.iter().any(|r| r.functions.contains(&f.id))
        });
        let team = crate::teams::write_revision(&tx, expected, config)?;
        tx.commit()?;
        Ok(team)
    }

    /// Pin an ad-hoc composition without publishing it in the saved team list.
    pub fn create_task_with_roles(
        &mut self,
        request: &str,
        workspace: &std::path::Path,
        selected: &[RoleRef],
        planner: Option<i64>,
    ) -> Result<Task> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let reference = snapshot(&tx, selected, planner)?;
        let task = crate::store::create_task_in(&tx, &self.path, request, workspace, reference)?;
        tx.commit()?;
        Ok(task)
    }
}
