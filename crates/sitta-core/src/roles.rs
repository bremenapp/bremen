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

/// Stable asset identifiers; rendering belongs to the client.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoleSymbol {
    Compass,
    MagnifyingGlass,
    Layers,
    Nodes,
    Code,
    ShieldCheck,
    Cursor,
    #[default]
    Sparkles,
    Pen,
    Eye,
    Flask,
    Book,
    Bug,
}
impl RoleSymbol {
    pub(crate) fn for_name(name: &str) -> Self {
        match name {
            "Lead" => Self::Compass,
            "Explore" => Self::MagnifyingGlass,
            "Implementation" => Self::Code,
            "Verification" => Self::ShieldCheck,
            _ => Self::Sparkles,
        }
    }
}

/// Optional prose-only execution owned by Lead. An unset value adds no call.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConversationModel {
    pub model: ModelId,
    pub effort: Effort,
}

pub const LEAD_CONVERSATION_FUNCTION: &str = "__lead_conversation";

impl ConversationModel {
    pub(crate) fn preferences(&self) -> ExecutionPreferences {
        ExecutionPreferences {
            model: Preference::Fixed(self.model.clone()),
            effort: Preference::Fixed(self.effort.clone()),
            speed: Speed::Standard,
        }
    }
    fn validate(&self, catalog: &[ModelCapabilities]) -> Result<()> {
        ExecutionSelection::resolve(
            self.preferences(),
            &self.model,
            self.effort.clone(),
            "Lead conversation",
            catalog,
        )?;
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "SavedRoleDefinition")]
pub struct RoleDefinition {
    /// Requires a provider screen tool with host approval and cleanup support.
    #[serde(default)]
    pub requires_computer_use: bool,
    #[serde(default)]
    pub conversation: Option<ConversationModel>,
    pub symbol: RoleSymbol,
    /// None is retained for initial or historical roles not yet configured.
    #[serde(default)]
    pub model: Option<ModelId>,
    #[serde(default)]
    pub effort: Option<Effort>,
    #[serde(default)]
    pub speed: Speed,
    pub name: String,
    pub instructions: String,
    pub functions: Vec<RoleFunction>,
}

impl RoleDefinition {
    /// All default roles, including those outside the saved crew.
    pub fn defaults() -> Result<Vec<Self>> {
        let config = ExecutionConfig::starter("Default".into(), true)?;
        config
            .roles
            .iter()
            .map(|role| definition(&config, role))
            .collect()
    }
}

#[derive(Deserialize)]
struct SavedRoleDefinition {
    #[serde(default)]
    requires_computer_use: bool,
    #[serde(default)]
    conversation: Option<ConversationModel>,
    model: Option<ModelId>,
    effort: Option<Effort>,
    #[serde(default)]
    speed: Speed,
    symbol: Option<RoleSymbol>,
    name: String,
    instructions: String,
    functions: Vec<RoleFunction>,
}
impl From<SavedRoleDefinition> for RoleDefinition {
    fn from(saved: SavedRoleDefinition) -> Self {
        Self {
            requires_computer_use: saved.requires_computer_use,
            conversation: saved.conversation,
            symbol: saved
                .symbol
                .unwrap_or_else(|| RoleSymbol::for_name(&saved.name)),
            model: saved.model,
            effort: saved.effort,
            speed: saved.speed,
            name: saved.name,
            instructions: saved.instructions,
            functions: saved.functions,
        }
    }
}

/// Role instructions can describe a function without choosing another model.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoleFunction {
    pub id: String,
    pub name: String,
    pub instructions: String,
    pub calls_model: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoleRevision {
    pub reference: RoleRef,
    pub definition: RoleDefinition,
}

/// Shared with execution admission; null only means no known tool blocker.
pub(crate) fn role_tool_unavailability(requires_computer_use: bool) -> Option<&'static str> {
    requires_computer_use.then_some("Computer Use is unavailable. Sitta's current Codex, Claude and Gemini connections have no screen tools that support per-call approval and termination confirmation. Perform the screen task yourself and share the result.")
}

impl Serialize for RoleRevision {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let mut value = serializer.serialize_struct("RoleRevision", 3)?;
        value.serialize_field("reference", &self.reference)?;
        value.serialize_field("definition", &self.definition)?;
        value.serialize_field(
            "tool_unavailability",
            &role_tool_unavailability(self.definition.requires_computer_use),
        )?;
        value.end()
    }
}

impl RoleRevision {
    fn execution(&self) -> ExecutionPreferences {
        ExecutionPreferences {
            speed: self.definition.speed,
            model: self
                .definition
                .model
                .clone()
                .map_or(Preference::Sitta, Preference::Fixed),
            effort: self
                .definition
                .effort
                .clone()
                .map_or(Preference::Sitta, Preference::Fixed),
        }
    }
}

// Preserve v19 role JSON, including unconfigured roles, without rewriting history.
impl<'de> Deserialize<'de> for RoleRevision {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Saved {
            reference: RoleRef,
            definition: RoleDefinition,
            effort: Option<Preference<Effort>>,
            defaults: Option<ExecutionPreferences>,
        }
        let saved = Saved::deserialize(deserializer)?;
        let legacy = saved.defaults.unwrap_or_default();
        let mut definition = saved.definition;
        definition.model = definition.model.or(match legacy.model {
            Preference::Fixed(model) => Some(model),
            Preference::Sitta => None,
        });
        definition.effort = definition
            .effort
            .or(match saved.effort.unwrap_or(legacy.effort) {
                Preference::Fixed(effort) => Some(effort),
                Preference::Sitta => None,
            });
        Ok(Self {
            reference: saved.reference,
            definition,
        })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RoleBinding {
    pub role: RoleRef,
    /// Preserve an explicitly empty crew choice instead of inheriting a model.
    #[serde(default)]
    pub model_unset: bool,
    /// None inherits unless model_unset is true; Some is an explicit override.
    #[serde(default)]
    pub model: Option<ModelId>,
    /// None inherits effort independently of the model override.
    #[serde(default)]
    pub effort: Option<Effort>,
    pub speed: Option<Speed>,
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

fn definition(config: &ExecutionConfig, role: &ExecutionRole) -> Result<RoleDefinition> {
    Ok(RoleDefinition {
        requires_computer_use: role.requires_computer_use,
        conversation: role.conversation.clone(),
        speed: config.execution_preferences(&role.id, None)?.speed,
        symbol: role.symbol,
        model: match config.execution_preferences(&role.id, None)?.model {
            Preference::Fixed(model) => Some(model),
            Preference::Sitta => None,
        },
        effort: match config.execution_preferences(&role.id, None)?.effort {
            Preference::Fixed(effort) => Some(effort),
            Preference::Sitta => None,
        },
        name: role.name.clone(),
        instructions: role.instructions.clone(),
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
    ensure!(
        definition.conversation.is_none() || definition.name == "Lead",
        "Only the Lead role can have a conversation model"
    );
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

fn insert(db: &Connection, definition: RoleDefinition) -> Result<RoleRevision> {
    validate_definition(&definition)?;
    db.execute("INSERT INTO roles(revision) VALUES(1)", [])?;
    let role = RoleRevision {
        reference: RoleRef {
            id: db.last_insert_rowid(),
            revision: 1,
        },
        definition,
    };
    db.execute(
        "INSERT INTO role_revisions VALUES(?1,1,?2)",
        params![role.reference.id, encode(&role)?],
    )?;
    Ok(role)
}

fn current(db: &Connection, id: i64) -> Result<RoleRevision> {
    decode(db.query_row("SELECT r.data FROM roles a JOIN role_revisions r ON r.role_id=a.id AND r.revision=a.revision WHERE a.id=?1 AND a.deleted=0", [id], |r| r.get(0)).context("role is missing or deleted")?)
}

/// New writes only: historical snapshots keep their original lead binding.
pub(crate) fn require_lead(config: &ExecutionConfig) -> Result<()> {
    let lead = config
        .orchestrator
        .as_deref()
        .context("The Lead role is required")?;
    ensure!(
        config.role(lead)?.name == "Lead",
        "The lead must be the Lead role. Other roles cannot be the lead."
    );
    Ok(())
}

pub(crate) fn normalize(db: &Connection, config: &mut ExecutionConfig) -> Result<()> {
    require_lead(config)?;
    normalize_definitions(db, config)
}

fn insert_default_lead(db: &Connection) -> Result<ExecutionRole> {
    let config = ExecutionConfig::new("Default")?;
    let lead = config
        .orchestrator
        .as_deref()
        .context("missing default Lead")?;
    let mut member = config.role(lead)?.clone();
    let role = insert(db, definition(&config, &member)?)?;
    member.id = format!("role-{}", role.reference.id);
    member.definition = Some(role.reference);
    member.inherits_role_model = true;
    member.inherits_role_effort = true;
    member.inherits_role_speed = true;
    member.inherits_role_conversation = true;
    // Explicit unconfigured defaults must not fall back to legacy team choices.
    member.execution = overrides(role.execution());
    member.required = true;
    Ok(member)
}

pub(crate) fn migrate_lead(db: &Connection) -> Result<()> {
    let refs = db
        .prepare("SELECT id,revision FROM teams WHERE deleted=0 AND ad_hoc=0")?
        .query_map([], |r| {
            Ok(ExecutionRef {
                id: r.get(0)?,
                revision: r.get(1)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut added_lead: Option<ExecutionRole> = None;
    for reference in refs {
        let mut config = crate::teams::revision(db, reference)?.config;
        if require_lead(&config).is_ok() {
            continue;
        }
        let leads: Vec<_> = config
            .roles
            .iter()
            .enumerate()
            .filter(|(_, r)| r.name == "Lead")
            .map(|(index, _)| index)
            .collect();
        let index = if let [index] = leads.as_slice() {
            *index
        } else {
            // Do not reinterpret a specialist or choose among same-named roles.
            // One fresh role can serve all crews that lack an unambiguous Lead.
            let mut member = match &added_lead {
                Some(member) => member.clone(),
                None => {
                    let member = insert_default_lead(db)?;
                    added_lead = Some(member.clone());
                    member
                }
            };
            while config.roles.iter().any(|r| r.id == member.id) {
                member.id.push('-');
            }
            config.roles.push(member);
            config.roles.len() - 1
        };
        config.roles[index].required = true;
        config.orchestrator = Some(config.roles[index].id.clone());
        // Only the current saved crew advances. Historical and ad-hoc task
        // references continue to resolve to their exact original revisions.
        crate::teams::write_revision(db, reference, config)?;
    }
    let exists: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM roles a JOIN role_revisions r ON r.role_id=a.id AND r.revision=a.revision WHERE a.deleted=0 AND json_extract(r.data,'$.definition.name')='Lead')",
        [],
        |r| r.get(0),
    )?;
    if !exists {
        insert_default_lead(db)?;
    }
    Ok(())
}

// Historical configurations may lack a lead. Import their definitions without
// turning a new-write requirement into a database-open requirement.
fn normalize_definitions(db: &Connection, config: &mut ExecutionConfig) -> Result<()> {
    config.per_call_permissions();
    config.validate()?;
    ensure!(
        config.runtime_models.is_empty(),
        "task model changes cannot be saved as team settings"
    );
    let mut seen = std::collections::HashSet::new();
    for index in 0..config.roles.len() {
        let role = &config.roles[index];
        let mut value = definition(config, role)?;
        let reference = if let Some(reference) = role.definition {
            let saved = current(db, reference.id)?;
            ensure!(
                saved.reference == reference,
                "role changed; reload before saving the team"
            );
            // Role defaults are independent of this team's resolved values.
            value.model = saved.definition.model.clone();
            value.effort = saved.definition.effort.clone();
            value.speed = saved.definition.speed;
            value.conversation = saved.definition.conversation.clone();
            ensure!(
                saved.definition == value,
                "edit the independent role instead of its team snapshot"
            );
            let expected = overrides(saved.execution());
            ensure!(
                !role.inherits_role_conversation
                    || role.conversation == saved.definition.conversation,
                "inherited conversation changed; use set_role_conversation for a team override"
            );
            ensure!(
                role.conversation.is_none() || role.name == "Lead",
                "Only the Lead role can have a conversation model"
            );
            ensure!(
                (!role.inherits_role_model || role.execution.model == expected.model)
                    && (!role.inherits_role_effort || role.execution.effort == expected.effort)
                    && (!role.inherits_role_speed || role.execution.speed == expected.speed),
                "inherited role execution changed; use set_role_execution for a team override"
            );
            for function in config
                .functions
                .iter()
                .filter(|f| role.functions.contains(&f.id))
            {
                if let Some(execution) = &function.execution {
                    ensure!(
                        (!role.inherits_role_model || execution.model.is_none())
                            && (!role.inherits_role_effort || execution.effort.is_none())
                            && (!role.inherits_role_speed || execution.speed.is_none()),
                        "inherited role functions cannot override execution"
                    );
                }
            }
            reference
        } else {
            ensure!(
                !role.inherits_role_model
                    && !role.inherits_role_effort
                    && !role.inherits_role_speed,
                "import a role before selecting model inheritance"
            );
            insert(db, value)?.reference
        };
        ensure!(
            seen.insert(reference.id),
            "a role can appear only once in a composition"
        );
        if role.definition.is_none() {
            config.roles[index].inherits_role_conversation = true;
        }
        config.roles[index].definition = Some(reference);
    }
    Ok(())
}

pub(crate) fn index_team(db: &Connection, team: &ExecutionSnapshot) -> Result<()> {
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

pub(crate) fn migrate(db: &Connection, fresh: bool) -> Result<()> {
    db.execute_batch("CREATE TABLE roles(id INTEGER PRIMARY KEY AUTOINCREMENT,revision INTEGER NOT NULL,deleted INTEGER NOT NULL DEFAULT 0);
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
            Ok(ExecutionRef {
                id: r.get(0)?,
                revision: r.get(1)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for reference in refs {
        let mut config = crate::teams::revision(db, reference)?.config;
        for role in &mut config.roles {
            role.definition = None;
            role.inherits_role_model = false;
            role.inherits_role_effort = false;
            role.inherits_role_speed = false;
            role.inherits_role_conversation = false;
        }
        normalize_definitions(db, &mut config)?;
        if fresh {
            for member in &mut config.roles {
                member.inherits_role_model = true;
                member.inherits_role_effort = true;
                member.inherits_role_speed = true;
                member.execution =
                    overrides(current(db, member.definition.unwrap().id)?.execution());
            }
        }
        // Old task references keep their exact JSON, including retired settings.
        crate::teams::write_revision(db, reference, config)?;
    }
    if fresh {
        for role in RoleDefinition::defaults()?.into_iter().skip(4) {
            insert(db, role)?;
        }
    }
    Ok(())
}

fn overrides(execution: ExecutionPreferences) -> ExecutionOverrides {
    ExecutionOverrides {
        model: Some(execution.model),
        effort: Some(execution.effort),
        speed: Some(execution.speed),
    }
}

/// Retain only an explicitly selected, supported effort. Never substitute a level.
pub(crate) fn model_execution(
    model: &ModelId,
    previous: &ExecutionPreferences,
    catalog: &[ModelCapabilities],
) -> Result<ExecutionPreferences> {
    let Preference::Fixed(effort) = &previous.effort else {
        anyhow::bail!("choose an effort supported by the selected model");
    };
    let choices = ExecutionPreferences {
        model: Preference::Fixed(model.clone()),
        effort: Preference::Fixed(effort.clone()),
        speed: previous.speed,
    };
    ExecutionSelection::resolve(
        choices.clone(),
        model,
        effort.clone(),
        "user role settings",
        catalog,
    )
    .context("Check the selected model's effort and speed")?;
    Ok(choices)
}

fn binding_execution(
    role: &RoleRevision,
    model: Option<&ModelId>,
    effort: Option<&Effort>,
    speed: Option<Speed>,
    catalog: &[ModelCapabilities],
) -> Result<ExecutionPreferences> {
    let mut choices = role.execution();
    if let Some(speed) = speed {
        choices.speed = speed;
    }
    if let Some(model) = model {
        choices.model = Preference::Fixed(model.clone());
    }
    if let Some(effort) = effort {
        choices.effort = Preference::Fixed(effort.clone());
    }
    if let Preference::Fixed(model) = &choices.model {
        return model_execution(model, &choices, catalog);
    }
    ensure!(effort.is_none(), "choose a model before overriding effort");
    ensure!(
        choices.speed == Speed::Standard,
        "Select a model before choosing a speed"
    );
    Ok(choices)
}

fn compose(
    db: &Connection,
    name: String,
    selected: &[RoleRef],
    planner: Option<i64>,
    models: Option<&[RoleBinding]>,
    catalog: &[ModelCapabilities],
) -> Result<ExecutionConfig> {
    ensure!(!selected.is_empty(), "select at least one role");
    let selected_roles = selected
        .iter()
        .map(|r| current(db, r.id))
        .collect::<Result<Vec<_>>>()?;
    // Legacy callers may name the selected Lead, but cannot designate another role.
    ensure!(
        planner.is_none_or(|id| selected_roles
            .iter()
            .any(|r| r.reference.id == id && r.definition.name == "Lead")),
        "The lead must be the Lead role. Other roles cannot be the lead."
    );
    let lead_id = if let Some(id) = planner {
        id
    } else {
        let leads: Vec<_> = selected_roles
            .iter()
            .filter(|r| r.definition.name == "Lead")
            .collect();
        ensure!(leads.len() == 1, "Include exactly one Lead role");
        leads[0].reference.id
    };
    let mut config = ExecutionConfig::new(name)?;
    config.roles.clear();
    config.functions.clear();
    config.orchestrator = None;
    for (reference, role) in selected.iter().zip(selected_roles) {
        ensure!(
            role.reference == *reference,
            "role changed; reload before selecting it"
        );
        let binding = models.and_then(|values| values.iter().find(|v| v.role == *reference));
        let execution = if let Some(binding) = binding {
            if binding.model_unset {
                ensure!(
                    binding.model.is_none(),
                    "An empty model choice cannot also select a model."
                );
                let mut choices = role.execution();
                choices.model = Preference::Sitta;
                if let Some(effort) = &binding.effort {
                    choices.effort = Preference::Fixed(effort.clone());
                }
                if let Some(speed) = binding.speed {
                    choices.speed = speed;
                }
                choices
            } else {
                binding_execution(
                    &role,
                    binding.model.as_ref(),
                    binding.effort.as_ref(),
                    binding.speed,
                    catalog,
                )?
            }
        } else {
            role.execution()
        };
        if models.is_none() {
            ensure!(
                matches!(execution.model, Preference::Fixed(_))
                    && matches!(execution.effort, Preference::Fixed(_)),
                "choose a model for each selected role before creating an ad-hoc task"
            );
        }
        let id = format!("role-{}", reference.id);
        if lead_id == reference.id {
            config.orchestrator = Some(id.clone());
        }
        let mut functions = Vec::new();
        for function in &role.definition.functions {
            let function = ExecutionFunction {
                id: format!("{id}/{}", function.id),
                name: function.name.clone(),
                instructions: function.instructions.clone(),
                execution: function.calls_model.then(ExecutionOverrides::default),
            };
            functions.push(function.id.clone());
            config.functions.push(function);
        }
        config.roles.push(ExecutionRole {
            requires_computer_use: role.definition.requires_computer_use,
            conversation: role.definition.conversation.clone(),
            inherits_role_conversation: true,
            symbol: role.definition.symbol,
            definition: Some(*reference),
            inherits_role_model: models
                .and_then(|values| values.iter().find(|v| v.role == *reference))
                .is_none_or(|binding| binding.model.is_none() && !binding.model_unset),
            inherits_role_effort: binding.is_none_or(|binding| binding.effort.is_none()),
            inherits_role_speed: binding.is_none_or(|binding| binding.speed.is_none()),
            effort_requires_selection: false,
            id,
            name: role.definition.name,
            instructions: role.definition.instructions,
            kind: None,
            required: lead_id == reference.id
                || models
                    .and_then(|values| values.iter().find(|v| v.role == *reference))
                    .is_some_and(|v| v.required),
            execution: overrides(execution),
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
) -> Result<ExecutionRef> {
    let mut config = compose(db, "Ad hoc roles".into(), selected, planner, None, &[])?;
    config.composition = CompositionKind::AdHoc;
    let team = crate::teams::insert(db, config)?;
    db.execute("UPDATE teams SET ad_hoc=1 WHERE id=?1", [team.reference.id])?;
    Ok(team.reference)
}

// Retire historical function choices only for the edited role. A model/effort
// edit preserves function speeds; changing the role speed retires them too.
fn reset_role_functions(
    config: &mut ExecutionConfig,
    role: &str,
    preserve_speed: bool,
    catalog: &[ModelCapabilities],
) -> Result<bool> {
    let mut changed = false;
    let ids = config.role(role)?.functions.clone();
    for id in ids {
        let index = config
            .functions
            .iter()
            .position(|f| f.id == id)
            .context("role function is missing")?;
        let mut function = config.functions[index].clone();
        if let Some(execution) = &mut function.execution {
            if execution.model.is_some()
                || execution.effort.is_some()
                || (!preserve_speed && execution.speed.is_some())
            {
                changed = true;
                execution.model = None;
                execution.effort = None;
                if !preserve_speed {
                    execution.speed = None;
                }
                if config
                    .roles
                    .iter()
                    .any(|r| r.id != role && r.functions.contains(&id))
                {
                    function.id = format!("{role}/{id}");
                    while config.functions.iter().any(|f| f.id == function.id) {
                        function.id.push('-');
                    }
                    let member = config.roles.iter_mut().find(|r| r.id == role).unwrap();
                    for saved in &mut member.functions {
                        if *saved == id {
                            *saved = function.id.clone();
                        }
                    }
                    config.functions.push(function);
                } else {
                    config.functions[index] = function;
                }
            }
        }
    }
    validate_role_functions(
        config,
        role,
        &config.execution_preferences(role, None)?,
        catalog,
    )?;
    Ok(changed)
}

fn validate_role_functions(
    config: &ExecutionConfig,
    role: &str,
    choices: &ExecutionPreferences,
    catalog: &[ModelCapabilities],
) -> Result<()> {
    let member = config.role(role)?;
    for execution in config
        .functions
        .iter()
        .filter(|f| member.functions.contains(&f.id))
        .filter_map(|f| f.execution.as_ref())
    {
        let preferences = ExecutionPreferences {
            model: execution
                .model
                .clone()
                .unwrap_or_else(|| choices.model.clone()),
            effort: execution
                .effort
                .clone()
                .unwrap_or_else(|| choices.effort.clone()),
            speed: execution.speed.unwrap_or(choices.speed),
        };
        if let (Preference::Fixed(model), Preference::Fixed(effort)) =
            (&preferences.model, &preferences.effort)
        {
            ExecutionSelection::resolve(
                preferences.clone(),
                model,
                effort.clone(),
                "Role execution settings",
                catalog,
            )?;
        }
    }
    Ok(())
}

impl Store {
    pub fn roles(&self) -> Result<Vec<RoleRevision>> {
        self.db.prepare("SELECT r.data FROM roles a JOIN role_revisions r ON r.role_id=a.id AND r.revision=a.revision WHERE a.deleted=0 ORDER BY a.id")?.query_map([], |r| r.get::<_,String>(0))?.map(|r| decode(r?)).collect()
    }

    pub fn role_revision(&self, reference: RoleRef) -> Result<RoleRevision> {
        decode(self.db.query_row(
            "SELECT data FROM role_revisions WHERE role_id=?1 AND revision=?2",
            params![reference.id, reference.revision],
            |r| r.get(0),
        )?)
    }

    /// Hide an unused role from future selections, keeping every saved revision.
    pub fn delete_role(&mut self, expected: RoleRef) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        ensure!(
            current(&tx, expected.id)?.reference == expected,
            "role changed; reload before deleting"
        );
        ensure!(
            current(&tx, expected.id)?.definition.name != "Lead",
            "The Lead role cannot be deleted"
        );
        let in_use: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM team_roles r JOIN teams t ON t.id=r.team_id WHERE r.role_id=?1 AND t.deleted=0 AND t.ad_hoc=0)",
            [expected.id],
            |row| row.get(0),
        )?;
        ensure!(
            !in_use,
            "remove the role from saved teams before deleting it"
        );
        tx.execute("UPDATE roles SET deleted=1 WHERE id=?1", [expected.id])?;
        tx.commit()?;
        Ok(())
    }

    /// Create a reusable role with the user's selected model and supported effort.
    pub fn create_role(
        &mut self,
        definition: RoleDefinition,
        catalog: &[ModelCapabilities],
    ) -> Result<RoleRevision> {
        ensure!(
            definition.name != "Lead",
            "Lead is a built-in role. Edit the existing Lead role."
        );
        model_execution(
            definition
                .model
                .as_ref()
                .context("choose a model for the role")?,
            &ExecutionPreferences {
                speed: definition.speed,
                model: Preference::Sitta,
                effort: definition
                    .effort
                    .clone()
                    .map_or(Preference::Sitta, Preference::Fixed),
            },
            catalog,
        )?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let role = insert(&tx, definition)?;
        tx.commit()?;
        Ok(role)
    }

    pub fn update_role(
        &mut self,
        expected: RoleRef,
        mut definition: RoleDefinition,
        catalog: &[ModelCapabilities],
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
        // Tool requirements are internal metadata, not editable role settings.
        definition.requires_computer_use = role.definition.requires_computer_use;
        ensure!(
            (role.definition.name == "Lead") == (definition.name == "Lead"),
            "The Lead name and other roles' lead status cannot be changed"
        );
        if definition.conversation != role.definition.conversation {
            if let Some(conversation) = &definition.conversation {
                conversation.validate(catalog)?;
            }
        }
        if definition.model != role.definition.model
            || definition.effort != role.definition.effort
            || definition.speed != role.definition.speed
        {
            let model = definition
                .model
                .as_ref()
                .context("a configured role must keep a model")?;
            model_execution(
                model,
                &ExecutionPreferences {
                    speed: definition.speed,
                    model: Preference::Fixed(model.clone()),
                    effort: definition
                        .effort
                        .clone()
                        .map_or(Preference::Sitta, Preference::Fixed),
                },
                catalog,
            )?;
        }
        let functions_changed = role.definition.functions != definition.functions;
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
        let teams = tx.prepare("SELECT t.id,t.revision FROM teams t JOIN team_roles r ON r.team_id=t.id WHERE r.role_id=?1 AND t.deleted=0 AND t.ad_hoc=0")?.query_map([expected.id], |r| Ok(ExecutionRef { id:r.get(0)?,revision:r.get(1)? }))?.collect::<rusqlite::Result<Vec<_>>>()?;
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
                if functions_changed {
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
                        let next = ExecutionFunction {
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
                }
                let previous_execution = member.execution.clone();
                let execution = role.execution();
                if member.inherits_role_model {
                    member.execution.model = Some(execution.model);
                }
                if member.inherits_role_speed {
                    member.execution.speed = Some(execution.speed);
                }
                if member.inherits_role_effort {
                    member.execution.effort = Some(execution.effort);
                }
                if member.execution != previous_execution {
                    let choices = ExecutionPreferences {
                        speed: member.execution.speed.unwrap_or(config.preferences.speed),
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
                    member.effort_requires_selection = match &choices.model {
                        Preference::Fixed(model) => {
                            if member.execution.speed != previous_execution.speed
                                || member.execution.model != previous_execution.model
                            {
                                catalog
                                    .iter()
                                    .find(|entry| &entry.model == model)
                                    .context(
                                        "No model and account are available to check speed support",
                                    )?
                                    .validate_speed(choices.speed)?;
                            }
                            model_execution(model, &choices, catalog).is_err()
                        }
                        Preference::Sitta => true,
                    };
                }
                member.definition = Some(role.reference);
                member.name = role.definition.name.clone();
                member.symbol = role.definition.symbol;
                member.requires_computer_use = role.definition.requires_computer_use;
                if member.inherits_role_conversation {
                    member.conversation = role.definition.conversation.clone();
                }
                member.instructions = role.definition.instructions.clone();
                member.kind = None;
            }
            config.functions.retain(|f| {
                !retired.contains(&f.id) || config.roles.iter().any(|r| r.functions.contains(&f.id))
            });
            require_lead(&config)?;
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
    ) -> Result<ExecutionSnapshot> {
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

    /// Replace a saved team's membership using current role definitions and
    /// validated execution choices. Existing task snapshots keep their revision.
    pub fn update_role_team(
        &mut self,
        expected: ExecutionRef,
        bindings: &[RoleBinding],
        planner: Option<i64>,
        catalog: &[ModelCapabilities],
    ) -> Result<ExecutionSnapshot> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        ensure!(
            crate::teams::choose(&tx, Some(expected.id))? == expected,
            "team changed; reload before editing"
        );
        let previous = crate::teams::revision(&tx, expected)?.config;
        let selected: Vec<_> = bindings.iter().map(|b| b.role).collect();
        let planner = planner.or_else(|| {
            previous
                .orchestrator
                .as_deref()
                .and_then(|id| {
                    previous
                        .roles
                        .iter()
                        .find(|r| r.id == id && r.name == "Lead")
                })
                .and_then(|r| r.definition)
                .filter(|reference| selected.iter().any(|r| r.id == reference.id))
                .map(|reference| reference.id)
        });
        let mut config = compose(
            &tx,
            previous.name.clone(),
            &selected,
            planner,
            Some(bindings),
            catalog,
        )?;
        // Membership edits carry Replies independently of the role's execution
        // controls. Only set_role_conversation changes or clears this override.
        for member in &mut config.roles {
            if let Some(old) = previous
                .roles
                .iter()
                .find(|r| r.definition.map(|d| d.id) == member.definition.map(|d| d.id))
            {
                if !old.inherits_role_conversation {
                    member.conversation = old.conversation.clone();
                    member.inherits_role_conversation = false;
                }
            }
        }
        for member in &config.roles {
            let Some(old) = previous
                .roles
                .iter()
                .find(|r| r.definition.map(|d| d.id) == member.definition.map(|d| d.id))
            else {
                continue;
            };
            // A membership edit preserves explicit function choices. Changing
            // this role's execution or inheritance retires them, just as
            // set_role_execution does, so the new role settings take effect.
            if old.inherits_role_model != member.inherits_role_model
                || old.inherits_role_effort != member.inherits_role_effort
                || old.inherits_role_speed != member.inherits_role_speed
                || previous.execution_preferences(&old.id, None)?
                    != config.execution_preferences(&member.id, None)?
            {
                continue;
            }
            let old_prefix = format!("{}/", old.id);
            let prefix = format!("{}/", member.id);
            for function in config
                .functions
                .iter_mut()
                .filter(|f| member.functions.contains(&f.id) && f.execution.is_some())
            {
                let local = function.id.strip_prefix(&prefix).unwrap_or(&function.id);
                if let Some(saved) = previous.functions.iter().find(|f| {
                    old.functions.contains(&f.id)
                        && f.id.strip_prefix(&old_prefix).unwrap_or(&f.id) == local
                        && f.execution.is_some()
                }) {
                    function.execution = saved.execution.clone();
                }
            }
        }
        config.instructions = previous.instructions;
        let team = crate::teams::write_revision(&tx, expected, config)?;
        tx.commit()?;
        Ok(team)
    }

    pub fn set_role_model(
        &mut self,
        expected: ExecutionRef,
        role: i64,
        model: Option<ModelId>,
        catalog: &[ModelCapabilities],
    ) -> Result<ExecutionSnapshot> {
        let config = self.execution_snapshot(expected)?.config;
        let member = config
            .roles
            .iter()
            .find(|r| r.definition.is_some_and(|d| d.id == role))
            .context("role is not in this team")?;
        let effort = if member.inherits_role_effort {
            None
        } else {
            match config.execution_preferences(&member.id, None)?.effort {
                Preference::Fixed(effort) => Some(effort),
                Preference::Sitta => None,
            }
        };
        self.set_role_execution(expected, role, model, effort, catalog)
    }

    /// None independently restores that value from the role's current revision.
    pub fn set_role_speed(
        &mut self,
        expected: ExecutionRef,
        role: i64,
        speed: Option<Speed>,
        catalog: &[ModelCapabilities],
    ) -> Result<ExecutionSnapshot> {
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
        member.execution.speed = Some(speed.unwrap_or(current(&tx, role)?.definition.speed));
        member.inherits_role_speed = speed.is_none();
        let member_id = member.id.clone();
        let choices = config.execution_preferences(&member_id, None)?;
        let Preference::Fixed(model) = &choices.model else {
            anyhow::bail!("Select a model before choosing a speed");
        };
        model_execution(model, &choices, catalog)?;
        // Speed is a role setting; a function cannot silently override it.
        let functions = config
            .roles
            .iter()
            .find(|r| r.id == member_id)
            .unwrap()
            .functions
            .clone();
        for function in &config.functions {
            if functions.contains(&function.id) {
                ensure!(
                    function
                        .execution
                        .as_ref()
                        .is_none_or(|v| v.speed.is_none()),
                    "Remove the function's speed override first"
                );
            }
        }
        let saved = crate::teams::write_revision(&tx, expected, config)?;
        tx.commit()?;
        Ok(saved)
    }

    /// None restores the current role definition, including an unset value.
    pub fn set_role_conversation(
        &mut self,
        expected: ExecutionRef,
        role: i64,
        conversation: Option<ConversationModel>,
        catalog: &[ModelCapabilities],
    ) -> Result<ExecutionSnapshot> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        ensure!(
            crate::teams::choose(&tx, Some(expected.id))? == expected,
            "team changed; reload before editing"
        );
        let mut config = crate::teams::revision(&tx, expected)?.config;
        require_lead(&config)?;
        let member = config
            .roles
            .iter_mut()
            .find(|r| r.definition.is_some_and(|d| d.id == role))
            .context("role is not in this team")?;
        ensure!(
            member.name == "Lead",
            "Only the Lead role can have a conversation model"
        );
        member.inherits_role_conversation = conversation.is_none();
        member.conversation = conversation.or(current(&tx, role)?.definition.conversation);
        if let Some(conversation) = &member.conversation {
            conversation.validate(catalog)?;
        }
        let saved = crate::teams::write_revision(&tx, expected, config)?;
        tx.commit()?;
        Ok(saved)
    }

    /// Apply a single recommendation calculation atomically to named crew roles.
    /// Unavailable recommendations leave those roles as they are.
    #[cfg(target_os = "macos")]
    pub fn apply_role_recommendations(
        &mut self,
        expected: ExecutionRef,
        roles: &[i64],
        recommendations: &crate::recommendations::Recommendations,
        catalog: &[ModelCapabilities],
    ) -> Result<ExecutionSnapshot> {
        ensure!(
            !roles.is_empty(),
            "Select at least one role for recommendations."
        );
        let unique: std::collections::BTreeSet<_> = roles.iter().copied().collect();
        ensure!(unique.len() == roles.len(), "Select each role only once.");
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        ensure!(
            crate::teams::choose(&tx, Some(expected.id))? == expected,
            "team changed; reload before editing"
        );
        let mut config = crate::teams::revision(&tx, expected)?.config;
        require_lead(&config)?;
        let mut changed = false;
        for id in roles {
            let member = config
                .roles
                .iter_mut()
                .find(|r| r.definition.is_some_and(|d| d.id == *id))
                .context("role is not in this team")?;
            if member.requires_computer_use {
                continue;
            }
            let Some(choice) = recommendations.for_role(&member.name) else {
                continue;
            };
            let model = choice
                .model
                .as_ref()
                .context("Recommendation has no model.")?;
            let effort = choice
                .effort
                .as_ref()
                .context("Recommendation has no effort.")?;
            let speed = member.execution.speed.unwrap_or(config.preferences.speed);
            ExecutionSelection::resolve(
                ExecutionPreferences {
                    model: Preference::Fixed(model.clone()),
                    effort: Preference::Fixed(effort.clone()),
                    speed,
                },
                model,
                effort.clone(),
                "User-requested role recommendation",
                catalog,
            )?;
            let model = Some(Preference::Fixed(model.clone()));
            let effort = Some(Preference::Fixed(effort.clone()));
            changed |= member.execution.model != model
                || member.execution.effort != effort
                || member.inherits_role_model
                || member.inherits_role_effort
                || member.effort_requires_selection;
            member.execution.model = model;
            member.execution.effort = effort;
            member.inherits_role_model = false;
            member.inherits_role_effort = false;
            member.effort_requires_selection = false;
            let id = member.id.clone();
            changed |= reset_role_functions(&mut config, &id, true, catalog)?;
        }
        let saved = if changed {
            crate::teams::write_revision(&tx, expected, config)?
        } else {
            ExecutionSnapshot {
                reference: expected,
                config,
            }
        };
        tx.commit()?;
        Ok(saved)
    }

    /// Initialization/connection only. Existing model and effort choices survive.
    #[cfg(target_os = "macos")]
    pub fn fill_recommended_roles(
        &mut self,
        recommendations: &crate::recommendations::Recommendations,
        catalog: &[ModelCapabilities],
    ) -> Result<()> {
        let saved_teams = self.teams()?;
        for role in self.roles()? {
            if role.definition.model.is_some() || role.definition.requires_computer_use {
                continue;
            }
            let Some(choice) = recommendations.for_role(&role.definition.name) else {
                continue;
            };
            let mut definition = role.definition;
            definition.model = choice.model.clone();
            if definition.effort.is_none() {
                definition.effort = choice.effort.clone();
            }
            // A saved effort or speed is never overwritten to make a default fit.
            let Some(model) = definition.model.as_ref() else {
                continue;
            };
            let Some(effort) = definition.effort.clone() else {
                continue;
            };
            if ExecutionSelection::resolve(
                ExecutionPreferences {
                    model: Preference::Fixed(model.clone()),
                    effort: Preference::Fixed(effort.clone()),
                    speed: definition.speed,
                },
                model,
                effort,
                "Initial role recommendation",
                catalog,
            )
            .is_ok()
            {
                // An inherited model can be empty after account removal while
                // the crew retains an explicit effort/speed. Filling its role
                // definition must not invalidate or overwrite that saved choice.
                let mut compatible = true;
                for team in &saved_teams {
                    for member in team
                        .config
                        .roles
                        .iter()
                        .filter(|r| r.definition.is_some_and(|d| d.id == role.reference.id))
                    {
                        let previous = team.config.execution_preferences(&member.id, None)?;
                        let mut next = previous.clone();
                        if member.inherits_role_model {
                            next.model = Preference::Fixed(model.clone());
                        }
                        if member.inherits_role_effort {
                            next.effort = Preference::Fixed(definition.effort.clone().unwrap());
                        }
                        if matches!(previous.model, Preference::Fixed(_)) && next != previous {
                            compatible = false;
                        }
                        if validate_role_functions(&team.config, &member.id, &next, catalog)
                            .is_err()
                        {
                            compatible = false;
                        }
                        if let (Preference::Fixed(model), Preference::Fixed(effort)) =
                            (&next.model, &next.effort)
                        {
                            if ExecutionSelection::resolve(
                                next.clone(),
                                model,
                                effort.clone(),
                                "Initial role recommendation",
                                catalog,
                            )
                            .is_err()
                            {
                                compatible = false;
                            }
                        }
                    }
                }
                if compatible {
                    self.update_role(role.reference, definition, catalog)?;
                }
            }
        }
        for team in self.teams()? {
            let mut config = team.config;
            let mut changed = false;
            for index in 0..config.roles.len() {
                let member = &config.roles[index];
                let existing = config.execution_preferences(&member.id, None)?;
                if !matches!(existing.model, Preference::Sitta) || member.requires_computer_use {
                    continue;
                }
                let Some(choice) = recommendations.for_role(&member.name) else {
                    continue;
                };
                let Some(model) = &choice.model else { continue };
                let effort = match existing.effort {
                    Preference::Fixed(e) => Some(e),
                    Preference::Sitta => choice.effort.clone(),
                };
                let Some(effort) = effort else { continue };
                if ExecutionSelection::resolve(
                    ExecutionPreferences {
                        model: Preference::Fixed(model.clone()),
                        effort: Preference::Fixed(effort.clone()),
                        speed: existing.speed,
                    },
                    model,
                    effort.clone(),
                    "Initial crew recommendation",
                    catalog,
                )
                .is_err()
                {
                    continue;
                }
                if validate_role_functions(
                    &config,
                    &member.id,
                    &ExecutionPreferences {
                        model: Preference::Fixed(model.clone()),
                        effort: Preference::Fixed(effort.clone()),
                        speed: existing.speed,
                    },
                    catalog,
                )
                .is_err()
                {
                    continue;
                }
                let member = &mut config.roles[index];
                member.execution.model = Some(Preference::Fixed(model.clone()));
                member.execution.effort = Some(Preference::Fixed(effort));
                member.inherits_role_model = false;
                member.inherits_role_effort = false;
                member.effort_requires_selection = false;
                changed = true;
            }
            if changed {
                let tx = self
                    .db
                    .transaction_with_behavior(TransactionBehavior::Immediate)?;
                ensure!(
                    crate::teams::choose(&tx, Some(team.reference.id))? == team.reference,
                    "team changed; reload before editing"
                );
                crate::teams::write_revision(&tx, team.reference, config)?;
                tx.commit()?;
            }
        }
        Ok(())
    }

    pub fn set_role_execution(
        &mut self,
        expected: ExecutionRef,
        role: i64,
        model: Option<ModelId>,
        effort: Option<Effort>,
        catalog: &[ModelCapabilities],
    ) -> Result<ExecutionSnapshot> {
        let snapshot = self.execution_snapshot(expected)?;
        let member = snapshot
            .config
            .roles
            .iter()
            .find(|r| r.definition.is_some_and(|d| d.id == role))
            .context("role is not in this team")?;
        let speed = if member.inherits_role_speed {
            None
        } else {
            member.execution.speed
        };
        self.set_role_execution_with_speed(expected, role, model, effort, speed, catalog)
    }

    pub fn set_role_execution_with_speed(
        &mut self,
        expected: ExecutionRef,
        role: i64,
        model: Option<ModelId>,
        effort: Option<Effort>,
        speed: Option<Speed>,
        catalog: &[ModelCapabilities],
    ) -> Result<ExecutionSnapshot> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        ensure!(
            crate::teams::choose(&tx, Some(expected.id))? == expected,
            "team changed; reload before editing"
        );
        let mut config = crate::teams::revision(&tx, expected)?.config;
        require_lead(&config)?;
        let member = config
            .roles
            .iter_mut()
            .find(|r| r.definition.is_some_and(|d| d.id == role))
            .context("role is not in this team")?;
        let choices = binding_execution(
            &current(&tx, role)?,
            model.as_ref(),
            effort.as_ref(),
            speed,
            catalog,
        )?;
        let preserve_function_speed =
            member.execution.speed.unwrap_or(config.preferences.speed) == choices.speed;
        member.inherits_role_model = model.is_none();
        member.inherits_role_effort = effort.is_none();
        member.inherits_role_speed = speed.is_none();
        member.effort_requires_selection = false;
        member.execution = overrides(choices);
        let member_id = member.id.clone();
        reset_role_functions(&mut config, &member_id, preserve_function_speed, catalog)?;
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
