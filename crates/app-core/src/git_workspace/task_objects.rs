//! A managed task's own Git object store, `objects` in its worktree's Git
//! folder. A writing role's Git commands add objects there and only read the
//! repository's shared store, so a role cannot delete or replace the user's
//! history. Bremen imports the task's commits, and the task's objects that
//! shared references such as the stash or a tag name, into the shared store
//! with `index-pack --strict`, which names every object by its content and
//! refuses a pack that links to an object neither it nor the repository has.
//! index-pack writes into a quarantine folder in the shared store, and the
//! pack joins the store only after every check passes, so a refused import
//! leaves no objects behind. No object file is copied by name. Until the
//! import, the repository's own Git sees the task branch and those
//! references as missing objects, so Bremen imports after each role
//! command, on a thread when the Git lock is busy, and before a snapshot, a
//! removal or a fetch for a new task.
use super::workspace::{
    admin_file, alternate_path, args, connection, git_in, git_io, input_file, load, metadata, oid,
    output_path, GitContext, GitFiles, GitWorkspaceBusy, Lock, METADATA_LIMIT,
};
use crate::{GitWorkspace, Store};
use anyhow::{bail, ensure, Result};
use rusqlite::Connection;
use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fs;
use std::io::{ErrorKind, Seek, SeekFrom};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Object checks that `index-pack --strict` would fail on and that a plain
/// fetch accepts: malformed dates, names and emails in an author or
/// committer line, and zero-padded tree modes. Old or converted history has
/// them, so a role that fetches or merges it could otherwise never import.
/// Checks that guard checkouts, such as `.gitmodules` and `.git` paths, and
/// the connectivity check stay.
const LEGACY_OBJECTS: &str = "--strict=badDate=ignore,badDateOverflow=ignore,badEmail=ignore,\
badName=ignore,badTimezone=ignore,missingEmail=ignore,missingNameBeforeEmail=ignore,\
missingSpaceBeforeDate=ignore,missingSpaceBeforeEmail=ignore,nulInCommit=ignore,\
zeroPaddedDate=ignore,zeroPaddedFilemode=ignore";

/// The store inside a linked worktree's Git folder. Git reads that path only
/// for a repository's main worktree, so it is free for the task.
pub(crate) fn store_path(git_directory: &Path) -> PathBuf {
    git_directory.join("objects")
}

/// Create the store before a role runs. The role may write the Git folder, so
/// a store or `info` folder that became a link or a file is refused.
pub(crate) fn prepare_store(git_directory: &Path) -> Result<PathBuf> {
    let store = store_path(git_directory);
    for directory in [store.clone(), store.join("pack"), store.join("info")] {
        match fs::create_dir(&directory) {
            Err(error) if error.kind() != ErrorKind::AlreadyExists => return Err(error.into()),
            _ => {}
        }
        ensure!(
            fs::symlink_metadata(&directory)?.is_dir(),
            "The task's Git object store is not a folder"
        );
    }
    Ok(store)
}

/// The store of the app-managed worktree at `workspace`, quoted for
/// `GIT_ALTERNATE_OBJECT_DIRECTORIES`, for Git commands that only read.
pub(crate) fn store_alternate(workspace: &Path) -> Option<String> {
    let git_directory = connection(&workspace.join(".git"), workspace, "gitdir: ").ok()?;
    let store = store_path(&git_directory);
    if !fs::symlink_metadata(&store).ok()?.is_dir() {
        return None;
    }
    alternate_path(&store).ok()
}

/// `values` run against the Git folder `git_directory`.
fn at(git_directory: &Path, values: &[&str]) -> Vec<OsString> {
    let mut command = args(&["--git-dir"]);
    command.push(git_directory.into());
    command.extend(args(values));
    command
}

fn query(
    lock: &Lock,
    git_directory: &Path,
    objects: Option<GitFiles<'_>>,
    values: &[&str],
    input: Option<&[u8]>,
) -> Result<Vec<u8>> {
    let out = git_in(
        lock,
        git_directory,
        GitContext::Source,
        &at(git_directory, values),
        input,
        objects,
        METADATA_LIMIT,
    )?;
    ensure!(
        out.total <= METADATA_LIMIT as u64,
        "Git metadata exceeds the supported size"
    );
    Ok(out.bytes)
}

/// The names in `names` that the objects Git sees from `git_directory` lack.
fn missing(
    lock: &Lock,
    git_directory: &Path,
    objects: Option<GitFiles<'_>>,
    names: &BTreeSet<String>,
) -> Result<BTreeSet<String>> {
    if names.is_empty() {
        return Ok(BTreeSet::new());
    }
    let out = query(
        lock,
        git_directory,
        objects,
        &["cat-file", "--batch-check=%(objectname)"],
        Some(lines(names).as_bytes()),
    )?;
    Ok(String::from_utf8_lossy(&out)
        .lines()
        .filter_map(|line| line.strip_suffix(" missing"))
        .map(str::to_owned)
        .collect())
}

fn lines<'a>(names: impl IntoIterator<Item = &'a String>) -> String {
    let mut text = String::new();
    for name in names {
        text.push_str(name);
        text.push('\n');
    }
    text
}

/// Import into the repository's shared store the commits the task's branch,
/// its remote-tracking branches, a detached HEAD and their reflogs name, and
/// the task's objects any other reference, its reflog or the stash's reflog
/// names. Nothing is written when the repository already has them all.
pub(super) fn import(lock: &Lock, workspace: &GitWorkspace) -> Result<()> {
    let Some(worktree) = workspace.worktree.as_ref().filter(|_| !workspace.retired) else {
        return Ok(());
    };
    let store = store_path(&worktree.git_directory);
    match fs::symlink_metadata(&store) {
        Ok(info) => ensure!(info.is_dir(), "The task's Git object store is not a folder"),
        // No role has run since the store was introduced.
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    }
    // Git follows an alternates file even beside explicit settings, so the
    // store could lend Bremen objects from any folder.
    match fs::symlink_metadata(store.join("info/alternates")) {
        Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {}
        Ok(_) => bail!("The task's Git object store names other object stores"),
        Err(error) => return Err(error.into()),
    }
    let common = &worktree.common_directory;
    let shared_store = common.join("objects");
    let task_view = Some(GitFiles {
        index: None,
        objects: Some((&store, &shared_store)),
    });
    let branch = format!("refs/heads/{}", worktree.branch);
    let suffix = format!("/{}", worktree.branch);
    // Every reference the task sees. Its Git may also move shared references
    // other than the task branch, such as the stash, a tag or a fetched
    // remote-tracking branch, to objects only the task's store has. A
    // reference whose object neither store has, such as another task's
    // unimported branch, is dropped below with the other unknown names.
    let listed = query(
        lock,
        &worktree.git_directory,
        task_view,
        &["for-each-ref", "--format=%(objectname) %(refname)"],
        None,
    )?;
    let mut references = Vec::new();
    for line in String::from_utf8_lossy(&listed).lines() {
        // A reference Git cannot resolve names no object to import.
        if let Some((Ok(name), reference)) = line
            .split_once(' ')
            .map(|(name, reference)| (oid(name.as_bytes()), reference))
        {
            references.push((name, reference.to_owned()));
        }
    }
    let named: BTreeSet<_> = references.iter().map(|(name, _)| name.clone()).collect();
    let absent = missing(lock, common, None, &named)?;
    let mut tips = BTreeSet::new();
    let mut logs = vec![
        worktree.git_directory.join("logs/HEAD"),
        common.join("logs/refs/stash"),
    ];
    for (name, reference) in &references {
        let task_branch = *reference == branch
            || (reference.starts_with("refs/remotes/") && reference.ends_with(&suffix));
        if task_branch {
            tips.insert(name.clone());
        }
        if task_branch || absent.contains(name) {
            logs.push(common.join("logs").join(reference));
        }
    }
    // A symbolic HEAD names the task branch; a detached one may hold commits
    // that no reference names.
    if let Ok(head) = admin_file(&worktree.git_directory.join("HEAD"), 1024) {
        if let Ok(head) = oid(&head) {
            tips.insert(head);
        }
    }
    // Commits a reset or rebase left behind stay in these reflogs, which the
    // repository's own Git checks. The role writes them, so a name in them
    // counts only when the task's store has it.
    let mut listed: BTreeSet<_> = tips.union(&absent).cloned().collect();
    for log in &logs {
        let Ok(bytes) = admin_file(log, METADATA_LIMIT) else {
            continue;
        };
        for line in bytes.split(|b| *b == b'\n') {
            for field in line.split(|b| *b == b' ').take(2) {
                if let Ok(name) = oid(field) {
                    if name.bytes().any(|b| b != b'0') {
                        listed.insert(name);
                    }
                }
            }
        }
    }
    let wanted = missing(lock, common, None, &listed)?;
    if wanted.is_empty() {
        return Ok(());
    }
    // Everything reachable from what the shared store has is already shared:
    // the references it has and what an earlier import brought, such as the
    // branch's earlier tips in its reflog. Without the latter, each import
    // would send every task commit since the base again.
    let mut shared: BTreeSet<_> = named.difference(&absent).cloned().collect();
    shared.extend(listed.difference(&wanted).cloned());
    let unknown = missing(lock, &worktree.git_directory, task_view, &wanted)?;
    ensure!(
        unknown.is_disjoint(&tips),
        "The task branch names a commit that no Git object store has"
    );
    let wanted: BTreeSet<_> = wanted.difference(&unknown).cloned().collect();
    if wanted.is_empty() {
        return Ok(());
    }
    let revisions = format!("{}--not\n{}", lines(&wanted), lines(&shared));
    // An unnamed file: the role may still write the store folder by path.
    let mut pack = tempfile::tempfile_in(&store)?;
    git_io(
        lock,
        &worktree.git_directory,
        GitContext::Source,
        &at(
            &worktree.git_directory,
            &[
                "pack-objects",
                "--stdout",
                "--revs",
                "--thin",
                "--delta-base-offset",
                "-q",
            ],
        ),
        Stdio::from(input_file(revisions.as_bytes())?),
        Some(pack.try_clone()?),
        task_view,
        0,
    )?;
    pack.seek(SeekFrom::Start(0))?;
    // index-pack writes the pack before its `.gitmodules` checks, so it
    // writes into a quarantine that sees the shared store only as an
    // alternate, as receive-pack does. Dropping the quarantine on any error
    // removes everything it wrote.
    let quarantine = quarantine(&shared_store)?;
    let quarantine_view = Some(GitFiles {
        index: None,
        objects: Some((quarantine.path(), &shared_store)),
    });
    git_io(
        lock,
        common,
        GitContext::Source,
        &at(
            common,
            &["index-pack", "--stdin", LEGACY_OBJECTS, "--fix-thin"],
        ),
        Stdio::from(pack),
        None,
        quarantine_view,
        1024,
    )?;
    // index-pack names each object by its content, so an object stored under
    // another name arrives only under its true name.
    ensure!(
        missing(lock, common, quarantine_view, &wanted)?.is_empty(),
        NOT_IMPORTED
    );
    migrate(quarantine.path(), &shared_store)?;
    ensure!(
        missing(lock, common, None, &wanted)?.is_empty(),
        NOT_IMPORTED
    );
    Ok(())
}

const NOT_IMPORTED: &str = "The task's commits could not be imported into the repository";

/// Prefix of the quarantine folders in the shared store. Git's own
/// quarantine, `tmp_objdir-incoming-`, may belong to a push in progress, so
/// Bremen uses and removes only its own.
const QUARANTINE: &str = "bremen-incoming-";

/// A new quarantine in `shared_store`, so its files move in by link on the
/// same file system. Quarantines that a stopped host left are removed first;
/// the Git lock keeps any other import of this host from running.
fn quarantine(shared_store: &Path) -> Result<tempfile::TempDir> {
    for entry in fs::read_dir(shared_store)? {
        let entry = entry?;
        // `file_type` does not follow a link, so only a real folder goes.
        if entry
            .file_name()
            .as_bytes()
            .starts_with(QUARANTINE.as_bytes())
            && entry.file_type()?.is_dir()
        {
            fs::remove_dir_all(entry.path())?;
        }
    }
    let quarantine = tempfile::Builder::new()
        .prefix(QUARANTINE)
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in(shared_store)?;
    fs::create_dir(quarantine.path().join("pack"))?;
    Ok(quarantine)
}

/// Move the checked packs from `quarantine` into `shared_store` in the order
/// of Git's `tmp_objdir_migrate`: each pack before its reverse index and
/// index, so a reader never finds an index whose pack is missing. As in
/// Git's `finalize_object_file`, a file is linked, and an existing file of
/// the same name already has the same content. index-pack writes no loose
/// objects, and its `tmp_*` files stay behind to be removed.
fn migrate(quarantine: &Path, shared_store: &Path) -> Result<()> {
    let mut names = Vec::new();
    for entry in fs::read_dir(quarantine.join("pack"))? {
        let name = entry?.file_name();
        if name.as_bytes().starts_with(b"pack-") {
            names.push(name);
        }
    }
    names.sort_by_key(|name| match Path::new(name).extension() {
        Some(extension) if extension == "pack" => 0,
        Some(extension) if extension == "rev" => 1,
        Some(extension) if extension == "idx" => 2,
        _ => 3,
    });
    for name in names {
        let from = quarantine.join("pack").join(&name);
        let to = shared_store.join("pack").join(&name);
        match fs::hard_link(&from, &to) {
            // A file system without links still renames within itself.
            Err(error) if error.kind() != ErrorKind::AlreadyExists => fs::rename(&from, &to)?,
            _ => {}
        }
    }
    Ok(())
}

/// Import every managed task of the repository at `source`, so a fetch there
/// finds the objects its references name. While a task's commits are only
/// in its own store, Git's connectivity check refuses the fetch. A task that
/// cannot import must be identified before Git tries to fetch.
pub(super) fn import_repository(lock: &Lock, db: &Connection, source: &Path) -> Result<()> {
    let common = output_path(
        source,
        &metadata(lock, source, false, &["rev-parse", "--git-common-dir"])?,
    )?;
    let mut rows = db.prepare(
        "SELECT data FROM git_workspaces WHERE json_extract(data,'$.worktree.common_directory')=?1",
    )?;
    let workspaces = rows
        .query_map([common.to_str()], |r| r.get::<_, String>(0))?
        .map(|raw| crate::store::decode::<GitWorkspace>(raw?))
        .collect::<Result<Vec<_>>>()?;
    for workspace in workspaces {
        import(lock, &workspace).map_err(|error| {
            anyhow::anyhow!(
                "Couldn’t fetch. Open task {} and retry Git sync. {error:#}",
                workspace.task_id
            )
        })?;
    }
    Ok(())
}

impl Store {
    /// Import a managed task's new commits, unless another thread of this
    /// host holds the Git lock.
    pub fn import_task_objects(&self, task_id: i64) -> Result<()> {
        match load(&self.db, task_id)? {
            Some(workspace) if workspace.worktree.is_some() && !workspace.retired => {
                import(&Lock::acquire(self)?, &workspace)
            }
            _ => Ok(()),
        }
    }

    /// `import_task_objects` without blocking the caller: a busy lock moves
    /// the import to a thread that waits for it, and a failure is only
    /// recorded.
    pub(crate) fn try_import_task_objects(&self, task_id: i64) {
        match self.import_task_objects(task_id) {
            Err(error) if error.is::<GitWorkspaceBusy>() => self.import_when_free(task_id),
            Err(error) => crate::diagnostic!(
                "git",
                "task {task_id}: could not import the task's Git objects: {error:#}"
            ),
            Ok(()) => {}
        }
    }

    /// Import on a thread once the Git lock frees, so the repository's own
    /// Git does not miss the task's commits until the next command or run.
    /// One thread per task waits. It stops counting as waiting when it takes
    /// the lock, so a command that finishes later starts another.
    fn import_when_free(&self, task_id: i64) {
        if !waiting(|tasks| tasks.insert(task_id)) {
            return;
        }
        crate::diagnostic!(
            "git",
            "task {task_id}: the Git lock is busy; the task's Git objects are imported once it frees"
        );
        let database = self.path.clone();
        let spawned = std::thread::Builder::new()
            .name("git-import".into())
            .spawn(move || {
                if let Err(error) = import_after_wait(&database, task_id) {
                    crate::diagnostic!(
                        "git",
                        "task {task_id}: could not import the task's Git objects: {error:#}"
                    );
                }
            });
        if let Err(error) = spawned {
            waiting(|tasks| tasks.remove(&task_id));
            crate::diagnostic!(
                "git",
                "task {task_id}: could not start the task's Git object import: {error}"
            );
        }
    }
}

/// Tasks whose import waits for the Git lock on a thread.
static WAITING: Mutex<BTreeSet<i64>> = Mutex::new(BTreeSet::new());

fn waiting(change: impl FnOnce(&mut BTreeSet<i64>) -> bool) -> bool {
    change(
        &mut WAITING
            .lock()
            .expect("waiting imports are only inserted and removed"),
    )
}

/// Product decision: a deferred import waits this long for the Git lock, so
/// a long diff or snapshot of another task delays it but a lock held by a
/// stuck process does not keep a thread forever.
const IMPORT_WAIT: Duration = Duration::from_secs(10 * 60);
const IMPORT_RETRY: Duration = Duration::from_secs(1);

fn import_after_wait(database: &Path, task_id: i64) -> Result<()> {
    let deadline = Instant::now() + IMPORT_WAIT;
    let lock = loop {
        // Waits for this host's threads; another process refuses at once.
        match Lock::at_waiting(&database.with_extension("git-lock")) {
            Err(error) if error.is::<GitWorkspaceBusy>() && Instant::now() < deadline => {
                std::thread::sleep(IMPORT_RETRY);
            }
            lock => break lock,
        }
    };
    waiting(|tasks| tasks.remove(&task_id));
    let lock = lock?;
    // Read under the lock: removal may have retired the worktree meanwhile.
    let db = rusqlite::Connection::open(database)?;
    db.busy_timeout(Duration::from_secs(3))?;
    match load(&db, task_id)? {
        Some(workspace) => import(&lock, &workspace),
        None => Ok(()),
    }
}
