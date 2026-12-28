//! Files attached to a task or a new-task draft, copied into private app storage with their
//! hash and name so later changes to the source never reach the model. Only the attachments a
//! new task selected go into its first input. Draft files no task claimed are removed after the
//! trash retention period. Task composer copies are removable only until a
//! send reserves them. Saved messages and retries can still use them after that.
use crate::{store, Store};
use anyhow::{ensure, Context, Result};
use rusqlite::{params, Connection, TransactionBehavior};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

// Provider input and older thread records join the body and saved file list here.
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
    // Older copies may already be in a message. Never infer that they are unused.
    #[serde(default)]
    task_draft: bool,
}

/// A task and its first attachments commit together, before checkout starts.
#[derive(Clone, Copy)]
pub struct InitialRequest<'a> {
    pub text: &'a str,
    pub attachments: &'a [String],
}

impl<'a> From<&'a str> for InitialRequest<'a> {
    fn from(text: &'a str) -> Self {
        Self {
            text,
            attachments: &[],
        }
    }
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
fn attachment_text(
    db: &Connection,
    task: Option<i64>,
    ids: &[String],
    reserve: bool,
) -> Result<String> {
    let mut seen = std::collections::BTreeSet::new();
    let mut files = Vec::new();
    for id in ids {
        ensure!(seen.insert(id), "An attachment was selected more than once");
        let mut attachment = read(db, id)?;
        ensure!(
            (!reserve && attachment.task_id.is_none()) || attachment.task_id == task,
            "The attachment belongs to another task"
        );
        if reserve && attachment.task_draft {
            attachment.task_draft = false;
            db.execute(
                "UPDATE attachments SET data=?2 WHERE id=?1",
                params![id, store::encode(&attachment)?],
            )?;
        }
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
/// Clone `input` to the new file `path`, private to this user and dated now
/// so draft cleanup ages it from the import, not from the source's date.
fn clone_file(input: &File, path: &Path) -> std::io::Result<File> {
    let name = std::ffi::CString::new(path.as_os_str().as_bytes())?;
    // SAFETY: input is an open descriptor and name is a NUL-terminated path.
    if unsafe { libc::fclonefileat(input.as_raw_fd(), libc::AT_FDCWD, name.as_ptr(), 0) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    let opened = (|| {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(path)?;
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
        file.set_modified(std::time::SystemTime::now())?;
        Ok(file)
    })();
    if opened.is_err() {
        let _ = fs::remove_file(path);
    }
    opened
}

/// Read `input` to its end, writing each block to `output` when given, and
/// return its SHA-256 and length.
fn hashed(input: &mut File, mut output: Option<&mut File>) -> Result<(String, u64)> {
    let mut hash = Sha256::new();
    let mut bytes = 0_u64;
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let count = input.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        hash.update(&buffer[..count]);
        if let Some(output) = output.as_deref_mut() {
            output.write_all(&buffer[..count])?;
        }
        bytes = bytes
            .checked_add(count as u64)
            .context("The attachment is too large")?;
    }
    Ok((format!("{:x}", hash.finalize()), bytes))
}

fn remove(root: &Path, attachment: &Attachment) -> Result<()> {
    ensure!(
        attachment.path.parent() == Some(root)
            && attachment.path.file_name().and_then(|v| v.to_str()) == Some(attachment.id.as_str()),
        "The attachment path changed"
    );
    remove_file_if_present(&attachment.path)
}
fn gone(error: &std::io::Error) -> bool {
    error.kind() == std::io::ErrorKind::NotFound
}
fn remove_file_if_present(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Err(error) if !gone(&error) => Err(error.into()),
        _ => Ok(()),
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
        let mut builder = tempfile::Builder::new();
        builder.prefix("attachment-").suffix(&suffix);
        // On APFS a clone shares the source's blocks until either side
        // changes, so even a large file costs no copy time or space, and later
        // edits to the source still never reach the saved file. Another volume
        // or file system copies instead.
        let ((sha256, bytes), temporary) =
            match builder.make_in(&directory, |path| clone_file(&input, path)) {
                Ok(mut file) => (hashed(file.as_file_mut(), None)?, file),
                Err(_) => {
                    let mut file = builder.tempfile_in(&directory)?;
                    (hashed(&mut input, Some(file.as_file_mut()))?, file)
                }
            };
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
            sha256,
            created_ms: store::now()?,
            task_draft: task_id.is_some(),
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
    /// Reconcile a reopened composer with unclaimed copies still on disk.
    pub fn draft_attachment_ids(&self, draft: &str) -> Result<Vec<String>> {
        let cutoff = store::now()?.saturating_sub(crate::trash::RETENTION_MS);
        let mut query = self
            .db
            .prepare("SELECT data FROM attachments WHERE task_id IS NULL AND draft_id=?1")?;
        let mut ids = Vec::new();
        for row in query.query_map([draft], |row| row.get::<_, String>(0))? {
            let file: Attachment = store::decode(row?)?;
            if file.created_ms < cutoff {
                continue;
            }
            match file.path.symlink_metadata() {
                Ok(meta) if meta.is_file() && meta.len() == file.bytes => ids.push(file.id),
                Ok(_) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
        Ok(ids)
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
        attachment_text(&self.db, task, ids, false)
    }
    /// The composer previews the suffix without reserving the copies. Before
    /// handing it to a send, protect all its files together, including retries.
    pub fn prepare_attachment_input(&mut self, task: i64, ids: &[String]) -> Result<String> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let text = attachment_text(&tx, Some(task), ids, true)?;
        tx.commit()?;
        Ok(text)
    }

    pub fn claim_attachments(&mut self, task: i64, ids: &[String]) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        claim(&tx, task, ids)?;
        tx.commit()?;
        Ok(())
    }
    #[cfg(test)]
    fn claim_initial_attachments(&mut self, task: i64, ids: &[String]) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        claim_initial(&tx, task, ids)?;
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
    /// The check, row and file go together: a task cannot claim the draft
    /// between them, and a failed removal keeps both the row and the file.
    pub fn discard_draft_attachment(&mut self, id: &str, draft: &str) -> Result<()> {
        self.discard_attachment(id, None, Some(draft))
    }
    pub fn discard_task_draft_attachment(&mut self, id: &str, task: i64) -> Result<()> {
        self.discard_attachment(id, Some(task), None)
    }
    fn discard_attachment(
        &mut self,
        id: &str,
        task: Option<i64>,
        draft: Option<&str>,
    ) -> Result<()> {
        let directory = root(self)?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let attachment = read(&tx, id)?;
        ensure!(
            attachment.task_id == task,
            "The attachment belongs to another task"
        );
        if task.is_some() {
            if !attachment.task_draft {
                return Ok(());
            }
        } else {
            ensure!(
                attachment.draft_id.as_deref() == draft,
                "Only this draft's unsent attachment can be removed"
            );
        }
        #[cfg(test)]
        tests::before_removal(id);
        tx.execute("DELETE FROM attachments WHERE id=?1", [id])?;
        remove(&directory, &attachment)?;
        tx.commit()?;
        Ok(())
    }
    /// Remove expired draft files and untracked files. A bad entry is added to
    /// `errors` and skipped so the rest of maintenance still runs.
    pub(crate) fn purge_abandoned_attachments(&mut self, errors: &mut Vec<String>) -> Result<()> {
        let directory = root(self)?;
        let cutoff = store::now()?.saturating_sub(crate::trash::RETENTION_MS);
        let mut q=self.db.prepare("SELECT data FROM attachments WHERE task_id IS NULL AND json_extract(data,'$.created_ms')<?1")?;
        let expired = q
            .query_map([cutoff], |r| r.get::<_, String>(0))?
            .map(|raw| store::decode::<Attachment>(raw?))
            .collect::<Result<Vec<_>>>()?;
        drop(q);
        for attachment in expired {
            #[cfg(test)]
            tests::before_removal(&attachment.id);
            if let Err(e) = self.purge_expired_draft(&directory, &attachment) {
                errors.push(format!("Attachment {} cleanup: {e:#}", attachment.id));
            }
        }
        // Crash-only files have no row; leave recent ones alone while an import
        // might still be committing on another connection.
        for entry in fs::read_dir(&directory)? {
            let entry = match entry {
                Ok(entry) => entry,
                Err(e) => {
                    errors.push(format!("Attachment cleanup: {e:#}"));
                    continue;
                }
            };
            if let Err(e) = self.purge_untracked_attachment(&entry, cutoff) {
                let id = entry.file_name();
                errors.push(format!(
                    "Attachment {} cleanup: {e:#}",
                    id.to_string_lossy()
                ));
            }
        }
        Ok(())
    }
    /// A task can claim the draft after the expired list was read; the claim
    /// and this removal exclude each other, and a claimed draft stays.
    fn purge_expired_draft(&mut self, directory: &Path, attachment: &Attachment) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if tx.execute(
            "DELETE FROM attachments WHERE id=?1 AND task_id IS NULL",
            [&attachment.id],
        )? == 0
        {
            return Ok(());
        }
        // A refused removal rolls back, so the file is never orphaned.
        remove(directory, attachment)?;
        tx.commit()?;
        Ok(())
    }
    fn purge_untracked_attachment(&self, entry: &fs::DirEntry, cutoff: i64) -> Result<()> {
        if !entry.file_type()?.is_file() {
            return Ok(());
        }
        let tracked: bool = self
            .db
            .prepare_cached("SELECT EXISTS(SELECT 1 FROM attachments WHERE id=?1)")?
            .query_row([entry.file_name().to_string_lossy()], |r| r.get(0))?;
        if tracked {
            return Ok(());
        }
        // An entry removed since `read_dir` listed it is already gone.
        let metadata = match entry.metadata() {
            Err(error) if gone(&error) => return Ok(()),
            metadata => metadata?,
        };
        let modified = metadata
            .modified()?
            .duration_since(std::time::UNIX_EPOCH)?
            .as_millis();
        if modified < cutoff as u128 {
            remove_file_if_present(&entry.path())?;
        }
        Ok(())
    }
}

pub(crate) fn claim_initial(tx: &Connection, task: i64, ids: &[String]) -> Result<()> {
    for id in ids {
        let mut file = read(tx, id)?;
        ensure!(
            file.task_id.is_none(),
            "The attachment belongs to another task"
        );
        // task_id owns the file. Keep the source draft only to undo a cancelled creation.
        file.task_id = Some(task);
        tx.execute(
            "UPDATE attachments SET task_id=?2,data=?3 WHERE id=?1",
            params![id, task, store::encode(&file)?],
        )?;
        tx.execute(
            "INSERT INTO initial_attachments(task_id,attachment_id) VALUES(?1,?2)",
            params![task, id],
        )?;
    }
    Ok(())
}

pub(crate) fn return_initial(tx: &Connection, task: i64) -> Result<()> {
    let mut q = tx.prepare("SELECT attachment_id FROM initial_attachments WHERE task_id=?1")?;
    for id in q.query_map([task], |r| r.get::<_, String>(0))? {
        let id = id?;
        let mut file = read(tx, &id)?;
        ensure!(
            file.task_id == Some(task) && file.draft_id.is_some(),
            "Cannot return the attachment to its draft"
        );
        file.task_id = None;
        tx.execute(
            "UPDATE attachments SET task_id=NULL,data=?2 WHERE id=?1",
            params![id, store::encode(&file)?],
        )?;
    }
    tx.execute("DELETE FROM initial_attachments WHERE task_id=?1", [task])?;
    Ok(())
}

/// Move draft attachments to `task`; one already on it stays.
fn claim(tx: &Connection, task: i64, ids: &[String]) -> Result<()> {
    store::task(tx, task)?;
    for id in ids {
        let mut attachment = read(tx, id)?;
        ensure!(
            attachment.task_id.is_none() || attachment.task_id == Some(task),
            "The attachment belongs to another task"
        );
        attachment.task_id = Some(task);
        attachment.task_draft = false;
        attachment.draft_id = None;
        tx.execute(
            "UPDATE attachments SET task_id=?2,draft_id=NULL,data=?3 WHERE id=?1",
            params![id, task, store::encode(&attachment)?],
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    type Hook = Box<dyn FnOnce(&str)>;
    thread_local! {
        static BEFORE_REMOVAL: RefCell<Option<Hook>> = const { RefCell::new(None) };
    }
    /// Runs before a draft's file is removed: before the purge takes its
    /// write lock, and after the discard takes its own.
    pub(super) fn before_removal(id: &str) {
        if let Some(hook) = BEFORE_REMOVAL.with_borrow_mut(Option::take) {
            hook(id);
        }
    }

    #[test]
    fn only_unsent_task_copies_can_be_removed() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        let workspace = root.join("workspace");
        fs::create_dir(&workspace)?;
        let source = root.join("notes.txt");
        fs::write(&source, b"notes")?;
        let database = root.join("tasks.sqlite");
        let mut store = Store::open(&database)?;
        let task = store.create_task("Task", &workspace)?.id;
        let unused = store.import_attachment(&source, Some(task), None)?;
        let sent = store.import_attachment(&source, Some(task), None)?;
        let legacy = store.import_attachment(&source, Some(task), None)?;
        let initial = store.import_attachment(&source, None, Some("new"))?;
        let initial_ids = std::slice::from_ref(&initial.id);
        assert!(store.prepare_attachment_input(task, initial_ids).is_err());
        store.claim_initial_attachments(task, initial_ids)?;
        store.db.execute(
            "UPDATE attachments SET data=json_remove(data,'$.task_draft') WHERE id=?1",
            [&legacy.id],
        )?;
        let ids = std::slice::from_ref(&unused.id);
        store.attachment_input(Some(task), ids)?;
        assert!(store
            .prepare_attachment_input(task, &[unused.id.clone(), "missing".into()])
            .is_err());
        assert!(store
            .discard_task_draft_attachment(&unused.id, task + 1)
            .is_err());
        assert!(unused.path.exists());
        store.prepare_attachment_input(task, std::slice::from_ref(&sent.id))?;
        drop(store);
        let mut store = Store::open(&database)?;
        for file in [&unused, &sent, &legacy, &initial] {
            store.discard_task_draft_attachment(&file.id, task)?;
        }
        assert!(!unused.path.exists());
        assert!(store.attachment_input(Some(task), ids).is_err());
        assert_eq!(store.task_attachments(task)?.len(), 3);
        for path in [source, sent.path, legacy.path, initial.path] {
            assert_eq!(fs::read(path)?, b"notes");
        }
        Ok(())
    }

    #[test]
    fn a_draft_claimed_while_maintenance_purges_it_stays_with_its_task() -> Result<()> {
        let root = tempfile::tempdir()?;
        let root = root.path().canonicalize()?;
        let workspace = root.join("workspace");
        fs::create_dir(&workspace)?;
        let source = root.join("notes.txt");
        fs::write(&source, b"notes")?;
        let database = root.join("tasks.sqlite");
        let mut store = Store::open(&database)?;
        let task = store.create_task("Attached task", &workspace)?;
        let mut file = store.import_attachment(&source, None, Some("draft"))?;
        // The draft is past the retention window.
        file.created_ms = 0;
        store.db.execute(
            "UPDATE attachments SET data=?2 WHERE id=?1",
            params![file.id, store::encode(&file)?],
        )?;
        let id = file.id.clone();
        BEFORE_REMOVAL.with_borrow_mut(|slot| {
            *slot = Some(Box::new(move |_| {
                Store::open(&database)
                    .unwrap()
                    .claim_initial_attachments(task.id, &[id])
                    .unwrap();
            }));
        });
        let mut errors = Vec::new();
        store.purge_abandoned_attachments(&mut errors)?;
        assert!(errors.is_empty(), "{errors:?}");
        assert!(file.path.exists());
        assert!(store
            .initial_attachment_input(task.id)?
            .contains(file.path.to_str().unwrap()));
        Ok(())
    }

    #[test]
    fn a_draft_cannot_be_claimed_while_it_is_discarded() -> Result<()> {
        let root = tempfile::tempdir()?;
        let root = root.path().canonicalize()?;
        let workspace = root.join("workspace");
        fs::create_dir(&workspace)?;
        let source = root.join("notes.txt");
        fs::write(&source, b"notes")?;
        let database = root.join("tasks.sqlite");
        let mut store = Store::open(&database)?;
        let task = store.create_task("Attached task", &workspace)?;
        let file = store.import_attachment(&source, None, Some("draft"))?;
        let id = file.id.clone();
        BEFORE_REMOVAL.with_borrow_mut(|slot| {
            *slot = Some(Box::new(move |_| {
                let mut other = Store::open(&database).unwrap();
                other.db.busy_timeout(std::time::Duration::ZERO).unwrap();
                // The discard holds the write lock, so the claim cannot start.
                let error = other.claim_initial_attachments(task.id, &[id]).unwrap_err();
                assert!(format!("{error:#}").contains("locked"), "{error:#}");
            }));
        });
        store.discard_draft_attachment(&file.id, "draft")?;
        assert!(!file.path.exists());
        Ok(())
    }

    #[test]
    fn draft_recovery_skips_missing_expired_and_unrelated_files() -> Result<()> {
        let root = tempfile::tempdir()?;
        let root = root.path().canonicalize()?;
        let source = root.join("note.txt");
        fs::write(&source, "note")?;
        let mut store = Store::open(&root.join("tasks.sqlite"))?;
        let keep = store.import_attachment(&source, None, Some("draft"))?;
        store.import_attachment(&source, None, Some("other"))?;
        let missing = store.import_attachment(&source, None, Some("draft"))?;
        fs::remove_file(missing.path)?;
        let old = store.import_attachment(&source, None, Some("draft"))?;
        store.db.execute(
            "UPDATE attachments SET data=json_set(data,'$.created_ms',0) WHERE id=?1",
            [old.id],
        )?;
        assert_eq!(store.draft_attachment_ids("draft")?, [keep.id]);
        Ok(())
    }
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
    fn a_saved_copy_is_private_and_dated_from_its_import() -> Result<()> {
        let root = tempfile::tempdir()?;
        let root = root.path().canonicalize()?;
        let source = root.join("old.txt");
        fs::write(&source, b"old file")?;
        fs::set_permissions(&source, fs::Permissions::from_mode(0o644))?;
        File::options()
            .write(true)
            .open(&source)?
            .set_modified(std::time::UNIX_EPOCH)?;
        let mut store = Store::open(&root.join("tasks.sqlite"))?;
        let before = std::time::SystemTime::now() - std::time::Duration::from_secs(1);
        let file = store.import_attachment(&source, None, Some("draft"))?;
        let saved = fs::metadata(&file.path)?;
        assert_eq!(saved.permissions().mode() & 0o777, 0o600);
        // Draft cleanup ages files by this date, so it must not be the source's.
        assert!(saved.modified()? >= before);
        assert_eq!(fs::read(&file.path)?, b"old file");
        assert_eq!(file.sha256, format!("{:x}", Sha256::digest(b"old file")));
        assert_eq!(file.bytes, 8);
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

    #[cfg(target_os = "macos")]
    #[test]
    fn a_bad_draft_file_is_reported_without_blocking_trash_purge() -> Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir()?;
        let root = root.path().canonicalize()?;
        let workspace = root.join("workspace");
        fs::create_dir(&workspace)?;
        let mut store = Store::open(&root.join("tasks.sqlite"))?;
        let task = store.create_task("Expired task", &workspace)?;
        store.trash_task(task.id)?;
        store.expire_trashed(Some(task.id))?;
        // A row whose path left the attachment folder must not be deleted.
        let outside = root.join("user-file");
        fs::write(&outside, b"keep")?;
        let moved = Attachment {
            id: "moved".into(),
            task_id: None,
            draft_id: Some("draft".into()),
            name: "user-file".into(),
            path: outside.clone(),
            bytes: 4,
            sha256: String::new(),
            created_ms: 0,
            task_draft: false,
        };
        // An expired draft row whose file is already gone is simply removed.
        let directory = root.join("attachments");
        let vanished = Attachment {
            id: "vanished".into(),
            path: directory.join("vanished"),
            ..moved.clone()
        };
        for attachment in [&moved, &vanished] {
            store.db.execute(
                "INSERT INTO attachments(id,task_id,draft_id,data) VALUES(?1,NULL,'draft',?2)",
                params![attachment.id, store::encode(attachment)?],
            )?;
        }
        // An old untracked file the folder's permissions keep from removal.
        let orphan = directory.join("orphan");
        fs::create_dir_all(&directory)?;
        File::create(&orphan)?.set_modified(std::time::UNIX_EPOCH)?;
        fs::set_permissions(&directory, fs::Permissions::from_mode(0o500))?;
        let errors = store.purge_expired_tasks();
        fs::set_permissions(&directory, fs::Permissions::from_mode(0o700))?;
        let errors = errors?;
        assert_eq!(errors.len(), 2, "{errors:?}");
        assert!(errors[0].starts_with("Attachment moved cleanup: The attachment path changed"));
        assert!(errors[1].starts_with("Attachment orphan cleanup:"));
        assert!(store.trashed_tasks(None, 50)?.is_empty());
        assert_eq!(fs::read(&outside)?, b"keep");
        assert!(orphan.exists());
        let ids = store
            .db
            .prepare("SELECT id FROM attachments ORDER BY id")?
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        assert_eq!(ids, ["moved"]);
        Ok(())
    }
}
