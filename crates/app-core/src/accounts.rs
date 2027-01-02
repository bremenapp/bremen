//! Account removal edits current settings only; task and attempt history is immutable.
//!
//! Each subscription has a default account. A saved role or team model names an
//! account only when the user fixed it there; otherwise its account is empty and
//! follows the default. Reading a saved role or team fills the default in, so
//! every call and its history run on a named account; saving one empties an
//! account equal to the default again. A replacement selected when switching
//! accounts applies to new tasks. Each task keeps the account and replacement
//! choices in effect when it took its team.
use crate::store::Store;
use crate::{CrewConfig, ModelId, Preference, RoleRef};
use anyhow::{ensure, Result};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountLabel {
    pub provider: String,
    pub account: String,
    pub product: String,
    pub label: String,
}

/// Exact current references form the confirmation receipt, including revisions.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum AccountUse {
    RoleModel {
        role: RoleRef,
        name: String,
        model: ModelId,
    },
}

/// Each subscription's default account, by provider.
pub(crate) fn install(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS default_accounts(provider TEXT PRIMARY KEY NOT NULL, account TEXT NOT NULL CHECK(account<>''));
        CREATE TABLE IF NOT EXISTS default_model_choices(
            provider TEXT NOT NULL REFERENCES default_accounts(provider) ON DELETE CASCADE,
            product TEXT NOT NULL, model TEXT NOT NULL, replacement TEXT NOT NULL,
            PRIMARY KEY(provider,product,model))",
    )?;
    store_task_defaults(db)?;
    Ok(())
}

// Backfill once before any account can change, including tasks in Trash.
fn store_task_defaults(db: &Connection) -> Result<()> {
    let installed: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('task_teams') WHERE name='account_defaults')",
        [],
        |row| row.get(0),
    )?;
    if installed {
        return Ok(());
    }
    let tx = db
        .is_autocommit()
        .then(|| db.unchecked_transaction())
        .transpose()?;
    let snapshot = serde_json::to_string(&AccountDefaults::read(db)?)?;
    crate::store::add_column_if_missing(db, "task_teams", "account_defaults", "TEXT")?;
    db.execute(
        "UPDATE task_teams SET account_defaults=?1 WHERE account_defaults IS NULL",
        [snapshot],
    )?;
    if let Some(tx) = tx {
        tx.commit()?;
    }
    Ok(())
}

pub(crate) type Defaults = std::collections::BTreeMap<String, String>;

pub(crate) fn set_default_in(db: &Connection, provider: &str, account: &str) -> Result<()> {
    ensure!(!account.is_empty(), "The account identity is empty");
    db.execute(
        "DELETE FROM default_model_choices WHERE provider=?1",
        [provider],
    )?;
    db.execute(
        "INSERT INTO default_accounts VALUES(?1,?2) ON CONFLICT(provider) DO UPDATE SET account=excluded.account",
        params![provider, account],
    )?;
    Ok(())
}

pub(crate) fn defaults(db: &Connection) -> Result<Defaults> {
    Ok(db
        .prepare_cached("SELECT provider,account FROM default_accounts")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?)
}

/// Default-dependent parts of a team revision. Explicit model choices stay
/// in the revision and task-only overrides are still applied last.
#[derive(Serialize, Deserialize)]
pub(crate) struct AccountDefaults {
    accounts: Defaults,
    choices: Vec<(String, String, String, String)>,
}

impl AccountDefaults {
    pub(crate) fn read(db: &Connection) -> Result<Self> {
        let accounts = defaults(db)?;
        let choices = db
            .prepare_cached("SELECT provider,product,model,replacement FROM default_model_choices")?
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(Self { accounts, choices })
    }

    pub(crate) fn resolve(&self, model: &mut ModelId) {
        if !model.account.is_empty() {
            return;
        }
        if let Some(account) = self.accounts.get(&model.provider) {
            model.account.clone_from(account);
            if let Some((_, _, _, replacement)) = self.choices.iter().find(|(p, product, m, _)| {
                p == &model.provider && product == &model.product && m == &model.model
            }) {
                model.model.clone_from(replacement);
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MissingModelChoice {
    pub product: String,
    pub model: String,
    pub model_offered: bool,
    pub affected: Vec<String>,
    pub alternatives: Vec<String>,
    #[serde(default)]
    pub replacement: Option<String>,
}

/// A saved model on its subscription's default account follows the default.
pub(crate) fn release(model: &mut ModelId, defaults: &Defaults) {
    if defaults.get(&model.provider) == Some(&model.account) {
        model.account.clear();
    }
}

/// Every model a team config names, for `follow` or `release`.
pub(crate) fn each_model(config: &mut CrewConfig, mut visit: impl FnMut(&mut ModelId)) {
    fn fixed(value: &mut Preference<ModelId>, visit: &mut impl FnMut(&mut ModelId)) {
        if let Preference::Fixed(model) = value {
            visit(model);
        }
    }
    fixed(&mut config.preferences.model, &mut visit);
    for role in &mut config.roles {
        if let Some(model) = role.execution.model.as_mut() {
            fixed(model, &mut visit);
        }
        if let Some(run) = role.custom.run.as_mut() {
            visit(&mut run.model);
        }
    }
    for function in &mut config.functions {
        if let Some(model) = function.execution.as_mut().and_then(|e| e.model.as_mut()) {
            fixed(model, &mut visit);
        }
    }
    for choice in config.runtime_models.values_mut() {
        fixed(&mut choice.model, &mut visit);
    }
}

fn matches(model: &ModelId, provider: &str, account: &str) -> bool {
    model.provider == provider && model.account == account
}

impl CrewConfig {
    /// Effective choices, including legacy functions and task-local switches.
    pub fn selected_models(&self) -> Result<Vec<ModelId>> {
        let mut models = Vec::new();
        for (_, preferences) in self.model_choices()? {
            let Preference::Fixed(model) = preferences.model else {
                continue;
            };
            if !models.contains(&model) {
                models.push(model);
            }
        }
        Ok(models)
    }

    // Preserve each choice when comparing defaults. A pinned role and a
    // following role can resolve to the same model on only one side.
    fn model_choices(&self) -> Result<Vec<(&str, crate::ExecutionPreferences)>> {
        let mut models = Vec::new();
        for role in &self.roles {
            let mut functions = vec![None];
            functions.extend(
                role.functions
                    .iter()
                    .filter(|id| {
                        self.functions
                            .iter()
                            .any(|f| &f.id == *id && f.execution.is_some())
                    })
                    .map(|id| Some(id.as_str())),
            );

            for function in functions {
                models.push((
                    role.name.as_str(),
                    self.execution_preferences(&role.id, function)?,
                ));
            }
        }
        Ok(models)
    }
}

/// A removed default account hands the default to the account that remains,
/// so the roles that follow it keep their model. With none left, the default
/// stays until the host syncs, and those roles lose their model with it.
fn hand_off_default(
    db: &Connection,
    provider: &str,
    account: &str,
    next_default: Option<&str>,
) -> Result<()> {
    if let Some(next) = next_default.filter(|next| *next != account) {
        db.execute("DELETE FROM default_model_choices WHERE provider=?1 AND EXISTS(SELECT 1 FROM default_accounts WHERE provider=?1 AND account=?2)",params![provider,account])?;
        db.execute(
            "UPDATE default_accounts SET account=?3 WHERE provider=?1 AND account=?2",
            params![provider, account, next],
        )?;
    }
    Ok(())
}

fn uses(db: &Connection, provider: &str, account: &str) -> Result<Vec<AccountUse>> {
    let mut uses = Vec::new();
    let belongs = |model: &&ModelId| matches(model, provider, account);
    for role in crate::roles::library(db)? {
        if let Some(model) = role.definition.model.as_ref().filter(belongs) {
            uses.push(AccountUse::RoleModel {
                role: role.reference,
                name: role.definition.name.clone(),
                model: model.clone(),
            });
        }
    }
    Ok(uses)
}

pub(crate) fn account_label(db: &Connection, model: &ModelId) -> Result<Option<String>> {
    Ok(db
        .query_row(
            "SELECT label FROM account_labels WHERE provider=?1 AND account=?2 AND product=?3",
            params![model.provider, model.account, model.product],
            |r| r.get(0),
        )
        .optional()?)
}

pub(crate) fn capture_labels(db: &Connection, task_id: i64, config: &CrewConfig) -> Result<()> {
    for model in config.selected_models()? {
        db.execute("INSERT OR IGNORE INTO task_account_labels SELECT ?1,provider,account,product,label FROM account_labels WHERE provider=?2 AND account=?3 AND product=?4", params![task_id, model.provider, model.account, model.product])?;
    }
    Ok(())
}

pub(crate) fn task_labels(db: &Connection, task_id: i64) -> Result<Vec<AccountLabel>> {
    Ok(db.prepare("SELECT provider,account,product,label FROM task_account_labels WHERE task_id=?1 ORDER BY provider,account,product")?
        .query_map([task_id], |r| Ok(AccountLabel { provider: r.get(0)?, account: r.get(1)?, product: r.get(2)?, label: r.get(3)? }))?
        .collect::<rusqlite::Result<_>>()?)
}

impl Store {
    // Both sync operations read before writing. Reserve the writer first so
    // another commit cannot invalidate the snapshot before the first write.
    /// Settings are authoritative; synchronize current labels without touching history.
    pub fn set_account_labels(&self, labels: &[AccountLabel]) -> Result<()> {
        let tx = rusqlite::Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)?;
        let saved = tx
            .prepare("SELECT provider,account,product,label FROM account_labels")?
            .query_map([], |r| {
                Ok(AccountLabel {
                    provider: r.get(0)?,
                    account: r.get(1)?,
                    product: r.get(2)?,
                    label: r.get(3)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        if saved.len() == labels.len() && saved.iter().all(|label| labels.contains(label)) {
            return Ok(());
        }
        tx.execute("DELETE FROM account_labels", [])?;
        for label in labels {
            tx.execute(
                "INSERT INTO account_labels VALUES(?1,?2,?3,?4)",
                params![label.provider, label.account, label.product, label.label],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn default_accounts(&self) -> Result<Defaults> {
        defaults(&self.db)
    }

    /// Resolve followers with a transaction-local account to distinguish them
    /// from pinned choices in one pass. Team validation requires a nonempty ID.
    /// A preview rolls back, including the prior model replacements.
    pub(crate) fn change_default_account(
        &self,
        provider: &str,
        account: &str,
        catalog: &[crate::ModelCapabilities],
        confirmed_missing: Option<&[MissingModelChoice]>,
    ) -> Result<Option<Vec<MissingModelChoice>>> {
        let tx = rusqlite::Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)?;
        if defaults(&tx)?.get(provider).is_some_and(|a| a == account) {
            return Ok(None);
        }
        let preview: String = tx.query_row("SELECT hex(randomblob(16))", [], |row| row.get(0))?;
        set_default_in(&tx, provider, &preview)?;
        let mut missing = std::collections::BTreeMap::new();
        let mut check = |label: String, preferences: crate::ExecutionPreferences| {
            let Preference::Fixed(model) = &preferences.model else {
                return;
            };
            if model.provider != provider || model.account != preview {
                return;
            }
            let choice = missing
                .entry((model.product.clone(), model.model.clone()))
                .or_insert_with(|| {
                    let mut alternatives: Vec<_> = catalog
                        .iter()
                        .map(|c| &c.model)
                        .filter(|m| matches(m, provider, account) && m.product == model.product)
                        .map(|m| m.model.clone())
                        .collect();
                    alternatives.sort();
                    alternatives.dedup();
                    MissingModelChoice {
                        product: model.product.clone(),
                        model: model.model.clone(),
                        model_offered: alternatives.contains(&model.model),
                        affected: Vec::new(),
                        alternatives,
                        replacement: None,
                    }
                });
            choice.affected.push(label);
            let mut candidate = model.clone();
            account.clone_into(&mut candidate.account);
            choice.alternatives.retain(|name| {
                candidate.model.clone_from(name);
                crate::roles::model_execution(&candidate, &preferences, catalog).is_ok()
            });
        };
        for role in self.roles()? {
            let r = role.definition;
            if let Some(model) = r.model {
                check(
                    format!("Role · {}", r.name),
                    crate::ExecutionPreferences {
                        model: Preference::Fixed(model),
                        effort: r.effort.map(Preference::Fixed).unwrap_or_default(),
                        speed: r.speed,
                    },
                );
            }
        }
        for team in self.saved_crews()? {
            for (name, prefs) in team.config.model_choices()? {
                check(format!("Team · {} · {name}", team.config.name), prefs);
            }
        }
        // A replacement affects every follower of this model. Intersect
        // their effort and speed requirements before checking the name.
        let mut missing: Vec<_> = missing
            .into_values()
            .filter(|choice| !choice.alternatives.contains(&choice.model))
            .collect();
        for choice in &mut missing {
            choice.affected.sort();
            choice.affected.dedup();
        }
        if !missing.is_empty() {
            let Some(confirmed) = confirmed_missing else {
                return Ok(Some(missing));
            };
            if confirmed.len() != missing.len()
                || confirmed.iter().zip(&missing).any(|(answer, expected)| {
                    let mut answer = answer.clone();
                    let replacement = answer.replacement.take();
                    answer != *expected
                        || replacement.is_none_or(|v| !expected.alternatives.contains(&v))
                })
            {
                return Ok(Some(missing));
            }
        }
        set_default_in(&tx, provider, account)?;
        for choice in confirmed_missing
            .unwrap_or_default()
            .iter()
            .take(missing.len())
        {
            if let Some(replacement) = &choice.replacement {
                tx.execute(
                    "INSERT INTO default_model_choices VALUES(?1,?2,?3,?4)",
                    params![provider, choice.product, choice.model, replacement],
                )?;
            }
        }
        tx.commit()?;
        Ok(None)
    }

    /// Make `account` its subscription's default. Saved models that follow the
    /// default run on it from the next call; models fixed to an account stay.
    #[cfg(test)]
    pub(crate) fn set_default_account(&self, provider: &str, account: &str) -> Result<()> {
        set_default_in(&self.db, provider, account)
    }

    /// Settings are authoritative for which accounts are connected. A default
    /// whose account is gone gives way, and each connected subscription
    /// without a default takes its first listed account. The roles and saved
    /// teams whose models name a newly adopted account follow the default from
    /// then on, in new revisions; a subscription that keeps its default
    /// changes nothing.
    pub fn sync_default_accounts(&self, connected: &[(String, Vec<String>)]) -> Result<()> {
        let tx = rusqlite::Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)?;
        for (provider, account) in defaults(&tx)? {
            if !connected
                .iter()
                .any(|(p, accounts)| *p == provider && accounts.contains(&account))
            {
                tx.execute(
                    "DELETE FROM default_accounts WHERE provider=?1",
                    params![provider],
                )?;
            }
        }
        let mut adopted = Vec::new();
        for (provider, account) in connected
            .iter()
            .filter_map(|(provider, accounts)| Some((provider, accounts.first()?)))
        {
            if !account.is_empty()
                && tx.execute(
                    "INSERT OR IGNORE INTO default_accounts VALUES(?1,?2)",
                    params![provider, account],
                )? == 1
            {
                adopted.push((provider.as_str(), account.as_str()));
            }
        }
        if adopted.is_empty() {
            tx.commit()?;
            return Ok(());
        }
        let on_adopted = |model: &ModelId| adopted.iter().any(|(p, a)| matches(model, p, a));
        let mut revisions = Vec::new();
        for mut role in crate::roles::library(&tx)? {
            if !role.definition.model.as_ref().is_some_and(on_adopted) {
                continue;
            }
            crate::roles::write_revision(&tx, &mut role)?;
            revisions.push(role);
        }
        crate::roles::refresh_role_crews(&tx, &revisions)?;
        // A saved team's own model for a role, kept apart from the role's.
        let teams = tx
            .prepare("SELECT id,revision FROM teams WHERE deleted=0 AND ad_hoc=0")?
            .query_map([], |r| {
                Ok(crate::CrewRef {
                    id: r.get(0)?,
                    revision: r.get(1)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for reference in teams {
            let mut config = crate::crews::revision(&tx, reference)?.config;
            let mut named = false;
            each_model(&mut config, |model| named |= on_adopted(model));
            if named {
                crate::crews::write_revision(&tx, reference, config)?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// The saved roles that lose their model when `account` goes. Roles that
    /// follow the default move to `next_default` instead when the removed
    /// account is the default and another account remains.
    pub fn account_uses(
        &self,
        provider: &str,
        account: &str,
        next_default: Option<&str>,
    ) -> Result<Vec<AccountUse>> {
        // Rolled back on drop: a preview changes nothing.
        let tx = self.db.unchecked_transaction()?;
        hand_off_default(&tx, provider, account, next_default)?;
        uses(&tx, provider, account)
    }

    /// The host persists its removal intent before commit, then removes settings
    /// and its managed profile. Replaying this transaction is idempotent.
    pub fn remove_account_models(
        &mut self,
        provider: &str,
        account: &str,
        next_default: Option<&str>,
        expected: Option<&[AccountUse]>,
        persist_intent: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        hand_off_default(&tx, provider, account, next_default)?;
        if let Some(expected) = expected {
            ensure!(
                uses(&tx, provider, account)? == expected,
                "Account uses changed. Review them again before removing the account."
            );
        }
        let mut revisions = Vec::new();
        for mut role in crate::roles::library(&tx)? {
            if !role
                .definition
                .model
                .as_ref()
                .is_some_and(|m| matches(m, provider, account))
            {
                continue;
            }
            role.definition.model = None;
            crate::roles::write_revision(&tx, &mut role)?;
            revisions.push(role);
        }
        crate::roles::refresh_role_crews(&tx, &revisions)?;
        // Provider snapshots are current account evidence, not attempt history.
        let snapshot_provider = crate::providers::Provider::for_usage_provider(provider)
            .map(|p| p.usage_snapshot_key())
            .unwrap_or_else(|| provider.into());
        tx.execute(
            "DELETE FROM provider_snapshots WHERE provider=?1 AND account=?2",
            params![snapshot_provider, account],
        )?;
        tx.execute(
            "DELETE FROM account_labels WHERE provider=?1 AND account=?2",
            params![provider, account],
        )?;
        tx.execute("DELETE FROM task_quota_grants WHERE json_extract(model,'$.provider')=?1 AND json_extract(model,'$.account')=?2", params![provider, account])?;
        persist_intent()?;
        tx.commit()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::{EffortSupport, ModelCapabilities, ModelId, Store};

    fn model(account: &str) -> ModelId {
        ModelId {
            provider: "openai".into(),
            account: account.into(),
            product: "codex".into(),
            model: "fixture".into(),
        }
    }
    fn catalog(accounts: &[&str]) -> Vec<ModelCapabilities> {
        accounts
            .iter()
            .map(|a| ModelCapabilities {
                model: model(a),
                effort: EffortSupport::Levels(vec!["high".into()]),
                default_effort: None,
                unavailable_efforts: vec![],
                speeds: vec![],
                unavailable_speeds: vec![],
            })
            .collect()
    }
    // The account the latest saved revision of a role names, as stored.
    fn saved_account(store: &Store, role: i64) -> String {
        store
            .db
            .query_row(
                "SELECT json_extract(r.data,'$.definition.model.account') FROM roles a JOIN role_revisions r ON r.role_id=a.id AND r.revision=a.revision WHERE a.id=?1",
                [role],
                |r| r.get(0),
            )
            .unwrap()
    }

    #[test]
    fn existing_tasks_keep_their_account_and_new_tasks_use_the_replacement() {
        let root = tempfile::tempdir().unwrap();
        let mut store = Store::open(&root.path().join("tasks.sqlite")).unwrap();
        let role = store.default_crew().unwrap().config.roles[0]
            .definition
            .unwrap();
        let both = [(
            "openai".to_owned(),
            vec!["personal".into(), "company".into()],
        )];
        store.sync_default_accounts(&both).unwrap();
        let mut definition = store.role_revision(role).unwrap().definition;
        definition.model = Some(model("personal"));
        definition.effort = Some("high".into());
        let current = store
            .roles()
            .unwrap()
            .into_iter()
            .find(|r| r.reference.id == role.id)
            .unwrap();
        store
            .update_role(
                current.reference,
                definition,
                &catalog(&["personal", "company"]),
            )
            .unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let task = store.create_task("work", workspace.path()).unwrap().id;
        let accounts = |store: &Store| {
            store
                .task_crew_revision(task)
                .unwrap()
                .config
                .selected_models()
                .unwrap()
                .into_iter()
                .filter(|m| m.provider == "openai")
                .map(|m| m.account)
                .collect::<Vec<_>>()
        };
        assert_eq!(accounts(&store), ["personal"]);
        // Upgrade a database created before per-task account selection.
        store
            .db
            .execute_batch("ALTER TABLE task_teams DROP COLUMN account_defaults")
            .unwrap();
        super::install(&store.db).unwrap();
        assert!(store
            .change_default_account("openai", "company", &catalog(&["company"]), None)
            .unwrap()
            .is_none());
        store.set_default_account("openai", "personal").unwrap();
        let mut offered = catalog(&["company", "company"]);
        offered[0].model.model = "other".into();
        offered[1].effort = EffortSupport::Levels(vec!["low".into()]);
        let change = |confirmed: Option<&[super::MissingModelChoice]>| {
            store
                .change_default_account("openai", "company", &offered, confirmed)
                .unwrap()
        };
        let mut preview = change(None).unwrap();
        assert!(!preview[0]
            .affected
            .iter()
            .any(|s| s.starts_with(&format!("Task #{task} ·"))));
        assert!(preview[0].model_offered);
        let absent = store
            .change_default_account("openai", "company", &offered[..1], None)
            .unwrap()
            .unwrap();
        assert!(!absent[0].model_offered);
        assert_eq!(preview[0].alternatives, ["other"]);
        assert_eq!(accounts(&store), ["personal"]);
        assert_eq!(change(Some(&preview)), Some(preview.clone()));
        assert_eq!(accounts(&store), ["personal"]);
        assert_eq!(
            store
                .change_default_account("openai", "company", &offered[..1], Some(&absent))
                .unwrap(),
            Some(absent.clone())
        );
        assert_eq!(accounts(&store), ["personal"]);
        preview[0].replacement = Some("not offered".into());
        assert!(change(Some(&preview)).is_some());
        preview[0].replacement = Some("other".into());
        // An account refresh can change the offer while the dialog is open.
        assert_eq!(
            store
                .change_default_account("openai", "company", &offered[..1], Some(&preview))
                .unwrap(),
            Some(absent)
        );
        assert_eq!(accounts(&store), ["personal"]);
        assert!(change(Some(&preview)).is_none());
        let models = |store: &Store| {
            store
                .task_crew_revision(task)
                .unwrap()
                .config
                .selected_models()
                .unwrap()
        };
        assert!(models(&store).contains(&model("personal")));
        let next_space = tempfile::tempdir().unwrap();
        let next = store.create_task("new", next_space.path()).unwrap().id;
        let next_models = || {
            store
                .task_crew_revision(next)
                .unwrap()
                .config
                .selected_models()
                .unwrap()
        };
        assert!(next_models()
            .iter()
            .any(|m| m.model == "other" && m.account == "company"));
        store
            .change_default_account("openai", "personal", &catalog(&["personal"]), None)
            .unwrap();
        assert!(models(&store).contains(&model("personal")));
        assert!(next_models()
            .iter()
            .any(|m| m.model == "other" && m.account == "company"));
        store.set_default_account("openai", "company").unwrap();
        assert_eq!(accounts(&store), ["personal"]);
    }

    #[test]
    fn saved_models_follow_the_default_account_unless_fixed_to_another() {
        let root = tempfile::tempdir().unwrap();
        let mut store = Store::open(&root.path().join("tasks.sqlite")).unwrap();
        let roles = store.default_crew().unwrap().config.roles;
        let (first, second) = (roles[0].definition.unwrap(), roles[1].definition.unwrap());
        let catalog = catalog(&["personal", "company"]);
        let fix = |store: &mut Store, role, account: &str| {
            let mut definition = store.role_revision(role).unwrap().definition;
            definition.model = Some(model(account));
            definition.effort = Some("high".into());
            let current = store
                .roles()
                .unwrap()
                .into_iter()
                .find(|r| r.reference.id == role.id)
                .unwrap();
            store
                .update_role(current.reference, definition, &catalog)
                .unwrap();
        };
        fix(&mut store, first, "personal");
        fix(&mut store, second, "company");
        let old = store.roles().unwrap()[0].reference;
        // The first connected account becomes the default; models on it follow it.
        store
            .sync_default_accounts(&[("openai".into(), vec!["personal".into()])])
            .unwrap();
        assert_eq!(saved_account(&store, first.id), "");
        assert_eq!(saved_account(&store, second.id), "company");
        assert_eq!(
            store.role_revision(old).unwrap().definition.model,
            Some(model("personal"))
        );
        // A later connection keeps the default.
        let both = [(
            "openai".to_owned(),
            vec!["company".into(), "personal".into()],
        )];
        store.sync_default_accounts(&both).unwrap();
        assert_eq!(store.default_accounts().unwrap()["openai"], "personal");
        // Make default changes only which account the followers run on.
        store.set_default_account("openai", "company").unwrap();
        let account = |store: &Store, id: i64| {
            store
                .roles()
                .unwrap()
                .into_iter()
                .find(|r| r.reference.id == id)
                .unwrap()
                .definition
                .model
                .unwrap()
                .account
        };
        assert_eq!(account(&store, first.id), "company");
        assert_eq!(account(&store, second.id), "company");
        // Back on personal, the follower moves with it and the role fixed to
        // company stays there.
        store.set_default_account("openai", "personal").unwrap();
        assert_eq!(account(&store, first.id), "personal");
        assert_eq!(account(&store, second.id), "company");
        // Removing the default account hands the default to one that remains,
        // and the followers move with it; with no account left there is none.
        store
            .sync_default_accounts(&[("openai".into(), vec!["company".into()])])
            .unwrap();
        assert_eq!(store.default_accounts().unwrap()["openai"], "company");
        assert_eq!(account(&store, first.id), "company");
        store.sync_default_accounts(&[]).unwrap();
        assert!(store.default_accounts().unwrap().is_empty());
        assert_eq!(account(&store, first.id), "");
        store
            .sync_default_accounts(&[("openai".into(), vec!["personal".into()])])
            .unwrap();
        let task_team = store.default_crew().unwrap();
        assert!(task_team
            .config
            .roles
            .iter()
            .filter_map(|r| match &r.execution.model {
                Some(crate::Preference::Fixed(m)) => Some(m.account.clone()),
                _ => None,
            })
            .all(|a| !a.is_empty()));
    }
}
