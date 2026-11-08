//! Auto's team: the Lead proposes roles from the library, possibly new ones,
//! and the user approves the team once. Code checks the shape and the saved
//! state; which roles fit the task is the Lead's judgment.
use super::storage::{read, update, writable};
use super::{Action, Workflow};
use crate::roles::{add_member, create_role_in, current, model_execution};
use crate::store::{self, Store};
use crate::{
    CompositionKind, CrewConfig, Effort, ExecutionPreferences, ModelCapabilities, ModelId,
    Preference, RoleDefinition, RoleRef, RoleRevision, RoleSymbol,
};
use anyhow::{bail, ensure, Context, Result};
use rusqlite::{Connection, TransactionBehavior};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::HashSet;

/// The question the proposal answers; a reply to it is a rejection.
pub const QUESTION: &str = "Team for this task";
// Product decision: a proposal names at most eight roles, the size of the
// default library, so the sheet stays one screen tall.
const MOST_ROLES: usize = 8;
// Product decision: role summaries in the Lead's input keep the 320-character
// cut the per-role tool descriptions used.
const SUMMARY_CHARS: usize = 320;

/// Saved on an Auto task's workflow. `approved` turns true exactly once.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutoTeam {
    pub approved: bool,
    pub proposal: Option<TeamProposal>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamProposal {
    pub roles: Vec<ProposedRole>,
}

/// A library role pinned at proposal time, or a new role the Lead invented.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProposedRole {
    /// None for a new role, saved to the library only on approval.
    pub role: Option<RoleRef>,
    pub name: String,
    pub instructions: String,
    pub symbol: RoleSymbol,
    /// A new role's suggestion; None when it matched no library model.
    pub model: Option<ModelId>,
    pub effort: Option<Effort>,
    pub reason: String,
}

impl AutoTeam {
    #[must_use]
    pub fn pending(&self) -> bool {
        !self.approved
    }
}

/// `team_propose` input.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Propose {
    roles: Vec<ProposeRole>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProposeRole {
    role_id: Option<i64>,
    name: Option<String>,
    instructions: Option<String>,
    symbol: Option<RoleSymbol>,
    model: Option<String>,
    effort: Option<String>,
    reason: String,
}

fn is_lead_name(name: &str) -> bool {
    name.trim().eq_ignore_ascii_case("Lead")
}

impl Propose {
    pub fn proposal(self, library: &[RoleRevision]) -> Result<TeamProposal> {
        ensure!(
            (1..=MOST_ROLES).contains(&self.roles.len()),
            "Propose one to {MOST_ROLES} roles besides the Lead"
        );
        let mut seen = HashSet::new();
        let mut roles = Vec::new();
        for item in self.roles {
            ensure!(
                !item.reason.trim().is_empty(),
                "Give each role a one-line reason"
            );
            let reason = item.reason.split_whitespace().collect::<Vec<_>>().join(" ");
            let role = if let Some(id) = item.role_id {
                ensure!(
                    item.name.is_none() && item.instructions.is_none() && item.symbol.is_none(),
                    "Give role_id for a saved role, or name and instructions for a new one"
                );
                let role = library
                    .iter()
                    .find(|r| r.reference.id == id)
                    .with_context(|| format!("No saved role has role_id {id}"))?;
                ensure!(
                    !is_lead_name(&role.definition.name),
                    "The Lead is always on the team; propose the other roles"
                );
                ProposedRole {
                    role: Some(role.reference),
                    name: role.definition.name.clone(),
                    instructions: role.definition.instructions.clone(),
                    symbol: role.definition.symbol,
                    model: role.definition.model.clone(),
                    effort: role.definition.effort.clone(),
                    reason,
                }
            } else {
                let name = item.name.unwrap_or_default().trim().to_owned();
                let instructions = item.instructions.unwrap_or_default().trim().to_owned();
                ensure!(
                    !name.is_empty() && !instructions.is_empty(),
                    "A new role needs a name and instructions"
                );
                ensure!(
                    !is_lead_name(&name),
                    "Lead is a built-in role; give the new role another name"
                );
                // Only models the library already uses; the user picks otherwise.
                let model = item.model.as_deref().and_then(|wanted| {
                    library
                        .iter()
                        .filter_map(|r| r.definition.model.as_ref())
                        .find(|m| m.model == wanted.trim())
                        .cloned()
                });
                ProposedRole {
                    role: None,
                    name,
                    instructions,
                    symbol: item.symbol.unwrap_or_default(),
                    effort: model
                        .as_ref()
                        .and(item.effort.filter(|e| !e.trim().is_empty()))
                        .map(|e| Effort::Level(e.trim().to_owned())),
                    model,
                    reason,
                }
            };
            ensure!(
                seen.insert(role.name.to_lowercase()),
                "Propose each role once: {}",
                role.name
            );
            roles.push(role);
        }
        Ok(TeamProposal { roles })
    }
}

impl TeamProposal {
    /// Saved as the Lead's last response so a new session can see it.
    pub(super) fn text(&self) -> String {
        let lines = self.roles.iter().map(|r| {
            let new = if r.role.is_none() { " (new)" } else { "" };
            format!("- {}{new}: {}", r.name, r.reason)
        });
        std::iter::once(format!("{QUESTION}:"))
            .chain(lines)
            .collect::<Vec<_>>()
            .join("\n")
    }
}

fn summary(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(SUMMARY_CHARS)
        .collect()
}

fn effort_name(effort: &Effort) -> &str {
    match effort {
        Effort::Level(level) => level,
        Effort::ModelDefined => "model-defined",
    }
}

/// The task's callable roles, given to the Lead whenever the team changes.
pub(super) fn team_roster(config: &CrewConfig) -> String {
    let lead = config.orchestrator.as_deref();
    let lines: Vec<_> = config
        .roles
        .iter()
        .filter(|r| Some(r.id.as_str()) != lead)
        .map(|r| {
            let required = if r.required { " (required)" } else { "" };
            format!(
                "- {} {}{required}: {}",
                r.id,
                r.name,
                summary(&r.instructions)
            )
        })
        .collect();
    if lines.is_empty() {
        return "Team roster: no roles besides you. Do the coordination yourself.".into();
    }
    format!(
        "Team roster. Call a role with team_call by its id or name; give the result you need and the relevant paths or references.\n{}",
        lines.join("\n")
    )
}

/// Saved roles an Auto Lead can propose, with the models new roles may use.
pub(super) fn library_roster(library: &[RoleRevision]) -> String {
    let lines: Vec<_> = library
        .iter()
        .filter(|r| !is_lead_name(&r.definition.name))
        .filter_map(|r| {
            let model = r.definition.model.as_ref()?;
            let effort = r.definition.effort.as_ref()?;
            Some(format!(
                "- role_id={} {} ({}, {}): {}",
                r.reference.id,
                r.definition.name,
                model.model,
                effort_name(effort),
                summary(&r.definition.instructions)
            ))
        })
        .collect();
    format!(
        "Role library. This task has no team yet: read what you need, then propose one with team_propose and end your turn. team_call works after the user approves the team.\n{}",
        lines.join("\n")
    )
}

pub(super) const REJECTED: &str = "The user did not approve the proposed team. Their reply follows. Revise the team and call team_propose again.";

/// The user's approved team, as edited in the proposal sheet.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TeamApproval {
    pub roles: Vec<ApprovedRole>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApprovedRole {
    /// Index into the proposal, or None for a library role the user added.
    #[serde(default)]
    pub proposed: Option<usize>,
    #[serde(default)]
    pub role: Option<RoleRef>,
    pub model: ModelId,
    pub effort: Effort,
}

fn library(db: &Connection) -> Result<Vec<RoleRevision>> {
    db.prepare("SELECT r.data FROM roles a JOIN role_revisions r ON r.role_id=a.id AND r.revision=a.revision WHERE a.deleted=0 ORDER BY a.id")?
        .query_map([], |r| r.get::<_, String>(0))?
        .map(|r| store::decode(r?))
        .collect()
}

// A new role whose name a saved role already uses gets the next free number.
fn free_name(library: &[RoleRevision], wanted: &str) -> String {
    let taken = |name: &str| {
        library
            .iter()
            .any(|r| r.definition.name.eq_ignore_ascii_case(name))
    };
    if !taken(wanted) {
        return wanted.to_owned();
    }
    (2..)
        .map(|n| format!("{wanted} {n}"))
        .find(|name| !taken(name))
        .expect("an unused number exists")
}

impl Store {
    /// Fix the approved team as the task's team copy and save new roles to the
    /// library, in one transaction, only at the idle proposal boundary.
    pub fn approve_team(
        &mut self,
        task_id: i64,
        revision: i64,
        approval: &TeamApproval,
        catalog: &[ModelCapabilities],
    ) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let task = writable(&tx, task_id)?;
        let flow = read(&tx, task_id)?.context("Task has no workflow")?;
        ensure!(
            flow.revision == revision,
            "The proposal changed. Review it again."
        );
        ensure!(
            flow.active.is_none() && matches!(flow.action, Action::Ask { .. }),
            "Lead is not waiting for a team approval"
        );
        ensure!(
            crate::messages::pending(&tx, task_id)? == 0,
            "Lead has a newer message to read first"
        );
        let auto = flow
            .auto_team
            .as_ref()
            .context("This task's team is fixed")?;
        ensure!(auto.pending(), "The team is already approved");
        let proposal = auto
            .proposal
            .clone()
            .context("Lead has not proposed a team yet")?;
        ensure!(!approval.roles.is_empty(), "Keep at least one role");
        let reference = task.crew.context("The task has no team")?;
        let mut config = crate::crews::revision(&tx, reference)?.config;
        ensure!(
            config.composition == CompositionKind::Auto,
            "This task's team is fixed"
        );
        let mut saved = library(&tx)?;
        let mut seen = HashSet::new();
        let mut names = Vec::new();
        let mut created = Vec::new();
        for item in &approval.roles {
            let proposed = match item.proposed {
                Some(index) => Some(
                    proposal
                        .roles
                        .get(index)
                        .context("The proposal changed. Review it again.")?,
                ),
                None => None,
            };
            let role = match (proposed, item.role) {
                (Some(&ProposedRole { role: Some(r), .. }), None) | (None, Some(r)) => {
                    current(&tx, r.id)?
                }
                (Some(new @ ProposedRole { role: None, .. }), None) => {
                    let name = free_name(&saved, &new.name);
                    let role = create_role_in(
                        &tx,
                        RoleDefinition {
                            requires_computer_use: false,
                            fresh_session: false,
                            symbol: new.symbol,
                            model: Some(item.model.clone()),
                            effort: Some(item.effort.clone()),
                            speed: Default::default(),
                            name,
                            instructions: new.instructions.clone(),
                            functions: vec![],
                        },
                        catalog,
                    )?;
                    created.push(role.reference);
                    saved.push(role.clone());
                    role
                }
                _ => bail!("Choose a proposed role or a saved role"),
            };
            ensure!(
                !is_lead_name(&role.definition.name),
                "The Lead is already on the team"
            );
            ensure!(
                seen.insert(role.reference.id),
                "{} is on the team twice",
                role.definition.name
            );
            let execution = model_execution(
                &item.model,
                &ExecutionPreferences {
                    speed: role.definition.speed,
                    model: Preference::Fixed(item.model.clone()),
                    effort: Preference::Fixed(item.effort.clone()),
                },
                catalog,
            )?;
            names.push(role.definition.name.clone());
            add_member(&mut config, role, execution, false);
        }
        crate::roles::require_lead(&config)?;
        // The approved roles are the next revision of the task's own team, so
        // trash cleanup still finds every revision.
        let crew = crate::crews::write_revision(&tx, reference, config)?;
        crate::crews::attach(&tx, task_id, crew.reference)?;
        let answer = format!("Approved team: {}", names.join(", "));
        crate::messages::insert(
            &tx,
            task_id,
            &format!("team-approval-{revision}"),
            &answer,
            Some(revision),
        )?;
        let mut next: Workflow = flow.clone();
        next.crew = crew.reference;
        if let Some(auto) = next.auto_team.as_mut() {
            auto.approved = true;
        }
        update(&tx, &mut next)?;
        store::audit(
            &tx,
            task_id,
            None,
            "team_approved",
            &json!({"team": crew.reference, "roles": names, "created": created}),
        )?;
        tx.commit()?;
        Ok(())
    }
}
