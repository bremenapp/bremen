//! Durable current-folder comparison. Hash all artifacts, retain bounded UTF-8
//! text once per content hash, and leave original files and Git indexes alone.
use crate::store;
use crate::store::WorkspaceRead;
use crate::Store;
use anyhow::{ensure, Result};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Read;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};

const TEXT_LIMIT: usize = 1024 * 1024;
const REPLY_TEXT_LIMIT: usize = 2 * TEXT_LIMIT;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceEntryKind {
    File,
    Directory,
    Symlink,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceFile {
    pub kind: WorkspaceEntryKind,
    pub mode: u32,
    pub size: u64,
    pub hash: String,
    pub text_available: bool,
    #[serde(skip)]
    pub(crate) identity: crate::workspace::FileIdentity,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreexistingGitChange {
    pub path: Vec<u8>,
    pub display_path: String,
    pub index_status: String,
    pub worktree_status: String,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceBaseline {
    pub captured_ms: i64,
    pub git: bool,
    pub preexisting_git_changes: Vec<PreexistingGitChange>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WorkspaceFileChange {
    pub path: Vec<u8>,
    pub display_path: String,
    pub before: Option<WorkspaceFile>,
    pub after: Option<WorkspaceFile>,
    pub before_text: Option<String>,
    pub after_text: Option<String>,
    pub text_omitted: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CurrentFolderChanges {
    // None explicitly means an older task has no recorded creation baseline.
    pub baseline: Option<WorkspaceBaseline>,
    pub changes: Vec<WorkspaceFileChange>,
}

type Manifest = BTreeMap<Vec<u8>, WorkspaceFile>;
fn relative(raw: &[u8]) -> Result<PathBuf> {
    let path = PathBuf::from(std::ffi::OsString::from_vec(raw.to_vec()));
    ensure!(
        !raw.is_empty() && path.components().all(|c| matches!(c, Component::Normal(_))),
        "invalid workspace artifact path"
    );
    Ok(path)
}
fn paths(root: &Path, dir: &Path, selected: &mut BTreeSet<PathBuf>) -> Result<()> {
    for entry in fs::read_dir(root.join(dir))? {
        let entry = entry?;
        if dir.as_os_str().is_empty() && entry.file_name() == ".git" {
            continue;
        }
        let path = dir.join(entry.file_name());
        let info = fs::symlink_metadata(entry.path())?;
        selected.insert(path.clone());
        if info.is_dir() {
            paths(root, &path, selected)?;
        }
    }
    Ok(())
}
pub(crate) fn file_state(file: &WorkspaceFile) -> crate::workspace::FileState {
    crate::workspace::FileState {
        kind: match file.kind {
            WorkspaceEntryKind::File => "file",
            WorkspaceEntryKind::Directory => "directory",
            WorkspaceEntryKind::Symlink => "symlink",
        }
        .into(),
        mode: file.mode,
        hash: file.hash.clone(),
        identity: file.identity.clone(),
    }
}
pub(crate) fn observe_file(
    root: &Path,
    path: &Path,
) -> Result<Option<crate::workspace::FileState>> {
    Ok(read(&root.canonicalize()?, path, false)?.map(|(file, _)| file_state(&file)))
}
/// `root` must be canonical: the open refuses a link anywhere in the path.
fn read(
    root: &Path,
    path: &Path,
    retain_text: bool,
) -> Result<Option<(WorkspaceFile, Option<String>)>> {
    let mut parent = root.to_path_buf();
    for part in path.parent().unwrap_or(Path::new("")).components() {
        parent.push(part);
        match fs::symlink_metadata(&parent) {
            Ok(info) if info.is_dir() => (),
            Ok(_) => return Ok(None), // Deleted child below a replaced parent; never follow it.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        }
    }
    let absolute = root.join(path);
    let info = match fs::symlink_metadata(&absolute) {
        Ok(info) => info,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let mut hash = Sha256::new();
    let mut bytes = Vec::new();
    let mut size = 0;
    let kind = if info.file_type().is_symlink() {
        bytes = fs::read_link(&absolute)?.as_os_str().as_bytes().to_vec();
        size = bytes.len() as u64;
        hash.update(&bytes);
        WorkspaceEntryKind::Symlink
    } else if info.is_dir() {
        WorkspaceEntryKind::Directory
    } else if !info.is_file() {
        // Sockets, FIFOs and devices hold no content a task can change.
        return Ok(None);
    } else {
        let mut file = fs::OpenOptions::new()
            .read(true)
            // No link anywhere in the path, so a parent swapped for one after
            // the checks above cannot lead the open outside the folder.
            .custom_flags(libc::O_NOFOLLOW_ANY | libc::O_NONBLOCK)
            .open(&absolute)?;
        ensure!(
            file.metadata()?.is_file(),
            "workspace entry changed type while reading"
        );
        let mut buffer = [0_u8; 64 * 1024];
        loop {
            let count = file.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            hash.update(&buffer[..count]);
            size += count as u64;
            if retain_text && size <= TEXT_LIMIT as u64 {
                bytes.extend_from_slice(&buffer[..count]);
            } else {
                bytes.clear();
            }
        }
        WorkspaceEntryKind::File
    };
    let text = if retain_text
        && kind != WorkspaceEntryKind::Directory
        && size <= TEXT_LIMIT as u64
        && !bytes.contains(&0)
    {
        String::from_utf8(bytes).ok()
    } else {
        None
    };
    Ok(Some((
        WorkspaceFile {
            kind,
            mode: info.permissions().mode() & 0o777,
            size,
            hash: format!("{:x}", hash.finalize()),
            text_available: text.is_some(),
            identity: crate::workspace::FileIdentity::from_metadata(&info),
        },
        text,
    )))
}
fn scan(
    database: &Path,
    root: &Path,
    known: impl Iterator<Item = Vec<u8>>,
    mut visit: impl FnMut(&[u8], &WorkspaceFile, Option<String>) -> Result<()>,
) -> Result<Manifest> {
    let mut selected = BTreeSet::new();
    if root.join(".git").try_exists()? {
        selected = crate::git_workspace::current_paths(database, root)?;
        // Git does not list ignored files, so read the saved ones by name.
        for path in known {
            selected.insert(relative(&path)?);
        }
    } else {
        // The listing names every entry, so a saved path it lacks is gone. A
        // lookup by name would still find it after a case-only rename on a
        // case-insensitive volume and hide the deletion.
        paths(root, Path::new(""), &mut selected)?;
    }
    let mut entries = BTreeMap::new();
    let real = root.canonicalize()?;
    for path in selected {
        if let Some((info, text)) = read(&real, &path, true)? {
            let raw = path.as_os_str().as_bytes().to_vec();
            visit(&raw, &info, text)?;
            entries.insert(raw, info);
        }
    }
    Ok(entries)
}
fn preexisting(database: &Path, root: &Path) -> Result<Vec<PreexistingGitChange>> {
    if !root.join(".git").try_exists()? {
        return Ok(Vec::new());
    }
    crate::git_workspace::current_status(database, root)?
        .split(|b| *b == 0)
        .filter(|b| !b.is_empty())
        .map(|entry| {
            ensure!(
                entry.len() >= 4 && entry[2] == b' ',
                "invalid Git status record"
            );
            relative(&entry[3..])?;
            Ok(PreexistingGitChange {
                path: entry[3..].to_vec(),
                display_path: String::from_utf8_lossy(&entry[3..]).into_owned(),
                index_status: String::from_utf8(vec![entry[0]])?,
                worktree_status: String::from_utf8(vec![entry[1]])?,
            })
        })
        .collect()
}
pub(crate) fn save(db: &Connection, task: i64, root: &Path, database: &Path) -> Result<()> {
    let baseline = WorkspaceBaseline {
        captured_ms: store::now()?,
        git: root.join(".git").try_exists()?,
        preexisting_git_changes: preexisting(database, root)?,
    };
    let saved = scan(database, root, std::iter::empty(), |path, file, text| {
        let text_hash = text.as_ref().map(|_| file.hash.as_str());
        if let Some(text) = text {
            db.execute(
                "INSERT OR IGNORE INTO workspace_texts(hash,text) VALUES(?1,?2)",
                params![file.hash, text],
            )?;
        }
        db.execute(
            "INSERT INTO workspace_files(task_id,path,data,text_hash) VALUES(?1,?2,?3,?4)",
            params![task, path, store::encode(file)?, text_hash],
        )?;
        Ok(())
    })?;
    ensure!(
        scan(database, root, saved.keys().cloned(), |_, _, _| Ok(()))? == saved
            && preexisting(database, root)? == baseline.preexisting_git_changes,
        "workspace changed while saving its starting baseline; retry task creation"
    );
    db.execute(
        "INSERT INTO workspace_baselines(task_id,data) VALUES(?1,?2)",
        params![task, store::encode(&baseline)?],
    )?;
    Ok(())
}
impl Store {
    /// Compare a current-folder task with its immutable creation baseline.
    /// Reject reads that overlap an app execution without blocking other tasks.
    pub fn current_folder_changes(&mut self, id: i64) -> Result<CurrentFolderChanges> {
        let tx = self.db.unchecked_transaction()?;
        let task = store::task(&tx, id)?;
        let managed: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM git_workspaces WHERE task_id=?1)",
            [id],
            |r| r.get(0),
        )?;
        ensure!(!managed, "use git_diff for a managed worktree");
        let observed = WorkspaceRead::observe(&tx, id)?;
        let baseline: Option<String> = tx
            .query_row(
                "SELECT data FROM workspace_baselines WHERE task_id=?1",
                [id],
                |r| r.get(0),
            )
            .optional()?;
        let Some(baseline) = baseline else {
            return Ok(CurrentFolderChanges {
                baseline: None,
                changes: Vec::new(),
            });
        };
        let baseline: WorkspaceBaseline = store::decode(baseline)?;
        #[cfg(test)]
        tests::during_scan();
        let before: Manifest = {
            let mut query =
                tx.prepare("SELECT path,data FROM workspace_files WHERE task_id=?1 ORDER BY path")?;
            let rows = query.query_map([id], |r| {
                Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, String>(1)?))
            })?;
            rows.map(|row| {
                let (path, data) = row?;
                Ok((path, store::decode(data)?))
            })
            .collect::<Result<_>>()?
        };
        let mut changes = Vec::new();
        let mut budget = REPLY_TEXT_LIMIT;
        let mut add =
            |path: &[u8], after: Option<&WorkspaceFile>, text: Option<String>| -> Result<()> {
                let old = before.get(path);
                // File identity is live authorship evidence, not a baseline
                // content change: identical rewrites must not add diff rows.
                if match (old, after) {
                    (None, None) => true,
                    (Some(old), Some(new)) => {
                        old.kind == new.kind
                            && old.mode == new.mode
                            && old.size == new.size
                            && old.hash == new.hash
                            && old.text_available == new.text_available
                    }
                    _ => false,
                } {
                    return Ok(());
                }
                let mut before_text = None;
                if let Some(old) = old.filter(|f| f.text_available && f.size <= budget as u64) {
                    before_text = tx
                        .query_row(
                            "SELECT text FROM workspace_texts WHERE hash=?1",
                            [&old.hash],
                            |r| r.get::<_, String>(0),
                        )
                        .optional()?;
                    budget -= before_text.as_ref().map_or(0, String::len);
                }
                let after_text = text.filter(|t| t.len() <= budget);
                budget -= after_text.as_ref().map_or(0, String::len);
                let text_omitted = old.is_some_and(|f| f.kind != WorkspaceEntryKind::Directory)
                    && before_text.is_none()
                    || after.is_some_and(|f| f.kind != WorkspaceEntryKind::Directory)
                        && after_text.is_none();
                changes.push(WorkspaceFileChange {
                    path: path.to_vec(),
                    display_path: String::from_utf8_lossy(path).into_owned(),
                    before: old.cloned(),
                    after: after.cloned(),
                    before_text,
                    after_text,
                    text_omitted,
                });
                Ok(())
            };
        let after = scan(
            &self.path,
            &task.workspace,
            before.keys().cloned(),
            |path, file, text| add(path, Some(file), text),
        )?;
        let deleted_paths = before.keys().filter(|p| !after.contains_key(*p));
        for path in deleted_paths {
            add(path, None, None)?;
        }
        ensure!(
            scan(
                &self.path,
                &task.workspace,
                before.keys().chain(after.keys()).cloned(),
                |_, _, _| Ok(())
            )? == after,
            "workspace changed while reading its changes; retry"
        );
        changes.sort_by(|a, b| a.path.cmp(&b.path));
        tx.commit()?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        observed.validate(&tx)?;
        tx.commit()?;
        Ok(CurrentFolderChanges {
            baseline: Some(baseline),
            changes,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::process::Command;
    thread_local! {
        static SCAN: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = const { std::cell::RefCell::new(None) };
    }
    pub(super) fn during_scan() {
        if let Some(hook) = SCAN.with_borrow_mut(Option::take) {
            hook();
        }
    }
    struct ScanHook;
    impl ScanHook {
        fn install(hook: impl FnOnce() + 'static) -> Self {
            SCAN.with_borrow_mut(|slot| {
                assert!(slot.is_none());
                *slot = Some(Box::new(hook));
            });
            Self
        }
    }
    impl Drop for ScanHook {
        fn drop(&mut self) {
            SCAN.with_borrow_mut(|slot| *slot = None);
        }
    }
    use crate::supervisor::tests::{finish_confirmed, try_admit};
    fn fixture() -> Result<(tempfile::TempDir, Store, PathBuf)> {
        let root = tempfile::tempdir()?;
        let workspace = root.path().join("project");
        fs::create_dir(&workspace)?;
        let store = Store::open(&root.path().join("tasks.sqlite"))?;
        Ok((root, store, workspace))
    }
    fn git(root: &Path, args: &[&str]) -> Result<()> {
        ensure!(
            Command::new("/usr/bin/git")
                .arg("-C")
                .arg(root)
                .args(args)
                .output()?
                .status
                .success(),
            "fixture Git failed"
        );
        Ok(())
    }
    #[test]
    fn a_plain_folder_with_a_socket_or_fifo_still_starts_and_compares() -> Result<()> {
        let (_temp, mut store, root) = fixture()?;
        fs::write(root.join("notes.txt"), "one")?;
        let _socket = std::os::unix::net::UnixListener::bind(root.join("server.sock"))?;
        let fifo = std::ffi::CString::new(root.join("pipe").as_os_str().as_bytes())?;
        // SAFETY: fifo is a live, NUL-terminated CString for this fixture path.
        assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
        let before = crate::workspace::workspace_revision(&root)?;
        let task = store.create_task("inspect", &root)?;
        fs::write(root.join("notes.txt"), "two")?;
        let changes = store.current_folder_changes(task.id)?.changes;
        assert_eq!(changes.len(), 1);
        assert_ne!(crate::workspace::workspace_revision(&root)?, before);
        Ok(())
    }
    #[test]
    fn changes_scan_allows_other_workspace_cancellation() -> Result<()> {
        let (temp, mut store, root) = fixture()?;
        let task = store.create_task("inspect", &root)?;
        let other_root = temp.path().join("other");
        fs::create_dir(&other_root)?;
        let other_task = store.create_task("other", &other_root)?;
        let attempt = try_admit(&mut store, other_task.id)?;
        let mut other = Store::open(&store.path)?;
        other.db.busy_timeout(std::time::Duration::ZERO)?;
        let _hook = ScanHook::install(move || {
            other
                .request_stop(attempt.id, crate::Outcome::Cancelled)
                .unwrap();
        });
        assert!(store.current_folder_changes(task.id)?.changes.is_empty());
        assert_eq!(
            store.attempt(attempt.id)?.stop_requested,
            Some(crate::Outcome::Cancelled)
        );
        Ok(())
    }
    #[test]
    fn changes_scan_rejects_overlapping_execution_even_after_it_finishes() -> Result<()> {
        for finish in [false, true] {
            let (_temp, mut store, root) = fixture()?;
            let nested = root.join("nested");
            fs::create_dir(&nested)?;
            let task = store.create_task("inspect", &root)?;
            let borrower = store.create_task("nested writer", &nested)?;
            let mut other = Store::open(&store.path)?;
            other.db.busy_timeout(std::time::Duration::ZERO)?;
            let _hook = ScanHook::install(move || {
                let attempt = try_admit(&mut other, borrower.id).unwrap();
                if finish {
                    finish_confirmed(&mut other, attempt.id).unwrap();
                }
            });
            assert!(store.current_folder_changes(task.id).is_err());
        }
        Ok(())
    }
    #[test]
    fn changes_scan_rejects_replaced_directory_with_identical_contents() -> Result<()> {
        let (temp, mut store, root) = fixture()?;
        let task = store.create_task("inspect", &root)?;
        let moved = temp.path().join("moved");
        let _hook = ScanHook::install(move || {
            fs::rename(&root, moved).unwrap();
            fs::create_dir(&root).unwrap();
        });
        assert!(store.current_folder_changes(task.id).is_err());
        Ok(())
    }
    #[test]
    fn changes_scan_rejects_a_new_checkpoint_without_file_changes() -> Result<()> {
        let (_temp, mut store, root) = fixture()?;
        let task = store.create_task("inspect", &root)?;
        let mut other = Store::open(&store.path)?;
        other.db.busy_timeout(std::time::Duration::ZERO)?;
        let _hook = ScanHook::install(move || {
            other
                .reconcile_workspace(task.id, crate::Progress::default())
                .unwrap();
        });
        assert!(store.current_folder_changes(task.id).is_err());
        Ok(())
    }
    #[test]
    fn creation_baseline_survives_reopen_and_compares_text_modes_links_and_deletions() -> Result<()>
    {
        let (_root, mut store, root) = fixture()?;
        fs::write(root.join("edit"), "before\n")?;
        fs::write(root.join("delete"), "deleted\n")?;
        fs::write(root.join("mode"), "same")?;
        std::os::unix::fs::symlink("/outside/before", root.join("link"))?;
        let task = store.create_task("compare", &root)?;
        assert!(store.current_folder_changes(task.id)?.changes.is_empty());
        fs::write(root.join("edit"), "after\n")?;
        fs::write(root.join("new"), "new\n")?;
        fs::remove_file(root.join("delete"))?;
        fs::set_permissions(root.join("mode"), fs::Permissions::from_mode(0o700))?;
        fs::remove_file(root.join("link"))?;
        std::os::unix::fs::symlink("/outside/after", root.join("link"))?;
        let db = store.path.clone();
        drop(store);
        let mut store = Store::open(&db)?;
        let changes = store.current_folder_changes(task.id)?;
        assert_eq!(changes.changes.len(), 5);
        let edit = changes
            .changes
            .iter()
            .find(|c| c.display_path == "edit")
            .unwrap();
        assert_eq!(edit.before_text.as_deref(), Some("before\n"));
        assert_eq!(edit.after_text.as_deref(), Some("after\n"));
        let link = changes
            .changes
            .iter()
            .find(|c| c.display_path == "link")
            .unwrap();
        assert_eq!(link.after_text.as_deref(), Some("/outside/after"));
        assert!(changes
            .changes
            .iter()
            .find(|c| c.display_path == "delete")
            .unwrap()
            .after
            .is_none());
        assert!(!changes.baseline.unwrap().git);
        Ok(())
    }
    #[test]
    fn a_case_only_rename_shows_the_old_name_deleted() -> Result<()> {
        let (_root, mut store, root) = fixture()?;
        fs::write(root.join("Notes.txt"), "notes\n")?;
        let task = store.create_task("rename", &root)?;
        fs::rename(root.join("Notes.txt"), root.join("notes.txt"))?;
        // Only a case-insensitive volume still finds the old name.
        if !root.join("Notes.txt").exists() {
            return Ok(());
        }
        let changes = store.current_folder_changes(task.id)?.changes;
        let mut paths: Vec<_> = changes
            .iter()
            .map(|c| (c.display_path.as_str(), c.after.is_some()))
            .collect();
        paths.sort_unstable();
        assert_eq!(paths, [("Notes.txt", false), ("notes.txt", true)]);
        Ok(())
    }
    #[test]
    fn git_dirty_baseline_is_separate_and_does_not_run_filters_or_modify_index() -> Result<()> {
        let (_root, mut store, root) = fixture()?;
        git(&root, &["init", "-q"])?;
        git(&root, &["config", "user.name", "Fixture"])?;
        git(&root, &["config", "user.email", "fixture@example.test"])?;
        fs::write(root.join("source"), "committed\n")?;
        fs::write(root.join("hidden"), "original\n")?;
        git(&root, &["add", "."])?;
        git(&root, &["commit", "-qm", "fixture"])?;
        fs::write(root.join("source"), "staged before\n")?;
        git(&root, &["add", "source"])?;
        fs::write(root.join("source"), "unstaged before\n")?;
        git(&root, &["update-index", "--assume-unchanged", "hidden"])?;
        fs::write(root.join("hidden"), "hidden dirty\n")?;
        fs::write(root.join("new"), "preexisting untracked")?;
        fs::write(root.join(".gitignore"), "ignored\n")?;
        fs::write(root.join("ignored"), "cache")?;
        fs::write(root.join(".gitattributes"), "source filter=trap\n")?;
        git(
            &root,
            &["config", "filter.trap.clean", "touch filter-ran; cat"],
        )?;
        git(&root, &["config", "filter.trap.required", "true"])?;
        git(&root, &["config", "core.fsmonitor", "touch monitor-ran"])?;
        let index = fs::read(root.join(".git/index"))?;
        let task = store.create_task("dirty", &root)?;
        let clean = store.current_folder_changes(task.id)?;
        assert!(clean.changes.is_empty());
        let old = clean.baseline.unwrap().preexisting_git_changes;
        let source = old.iter().find(|c| c.display_path == "source").unwrap();
        assert_eq!(
            (&*source.index_status, &*source.worktree_status),
            ("M", "M")
        );
        assert!(old
            .iter()
            .any(|c| c.display_path == "hidden" && c.worktree_status == "M"));
        fs::write(root.join("source"), "task edit\n")?;
        fs::write(root.join("ignored"), "cache changed")?;
        let result = store.current_folder_changes(task.id)?;
        assert_eq!(result.changes.len(), 1);
        assert_eq!(
            result.changes[0].before_text.as_deref(),
            Some("unstaged before\n")
        );
        assert_eq!(result.changes[0].after_text.as_deref(), Some("task edit\n"));
        assert_eq!(fs::read(root.join(".git/index"))?, index);
        assert!(!root.join("filter-ran").exists() && !root.join("monitor-ran").exists());
        Ok(())
    }
    #[test]
    fn git_baseline_respects_global_and_xdg_ignores_without_retaining_private_text() -> Result<()> {
        const CHILD: &str = "APP_BASELINE_IGNORE_TEST";
        if std::env::var_os(CHILD).is_none() {
            for source in ["global", "xdg"] {
                let environment = tempfile::tempdir()?;
                let home = environment.path().join("home");
                let xdg = environment.path().join("config");
                fs::create_dir_all(&home)?;
                fs::create_dir_all(xdg.join("git"))?;
                if source == "global" {
                    fs::write(home.join("private-ignore"), "*.private\n")?;
                    fs::write(
                        home.join(".gitconfig"),
                        "[core]\nexcludesFile = ~/private-ignore\n",
                    )?;
                } else {
                    fs::write(xdg.join("git/ignore"), "*.private\n")?;
                }
                let output = Command::new(std::env::current_exe()?)
                    .args([
                        "--exact",
                        "current_folder::tests::git_baseline_respects_global_and_xdg_ignores_without_retaining_private_text",
                        "--nocapture",
                    ])
                    .env_clear()
                    .env("PATH", "/usr/bin:/bin")
                    .env("HOME", &home)
                    .env("XDG_CONFIG_HOME", &xdg)
                    .env(CHILD, source)
                    .output()?;
                ensure!(
                    output.status.success(),
                    "{source} ignore fixture failed: {}{}",
                    String::from_utf8_lossy(&output.stdout),
                    String::from_utf8_lossy(&output.stderr),
                );
            }
            return Ok(());
        }
        let (_temp, mut store, root) = fixture()?;
        git(&root, &["init", "-q"])?;
        fs::write(root.join("tracked.private"), "tracked before")?;
        git(&root, &["add", "-f", "tracked.private"])?;
        fs::write(root.join("untracked.private"), "private baseline contents")?;
        let task = store.create_task("honor source ignores", &root)?;
        let retained: i64 = store.db.query_row(
            "SELECT count(*) FROM workspace_texts WHERE text=?1",
            ["private baseline contents"],
            |r| r.get(0),
        )?;
        assert_eq!(retained, 0);
        let baseline = store.current_folder_changes(task.id)?;
        assert!(!baseline
            .baseline
            .unwrap()
            .preexisting_git_changes
            .iter()
            .any(|change| { change.display_path == "untracked.private" }));
        let fingerprint = crate::workspace_revision(&root)?;
        fs::write(root.join("untracked.private"), "changed private contents")?;
        assert!(store.current_folder_changes(task.id)?.changes.is_empty());
        // Baseline privacy must not narrow the established verification scope.
        assert_ne!(crate::workspace_revision(&root)?, fingerprint);
        fs::write(root.join("tracked.private"), "tracked after")?;
        let changes = store.current_folder_changes(task.id)?.changes;
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].display_path, "tracked.private");
        assert_eq!(changes[0].before_text.as_deref(), Some("tracked before"));
        Ok(())
    }

    #[test]
    fn git_baseline_paths_stay_in_selected_folder_despite_worktree_config() -> Result<()> {
        let (temp, mut store, root) = fixture()?;
        git(&root, &["init", "-q"])?;
        let outside = temp.path().join("outside");
        fs::create_dir(&outside)?;
        fs::write(outside.join("outside-only"), "outside private contents")?;
        fs::write(root.join("selected-only"), "selected before")?;
        git(
            &root,
            &["config", "core.worktree", outside.to_str().unwrap()],
        )?;
        let task = store.create_task("selected folder", &root)?;
        let baseline = store.current_folder_changes(task.id)?.baseline.unwrap();
        assert_eq!(baseline.preexisting_git_changes.len(), 1);
        assert_eq!(
            baseline.preexisting_git_changes[0].display_path,
            "selected-only"
        );
        let retained: Vec<Vec<u8>> = store
            .db
            .prepare("SELECT path FROM workspace_files WHERE task_id=?1 ORDER BY path")?
            .query_map([task.id], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        assert_eq!(retained, vec![b"selected-only".to_vec()]);
        let fingerprint = crate::workspace_revision(&root)?;
        fs::write(root.join("selected-only"), "selected after")?;
        assert_ne!(crate::workspace_revision(&root)?, fingerprint);
        fs::write(root.join("new-selected"), "new contents")?;
        let changes = store.current_folder_changes(task.id)?.changes;
        assert_eq!(changes.len(), 2);
        assert_eq!(changes[0].display_path, "new-selected");
        assert_eq!(changes[1].display_path, "selected-only");
        assert_eq!(changes[1].before_text.as_deref(), Some("selected before"));
        assert_eq!(changes[1].after_text.as_deref(), Some("selected after"));
        assert!(!serde_json::to_string(&changes)?.contains("outside private contents"));
        Ok(())
    }

    #[test]
    fn preexisting_git_status_honors_text_conversion_and_filemode_without_normalizing_baseline(
    ) -> Result<()> {
        for attributes in [false, true] {
            let (_root, mut store, root) = fixture()?;
            git(&root, &["init", "-q"])?;
            git(&root, &["config", "user.name", "Fixture"])?;
            git(&root, &["config", "user.email", "fixture@example.test"])?;
            git(&root, &["config", "core.autocrlf", "false"])?;
            fs::write(root.join("file"), "original\n")?;
            git(&root, &["add", "file"])?;
            git(&root, &["commit", "-qm", "fixture"])?;
            if attributes {
                let path = root.parent().unwrap().join("attributes");
                fs::write(&path, "file text eol=crlf\n")?;
                git(
                    &root,
                    &["config", "core.attributesFile", path.to_str().unwrap()],
                )?;
            } else {
                git(&root, &["config", "core.autocrlf", "true"])?;
            }
            git(&root, &["config", "core.filemode", "false"])?;
            fs::remove_file(root.join("file"))?;
            git(&root, &["checkout", "--", "file"])?;
            fs::set_permissions(root.join("file"), fs::Permissions::from_mode(0o755))?;
            assert_eq!(fs::read(root.join("file"))?, b"original\r\n");
            let status = Command::new("/usr/bin/git")
                .arg("-C")
                .arg(&root)
                .args(["status", "--porcelain=v1"])
                .output()?;
            assert!(status.status.success() && status.stdout.is_empty());
            // Repository config must not redirect the baseline's Git status
            // to a different working directory than the selected folder.
            let elsewhere = root.parent().unwrap().join("elsewhere");
            fs::create_dir(&elsewhere)?;
            fs::write(elsewhere.join("file"), "different external contents\n")?;
            git(
                &root,
                &["config", "core.worktree", elsewhere.to_str().unwrap()],
            )?;
            let index = fs::read(root.join(".git/index"))?;
            let task = store.create_task("preserve Git interpretation", &root)?;
            let clean = store.current_folder_changes(task.id)?;
            assert!(clean.baseline.unwrap().preexisting_git_changes.is_empty());
            assert!(clean.changes.is_empty());
            fs::write(root.join("file"), "changed\r\n")?;
            fs::set_permissions(root.join("file"), fs::Permissions::from_mode(0o644))?;
            let changed = store.current_folder_changes(task.id)?.changes;
            assert_eq!(changed.len(), 1);
            assert_eq!(changed[0].before_text.as_deref(), Some("original\r\n"));
            assert_eq!(changed[0].after_text.as_deref(), Some("changed\r\n"));
            assert_eq!(changed[0].before.as_ref().unwrap().mode, 0o755);
            assert_eq!(changed[0].after.as_ref().unwrap().mode, 0o644);
            assert_eq!(fs::read(root.join(".git/index"))?, index);
        }
        Ok(())
    }
    #[test]
    fn binary_large_files_and_reply_budget_keep_complete_change_metadata() -> Result<()> {
        let (_root, mut store, root) = fixture()?;
        fs::write(root.join("binary"), [0, 1, 2])?;
        fs::write(root.join("large"), vec![b'a'; TEXT_LIMIT + 1])?;
        for name in ["text-a", "text-b", "text-c"] {
            fs::write(root.join(name), vec![b'b'; TEXT_LIMIT])?;
        }
        let task = store.create_task("large", &root)?;
        fs::write(root.join("binary"), [0, 2, 3])?;
        fs::write(root.join("large"), vec![b'z'; TEXT_LIMIT + 1])?;
        for name in ["text-a", "text-b", "text-c"] {
            fs::write(root.join(name), vec![b'c'; TEXT_LIMIT])?;
        }
        let changes = store.current_folder_changes(task.id)?.changes;
        assert_eq!(changes.len(), 5);
        assert!(changes.iter().filter(|c| c.text_omitted).count() >= 4);
        let text_bytes: usize = changes
            .iter()
            .map(|c| {
                c.before_text.as_ref().map_or(0, String::len)
                    + c.after_text.as_ref().map_or(0, String::len)
            })
            .sum();
        assert!(text_bytes <= REPLY_TEXT_LIMIT);
        assert!(changes
            .iter()
            .all(|c| c.before.as_ref().unwrap().hash != c.after.as_ref().unwrap().hash));
        Ok(())
    }
    #[test]
    fn baseline_text_is_shared_and_reclaimed_only_after_last_task_purge() -> Result<()> {
        let (_root, mut store, root) = fixture()?;
        fs::write(root.join("file"), "shared baseline")?;
        let first = store.create_task("first", &root)?;
        let second = store.create_task("second", &root)?;
        let count = |store: &Store| -> Result<i64> {
            Ok(store
                .db
                .query_row("SELECT count(*) FROM workspace_texts", [], |r| r.get(0))?)
        };
        assert_eq!(count(&store)?, 1);
        for (task, remaining) in [(first.id, 1), (second.id, 0)] {
            store.trash_task(task)?;
            store.db.execute(
                "UPDATE task_trash SET expires_ms=0 WHERE task_id=?1",
                [task],
            )?;
            assert!(store.purge_expired_tasks()?.is_empty());
            assert_eq!(count(&store)?, remaining);
        }
        assert_eq!(fs::read_to_string(root.join("file"))?, "shared baseline");
        Ok(())
    }
    #[test]
    fn unconfirmed_writers_block_reads() -> Result<()> {
        let (_root, mut store, root) = fixture()?;
        let task = store.create_task("lease", &root)?;
        try_admit(&mut store, task.id)?;
        assert!(store.current_folder_changes(task.id).is_err());
        Ok(())
    }
    #[test]
    fn a_parent_swapped_for_a_link_is_never_read_through() -> Result<()> {
        // The state a swap between the parent checks and the open leaves.
        let temp = tempfile::tempdir()?;
        let (root, outside) = (temp.path().join("root"), temp.path().join("outside"));
        fs::create_dir_all(&root)?;
        fs::create_dir_all(&outside)?;
        fs::write(outside.join("secret"), "")?;
        std::os::unix::fs::symlink(&outside, root.join("swapped"))?;
        let opened = fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW_ANY | libc::O_NONBLOCK)
            .open(root.canonicalize()?.join("swapped/secret"));
        assert!(opened.is_err());
        Ok(())
    }
    #[test]
    fn unusual_paths_and_replaced_symlink_parents_never_read_external_contents() -> Result<()> {
        let (temp, mut store, root) = fixture()?;
        let raw = b"line\nname".to_vec();
        let name = std::ffi::OsString::from_vec(raw.clone());
        fs::write(root.join(&name), "original")?;
        fs::create_dir(root.join("dir"))?;
        fs::write(root.join("dir/child"), "inside")?;
        let external = temp.path().join("outside");
        fs::create_dir(&external)?;
        fs::write(external.join("child"), "must not read external content")?;
        let task = store.create_task("paths", &root)?;
        fs::write(root.join(name), "changed")?;
        fs::remove_dir_all(root.join("dir"))?;
        std::os::unix::fs::symlink(&external, root.join("dir"))?;
        let changes = store.current_folder_changes(task.id)?.changes;
        assert!(changes
            .iter()
            .any(|c| c.path == raw && c.after_text.as_deref() == Some("changed")));
        let child = changes
            .iter()
            .find(|c| c.display_path == "dir/child")
            .unwrap();
        assert!(child.after.is_none() && child.after_text.is_none());
        assert!(!serde_json::to_string(&changes)?.contains("must not read external content"));
        Ok(())
    }
    #[test]
    fn git_intent_to_add_is_unstaged_and_conflicted_indexes_remain_readable() -> Result<()> {
        use std::io::Write;
        let (_temp, mut store, root) = fixture()?;
        git(&root, &["init", "-q"])?;
        git(&root, &["config", "user.name", "Fixture"])?;
        git(&root, &["config", "user.email", "fixture@example.test"])?;
        fs::write(root.join("source"), "new")?;
        git(&root, &["add", "-N", "source"])?;
        let task = store.create_task("intent", &root)?;
        let old = store
            .current_folder_changes(task.id)?
            .baseline
            .unwrap()
            .preexisting_git_changes;
        let source = old.iter().find(|c| c.display_path == "source").unwrap();
        assert_eq!(
            (&*source.index_status, &*source.worktree_status),
            (" ", "A")
        );
        git(&root, &["add", "source"])?;
        git(&root, &["commit", "-qm", "fixture"])?;
        let output = Command::new("/usr/bin/git")
            .arg("-C")
            .arg(&root)
            .args(["rev-parse", "HEAD:source"])
            .output()?;
        ensure!(output.status.success(), "missing fixture blob");
        let oid = String::from_utf8(output.stdout)?.trim().to_owned();
        use std::fmt::Write as _;
        let mut entries = format!("0 {}\tsource\0", "0".repeat(40));
        for stage in 1..=3 {
            write!(entries, "100644 {oid} {stage}\tsource\0")?;
        }
        let mut child = Command::new("/usr/bin/git")
            .arg("-C")
            .arg(&root)
            .args(["update-index", "-z", "--index-info"])
            .stdin(std::process::Stdio::piped())
            .spawn()?;
        child.stdin.take().unwrap().write_all(entries.as_bytes())?;
        ensure!(child.wait()?.success(), "conflict fixture failed");
        let index = fs::read(root.join(".git/index"))?;
        let task = store.create_task("conflict", &root)?;
        let changes = store.current_folder_changes(task.id)?;
        assert!(changes.changes.is_empty());
        assert!(changes
            .baseline
            .unwrap()
            .preexisting_git_changes
            .iter()
            .any(|c| c.display_path == "source"
                && c.index_status == "U"
                && c.worktree_status == "U"));
        assert_eq!(fs::read(root.join(".git/index"))?, index);
        Ok(())
    }
}
