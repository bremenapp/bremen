//! Saved teams and the execution configurations shared by all crew selections.
//! Revisions are immutable and shared by tasks;
//! creating or editing a team never starts a provider or makes a model call.
use crate::{store::*, *};
use anyhow::{bail, ensure, Context, Result};
use rusqlite::{params, Connection, TransactionBehavior};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
/// A saved execution revision, including task-local role compositions.
/// The historical table/JSON names remain unchanged.
pub struct ExecutionRef {
    pub id: i64,
    pub revision: i64,
}

/// Internal execution values retained for compatibility with saved configurations.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecutionOverrides {
    pub model: Option<Preference<ModelId>>,
    pub effort: Option<Preference<Effort>>,
    pub speed: Option<Speed>,
}

/// Historical role permissions, retained only for immutable legacy task snapshots.
/// New compositions use the purpose of each call instead.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoleKind {
    #[default]
    Work,
    Review,
    ReadOnly,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "SavedExecutionRole")]
pub struct ExecutionRole {
    /// Requires a provider screen tool with host approval and cleanup support.
    #[serde(default)]
    pub requires_computer_use: bool,
    #[serde(default)]
    pub conversation: Option<ConversationModel>,
    pub symbol: RoleSymbol,
    #[serde(default)]
    pub effort_requires_selection: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub definition: Option<RoleRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<RoleKind>,
    /// An explicit team requirement; optional roles may be omitted with a reason.
    #[serde(default)]
    pub required: bool,
    pub id: String,
    pub name: String,
    pub instructions: String,
    #[serde(default)]
    pub execution: ExecutionOverrides,
    pub functions: Vec<String>,
}

// Preserve the resolved speed of old task snapshots without rewriting their JSON.
#[derive(Deserialize)]
struct SavedExecutionRole {
    #[serde(default)]
    requires_computer_use: bool,
    #[serde(default)]
    conversation: Option<ConversationModel>,
    symbol: Option<RoleSymbol>,
    #[serde(default)]
    inherits_role_speed: Option<bool>,
    #[serde(default)]
    effort_requires_selection: bool,
    definition: Option<RoleRef>,
    #[serde(default)]
    kind: Option<RoleKind>,
    #[serde(default)]
    required: bool,
    id: String,
    name: String,
    instructions: String,
    #[serde(default)]
    execution: ExecutionOverrides,
    functions: Vec<String>,
}
impl From<SavedExecutionRole> for ExecutionRole {
    fn from(saved: SavedExecutionRole) -> Self {
        let mut execution = saved.execution;
        if saved.inherits_role_speed.is_none()
            && saved.definition.is_some()
            && execution.speed.is_none()
        {
            execution.speed = Some(Speed::Standard);
        }
        Self {
            requires_computer_use: saved.requires_computer_use,
            conversation: saved.conversation,
            symbol: saved
                .symbol
                .unwrap_or_else(|| RoleSymbol::for_name(&saved.name)),
            effort_requires_selection: saved.effort_requires_selection,
            definition: saved.definition,
            kind: saved.kind,
            required: saved.required,
            id: saved.id,
            name: saved.name,
            instructions: saved.instructions,
            execution,
            functions: saved.functions,
        }
    }
}

/// A configurable task function, not an installed tool or an execution permission.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecutionFunction {
    pub id: String,
    pub name: String,
    pub instructions: String,
    /// None describes a function that does not make a model call.
    pub execution: Option<ExecutionOverrides>,
}

/// Saved execution contract, not a user preference. Old task snapshots default
/// to their original role permissions; new compositions use per-call purposes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionContract {
    #[default]
    LegacyRoles,
    PerCall,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecutionConfig {
    #[serde(default)]
    pub permission_contract: PermissionContract,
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
    pub roles: Vec<ExecutionRole>,
    #[serde(default)]
    pub functions: Vec<ExecutionFunction>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
/// The same snapshot shape is used for a role, a saved team or an ad-hoc crew.
pub struct ExecutionSnapshot {
    pub reference: ExecutionRef,
    pub config: ExecutionConfig,
}

/// Function selection within a pinned crew execution. Omission on a new proposal means the primary
/// configuration for Assignment.role in the task's already selected revision.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecutionBinding {
    pub team: ExecutionRef,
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

impl ExecutionConfig {
    pub(crate) fn per_call_permissions(&mut self) {
        self.permission_contract = PermissionContract::PerCall;
        for role in &mut self.roles {
            role.kind = None;
        }
    }
    pub(crate) fn initial_purpose(&self, role: &str) -> Result<Purpose> {
        let role = self.role(role)?;
        Ok(if self.permission_contract == PermissionContract::PerCall {
            Purpose::Work
        } else {
            Purpose::of(role.kind.unwrap_or_default())
        })
    }

    /// Default roles with unset model choices. Makes no provider calls.
    pub fn new(name: impl Into<String>) -> Result<Self> {
        Self::starter(name.into(), false)
    }

    pub(crate) fn starter(name: String, all_roles: bool) -> Result<Self> {
        let value = Self {
            permission_contract: PermissionContract::PerCall,
            runtime_models: Default::default(),
            composition: CompositionKind::SavedTeam,
            name,
            instructions: "Use the roles needed for the request. Preserve progress and verify the result.".into(),
            orchestrator: Some("orchestrator".into()),
            preferences: ExecutionPreferences::default(),
            roles: [
                ("orchestrator", "Lead", "Plan the next action from the request, saved progress and evidence. Ask only when material ambiguity blocks the work. Handle a small task yourself and skip unnecessary role calls."),
                ("architecture", "Architecture", "Investigate the relevant code, documents and history, then choose the structure and approach from the request and evidence. Use read-only subagents within this role when they help the investigation."),
                ("implementation", "Implementation", "Implement the requested change and respond to verification failures."),
                ("verification", "Verification", "Independently inspect the changes and propose checks grounded in the requested outcome."),
                ("computer_use", "Computer Use", "Operate the real app, browser or desktop when the work needs the screen: check a running UI, reproduce a reported problem, or complete a step no API covers. Use only computer use tools supplied by the provider CLI. Report what you observed with screenshots. Request approval through Sitta before signing in, buying, sending messages, deleting data or changing settings. If the tools are unavailable, report the limitation instead of claiming screen verification."),
                ("design", "Design", "Design screen flows, UI and visual details around the user's goal and the product's established design. Check the result in its intended context."),
                ("writing", "Writing", "Write and edit documents, pull requests and interface text. Preserve facts, decisions and the intended voice; make the meaning clear to the reader."),
                ("diagram", "Diagram", "Create architecture diagrams, flow diagrams and data charts that explain the relevant relationships. Ground labels and values in evidence and choose a form suited to the audience."),
            ].into_iter()
            // Retain the definition until a screen path supports approval and cleanup.
            .filter(|(id, _, _)| *id != "computer_use")
            .take(if all_roles { 7 } else { 4 }).map(|(id, name, instructions)| ExecutionRole {
                requires_computer_use: id == "computer_use",
                conversation: None,
                symbol: match name {
                    "Architecture" => RoleSymbol::Layers,
                    "Computer Use" => RoleSymbol::Cursor,
                    "Design" => RoleSymbol::Eye,
                    "Writing" => RoleSymbol::Pen,
                    "Diagram" => RoleSymbol::Nodes,
                    _ => RoleSymbol::for_name(name),
                },
                definition: None,
                effort_requires_selection: false,
                id: id.into(), name: name.into(), instructions: instructions.into(),
                kind: None,
                required: false,
                execution: ExecutionOverrides::default(),
                functions: vec![],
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
    ) -> Result<(ModelId, Effort)> {
        self.ensure_role_tools(role)?;
        ensure!(
            !self.role(role)?.effort_requires_selection,
            "choose an effort supported by the role's current model before starting work"
        );
        let choices = self.execution_preferences(role, function)?;
        let (Preference::Fixed(model), Preference::Fixed(effort)) = (choices.model, choices.effort)
        else {
            anyhow::bail!("configure a concrete team model and effort before orchestration");
        };
        Ok((model, effort))
    }

    // No supported adapter currently exposes screen tools under Sitta's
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

    pub(crate) fn role(&self, id: &str) -> Result<&ExecutionRole> {
        self.roles
            .iter()
            .find(|r| r.id == id)
            .context("role is not in the selected team")
    }

    /// Resolve historical function -> role -> team execution values.
    pub fn execution_preferences(
        &self,
        role: &str,
        function: Option<&str>,
    ) -> Result<ExecutionPreferences> {
        let role = self
            .roles
            .iter()
            .find(|value| value.id == role)
            .context("role is not in the selected team")?;
        if function == Some(LEAD_CONVERSATION_FUNCTION) {
            ensure!(
                self.orchestrator.as_deref() == Some(role.id.as_str()),
                "only Lead has a conversation model"
            );
            let conversation = role
                .conversation
                .as_ref()
                .context("Lead conversation model is not configured")?;
            return Ok(self
                .runtime_models
                .get(&format!("{}/{}", role.id, LEAD_CONVERSATION_FUNCTION))
                .cloned()
                .unwrap_or_else(|| conversation.preferences()));
        }
        let mut choices = self.preferences.clone();
        role.execution.apply(&mut choices);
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
        Ok(self
            .runtime_models
            .get(&role.id)
            .cloned()
            .unwrap_or(choices))
    }
}

pub(crate) fn migrate(db: &Connection) -> Result<()> {
    db.execute_batch("CREATE TABLE teams(id INTEGER PRIMARY KEY AUTOINCREMENT,revision INTEGER NOT NULL,deleted INTEGER NOT NULL DEFAULT 0);
        CREATE TABLE team_revisions(team_id INTEGER NOT NULL REFERENCES teams(id),revision INTEGER NOT NULL,data TEXT NOT NULL,PRIMARY KEY(team_id,revision));
        CREATE TABLE team_default(singleton INTEGER PRIMARY KEY CHECK(singleton=1),team_id INTEGER NOT NULL REFERENCES teams(id));
        CREATE TABLE task_teams(task_id INTEGER PRIMARY KEY REFERENCES tasks(id),team_id INTEGER NOT NULL,revision INTEGER NOT NULL,FOREIGN KEY(team_id,revision) REFERENCES team_revisions(team_id,revision));")?;
    let team = insert(db, ExecutionConfig::new("Default")?)?;
    db.execute("INSERT INTO team_default VALUES(1,?1)", [team.reference.id])?;
    db.pragma_update(None, "user_version", 9)?;
    Ok(())
}

pub(crate) fn migrate_permissions(db: &Connection) -> Result<()> {
    let mut query = db.prepare("SELECT id,revision FROM teams WHERE deleted=0 AND ad_hoc=0")?;
    let refs = query
        .query_map([], |r| {
            Ok(ExecutionRef {
                id: r.get(0)?,
                revision: r.get(1)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for reference in refs {
        let mut config = revision(db, reference)?.config;
        if config.permission_contract == PermissionContract::LegacyRoles {
            config.per_call_permissions();
            write_revision(db, reference, config)?;
        }
    }
    Ok(())
}

fn encode_config(db: &Connection, config: &ExecutionConfig) -> Result<String> {
    let version: i64 = db.pragma_query_value(None, "user_version", |r| r.get(0))?;
    if version >= 36 && config.composition == CompositionKind::SavedTeam {
        return encode(&crate::roles::SavedComposition {
            orchestrator: config.orchestrator.clone(),
            role_bindings: config
                .roles
                .iter()
                .map(|r| {
                    Ok(crate::roles::SavedMember {
                        id: r.id.clone(),
                        functions: r.functions.clone(),
                        role: r.definition.context("Saved crew has no role definition")?,
                        required: r.required,
                    })
                })
                .collect::<Result<_>>()?,
            name: config.name.clone(),
            instructions: config.instructions.clone(),
        });
    }
    encode(config)
}

pub(crate) fn insert(db: &Connection, config: ExecutionConfig) -> Result<ExecutionSnapshot> {
    config.validate()?;
    db.execute("INSERT INTO teams(revision) VALUES(1)", [])?;
    let reference = ExecutionRef {
        id: db.last_insert_rowid(),
        revision: 1,
    };
    db.execute(
        "INSERT INTO team_revisions VALUES(?1,?2,?3)",
        params![
            reference.id,
            reference.revision,
            encode_config(db, &config)?
        ],
    )?;
    Ok(ExecutionSnapshot { reference, config })
}

pub(crate) fn write_revision(
    db: &Connection,
    expected: ExecutionRef,
    config: ExecutionConfig,
) -> Result<ExecutionSnapshot> {
    config.validate()?;
    let reference = ExecutionRef {
        id: expected.id,
        revision: expected
            .revision
            .checked_add(1)
            .context("team revision overflow")?,
    };
    db.execute(
        "INSERT INTO team_revisions VALUES(?1,?2,?3)",
        params![
            reference.id,
            reference.revision,
            encode_config(db, &config)?
        ],
    )?;
    ensure!(
        db.execute(
            "UPDATE teams SET revision=?2 WHERE id=?1 AND revision=?3",
            params![reference.id, reference.revision, expected.revision]
        )? == 1,
        "team changed; reload before editing"
    );
    let team = ExecutionSnapshot { reference, config };
    crate::roles::index_team(db, &team)?;
    Ok(team)
}

fn active(db: &Connection, id: i64) -> Result<ExecutionRef> {
    let revision = db
        .query_row(
            "SELECT revision FROM teams WHERE id=?1 AND deleted=0 AND ad_hoc=0",
            [id],
            |row| row.get(0),
        )
        .context("team is missing or deleted")?;
    Ok(ExecutionRef { id, revision })
}

pub(crate) fn revision(db: &Connection, reference: ExecutionRef) -> Result<ExecutionSnapshot> {
    let data: String = db.query_row(
        "SELECT data FROM team_revisions WHERE team_id=?1 AND revision=?2",
        params![reference.id, reference.revision],
        |row| row.get(0),
    )?;
    let config = decode_config(db, &data)?;
    Ok(ExecutionSnapshot { reference, config })
}

fn decode_config(db: &Connection, data: &str) -> Result<ExecutionConfig> {
    let value: serde_json::Value = serde_json::from_str(data)?;
    if value.get("role_bindings").is_some() {
        crate::roles::restore_composition(db, serde_json::from_value(value)?)
    } else {
        Ok(serde_json::from_value(value)?)
    }
}

pub(crate) fn choose(db: &Connection, team: Option<i64>) -> Result<ExecutionRef> {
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

pub(crate) fn attach(db: &Connection, task: i64, team: ExecutionRef) -> Result<()> {
    let config = revision(db, team)?.config;
    crate::roles::require_lead(&config)?;
    ensure!(
        config.roles.iter().all(|r| !r.effort_requires_selection),
        "choose a supported effort for each role before creating a task"
    );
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
    ensure!(
        crate::limits::read(db, task.id)?.is_none(),
        "answer the usage-limit question before assigning work"
    );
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
    let binding = assignment.team.clone().unwrap_or(ExecutionBinding {
        team: reference,
        function: None,
    });
    ensure!(
        binding.team == reference,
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
        if binding.function.as_deref() == Some(LEAD_CONVERSATION_FUNCTION) {
            let flow = crate::orchestration::storage::read(db, task.id)?
                .context("missing conversation workflow")?;
            ensure!(
                flow.pending_conversation.is_some()
                    && assignment.purpose == Some(Purpose::ReadOnly)
                    && !assignment.writes_workspace,
                "conversation requires an accepted Lead decision and read-only execution"
            );
        } else {
            crate::task_plan::authorize_role(db, task, &assignment.role)?;
        }
    }
    ensure!(
        config.permission_contract == PermissionContract::PerCall
            || config.role(&assignment.role)?.kind.unwrap_or_default() == RoleKind::Work
            || !assignment.writes_workspace,
        "a review or read-only role cannot write the workspace"
    );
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
    pub fn teams(&self) -> Result<Vec<ExecutionSnapshot>> {
        let mut query = self.db.prepare("SELECT t.id,t.revision,r.data FROM teams t JOIN team_revisions r ON r.team_id=t.id AND r.revision=t.revision WHERE t.deleted=0 AND t.ad_hoc=0 ORDER BY t.id")?;
        let rows = query.query_map([], |row| {
            Ok((
                ExecutionRef {
                    id: row.get(0)?,
                    revision: row.get(1)?,
                },
                row.get::<_, String>(2)?,
            ))
        })?;
        rows.map(|row| {
            let (reference, data) = row?;
            Ok(ExecutionSnapshot {
                reference,
                config: decode_config(&self.db, &data)?,
            })
        })
        .collect()
    }

    pub fn default_team(&self) -> Result<ExecutionSnapshot> {
        let tx = self.db.unchecked_transaction()?;
        revision(&tx, choose(&tx, None)?)
    }

    /// Historical revisions remain readable after editing or deleting a team.
    pub fn execution_snapshot(&self, reference: ExecutionRef) -> Result<ExecutionSnapshot> {
        revision(&self.db, reference)
    }

    pub fn create_team(&mut self, mut config: ExecutionConfig) -> Result<ExecutionSnapshot> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        ensure!(
            config.composition == CompositionKind::SavedTeam,
            "use role selection for an ad-hoc task"
        );
        crate::roles::normalize(&tx, &mut config)?;
        let team = insert(&tx, config)?;
        crate::roles::index_team(&tx, &team)?;
        tx.commit()?;
        Ok(team)
    }

    pub fn copy_team(
        &mut self,
        source: ExecutionRef,
        name: impl Into<String>,
    ) -> Result<ExecutionSnapshot> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut config = revision(&tx, source)?.config;
        config.name = name.into();
        ensure!(
            config.composition == CompositionKind::SavedTeam,
            "use role selection for an ad-hoc task"
        );
        crate::roles::normalize(&tx, &mut config)?;
        let team = insert(&tx, config)?;
        crate::roles::index_team(&tx, &team)?;
        tx.commit()?;
        Ok(team)
    }

    pub fn update_team(
        &mut self,
        expected: ExecutionRef,
        config: ExecutionConfig,
    ) -> Result<ExecutionSnapshot> {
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
            config.composition == CompositionKind::SavedTeam,
            "cannot turn a saved team into an ad-hoc composition"
        );
        crate::roles::normalize(&tx, &mut config)?;
        let team = write_revision(&tx, expected, config)?;
        tx.commit()?;
        Ok(team)
    }

    pub fn set_default_team(&mut self, id: i64) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        crate::roles::require_lead(&revision(&tx, active(&tx, id)?)?.config)?;
        tx.execute("UPDATE team_default SET team_id=?1 WHERE singleton=1", [id])?;
        tx.commit()?;
        Ok(())
    }

    /// Hide a team from new selections, retaining revisions used by older tasks.
    /// Deleting the default chooses the sole remaining team, or requires an
    /// explicit replacement when more than one team remains, in this transaction.
    pub fn delete_team(
        &mut self,
        expected: ExecutionRef,
        replacement_default: Option<i64>,
    ) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        ensure!(
            active(&tx, expected.id)? == expected,
            "team changed; reload before deleting"
        );
        let count: i64 = tx.query_row(
            "SELECT count(*) FROM teams WHERE deleted=0 AND ad_hoc=0",
            [],
            |row| row.get(0),
        )?;
        ensure!(count > 1, "at least one team must remain");
        let default = choose(&tx, None)?;
        if default.id == expected.id {
            let next = match replacement_default {
                Some(id) => id,
                None if count == 2 => tx.query_row(
                    "SELECT id FROM teams WHERE deleted=0 AND ad_hoc=0 AND id!=?1",
                    [expected.id],
                    |row| row.get(0),
                )?,
                None => bail!("choose a replacement default team"),
            };
            ensure!(
                next != expected.id,
                "replacement default must be another team"
            );
            crate::roles::require_lead(&revision(&tx, active(&tx, next)?)?.config)?;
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

    /// Bind only legacy tasks that predate team snapshots. A task with a saved
    /// configuration cannot change teams, including while idle or interrupted.
    pub fn select_task_team(&mut self, id: i64, team_id: i64) -> Result<Task> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let value = task(&tx, id)?;
        ensure!(
            value.team.is_none(),
            "task configuration is fixed at creation"
        );
        ensure!(
            matches!(
                value.state,
                TaskState::Ready | TaskState::Waiting | TaskState::Interrupted
            ),
            "stop and reconcile before binding a legacy task"
        );
        workspace_free(&tx, &value.workspace)?;
        let reference = active(&tx, team_id)?;
        attach(&tx, id, reference)?;
        audit(&tx, id, None, "team_selected", &reference)?;
        let value = task(&tx, id)?;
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
        catalog: &[ModelCapabilities],
    ) -> Result<Assignment> {
        let tx = self.db.unchecked_transaction()?;
        let task = task(&tx, task_id)?;
        proposal.team = Some(ExecutionBinding {
            team: task.team.context("task has no selected team")?,
            function,
        });
        bind_assignment(&tx, &task, &mut proposal)?;
        proposal.selected_effort(catalog)?;
        Ok(proposal)
    }
}

#[cfg(test)]
pub(crate) fn materialize_legacy_fixture(db: &Connection) -> Result<()> {
    let rows = db.prepare("SELECT team_id,revision FROM team_revisions WHERE json_type(data,'$.role_bindings') IS NOT NULL")?
        .query_map([], |r| Ok(ExecutionRef { id:r.get(0)?, revision:r.get(1)? }))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for reference in rows {
        let config = revision(db, reference)?.config;
        db.execute(
            "UPDATE team_revisions SET data=?3 WHERE team_id=?1 AND revision=?2",
            params![reference.id, reference.revision, encode(&config)?],
        )?;
    }
    Ok(())
}

#[cfg(test)]
pub(crate) fn remove_schema_for_legacy_fixture(db: &Connection) {
    db.execute_batch("DROP TABLE task_model_changes; DROP TABLE task_limits; DROP TABLE team_roles; DROP TABLE role_revisions; DROP TABLE roles; DROP TABLE agent_tools; DROP TABLE task_plans; DROP TABLE orchestrations; DROP TABLE task_teams; DROP TABLE team_default; DROP TABLE team_revisions; DROP TABLE teams;").unwrap();
    // Fixtures start on the current schema; old persisted JSON had no team fields.
    for table in ["attempts", "checkpoints"] {
        db.execute(
            &format!("UPDATE {table} SET data=json_remove(data,'$.team','$.assignment.team')"),
            [],
        )
        .unwrap();
    }
}
