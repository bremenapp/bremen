//! What each saved role and team has done, counted from saved calls without a
//! model. Deleting a task keeps its calls here as numbers only: role, team,
//! model, times, outcome and tokens, never request or report text.
//! A read combines these kept calls with the calls of tasks that still exist.
use crate::{store, Attempt, CrewRef, CrewRevision, ModelId, Outcome, Store, Usage};
use anyhow::{Context, Result};
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// One finished or running role call, as the record book keeps it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Call {
    attempt_id: i64,
    task_id: i64,
    /// The saved role, found through the call's pinned team. None when the
    /// pinned team no longer names the call's role.
    role_id: Option<i64>,
    team_id: Option<i64>,
    model: ModelId,
    started_ms: i64,
    ended_ms: Option<i64>,
    failed: bool,
    /// The sum of reported final input and output tokens.
    tokens: Option<u64>,
    /// See `report::tokens_incomplete`; an unreadable meter also counts.
    tokens_incomplete: bool,
}

/// Calls, failures, time and tokens on one model.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub(crate) struct CallTotals {
    calls: u64,
    failed: u64,
    /// Start to end of every finished call, summed; running calls add nothing.
    active_ms: u64,
    /// The known sum. Missing counts stay out rather than becoming zero.
    tokens: Option<u64>,
    tokens_incomplete: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct ModelRecord {
    model: ModelId,
    totals: CallTotals,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct RoleRecord {
    role_id: i64,
    tasks: u64,
    /// One entry per provider and model, in the order the role first used them.
    models: Vec<ModelRecord>,
    /// Start of every call, oldest first: the count and the calendar.
    starts: Vec<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct MemberRecord {
    role_id: i64,
    starts: Vec<i64>,
}

/// A team's calls across the tasks that ran with it, including a task's copy
/// made when the user added roles to it. Auto and single-role tasks run on
/// their own teams, so they count only toward roles.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct TeamRecord {
    team_id: i64,
    tasks: u64,
    members: Vec<MemberRecord>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct RecordBook {
    roles: Vec<RoleRecord>,
    teams: Vec<TeamRecord>,
}

pub(crate) fn install(db: &Connection) -> Result<()> {
    // No foreign key: rows outlive the task they came from.
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS record_book(attempt_id INTEGER PRIMARY KEY,data TEXT NOT NULL);",
    )?;
    Ok(())
}

/// Start a call record. SQLite would reuse the ids of the newest calls once
/// their task is purged, so a new call starts above the calls kept here too.
pub(crate) const INSERT_ATTEMPT: &str = "INSERT INTO attempts(id,task_id,data) VALUES((SELECT max(coalesce((SELECT max(id) FROM attempts),0),coalesce((SELECT max(attempt_id) FROM record_book),0))+1),?1,'{}')";

/// Copy a task's calls into the record book before its records are purged.
pub(crate) fn keep(db: &Connection, task_id: i64) -> Result<()> {
    for call in live_calls(db, Some(task_id))? {
        db.execute(
            "INSERT OR REPLACE INTO record_book(attempt_id,data) VALUES(?1,?2)",
            params![call.attempt_id, serde_json::to_string(&call)?],
        )?;
    }
    Ok(())
}

impl Store {
    pub fn record_book(&self) -> Result<RecordBook> {
        let tx = self.db.unchecked_transaction()?;
        let mut calls = BTreeMap::new();
        let mut query = tx.prepare("SELECT data FROM record_book")?;
        for data in query.query_map([], |r| r.get::<_, String>(0))? {
            let call: Call = store::decode(data?)?;
            calls.insert(call.attempt_id, call);
        }
        // A live task always wins over a copy kept for it.
        for call in live_calls(&tx, None)? {
            calls.insert(call.attempt_id, call);
        }
        tally(calls.into_values())
    }
}

fn add_tokens(sum: &mut Option<u64>, n: u64) -> Result<()> {
    *sum = Some(
        sum.unwrap_or(0)
            .checked_add(n)
            .context("Token total overflow")?,
    );
    Ok(())
}

fn live_calls(db: &Connection, task_id: Option<i64>) -> Result<Vec<Call>> {
    // A meter that does not read stays as None: the call's tokens are incomplete.
    let mut usage: HashMap<i64, Vec<Option<Usage>>> = HashMap::new();
    let mut query = db.prepare(
        "SELECT u.attempt_id,u.data FROM usage u JOIN attempts a ON a.id=u.attempt_id WHERE ?1 IS NULL OR a.task_id=?1",
    )?;
    for row in query.query_map([task_id], |r| {
        Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
    })? {
        let (attempt, data) = row?;
        usage
            .entry(attempt)
            .or_default()
            .push(store::decode(data).ok());
    }
    let mut query = db.prepare(
        "SELECT a.data,t.team_id,t.revision FROM attempts a LEFT JOIN task_teams t ON t.task_id=a.task_id WHERE ?1 IS NULL OR a.task_id=?1 ORDER BY a.id",
    )?;
    let rows = query
        .query_map([task_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Option<i64>>(1)?,
                r.get::<_, Option<i64>>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut teams: HashMap<(i64, i64), Option<CrewRevision>> = HashMap::new();
    let mut calls = Vec::with_capacity(rows.len());
    for (data, team_id, revision) in rows {
        // Records from retired providers may not read as calls; they count
        // nowhere, and the record book never blocks a deletion or Teams.
        let Ok(attempt) = store::decode::<Attempt>(data) else {
            continue;
        };
        // The team the call was admitted with; Auto revises the task's pin later.
        let pinned = team_id
            .zip(revision)
            .map(|(id, revision)| CrewRef { id, revision });
        let team = attempt.assignment.crew.as_ref().map(|b| b.crew).or(pinned);
        let config = team.and_then(|team| {
            teams
                .entry((team.id, team.revision))
                .or_insert_with(|| crate::crews::revision(db, team).ok())
                .as_ref()
                .map(|crew| &crew.config)
        });
        let role_id = config
            .and_then(|c| c.role(&attempt.assignment.role).ok()?.definition)
            .map(|d| d.id);
        // A task's private copy of a saved team counts as that team.
        let team_id = team.map(|t| config.and_then(|c| c.origin).unwrap_or(t.id));
        let meters = usage.remove(&attempt.id).unwrap_or_default();
        let readable: Vec<Usage> = meters.iter().flatten().cloned().collect();
        let mut tokens = None;
        for n in readable
            .iter()
            .flat_map(|m| [m.input_tokens, m.output_tokens])
            .flatten()
        {
            add_tokens(
                &mut tokens,
                u64::try_from(n).context("Token counts cannot be negative")?,
            )?;
        }
        calls.push(Call {
            attempt_id: attempt.id,
            task_id: attempt.task_id,
            role_id,
            team_id,
            tokens_incomplete: readable.len() < meters.len()
                || crate::report::tokens_incomplete(&attempt, &readable),
            model: attempt.assignment.model,
            started_ms: attempt.started_ms,
            ended_ms: attempt.ended_ms,
            failed: attempt.outcome == Some(Outcome::Failed),
            tokens,
        });
    }
    Ok(calls)
}

impl CallTotals {
    fn add(&mut self, call: &Call) -> Result<()> {
        self.calls += 1;
        self.failed += call.failed as u64;
        if let Some(end) = call.ended_ms {
            let span = u64::try_from(end.saturating_sub(call.started_ms).max(0))?;
            self.active_ms = self
                .active_ms
                .checked_add(span)
                .context("Time total overflow")?;
        }
        if let Some(n) = call.tokens {
            add_tokens(&mut self.tokens, n)?;
        }
        self.tokens_incomplete |= call.tokens_incomplete;
        Ok(())
    }
}

fn tally(calls: impl Iterator<Item = Call>) -> Result<RecordBook> {
    let mut calls: Vec<(i64, Call)> = calls.filter_map(|c| Some((c.role_id?, c))).collect();
    calls.sort_by_key(|(_, c)| (c.started_ms, c.attempt_id));
    #[derive(Default)]
    struct Role {
        tasks: BTreeSet<i64>,
        models: Vec<ModelRecord>,
        starts: Vec<i64>,
    }
    #[derive(Default)]
    struct Team {
        tasks: BTreeSet<i64>,
        members: BTreeMap<i64, Vec<i64>>,
    }
    let mut roles: BTreeMap<i64, Role> = BTreeMap::new();
    let mut teams: BTreeMap<i64, Team> = BTreeMap::new();
    for (role_id, call) in &calls {
        let role = roles.entry(*role_id).or_default();
        role.tasks.insert(call.task_id);
        role.starts.push(call.started_ms);
        // An account is a login, not a different model.
        let same = |m: &ModelId| m.provider == call.model.provider && m.model == call.model.model;
        let index = match role.models.iter().position(|m| same(&m.model)) {
            Some(index) => index,
            None => {
                role.models.push(ModelRecord {
                    model: call.model.clone(),
                    totals: CallTotals::default(),
                });
                role.models.len() - 1
            }
        };
        role.models[index].totals.add(call)?;
        if let Some(team_id) = call.team_id {
            let team = teams.entry(team_id).or_default();
            team.tasks.insert(call.task_id);
            team.members
                .entry(*role_id)
                .or_default()
                .push(call.started_ms);
        }
    }
    Ok(RecordBook {
        roles: roles
            .into_iter()
            .map(|(role_id, r)| RoleRecord {
                role_id,
                tasks: r.tasks.len() as u64,
                models: r.models,
                starts: r.starts,
            })
            .collect(),
        teams: teams
            .into_iter()
            .map(|(team_id, t)| TeamRecord {
                team_id,
                tasks: t.tasks.len() as u64,
                members: t
                    .members
                    .into_iter()
                    .map(|(role_id, starts)| MemberRecord { role_id, starts })
                    .collect(),
            })
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    struct Fixture {
        _root: tempfile::TempDir,
        store: Store,
        task: i64,
        team: CrewRef,
        lead: (String, i64),
        coder: (String, i64),
    }

    fn fixture() -> Fixture {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("project");
        std::fs::create_dir(&workspace).unwrap();
        let mut store = Store::open(&root.path().join("tasks.sqlite")).unwrap();
        let task = store.create_task("fix the cart total", &workspace).unwrap();
        let crew = store.crew_revision(task.crew.unwrap()).unwrap();
        let task = task.id;
        let mut roles = crew
            .config
            .roles
            .iter()
            .filter_map(|r| r.definition.map(|d| (r.id.clone(), d.id)));
        let lead = roles.next().unwrap();
        let coder = roles.next().unwrap();
        Fixture {
            _root: root,
            store,
            task,
            team: crew.reference,
            lead,
            coder,
        }
    }

    fn call(
        f: &Fixture,
        id: i64,
        role: &str,
        model: &str,
        span: (i64, Option<i64>),
        outcome: &str,
    ) {
        let data = json!({"id":id,"task_id":f.task,"assignment":{"model":{"provider":"fixture","account":"a","product":"p","model":model},
            "team":{"team":f.team,"function":null},"role":role,"billing":"Subscription","writes_workspace":true},
            "started_ms":span.0,"ended_ms":span.1,"outcome":outcome,"last_seq":0,"reason":"fixture",
            "stop":{"scope":"owned_processes","provider_finished":true,"owned_processes_stopped":true,"external_writers_stopped":true,"detail":"done"}});
        f.store
            .db
            .execute(
                "INSERT INTO attempts(id,task_id,data) VALUES(?1,?2,?3)",
                params![id, f.task, data.to_string()],
            )
            .unwrap();
    }

    fn usage(f: &Fixture, id: i64, input: Option<i64>, output: Option<i64>) {
        let data = json!({"meter":"turn","model":"m","input_tokens":input,"output_tokens":output,"is_final":true});
        f.store
            .db
            .execute(
                "INSERT INTO usage(attempt_id,meter,data) VALUES(?1,'turn',?2)",
                params![id, data.to_string()],
            )
            .unwrap();
    }

    #[test]
    fn counts_each_role_by_model_without_making_missing_tokens_zero() {
        let f = fixture();
        call(
            &f,
            1,
            &f.coder.0,
            "first",
            (1_000, Some(4_000)),
            "Succeeded",
        );
        usage(&f, 1, Some(100), Some(20));
        call(&f, 2, &f.coder.0, "second", (5_000, Some(6_000)), "Failed");
        usage(&f, 2, Some(50), None);
        call(&f, 3, &f.coder.0, "first", (7_000, None), "Succeeded");
        call(
            &f,
            4,
            "role-gone",
            "first",
            (8_000, Some(9_000)),
            "Succeeded",
        );
        let book = f.store.record_book().unwrap();
        assert_eq!(
            book.roles.len(),
            1,
            "A call whose role the team no longer names counts nowhere"
        );
        let coder = &book.roles[0];
        assert_eq!(coder.role_id, f.coder.1);
        assert_eq!(coder.tasks, 1);
        assert_eq!(coder.starts, [1_000, 5_000, 7_000]);
        let models: Vec<_> = coder
            .models
            .iter()
            .map(|m| (m.model.model.as_str(), &m.totals))
            .collect();
        let (first, second) = (models[0], models[1]);
        assert_eq!(first.0, "first", "Models keep the order of first use");
        assert_eq!(
            (first.1.calls, first.1.failed, first.1.active_ms),
            (2, 0, 3_000),
            "A running call counts as a call and adds no time"
        );
        assert_eq!(first.1.tokens, Some(120));
        assert!(
            first.1.tokens_incomplete,
            "The running call has not reported"
        );
        assert_eq!(second.0, "second");
        assert_eq!((second.1.calls, second.1.failed), (1, 1));
        assert_eq!(second.1.tokens, Some(50));
        assert!(
            second.1.tokens_incomplete,
            "A missing output count is not zero"
        );
        assert_eq!(book.teams.len(), 1);
        assert_eq!(book.teams[0].team_id, f.team.id);
        assert_eq!(book.teams[0].members.len(), 1);
        assert_eq!(book.teams[0].members[0].starts.len(), 3);
    }

    #[test]
    fn complete_tokens_need_every_meter_reported() {
        let f = fixture();
        call(&f, 1, &f.lead.0, "first", (1_000, Some(2_000)), "Succeeded");
        usage(&f, 1, Some(10), Some(2));
        let book = f.store.record_book().unwrap();
        let totals = &book.roles[0].models[0].totals;
        assert_eq!(totals.tokens, Some(12));
        assert!(!totals.tokens_incomplete);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn deleting_a_task_keeps_its_numbers_and_not_its_text() {
        let mut f = fixture();
        call(&f, 1, &f.lead.0, "first", (1_000, Some(2_000)), "Succeeded");
        usage(&f, 1, Some(10), Some(2));
        let before = f.store.record_book().unwrap();
        let workspace = f.store.task(f.task).unwrap().workspace;
        f.store.trash_task(f.task).unwrap();
        assert_eq!(
            f.store.record_book().unwrap(),
            before,
            "Trash keeps the task's calls"
        );
        f.store.expire_trashed(Some(f.task)).unwrap();
        f.store.purge_expired_tasks().unwrap();
        assert!(f.store.task(f.task).is_err());
        assert_eq!(f.store.record_book().unwrap(), before);
        let next = f.store.create_task("next", &workspace).unwrap();
        f.store.db.execute(INSERT_ATTEMPT, [next.id]).unwrap();
        assert_eq!(
            f.store.db.last_insert_rowid(),
            2,
            "A new call does not take the id of a kept one"
        );
        let kept: String = f
            .store
            .db
            .query_row("SELECT data FROM record_book", [], |r| r.get(0))
            .unwrap();
        assert!(
            !kept.contains("cart"),
            "Only numbers and identities are kept: {kept}"
        );
    }
}
