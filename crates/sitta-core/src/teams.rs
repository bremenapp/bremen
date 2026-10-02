//! Reusable user configuration. Revisions are immutable and shared by tasks;
//! creating or editing a team never starts a provider or makes a model call.
use crate::{store::*, *};
use anyhow::{ensure, Context, Result};
use rusqlite::{params, Connection, TransactionBehavior};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamRef {
    pub id: i64,
    pub revision: i64,
}

/// A saved, explicit alternative. IDs are stable within a fallback list.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamFallback {
    pub id: String,
    pub model: ModelId,
    pub effort: Preference<Effort>,
}

/// None inherits; Some(Sitta) explicitly requests automatic selection instead.
/// An empty fallback list disables inherited fallbacks.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecutionOverrides {
    pub model: Option<Preference<ModelId>>,
    pub effort: Option<Preference<Effort>>,
    pub fallbacks: Option<Vec<TeamFallback>>,
}

/// Review roles run in a separate read-only attempt. Role names carry no authority.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoleKind {
    #[default]
    Work,
    Review,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamRole {
    #[serde(default)]
    pub kind: RoleKind,
    /// An explicit team requirement; optional roles may be omitted with a reason.
    #[serde(default)]
    pub required: bool,
    pub id: String,
    pub name: String,
    pub instructions: String,
    pub execution: ExecutionOverrides,
    pub functions: Vec<String>,
}

/// A configurable task function, not an installed tool or an execution permission.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamFunction {
    pub id: String,
    pub name: String,
    pub instructions: String,
    /// None describes a function that does not make a model call.
    pub execution: Option<ExecutionOverrides>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamConfig {
    pub name: String,
    pub instructions: String,
    pub orchestrator: Option<String>,
    pub preferences: ExecutionPreferences,
    pub fallbacks: Vec<TeamFallback>,
    pub roles: Vec<TeamRole>,
    pub functions: Vec<TeamFunction>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamRevision {
    pub reference: TeamRef,
    pub config: TeamConfig,
}

/// Selection from a pinned team. Omission on a new proposal means the primary
/// configuration for Assignment.role in the task's already selected revision.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamExecution {
    pub team: TeamRef,
    pub function: Option<String>,
    pub fallback: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecommendationTarget {
    Team,
    Role(String),
    Function(String),
}

/// A concrete recommendation from the caller, checked against discovered models.
/// The core does not rank models or infer equivalent effort levels.
#[derive(Clone, Debug)]
pub struct TeamRecommendation {
    pub target: RecommendationTarget,
    pub model: ModelId,
    pub effort: Effort,
}

fn nonempty(value: &str, field: &str) -> Result<()> {
    ensure!(!value.trim().is_empty(), "{field} is required");
    Ok(())
}

fn model_identity(model: &ModelId) -> Result<()> {
    for value in [
        &model.provider,
        &model.account,
        &model.product,
        &model.model,
    ] {
        nonempty(value, "model identity")?;
    }
    Ok(())
}

fn preferences(value: &ExecutionPreferences) -> Result<()> {
    if let Preference::Fixed(model) = &value.model {
        model_identity(model)?;
    }
    if let Preference::Fixed(Effort::Level(effort)) = &value.effort {
        nonempty(effort, "effort")?;
    }
    Ok(())
}

fn fallbacks(values: &[TeamFallback]) -> Result<()> {
    let mut ids = HashSet::new();
    for value in values {
        nonempty(&value.id, "fallback ID")?;
        ensure!(ids.insert(&value.id), "duplicate fallback ID");
        preferences(&ExecutionPreferences {
            model: Preference::Fixed(value.model.clone()),
            effort: value.effort.clone(),
        })?;
    }
    Ok(())
}

impl ExecutionOverrides {
    fn apply(&self, choices: &mut ExecutionPreferences, alternatives: &mut Vec<TeamFallback>) {
        if let Some(model) = &self.model {
            choices.model = model.clone();
        }
        if let Some(effort) = &self.effort {
            choices.effort = effort.clone();
        }
        if let Some(values) = &self.fallbacks {
            alternatives.clone_from(values);
        }
    }

    fn validate(&self) -> Result<()> {
        preferences(&ExecutionPreferences {
            model: self.model.clone().unwrap_or_default(),
            effort: self.effort.clone().unwrap_or_default(),
        })?;
        if let Some(values) = &self.fallbacks {
            fallbacks(values)?;
        }
        Ok(())
    }
}

impl TeamConfig {
    /// Editable starter roles/functions, with automatic model and effort defaults
    /// when no concrete recommendation is supplied. Discovery is supplied data:
    /// this function does not contact providers or open their processes.
    pub fn recommended(
        name: impl Into<String>,
        recommendations: &[TeamRecommendation],
        catalog: &[ModelCapabilities],
    ) -> Result<Self> {
        let mut value = Self {
            name: name.into(),
            instructions: "Use the roles and functions needed for the request. Preserve progress and verify the result.".into(),
            orchestrator: Some("orchestrator".into()),
            preferences: ExecutionPreferences::default(),
            fallbacks: vec![],
            roles: [
                ("orchestrator", "Orchestration", "Plan the next action from the request, saved progress and evidence. Skip unnecessary role calls."),
                ("requirements", "Requirements", "Clarify material ambiguity and define the requested outcome."),
                ("design", "Technical design", "Choose a simple design that fits the project and its constraints."),
                ("ux", "UI/UX", "Design the user flow and interface for the requested outcome."),
                ("implementation", "Implementation", "Implement the requested change and respond to verification failures."),
                ("verification", "Verification", "Independently inspect the changes and propose checks grounded in the requested outcome."),
            ].into_iter().map(|(id, name, instructions)| TeamRole {
                id: id.into(), name: name.into(), instructions: instructions.into(),
                kind: if id == "verification" { RoleKind::Review } else { RoleKind::Work },
                required: false,
                execution: ExecutionOverrides::default(),
                functions: vec!["align".into(), "expression".into()],
            }).collect(),
            functions: [
                ("align", "Align", "Resolve material ambiguity when needed; do not force questions for a clear request."),
                ("expression", "Language and expression", "Adapt wording when needed while preserving meaning and the user's language."),
            ].into_iter().map(|(id, name, instructions)| TeamFunction {
                id: id.into(), name: name.into(), instructions: instructions.into(),
                execution: Some(ExecutionOverrides::default()),
            }).collect(),
        };
        let mut targets = Vec::new();
        for recommendation in recommendations {
            ensure!(
                !targets.contains(&recommendation.target),
                "duplicate recommendation target"
            );
            targets.push(recommendation.target.clone());
            let choices = ExecutionPreferences {
                model: Preference::Fixed(recommendation.model.clone()),
                effort: Preference::Fixed(recommendation.effort.clone()),
            };
            ExecutionSelection::resolve(
                choices.clone(),
                &recommendation.model,
                recommendation.effort.clone(),
                "team creation recommendation",
                catalog,
            )?;
            let overrides = match &recommendation.target {
                RecommendationTarget::Team => {
                    value.preferences = choices;
                    continue;
                }
                RecommendationTarget::Role(id) => {
                    &mut value
                        .roles
                        .iter_mut()
                        .find(|role| &role.id == id)
                        .context("unknown recommended role")?
                        .execution
                }
                RecommendationTarget::Function(id) => value
                    .functions
                    .iter_mut()
                    .find(|function| &function.id == id)
                    .context("unknown recommended function")?
                    .execution
                    .as_mut()
                    .context("function does not call a model")?,
            };
            overrides.model = Some(choices.model);
            overrides.effort = Some(choices.effort);
        }
        value.validate()?;
        Ok(value)
    }

    pub fn validate(&self) -> Result<()> {
        nonempty(&self.name, "team name")?;
        preferences(&self.preferences)?;
        fallbacks(&self.fallbacks)?;
        let mut functions = HashSet::new();
        for function in &self.functions {
            nonempty(&function.id, "function ID")?;
            nonempty(&function.name, "function name")?;
            ensure!(functions.insert(&function.id), "duplicate function ID");
            if let Some(execution) = &function.execution {
                execution.validate()?;
            }
        }
        let mut roles = HashSet::new();
        for role in &self.roles {
            nonempty(&role.id, "role ID")?;
            nonempty(&role.name, "role name")?;
            ensure!(roles.insert(&role.id), "duplicate role ID");
            role.execution.validate()?;
            let mut connected = HashSet::new();
            for id in &role.functions {
                ensure!(functions.contains(id), "role refers to a missing function");
                ensure!(connected.insert(id), "duplicate role function");
            }
        }
        if let Some(id) = &self.orchestrator {
            ensure!(roles.contains(id), "orchestrator role is missing");
        }
        Ok(())
    }

    /// Resolve saved concrete values without model ranking or CLI defaults.
    /// Legacy automatic preferences remain readable but need explicit configuration.
    pub fn configured_execution(
        &self,
        role: &str,
        function: Option<&str>,
        fallback: Option<&str>,
    ) -> Result<(ModelId, Effort)> {
        let choices = self.execution_preferences(role, function, fallback)?;
        let (Preference::Fixed(model), Preference::Fixed(effort)) = (choices.model, choices.effort)
        else {
            anyhow::bail!("configure a concrete team model and effort before orchestration");
        };
        Ok((model, effort))
    }

    pub(crate) fn role(&self, id: &str) -> Result<&TeamRole> {
        self.roles
            .iter()
            .find(|r| r.id == id)
            .context("role is not in the selected team")
    }

    /// Resolve each field through function -> role -> team, then select only an
    /// explicitly configured fallback when requested. This is not a scheduler.
    pub fn execution_preferences(
        &self,
        role: &str,
        function: Option<&str>,
        fallback: Option<&str>,
    ) -> Result<ExecutionPreferences> {
        let role = self
            .roles
            .iter()
            .find(|value| value.id == role)
            .context("role is not in the selected team")?;
        let mut choices = self.preferences.clone();
        let mut alternatives = self.fallbacks.clone();
        role.execution.apply(&mut choices, &mut alternatives);
        if let Some(id) = function {
            ensure!(
                role.functions.iter().any(|value| value == id),
                "function is not enabled for this role"
            );
            let function = self
                .functions
                .iter()
                .find(|value| value.id == id)
                .context("function is not in the selected team")?;
            function
                .execution
                .as_ref()
                .context("function does not call a model")?
                .apply(&mut choices, &mut alternatives);
        }
        if let Some(id) = fallback {
            let alternative = alternatives
                .iter()
                .find(|value| value.id == id)
                .context("fallback is not configured for this role and function")?;
            choices = ExecutionPreferences {
                model: Preference::Fixed(alternative.model.clone()),
                effort: alternative.effort.clone(),
            };
        }
        Ok(choices)
    }
}

pub(crate) fn migrate(db: &Connection) -> Result<()> {
    db.execute_batch("CREATE TABLE teams(id INTEGER PRIMARY KEY AUTOINCREMENT,revision INTEGER NOT NULL,deleted INTEGER NOT NULL DEFAULT 0);
        CREATE TABLE team_revisions(team_id INTEGER NOT NULL REFERENCES teams(id),revision INTEGER NOT NULL,data TEXT NOT NULL,PRIMARY KEY(team_id,revision));
        CREATE TABLE team_default(singleton INTEGER PRIMARY KEY CHECK(singleton=1),team_id INTEGER NOT NULL REFERENCES teams(id));
        CREATE TABLE task_teams(task_id INTEGER PRIMARY KEY REFERENCES tasks(id),team_id INTEGER NOT NULL,revision INTEGER NOT NULL,FOREIGN KEY(team_id,revision) REFERENCES team_revisions(team_id,revision));")?;
    let team = insert(db, TeamConfig::recommended("Default", &[], &[])?)?;
    db.execute("INSERT INTO team_default VALUES(1,?1)", [team.reference.id])?;
    db.pragma_update(None, "user_version", 9)?;
    Ok(())
}

fn insert(db: &Connection, config: TeamConfig) -> Result<TeamRevision> {
    config.validate()?;
    db.execute("INSERT INTO teams(revision) VALUES(1)", [])?;
    let reference = TeamRef {
        id: db.last_insert_rowid(),
        revision: 1,
    };
    db.execute(
        "INSERT INTO team_revisions VALUES(?1,?2,?3)",
        params![reference.id, reference.revision, encode(&config)?],
    )?;
    Ok(TeamRevision { reference, config })
}

fn active(db: &Connection, id: i64) -> Result<TeamRef> {
    let revision = db
        .query_row(
            "SELECT revision FROM teams WHERE id=?1 AND deleted=0",
            [id],
            |row| row.get(0),
        )
        .context("team is missing or deleted")?;
    Ok(TeamRef { id, revision })
}

pub(crate) fn revision(db: &Connection, reference: TeamRef) -> Result<TeamRevision> {
    let config = decode(db.query_row(
        "SELECT data FROM team_revisions WHERE team_id=?1 AND revision=?2",
        params![reference.id, reference.revision],
        |row| row.get(0),
    )?)?;
    Ok(TeamRevision { reference, config })
}

pub(crate) fn choose(db: &Connection, team: Option<i64>) -> Result<TeamRef> {
    let id = match team {
        Some(id) => id,
        None => db.query_row(
            "SELECT team_id FROM team_default WHERE singleton=1",
            [],
            |row| row.get(0),
        )?,
    };
    active(db, id)
}

pub(crate) fn attach(db: &Connection, task: i64, team: TeamRef) -> Result<()> {
    db.execute("INSERT INTO task_teams VALUES(?1,?2,?3) ON CONFLICT(task_id) DO UPDATE SET team_id=excluded.team_id,revision=excluded.revision", params![task, team.id, team.revision])?;
    Ok(())
}

/// Derive authority from the task's saved revision, never a proposal's preferences.
/// Legacy tasks remain explicit, unbound tasks until the user selects a team.
pub(crate) fn bind_assignment(
    db: &Connection,
    task: &Task,
    assignment: &mut Assignment,
) -> Result<()> {
    let Some(reference) = task.team else {
        ensure!(
            assignment.team.is_none(),
            "select a team for this legacy task before using a team assignment"
        );
        return Ok(());
    };
    let selection = assignment
        .selection
        .as_mut()
        .context("execution selection is missing")?;
    // Keep validation of the proposal's own fixed choices; they cannot be
    // silently relaxed while adopting the team's constraints.
    selection.validate(&assignment.model)?;
    let binding = assignment.team.clone().unwrap_or(TeamExecution {
        team: reference,
        function: None,
        fallback: None,
    });
    ensure!(
        binding.team == reference,
        "assignment uses a different team or configuration revision"
    );
    let config = revision(db, reference)?.config;
    let orchestrated: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM orchestrations WHERE task_id=?1)",
        [task.id],
        |r| r.get(0),
    )?;
    if orchestrated {
        let (model, effort) = config.configured_execution(
            &assignment.role,
            binding.function.as_deref(),
            binding.fallback.as_deref(),
        )?;
        ensure!(
            assignment.model == model && selection.effort == effort,
            "assignment changed the configured team execution"
        );
        crate::task_plan::authorize_role(db, task, &assignment.role)?;
    }
    ensure!(
        config.role(&assignment.role)?.kind != RoleKind::Review || !assignment.writes_workspace,
        "a review role cannot write the workspace"
    );
    let expected = config.execution_preferences(
        &assignment.role,
        binding.function.as_deref(),
        binding.fallback.as_deref(),
    )?;
    let mut resolved = ExecutionSelection {
        preferences: expected,
        effort: selection.effort.clone(),
        reason: selection.reason.clone(),
    };
    resolved.validate(&assignment.model)?;
    // A caller's explicit choice can narrow automatic team preferences, but
    // cannot override a team constraint. Preserve that choice in the record.
    if matches!(selection.preferences.model, Preference::Fixed(_)) {
        resolved.preferences.model = selection.preferences.model.clone();
    }
    if matches!(selection.preferences.effort, Preference::Fixed(_)) {
        resolved.preferences.effort = selection.preferences.effort.clone();
    }
    *selection = resolved;
    assignment.team = Some(binding);
    Ok(())
}

impl Store {
    pub fn teams(&self) -> Result<Vec<TeamRevision>> {
        let mut query = self.db.prepare("SELECT t.id,t.revision,r.data FROM teams t JOIN team_revisions r ON r.team_id=t.id AND r.revision=t.revision WHERE t.deleted=0 ORDER BY t.id")?;
        let rows = query.query_map([], |row| {
            Ok((
                TeamRef {
                    id: row.get(0)?,
                    revision: row.get(1)?,
                },
                row.get::<_, String>(2)?,
            ))
        })?;
        rows.map(|row| {
            let (reference, data) = row?;
            Ok(TeamRevision {
                reference,
                config: decode(data)?,
            })
        })
        .collect()
    }

    pub fn default_team(&self) -> Result<TeamRevision> {
        let tx = self.db.unchecked_transaction()?;
        revision(&tx, choose(&tx, None)?)
    }

    /// Historical revisions remain readable after editing or deleting a team.
    pub fn team_revision(&self, reference: TeamRef) -> Result<TeamRevision> {
        revision(&self.db, reference)
    }

    pub fn create_team(&mut self, config: TeamConfig) -> Result<TeamRevision> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let team = insert(&tx, config)?;
        tx.commit()?;
        Ok(team)
    }

    pub fn copy_team(&mut self, source: TeamRef, name: impl Into<String>) -> Result<TeamRevision> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut config = revision(&tx, source)?.config;
        config.name = name.into();
        let team = insert(&tx, config)?;
        tx.commit()?;
        Ok(team)
    }

    pub fn update_team(&mut self, expected: TeamRef, config: TeamConfig) -> Result<TeamRevision> {
        config.validate()?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        ensure!(
            active(&tx, expected.id)? == expected,
            "team changed; reload before editing"
        );
        let reference = TeamRef {
            id: expected.id,
            revision: expected
                .revision
                .checked_add(1)
                .context("team revision overflow")?,
        };
        tx.execute(
            "INSERT INTO team_revisions VALUES(?1,?2,?3)",
            params![reference.id, reference.revision, encode(&config)?],
        )?;
        tx.execute(
            "UPDATE teams SET revision=?2 WHERE id=?1",
            params![reference.id, reference.revision],
        )?;
        tx.commit()?;
        Ok(TeamRevision { reference, config })
    }

    pub fn set_default_team(&mut self, id: i64) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        active(&tx, id)?;
        tx.execute("UPDATE team_default SET team_id=?1 WHERE singleton=1", [id])?;
        tx.commit()?;
        Ok(())
    }

    /// Hide a team from new selections, retaining revisions used by older tasks.
    /// Deleting the default requires an explicit replacement in this transaction.
    pub fn delete_team(
        &mut self,
        expected: TeamRef,
        replacement_default: Option<i64>,
    ) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        ensure!(
            active(&tx, expected.id)? == expected,
            "team changed; reload before deleting"
        );
        let count: i64 = tx.query_row("SELECT count(*) FROM teams WHERE deleted=0", [], |row| {
            row.get(0)
        })?;
        ensure!(count > 1, "at least one team must remain");
        let default = choose(&tx, None)?;
        if default.id == expected.id {
            let next = replacement_default.context("choose a replacement default team")?;
            ensure!(
                next != expected.id,
                "replacement default must be another team"
            );
            active(&tx, next)?;
            tx.execute(
                "UPDATE team_default SET team_id=?1 WHERE singleton=1",
                [next],
            )?;
        } else {
            ensure!(
                replacement_default.is_none(),
                "only deleting the default team requires a replacement"
            );
        }
        tx.execute("UPDATE teams SET deleted=1 WHERE id=?1", [expected.id])?;
        tx.commit()?;
        Ok(())
    }

    /// A user-requested configuration change, never an implicit effect of editing
    /// a team. Preserve progress and cancellation; do not stop or replay work.
    pub fn select_task_team(&mut self, id: i64, team_id: i64) -> Result<Task> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut value = task(&tx, id)?;
        ensure!(
            matches!(
                value.state,
                TaskState::Ready | TaskState::Waiting | TaskState::Interrupted
            ),
            "stop and reconcile the task before changing its team"
        );
        workspace_free(&tx, &value.workspace)?;
        let reference = active(&tx, team_id)?;
        if value.team != Some(reference) {
            let previous = latest_checkpoint(&tx, id)?;
            attach(&tx, id, reference)?;
            value.team = Some(reference);
            let saved = checkpoint(
                &tx,
                &value,
                None,
                previous
                    .as_ref()
                    .map(|checkpoint| checkpoint.progress.clone())
                    .unwrap_or_default(),
            )?;
            if let Some(previous) = previous {
                ensure!(
                    previous.workspace_revision == saved.workspace_revision,
                    "workspace changed; reconcile before changing the team"
                );
            }
            tx.execute("UPDATE verifications SET valid=0 WHERE task_id=?1", [id])?;
            audit(&tx, id, None, "team_selected", &reference)?;
        }
        tx.commit()?;
        Ok(value)
    }

    /// Prepare a concrete proposal using pinned team preferences and current
    /// adapter capabilities. Admission checks the saved team again transactionally.
    pub fn resolve_team_assignment(
        &self,
        task_id: i64,
        mut proposal: Assignment,
        function: Option<String>,
        fallback: Option<String>,
        catalog: &[ModelCapabilities],
    ) -> Result<Assignment> {
        let tx = self.db.unchecked_transaction()?;
        let task = task(&tx, task_id)?;
        proposal.team = Some(TeamExecution {
            team: task.team.context("task has no selected team")?,
            function,
            fallback,
        });
        bind_assignment(&tx, &task, &mut proposal)?;
        proposal.selected_effort(catalog)?;
        Ok(proposal)
    }
}

#[cfg(test)]
pub(crate) fn remove_schema_for_legacy_fixture(db: &Connection) {
    db.execute_batch("DROP TABLE agent_tools; DROP TABLE task_plans; DROP TABLE orchestrations; DROP TABLE task_teams; DROP TABLE team_default; DROP TABLE team_revisions; DROP TABLE teams;").unwrap();
    // Fixtures start on the current schema; old persisted JSON had no team fields.
    for table in ["attempts", "checkpoints"] {
        db.execute(
            &format!("UPDATE {table} SET data=json_remove(data,'$.team','$.assignment.team')"),
            [],
        )
        .unwrap();
    }
}
