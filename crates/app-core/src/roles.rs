//! Independent role definitions. Crews pin a definition revision; editing a role
//! advances only saved crews, never the snapshots already selected by tasks.
//! A crew's own instructions, model and effort for a role (`RoleOverride`) are
//! laid over the shared definition by `customize`, so they outlast edits to the
//! shared role.
use crate::store;
use crate::store::Store;
use crate::{
    CrewConfig, CrewFunction, CrewRef, CrewRevision, CrewRole, Effort, ExecutionOverrides,
    ExecutionPreferences, ExecutionSelection, ModelCapabilities, ModelId, Preference, RoleOverride,
    Speed, Task,
};
use anyhow::{ensure, Context, Result};
use rusqlite::{params, Connection, TransactionBehavior};
use serde::{Deserialize, Serialize};

pub(crate) fn install_recommendations(db: &Connection) -> Result<()> {
    db.execute_batch("CREATE TABLE IF NOT EXISTS automatic_role_models(role_id INTEGER PRIMARY KEY REFERENCES roles(id),revision INTEGER NOT NULL);")?;
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoleRef {
    pub id: i64,
    pub revision: i64,
}

/// Stable asset identifiers; rendering belongs to the client.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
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
    Brush,
    Eye,
    Flask,
    Book,
    Bug,
    Rocket,
}
impl RoleSymbol {
    /// Every mark, in the order a role Lead makes takes a free one.
    pub(crate) const ALL: [Self; 15] = [
        Self::Compass,
        Self::MagnifyingGlass,
        Self::Layers,
        Self::Nodes,
        Self::Code,
        Self::ShieldCheck,
        Self::Cursor,
        Self::Sparkles,
        Self::Pen,
        Self::Brush,
        Self::Eye,
        Self::Flask,
        Self::Book,
        Self::Bug,
        Self::Rocket,
    ];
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

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "SavedRoleDefinition")]
pub struct RoleDefinition {
    /// Requires a provider screen tool with host approval and cleanup support.
    #[serde(default)]
    pub requires_computer_use: bool,
    /// Built-in Review policy; preserved through edits and task snapshots.
    #[serde(default)]
    pub fresh_session: bool,
    pub symbol: RoleSymbol,
    /// None represents an unconfigured role, including a restored empty choice.
    #[serde(default)]
    pub model: Option<ModelId>,
    #[serde(default)]
    pub effort: Option<Effort>,
    #[serde(default)]
    pub speed: Speed,
    pub name: String,
    /// One line on what the role does, for Teams. Default roles start from
    /// `default_description` and the user can change it; None when the role
    /// has none.
    #[serde(default)]
    pub description: Option<String>,
    pub instructions: String,
    pub functions: Vec<RoleFunction>,
}

impl RoleDefinition {
    /// All default roles, including those outside the saved crew.
    pub fn defaults() -> Result<Vec<Self>> {
        let config = CrewConfig::starter("Default".into(), true)?;
        config
            .roles
            .iter()
            .map(|role| {
                let mut value = definition(&config, role)?;
                value.description = default_description(&value.name).map(Into::into);
                Ok(value)
            })
            .collect()
    }
}

/// Product decision: a description is one line of at most 200 characters.
pub(crate) const DESCRIPTION_CHARS: usize = 200;

/// Trim a role's description; a blank one is none.
fn tidy_description(definition: &mut RoleDefinition) -> Result<()> {
    definition.description = definition
        .description
        .take()
        .map(|text| text.trim().to_owned())
        .filter(|text| !text.is_empty());
    if let Some(text) = &definition.description {
        ensure!(
            !text.contains(['\n', '\r']),
            "Keep the description to one line"
        );
        ensure!(
            text.chars().count() <= DESCRIPTION_CHARS,
            "Keep the description within {DESCRIPTION_CHARS} characters"
        );
    }
    Ok(())
}

#[derive(Deserialize)]
struct SavedRoleDefinition {
    #[serde(default)]
    requires_computer_use: bool,
    #[serde(default)]
    fresh_session: bool,
    model: Option<ModelId>,
    effort: Option<Effort>,
    #[serde(default)]
    speed: Speed,
    symbol: Option<RoleSymbol>,
    name: String,
    #[serde(default)]
    description: Option<String>,
    instructions: String,
    functions: Vec<RoleFunction>,
}
impl From<SavedRoleDefinition> for RoleDefinition {
    fn from(saved: SavedRoleDefinition) -> Self {
        Self {
            requires_computer_use: saved.requires_computer_use,
            fresh_session: saved.fresh_session,

            symbol: saved
                .symbol
                .unwrap_or_else(|| RoleSymbol::for_name(&saved.name)),
            model: saved.model,
            effort: saved.effort,
            speed: saved.speed,
            name: saved.name,
            description: saved.description,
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
#[serde(from = "SavedRoleRevision")]
pub struct RoleRevision {
    pub reference: RoleRef,
    pub definition: RoleDefinition,
    /// The default role this library role was seeded as, by its default name.
    /// Kept through every edit, so a renamed default still resets, describes
    /// itself and takes its recommended model. None for a role the user made.
    pub built_in: Option<String>,
}

#[derive(Deserialize)]
struct SavedRoleRevision {
    reference: RoleRef,
    definition: RoleDefinition,
    // Absent only in revisions written before the key existed; null is a
    // user role.
    #[serde(default, deserialize_with = "present")]
    built_in: Option<Option<String>>,
}
fn present<'de, D: serde::Deserializer<'de>>(value: D) -> Result<Option<Option<String>>, D::Error> {
    Option::deserialize(value).map(Some)
}
impl From<SavedRoleRevision> for RoleRevision {
    fn from(saved: SavedRoleRevision) -> Self {
        // Older revisions name a default role only by its current name.
        let built_in = saved.built_in.unwrap_or_else(|| {
            default_description(&saved.definition.name).map(|_| saved.definition.name.clone())
        });
        Self {
            reference: saved.reference,
            definition: saved.definition,
            built_in,
        }
    }
}

/// Shared with execution admission; null only means no known tool blocker.
pub(crate) fn role_tool_unavailability(requires_computer_use: bool) -> Option<&'static str> {
    requires_computer_use.then_some("Computer Use is unavailable. Current Codex and Claude connections have no screen tools that support per-call approval and termination confirmation. Perform the screen task yourself and share the result.")
}

/// Product decision: the one-line summary each default role starts with, by
/// its default name. Reset to default brings it back.
#[must_use]
pub fn default_description(name: &str) -> Option<&'static str> {
    Some(match name {
        "Lead" => "Plans the work, assigns roles and checks the result",
        "Quick" => "Handles small, clear requests",
        "Research" => "Finds answers in sources and the project",
        "Design" => "Designs screens and builds the frontend",
        "Architecture" => "Studies the code and chooses the approach",
        "Coding" => "Writes code and runs tests",
        "Review" => "Reviews the work in a fresh session",
        _ => return None,
    })
}

/// What Bremen wrote for a default role, by its default name: what Teams
/// compares the role's text with and what Reset to default brings back.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RoleText {
    pub name: String,
    pub description: Option<String>,
    pub instructions: String,
}

fn default_text(name: &str) -> Option<&'static RoleText> {
    static DEFAULTS: std::sync::OnceLock<Vec<RoleText>> = std::sync::OnceLock::new();
    DEFAULTS
        .get_or_init(|| {
            // The starter team is built in, so it cannot fail to build.
            RoleDefinition::defaults()
                .unwrap_or_default()
                .into_iter()
                .map(|role| RoleText {
                    name: role.name,
                    description: role.description,
                    instructions: role.instructions,
                })
                .collect()
        })
        .iter()
        .find(|role| role.name == name)
}

impl Serialize for RoleRevision {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let mut value = serializer.serialize_struct("RoleRevision", 5)?;
        value.serialize_field("reference", &self.reference)?;
        value.serialize_field("definition", &self.definition)?;
        value.serialize_field("built_in", &self.built_in)?;
        value.serialize_field("default", &self.built_in.as_deref().and_then(default_text))?;
        value.serialize_field(
            "tool_unavailability",
            &role_tool_unavailability(self.definition.requires_computer_use),
        )?;
        value.end()
    }
}

impl RoleRevision {
    /// A task can pin this role: its model and effort are chosen.
    #[must_use]
    pub fn runnable(&self) -> bool {
        self.definition.model.is_some() && self.definition.effort.is_some()
    }
    fn execution(&self) -> ExecutionPreferences {
        ExecutionPreferences {
            speed: self.definition.speed,
            model: self
                .definition
                .model
                .clone()
                .map_or(Preference::Auto, Preference::Fixed),
            effort: self
                .definition
                .effort
                .clone()
                .map_or(Preference::Auto, Preference::Fixed),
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
    /// Stored and sent as `saved_team`, the name the page decodes.
    #[default]
    #[serde(rename = "saved_team")]
    Saved,
    AdHoc,
    /// Started by Auto: the Lead alone until the user approves its proposed
    /// team, then the approved roles as the next revision of the same team.
    Auto,
}

fn definition(config: &CrewConfig, role: &CrewRole) -> Result<RoleDefinition> {
    Ok(RoleDefinition {
        requires_computer_use: role.requires_computer_use,
        fresh_session: role.fresh_session,

        speed: config.execution_preferences(&role.id, None)?.speed,
        symbol: role.symbol,
        model: match config.execution_preferences(&role.id, None)?.model {
            Preference::Fixed(model) => Some(model),
            Preference::Auto => None,
        },
        effort: match config.execution_preferences(&role.id, None)?.effort {
            Preference::Fixed(effort) => Some(effort),
            Preference::Auto => None,
        },
        name: role.name.clone(),
        // A team keeps no description; the library role holds it.
        description: None,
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
    built_in: Option<String>,
) -> Result<RoleRevision> {
    validate_definition(&definition)?;
    db.execute("INSERT INTO roles(revision) VALUES(1)", [])?;
    let role = RoleRevision {
        reference: RoleRef {
            id: db.last_insert_rowid(),
            revision: 1,
        },
        definition,
        built_in,
    };
    db.execute(
        "INSERT INTO role_revisions VALUES(?1,1,?2)",
        params![role.reference.id, encode_role(db, &role)?],
    )?;
    Ok(role)
}

/// The rules for a new library role, shared by Teams and Auto's approval.
/// A role may start without a model, like the default roles before a
/// subscription is connected; a chosen model must run with its effort.
pub(crate) fn create_role_in(
    db: &Connection,
    mut definition: RoleDefinition,
    catalog: &[ModelCapabilities],
) -> Result<RoleRevision> {
    tidy_description(&mut definition)?;
    ensure!(
        definition.name != "Lead",
        "Lead is a built-in role. Edit the existing Lead role."
    );
    if let Some(model) = &definition.model {
        model_execution(
            model,
            &ExecutionPreferences {
                speed: definition.speed,
                model: Preference::Auto,
                effort: definition
                    .effort
                    .clone()
                    .map_or(Preference::Auto, Preference::Fixed),
            },
            catalog,
        )?;
    }
    insert(db, definition, None)
}

/// Give each role saved before revisions carried `built_in` its key, from the
/// name it was first saved with, so a default role renamed back then is still
/// that default. The first role saved with a default name takes it; a later
/// role with the same first name was the user's. Only the current revision
/// gains the key, because every edit starts from it.
pub(crate) fn name_built_in(db: &Connection) -> Result<()> {
    let unnamed: Vec<(i64, i64, String)> = db
        .prepare("SELECT a.id,a.revision,(SELECT json_extract(f.data,'$.definition.name') FROM role_revisions f WHERE f.role_id=a.id AND f.revision=1) FROM roles a JOIN role_revisions r ON r.role_id=a.id AND r.revision=a.revision WHERE json_type(r.data,'$.built_in') IS NULL ORDER BY a.id")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get::<_, Option<String>>(2)?.unwrap_or_default())))?
        .collect::<rusqlite::Result<_>>()?;
    if unnamed.is_empty() {
        return Ok(());
    }
    let mut claimed: std::collections::HashSet<String> = db
        .prepare("SELECT json_extract(r.data,'$.built_in') FROM roles a JOIN role_revisions r ON r.role_id=a.id AND r.revision=a.revision WHERE json_type(r.data,'$.built_in')='text'")?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let tx = db.unchecked_transaction()?;
    for (id, revision, first) in unnamed {
        let key = (default_description(&first).is_some() && claimed.insert(first.clone()))
            .then_some(first);
        tx.execute(
            "UPDATE role_revisions SET data=json_set(data,'$.built_in',?3) WHERE role_id=?1 AND revision=?2",
            params![id, revision, key],
        )?;
    }
    tx.commit()?;
    Ok(())
}

/// Give each role saved before definitions carried a description its first
/// one: a default role takes its default text, a user role none. Runs after
/// `name_built_in`, so a default renamed earlier is found too. Only the
/// current revision gains it, because every edit starts from it.
pub(crate) fn fill_descriptions(db: &Connection) -> Result<()> {
    let missing: Vec<(i64, i64, Option<String>)> = db
        .prepare("SELECT a.id,a.revision,json_extract(r.data,'$.built_in') FROM roles a JOIN role_revisions r ON r.role_id=a.id AND r.revision=a.revision WHERE json_type(r.data,'$.definition.description') IS NULL")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    if missing.is_empty() {
        return Ok(());
    }
    let tx = db.unchecked_transaction()?;
    for (id, revision, built_in) in missing {
        let text = built_in.as_deref().and_then(default_description);
        tx.execute(
            "UPDATE role_revisions SET data=json_set(data,'$.definition.description',?3) WHERE role_id=?1 AND revision=?2",
            params![id, revision, text],
        )?;
    }
    tx.commit()?;
    Ok(())
}

/// Every role not deleted, at its current revision.
pub(crate) fn library(db: &Connection) -> Result<Vec<RoleRevision>> {
    db.prepare("SELECT r.data FROM roles a JOIN role_revisions r ON r.role_id=a.id AND r.revision=a.revision WHERE a.deleted=0 ORDER BY a.id")?
        .query_map([], |r| r.get::<_, String>(0))?
        .map(|r| decode_role(db, &r?))
        .collect()
}

pub(crate) fn current(db: &Connection, id: i64) -> Result<RoleRevision> {
    decode_role(db, &db.query_row("SELECT r.data FROM roles a JOIN role_revisions r ON r.role_id=a.id AND r.revision=a.revision WHERE a.id=?1 AND a.deleted=0", [id], |r| r.get::<_, String>(0)).context("role is missing or deleted")?)
}

/// A saved role whose model follows its subscription's default runs on that
/// account (`accounts`).
fn decode_role(db: &Connection, data: &str) -> Result<RoleRevision> {
    let mut role: RoleRevision = store::decode(data.to_owned())?;
    if let Some(model) = role.definition.model.as_mut() {
        crate::accounts::follow(model, &crate::accounts::defaults(db)?);
    }
    Ok(role)
}

/// The saved form of a role: a model on its subscription's default account
/// follows the default.
pub(crate) fn encode_role(db: &Connection, role: &RoleRevision) -> Result<String> {
    let mut saved = role.clone();
    if let Some(model) = saved.definition.model.as_mut() {
        crate::accounts::release(model, &crate::accounts::defaults(db)?);
    }
    store::encode(&saved)
}

/// New writes only: historical snapshots keep their original lead binding.
pub(crate) fn require_lead(config: &CrewConfig) -> Result<()> {
    let lead = config
        .orchestrator
        .as_deref()
        .context("The Lead role is required")?;
    // One ad hoc role leads its own conversation; a team's leader is the Lead.
    if config.composition == CompositionKind::AdHoc && config.roles.len() == 1 {
        return Ok(());
    }
    ensure!(
        config.role(lead)?.name == "Lead",
        "The lead must be the Lead role. Other roles cannot be the lead."
    );
    Ok(())
}

/// First-install roles. A new store has no team: Teams holds Auto and the
/// teams the user saves.
pub(crate) fn seed(db: &Connection) -> Result<()> {
    for definition in RoleDefinition::defaults()? {
        let name = definition.name.clone();
        insert(db, definition, Some(name))?;
    }
    Ok(())
}

/// Tests' default team: every default role, bound to the library's roles.
/// A store never makes one on its own.
#[cfg(any(test, feature = "test-support"))]
pub(crate) fn fixture_team(db: &Connection) -> Result<CrewRevision> {
    let mut config = CrewConfig::starter("Default".into(), true)?;
    let library = library(db)?;
    for member in &mut config.roles {
        let role = library
            .iter()
            .find(|r| r.definition.name == member.name)
            .context("A default role is missing")?;
        member.definition = Some(role.reference);
        member.execution = overrides(role.execution());
    }
    let crew = crate::crews::insert(db, config)?;
    index_crew(db, &crew)?;
    Ok(crew)
}

pub(crate) fn normalize(db: &Connection, config: &mut CrewConfig) -> Result<()> {
    require_lead(config)?;
    normalize_definitions(db, config)
}

// Historical configurations may lack a lead. Import their definitions without
// turning a new-write requirement into a database-open requirement.
fn normalize_definitions(db: &Connection, config: &mut CrewConfig) -> Result<()> {
    config.validate()?;
    ensure!(
        config.runtime_models.is_empty(),
        "task model changes cannot be saved as team settings"
    );
    let mut seen = std::collections::HashSet::new();
    for index in 0..config.roles.len() {
        let role = &config.roles[index];
        let mut value = definition(config, role)?;
        let saved = if let Some(reference) = role.definition {
            let saved = current(db, reference.id)?;
            ensure!(
                saved.reference == reference,
                "role changed; reload before saving the team"
            );
            // Role defaults are independent of this crew's resolved values.
            value.model = saved.definition.model.clone();
            value.effort = saved.definition.effort.clone();
            value.speed = saved.definition.speed;
            value.description = saved.definition.description.clone();
            if role.custom.instructions.is_some() || role.custom.added.is_some() {
                value.instructions = saved.definition.instructions.clone();
            }
            ensure!(
                saved.definition == value,
                "edit the independent role instead of its team snapshot"
            );
            ensure!(
                role.execution == member_execution(&saved, &role.custom),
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
                "Team functions cannot override role settings"
            );
            saved
        } else {
            ensure!(
                role.custom.is_empty(),
                "save the role before customizing it"
            );
            insert(db, value, None)?
        };
        ensure!(
            seen.insert(saved.reference.id),
            "a role can appear only once in a composition"
        );
        let member = &mut config.roles[index];
        member.definition = Some(saved.reference);
        customize(member, &saved);
    }
    config.preferences = ExecutionPreferences::default();
    Ok(())
}

pub(crate) fn index_crew(db: &Connection, crew: &CrewRevision) -> Result<()> {
    db.execute(
        "DELETE FROM team_roles WHERE team_id=?1",
        [crew.reference.id],
    )?;
    if crew.config.is_shared_saved() {
        for role in &crew.config.roles {
            if let Some(reference) = role.definition {
                db.execute(
                    "INSERT INTO team_roles VALUES(?1,?2)",
                    params![crew.reference.id, reference.id],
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

/// The execution a team member runs with: the shared role's, or the team's own run.
fn member_execution(role: &RoleRevision, custom: &RoleOverride) -> ExecutionOverrides {
    let mut execution = role.execution();
    if let Some(run) = &custom.run {
        execution.model = Preference::Fixed(run.model.clone());
        execution.effort = Preference::Fixed(run.effort.clone());
    }
    overrides(execution)
}

/// Set a member's instructions and execution from the shared role and the
/// team's own values in `member.custom`: replacing instructions take the
/// role's place, added ones follow it.
pub(crate) fn customize(member: &mut CrewRole, role: &RoleRevision) {
    let shared = &role.definition.instructions;
    member.instructions = match (&member.custom.instructions, &member.custom.added) {
        (Some(own), _) => own.clone(),
        (None, Some(added)) if shared.trim().is_empty() => added.clone(),
        (None, Some(added)) => format!("{shared}\n\n{added}"),
        (None, None) => shared.clone(),
    };
    member.execution = member_execution(role, &member.custom);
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
        "user role settings".into(),
        catalog,
    )
    .context("Check the selected model's effort and speed")?;
    Ok(choices)
}

/// Who leads a composed crew. A team's leader is always the Lead role; one
/// role chosen alone leads its own conversation.
#[derive(Clone, Copy)]
pub(crate) enum Leader {
    Lead(Option<i64>),
    Alone,
}

/// A team's own values for its roles, by role ID, kept when it is composed again.
type Kept = std::collections::BTreeMap<i64, RoleOverride>;

fn compose(
    db: &Connection,
    name: String,
    selected: &[RoleRef],
    lead: Leader,
    models: Option<&[RoleBinding]>,
    kept: &Kept,
) -> Result<CrewConfig> {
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
    compose_revisions(name, selected_roles, lead, models, kept)
}

fn compose_revisions(
    name: String,
    selected_roles: Vec<RoleRevision>,
    lead: Leader,
    models: Option<&[RoleBinding]>,
    kept: &Kept,
) -> Result<CrewConfig> {
    let planner = match lead {
        Leader::Lead(planner) => planner,
        Leader::Alone => None,
    };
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
    } else if let (Leader::Alone, [only]) = (lead, selected_roles.as_slice()) {
        only.reference.id
    } else {
        let leads: Vec<_> = selected_roles
            .iter()
            .filter(|r| r.definition.name == "Lead")
            .collect();
        ensure!(leads.len() == 1, "Include exactly one Lead role");
        leads[0].reference.id
    };
    let mut config = CrewConfig::try_new(name)?;
    config.roles.clear();
    config.functions.clear();
    config.orchestrator = None;
    for (reference, role) in selected.iter().zip(selected_roles) {
        ensure!(
            role.reference == *reference,
            "role changed; reload before selecting it"
        );
        if models.is_none() {
            let execution = role.execution();
            ensure!(
                matches!(execution.model, Preference::Fixed(_))
                    && matches!(execution.effort, Preference::Fixed(_)),
                "choose a model for each selected role before creating an ad-hoc task"
            );
        }
        if lead_id == reference.id {
            config.orchestrator = Some(format!("role-{}", reference.id));
        }
        let required = lead_id == reference.id
            || models
                .and_then(|values| values.iter().find(|v| v.role == *reference))
                .is_some_and(|v| v.required);
        let custom = kept.get(&reference.id).cloned().unwrap_or_default();
        add_member(&mut config, role, custom, required);
    }
    ensure!(
        config.orchestrator.is_some(),
        "planning role is not selected"
    );
    config.validate()?;
    Ok(config)
}

/// Add a library role to a composition with the team's own values for it.
pub(crate) fn add_member(
    config: &mut CrewConfig,
    role: RoleRevision,
    custom: RoleOverride,
    required: bool,
) {
    let id = format!("role-{}", role.reference.id);
    let mut functions = Vec::new();
    for function in &role.definition.functions {
        let function = CrewFunction {
            id: format!("{id}/{}", function.id),
            name: function.name.clone(),
            instructions: function.instructions.clone(),
            execution: function.calls_model.then(ExecutionOverrides::default),
        };
        functions.push(function.id.clone());
        config.functions.push(function);
    }
    let mut member = CrewRole {
        requires_computer_use: role.definition.requires_computer_use,
        fresh_session: role.definition.fresh_session,
        symbol: role.definition.symbol,
        definition: Some(role.reference),
        effort_requires_selection: false,
        id,
        name: role.definition.name.clone(),
        instructions: String::new(),
        required,
        execution: ExecutionOverrides::default(),
        functions,
        custom,
    };
    customize(&mut member, &role);
    config.roles.push(member);
}

#[derive(Serialize, Deserialize)]
pub(crate) struct SavedMember {
    pub id: String,
    pub role: RoleRef,
    pub required: bool,
    pub functions: Vec<String>,
    #[serde(default, skip_serializing_if = "RoleOverride::is_empty")]
    pub custom: RoleOverride,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct SavedComposition {
    pub orchestrator: Option<String>,
    pub role_bindings: Vec<SavedMember>,
    pub name: String,
    pub instructions: String,
}

pub(crate) fn restore_composition(db: &Connection, saved: SavedComposition) -> Result<CrewConfig> {
    let mut config = CrewConfig::try_new(saved.name)?;
    config.instructions = saved.instructions;
    config.orchestrator = saved.orchestrator;
    config.roles.clear();
    config.functions.clear();
    for member in saved.role_bindings {
        let role = decode_role(
            db,
            &db.query_row(
                "SELECT data FROM role_revisions WHERE role_id=?1 AND revision=?2",
                params![member.role.id, member.role.revision],
                |r| r.get::<_, String>(0),
            )?,
        )?;
        ensure!(
            member.functions.len() == role.definition.functions.len(),
            "Team role functions changed"
        );
        for (id, function) in member.functions.iter().zip(&role.definition.functions) {
            if !config.functions.iter().any(|f| f.id == *id) {
                config.functions.push(CrewFunction {
                    id: id.clone(),
                    name: function.name.clone(),
                    instructions: function.instructions.clone(),
                    execution: function.calls_model.then(ExecutionOverrides::default),
                });
            }
        }
        let mut member_role = CrewRole {
            execution: ExecutionOverrides::default(),
            requires_computer_use: role.definition.requires_computer_use,
            fresh_session: role.definition.fresh_session,

            symbol: role.definition.symbol,
            effort_requires_selection: false,
            definition: Some(role.reference),
            required: member.required,
            id: member.id,
            name: role.definition.name.clone(),
            instructions: String::new(),
            functions: member.functions,
            custom: member.custom,
        };
        customize(&mut member_role, &role);
        config.roles.push(member_role);
    }
    require_lead(&config)?;
    config.validate()?;
    Ok(config)
}

/// A saved team with the source's members at their current shared revisions,
/// keeping each member's own values.
pub(crate) fn saved_copy(db: &Connection, source: &CrewConfig, name: String) -> Result<CrewConfig> {
    let lead = source
        .role(
            source
                .orchestrator
                .as_deref()
                .context("The Lead role is required")?,
        )?
        .definition
        .context("Team role has no definition")?;
    let mut roles = Vec::new();
    let mut bindings = Vec::new();
    let mut kept = Kept::new();
    for member in &source.roles {
        let role = current(
            db,
            member.definition.context("Team role has no definition")?.id,
        )?;
        bindings.push(RoleBinding {
            role: role.reference,
            required: member.required,
        });
        kept.insert(role.reference.id, member.custom.clone());
        roles.push(role);
    }
    let mut config = compose_revisions(
        name,
        roles,
        Leader::Lead(Some(lead.id)),
        Some(&bindings),
        &kept,
    )?;
    config.instructions = source.instructions.clone();
    Ok(config)
}

pub(crate) fn snapshot(
    db: &Connection,
    selected: &[RoleRef],
    planner: Option<i64>,
) -> Result<CrewRef> {
    ad_hoc(db, selected, Leader::Lead(planner), CompositionKind::AdHoc)
}

/// One role working alone, pinned like an ad hoc selection.
pub(crate) fn alone(db: &Connection, role: RoleRef) -> Result<CrewRef> {
    ad_hoc(db, &[role], Leader::Alone, CompositionKind::AdHoc)
}

/// Auto: the Lead alone until the user approves the team it proposes.
pub(crate) fn auto(db: &Connection, lead: RoleRef) -> Result<CrewRef> {
    ad_hoc(
        db,
        &[lead],
        Leader::Lead(Some(lead.id)),
        CompositionKind::Auto,
    )
}

fn ad_hoc(
    db: &Connection,
    selected: &[RoleRef],
    lead: Leader,
    composition: CompositionKind,
) -> Result<CrewRef> {
    let mut config = compose(
        db,
        "Ad hoc roles".into(),
        selected,
        lead,
        None,
        &Kept::new(),
    )?;
    config.composition = composition;
    Ok(crate::crews::insert_private(db, config)?.reference)
}

fn update_role_in(
    db: &Connection,
    expected: RoleRef,
    mut definition: RoleDefinition,
    catalog: &[ModelCapabilities],
) -> Result<RoleRevision> {
    tidy_description(&mut definition)?;
    validate_definition(&definition)?;
    let mut role = current(db, expected.id)?;
    ensure!(
        role.reference == expected,
        "role changed; reload before editing"
    );
    // Tool requirements are internal metadata, not editable role settings.
    definition.requires_computer_use = role.definition.requires_computer_use;
    definition.fresh_session = role.definition.fresh_session;
    ensure!(
        (role.definition.name == "Lead") == (definition.name == "Lead"),
        "The Lead name and other roles' lead status cannot be changed"
    );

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
                        .map_or(Preference::Auto, Preference::Fixed),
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
        params![
            expected.id,
            role.reference.revision,
            encode_role(db, &role)?
        ],
    )?;
    db.execute(
        "UPDATE roles SET revision=?2 WHERE id=?1",
        params![expected.id, role.reference.revision],
    )?;
    Ok(role)
}

// Refresh each affected crew once, even when a recommendation changes several
// members. The old revisions remain pinned by existing tasks.
pub(crate) fn refresh_role_crews(db: &Connection, roles: &[RoleRevision]) -> Result<()> {
    let mut crews = std::collections::BTreeMap::new();
    for role in roles {
        let refs = db.prepare("SELECT t.id,t.revision FROM teams t JOIN team_roles r ON r.team_id=t.id WHERE r.role_id=?1 AND t.deleted=0 AND t.ad_hoc=0")?
            .query_map([role.reference.id], |r| Ok(CrewRef { id:r.get(0)?,revision:r.get(1)? }))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for reference in refs {
            crews.insert(reference.id, reference);
        }
    }
    for reference in crews.into_values() {
        let mut config = crate::crews::revision(db, reference)?.config;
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
                let next = CrewFunction {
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
            member.effort_requires_selection = false;
            member.definition = Some(role.reference);
            member.name = role.definition.name.clone();
            member.symbol = role.definition.symbol;
            member.requires_computer_use = role.definition.requires_computer_use;
            member.fresh_session = role.definition.fresh_session;
            // The team's own values stay; the rest follow the shared role.
            customize(member, role);
        }
        config.functions.retain(|f| {
            !retired.contains(&f.id) || config.roles.iter().any(|r| r.functions.contains(&f.id))
        });
        require_lead(&config)?;
        crate::crews::write_revision(db, reference, config)?;
    }
    Ok(())
}

impl Store {
    pub fn roles(&self) -> Result<Vec<RoleRevision>> {
        library(&self.db)
    }

    /// The Lead role: Auto's proposer and every team's leader. It cannot be
    /// deleted or renamed, and no other role can take its name.
    pub fn lead_role(&self) -> Result<RoleRef> {
        library(&self.db)?
            .into_iter()
            .find(|role| role.definition.name == "Lead")
            .map(|role| role.reference)
            .context("The Lead role is missing")
    }

    pub fn role_revision(&self, reference: RoleRef) -> Result<RoleRevision> {
        decode_role(
            &self.db,
            &self.db.query_row(
                "SELECT data FROM role_revisions WHERE role_id=?1 AND revision=?2",
                params![reference.id, reference.revision],
                |r| r.get::<_, String>(0),
            )?,
        )
    }

    /// One-time additive upgrade for pre-0.1 stores. Existing task snapshots,
    /// teams and user model choices are retained; missing default roles are
    /// added. Teams are only the user's, so none is added.
    pub fn migrate_starter_presets(&mut self) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut roles = library(&tx)?;
        let mut changed = Vec::new();
        for definition in RoleDefinition::defaults()? {
            if let Some(role) = roles
                .iter_mut()
                .find(|r| r.built_in.as_deref() == Some(definition.name.as_str()))
            {
                let mut next = role.definition.clone();
                if definition.fresh_session {
                    next.fresh_session = true;
                }
                if definition.name == "Design" && next.requires_computer_use {
                    next.requires_computer_use = false;
                    next.instructions = definition.instructions;
                }
                if next != role.definition {
                    role.reference.revision += 1;
                    role.definition = next;
                    tx.execute(
                        "INSERT INTO role_revisions VALUES(?1,?2,?3)",
                        params![
                            role.reference.id,
                            role.reference.revision,
                            encode_role(&tx, role)?
                        ],
                    )?;
                    tx.execute(
                        "UPDATE roles SET revision=?2 WHERE id=?1",
                        params![role.reference.id, role.reference.revision],
                    )?;
                    changed.push(role.clone());
                }
            } else {
                let name = definition.name.clone();
                roles.push(insert(&tx, definition, Some(name))?);
            }
        }
        refresh_role_crews(&tx, &changed)?;
        tx.commit()?;
        Ok(())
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

    /// Create a reusable role, unconfigured or with a model and supported effort.
    pub fn create_role(
        &mut self,
        definition: RoleDefinition,
        catalog: &[ModelCapabilities],
    ) -> Result<RoleRevision> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let role = create_role_in(&tx, definition, catalog)?;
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
        refresh_role_crews(&tx, std::slice::from_ref(&role))?;
        tx.commit()?;
        Ok(role)
    }

    /// Record the exact revision automatically assigned by a connection or
    /// Restore defaults. Any later user edit invalidates this ownership.
    pub fn update_role_recommendation(
        &mut self,
        expected: RoleRef,
        definition: RoleDefinition,
        catalog: &[ModelCapabilities],
    ) -> Result<RoleRevision> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let role = update_role_in(&tx, expected, definition, catalog)?;
        tx.execute("INSERT INTO automatic_role_models(role_id,revision) VALUES(?1,?2) ON CONFLICT(role_id) DO UPDATE SET revision=excluded.revision", params![role.reference.id,role.reference.revision])?;
        refresh_role_crews(&tx, std::slice::from_ref(&role))?;
        tx.commit()?;
        Ok(role)
    }

    /// Save role membership; execution settings belong to the selected roles.
    pub fn create_crew_from_roles(
        &mut self,
        name: String,
        bindings: &[RoleBinding],
        planner: Option<i64>,
    ) -> Result<CrewRevision> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let selected: Vec<_> = bindings.iter().map(|b| b.role).collect();
        let config = compose(
            &tx,
            name,
            &selected,
            Leader::Lead(planner),
            Some(bindings),
            &Kept::new(),
        )?;
        let crew = crate::crews::insert(&tx, config)?;
        index_crew(&tx, &crew)?;
        tx.commit()?;
        Ok(crew)
    }

    /// Replace a saved crew's membership using current role definitions and
    /// their execution settings. Existing task snapshots keep their revision.
    pub fn update_crew_roles(
        &mut self,
        expected: CrewRef,
        bindings: &[RoleBinding],
        planner: Option<i64>,
    ) -> Result<CrewRevision> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        ensure!(
            crate::crews::choose(&tx, expected.id)? == expected,
            "team changed; reload before editing"
        );
        let previous = crate::crews::revision(&tx, expected)?.config;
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
        // Members that stay keep the team's own values.
        let kept: Kept = previous
            .roles
            .iter()
            .filter_map(|r| Some((r.definition?.id, r.custom.clone())))
            .collect();
        let mut config = compose(
            &tx,
            previous.name.clone(),
            &selected,
            Leader::Lead(planner),
            Some(bindings),
            &kept,
        )?;
        config.instructions = previous.instructions;
        let crew = crate::crews::write_revision(&tx, expected, config)?;
        tx.commit()?;
        Ok(crew)
    }

    /// Set a saved team's own instructions, model and effort for one of its
    /// roles. Values equal to the shared role's are not kept; an empty
    /// override resets the role to the shared values.
    pub fn set_crew_role_override(
        &mut self,
        expected: CrewRef,
        role: i64,
        custom: RoleOverride,
        catalog: &[ModelCapabilities],
    ) -> Result<CrewRevision> {
        custom.validate()?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        ensure!(
            crate::crews::choose(&tx, expected.id)? == expected,
            "team changed; reload before editing"
        );
        let shared = current(&tx, role)?;
        let custom = custom.relative_to(&shared.definition);
        if let Some(run) = &custom.run {
            model_execution(
                &run.model,
                &ExecutionPreferences {
                    speed: shared.definition.speed,
                    model: Preference::Fixed(run.model.clone()),
                    effort: Preference::Fixed(run.effort.clone()),
                },
                catalog,
            )?;
        }
        let mut config = crate::crews::revision(&tx, expected)?.config;
        let member = config
            .roles
            .iter_mut()
            .find(|r| r.definition.is_some_and(|d| d.id == role))
            .context("role is not in the team")?;
        ensure!(
            member.definition == Some(shared.reference),
            "role changed; reload before editing the team"
        );
        member.custom = custom;
        customize(member, &shared);
        let crew = crate::crews::write_revision(&tx, expected, config)?;
        tx.commit()?;
        Ok(crew)
    }

    /// Refresh untouched automatic choices. Older assignments without recorded
    /// provenance and unsupported saved models are preserved; equality to a
    /// recommendation proves no intent.
    #[cfg(target_os = "macos")]
    pub fn fill_recommended_roles(
        &mut self,
        recommendations: &crate::recommendations::Recommendations,
        catalog: &[ModelCapabilities],
    ) -> Result<()> {
        for role in self.roles()? {
            let automatic: bool = self.db.query_row("SELECT EXISTS(SELECT 1 FROM automatic_role_models WHERE role_id=?1 AND revision=?2)",params![role.reference.id,role.reference.revision],|r|r.get(0))?;
            if role
                .definition
                .model
                .as_ref()
                .is_some_and(|model| crate::providers::Provider::for_model(model).is_none())
                || (role.definition.model.is_some() && !automatic)
                || role.definition.requires_computer_use
            {
                continue;
            }
            let Some(choice) = role
                .built_in
                .as_deref()
                .and_then(|name| recommendations.for_role(name))
            else {
                continue;
            };
            let mut definition = role.definition.clone();
            definition.model = choice.model.clone();
            if automatic || definition.effort.is_none() {
                definition.effort = choice.effort.clone();
            }
            if definition == role.definition {
                continue;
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
                "Initial role recommendation".into(),
                catalog,
            )
            .is_ok()
            {
                if automatic || role.reference.revision == 1 {
                    self.update_role_recommendation(role.reference, definition, catalog)?;
                } else {
                    // Filling an empty model does not take ownership of effort
                    // or instructions the user already edited.
                    self.update_role(role.reference, definition, catalog)?;
                }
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
