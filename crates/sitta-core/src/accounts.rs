//! Account removal edits current settings only; task and attempt history is immutable.
use crate::{store::*, *};
use anyhow::{ensure, Context, Result};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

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
    RoleConversation {
        role: RoleRef,
        name: String,
        model: ModelId,
    },
    CrewModel {
        crew: ExecutionRef,
        name: String,
        model: ModelId,
    },
    CrewRoleModel {
        crew: ExecutionRef,
        crew_name: String,
        role: String,
        role_name: String,
        inherited: bool,
        model: ModelId,
    },
    CrewConversation {
        crew: ExecutionRef,
        crew_name: String,
        role: String,
        role_name: String,
        model: ModelId,
    },
    CrewFunctionModel {
        crew: ExecutionRef,
        crew_name: String,
        function: String,
        name: String,
        model: ModelId,
    },
}

fn matches(model: &ModelId, provider: &str, account: &str) -> bool {
    model.provider == provider && model.account == account
}

fn fixed(value: &Preference<ModelId>) -> Option<&ModelId> {
    match value {
        Preference::Fixed(model) => Some(model),
        Preference::Sitta => None,
    }
}

impl ExecutionConfig {
    /// Effective choices, including legacy functions and task-local switches.
    pub fn selected_models(&self) -> Result<Vec<ModelId>> {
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
            if role.conversation.is_some() && self.orchestrator.as_deref() == Some(&role.id) {
                functions.push(Some(LEAD_CONVERSATION_FUNCTION));
            }
            for function in functions {
                if let Preference::Fixed(model) =
                    self.execution_preferences(&role.id, function)?.model
                {
                    if !models.contains(&model) {
                        models.push(model);
                    }
                }
            }
        }
        Ok(models)
    }
}

fn roles(db: &Connection) -> Result<Vec<RoleRevision>> {
    db.prepare("SELECT r.data FROM roles a JOIN role_revisions r ON r.role_id=a.id AND r.revision=a.revision WHERE a.deleted=0 ORDER BY a.id")?
        .query_map([], |r| r.get::<_, String>(0))?.map(|r| decode(r?)).collect()
}

fn teams(db: &Connection) -> Result<Vec<ExecutionSnapshot>> {
    db.prepare("SELECT id,revision FROM teams WHERE deleted=0 AND ad_hoc=0 ORDER BY id")?
        .query_map([], |r| {
            Ok(ExecutionRef {
                id: r.get(0)?,
                revision: r.get(1)?,
            })
        })?
        .map(|r| crate::teams::revision(db, r?))
        .collect()
}

fn uses(db: &Connection, provider: &str, account: &str) -> Result<Vec<AccountUse>> {
    let mut uses = Vec::new();
    let belongs = |model: &&ModelId| matches(model, provider, account);
    for role in roles(db)? {
        if let Some(model) = role.definition.model.as_ref().filter(belongs) {
            uses.push(AccountUse::RoleModel {
                role: role.reference,
                name: role.definition.name.clone(),
                model: model.clone(),
            });
        }
        if let Some(model) = role
            .definition
            .conversation
            .as_ref()
            .map(|c| &c.model)
            .filter(belongs)
        {
            uses.push(AccountUse::RoleConversation {
                role: role.reference,
                name: role.definition.name,
                model: model.clone(),
            });
        }
    }
    for team in teams(db)? {
        let crew = team.reference;
        let config = team.config;
        if let Some(model) = fixed(&config.preferences.model).filter(belongs) {
            uses.push(AccountUse::CrewModel {
                crew,
                name: config.name.clone(),
                model: model.clone(),
            });
        }
        for role in &config.roles {
            if let Some(model) = role
                .execution
                .model
                .as_ref()
                .and_then(fixed)
                .filter(belongs)
            {
                uses.push(AccountUse::CrewRoleModel {
                    crew,
                    crew_name: config.name.clone(),
                    role: role.id.clone(),
                    role_name: role.name.clone(),
                    inherited: role.inherits_role_model,
                    model: model.clone(),
                });
            }
            if let Some(model) = role.conversation.as_ref().map(|c| &c.model).filter(belongs) {
                uses.push(AccountUse::CrewConversation {
                    crew,
                    crew_name: config.name.clone(),
                    role: role.id.clone(),
                    role_name: role.name.clone(),
                    model: model.clone(),
                });
            }
        }
        for function in &config.functions {
            if let Some(model) = function
                .execution
                .as_ref()
                .and_then(|e| e.model.as_ref())
                .and_then(fixed)
                .filter(belongs)
            {
                uses.push(AccountUse::CrewFunctionModel {
                    crew,
                    crew_name: config.name.clone(),
                    function: function.id.clone(),
                    name: function.name.clone(),
                    model: model.clone(),
                });
            }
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

pub(crate) fn capture_labels(
    db: &Connection,
    task_id: i64,
    config: &ExecutionConfig,
) -> Result<()> {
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
    /// Settings are authoritative; synchronize current labels without touching history.
    pub fn set_account_labels(&self, labels: &[AccountLabel]) -> Result<()> {
        let tx = self.db.unchecked_transaction()?;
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

    pub fn account_uses(&self, provider: &str, account: &str) -> Result<Vec<AccountUse>> {
        let tx = self.db.unchecked_transaction()?;
        uses(&tx, provider, account)
    }

    /// The host persists its removal intent before commit, then removes settings
    /// and its managed profile. Replaying this transaction is idempotent.
    pub fn remove_account_models(
        &mut self,
        provider: &str,
        account: &str,
        expected: Option<&[AccountUse]>,
        persist_intent: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(expected) = expected {
            ensure!(
                uses(&tx, provider, account)? == expected,
                "Account uses changed. Review them again before removing the account."
            );
        }
        let mut revisions = BTreeMap::new();
        for mut role in roles(&tx)? {
            let before = role.definition.clone();
            if role
                .definition
                .model
                .as_ref()
                .is_some_and(|m| matches(m, provider, account))
            {
                role.definition.model = None;
            }
            if role
                .definition
                .conversation
                .as_ref()
                .is_some_and(|c| matches(&c.model, provider, account))
            {
                role.definition.conversation = None;
            }
            if role.definition == before {
                continue;
            }
            role.reference.revision = role
                .reference
                .revision
                .checked_add(1)
                .context("role revision overflow")?;
            tx.execute(
                "INSERT INTO role_revisions VALUES(?1,?2,?3)",
                params![role.reference.id, role.reference.revision, encode(&role)?],
            )?;
            tx.execute(
                "UPDATE roles SET revision=?2 WHERE id=?1",
                params![role.reference.id, role.reference.revision],
            )?;
            revisions.insert(role.reference.id, role.reference);
        }
        let clear = |value: &mut Preference<ModelId>| {
            if fixed(value).is_some_and(|m| matches(m, provider, account)) {
                *value = Preference::Sitta;
            }
        };
        for team in teams(&tx)? {
            let mut config = team.config.clone();
            clear(&mut config.preferences.model);
            for member in &mut config.roles {
                if let Some(model) = &mut member.execution.model {
                    clear(model);
                }
                if member
                    .conversation
                    .as_ref()
                    .is_some_and(|c| matches(&c.model, provider, account))
                {
                    member.conversation = None;
                }
                if let Some(reference) = member.definition.and_then(|r| revisions.get(&r.id)) {
                    member.definition = Some(*reference);
                }
            }
            for function in &mut config.functions {
                if let Some(model) = function.execution.as_mut().and_then(|e| e.model.as_mut()) {
                    clear(model);
                }
            }
            if config != team.config {
                crate::teams::write_revision(&tx, team.reference, config)?;
            }
        }
        // Provider snapshots are current account evidence, not attempt history.
        let snapshot_provider = if provider == "google" {
            "google:antigravity-cli"
        } else {
            provider
        };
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
#[test]
fn v34_adds_account_names_without_backfilling_old_tasks() -> Result<()> {
    let root = tempfile::tempdir()?;
    let path = root.path().join("tasks.sqlite");
    let workspace = root.path().join("workspace");
    std::fs::create_dir(&workspace)?;
    let mut store = Store::open(&path)?;
    let task = store.create_task("Historical task", &workspace)?;
    store.db.execute_batch(
        "DROP TABLE task_account_labels; DROP TABLE account_labels; PRAGMA user_version=33;",
    )?;
    drop(store);
    let store = Store::open(&path)?;
    assert_eq!(
        store
            .db
            .pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))?,
        35
    );
    assert!(store.report(task.id)?.account_labels.is_empty());
    assert!(!store
        .db
        .prepare("SELECT * FROM chat_workspaces")?
        .exists([])?);
    store.set_account_labels(&[])?;
    Ok(())
}
