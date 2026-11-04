//! The CLI owns durable conversation storage; the app owns profile lifetimes.
use super::{
    ensure, AntigravityState, Attempt, Outcome, Path, PathBuf, Result, StopEvidence, Store,
    TurnStatus, Usage,
};
use sha2::{Digest, Sha256};
use std::fs;
use std::os::unix::fs::DirBuilderExt;

pub(super) fn directory(store: &Store) -> PathBuf {
    let mut path = store.path.as_os_str().to_owned();
    path.push(".gemini");
    path.into()
}

pub(super) fn private_directory(path: &Path) -> Result<()> {
    match fs::DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            ensure!(
                fs::symlink_metadata(path)?.file_type().is_dir(),
                "The Antigravity storage path is not a directory"
            );
            Ok(())
        }
        Err(e) => Err(e.into()),
    }
}

pub(super) fn account_directory(store: &Store, account: &str) -> Result<PathBuf> {
    let base = directory(store);
    let account = base.join(format!("{:x}", Sha256::digest(account.as_bytes())));
    for path in [&base, &account] {
        private_directory(path)?;
        ensure!(
            path.canonicalize()? == *path,
            "The Antigravity profile path changed"
        );
    }
    Ok(account)
}

/// Each account owns task/lineage profiles. The task lease excludes concurrent
/// reuse; different tasks and roles never share mutable settings or hooks.
pub(super) fn profile_directory(
    store: &Store,
    task: i64,
    account: &str,
    profile: i64,
) -> Result<PathBuf> {
    ensure!(
        task > 0 && profile > 0,
        "Invalid Antigravity profile identity"
    );
    let task = account_directory(store, account)?.join(task.to_string());
    private_directory(&task)?;
    ensure!(
        task.canonicalize()? == task,
        "The Antigravity profile path changed"
    );
    Ok(task.join(profile.to_string()))
}

pub(super) fn previous(
    store: &Store,
    owner: &Attempt,
    cli_version: &str,
) -> Result<Option<AntigravityState>> {
    if !owner.assignment.writes_workspace
        && owner.question_for.is_none()
        && !crate::role_tools::is_lead(store, owner)?
    {
        return Ok(None);
    }
    let workspace = store.task(owner.task_id)?.workspace;
    let target = crate::providers::conversation_target::<AntigravityState>(store, owner)?;
    let mut query = store
        .db
        .prepare("SELECT data FROM attempts WHERE task_id=?1 AND id<?2 ORDER BY id DESC")?;
    let rows = query.query_map(rusqlite::params![owner.task_id, owner.id], |r| {
        r.get::<_, String>(0)
    })?;
    for raw in rows {
        let previous: Attempt = crate::store::decode(raw?)?;
        if !crate::providers::conversation_matches::<AntigravityState>(
            store,
            owner,
            &previous,
            target.as_deref(),
        )? {
            continue;
        }
        if previous.outcome != Some(Outcome::Succeeded)
            || !previous.stop.as_ref().is_some_and(StopEvidence::confirmed)
        {
            return Ok(None);
        }
        let state: Option<AntigravityState> = store.provider_state(previous.id)?;
        return Ok(state.filter(|s| {
            s.profile_id.is_some()
                && s.session_ready
                && s.session_workspace.as_ref() == Some(&workspace)
                && s.cli_version == cli_version
                && s.account == owner.assignment.model.account
                && s.isolation_verified
                && !s.protocol_failed
                && s.turn_status == Some(TurnStatus::Completed)
                && s.turn_id.is_some()
                && s.settled_turn == s.turn_id
                && s.fully_idle
                && s.usage_current
                && s.conversation_usage.is_some()
        }));
    }
    Ok(None)
}

pub(super) fn usage_since(total: &Usage, before: Option<&Usage>) -> Result<Usage> {
    let Some(before) = before else {
        return Ok(total.clone());
    };
    ensure!(
        total.model == before.model && total.meter == before.meter,
        "The resumed Antigravity usage belongs to a different conversation or model"
    );
    let delta = |value: Option<i64>, old: Option<i64>| -> Result<Option<i64>> {
        match (value, old) {
            (Some(value), Some(old)) => {
                ensure!(
                    value >= old,
                    "Resumed Antigravity usage is lower than the saved cumulative usage"
                );
                Ok(Some(value - old))
            }
            _ => Ok(None),
        }
    };
    let mut usage = total.clone();
    usage.input_tokens = delta(total.input_tokens, before.input_tokens)?;
    usage.output_tokens = delta(total.output_tokens, before.output_tokens)?;
    usage.cached_input_tokens = delta(total.cached_input_tokens, before.cached_input_tokens)?;
    usage.reasoning_output_tokens = delta(
        total.reasoning_output_tokens,
        before.reasoning_output_tokens,
    )?;
    Ok(usage)
}

impl Store {
    pub(crate) fn remove_trashed_antigravity_sessions(&mut self, task_id: i64) -> Result<()> {
        let directory = directory(self);
        if !directory.try_exists()? {
            return Ok(());
        }
        ensure!(
            directory.canonicalize()? == directory,
            "The Antigravity conversation storage path changed"
        );
        let tx = self
            .db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let purging: bool = tx.query_row(
            "SELECT purging FROM task_trash WHERE task_id=?1",
            [task_id],
            |r| r.get(0),
        )?;
        ensure!(purging, "The task is not marked for permanent deletion");
        let mut q = tx.prepare("SELECT DISTINCT json_extract(data,'$.assignment.model.account') FROM attempts WHERE task_id=?1 AND json_extract(data,'$.assignment.model.provider')='google'")?;
        let accounts = q
            .query_map([task_id], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(q);
        for account in accounts {
            let account = directory.join(format!("{:x}", Sha256::digest(account.as_bytes())));
            let task = account.join(task_id.to_string());
            if task.try_exists()? {
                ensure!(
                    task.canonicalize()? == task,
                    "The Antigravity task profile path changed"
                );
                // This task owns every lineage and child conversation here. No
                // provider database, journal or artifact filename is interpreted.
                fs::remove_dir_all(task)?;
            }
        }
        // Old releases owned these snapshots under the app's naming convention.
        // They are never restored, but must still expire with the task.
        let mut q = tx.prepare("SELECT DISTINCT json_extract(p.data,'$.session_id') FROM provider_states p JOIN attempts a ON a.id=p.attempt_id WHERE a.task_id=?1 AND json_extract(a.data,'$.assignment.model.provider')='google' AND json_extract(p.data,'$.profile_id') IS NULL AND json_extract(p.data,'$.session_id') IS NOT NULL")?;
        let sessions = q
            .query_map([task_id], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(q);
        for session in sessions {
            ensure!(
                !session.is_empty()
                    && session.len() <= 128
                    && session
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b)),
                "Invalid Antigravity conversation ID"
            );
            let shared: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM provider_states p JOIN attempts a ON a.id=p.attempt_id WHERE a.task_id<>?1 AND json_extract(p.data,'$.session_id')=?2)", rusqlite::params![task_id,session], |r| r.get(0))?;
            if shared {
                continue;
            }
            let path = directory.join(format!("{session}.db"));
            match fs::symlink_metadata(&path) {
                Ok(metadata) => {
                    ensure!(
                        metadata.is_file() && !metadata.file_type().is_symlink(),
                        "The Antigravity snapshot path changed"
                    );
                    fs::remove_file(path)?;
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
        }
        tx.commit()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resumed_usage_charges_only_new_tokens_and_rejects_regressions() {
        let before = Usage {
            meter: "gemini:conversation".into(),
            model: "model".into(),
            input_tokens: Some(200),
            output_tokens: Some(30),
            cached_input_tokens: Some(100),
            cache_creation_input_tokens: None,
            reasoning_output_tokens: Some(20),
            cost: None,
            is_final: false,
            context_tokens: None,
            context_window: None,
        };
        let total = Usage {
            input_tokens: Some(350),
            output_tokens: Some(45),
            cached_input_tokens: Some(150),
            reasoning_output_tokens: Some(25),
            ..before.clone()
        };
        let delta = super::usage_since(&total, Some(&before)).unwrap();
        assert_eq!(
            (
                delta.input_tokens,
                delta.output_tokens,
                delta.cached_input_tokens,
                delta.reasoning_output_tokens
            ),
            (Some(150), Some(15), Some(50), Some(5))
        );
        for invalid in [
            Usage {
                input_tokens: Some(199),
                ..total.clone()
            },
            Usage {
                output_tokens: Some(29),
                ..total.clone()
            },
            Usage {
                cached_input_tokens: Some(99),
                ..total.clone()
            },
            Usage {
                reasoning_output_tokens: Some(19),
                ..total.clone()
            },
            Usage {
                meter: "gemini:another".into(),
                ..total.clone()
            },
            Usage {
                model: "another".into(),
                ..total.clone()
            },
        ] {
            assert!(super::usage_since(&invalid, Some(&before)).is_err());
        }
        let unknown = Usage {
            reasoning_output_tokens: None,
            ..before
        };
        assert_eq!(
            super::usage_since(&total, Some(&unknown))
                .unwrap()
                .reasoning_output_tokens,
            None
        );
    }
}
