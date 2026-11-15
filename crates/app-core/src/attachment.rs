//! Files attached to a task or a new-task draft, copied into private app storage with their
//! hash and name so later changes to the source never reach the model. Only the attachments a
//! new task selected go into its first input. Draft files no task claimed are removed after the
//! trash retention period.
use crate::{store, Store};
use anyhow::{ensure, Context, Result};
use rusqlite::{params, Connection, TransactionBehavior};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

// Joins a sent message to the list of files saved with it; the page splits
// the message there (`attachedMessage` in rows.tsx).
pub(crate) const ATTACHED_FILES: &str = "\n\nAttached files (saved local copies):\n";

/// Files are copied into private app storage before their path is given to a
/// model. Image paste callers first save a local file, then use the same import.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Attachment {
    pub id: String,
    pub task_id: Option<i64>,
    pub draft_id: Option<String>,
    pub name: String,
    pub path: PathBuf,
    pub bytes: u64,
    pub sha256: String,
    pub created_ms: i64,
}

pub(crate) fn install(db: &Connection) -> Result<()> {
    db.execute_batch("CREATE TABLE IF NOT EXISTS attachments(id TEXT PRIMARY KEY,task_id INTEGER REFERENCES tasks(id) ON DELETE CASCADE,draft_id TEXT,data TEXT NOT NULL); CREATE INDEX IF NOT EXISTS attachments_task ON attachments(task_id); CREATE TABLE IF NOT EXISTS initial_attachments(task_id INTEGER NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,attachment_id TEXT NOT NULL REFERENCES attachments(id) ON DELETE CASCADE,PRIMARY KEY(task_id,attachment_id));")?;
    Ok(())
}
fn read(db: &Connection, id: &str) -> Result<Attachment> {
    store::decode(
        db.query_row("SELECT data FROM attachments WHERE id=?1", [id], |r| {
            r.get(0)
        })
        .context("The attachment was not found")?,
    )
}
fn root(store: &Store) -> Result<PathBuf> {
    let parent = store
        .path
        .parent()
        .context("App data has no parent")?
        .join("attachments");
    fs::create_dir_all(&parent)?;
    ensure!(
        parent.canonicalize()? == parent,
        "The attachment directory is a symbolic link"
    );
    Ok(parent)
}
fn remove(root: &Path, attachment: &Attachment) -> Result<()> {
    ensure!(
        attachment.path.parent() == Some(root)
            && attachment.path.file_name().and_then(|v| v.to_str()) == Some(attachment.id.as_str()),
        "The attachment path changed"
    );
    match fs::remove_file(&attachment.path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}
impl Store {
    pub fn import_attachment(
        &mut self,
        source: &Path,
        task_id: Option<i64>,
        draft_id: Option<&str>,
    ) -> Result<Attachment> {
        ensure!(
            task_id.is_some() != draft_id.is_some(),
            "Select a task or a new-task draft for this attachment"
        );
        if let Some(task_id) = task_id {
            self.task(task_id)?;
        }
        if let Some(draft) = draft_id {
            ensure!(
                !draft.is_empty()
                    && draft.len() <= 128
                    && draft
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b)),
                "The attachment draft ID is invalid"
            );
        }
        let mut input = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(source)?;
        ensure!(input.metadata()?.is_file(), "Attach a regular file");
        let directory = root(self)?;
        let suffix = source
            .extension()
            .and_then(|s| s.to_str())
            .filter(|s| s.len() <= 32 && s.bytes().all(|b| b.is_ascii_alphanumeric()))
            .map(|s| format!(".{s}"))
            .unwrap_or_default();
        let mut temporary = tempfile::Builder::new()
            .prefix("attachment-")
            .suffix(&suffix)
            .tempfile_in(&directory)?;
        let mut hash = Sha256::new();
        let mut bytes = 0_u64;
        let mut buffer = [0_u8; 64 * 1024];
        loop {
            let count = input.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            hash.update(&buffer[..count]);
            temporary.write_all(&buffer[..count])?;
            bytes = bytes
                .checked_add(count as u64)
                .context("The attachment is too large")?;
        }
        temporary.as_file().sync_all()?;
        let path = temporary.path().to_path_buf();
        let attachment = Attachment {
            id: path
                .file_name()
                .and_then(|v| v.to_str())
                .context("The attachment path is invalid")?
                .into(),
            task_id,
            draft_id: draft_id.map(str::to_owned),
            name: source
                .file_name()
                .context("The attachment name is missing")?
                .to_string_lossy()
                .into_owned(),
            path,
            bytes,
            sha256: format!("{:x}", hash.finalize()),
            created_ms: store::now()?,
        };
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(task_id) = task_id {
            store::task(&tx, task_id)?;
        }
        tx.execute(
            "INSERT INTO attachments(id,task_id,draft_id,data) VALUES(?1,?2,?3,?4)",
            params![
                attachment.id,
                task_id,
                draft_id,
                store::encode(&attachment)?
            ],
        )?;
        // Persist the file before its row: a failed commit leaves only an orphan
        // file, which draft maintenance can remove; no row points at missing data.
        let _ = temporary.keep()?;
        tx.commit()?;
        File::open(directory)?.sync_all()?;
        Ok(attachment)
    }
    pub fn task_attachments(&self, id: i64) -> Result<Vec<Attachment>> {
        self.task(id)?;
        let mut q = self
            .db
            .prepare("SELECT data FROM attachments WHERE task_id=?1 ORDER BY rowid")?;
        let result = q
            .query_map([id], |r| r.get::<_, String>(0))?
            .map(|r| store::decode(r?))
            .collect();
        result
    }
    pub fn attachment_input(&self, task: Option<i64>, ids: &[String]) -> Result<String> {
        let mut seen = std::collections::BTreeSet::new();
        let mut files = Vec::new();
        for id in ids {
            ensure!(seen.insert(id), "An attachment was selected more than once");
            let attachment = read(&self.db, id)?;
            ensure!(
                attachment.task_id.is_none() || attachment.task_id == task,
                "The attachment belongs to another task"
            );
            files.push(serde_json::json!({"name":attachment.name,"path":attachment.path,"sha256":attachment.sha256}));
        }
        if files.is_empty() {
            Ok(String::new())
        } else {
            Ok(format!(
                "{ATTACHED_FILES}{}",
                serde_json::to_string(&files)?
            ))
        }
    }
    pub fn claim_attachments(&mut self, task: i64, ids: &[String]) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        store::task(&tx, task)?;
        for id in ids {
            let mut attachment = read(&tx, id)?;
            ensure!(
                attachment.task_id.is_none() || attachment.task_id == Some(task),
                "The attachment belongs to another task"
            );
            attachment.task_id = Some(task);
            attachment.draft_id = None;
            tx.execute(
                "UPDATE attachments SET task_id=?2,draft_id=NULL,data=?3 WHERE id=?1",
                params![id, task, store::encode(&attachment)?],
            )?;
        }
        tx.commit()?;
        Ok(())
    }
    pub fn claim_initial_attachments(&mut self, task: i64, ids: &[String]) -> Result<()> {
        self.claim_attachments(task, ids)?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        for id in ids {
            tx.execute(
                "INSERT OR IGNORE INTO initial_attachments(task_id,attachment_id) VALUES(?1,?2)",
                params![task, id],
            )?;
        }
        tx.commit()?;
        Ok(())
    }
    pub(crate) fn initial_attachment_input(&self, task: i64) -> Result<String> {
        let mut q = self.db.prepare(
            "SELECT attachment_id FROM initial_attachments WHERE task_id=?1 ORDER BY rowid",
        )?;
        let ids = q
            .query_map([task], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        self.attachment_input(Some(task), &ids)
    }
    pub(crate) fn purge_task_attachments(&self, task: i64) -> Result<()> {
        let directory = root(self)?;
        let mut q = self
            .db
            .prepare("SELECT data FROM attachments WHERE task_id=?1")?;
        for raw in q.query_map([task], |r| r.get::<_, String>(0))? {
            remove(&directory, &store::decode::<Attachment>(raw?)?)?;
        }
        Ok(())
    }
    pub fn discard_draft_attachment(&mut self, id: &str, draft: &str) -> Result<()> {
        let attachment = read(&self.db, id)?;
        ensure!(
            attachment.task_id.is_none() && attachment.draft_id.as_deref() == Some(draft),
            "Only this draft's unsent attachment can be removed"
        );
        remove(&root(self)?, &attachment)?;
        self.db
            .execute("DELETE FROM attachments WHERE id=?1", [id])?;
        Ok(())
    }
    pub(crate) fn purge_abandoned_attachments(&mut self) -> Result<()> {
        let directory = root(self)?;
        let cutoff = store::now()?.saturating_sub(crate::trash::RETENTION_MS);
        let mut q=self.db.prepare("SELECT data FROM attachments WHERE task_id IS NULL AND json_extract(data,'$.created_ms')<?1")?;
        let expired = q
            .query_map([cutoff], |r| r.get::<_, String>(0))?
            .map(|raw| store::decode::<Attachment>(raw?))
            .collect::<Result<Vec<_>>>()?;
        drop(q);
        for attachment in expired {
            remove(&directory, &attachment)?;
            self.db
                .execute("DELETE FROM attachments WHERE id=?1", [attachment.id])?;
        }
        // Crash-only files have no row; leave recent ones alone while an import
        // might still be committing on another connection.
        for entry in fs::read_dir(&directory)? {
            let entry = entry?;
            if !entry.file_type()?.is_file() {
                continue;
            }
            let id = entry.file_name().to_string_lossy().into_owned();
            let tracked: bool = self.db.query_row(
                "SELECT EXISTS(SELECT 1 FROM attachments WHERE id=?1)",
                [&id],
                |r| r.get(0),
            )?;
            if tracked {
                continue;
            }
            let modified = entry
                .metadata()?
                .modified()?
                .duration_since(std::time::UNIX_EPOCH)?
                .as_millis();
            if modified < cutoff as u128 {
                fs::remove_file(entry.path())?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copied_attachments_survive_source_changes_reopen_and_archive_then_purge() -> Result<()> {
        let root = tempfile::tempdir()?;
        let root = root.path().canonicalize()?;
        let workspace = root.join("workspace");
        fs::create_dir(&workspace)?;
        let source = root.join("image.png");
        fs::write(&source, b"original image")?;
        let mut store = Store::open(&root.join("tasks.sqlite"))?;
        let first = store.create_task("Attached task", &workspace)?;
        let other = store.create_task("Other task", &workspace)?;
        let file = store.import_attachment(&source, None, Some("draft-1"))?;
        fs::write(&source, b"changed source")?;
        assert_eq!(fs::read(&file.path)?, b"original image");
        store.claim_initial_attachments(first.id, std::slice::from_ref(&file.id))?;
        assert!(store
            .attachment_input(Some(other.id), std::slice::from_ref(&file.id))
            .is_err());
        assert!(store.discard_draft_attachment(&file.id, "draft-1").is_err());
        store.set_task_archived(first.id, true)?;
        drop(store);
        let mut store = Store::open(&root.join("tasks.sqlite"))?;
        assert!(store.task_archived(first.id)?);
        assert!(store
            .initial_attachment_input(first.id)?
            .contains(file.path.to_str().unwrap()));
        assert_eq!(store.task_attachments(first.id)?[0].sha256, file.sha256);
        store.trash_task(first.id)?;
        assert!(file.path.exists());
        store.expire_trashed(Some(first.id))?;
        assert!(store.purge_expired_tasks()?.is_empty());
        assert!(!file.path.exists());
        assert!(source.exists());
        Ok(())
    }

    #[test]
    fn importing_links_and_removing_another_drafts_file_are_rejected() -> Result<()> {
        let root = tempfile::tempdir()?;
        let root = root.path().canonicalize()?;
        let source = root.join("source");
        fs::write(&source, b"file")?;
        let link = root.join("link");
        std::os::unix::fs::symlink(&source, &link)?;
        let mut store = Store::open(&root.join("tasks.sqlite"))?;
        assert!(store.import_attachment(&link, None, Some("draft")).is_err());
        let file = store.import_attachment(&source, None, Some("draft"))?;
        assert!(store.discard_draft_attachment(&file.id, "other").is_err());
        store.discard_draft_attachment(&file.id, "draft")?;
        assert!(!file.path.exists());
        assert_eq!(fs::read(source)?, b"file");
        Ok(())
    }
}
