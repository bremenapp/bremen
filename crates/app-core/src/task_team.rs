//! A task's team while it runs: a role's model and effort changed for this
//! task only, and moving the task to a saved team. Both reach the calls that
//! start afterwards; a call already working keeps what it started with.
//! A team switch drops the task-only model changes made before it, so the
//! new team's models apply, the Lead's included. Save team saves the team as
//! the task runs it, those changes included, as a new saved team, once: until
//! the task's team or its task-only models change again, the task is "saved
//! as" that team and saving again gives the same team.
//! The Team tab names where each role's model comes from: the role, the
//! saved team, or this task. After the Lead's account signs out, the roles
//! on it can go on with other models for this task in one step (E51).
use crate::{
    store, CrewRef, CrewRevision, CrewSelection, Effort, ExecutionPreferences, ExecutionSelection,
    ModelCapabilities, ModelId, Preference, Store, TaskModelChange,
};
use anyhow::{ensure, Context, Result};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};

const LIMIT_FIRST: &str = "Answer the usage limit question first; it can switch the model";

pub(crate) fn install(db: &Connection) -> Result<()> {
    // Task-only model changes up to this id belong to an earlier team.
    store::add_column_if_missing(
        db,
        "task_teams",
        "models_after",
        "INTEGER NOT NULL DEFAULT 0",
    )?;
    // The team a task's team was last saved as, with the task's team and its
    // latest task-only model change at that moment.
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS task_saved_teams(task_id INTEGER PRIMARY KEY REFERENCES tasks(id),
            team_id INTEGER NOT NULL,from_team INTEGER NOT NULL,from_revision INTEGER NOT NULL,
            models_upto INTEGER NOT NULL)",
    )?;
    Ok(())
}

/// The saved team a task's team was saved as.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct SavedTaskTeam {
    pub team_id: i64,
    /// The team's current name.
    pub name: String,
}

/// The saved team the task's team was saved as, while the task still runs
/// that team with no task-only model change since and the team is not deleted.
fn saved_team(db: &Connection, task_id: i64) -> Result<Option<CrewRef>> {
    let Some((team, from)) = db
        .query_row(
            "SELECT s.team_id,s.from_team,s.from_revision,s.models_upto,
                (SELECT coalesce(max(id),0) FROM task_model_changes WHERE task_id=s.task_id)
             FROM task_saved_teams s WHERE s.task_id=?1",
            [task_id],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    CrewRef {
                        id: r.get(1)?,
                        revision: r.get(2)?,
                    },
                    r.get::<_, i64>(3)? == r.get::<_, i64>(4)?,
                ))
            },
        )
        .optional()?
        .filter(|(_, _, same_models)| *same_models)
        .map(|(team, from, _)| (team, from))
    else {
        return Ok(None);
    };
    if store::task(db, task_id)?.crew != Some(from) {
        return Ok(None);
    }
    Ok(db
        .query_row(
            "SELECT revision FROM teams WHERE id=?1 AND deleted=0",
            [team],
            |r| r.get(0),
        )
        .optional()?
        .map(|revision| CrewRef { id: team, revision }))
}

/// The next call of each role, including incomplete configurations.
#[derive(Debug, serde::Serialize)]
pub struct TaskExecution {
    pub reference: CrewRef,
    pub name: Option<String>,
    pub changed: bool,
    pub saved_as: Option<SavedTaskTeam>,
    pub members: Vec<TaskMember>,
}

#[derive(Debug, serde::Serialize)]
pub struct TaskMember {
    pub id: String,
    pub name: String,
    pub symbol: crate::RoleSymbol,
    pub lead: bool,
    pub model: Option<ModelId>,
    pub effort: Option<Effort>,
    pub source: ModelSource,
}

/// Where the model a role runs in a task comes from, as the Team tab names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelSource {
    /// The role's own model in the role library.
    Role,
    /// The saved team's own model for the role.
    Team,
    /// Chosen for this task alone: changed in it, or given when its team was
    /// approved.
    Task,
}

impl Store {
    /// Run `role` on `model` and `effort` in this task from its next call.
    /// The team's saved settings stay as they are.
    pub fn set_task_role_model(
        &mut self,
        task_id: i64,
        role: &str,
        model: ModelId,
        effort: Effort,
        catalog: &[ModelCapabilities],
    ) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        ensure!(
            !crate::task_plan::is_chat(&tx, task_id)?,
            "Change this chat's model from the composer"
        );
        // The question answers the request it stopped; a new model would
        // leave no answer that matches it.
        ensure!(crate::limits::read(&tx, task_id)?.is_none(), LIMIT_FIRST);
        let crew = crate::limits::effective_execution(&tx, task_id)?;
        let (previous, _) = crew.config.configured_execution(role, None)?;
        let speed = crew.config.execution_preferences(role, None)?.speed;
        let selection = ExecutionSelection::resolve(
            ExecutionPreferences {
                model: Preference::Fixed(model.clone()),
                effort: Preference::Fixed(effort.clone()),
                speed,
            },
            &model,
            effort,
            "The user changed this role's model for this task".into(),
            catalog,
        )?;
        let change = TaskModelChange {
            function: None,
            speed,
            role: role.into(),
            previous,
            model,
            effort: selection.effort,
            at_ms: store::now()?,
            reason: selection.reason,
        };
        tx.execute(
            "INSERT INTO task_model_changes(task_id,role,data) VALUES(?1,?2,?3)",
            params![task_id, role, store::encode(&change)?],
        )?;
        store::audit(&tx, task_id, None, "task_role_model_changed", &change)?;
        tx.commit()?;
        Ok(())
    }

    /// Continue a stopped task whose account signed out on other models:
    /// each chosen role runs on its model for this task, the saved request
    /// the task goes on with included, and the sign-out no longer holds the
    /// task. The caller then resumes or runs it.
    pub fn continue_on_models(
        &mut self,
        task_id: i64,
        revision: i64,
        choices: &[crate::RoleModelChoice],
        catalog: &[ModelCapabilities],
    ) -> Result<()> {
        ensure!(!choices.is_empty(), "Choose a model to continue on");
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        ensure!(
            !crate::task_plan::is_chat(&tx, task_id)?,
            "Change this chat's model from the composer"
        );
        ensure!(crate::limits::read(&tx, task_id)?.is_none(), LIMIT_FIRST);
        let mut saved = crate::orchestration::storage::read_state(&tx, task_id)?
            .context("The task has no saved conversation")?;
        ensure!(
            saved.revision == revision && saved.active.is_none(),
            "The task changed. Reload it before continuing"
        );
        let crew = crate::limits::effective_execution(&tx, task_id)?;
        for choice in choices {
            let (previous, _) = crew.config.configured_execution(&choice.role, None)?;
            ensure!(
                choice.model != previous,
                "Choose another model for each role"
            );
            let speed = crew.config.execution_preferences(&choice.role, None)?.speed;
            let selection = ExecutionSelection::resolve(
                ExecutionPreferences {
                    model: Preference::Fixed(choice.model.clone()),
                    effort: Preference::Fixed(choice.effort.clone()),
                    speed,
                },
                &choice.model,
                choice.effort.clone(),
                "The user continued on another model after a sign-out".into(),
                catalog,
            )?;
            let change = TaskModelChange {
                function: None,
                speed,
                role: choice.role.clone(),
                previous,
                model: choice.model.clone(),
                effort: selection.effort,
                at_ms: store::now()?,
                reason: selection.reason,
            };
            crate::limits::save_model_change(&tx, task_id, &mut saved, &change)?;
        }
        crate::orchestration::storage::update(&tx, &mut saved)?;
        crate::lead_stop_reason::clear(&tx, task_id)?;
        tx.commit()?;
        Ok(())
    }

    /// Read the pinned team and task overrides once for both the Team tab and Save team.
    pub fn task_execution(&self, task_id: i64) -> Result<TaskExecution> {
        let crew = crate::limits::effective_execution(&self.db, task_id)?;
        let origin = match crew.config.origin {
            Some(id) => crate::crews::choose(&self.db, id)
                .and_then(|r| crate::crews::revision(&self.db, r))
                .ok(),
            None => None,
        };
        let shared = crew.config.is_shared_saved();
        let mut changed = false;
        let mut members = Vec::new();
        for role in &crew.config.roles {
            let source = if crew.config.runtime_models.contains_key(&role.id) {
                ModelSource::Task
            } else if role.custom.run.is_none() {
                ModelSource::Role
            } else if shared
                || origin.as_ref().is_some_and(|o| {
                    o.config
                        .role(&role.id)
                        .is_ok_and(|r| r.custom.run == role.custom.run)
                })
            {
                ModelSource::Team
            } else {
                ModelSource::Task
            };
            let team = crew.config.team_preferences(role);
            let selected = role.selected(crew.config.task_preferences(role, team.clone()));
            changed |= selected != role.selected(team);
            let (model, effort) = selected;
            members.push(TaskMember {
                id: role.id.clone(),
                name: role.name.clone(),
                symbol: role.symbol,
                lead: crew.config.orchestrator.as_ref() == Some(&role.id),
                model,
                effort,
                source,
            });
        }
        Ok(TaskExecution {
            reference: crew.reference,
            name: (crew.config.composition == crate::CompositionKind::Saved)
                .then_some(crew.config.name),
            changed,
            saved_as: self.task_saved_team(task_id)?,
            members,
        })
    }

    /// Save the task's team as a new saved team named `name`, with the models
    /// and effort changed in this task as the team's own. The team the task
    /// started from stays as it is.
    pub fn save_task_team(&mut self, task_id: i64, name: String) -> Result<CrewRevision> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(saved) = saved_team(&tx, task_id)? {
            return crate::crews::revision(&tx, saved);
        }
        let from = store::task(&tx, task_id)?
            .crew
            .context("The task has no team to save")?;
        let source = crate::limits::effective_execution(&tx, task_id)?.config;
        let crew = crate::crews::save_copy(&tx, &source, name)?;
        tx.execute(
            "INSERT INTO task_saved_teams(task_id,team_id,from_team,from_revision,models_upto)
             VALUES(?1,?2,?3,?4,(SELECT coalesce(max(id),0) FROM task_model_changes WHERE task_id=?1))
             ON CONFLICT(task_id) DO UPDATE SET team_id=excluded.team_id,from_team=excluded.from_team,
             from_revision=excluded.from_revision,models_upto=excluded.models_upto",
            params![task_id, crew.reference.id, from.id, from.revision],
        )?;
        tx.commit()?;
        Ok(crew)
    }

    /// The team this task's team was saved as, while the task's team has not
    /// changed since; Save team shows "Saved as" it instead.
    pub fn task_saved_team(&self, task_id: i64) -> Result<Option<SavedTaskTeam>> {
        saved_team(&self.db, task_id)?
            .map(|team| {
                Ok(SavedTaskTeam {
                    team_id: team.id,
                    name: crate::crews::revision(&self.db, team)?.config.name,
                })
            })
            .transpose()
    }

    /// Move the task to the saved team `crew`. While the task runs only the
    /// task's team changes; the Lead's next turn starts under the new team,
    /// and a working call of a role the new team lacks finishes. `idle` also
    /// seats the new team on the saved workflow now. A limit question or a
    /// team proposal belongs to the old team, so it goes, and the task waits
    /// for the user's next message to the Lead.
    pub(crate) fn switch_task_team(
        &mut self,
        task_id: i64,
        crew: CrewRef,
        idle: bool,
    ) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let task = store::task(&tx, task_id)?;
        ensure!(
            !crate::task_plan::is_chat(&tx, task_id)?,
            "Hand this chat to a team instead"
        );
        ensure!(task.crew != Some(crew), "This task already uses that team");
        let reference = crate::crews::select(&tx, &CrewSelection::Saved { crew })?;
        crate::crews::attach(&tx, task_id, reference)?;
        let config = crate::crews::revision(&tx, reference)?;
        crate::accounts::capture_labels(&tx, task_id, &config.config)?;
        tx.execute(
            "UPDATE task_teams SET models_after=(SELECT coalesce(max(id),0) FROM task_model_changes WHERE task_id=?1) WHERE task_id=?1",
            [task_id],
        )?;
        tx.execute("DELETE FROM task_limits WHERE task_id=?1", [task_id])?;
        if idle {
            let mut flow = crate::orchestration::storage::read_state(&tx, task_id)?
                .context("The task is not prepared")?;
            if flow.active.is_none() {
                let proposed = flow.team_proposal.is_some()
                    && matches!(flow.action, crate::orchestration::Action::Ask { .. });
                seat_team(&mut flow, &config);
                if proposed {
                    let crew = crate::limits::effective_execution(&tx, task_id)?;
                    let request = crate::orchestration::storage::lead_request(&crew, &flow, "")?;
                    flow.question_options.clear();
                    flow.question_loop_rounds = None;
                    flow.asked = None;
                    flow.action = crate::orchestration::Action::Model { request };
                }
                crate::orchestration::storage::update(&tx, &mut flow)?;
            }
        }
        store::audit(&tx, task_id, None, "team_switched", &reference)?;
        let mut entry = crate::timeline::entry(
            crate::timeline::TimelineKind::Task,
            format!("Switched to {}", config.config.name),
        );
        entry.payload = Some(crate::timeline::TimelinePayload::TeamSwitched);
        crate::timeline::append(&tx, task_id, entry)?;
        tx.commit()?;
        Ok(())
    }
}

/// Seat a team the task switched to on its saved workflow: no proposal of
/// the old team stays, and an Auto team's Lead proposes its roles again.
pub(crate) fn seat_team(flow: &mut crate::orchestration::Workflow, crew: &crate::CrewRevision) {
    if flow.crew == crew.reference {
        return;
    }
    flow.crew = crew.reference;
    flow.team_proposal = None;
    flow.auto_team =
        (crew.config.composition == crate::CompositionKind::Auto).then(Default::default);
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use crate::orchestration::{Action, ModelRequest, TeamProposal};
    use crate::{EffortSupport, ExecutionOverrides, Speed, TaskState};
    use tempfile::TempDir;

    fn model(name: &str) -> ModelId {
        ModelId {
            provider: "fixture".into(),
            account: "local".into(),
            product: "fixture".into(),
            model: name.into(),
        }
    }

    fn catalog() -> Vec<ModelCapabilities> {
        ["one", "two", "three"]
            .into_iter()
            .map(|name| ModelCapabilities {
                model: model(name),
                effort: EffortSupport::ModelDefined,
                default_effort: None,
                unavailable_efforts: Vec::new(),
                speeds: Vec::new(),
                unavailable_speeds: Vec::new(),
            })
            .collect()
    }

    struct Fixture {
        _root: TempDir,
        store: Store,
        task: i64,
        first: CrewRevision,
        second: CrewRevision,
    }

    /// A task on the team "First", whose roles run model "one", and a saved
    /// team "Second" whose roles run "two" and which lacks the first team's
    /// last role.
    fn fixture() -> Result<Fixture> {
        let root = tempfile::tempdir()?;
        let workspace = root.path().join("workspace");
        std::fs::create_dir(&workspace)?;
        let mut store = Store::open(&root.path().join("tasks.sqlite"))?;
        let saved = store.default_crew()?;
        let team = |mut config: crate::CrewConfig, name: &str| {
            config.name = name.into();
            config.preferences = ExecutionPreferences {
                speed: Speed::Standard,
                model: Preference::Fixed(model(name_model(name))),
                effort: Preference::Fixed(Effort::ModelDefined),
            };
            for role in &mut config.roles {
                role.definition = None;
                role.execution = ExecutionOverrides::default();
            }
            config
        };
        let first = store.update_crew(saved.reference, team(saved.config, "First"))?;
        let lead = first
            .config
            .orchestrator
            .clone()
            .context("the team has a Lead")?;
        let mut config = team(first.config.clone(), "Second");
        let last = config
            .roles
            .iter()
            .rposition(|role| role.id != lead)
            .context("the team has a role besides the Lead")?;
        config.roles.remove(last);
        let second = store.create_crew(config)?;
        let task =
            store.create_task_with_saved_crew("Inspect", &workspace, Some(first.reference.id))?;
        let request =
            ModelRequest::configured(&first, &lead, None, "Inspect".into(), "User request".into())?;
        store.start_workflow(task.id, request)?;
        Ok(Fixture {
            _root: root,
            store,
            task: task.id,
            first,
            second,
        })
    }

    fn name_model(team: &str) -> &'static str {
        if team == "First" {
            "one"
        } else {
            "two"
        }
    }

    fn lead(f: &Fixture) -> String {
        f.first
            .config
            .orchestrator
            .clone()
            .expect("the team has a Lead")
    }

    /// The model the task's next call of `role` runs on.
    fn next_model(f: &Fixture, role: &str) -> Result<String> {
        let crew = f.store.task_crew_revision(f.task)?;
        Ok(crew.config.configured_execution(role, None)?.0.model)
    }

    #[test]
    fn a_role_model_change_reaches_the_next_call_of_this_task_only() -> Result<()> {
        let mut f = fixture()?;
        let lead = lead(&f);
        let other = f
            .second
            .config
            .roles
            .iter()
            .find(|r| r.id != lead)
            .unwrap()
            .id
            .clone();
        f.store.set_task_role_model(
            f.task,
            &lead,
            model("three"),
            Effort::ModelDefined,
            &catalog(),
        )?;
        assert_eq!(next_model(&f, &lead)?, "three");
        assert_eq!(next_model(&f, &other)?, "one");
        // The saved team keeps its model.
        let saved = f.store.crew_revision(f.first.reference)?;
        assert_eq!(
            saved.config.configured_execution(&lead, None)?.0.model,
            "one"
        );
        // A model the catalog does not offer is refused.
        assert!(f
            .store
            .set_task_role_model(
                f.task,
                &lead,
                model("absent"),
                Effort::ModelDefined,
                &catalog()
            )
            .is_err());
        Ok(())
    }

    #[test]
    fn saving_the_tasks_team_keeps_the_models_changed_in_this_task() -> Result<()> {
        let mut f = fixture()?;
        let lead = lead(&f);
        let other = f
            .first
            .config
            .roles
            .iter()
            .find(|r| r.id != lead)
            .unwrap()
            .id
            .clone();
        f.store.set_task_role_model(
            f.task,
            &lead,
            model("three"),
            Effort::ModelDefined,
            &catalog(),
        )?;
        let reference = f.first.config.role(&other)?.definition.unwrap();
        let mut shared = f.store.role_revision(reference)?.definition;
        shared.model = Some(model("two"));
        shared.instructions = "Updated shared instructions".into();
        f.store.update_role(reference, shared, &catalog())?;
        let saved = f.store.save_task_team(f.task, "Inspect team".into())?;
        assert_eq!(
            saved
                .config
                .roles
                .iter()
                .find(|r| r.definition.is_some_and(|rev| rev.id == reference.id))
                .context("saved role")?
                .instructions,
            "Updated shared instructions"
        );
        assert_eq!(saved.config.name, "Inspect team");
        assert_eq!(saved.config.composition, crate::CompositionKind::Saved);
        assert_ne!(saved.reference.id, f.first.reference.id);
        // The saved copy gives its roles ids of its own; find them by name.
        let name = |id: &str| f.first.config.role(id).map(|r| r.name.clone());
        let run = |config: &crate::CrewConfig, role: &str| -> Result<String> {
            let id = &config
                .roles
                .iter()
                .find(|r| r.name == role)
                .context("the saved team has the role")?
                .id;
            Ok(config.configured_execution(id, None)?.0.model)
        };
        let (lead, other) = (name(&lead)?, name(&other)?);
        assert_eq!(run(&saved.config, &lead)?, "three");
        assert_eq!(run(&saved.config, &other)?, "one");
        // The team the task started from keeps its own models.
        let first = f.store.crew_revision(f.first.reference)?;
        assert_eq!(run(&first.config, &lead)?, "one");
        Ok(())
    }

    #[test]
    fn a_saved_task_team_is_saved_once_until_the_tasks_team_changes() -> Result<()> {
        let mut f = fixture()?;
        let lead = lead(&f);
        assert!(f.store.task_saved_team(f.task)?.is_none());
        f.store.set_task_role_model(
            f.task,
            &lead,
            model("three"),
            Effort::ModelDefined,
            &catalog(),
        )?;
        let saved = f.store.save_task_team(f.task, "Inspect team".into())?;
        let shown = f.store.task_saved_team(f.task)?.context("saved as")?;
        assert_eq!(
            (shown.team_id, shown.name.as_str()),
            (saved.reference.id, "Inspect team")
        );
        // Saving again gives the same team, not a second one.
        let again = f.store.save_task_team(f.task, "Inspect team".into())?;
        assert_eq!(again.reference.id, saved.reference.id);
        let teams = f.store.saved_crews()?.len();
        // Another change in this task offers saving again, as a new team.
        f.store.set_task_role_model(
            f.task,
            &lead,
            model("two"),
            Effort::ModelDefined,
            &catalog(),
        )?;
        assert!(f.store.task_saved_team(f.task)?.is_none());
        let newer = f.store.save_task_team(f.task, "Inspect team 2".into())?;
        assert_ne!(newer.reference.id, saved.reference.id);
        assert_eq!(f.store.saved_crews()?.len(), teams + 1);
        Ok(())
    }

    #[test]
    fn a_saved_team_lists_the_day_it_was_saved_and_older_teams_list_none() -> Result<()> {
        let mut f = fixture()?;
        let saved = f.store.save_task_team(f.task, "Inspect team".into())?;
        let listed = |f: &Fixture| -> Result<Option<i64>> {
            Ok(f.store
                .saved_crews()?
                .into_iter()
                .find(|crew| crew.reference.id == saved.reference.id)
                .context("listed")?
                .saved_ms)
        };
        assert!(listed(&f)?.is_some_and(|ms| ms > 0));
        // A team saved before Bremen recorded the day keeps its row as it was.
        f.store.db.execute(
            "UPDATE teams SET saved_ms=NULL WHERE id=?1",
            [saved.reference.id],
        )?;
        assert_eq!(listed(&f)?, None);
        Ok(())
    }

    #[test]
    fn each_role_says_whether_its_model_is_the_roles_the_teams_or_this_tasks() -> Result<()> {
        let mut f = fixture()?;
        let lead = lead(&f);
        let snapshot = f.store.task_execution(f.task)?;
        assert!(!snapshot.changed);
        assert!(snapshot
            .members
            .iter()
            .all(|m| m.source == ModelSource::Role));
        f.store.set_task_role_model(
            f.task,
            &lead,
            model("three"),
            Effort::ModelDefined,
            &catalog(),
        )?;
        let snapshot = f.store.task_execution(f.task)?;
        assert!(snapshot.changed);
        let member = snapshot.members.iter().find(|m| m.lead).unwrap();
        assert_eq!(member.id, lead);
        assert_eq!(member.source, ModelSource::Task);
        assert_eq!(member.model, Some(model("three")));
        assert_eq!(member.effort, Some(Effort::ModelDefined));
        assert_eq!(
            snapshot
                .members
                .iter()
                .filter(|m| m.source == ModelSource::Role)
                .count(),
            f.first.config.roles.len() - 1
        );
        // Saved, the task's model becomes that team's own for the role.
        let saved = f.store.save_task_team(f.task, "Inspect team".into())?;
        f.store.switch_task_team(f.task, saved.reference, true)?;
        let snapshot = f.store.task_execution(f.task)?;
        assert!(!snapshot.changed);
        let member = snapshot.members.iter().find(|m| m.lead).unwrap();
        assert_eq!(member.name, f.first.config.role(&lead)?.name);
        assert_eq!(member.source, ModelSource::Team);
        assert_eq!(member.model, Some(model("three")));
        assert_eq!(
            snapshot
                .members
                .iter()
                .filter(|m| m.source == ModelSource::Role)
                .count(),
            saved.config.roles.len() - 1
        );
        Ok(())
    }

    #[test]
    fn a_switch_runs_the_new_teams_models_and_drops_earlier_changes() -> Result<()> {
        let mut f = fixture()?;
        let lead = lead(&f);
        let removed = f
            .first
            .config
            .roles
            .iter()
            .rev()
            .find(|r| r.id != lead)
            .unwrap()
            .id
            .clone();
        f.store.set_task_role_model(
            f.task,
            &lead,
            model("three"),
            Effort::ModelDefined,
            &catalog(),
        )?;
        f.store.switch_task_team(f.task, f.second.reference, true)?;
        assert_eq!(f.store.task(f.task)?.crew, Some(f.second.reference));
        assert_eq!(next_model(&f, &lead)?, "two");
        // A role the new team lacks is not called again.
        assert!(next_model(&f, &removed).is_err());
        assert!(f
            .store
            .set_task_role_model(
                f.task,
                &removed,
                model("one"),
                Effort::ModelDefined,
                &catalog()
            )
            .is_err());
        // A change made after the switch applies again.
        f.store.set_task_role_model(
            f.task,
            &lead,
            model("three"),
            Effort::ModelDefined,
            &catalog(),
        )?;
        assert_eq!(next_model(&f, &lead)?, "three");
        let timeline = f.store.timeline(f.task, None, 50)?;
        assert!(store::encode(&timeline)?.contains("Switched to Second"));
        let again = f.store.switch_task_team(f.task, f.second.reference, true);
        assert!(again
            .unwrap_err()
            .to_string()
            .contains("already uses that team"));
        Ok(())
    }

    #[test]
    fn an_idle_switch_seats_the_team_and_drops_the_old_proposal_and_limit() -> Result<()> {
        let mut f = fixture()?;
        let mut flow = f.store.workflow(f.task)?.unwrap();
        // As the Lead leaves an Auto proposal: a question waiting for approval.
        flow.team_proposal = Some(TeamProposal { roles: Vec::new() });
        flow.action = Action::Ask {
            question: flow.proposal_question().into(),
        };
        f.store.save_workflow(&mut flow)?;
        let question = serde_json::json!({
            "role": lead(&f), "model": model("one"), "resets_ms": 0,
            "reason": "limit", "models": [], "waiting": false
        });
        f.store.db.execute(
            "INSERT INTO task_limits VALUES(?1,?2)",
            params![f.task, question.to_string()],
        )?;
        store::state(&f.store.db, f.task, TaskState::Waiting)?;
        f.store.switch_task_team(f.task, f.second.reference, true)?;
        let flow = f.store.workflow(f.task)?.unwrap();
        assert_eq!(flow.crew, f.second.reference);
        assert!(flow.team_proposal.is_none());
        // The task no longer asks about the old team; the user's next
        // message goes to the Lead under the new one.
        let Action::Model { request } = &flow.action else {
            panic!("the proposal's question stayed: {:?}", flow.action);
        };
        assert_eq!(request.model.model, "two");
        assert!(crate::limits::read(&f.store.db, f.task)?.is_none());
        Ok(())
    }

    #[test]
    fn a_switch_while_the_task_runs_waits_for_the_leads_next_turn() -> Result<()> {
        let mut f = fixture()?;
        f.store
            .switch_task_team(f.task, f.second.reference, false)?;
        let mut flow = f.store.workflow(f.task)?.unwrap();
        assert_eq!(flow.crew, f.first.reference);
        // The Lead's next turn seats the task's team.
        let crew = f.store.task_crew_revision(f.task)?;
        seat_team(&mut flow, &crew);
        assert_eq!(flow.crew, f.second.reference);
        Ok(())
    }

    #[test]
    fn a_store_from_before_team_switches_gains_the_cutoff() -> Result<()> {
        let root = tempfile::tempdir()?;
        let path = root.path().join("tasks.sqlite");
        {
            let store = Store::open(&path)?;
            store
                .db
                .execute_batch("ALTER TABLE task_teams DROP COLUMN models_after")?;
        }
        let store = Store::open(&path)?;
        let cutoff: i64 = store.db.query_row(
            "SELECT count(*) FROM pragma_table_info('task_teams') WHERE name='models_after'",
            [],
            |r| r.get(0),
        )?;
        assert_eq!(cutoff, 1);
        Ok(())
    }
}
