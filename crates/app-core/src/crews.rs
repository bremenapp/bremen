//! Crews: a role, a saved crew or an ad-hoc composition the user selects for
//! work. Saved crews pin role definition revisions; every selection resolves to
//! the same immutable crew revision, which tasks keep after later edits.
//! Creating or editing a crew never starts a provider or makes a model call.
//!
//! The database tables (`teams`, `team_revisions`, `team_roles`, `task_teams`),
//! the stored JSON keys and the Native wire names (`team`, `saved_team`,
//! `teams`) predate the crew vocabulary and stay unchanged so saved data keeps
//! working without a migration. There is no default team. `team_default`
//! stays in the schema because older stores have it; only tests read it.
use crate::store;
use crate::store::Store;
use crate::{
    Assignment, CompositionKind, Effort, ExecutionPreferences, ExecutionSelection,
    ModelCapabilities, ModelId, Preference, RoleDefinition, RoleRef, RoleRevision, RoleSymbol,
    Speed, Task,
};
use anyhow::{bail, ensure, Context, Result};
#[cfg(target_os = "macos")]
use rusqlite::OptionalExtension;
use rusqlite::{params, Connection, TransactionBehavior};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
#[cfg(target_os = "macos")]
use std::os::unix::fs::MetadataExt;
use std::path::Path;
#[cfg(target_os = "macos")]
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
/// A saved execution revision, including task-local role compositions.
/// The historical table/JSON names remain unchanged.
pub struct CrewRef {
    pub id: i64,
    pub revision: i64,
}

/// Per-role execution values pinned in a configuration snapshot. Compositions
/// fill them from the role definition; an unset value falls back to `preferences`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecutionOverrides {
    pub model: Option<Preference<ModelId>>,
    pub effort: Option<Preference<Effort>>,
    pub speed: Option<Speed>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "SavedCrewRole")]
pub struct CrewRole {
    /// Requires a provider screen tool with host approval and cleanup support.
    #[serde(default)]
    pub requires_computer_use: bool,
    /// Built-in Review policy; preserved through edits and task snapshots.
    #[serde(default)]
    pub fresh_session: bool,
    pub symbol: RoleSymbol,
    #[serde(default)]
    pub effort_requires_selection: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub definition: Option<RoleRef>,
    /// An explicit crew requirement; optional roles may be omitted with a reason.
    #[serde(default)]
    pub required: bool,
    pub id: String,
    pub name: String,
    pub instructions: String,
    #[serde(default)]
    pub execution: ExecutionOverrides,
    pub functions: Vec<String>,
    /// The saved team's own values for this role. `instructions` and
    /// `execution` already include them.
    #[serde(default, skip_serializing_if = "RoleOverride::is_empty")]
    pub custom: RoleOverride,
}

/// A saved team's own instructions, model and effort for one role. They stay
/// when the shared role changes.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoleOverride {
    /// Instructions that replace the shared role's. Teams saved them before
    /// `added` existed; they keep replacing until the user switches them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instructions: Option<String>,
    /// Instructions sent after the shared role's, in this team only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub added: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<RoleRun>,
}

/// A model and the effort it runs at. They change together, so a later shared
/// model cannot strand an effort it does not support.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoleRun {
    pub model: ModelId,
    pub effort: Effort,
}

impl RoleOverride {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Without the values equal to the shared role's: those are not the team's
    /// own. Added instructions are the team's own unless they are blank.
    #[must_use]
    pub(crate) fn relative_to(mut self, role: &RoleDefinition) -> Self {
        if self.instructions.as_ref() == Some(&role.instructions) {
            self.instructions = None;
        }
        if self
            .added
            .as_ref()
            .is_some_and(|text| text.trim().is_empty())
        {
            self.added = None;
        }
        if self.run.as_ref().is_some_and(|run| {
            role.model.as_ref() == Some(&run.model) && role.effort.as_ref() == Some(&run.effort)
        }) {
            self.run = None;
        }
        self
    }

    pub(crate) fn validate(&self) -> Result<()> {
        ensure!(
            self.instructions.is_none() || self.added.is_none(),
            "team instructions either replace or follow the role's"
        );
        if let Some(run) = &self.run {
            model_identity(&run.model)?;
        }
        Ok(())
    }
}

// A saved role without a symbol takes the symbol of its name.
#[derive(Deserialize)]
struct SavedCrewRole {
    #[serde(default)]
    requires_computer_use: bool,
    #[serde(default)]
    fresh_session: bool,
    symbol: Option<RoleSymbol>,
    #[serde(default)]
    effort_requires_selection: bool,
    definition: Option<RoleRef>,
    #[serde(default)]
    required: bool,
    id: String,
    name: String,
    instructions: String,
    #[serde(default)]
    execution: ExecutionOverrides,
    functions: Vec<String>,
    #[serde(default)]
    custom: RoleOverride,
}
impl From<SavedCrewRole> for CrewRole {
    fn from(saved: SavedCrewRole) -> Self {
        Self {
            requires_computer_use: saved.requires_computer_use,
            fresh_session: saved.fresh_session,

            symbol: saved
                .symbol
                .unwrap_or_else(|| RoleSymbol::for_name(&saved.name)),
            effort_requires_selection: saved.effort_requires_selection,
            definition: saved.definition,
            required: saved.required,
            id: saved.id,
            name: saved.name,
            instructions: saved.instructions,
            execution: saved.execution,
            functions: saved.functions,
            custom: saved.custom,
        }
    }
}

/// A configurable task function, not an installed tool or an execution permission.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CrewFunction {
    pub id: String,
    pub name: String,
    pub instructions: String,
    /// None describes a function that does not make a model call.
    pub execution: Option<ExecutionOverrides>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CrewConfig {
    /// Populated only from explicit, separately recorded task model changes.
    #[serde(
        default,
        skip_deserializing,
        skip_serializing_if = "std::collections::BTreeMap::is_empty"
    )]
    pub(crate) runtime_models: std::collections::BTreeMap<String, ExecutionPreferences>,
    #[serde(default)]
    pub composition: CompositionKind,
    pub name: String,
    pub instructions: String,
    pub orchestrator: Option<String>,
    #[serde(default)]
    pub preferences: ExecutionPreferences,
    pub roles: Vec<CrewRole>,
    #[serde(default)]
    pub functions: Vec<CrewFunction>,
    /// Set on a task's private copy of a saved team, made when the user adds
    /// roles to that task alone: the saved team the record book counts it in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
/// The same snapshot shape is used for a role, a saved crew or an ad-hoc crew.
pub struct CrewRevision {
    pub reference: CrewRef,
    pub config: CrewConfig,
    /// When the saved team was first saved, read from its row with any of its
    /// revisions. None for a task's private team and for teams saved before
    /// Bremen recorded it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saved_ms: Option<i64>,
}

/// Adds the column that records when a team was saved.
pub(crate) fn install(db: &Connection) -> Result<()> {
    store::add_column_if_missing(db, "teams", "saved_ms", "INTEGER")
}

/// Function selection within a pinned crew execution. Omission on a new proposal means the primary
/// configuration for Assignment.role in the task's already selected revision.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CrewBinding {
    #[serde(rename = "team")]
    pub crew: CrewRef,
    pub function: Option<String>,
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

impl CrewRole {
    pub(crate) fn selected(
        &self,
        choices: ExecutionPreferences,
    ) -> (Option<ModelId>, Option<Effort>) {
        let model = match choices.model {
            Preference::Fixed(model) => Some(model),
            Preference::Auto => None,
        };
        let effort = match choices.effort {
            Preference::Fixed(effort) if !self.effort_requires_selection => Some(effort),
            _ => None,
        };
        (model, effort)
    }
}

impl ExecutionOverrides {
    fn apply(&self, choices: &mut ExecutionPreferences) {
        if let Some(speed) = self.speed {
            choices.speed = speed;
        }
        if let Some(model) = &self.model {
            choices.model = model.clone();
        }
        if let Some(effort) = &self.effort {
            choices.effort = effort.clone();
        }
    }

    fn validate(&self) -> Result<()> {
        preferences(&ExecutionPreferences {
            speed: Default::default(),
            model: self.model.clone().unwrap_or_default(),
            effort: self.effort.clone().unwrap_or_default(),
        })?;
        Ok(())
    }
}

impl CrewConfig {
    /// Saved roles on this team, by role id.
    pub(crate) fn saved_role_ids(&self) -> HashSet<i64> {
        self.roles
            .iter()
            .filter_map(|r| r.definition.map(|d| d.id))
            .collect()
    }

    /// A saved team as the user keeps it in Teams, not a task's copy of one.
    pub(crate) fn is_shared_saved(&self) -> bool {
        self.composition == CompositionKind::Saved && self.origin.is_none()
    }

    /// Default roles with unset model choices. Makes no provider calls.
    pub fn try_new(name: String) -> Result<Self> {
        Self::starter(name, false)
    }

    pub(crate) fn starter(name: String, all_roles: bool) -> Result<Self> {
        let value = Self {
            runtime_models: Default::default(),
            origin: None,
            composition: CompositionKind::Saved,
            name,
            instructions: "Use the roles needed for the request. Preserve progress and verify the result.".into(),
            orchestrator: Some("orchestrator".into()),
            preferences: ExecutionPreferences::default(),
            roles: [
                ("orchestrator", "Lead", "Coordinate the user's goal in the user's language. Choose the needed roles from the saved team without asking permission to assign them. Give clear instructions, pass results between roles, keep the plan and user decisions, and verify evidence before reporting completion. Do not ask the user to carry messages between models."),
                ("quick", "Quick", "Handle small, well-defined requests promptly and report the result."),
                ("research", "Research", "Research the question using primary sources and the available project evidence. Report useful findings, source addresses and uncertainty."),
                ("design", "Design", "Design the screens and implement the frontend. Follow the project's visual references and use real data. Ask the user first when a necessary design decision depends on their intent or preferences. Verify the result in context and report what the next role needs."),
                ("architecture", "Architecture", "Investigate the relevant code, documents and history, then choose the structure and approach from the user's goal and evidence."),
                ("implementation", "Coding", "Implement and test the requested work, including changes handed over by Design. State what could not be verified."),
                ("verification", "Review", "Independently review the requested outcome and changed code in a fresh session. Verify the relevant behavior, report supported findings, and explain any remaining uncertainty."),
            ].into_iter()
            .filter(|(id, _, _)| all_roles || ["orchestrator", "architecture", "implementation", "verification"].contains(id))
            .map(|(id, name, instructions)| CrewRole {
                requires_computer_use: false,
                fresh_session: id == "verification",
                symbol: match name {
                    "Architecture" => RoleSymbol::Nodes,
                    "Coding" => RoleSymbol::Code,
                    "Review" => RoleSymbol::MagnifyingGlass,
                    "Design" => RoleSymbol::Pen,
                    "Research" => RoleSymbol::Book,
                    _ => RoleSymbol::for_name(name),
                },
                definition: None,
                effort_requires_selection: false,
                id: id.into(), name: name.into(), instructions: instructions.into(),
                required: false, execution: ExecutionOverrides::default(), functions: vec![],
                custom: RoleOverride::default(),
            }).collect(),
            functions: vec![],
        };
        value.validate()?;
        Ok(value)
    }

    pub fn validate(&self) -> Result<()> {
        nonempty(&self.name, "team name")?;
        preferences(&self.preferences)?;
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
        let mut names = HashSet::new();
        for role in &self.roles {
            nonempty(&role.id, "role ID")?;
            nonempty(&role.name, "role name")?;
            ensure!(roles.insert(&role.id), "duplicate role ID");
            ensure!(
                names.insert(role_name_key(&role.name)),
                "Two roles in this team are named {}. Rename one so the Lead can call it.",
                role.name.trim()
            );
            role.execution.validate()?;
            role.custom.validate()?;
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
    ) -> Result<(ModelId, Effort)> {
        self.ensure_role_tools(role)?;
        self.chosen_execution(role, function)
    }

    /// The model and effort saved for a role, whether or not it can run now;
    /// an error says which one still needs a choice.
    pub(crate) fn chosen_execution(
        &self,
        role: &str,
        function: Option<&str>,
    ) -> Result<(ModelId, Effort)> {
        let member = self.role(role)?;
        let choices = self.execution_preferences(role, function)?;
        // Shown to the user as is: name the role and where to fix it.
        let name = &member.name;
        match member.selected(choices) {
            (Some(model), Some(effort)) => Ok((model, effort)),
            (Some(_), None) => {
                bail!("Choose an effort for {name} in Teams, then try again.")
            }
            _ => bail!("Choose a model for {name} in Teams, then try again."),
        }
    }

    // No supported adapter currently exposes screen tools under the app's
    // headless, per-call approval and confirmed-stop contract. Keep this check
    // shared by Lead availability, handoffs, resumes and direct admission.
    fn ensure_role_tools(&self, role: &str) -> Result<()> {
        if let Some(reason) =
            crate::roles::role_tool_unavailability(self.role(role)?.requires_computer_use)
        {
            bail!(reason);
        }
        Ok(())
    }

    /// The roles the Lead can call: every role but the Lead itself.
    pub(crate) fn callable_roles(&self) -> impl Iterator<Item = &CrewRole> {
        let lead = self.orchestrator.as_deref();
        self.roles
            .iter()
            .filter(move |r| Some(r.id.as_str()) != lead)
    }

    pub(crate) fn role(&self, id: &str) -> Result<&CrewRole> {
        self.roles
            .iter()
            .find(|r| r.id == id)
            .context("role is not in the selected team")
    }

    pub(crate) fn team_preferences(&self, role: &CrewRole) -> ExecutionPreferences {
        let mut choices = self.preferences.clone();
        role.execution.apply(&mut choices);
        choices
    }

    /// Resolve historical function -> role -> crew execution values.
    pub fn execution_preferences(
        &self,
        role: &str,
        function: Option<&str>,
    ) -> Result<ExecutionPreferences> {
        let role = self.role(role)?;
        let mut choices = self.team_preferences(role);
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
                .apply(&mut choices);
        }
        Ok(self.task_preferences(role, choices))
    }

    pub(crate) fn task_preferences(
        &self,
        role: &CrewRole,
        team: ExecutionPreferences,
    ) -> ExecutionPreferences {
        self.runtime_models.get(&role.id).cloned().unwrap_or(team)
    }
}

/// A new saved team with `source`'s roles and each role's own values.
pub(crate) fn save_copy(
    db: &Connection,
    source: &CrewConfig,
    name: String,
) -> Result<CrewRevision> {
    ensure!(
        source.composition != CompositionKind::AdHoc,
        "use role selection for an ad-hoc task"
    );
    ensure!(
        source.callable_roles().next().is_some(),
        "approve the team before saving it"
    );
    let config = crate::roles::saved_copy(db, source, name)?;
    let crew = insert(db, config)?;
    crate::roles::index_crew(db, &crew)?;
    Ok(crew)
}

fn encode_config(config: &CrewConfig) -> Result<String> {
    // A task's private copy is saved whole like an ad-hoc team, so it keeps
    // its origin; role bindings have no place for it.
    if config.is_shared_saved() {
        return store::encode(&crate::roles::SavedComposition {
            orchestrator: config.orchestrator.clone(),
            role_bindings: config
                .roles
                .iter()
                .map(|r| {
                    Ok(crate::roles::SavedMember {
                        id: r.id.clone(),
                        functions: r.functions.clone(),
                        role: r.definition.context("Saved team has no role definition")?,
                        required: r.required,
                        custom: r.custom.clone(),
                    })
                })
                .collect::<Result<_>>()?,
            name: config.name.clone(),
            instructions: config.instructions.clone(),
        });
    }
    store::encode(config)
}

/// The Lead calls a role by name, ignoring ASCII case and outer spaces, so
/// names with one key are one role to it.
pub(crate) fn role_name_key(name: &str) -> String {
    name.trim().to_ascii_lowercase()
}

pub(crate) fn same_role_name(a: &str, b: &str) -> bool {
    a.trim().eq_ignore_ascii_case(b.trim())
}

pub(crate) fn insert(db: &Connection, config: CrewConfig) -> Result<CrewRevision> {
    config.validate()?;
    let saved_ms = store::now()?;
    db.execute(
        "INSERT INTO teams(revision,saved_ms) VALUES(1,?1)",
        [saved_ms],
    )?;
    let reference = CrewRef {
        id: db.last_insert_rowid(),
        revision: 1,
    };
    db.execute(
        "INSERT INTO team_revisions VALUES(?1,?2,?3)",
        params![reference.id, reference.revision, saved_config(db, &config)?],
    )?;
    Ok(CrewRevision {
        reference,
        config,
        saved_ms: Some(saved_ms),
    })
}

/// A team only one task uses: Auto, roles picked for a task, or a task's copy
/// of a saved team. Trash removes it with the task.
pub(crate) fn insert_private(db: &Connection, config: CrewConfig) -> Result<CrewRevision> {
    let mut crew = insert(db, config)?;
    db.execute(
        "UPDATE teams SET ad_hoc=1,saved_ms=NULL WHERE id=?1",
        [crew.reference.id],
    )?;
    crew.saved_ms = None;
    Ok(crew)
}

pub(crate) fn write_revision(
    db: &Connection,
    expected: CrewRef,
    config: CrewConfig,
) -> Result<CrewRevision> {
    config.validate()?;
    let reference = CrewRef {
        id: expected.id,
        revision: expected
            .revision
            .checked_add(1)
            .context("team revision overflow")?,
    };
    db.execute(
        "INSERT INTO team_revisions VALUES(?1,?2,?3)",
        params![reference.id, reference.revision, saved_config(db, &config)?],
    )?;
    ensure!(
        db.execute(
            "UPDATE teams SET revision=?2 WHERE id=?1 AND revision=?3",
            params![reference.id, reference.revision, expected.revision]
        )? == 1,
        "team changed; reload before editing"
    );
    let crew = CrewRevision {
        reference,
        config,
        saved_ms: saved_ms(db, reference.id)?,
    };
    crate::roles::index_crew(db, &crew)?;
    Ok(crew)
}

fn active(db: &Connection, id: i64) -> Result<CrewRef> {
    let revision = db
        .query_row(
            "SELECT revision FROM teams WHERE id=?1 AND deleted=0 AND ad_hoc=0",
            [id],
            |row| row.get(0),
        )
        .context("team is missing or deleted")?;
    Ok(CrewRef { id, revision })
}

pub(crate) fn revision(db: &Connection, reference: CrewRef) -> Result<CrewRevision> {
    resolved_revision(db, reference, &crate::accounts::AccountDefaults::read(db)?)
}

pub(crate) fn task_revision(
    db: &Connection,
    task: i64,
    reference: CrewRef,
) -> Result<CrewRevision> {
    let saved: String = db.query_row(
        "SELECT account_defaults FROM task_teams WHERE task_id=?1",
        [task],
        |r| r.get(0),
    )?;
    resolved_revision(db, reference, &serde_json::from_str(&saved)?)
}

fn resolved_revision(
    db: &Connection,
    reference: CrewRef,
    defaults: &crate::accounts::AccountDefaults,
) -> Result<CrewRevision> {
    let (data, saved_ms): (String, Option<i64>) = db.query_row(
        "SELECT r.data,t.saved_ms FROM team_revisions r JOIN teams t ON t.id=r.team_id WHERE r.team_id=?1 AND r.revision=?2",
        params![reference.id, reference.revision],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let config = decode_config(db, &data, defaults)?;
    Ok(CrewRevision {
        reference,
        config,
        saved_ms,
    })
}

/// When a team was first saved; None for a private team or an older one.
fn saved_ms(db: &Connection, team: i64) -> Result<Option<i64>> {
    Ok(
        db.query_row("SELECT saved_ms FROM teams WHERE id=?1", [team], |row| {
            row.get(0)
        })?,
    )
}

fn decode_config(
    db: &Connection,
    data: &str,
    defaults: &crate::accounts::AccountDefaults,
) -> Result<CrewConfig> {
    let value: serde_json::Value = serde_json::from_str(data)?;
    let mut config: CrewConfig = if value.get("role_bindings").is_some() {
        crate::roles::restore_composition(db, serde_json::from_value(value)?, defaults)?
    } else {
        serde_json::from_value(value)?
    };
    crate::accounts::each_model(&mut config, |model| defaults.resolve(model));
    Ok(config)
}

/// The saved form of a team: models on their subscription's default account
/// follow the default.
fn saved_config(db: &Connection, config: &CrewConfig) -> Result<String> {
    let mut saved = config.clone();
    let defaults = crate::accounts::defaults(db)?;
    crate::accounts::each_model(&mut saved, |model| {
        crate::accounts::release(model, &defaults);
    });
    encode_config(&saved)
}

pub(crate) fn choose(db: &Connection, id: i64) -> Result<CrewRef> {
    active(db, id)
}

/// The team a test task without a named team uses, made on first use.
#[cfg(any(test, feature = "test-support"))]
pub(crate) fn fixture(db: &Connection) -> Result<CrewRef> {
    let saved: Option<i64> = db
        .query_row(
            "SELECT d.team_id FROM team_default d JOIN teams t ON t.id=d.team_id WHERE d.singleton=1 AND t.deleted=0",
            [],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(id) = saved {
        return active(db, id);
    }
    let crew = crate::roles::fixture_team(db)?;
    db.execute(
        "INSERT OR REPLACE INTO team_default VALUES(1,?1)",
        [crew.reference.id],
    )?;
    Ok(crew.reference)
}

pub(crate) fn attach(db: &Connection, task: i64, crew: CrewRef) -> Result<()> {
    let defaults = crate::accounts::AccountDefaults::read(db)?;
    let config = resolved_revision(db, crew, &defaults)?.config;
    crate::roles::require_lead(&config)?;
    ensure!(
        config.roles.iter().all(|r| !r.effort_requires_selection),
        "choose a supported effort for each role before creating a task"
    );
    db.execute("INSERT INTO task_teams(task_id,team_id,revision,account_defaults) VALUES(?1,?2,?3,?4) ON CONFLICT(task_id) DO UPDATE SET team_id=excluded.team_id,revision=excluded.revision,account_defaults=excluded.account_defaults", params![task, crew.id, crew.revision, serde_json::to_string(&defaults)?])?;
    Ok(())
}

/// Derive authority from the task's saved revision, never a proposal's preferences.
/// Legacy tasks remain explicit, unbound tasks until the user selects a crew.
pub(crate) fn bind_assignment(
    db: &Connection,
    task: &Task,
    assignment: &mut Assignment,
) -> Result<()> {
    ensure!(
        crate::limits::read(db, task.id)?.is_none(),
        "answer the usage-limit question before assigning work"
    );
    let Some(reference) = task.crew else {
        ensure!(
            assignment.crew.is_none(),
            "select a team for this legacy task before using a team assignment"
        );
        return Ok(());
    };
    let selection = assignment
        .selection
        .as_mut()
        .context("execution selection is missing")?;
    // Keep validation of the proposal's own fixed choices; they cannot be
    // silently relaxed while adopting the crew's constraints.
    selection.validate(&assignment.model)?;
    let binding = assignment.crew.clone().unwrap_or(CrewBinding {
        crew: reference,
        function: None,
    });
    ensure!(
        binding.crew == reference,
        "assignment uses a different team or configuration revision"
    );
    let config = crate::limits::effective_execution(db, task.id)?.config;
    config.ensure_role_tools(&assignment.role)?;
    let orchestrated: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM orchestrations WHERE task_id=?1)",
        [task.id],
        |r| r.get(0),
    )?;
    if orchestrated {
        let (model, effort) =
            config.configured_execution(&assignment.role, binding.function.as_deref())?;
        ensure!(
            assignment.model == model && selection.effort == effort,
            "assignment changed the configured team execution"
        );
    }
    let expected = config.execution_preferences(&assignment.role, binding.function.as_deref())?;
    ensure!(
        selection.preferences.speed == expected.speed,
        "assignment changed the configured speed"
    );
    let mut resolved = ExecutionSelection {
        preferences: expected,
        effort: selection.effort.clone(),
        reason: selection.reason.clone(),
    };
    resolved.validate(&assignment.model)?;
    // A caller's explicit choice can narrow automatic crew preferences, but
    // cannot override a crew constraint. Preserve that choice in the record.
    if matches!(selection.preferences.model, Preference::Fixed(_)) {
        resolved.preferences.model = selection.preferences.model.clone();
    }
    if matches!(selection.preferences.effort, Preference::Fixed(_)) {
        resolved.preferences.effort = selection.preferences.effort.clone();
    }
    *selection = resolved;
    assignment.crew = Some(binding);
    Ok(())
}

impl Store {
    pub fn saved_crews(&self) -> Result<Vec<CrewRevision>> {
        let defaults = crate::accounts::AccountDefaults::read(&self.db)?;
        let mut query = self.db.prepare("SELECT t.id,t.revision,r.data,t.saved_ms FROM teams t JOIN team_revisions r ON r.team_id=t.id AND r.revision=t.revision WHERE t.deleted=0 AND t.ad_hoc=0 ORDER BY t.id")?;
        let rows = query.query_map([], |row| {
            Ok((
                CrewRef {
                    id: row.get(0)?,
                    revision: row.get(1)?,
                },
                row.get::<_, String>(2)?,
                row.get::<_, Option<i64>>(3)?,
            ))
        })?;
        rows.map(|row| {
            let (reference, data, saved_ms) = row?;
            Ok(CrewRevision {
                reference,
                config: decode_config(&self.db, &data, &defaults)?,
                saved_ms,
            })
        })
        .collect()
    }

    /// Fixtures create the task before connecting accounts. Bind their final
    /// team and its account choices together, just as task creation does.
    #[cfg(any(test, feature = "test-support"))]
    pub fn pin_fixture_team(&mut self, id: i64, crew: CrewRef) -> Result<()> {
        let tx = self.db.transaction()?;
        attach(&tx, id, crew)?;
        tx.execute(
            "UPDATE checkpoints SET data=json_set(data,'$.team',json(?2)) WHERE task_id=?1",
            params![id, serde_json::to_string(&crew)?],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Tests' default team, made on first use.
    #[cfg(any(test, feature = "test-support"))]
    pub fn default_crew(&mut self) -> Result<CrewRevision> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let crew = revision(&tx, fixture(&tx)?)?;
        tx.commit()?;
        Ok(crew)
    }

    /// Historical revisions remain readable after editing or deleting a crew.
    pub fn crew_revision(&self, reference: CrewRef) -> Result<CrewRevision> {
        revision(&self.db, reference)
    }

    pub fn create_crew(&mut self, mut config: CrewConfig) -> Result<CrewRevision> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        ensure!(
            config.composition == CompositionKind::Saved,
            "use role selection for an ad-hoc task"
        );
        crate::roles::normalize(&tx, &mut config)?;
        let crew = insert(&tx, config)?;
        crate::roles::index_crew(&tx, &crew)?;
        tx.commit()?;
        Ok(crew)
    }

    /// Save a copy of a saved team, or of an Auto task's approved team, with
    /// the current shared roles and the source's own values for each.
    pub fn copy_crew(&mut self, source: CrewRef, name: String) -> Result<CrewRevision> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let source = revision(&tx, source)?.config;
        let crew = save_copy(&tx, &source, name)?;
        tx.commit()?;
        Ok(crew)
    }

    pub fn update_crew(&mut self, expected: CrewRef, config: CrewConfig) -> Result<CrewRevision> {
        config.validate()?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        ensure!(
            active(&tx, expected.id)? == expected,
            "team changed; reload before editing"
        );
        let mut config = config;
        ensure!(
            config.composition == CompositionKind::Saved,
            "cannot turn a saved team into an ad-hoc composition"
        );
        crate::roles::normalize(&tx, &mut config)?;
        let crew = write_revision(&tx, expected, config)?;
        tx.commit()?;
        Ok(crew)
    }

    /// Make a team the tests' default team.
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_default_crew(&mut self, id: i64) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        crate::roles::require_lead(&revision(&tx, active(&tx, id)?)?.config)?;
        tx.execute("INSERT OR REPLACE INTO team_default VALUES(1,?1)", [id])?;
        tx.commit()?;
        Ok(())
    }

    /// Hide a team from new selections, keeping the revisions older tasks use.
    /// Any team can go, the last one too: Auto needs no saved team.
    pub fn delete_crew(&mut self, expected: CrewRef) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        ensure!(
            active(&tx, expected.id)? == expected,
            "team changed; reload before deleting"
        );
        tx.execute("UPDATE teams SET deleted=1 WHERE id=?1", [expected.id])?;
        tx.commit()?;
        Ok(())
    }

    #[cfg(any(test, feature = "test-support"))]
    /// Bind only legacy tasks that predate crew snapshots. A task with a saved
    /// configuration cannot change crews, including while idle or interrupted.
    pub fn select_task_crew(&mut self, id: i64, team_id: i64) -> Result<Task> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let value = store::task(&tx, id)?;
        ensure!(
            value.crew.is_none(),
            "task configuration is fixed at creation"
        );
        ensure!(
            matches!(
                value.state,
                crate::TaskState::Ready | crate::TaskState::Waiting | crate::TaskState::Interrupted
            ),
            "stop and reconcile before binding a legacy task"
        );
        store::workspace_free(&tx, &value.workspace)?;
        let reference = active(&tx, team_id)?;
        attach(&tx, id, reference)?;
        store::audit(&tx, id, None, "team_selected", &reference)?;
        let value = store::task(&tx, id)?;
        tx.commit()?;
        Ok(value)
    }

    /// Prepare a concrete proposal using pinned crew preferences and current
    /// adapter capabilities. Admission checks the saved crew again transactionally.
    pub fn resolve_crew_assignment(
        &self,
        task_id: i64,
        mut proposal: Assignment,
        function: Option<String>,
        catalog: &[ModelCapabilities],
    ) -> Result<Assignment> {
        let tx = self.db.unchecked_transaction()?;
        let task = store::task(&tx, task_id)?;
        proposal.crew = Some(CrewBinding {
            crew: task.crew.context("task has no selected team")?,
            function,
        });
        bind_assignment(&tx, &task, &mut proposal)?;
        proposal.selected_effort(catalog)?;
        Ok(proposal)
    }
}

/// IDs are scoped by kind: role 1 and crew 1 are different crews.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum Crew {
    Role(RoleRevision),
    /// Wire kind `team`: the saved crew.
    #[serde(rename = "team")]
    Saved(CrewRevision),
}

/// Ad-hoc role selections are task-local and never enter the saved crew list.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum CrewSelection {
    Role {
        role: RoleRef,
    },
    #[serde(rename = "team")]
    Saved {
        #[serde(rename = "team")]
        crew: CrewRef,
    },
    AdHoc {
        roles: Vec<RoleRef>,
        planner: Option<i64>,
    },
    /// The Lead alone; it proposes the team and the user approves it.
    Auto {
        lead: RoleRef,
    },
}

impl CrewSelection {
    /// One role works alone: it writes files itself and has no team tools.
    #[must_use]
    pub fn alone(&self) -> bool {
        matches!(self, Self::Role { .. })
    }
}

pub(crate) fn select(db: &Connection, crew: &CrewSelection) -> Result<CrewRef> {
    match crew {
        CrewSelection::Role { role } => crate::roles::alone(db, *role),
        CrewSelection::Saved { crew } => {
            ensure!(
                crate::crews::choose(db, crew.id)? == *crew,
                "team changed; reload before starting work"
            );
            Ok(*crew)
        }
        CrewSelection::AdHoc { roles, planner } => crate::roles::snapshot(db, roles, *planner),
        CrewSelection::Auto { lead } => crate::roles::auto(db, *lead),
    }
}

#[cfg(target_os = "macos")]
#[derive(Serialize, Deserialize)]
struct ChatWorkspace {
    directory: PathBuf,
    identity: (u64, u64),
    parent_identity: (u64, u64),
}

#[cfg(target_os = "macos")]
fn directory_identity(path: &Path) -> Result<(u64, u64)> {
    let metadata = std::fs::symlink_metadata(path)?;
    ensure!(
        metadata.is_dir() && !metadata.is_symlink(),
        "The chat workspace is not an owned directory"
    );
    Ok((metadata.dev(), metadata.ino()))
}

impl Store {
    /// One consistent read of reusable roles and saved crews; no execution or discovery.
    pub fn crews(&self) -> Result<Vec<Crew>> {
        let _snapshot = self.db.unchecked_transaction()?;
        Ok(self
            .roles()?
            .into_iter()
            .map(Crew::Role)
            .chain(self.saved_crews()?.into_iter().map(Crew::Saved))
            .collect())
    }

    /// A folderless task runs in its own durable workspace beside the database.
    /// Keep the directory once the task commits; existing workspaces are untouched.
    #[cfg(target_os = "macos")]
    pub fn create_chat_task_notified<'a>(
        &mut self,
        request: impl Into<crate::InitialRequest<'a>>,
        crew: &CrewSelection,
        settings: &crate::TaskSettings,
        mut created: impl FnMut(Option<i64>),
    ) -> Result<Task> {
        let parent = self
            .path
            .parent()
            .expect("database has a parent")
            .join("chats");
        std::fs::create_dir_all(&parent)?;
        ensure!(
            parent.canonicalize()? == parent,
            "The chat workspace parent must not be a symbolic link"
        );
        let workspace = tempfile::Builder::new()
            .prefix("task-")
            .tempdir_in(&parent)?;
        let ownership = ChatWorkspace {
            directory: workspace.path().to_path_buf(),
            identity: directory_identity(workspace.path())?,
            parent_identity: directory_identity(&parent)?,
        };
        let request = request.into();
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let reference = select(&tx, crew)?;
        let task = crate::store::create_task_in(
            &tx,
            &self.path,
            request.text,
            workspace.path(),
            reference,
        )?;
        tx.execute(
            "INSERT INTO chat_workspaces(task_id,data) VALUES(?1,?2)",
            params![task.id, serde_json::to_string(&ownership)?],
        )?;
        if crew.alone() {
            crate::task_plan::mark_alone(&tx, task.id)?;
        }
        crate::task_settings::pin(&tx, task.id, settings)?;
        crate::attachment::claim_initial(&tx, task.id, request.attachments)?;
        created(Some(task.id));
        if let Err(error) = tx.commit() {
            created(None);
            return Err(error.into());
        }
        let _ = workspace.keep();
        Ok(task)
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn remove_trashed_chat_workspace(&mut self, id: i64) -> Result<()> {
        let ownership: Option<String> = self
            .db
            .query_row(
                "SELECT data FROM chat_workspaces WHERE task_id=?1",
                [id],
                |r| r.get(0),
            )
            .optional()?;
        let Some(ownership) = ownership else {
            return Ok(());
        };
        let ownership: ChatWorkspace = serde_json::from_str(&ownership)?;
        // Share the Git workspace lock so no new managed checkout can acquire
        // a reference to a repository beneath this folder during deletion.
        let _lock = crate::git_workspace::Lock::at(&self.path.with_extension("git-lock"))?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let purging: bool = tx.query_row(
            "SELECT purging FROM task_trash WHERE task_id=?1",
            [id],
            |r| r.get(0),
        )?;
        ensure!(purging, "The task is not marked for permanent deletion");
        let parent = self
            .path
            .parent()
            .expect("database has a parent")
            .join("chats");
        ensure!(
            parent.canonicalize()? == parent
                && ownership.directory.parent() == Some(parent.as_path())
                && directory_identity(&parent)? == ownership.parent_identity,
            "Ownership of the chat workspace parent changed during cleanup"
        );
        let shared: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM tasks WHERE id<>?1 AND (workspace=?2 OR substr(workspace,1,length(?2)+1)=?2||'/' OR substr(?2,1,length(workspace)+1)=workspace||'/'))", params![id,ownership.directory.to_str()], |r| r.get(0))?;
        ensure!(!shared, "Another task is using this chat workspace");
        let shared_git: bool = tx.query_row("WITH paths(path) AS (SELECT json_extract(data,'$.worktree.common_directory') FROM git_workspaces UNION ALL SELECT json_extract(data,'$.worktree.git_directory') FROM git_workspaces) SELECT EXISTS(SELECT 1 FROM paths WHERE path=?1 OR substr(path,1,length(?1)+1)=?1||'/')", [ownership.directory.to_str()], |r| r.get(0))?;
        ensure!(
            !shared_git,
            "The chat workspace contains another task's Git repository"
        );
        // The purging marker excludes restore and workspace reuse during filesystem cleanup.
        tx.commit()?;
        match std::fs::symlink_metadata(&ownership.directory) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            result => {
                result?;
            }
        }
        ensure!(
            directory_identity(&ownership.directory)? == ownership.identity,
            "The chat workspace was replaced with a different folder during cleanup"
        );
        // A repository created inside a chat may own history for an external checkout.
        ensure!(
            std::fs::symlink_metadata(ownership.directory.join(".git"))
                .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound),
            "The chat workspace contains a Git repository and cannot be cleaned up automatically"
        );
        crate::git_workspace::ensure_no_nested_git(&ownership.directory)?;
        ensure!(
            directory_identity(&parent)? == ownership.parent_identity
                && directory_identity(&ownership.directory)? == ownership.identity,
            "Ownership of the chat workspace changed during cleanup"
        );
        std::fs::remove_dir_all(&ownership.directory)?;
        Ok(())
    }

    pub fn create_task_with_crew(
        &mut self,
        request: &str,
        workspace: &Path,
        crew: &CrewSelection,
    ) -> Result<Task> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let reference = select(&tx, crew)?;
        let task = crate::store::create_task_in(&tx, &self.path, request, workspace, reference)?;
        crate::task_settings::pin(&tx, task.id, &crate::TaskSettings::default())?;
        tx.commit()?;
        Ok(task)
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    #[test]
    fn chats_have_distinct_durable_workspaces_without_changing_existing_tasks() -> Result<()> {
        let root = tempfile::tempdir()?;
        let database = root.path().join("tasks.sqlite");
        let external = root.path().join("project");
        std::fs::create_dir(&external)?;
        std::fs::write(external.join("keep.txt"), "untouched")?;
        let mut store = Store::open(&database)?;
        let existing = store.create_task("Existing project", &external)?;
        let crew = CrewSelection::Saved {
            crew: store.default_crew()?.reference,
        };
        let mut receipt = None;
        let one = store.create_chat_task_notified(
            "One",
            &crew,
            &crate::TaskSettings::default(),
            |id| receipt = id,
        )?;
        let two = store.create_chat_task_notified(
            "Two",
            &crew,
            &crate::TaskSettings::default(),
            |_| {},
        )?;
        assert_eq!(receipt, Some(one.id));
        assert_ne!(one.workspace, two.workspace);
        assert!(one
            .workspace
            .starts_with(root.path().canonicalize()?.join("chats")));
        std::fs::write(one.workspace.join("keep.txt"), "chat")?;
        drop(store);
        let store = Store::open(&database)?;
        assert_eq!(store.task(one.id)?.workspace, one.workspace);
        assert_eq!(store.task(existing.id)?.workspace, external.canonicalize()?);
        assert_eq!(
            std::fs::read_to_string(external.join("keep.txt"))?,
            "untouched"
        );
        assert_eq!(
            std::fs::read_to_string(one.workspace.join("keep.txt"))?,
            "chat"
        );
        Ok(())
    }
}
