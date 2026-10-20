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
    /// None represents an unconfigured role, including a restored empty choice.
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

    /// One default role by its recommendation-table key, so a user without it
    /// can add it later. Saved roles are never changed to match.
    pub fn starter(key: &str) -> Result<Option<Self>> {
        let config = ExecutionConfig::starter("Default".into(), true)?;
        config
            .roles
            .iter()
            .find(|role| role.id == key)
            .map(|role| definition(&config, role))
            .transpose()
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

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct RoleRevision {
    pub reference: RoleRef,
    pub definition: RoleDefinition,
}

/// Shared with execution admission; null only means no known tool blocker.
pub(crate) fn role_tool_unavailability(requires_computer_use: bool) -> Option<&'static str> {
    requires_computer_use.then_some("Computer Use is unavailable. Bremen's current Codex, Claude and Gemini connections have no screen tools that support per-call approval and termination confirmation. Perform the screen task yourself and share the result.")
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

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoleBinding {
    pub role: RoleRef,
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

/// First-install defaults: every default role definition plus the Default
/// crew bound to the first four. Called once inside the schema transaction.
pub(crate) fn seed(db: &Connection) -> Result<()> {
    let defaults = RoleDefinition::defaults()?;
    let mut config = ExecutionConfig::new("Default")?;
    for (member, definition) in config.roles.iter_mut().zip(defaults.iter().cloned()) {
        let role = insert(db, definition)?;
        member.definition = Some(role.reference);
        member.execution = overrides(role.execution());
    }
    let team = crate::teams::insert(db, config)?;
    db.execute("INSERT INTO team_default VALUES(1,?1)", [team.reference.id])?;
    index_team(db, &team)?;
    for definition in defaults.into_iter().skip(team.config.roles.len()) {
        insert(db, definition)?;
    }
    Ok(())
}

pub(crate) fn normalize(db: &Connection, config: &mut ExecutionConfig) -> Result<()> {
    require_lead(config)?;
    normalize_definitions(db, config)
}

// Historical configurations may lack a lead. Import their definitions without
// turning a new-write requirement into a database-open requirement.
fn normalize_definitions(db: &Connection, config: &mut ExecutionConfig) -> Result<()> {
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
            ensure!(
                role.execution == overrides(saved.execution())
                    && role.conversation == saved.definition.conversation,
                "Edit the role definition to change execution settings"
            );
            ensure!(
                config
                    .functions
                    .iter()
                    .filter(|f| role.functions.contains(&f.id))
                    .all(|f| f
                        .execution
                        .as_ref()
                        .is_none_or(|e| *e == ExecutionOverrides::default())),
                "Crew functions cannot override role settings"
            );
            reference
        } else {
            insert(db, value)?.reference
        };
        ensure!(
            seen.insert(reference.id),
            "a role can appear only once in a composition"
        );
        config.roles[index].definition = Some(reference);
        config.roles[index].execution = overrides(current(db, reference.id)?.execution());
    }
    config.preferences = ExecutionPreferences::default();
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

fn compose(
    db: &Connection,
    name: String,
    selected: &[RoleRef],
    planner: Option<i64>,
    models: Option<&[RoleBinding]>,
    _catalog: &[ModelCapabilities],
) -> Result<ExecutionConfig> {
    ensure!(!selected.is_empty(), "select at least one role");
    let selected_roles = selected
        .iter()
        .map(|r| current(db, r.id))
        .collect::<Result<Vec<_>>>()?;
    ensure!(
        selected
            .iter()
            .zip(&selected_roles)
            .all(|(r, role)| *r == role.reference),
        "role changed; reload before selecting it"
    );
    compose_revisions(name, selected_roles, planner, models)
}

fn compose_revisions(
    name: String,
    selected_roles: Vec<RoleRevision>,
    planner: Option<i64>,
    models: Option<&[RoleBinding]>,
) -> Result<ExecutionConfig> {
    let selected: Vec<_> = selected_roles.iter().map(|r| r.reference).collect();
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
        let execution = role.execution();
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

            symbol: role.definition.symbol,
            definition: Some(*reference),
            effort_requires_selection: false,
            id,
            name: role.definition.name,
            instructions: role.definition.instructions,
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

#[derive(Serialize, Deserialize)]
pub(crate) struct SavedMember {
    pub id: String,
    pub role: RoleRef,
    pub required: bool,
    pub functions: Vec<String>,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct SavedComposition {
    pub orchestrator: Option<String>,
    pub role_bindings: Vec<SavedMember>,
    pub name: String,
    pub instructions: String,
}

pub(crate) fn restore_composition(
    db: &Connection,
    saved: SavedComposition,
) -> Result<ExecutionConfig> {
    let mut config = ExecutionConfig::new(saved.name)?;
    config.instructions = saved.instructions;
    config.orchestrator = saved.orchestrator;
    config.roles.clear();
    config.functions.clear();
    for member in saved.role_bindings {
        let role: RoleRevision = decode(db.query_row(
            "SELECT data FROM role_revisions WHERE role_id=?1 AND revision=?2",
            params![member.role.id, member.role.revision],
            |r| r.get(0),
        )?)?;
        ensure!(
            member.functions.len() == role.definition.functions.len(),
            "Crew role functions changed"
        );
        for (id, function) in member.functions.iter().zip(&role.definition.functions) {
            if !config.functions.iter().any(|f| f.id == *id) {
                config.functions.push(ExecutionFunction {
                    id: id.clone(),
                    name: function.name.clone(),
                    instructions: function.instructions.clone(),
                    execution: function.calls_model.then(ExecutionOverrides::default),
                });
            }
        }
        config.roles.push(ExecutionRole {
            execution: overrides(role.execution()),
            requires_computer_use: role.definition.requires_computer_use,
            conversation: role.definition.conversation,
            symbol: role.definition.symbol,
            effort_requires_selection: false,
            definition: Some(role.reference),
            required: member.required,
            id: member.id,
            name: role.definition.name,
            instructions: role.definition.instructions,
            functions: member.functions,
        });
    }
    require_lead(&config)?;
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

fn update_role_in(
    db: &Connection,
    expected: RoleRef,
    mut definition: RoleDefinition,
    catalog: &[ModelCapabilities],
) -> Result<RoleRevision> {
    validate_definition(&definition)?;
    let mut role = current(db, expected.id)?;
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
        if let Some(model) = &definition.model {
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
    }
    role.reference.revision = role
        .reference
        .revision
        .checked_add(1)
        .context("role revision overflow")?;
    role.definition = definition;
    db.execute(
        "INSERT INTO role_revisions VALUES(?1,?2,?3)",
        params![expected.id, role.reference.revision, encode(&role)?],
    )?;
    db.execute(
        "UPDATE roles SET revision=?2 WHERE id=?1",
        params![expected.id, role.reference.revision],
    )?;
    Ok(role)
}

// Refresh each affected crew once, even when a recommendation changes several
// members. The old revisions remain pinned by existing tasks.
pub(crate) fn refresh_role_teams(db: &Connection, roles: &[RoleRevision]) -> Result<()> {
    let mut teams = std::collections::BTreeMap::new();
    for role in roles {
        let refs = db.prepare("SELECT t.id,t.revision FROM teams t JOIN team_roles r ON r.team_id=t.id WHERE r.role_id=?1 AND t.deleted=0 AND t.ad_hoc=0")?
            .query_map([role.reference.id], |r| Ok(ExecutionRef { id:r.get(0)?,revision:r.get(1)? }))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for reference in refs {
            teams.insert(reference.id, reference);
        }
    }
    for reference in teams.into_values() {
        let mut config = crate::teams::revision(db, reference)?.config;
        let mut retired = Vec::new();
        for member in &mut config.roles {
            let Some(role) = roles
                .iter()
                .find(|role| member.definition.is_some_and(|d| d.id == role.reference.id))
            else {
                continue;
            };
            retired.extend(member.functions.clone());
            let mut functions = Vec::new();
            for function in &role.definition.functions {
                let id = member
                    .functions
                    .iter()
                    .find(|id| {
                        *id == &function.id
                            || id.strip_prefix(&format!("{}/", member.id)) == Some(&function.id)
                    })
                    .cloned()
                    .unwrap_or_else(|| format!("{}/{}", member.id, function.id));
                let next = ExecutionFunction {
                    id: id.clone(),
                    name: function.name.clone(),
                    instructions: function.instructions.clone(),
                    execution: function.calls_model.then(ExecutionOverrides::default),
                };
                // Shared legacy function IDs must not change another role's function.
                let id = if config.functions.iter().any(|f| f.id == id && *f != next) {
                    let mut next = next;
                    next.id = format!("{}/{}", member.id, function.id);
                    let id = next.id.clone();
                    if let Some(existing) = config.functions.iter_mut().find(|f| f.id == id) {
                        *existing = next;
                    } else {
                        config.functions.push(next);
                    }
                    id
                } else {
                    if !config.functions.iter().any(|f| f.id == id) {
                        config.functions.push(next);
                    }
                    id
                };
                functions.push(id);
            }
            member.functions = functions;
            member.execution = overrides(role.execution());
            member.effort_requires_selection = false;
            member.definition = Some(role.reference);
            member.name = role.definition.name.clone();
            member.symbol = role.definition.symbol;
            member.requires_computer_use = role.definition.requires_computer_use;
            member.conversation = role.definition.conversation.clone();
            member.instructions = role.definition.instructions.clone();
        }
        config.functions.retain(|f| {
            !retired.contains(&f.id) || config.roles.iter().any(|r| r.functions.contains(&f.id))
        });
        require_lead(&config)?;
        crate::teams::write_revision(db, reference, config)?;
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
        definition: RoleDefinition,
        catalog: &[ModelCapabilities],
    ) -> Result<RoleRevision> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let role = update_role_in(&tx, expected, definition, catalog)?;
        refresh_role_teams(&tx, std::slice::from_ref(&role))?;
        tx.commit()?;
        Ok(role)
    }

    /// Save role membership; execution settings belong to the selected roles.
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
    /// their execution settings. Existing task snapshots keep their revision.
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
        config.instructions = previous.instructions;
        let team = crate::teams::write_revision(&tx, expected, config)?;
        tx.commit()?;
        Ok(team)
    }

    /// Apply model/effort to role definitions as one transaction. Return updated
    /// revisions so a caller can restore its captured definitions with update_role.
    #[cfg(target_os = "macos")]
    pub fn apply_role_recommendations(
        &mut self,
        ids: &[i64],
        recommendations: &crate::recommendations::Recommendations,
        catalog: &[ModelCapabilities],
    ) -> Result<Vec<RoleRevision>> {
        ensure!(
            !ids.is_empty(),
            "Select at least one role for recommendations."
        );
        let unique: std::collections::BTreeSet<_> = ids.iter().copied().collect();
        ensure!(unique.len() == ids.len(), "Select each role only once.");
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut result = Vec::new();
        let mut changed = Vec::new();
        for id in ids {
            let role = current(&tx, *id)?;
            let mut definition = role.definition.clone();
            if !definition.requires_computer_use {
                if let Some(choice) = recommendations.for_role(&definition.name) {
                    definition.model = Some(
                        choice
                            .model
                            .clone()
                            .context("Recommendation has no model")?,
                    );
                    definition.effort = Some(
                        choice
                            .effort
                            .clone()
                            .context("Recommendation has no effort")?,
                    );
                }
            }
            result.push(if definition == role.definition {
                role
            } else {
                let role = update_role_in(&tx, role.reference, definition, catalog)?;
                changed.push(role.clone());
                role
            });
        }
        refresh_role_teams(&tx, &changed)?;
        tx.commit()?;
        Ok(result)
    }

    /// Initialization/connection only. Existing model and effort choices survive.
    #[cfg(target_os = "macos")]
    pub fn fill_recommended_roles(
        &mut self,
        recommendations: &crate::recommendations::Recommendations,
        catalog: &[ModelCapabilities],
    ) -> Result<()> {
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
                self.update_role(role.reference, definition, catalog)?;
            }
        }
        Ok(())
    }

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
