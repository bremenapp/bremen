//! A task's team proposals: Auto's Lead proposes the whole team, and any
//! team's Lead may later propose roles its team lacks. The user approves,
//! edits or rejects each proposal. Code checks the shape and the saved state;
//! which roles fit the task is the Lead's judgment.
use super::storage::{read, update, writable};
use super::Action;
use crate::roles::{add_member, create_role_in, current, model_execution};
use crate::store::{self, Store};
use crate::{
    CrewConfig, Effort, ExecutionPreferences, ModelCapabilities, ModelId, Preference,
    RoleDefinition, RoleOverride, RoleRef, RoleRevision, RoleRun, RoleSymbol, TaskState,
};
use anyhow::{bail, ensure, Context, Result};
use rusqlite::TransactionBehavior;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::HashSet;

/// The question an Auto proposal answers; a reply to it is a rejection.
pub const QUESTION: &str = "Team for this task";
/// Receipt prefix of the message an approval leaves for the Lead; any other
/// reply to an open proposal rejects it.
pub(super) const APPROVAL_RECEIPT: &str = "team-approval-";

/// Whether a message is the receipt an approval saved. The approval already
/// changed the task's team; the receipt only tells the Lead, so the user
/// cannot edit it or take it back.
pub(crate) fn is_approval_receipt(client_id: &str) -> bool {
    client_id.starts_with(APPROVAL_RECEIPT)
}
/// The question a proposal to add roles answers once the team is set.
pub const ADD_QUESTION: &str = "Add to this team";
// Product decision: a proposal names at most nine roles, the size of the
// default library, so the sheet stays one screen tall.
pub(crate) const MOST_PROPOSED_ROLES: usize = 9;
// Product decision: role summaries in the Lead's input keep the 320-character
// cut the per-role tool descriptions used.
const SUMMARY_CHARS: usize = 320;

/// Saved on an Auto task's workflow. `approved` turns true exactly once; the
/// open proposal itself is the question's payload, `Workflow::team_proposal`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutoTeam {
    pub approved: bool,
    /// The user replied to the last proposal instead of approving it.
    #[serde(default)]
    pub rejected: bool,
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
    /// What the role does, in one line: a saved role's own, or the Lead's for
    /// a new role. None in proposals saved before roles had one.
    #[serde(default)]
    pub description: Option<String>,
    pub instructions: String,
    pub symbol: RoleSymbol,
    /// The model the card starts from: a saved role's own, or the connected
    /// model the Lead gave the role; None leaves the choice to the user.
    pub model: Option<ModelId>,
    pub effort: Option<Effort>,
    pub reason: String,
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
    /// A saved role by name, as the Lead's roster lists it.
    role: Option<String>,
    /// A saved role by id; Leads that saw ids before the roster named roles.
    role_id: Option<i64>,
    name: Option<String>,
    description: Option<String>,
    instructions: Option<String>,
    symbol: Option<RoleSymbol>,
    model: Option<String>,
    effort: Option<String>,
    reason: String,
}

impl Propose {
    /// `team` is the task's current team: the Lead alone before Auto's
    /// approval, so the checks against it only matter for additions.
    pub fn proposal(
        self,
        library: &[RoleRevision],
        team: &CrewConfig,
        catalog: &[ModelCapabilities],
    ) -> Result<TeamProposal> {
        ensure!(
            (1..=MOST_PROPOSED_ROLES).contains(&self.roles.len()),
            "Propose one to {MOST_PROPOSED_ROLES} roles besides the Lead"
        );
        let mut seen: HashSet<String> = team
            .roles
            .iter()
            .map(|r| crate::crews::role_name_key(&r.name))
            .collect();
        let mut roles = Vec::new();
        let mut asked = Vec::new();
        for item in self.roles {
            asked.push(item.symbol);
            ensure!(
                !item.reason.trim().is_empty(),
                "Give each role a one-line reason"
            );
            let reason = squash(&item.reason);
            // A blank model or effort counts as none given.
            let given = |value: Option<String>| {
                value.map(|v| v.trim().to_owned()).filter(|v| !v.is_empty())
            };
            let (model, effort) = (given(item.model), given(item.effort));
            let saved = match (item.role.as_deref().map(str::trim), item.role_id) {
                (Some(_), Some(_)) => bail!("Give role or role_id, not both"),
                (Some(wanted), None) => {
                    let mut named = library.iter().filter(|r| {
                        r.definition.name != "Lead"
                            && crate::crews::same_role_name(&r.definition.name, wanted)
                    });
                    let role = named
                        .next()
                        .filter(|_| named.next().is_none())
                        .with_context(|| format!("No single saved role is named {wanted:?}"))?;
                    Some(role)
                }
                (None, Some(id)) => Some(
                    library
                        .iter()
                        .find(|r| r.reference.id == id)
                        .with_context(|| format!("No saved role has role_id {id}"))?,
                ),
                (None, None) => None,
            };
            let role = if let Some(role) = saved {
                ensure!(
                    item.name.is_none()
                        && item.description.is_none()
                        && item.instructions.is_none()
                        && item.symbol.is_none(),
                    "Give role for a saved role, or name and instructions for a new one"
                );
                let (model, effort) = card_run(
                    &role.definition.name,
                    Some(&role.definition),
                    model,
                    effort,
                    catalog,
                )?;
                ProposedRole {
                    role: Some(role.reference),
                    name: role.definition.name.clone(),
                    description: role.definition.description.clone(),
                    instructions: role.definition.instructions.clone(),
                    symbol: role.definition.symbol,
                    model,
                    effort,
                    reason,
                }
            } else {
                let name = item.name.unwrap_or_default().trim().to_owned();
                let instructions = item.instructions.unwrap_or_default().trim().to_owned();
                ensure!(
                    !name.is_empty() && !instructions.is_empty(),
                    "A new role needs a name and instructions"
                );
                let (model, effort) = card_run(&name, None, model, effort, catalog)?;
                ProposedRole {
                    role: None,
                    name,
                    // One line within the library's limit; a blank one is none.
                    description: given(item.description).map(|text| {
                        squash(&text)
                            .chars()
                            .take(crate::roles::DESCRIPTION_CHARS)
                            .collect()
                    }),
                    instructions,
                    // Settled by mark_new_roles once the whole team is known.
                    symbol: RoleSymbol::default(),
                    model,
                    effort,
                    reason,
                }
            };
            ensure!(
                seen.insert(crate::crews::role_name_key(&role.name)),
                "{} is already on this team or proposed twice; propose only roles the team lacks",
                role.name
            );
            roles.push(role);
        }
        mark_new_roles(&mut roles, &asked, library, team)?;
        Ok(TeamProposal { roles })
    }
}

/// Product decision: a role Lead makes shows a mark no other role on its team
/// shows, and none a saved role shows while one is free, so the sheet and the
/// role list tell it apart. A refused mark goes back to Lead to pick again; a
/// role proposed without one takes the first free mark.
fn mark_new_roles(
    roles: &mut [ProposedRole],
    asked: &[Option<RoleSymbol>],
    library: &[RoleRevision],
    current: &CrewConfig,
) -> Result<()> {
    let mut team: HashSet<RoleSymbol> = std::iter::once(RoleSymbol::Compass)
        .chain(current.roles.iter().map(|r| r.symbol))
        .chain(roles.iter().filter(|r| r.role.is_some()).map(|r| r.symbol))
        .collect();
    let saved: HashSet<RoleSymbol> = library.iter().map(|r| r.definition.symbol).collect();
    for (role, asked) in roles.iter_mut().zip(asked) {
        if role.role.is_some() {
            continue;
        }
        let free: Vec<RoleSymbol> = RoleSymbol::ALL
            .into_iter()
            .filter(|s| !team.contains(s) && !saved.contains(s))
            .collect();
        role.symbol = match *asked {
            Some(symbol) => {
                ensure!(
                    !team.contains(&symbol) && (free.is_empty() || !saved.contains(&symbol)),
                    "Another role already shows the {} mark. Give {} one of: {}",
                    mark_name(symbol),
                    role.name,
                    free.iter()
                        .map(|s| mark_name(*s))
                        .collect::<Vec<_>>()
                        .join(", "),
                );
                symbol
            }
            None => free
                .first()
                .copied()
                .or_else(|| RoleSymbol::ALL.into_iter().find(|s| !team.contains(s)))
                .unwrap_or_default(),
        };
        team.insert(role.symbol);
    }
    Ok(())
}

fn mark_name(symbol: RoleSymbol) -> String {
    serde_json::to_value(symbol)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

impl TeamProposal {
    /// Saved as the Lead's last response so a new session can see it.
    pub(super) fn text(&self, question: &str) -> String {
        let lines = self.roles.iter().map(|r| {
            let new = if r.role.is_none() { " (new)" } else { "" };
            format!("- {}{new}: {}", r.name, r.reason)
        });
        std::iter::once(format!("{question}:"))
            .chain(lines)
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Each role's model and effort as the proposal card shows them, for the
    /// Lead's tool result, so it tells the user what the card shows.
    pub(super) fn settings(&self) -> String {
        let heading = "The proposal card shows these models and efforts; the user may change them before approving:";
        let lines = self.roles.iter().map(|r| {
            let new = if r.role.is_none() { " (new)" } else { "" };
            format!(
                "- {}{new}: {}",
                r.name,
                run_text(r.model.as_ref(), r.effort.as_ref())
            )
        });
        std::iter::once(heading.to_owned())
            .chain(lines)
            .collect::<Vec<_>>()
            .join("\n")
    }
}

pub(super) fn squash(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A role's instructions on one line, cut for the Lead's input.
pub(super) fn summary(text: &str) -> String {
    squash(text).chars().take(SUMMARY_CHARS).collect()
}

fn effort_name(effort: &Effort) -> &str {
    match effort {
        Effort::Level(level) => level,
        Effort::ModelDefined => "model-defined",
    }
}

/// A role's model and effort as the Lead reads them, or what is missing.
fn run_text(model: Option<&ModelId>, effort: Option<&Effort>) -> String {
    match (model, effort) {
        (Some(model), Some(effort)) => format!("{}, {}", model.model, effort_name(effort)),
        (Some(model), None) => format!("{}, no effort yet: the user picks one", model.model),
        (None, _) => "no model yet: the user picks one".into(),
    }
}

/// Product decision: the Lead may give any proposed role a connected model
/// and an effort it offers, as the user could on the proposal card. The card
/// starts from them and the user may still change them. An approval keeps a
/// saved role's own values and saves a new role on the approved ones. What
/// the card cannot hold is refused, so the Lead can tell the user in the same
/// turn. `saved` is None for a new role, which the approval saves with no
/// model, effort or speed of its own.
fn card_run(
    name: &str,
    saved: Option<&RoleDefinition>,
    model: Option<String>,
    effort: Option<String>,
    catalog: &[ModelCapabilities],
) -> Result<(Option<ModelId>, Option<Effort>)> {
    let own_model = saved.and_then(|r| r.model.as_ref());
    let own_effort = saved.and_then(|r| r.effort.as_ref());
    let speed = saved.map(|r| r.speed).unwrap_or_default();
    if model.is_none() && effort.is_none() {
        return Ok((own_model.cloned(), own_effort.cloned()));
    }
    let chosen = match model {
        Some(wanted) => connected_model(catalog, &wanted, own_model)?,
        None => own_model.cloned().with_context(|| {
            format!("{name} has no model yet. Give a model with the effort, or omit effort and the user picks both on the proposal card.")
        })?,
    };
    let capability = catalog
        .iter()
        .find(|c| c.model == chosen)
        .with_context(|| {
            format!(
                "{name}'s saved model {} is not connected. Give a connected model, or omit effort and the user picks one on the proposal card.",
                chosen.model
            )
        })?;
    ensure!(
        capability.validate_speed(speed).is_ok(),
        "{} does not offer the speed {name} runs at. Omit model, and tell the user they can pick another model on the proposal card.",
        chosen.model
    );
    let effort = match effort {
        Some(level) => Some(offered_effort(capability, level)?),
        None if own_model == Some(&chosen) => own_effort.cloned(),
        // As the card's effortForModel keeps when the user picks this model.
        None => capability.default_effort.clone().or_else(|| {
            own_effort
                .cloned()
                .filter(|level| crate::recommendations::supported(capability, level))
        }),
    };
    // The approval's own check, so a card the Lead fills can be approved.
    if let Some(effort) = &effort {
        model_execution(
            &chosen,
            &ExecutionPreferences {
                speed,
                model: Preference::Fixed(chosen.clone()),
                effort: Preference::Fixed(effort.clone()),
            },
            catalog,
        )
        .map_err(|error| {
            anyhow::anyhow!(
                "{name} cannot run on {}, {}: {error:#}. Omit model and effort, and tell the user.",
                chosen.model,
                effort_name(effort)
            )
        })?;
    }
    Ok((Some(chosen), effort))
}

/// A connected model by name, as the proposal card offers it. When several
/// accounts offer the name, the one the role already runs on wins; with none
/// of its own, the Lead leaves the pick to the user.
fn connected_model(
    catalog: &[ModelCapabilities],
    wanted: &str,
    own: Option<&ModelId>,
) -> Result<ModelId> {
    let mut offered: Vec<&ModelId> = Vec::new();
    for model in catalog.iter().map(|c| &c.model) {
        if model.model == wanted && !offered.contains(&model) {
            offered.push(model);
        }
    }
    let same_account =
        |m: &&ModelId| own.is_some_and(|o| o.provider == m.provider && o.account == m.account);
    if let Some(model) = offered.iter().copied().find(same_account) {
        return Ok(model.clone());
    }
    match offered.as_slice() {
        [model] => Ok((*model).clone()),
        [] => bail!(
            "{wanted} is not a model the connected accounts offer. Give one of: {}; or omit model.",
            model_names(catalog.iter().map(|c| &c.model))
        ),
        _ => bail!(
            "More than one connected account offers {wanted}. Omit model, and tell the user to pick the account on the proposal card."
        ),
    }
}

/// Model names once each, sorted, for a refusal the Lead reads.
fn model_names<'a>(models: impl Iterator<Item = &'a ModelId>) -> String {
    let mut names: Vec<_> = models.map(|m| m.model.as_str()).collect();
    names.sort_unstable();
    names.dedup();
    names.join(", ")
}

fn offered_effort(capability: &ModelCapabilities, level: String) -> Result<Effort> {
    let model = &capability.model;
    let offered = capability.offered_efforts();
    ensure!(
        !offered.is_empty(),
        "{} has no effort setting; omit effort",
        model.model
    );
    ensure!(
        offered.contains(&level.as_str()),
        "{} offers effort {}; give one of them or omit effort",
        model.model,
        offered.join(", ")
    );
    Ok(Effort::Level(level))
}

/// The task's callable roles, given to the Lead whenever the team changes.
/// Roles go by name, so the Lead has no id to repeat to the user; an id
/// follows only a name two members share. Each role's model and effort are
/// the ones its calls run on, including the user's choices at approval.
pub(super) fn team_roster(config: &CrewConfig) -> String {
    let shared = |name: &str| {
        config
            .callable_roles()
            .filter(|r| crate::crews::same_role_name(&r.name, name))
            .count()
            > 1
    };
    let lines: Vec<_> = config
        .callable_roles()
        .map(|r| {
            let required = if r.required { " (required)" } else { "" };
            let id = if shared(&r.name) {
                format!(" [{}]", r.id)
            } else {
                String::new()
            };
            // A role without a settled model and effort fails when called; say so.
            let run = config.chosen_execution(&r.id, None).map_or_else(
                |_| " (model or effort not set)".to_owned(),
                |(model, effort)| format!(" ({})", run_text(Some(&model), Some(&effort))),
            );
            format!(
                "- {}{id}{run}{required}: {}",
                r.name,
                summary(&r.instructions)
            )
        })
        .collect();
    if lines.is_empty() {
        return "Team roster: no roles besides you. Do the coordination yourself.".into();
    }
    format!(
        "Team roster. Call a role with team_call by its name; give the result you need and the relevant paths or references.\n{}",
        lines.join("\n")
    )
}

/// Saved roles the team lacks, by name only: the Lead proposes one
/// rarely, and summaries would cost every new session up to 1 KB more.
pub(super) fn addable_roster(library: &[RoleRevision], team: &CrewConfig) -> Option<String> {
    let on_team = team.saved_role_ids();
    let names: Vec<_> = library
        .iter()
        .filter(|r| r.definition.name != "Lead" && !on_team.contains(&r.reference.id))
        .map(|r| r.definition.name.clone())
        .collect();
    (!names.is_empty()).then(|| {
        format!(
            "Saved roles not on the team; if the work needs one, propose it with team_propose: {}",
            names.join(", ")
        )
    })
}

/// Product decision: work is checked by a model other than the one that made
/// it. The Lead proposes different models for the writing and the reviewing
/// role; the user may make them the same, and nothing blocks that.
const CHECK_ON_ANOTHER_MODEL: &str = "Give the role that makes the changes and the role that reviews them different models, so another model checks the work; with one platform connected, use two of its models.";

/// Connected models by platform, each named once, in catalog order.
fn connected_models(catalog: &[ModelCapabilities]) -> String {
    let mut platforms: Vec<(&str, Vec<&str>)> = Vec::new();
    for model in catalog.iter().map(|c| &c.model) {
        let at = match platforms.iter().position(|(p, _)| *p == model.provider) {
            Some(at) => at,
            None => {
                platforms.push((&model.provider, Vec::new()));
                platforms.len() - 1
            }
        };
        let names = &mut platforms[at].1;
        if !names.contains(&model.model.as_str()) {
            names.push(&model.model);
        }
    }
    let platforms: Vec<_> = platforms
        .iter()
        .map(|(platform, names)| format!("{} ({platform})", names.join(", ")))
        .collect();
    format!("Connected models: {}.", platforms.join("; "))
}

/// Saved roles an Auto Lead can propose, with the model and effort each runs
/// on, and the connected models it can give them.
pub(super) fn library_roster(library: &[RoleRevision], catalog: &[ModelCapabilities]) -> String {
    let lines: Vec<_> = library
        .iter()
        .filter(|r| r.definition.name != "Lead")
        .filter_map(|r| {
            let model = r.definition.model.as_ref()?;
            let effort = r.definition.effort.as_ref()?;
            Some(format!(
                "- {} ({}, {}): {}",
                r.definition.name,
                model.model,
                effort_name(effort),
                summary(&r.definition.instructions)
            ))
        })
        .collect();
    format!(
        "Role library. This task has no team yet: read what you need, then propose one with team_propose and end your turn. team_call works after the user approves the team.\n{}\n{}\n{CHECK_ON_ANOTHER_MODEL}",
        lines.join("\n"),
        connected_models(catalog)
    )
}

pub(super) const REJECTED: &str = "The user did not approve the proposed team. Their reply follows. Revise the team and call team_propose again.";

/// The user's approved team, as edited in the proposal sheet.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TeamApproval {
    pub roles: Vec<ApprovedRole>,
    /// When the work is done, roles may push the branch and open a PR
    /// without asking. Read only when Auto's first team is approved.
    #[serde(default)]
    pub allow_push: bool,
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

// A new role whose name a saved role already uses gets the next free number.
fn free_name(library: &[RoleRevision], wanted: &str) -> String {
    let taken = |name: &str| {
        library
            .iter()
            .any(|r| crate::crews::same_role_name(&r.definition.name, name))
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
    /// Fix the approved team, or the approved additions, as the task's team
    /// copy and save new roles to the library, in one transaction, only at the
    /// proposal boundary: the Lead waits, alone or while its roles still work.
    /// Those roles keep the team revision they started under. A saved team is
    /// never changed: its first addition makes the task a private copy.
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
        let task = store::task(&tx, task_id)?;
        let roles_working = store::roles_only(&tx, &task)?;
        if !roles_working {
            // A Lead or direct turn runs, or a role is being stopped.
            ensure!(
                !matches!(task.state, TaskState::Running | TaskState::Stopping),
                "Approve the team once the running turn ends"
            );
            writable(&tx, task_id)?;
        }
        let mut flow = read(&tx, task_id)?.context("Task has no workflow")?;
        ensure!(
            super::question_seen(
                flow.asked.as_ref().map(|a| a.revision),
                flow.revision,
                revision
            ),
            "The proposal changed. Review it again."
        );
        let adding = !flow.awaiting_team();
        ensure!(
            (flow.active.is_none() || (roles_working && adding))
                && matches!(flow.action, Action::Ask { .. }),
            "Lead is not waiting for a team approval"
        );
        ensure!(
            crate::messages::pending(&tx, task_id)? == 0,
            "Lead has a newer message to read first"
        );
        let proposal = flow
            .team_proposal
            .as_ref()
            .context("Lead has not proposed a team yet")?;
        ensure!(!approval.roles.is_empty(), "Keep at least one role");
        let reference = task.crew.context("The task has no team")?;
        let mut config = crate::crews::revision(&tx, reference)?.config;
        // Read only when a new role needs a free name.
        let mut saved: Option<Vec<RoleRevision>> = None;
        let mut seen = config.saved_role_ids();
        let mut names = Vec::new();
        let mut created = Vec::new();
        for item in &approval.roles {
            let proposed = item
                .proposed
                .map(|index| {
                    proposal
                        .roles
                        .get(index)
                        .context("The proposal changed. Review it again.")
                })
                .transpose()?;
            let role = match (proposed, item.role) {
                (Some(&ProposedRole { role: Some(r), .. }), None) | (None, Some(r)) => {
                    current(&tx, r.id)?
                }
                (Some(new @ ProposedRole { role: None, .. }), None) => {
                    let library = match &mut saved {
                        Some(library) => library,
                        None => saved.insert(crate::roles::library(&tx)?),
                    };
                    let role = create_role_in(
                        &tx,
                        RoleDefinition {
                            requires_computer_use: false,
                            fresh_session: false,
                            symbol: new.symbol,
                            model: Some(item.model.clone()),
                            effort: Some(item.effort.clone()),
                            speed: Default::default(),
                            name: free_name(library, &new.name),
                            description: new.description.clone(),
                            instructions: new.instructions.clone(),
                            functions: vec![],
                        },
                        catalog,
                    )?;
                    created.push(role.reference);
                    library.push(role.clone());
                    role
                }
                _ => bail!("Choose a proposed role or a saved role"),
            };
            ensure!(
                role.definition.name != "Lead",
                "The Lead is already on the team"
            );
            ensure!(
                seen.insert(role.reference.id),
                "{} is already on the team",
                role.definition.name
            );
            model_execution(
                &item.model,
                &ExecutionPreferences {
                    speed: role.definition.speed,
                    model: Preference::Fixed(item.model.clone()),
                    effort: Preference::Fixed(item.effort.clone()),
                },
                catalog,
            )?;
            names.push(role.definition.name.clone());
            // A model or effort other than the role's stays the team's own,
            // so Save as Team keeps it.
            let custom = RoleOverride {
                run: Some(RoleRun {
                    model: item.model.clone(),
                    effort: item.effort.clone(),
                }),
                ..RoleOverride::default()
            }
            .relative_to(&role.definition);
            add_member(&mut config, role, custom, false);
        }
        crate::roles::require_lead(&config)?;
        // The approved roles are the next revision of the task's own team, so
        // trash cleanup still finds every revision. A saved team's first
        // addition starts the task's own copy instead.
        let crew = if config.is_shared_saved() {
            config.origin = Some(reference.id);
            crate::crews::insert_private(&tx, config)?
        } else {
            crate::crews::write_revision(&tx, reference, config)?
        };
        crate::crews::attach(&tx, task_id, crew.reference)?;
        if approval.allow_push && !adding {
            crate::push_permission::allow(&tx, task_id)?;
        }
        let (label, event) = if adding {
            ("Added to the team", "team_roles_added")
        } else {
            ("Approved team", "team_approved")
        };
        let answer = format!("{label}: {}", names.join(", "));
        crate::messages::insert(
            &tx,
            task_id,
            &format!("{APPROVAL_RECEIPT}{revision}"),
            &answer,
            Some(revision),
            None,
            false,
        )?;
        // The worker running the roles owns the saved workflow. It takes the
        // new team when it applies this approval's message, which starts the
        // Lead's next turn; until then the open proposal accounts for the gap.
        if !roles_working {
            flow.crew = crew.reference;
            if !adding {
                flow.auto_team = Some(AutoTeam {
                    approved: true,
                    rejected: false,
                });
            }
            update(&tx, &mut flow)?;
        }
        store::audit(
            &tx,
            task_id,
            None,
            event,
            &json!({"team": crew.reference, "roles": names, "created": created}),
        )?;
        tx.commit()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::Propose;
    use crate::roles::RoleSymbol;
    use crate::store::Store;
    use crate::{Effort, EffortSupport, ModelCapabilities, ModelId, Preference};
    use serde_json::json;

    fn library() -> (
        tempfile::TempDir,
        Vec<crate::RoleRevision>,
        crate::CrewConfig,
    ) {
        let root = tempfile::tempdir().expect("a test directory");
        let mut store = Store::open(&root.path().join("tasks.sqlite")).expect("a store");
        let roles = store.roles().expect("the role library");
        // A team without every role, as the user saves one.
        let mut team = store.default_crew().expect("a default team").config;
        team.roles
            .retain(|r| !["quick", "research"].contains(&r.id.as_str()));
        (root, roles, team)
    }

    // Auto's team before approval: the Lead alone.
    fn lead_alone(mut team: crate::CrewConfig) -> crate::CrewConfig {
        let lead = team.orchestrator.clone();
        team.roles.retain(|r| Some(&r.id) == lead.as_ref());
        team
    }

    fn id(roles: &[crate::RoleRevision], name: &str) -> i64 {
        roles
            .iter()
            .find(|r| r.definition.name == name)
            .expect("a default role")
            .reference
            .id
    }

    fn propose(value: serde_json::Value) -> Propose {
        serde_json::from_value(value).expect("a proposal")
    }

    fn model(name: &str) -> ModelId {
        ModelId {
            provider: "claude".into(),
            account: "test".into(),
            product: "claude-code".into(),
            model: name.into(),
        }
    }

    fn capability(model: ModelId, levels: &[&str]) -> ModelCapabilities {
        ModelCapabilities {
            model,
            effort: EffortSupport::Levels(levels.iter().map(|l| (*l).to_owned()).collect()),
            default_effort: None,
            unavailable_efforts: vec![],
            speeds: vec![],
            unavailable_speeds: vec![],
        }
    }

    // Coding runs on Opus at high and Design on Haiku at low; no role runs
    // on Sonnet. The catalog lists the efforts each model supports.
    fn with_models(roles: &mut [crate::RoleRevision]) -> Vec<ModelCapabilities> {
        for role in roles.iter_mut() {
            let (name, effort) = match role.definition.name.as_str() {
                "Coding" => ("claude-opus-5-5", "high"),
                "Design" => ("claude-haiku-5-5", "low"),
                _ => continue,
            };
            role.definition.model = Some(model(name));
            role.definition.effort = Some(Effort::Level(effort.into()));
        }
        [
            ("claude-opus-5-5", &["low", "medium", "high"][..]),
            ("claude-haiku-5-5", &["low", "medium"][..]),
            ("claude-sonnet-5-5", &["low", "medium", "high", "max"][..]),
        ]
        .into_iter()
        .map(|(name, levels)| capability(model(name), levels))
        .collect()
    }

    #[test]
    fn the_auto_lead_learns_the_connected_models_and_to_check_work_on_another() {
        let (_root, mut roles, _) = library();
        let mut catalog = with_models(&mut roles);
        // Two accounts offering one model list it once.
        let mut other = model("claude-opus-5-5");
        other.account = "work".into();
        catalog.push(capability(other, &["high"]));
        let roster = super::library_roster(&roles, &catalog);
        assert!(roster.contains(
            "Connected models: claude-opus-5-5, claude-haiku-5-5, claude-sonnet-5-5 (claude)."
        ));
        assert!(roster.contains("different models"));
        assert!(roster.contains("- Coding (claude-opus-5-5, high)"));
    }

    fn propose_saved(
        roles: &[crate::RoleRevision],
        team: &crate::CrewConfig,
        catalog: &[ModelCapabilities],
        name: &str,
        run: serde_json::Value,
    ) -> anyhow::Result<super::TeamProposal> {
        let mut role = json!({"role": name, "reason": "Builds it"});
        role.as_object_mut()
            .expect("an object")
            .extend(run.as_object().expect("an object").clone());
        propose(json!({"roles": [role]})).proposal(roles, team, catalog)
    }

    #[test]
    fn the_card_starts_a_saved_role_on_the_model_and_effort_the_lead_gave() {
        let (_root, mut roles, team) = library();
        let catalog = with_models(&mut roles);
        let team = lead_alone(team);
        let card = |run: serde_json::Value| {
            let proposal =
                propose_saved(&roles, &team, &catalog, "Coding", run).expect("a card value");
            let role = &proposal.roles[0];
            (
                role.model.as_ref().map(|m| m.model.clone()),
                role.effort.clone(),
                proposal.settings(),
            )
        };
        let level = |l: &str| Some(Effort::Level(l.into()));
        // No saved role runs on Sonnet; the card still starts there.
        let (model, effort, settings) =
            card(json!({"model": "claude-sonnet-5-5", "effort": "low"}));
        assert_eq!(
            (model.as_deref(), effort),
            (Some("claude-sonnet-5-5"), level("low"))
        );
        assert!(
            settings.contains("- Coding: claude-sonnet-5-5, low"),
            "{settings}"
        );
        // An effort alone keeps the saved model.
        let (model, effort, _) = card(json!({"effort": "low"}));
        assert_eq!(
            (model.as_deref(), effort),
            (Some("claude-opus-5-5"), level("low"))
        );
        // A model alone takes the effort the card would on that pick: the
        // saved one when the model offers it, else none yet.
        let (model, effort, _) = card(json!({"model": "claude-sonnet-5-5"}));
        assert_eq!(
            (model.as_deref(), effort),
            (Some("claude-sonnet-5-5"), level("high"))
        );
        let (model, effort, settings) = card(json!({"model": "claude-haiku-5-5"}));
        assert_eq!((model.as_deref(), effort), (Some("claude-haiku-5-5"), None));
        assert!(
            settings.contains("- Coding: claude-haiku-5-5, no effort yet"),
            "{settings}"
        );
        let (model, effort, _) = card(json!({}));
        assert_eq!(
            (model.as_deref(), effort),
            (Some("claude-opus-5-5"), level("high"))
        );
    }

    #[test]
    fn a_saved_role_refuses_what_the_card_cannot_hold() {
        let (_root, mut roles, team) = library();
        let team = lead_alone(team);
        let mut catalog = with_models(&mut roles);
        for role in roles.iter_mut() {
            match role.definition.name.as_str() {
                "Review" => {
                    role.definition.model = None;
                    role.definition.effort = None;
                }
                "Research" => role.definition.speed = crate::Speed::Fast,
                _ => {}
            }
        }
        let refused = |catalog: &[ModelCapabilities], name: &str, run: serde_json::Value| {
            propose_saved(&roles, &team, catalog, name, run)
                .expect_err("the card cannot hold it")
                .to_string()
        };
        let text = refused(&catalog, "Coding", json!({"model": "gpt-unknown"}));
        assert!(text.contains("claude-sonnet-5-5"), "{text}");
        let text = refused(
            &catalog,
            "Coding",
            json!({"model": "claude-haiku-5-5", "effort": "high"}),
        );
        assert!(text.contains("low, medium"), "{text}");
        let text = refused(&catalog, "Review", json!({"effort": "low"}));
        assert!(text.starts_with("Review has no model yet"), "{text}");
        let text = refused(&catalog, "Research", json!({"model": "claude-sonnet-5-5"}));
        assert!(text.contains("speed"), "{text}");

        // Sonnet on a second account: Coding stays on its own account, and a
        // role with no account of its own leaves the pick to the user.
        let other = ModelId {
            account: "other".into(),
            ..model("claude-sonnet-5-5")
        };
        catalog.push(capability(other, &["low"]));
        let proposal = propose_saved(
            &roles,
            &team,
            &catalog,
            "Coding",
            json!({"model": "claude-sonnet-5-5"}),
        )
        .expect("the role's own account");
        assert_eq!(proposal.roles[0].model, Some(model("claude-sonnet-5-5")));
        let text = refused(
            &catalog,
            "Review",
            json!({"model": "claude-sonnet-5-5", "effort": "low"}),
        );
        assert!(text.contains("More than one connected account"), "{text}");
    }

    #[test]
    fn the_roster_reports_a_set_model_even_for_a_role_that_cannot_run() {
        let (_root, _roles, mut team) = library();
        let lead = team.orchestrator.clone();
        let member = team
            .roles
            .iter_mut()
            .find(|r| Some(&r.id) != lead.as_ref())
            .expect("a member besides the Lead");
        member.requires_computer_use = true;
        member.effort_requires_selection = false;
        member.execution.model = Some(Preference::Fixed(model("claude-opus-5-5")));
        member.execution.effort = Some(Preference::Fixed(Effort::Level("high".into())));
        let name = member.name.clone();
        let roster = super::team_roster(&team);
        let line = roster
            .lines()
            .find(|l| l.starts_with(&format!("- {name} ")))
            .expect("the member's line");
        assert!(line.contains("(claude-opus-5-5, high)"), "{line}");
    }

    #[test]
    fn a_new_role_takes_a_connected_model_and_an_effort_it_offers() {
        let (_root, mut roles, team) = library();
        let mut catalog = with_models(&mut roles);
        let team = lead_alone(team);
        let motion = |catalog: &[ModelCapabilities], extra: serde_json::Value| {
            let mut role =
                json!({"name": "Motion", "instructions": "Tune timing", "reason": "Owns timing"});
            role.as_object_mut()
                .expect("an object")
                .extend(extra.as_object().expect("an object").clone());
            propose(json!({"roles": [role]})).proposal(&roles, &team, catalog)
        };
        let error =
            motion(&catalog, json!({"model": "gpt-unknown"})).expect_err("not a connected model");
        assert!(error.to_string().contains("claude-sonnet-5-5"), "{error}");
        let error =
            motion(&catalog, json!({"effort": "low"})).expect_err("an effort needs a model");
        assert!(
            error.to_string().starts_with("Motion has no model"),
            "{error}"
        );
        let error = motion(
            &catalog,
            json!({"model": "claude-haiku-5-5", "effort": "high"}),
        )
        .expect_err("Haiku does not offer high");
        assert!(error.to_string().contains("low, medium"), "{error}");

        // No saved role runs on Sonnet; a new role still starts there.
        let chosen = motion(
            &catalog,
            json!({"model": "claude-sonnet-5-5", "effort": "max"}),
        )
        .expect("a connected model and an effort it offers");
        assert_eq!(chosen.roles[0].model, Some(model("claude-sonnet-5-5")));
        assert_eq!(chosen.roles[0].effort, Some(Effort::Level("max".into())));
        assert!(
            chosen
                .settings()
                .contains("- Motion (new): claude-sonnet-5-5, max"),
            "{}",
            chosen.settings()
        );
        let open = motion(&catalog, json!({})).expect("the user picks the model");
        assert_eq!(open.roles[0].model, None);
        assert!(
            open.settings().contains("Motion (new): no model"),
            "{}",
            open.settings()
        );

        // A new role has no account of its own: a model two accounts offer
        // is left to the user, as for a saved role without a model.
        let other = ModelId {
            account: "other".into(),
            ..model("claude-sonnet-5-5")
        };
        catalog.push(capability(other, &["low"]));
        let error = motion(&catalog, json!({"model": "claude-sonnet-5-5"}))
            .expect_err("two accounts offer Sonnet");
        assert!(
            error
                .to_string()
                .contains("More than one connected account"),
            "{error}"
        );
    }

    #[test]
    fn a_role_is_named_once() {
        let (_root, roles, team) = library();
        let team = lead_alone(team);
        let design = id(&roles, "Design");
        let error =
            propose(json!({"roles": [{"role": "Coding", "role_id": design, "reason": "Both"}]}))
                .proposal(&roles, &team, &[])
                .expect_err("role and role_id together");
        assert!(error.to_string().contains("role_id"), "{error}");
    }

    #[test]
    fn a_new_role_cannot_take_a_mark_another_role_shows() {
        let (_root, roles, team) = library();
        let team = lead_alone(team);
        let design = id(&roles, "Design");
        let taken = propose(json!({"roles": [
            {"role_id": design, "reason": "Builds the switcher"},
            {"name": "Localization", "instructions": "Write the Korean text", "symbol": "pen", "reason": "Owns the wording"},
        ]}));
        let error = taken
            .proposal(&roles, &team, &[])
            .expect_err("Design already shows the pen");
        assert!(error.to_string().contains("pen"), "{error}");

        let free = propose(json!({"roles": [
            {"role_id": design, "reason": "Builds the switcher"},
            {"name": "Localization", "instructions": "Write the Korean text", "symbol": "brush", "reason": "Owns the wording"},
        ]}));
        let proposal = free.proposal(&roles, &team, &[]).expect("brush is free");
        assert_eq!(proposal.roles[1].symbol, RoleSymbol::Brush);
    }

    #[test]
    fn a_new_role_without_a_mark_takes_the_first_free_one() {
        let (_root, roles, team) = library();
        let team = lead_alone(team);
        let proposal = propose(json!({"roles": [
            {"name": "Localization", "instructions": "Write the Korean text", "reason": "Owns the wording"},
            {"name": "Copy", "instructions": "Edit the English text", "reason": "Tightens the source text"},
        ]}))
        .proposal(&roles, &team, &[])
        .expect("marks are assigned");
        let used: Vec<RoleSymbol> = roles.iter().map(|r| r.definition.symbol).collect();
        let first = proposal.roles[0].symbol;
        let second = proposal.roles[1].symbol;
        assert!(!used.contains(&first) && !used.contains(&second));
        assert_ne!(first, second);
    }

    #[test]
    fn an_addition_names_only_roles_the_team_lacks() {
        let (_root, roles, team) = library();
        let on_team = team
            .roles
            .iter()
            .find(|r| Some(&r.id) != team.orchestrator.as_ref())
            .expect("a member besides the Lead");
        let member = on_team.definition.expect("a saved member").id;
        let missing = roles
            .iter()
            .find(|r| {
                r.definition.name != "Lead"
                    && team
                        .roles
                        .iter()
                        .all(|m| m.definition.map(|d| d.id) != Some(r.reference.id))
            })
            .expect("a saved role the team lacks");
        let error = propose(json!({"roles": [{"role_id": member, "reason": "Again"}]}))
            .proposal(&roles, &team, &[])
            .expect_err("the member is already on the team");
        assert!(
            error.to_string().contains("already on this team"),
            "{error}"
        );
        let error = propose(json!({"roles": [
            {"name": on_team.name.to_uppercase(), "instructions": "Do it", "reason": "Same name"},
        ]}))
        .proposal(&roles, &team, &[])
        .expect_err("a new role cannot reuse a member's name");
        assert!(
            error.to_string().contains("already on this team"),
            "{error}"
        );
        let proposal = propose(json!({"roles": [
            {"role_id": missing.reference.id, "reason": "The team lacks it"},
            {"name": "Localization", "instructions": "Write the Korean text", "reason": "Owns the wording"},
        ]}))
        .proposal(&roles, &team, &[])
        .expect("roles the team lacks");
        assert!(team
            .roles
            .iter()
            .all(|m| m.symbol != proposal.roles[1].symbol));
        let line = super::addable_roster(&roles, &team).expect("roles the team lacks");
        assert!(line.contains(&missing.definition.name));
        assert!(!line.contains(&on_team.name));
        assert!(!line.contains("role_id"));
        let by_name = propose(json!({"roles": [
            {"role": missing.definition.name.to_lowercase(), "reason": "The team lacks it"},
        ]}))
        .proposal(&roles, &team, &[])
        .expect("a saved role by name");
        assert_eq!(by_name.roles[0].role, Some(missing.reference));
    }
}
