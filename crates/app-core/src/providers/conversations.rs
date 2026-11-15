//! Provider conversations a permanently deleted task leaves behind.
//! Historical Antigravity profiles and snapshots are removed as files, without a
//! CLI, after owned-path checks; a snapshot another task shares stays.
use super::Client;
use crate::Store;
use anyhow::{ensure, Result};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::Path;

/// Retires the provider conversations recorded for a task marked for
/// permanent deletion: Codex deletes its threads through its official API.
/// Claude keeps its saved conversations. A retry can safely repeat partial work.
pub(crate) fn purge(
    store: &mut Store,
    task_id: i64,
    workspace: &Path,
    clients: &[Client],
) -> Result<()> {
    crate::codex::cleanup::purge(store, task_id, workspace, clients)
}

/// Removes historical Antigravity task profiles without launching a CLI.
/// Current providers keep their profiles per account, not per task.
pub(crate) fn remove_profiles(store: &mut Store, task_id: i64) -> Result<()> {
    let mut directory = store.path.as_os_str().to_owned();
    directory.push(".gemini");
    let directory = std::path::PathBuf::from(directory);
    if !directory.try_exists()? {
        return Ok(());
    }
    ensure!(
        directory.canonicalize()? == directory,
        "The Antigravity conversation storage path changed"
    );
    let tx = store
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
