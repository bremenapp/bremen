//! Per-call workspace snapshots: start and end trees, and a backup before each
//! restore, pinned by hidden refs. They serve call diffs, restore, undo and ref
//! cleanup.
use super::diff::{changed_files, diff_trees, outside_checkout};
use super::workspace::{
    args, entry, git, identity, load, metadata, oid, open_regular, paths, relative,
    source_repository_present, validate, validate_link, without_filters, GitFiles, Lock,
    PreviewPaths, METADATA_LIMIT, STAGE_PATHS,
};
use crate::{
    store, Attempt, AttemptDiff, AttemptFileList, AttemptSnapshots, Checkpoint, GitWorkspace,
    SnapshotPhase, Store, TaskState, WorkspaceRestore, WorkspaceRestoreStatus, WorkspaceSnapshot,
};
use anyhow::{ensure, Context, Result};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// A pending restore checkpoint is the restore lease. It survives host death and keeps
/// admission/cleanup out until explicit recovery obtains the inherited Git lock.
pub(crate) fn ensure_no_workspace_restore(
    db: &Connection,
    workspace: &Path,
    recovering: Option<i64>,
) -> Result<()> {
    let mut query = db.prepare(
        "SELECT t.workspace FROM checkpoints c INDEXED BY checkpoints_restore JOIN tasks t ON t.id=c.task_id WHERE json_extract(c.data,'$.workspace_snapshot.restore') IS NOT NULL AND json_extract(c.data,'$.workspace_snapshot.restore.pending')=1 AND c.id=(SELECT max(id) FROM checkpoints WHERE task_id=c.task_id) AND (?1 IS NULL OR t.id!=?1)",
    )?;
    for path in query.query_map([recovering], |r| r.get::<_, String>(0))? {
        let path = PathBuf::from(path?);
        ensure!(
            !path.starts_with(workspace) && !workspace.starts_with(&path),
            anyhow::Error::new(store::WorkspaceBusy)
                .context("A workspace restore is unfinished; undo it before continuing")
        );
    }
    Ok(())
}

fn prefix(db: &Connection, task_id: i64) -> Result<String> {
    let identity: String = db.query_row("SELECT identity FROM timeline_meta", [], |r| r.get(0))?;
    ensure!(
        !identity.is_empty() && identity.bytes().all(|c| c.is_ascii_hexdigit()),
        "Invalid snapshot storage identity"
    );
    Ok(format!("refs/bremen/{identity}/{task_id}/"))
}

fn put(db: &Connection, checkpoint: &Checkpoint) -> Result<()> {
    db.execute(
        "UPDATE checkpoints SET data=?2 WHERE id=?1",
        params![checkpoint.id, store::encode(checkpoint)?],
    )?;
    Ok(())
}

/// Bremen's own index for one worktree's snapshots. A fresh index made Git
/// hash every file of the worktree twice per writing call; kept between
/// captures, it lets Git rehash only files whose stat data changed. It lives
/// in the app's data, outside every folder a role may write, so its stat
/// cache is trusted where the worktree's real index is not. Git smudges
/// racily clean entries when it writes an index and ctime is checked, with
/// files changed since the last capture began hashed again, so a rewrite that
/// restores a file's times is still rehashed.
pub(super) fn snapshot_index(database: &Path, directory: &Path) -> Result<PathBuf> {
    Ok(database.with_extension("snapshot-indexes").join(
        directory
            .file_name()
            .context("Invalid managed worktree path")?,
    ))
}

/// The hashing rules the kept index was built under, beside it.
pub(super) fn rules_path(index: &Path) -> PathBuf {
    beside(index, ".rules")
}

fn beside(index: &Path, suffix: &str) -> PathBuf {
    let mut path = index.as_os_str().to_owned();
    path.push(suffix);
    PathBuf::from(path)
}

/// What decides how Git hashes a file and that its stat cache cannot see:
/// the repository's configuration, attribute files and Git's version. A
/// change starts a new snapshot index.
fn hashing_rules(
    lock: &Lock,
    root: &Path,
    selected: &BTreeSet<PathBuf>,
    overrides: &[OsString],
) -> Result<String> {
    let mut hash = Sha256::new();
    let mut values = overrides.to_vec();
    values.extend(args(&["config", "--list", "-z"]));
    let config = git(lock, root, true, &values, None, None, METADATA_LIMIT)?;
    ensure!(
        config.total <= METADATA_LIMIT as u64,
        "Git configuration exceeds the supported size"
    );
    hash.update(&config.bytes);
    hash.update(metadata(lock, root, true, &["--version"])?);
    let info = metadata(
        lock,
        root,
        true,
        &["rev-parse", "--git-path", "info/attributes"],
    )?;
    let mut files = vec![root.join(std::str::from_utf8(&info)?.trim_end_matches('\n'))];
    for setting in config.bytes.split(|b| *b == 0) {
        if let Some(path) = setting.strip_prefix(b"core.attributesfile\n") {
            files.push(PathBuf::from(std::str::from_utf8(path)?));
        }
    }
    files.extend(
        selected
            .iter()
            .filter(|path| {
                path.file_name()
                    .is_some_and(|name| name == ".gitattributes")
            })
            .map(|path| root.join(path)),
    );
    for file in files {
        hash.update(file.as_os_str().as_encoded_bytes());
        hash.update([0]);
        // Git reads only regular attribute files. The role can swap one for
        // a FIFO after this check, so the read never waits on one.
        match fs::symlink_metadata(&file) {
            Ok(info) if info.is_file() => {
                let mut bytes = Vec::new();
                std::io::Read::read_to_end(&mut open_regular(&file)?, &mut bytes)?;
                hash.update(bytes.len().to_le_bytes());
                hash.update(bytes);
            }
            Ok(_) => hash.update(b"other"),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => hash.update(b"missing"),
            Err(error) => return Err(error.into()),
        }
    }
    Ok(format!("{:x}", hash.finalize()))
}

/// The snapshot tree from the worktree's kept index. Entries the real index
/// records with another mode are seeded from it first, as a fresh capture
/// seeds every entry, so `core.fileMode=false` keeps the task's modes; other
/// entries keep their stat cache. Paths no longer selected or present leave.
fn kept_index_tree(
    lock: &Lock,
    workspace: &GitWorkspace,
    selected: &PreviewPaths,
    index: &Path,
    overrides: &[OsString],
) -> Result<String> {
    let root = &workspace.directory;
    let mut overrides = overrides.to_vec();
    // Only Git's own stat comparison decides that a file is unchanged.
    overrides.extend(args(&[
        "-c",
        "core.fsmonitor=false",
        "-c",
        "core.untrackedCache=false",
        "-c",
        "core.trustctime=true",
        "-c",
        "core.checkStat=default",
        "-c",
        "core.splitIndex=false",
    ]));
    let started = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs();
    let rules = hashing_rules(lock, root, &selected.selected, &overrides)?;
    let stamp = rules_path(index);
    // The rules, then the second the capture that wrote the index began.
    let saved = fs::read_to_string(&stamp).unwrap_or_default();
    let since = match saved.split_once('\n') {
        Some((saved, since)) if saved == rules => since.parse::<i64>().ok(),
        _ => {
            remove_kept_index(index)?;
            None
        }
    };
    fs::create_dir_all(index.parent().context("Invalid snapshot index path")?)?;
    let files = Some(GitFiles {
        index: Some(index),
        objects: None,
    });
    let run = |command: &[&str], input: Option<&[u8]>, limit: usize| {
        let mut values = overrides.clone();
        values.extend(args(command));
        let out = git(lock, root, true, &values, input, files, limit)?;
        ensure!(
            out.total <= limit as u64,
            "Git output exceeds the supported size"
        );
        Ok::<_, anyhow::Error>(out.bytes)
    };
    if !index.exists() {
        run(&["read-tree", "--empty"], None, 1024)?;
    }
    let modes = |entries: &[u8]| -> Result<BTreeMap<PathBuf, (String, Vec<u8>)>> {
        let mut modes = BTreeMap::new();
        for entry in entries.split(|b| *b == 0).filter(|e| !e.is_empty()) {
            let split = entry
                .iter()
                .position(|b| *b == b'\t')
                .context("invalid Git index entry")?;
            let header = std::str::from_utf8(&entry[..split])?;
            let mode = header.split(' ').next().unwrap_or_default().to_owned();
            modes.insert(relative(&entry[split + 1..])?, (mode, entry.to_vec()));
        }
        Ok(modes)
    };
    let kept = modes(&run(&["ls-files", "--stage", "-z"], None, METADATA_LIMIT)?)?;
    let real = modes(&selected.index_entries)?;
    let mut seeds = Vec::new();
    let mut records = Vec::new();
    let mut present = BTreeSet::new();
    for relative in &selected.selected {
        let Some((path, meta)) = entry(root, relative)? else {
            continue;
        };
        ensure!(
            meta.is_file() || meta.file_type().is_symlink(),
            "unsupported Git workspace entry: {}",
            relative.display()
        );
        if meta.file_type().is_symlink() {
            validate_link(root, relative, &path)?;
        }
        present.insert(relative);
        records.extend_from_slice(relative.as_os_str().as_encoded_bytes());
        records.push(0);
        let kept_entry = kept.get(relative);
        let kept_mode = kept_entry.map(|(mode, _)| mode);
        match real.get(relative) {
            Some((mode, line)) if kept_mode != Some(mode) => {
                seeds.extend_from_slice(line);
                seeds.push(0);
            }
            // A fresh capture adds an untracked file with no entry to follow.
            None if kept_mode.is_some_and(|mode| mode != "100644") => {
                seeds.extend_from_slice(
                    format!("0 {}\t", "0".repeat(workspace.source_head.len())).as_bytes(),
                );
                seeds.extend_from_slice(relative.as_os_str().as_encoded_bytes());
                seeds.push(0);
            }
            // Git compares ctime in whole seconds, so a write in the second
            // Git last read a file can look unchanged. A file changed since
            // the last capture began is hashed again, without its stat data.
            _ => {
                if let Some((_, line)) =
                    kept_entry.filter(|_| since.is_none_or(|since| meta.ctime() >= since))
                {
                    seeds.extend_from_slice(line);
                    seeds.push(0);
                }
            }
        }
    }
    for relative in kept.keys().filter(|path| !present.contains(path)) {
        // A zero mode removes the entry.
        seeds.extend_from_slice(
            format!("0 {}\t", "0".repeat(workspace.source_head.len())).as_bytes(),
        );
        seeds.extend_from_slice(relative.as_os_str().as_encoded_bytes());
        seeds.push(0);
    }
    if !seeds.is_empty() {
        run(
            &["update-index", "--add", "--replace", "-z", "--index-info"],
            Some(&seeds),
            1024,
        )?;
    }
    if !records.is_empty() {
        run(&STAGE_PATHS, Some(&records), 1024)?;
    }
    let tree = oid(&run(&["write-tree"], None, 1024)?)?;
    fs::write(&stamp, format!("{rules}\n{started}"))?;
    Ok(tree)
}

/// Remove the kept index, its rules and a lock file Git left on it. Only Git
/// run under `Lock` writes this index, and `Lock` refuses while a Git child of
/// an earlier holder may still run, so a lock file found here is stale, such
/// as one left by a power loss during `update-index`.
pub(super) fn remove_kept_index(index: &Path) -> Result<()> {
    for file in [
        index.to_path_buf(),
        rules_path(index),
        beside(index, ".lock"),
    ] {
        match fs::remove_file(&file) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error.into()),
            _ => {}
        }
    }
    Ok(())
}

/// Stage the worktree in its kept snapshot index with the repository's
/// object store. Only that index and the new hidden ref are changed. The
/// parent commit records HEAD at capture time without moving it or the task
/// branch. A failed capture drops the kept index, so the next one starts fresh.
/// The task's commits are imported first: the snapshot's parent and every
/// object it names must be in the repository's own store. When a ref under
/// the task's `pinned` prefix already holds a commit with this tree and HEAD,
/// such as a start that repeats the previous end, capture returns that commit
/// and writes no commit or ref. Refs leave only with the whole prefix.
fn capture(
    lock: &Lock,
    database: &Path,
    workspace: &GitWorkspace,
    pinned: &str,
    name: &str,
) -> Result<String> {
    validate(workspace)?;
    ensure!(!workspace.retired, "Restore the managed worktree first");
    super::task_objects::import(lock, workspace)?;
    let root = &workspace.directory;
    let head = oid(&metadata(lock, root, true, &["rev-parse", "HEAD"])?)?;
    #[cfg(test)]
    super::tests::snapshots::during_capture();
    let selected = paths(lock, root, true)?;
    let overrides = without_filters(lock, root, true)?;
    let index = snapshot_index(database, root)?;
    let snapshot_tree = kept_index_tree(lock, workspace, &selected, &index, &overrides)
        .inspect_err(|_| {
            let _ = remove_kept_index(&index);
        })?;
    let held = metadata(
        lock,
        root,
        true,
        &[
            "for-each-ref",
            "--format=%(objectname) %(tree) %(parent)",
            pinned,
        ],
    )?;
    let same = std::str::from_utf8(&held)?.lines().find_map(|line| {
        let mut fields = line.split(' ');
        let commit = fields.next()?;
        (fields.next() == Some(&snapshot_tree)
            && fields.next() == Some(&head)
            && fields.next().is_none())
        .then(|| oid(commit.as_bytes()))
    });
    if let Some(commit) = same {
        return commit;
    }
    let temporary = tempfile::Builder::new().prefix("snapshot-").tempdir()?;
    // SQLite may reuse an id after a rolled-back transaction. An orphaned ref
    // must remain recoverable without blocking or replacing a later boundary.
    let reference = format!(
        "{pinned}{name}/{}",
        temporary
            .path()
            .file_name()
            .and_then(|n| n.to_str())
            .context("Invalid snapshot reference")?
    );
    let commit = oid(&metadata(
        lock,
        root,
        true,
        &[
            "-c",
            "user.name=Bremen",
            "-c",
            "user.email=snapshots@bremen.local",
            "commit-tree",
            &snapshot_tree,
            "-p",
            &head,
            "-m",
            "Bremen workspace snapshot",
        ],
    )?)?;
    // Zero old-id makes every boundary immutable, including a repeated start.
    metadata(
        lock,
        root,
        true,
        &["update-ref", &reference, &commit, &"0".repeat(commit.len())],
    )?;
    Ok(commit)
}

fn has_snapshot(db: &Connection, attempt: &Attempt, phase: SnapshotPhase) -> Result<bool> {
    let phase = match phase {
        SnapshotPhase::Start => "start",
        SnapshotPhase::End => "end",
        _ => anyhow::bail!("Invalid attempt snapshot phase"),
    };
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM checkpoints WHERE task_id=?1 AND json_extract(data,'$.attempt_id')=?2 AND json_extract(data,'$.workspace_snapshot.phase')=?3)",
        params![attempt.task_id, attempt.id, phase], |r| r.get(0),
    )?)
}

/// Capture while the durable execution lease excludes other workspace writers,
/// without holding SQLite's writer. The caller persists this result only after
/// rechecking the lease in its short transaction; CLI launch waits for that save.
pub(crate) fn capture_attempt_snapshot(
    db: &Connection,
    database: &Path,
    attempt: &Attempt,
    phase: SnapshotPhase,
) -> Result<Option<WorkspaceSnapshot>> {
    if !attempt.assignment.writes_workspace || has_snapshot(db, attempt, phase)? {
        return Ok(None);
    }
    let Some(workspace) = load(db, attempt.task_id)?.filter(|g| g.worktree.is_some()) else {
        return Ok(None);
    };
    store::owns_lease(db, attempt)?;
    let result = (|| {
        let lock = Lock::at_waiting(&database.with_extension("git-lock"))?;
        capture(
            &lock,
            database,
            &workspace,
            &prefix(db, attempt.task_id)?,
            &format!("attempt-{}", attempt.id),
        )
    })();
    let (commit, error) = match result {
        Ok(commit) => (Some(commit), None),
        Err(error) => (None, Some(format!("{error:#}"))),
    };
    Ok(Some(WorkspaceSnapshot {
        phase,
        commit,
        error,
        restore: None,
    }))
}

pub(crate) fn save_attempt_snapshot(
    db: &Connection,
    attempt: &Attempt,
    snapshot: WorkspaceSnapshot,
    revision: String,
) -> Result<()> {
    store::owns_lease(db, attempt)?;
    if has_snapshot(db, attempt, snapshot.phase)? {
        return Ok(());
    }
    let task = store::task(db, attempt.task_id)?;
    let progress = store::latest_checkpoint(db, task.id)?
        .map(|c| c.progress)
        .unwrap_or_default();
    let mut checkpoint =
        store::save_checkpoint_record(db, &task, Some(attempt), progress, revision)?;
    checkpoint.workspace_snapshot = Some(snapshot);
    put(db, &checkpoint)
}

pub(super) fn commits(db: &Connection, task_id: i64, attempt_id: i64) -> Result<AttemptSnapshots> {
    let attempt = store::attempt(db, attempt_id)?;
    ensure!(
        attempt.task_id == task_id,
        "The call belongs to another task"
    );
    let latest_restore = db.query_row(
        "SELECT data FROM checkpoints WHERE task_id=?1 AND json_extract(data,'$.workspace_snapshot.restore') IS NOT NULL ORDER BY id DESC LIMIT 1",
        [task_id], |r| r.get::<_, String>(0),
    ).optional()?.map(store::decode).transpose()?;
    let mut result = AttemptSnapshots {
        attempt_id,
        terminal_overlap: crate::terminal::overlaps(db, task_id, attempt_id)?,
        running: attempt.ended_ms.is_none(),
        writes_workspace: attempt.assignment.writes_workspace,
        checkpoint_id: store::latest_checkpoint(db, task_id)?.map(|c| c.id),
        latest_restore,
        start: None,
        end: None,
    };
    let mut query = db.prepare(
        "SELECT data FROM checkpoints WHERE task_id=?1 AND json_extract(data,'$.attempt_id')=?2 AND json_extract(data,'$.workspace_snapshot.phase') IN ('start','end') ORDER BY id",
    )?;
    for row in query.query_map(params![task_id, attempt_id], |r| r.get::<_, String>(0))? {
        let checkpoint: Checkpoint = store::decode(row?)?;
        match checkpoint.workspace_snapshot.as_ref().map(|s| s.phase) {
            Some(SnapshotPhase::Start) if result.start.is_none() => result.start = Some(checkpoint),
            Some(SnapshotPhase::End) if result.end.is_none() => result.end = Some(checkpoint),
            _ => {}
        }
    }
    Ok(result)
}

pub(super) fn snapshot_commit(checkpoint: &Checkpoint) -> Result<&str> {
    checkpoint
        .workspace_snapshot
        .as_ref()
        .and_then(|s| s.commit.as_deref())
        .context("This boundary has no restorable snapshot")
}

// Read immutable commits from the common directory, including after a checkout
// is retired. Never trust a caller-supplied object id or ref for restore/diff.
pub(super) fn repository(workspace: &GitWorkspace) -> Result<&Path> {
    let worktree = workspace
        .worktree
        .as_ref()
        .context("The managed Git repository is missing")?;
    ensure!(
        identity(&worktree.common_directory)? == worktree.common_identity,
        "The source Git repository changed"
    );
    Ok(&worktree.common_directory)
}

fn compare(
    lock: &Lock,
    workspace: &GitWorkspace,
    attempt_id: i64,
    start: &str,
    end: &str,
) -> Result<AttemptDiff> {
    let repository = repository(workspace)?;
    let directory = repository.to_str().context("Invalid Git directory path")?;
    let (files, patch) = diff_trees(
        lock,
        repository,
        false,
        (start, end),
        None,
        &outside_checkout(directory, end),
    )?;
    let truncated = patch.total > patch.bytes.len() as u64;
    Ok(AttemptDiff {
        attempt_id,
        terminal_overlap: false,
        start_commit: start.into(),
        end_commit: end.into(),
        files,
        patch: patch.bytes,
        total_bytes: patch.total,
        truncated,
    })
}

/// The mode of a rewritten file: the read and write bits it had before, and
/// when the snapshot says it is executable, run permission for whoever could
/// read it.
fn restored_mode(before: u32, executable: bool) -> u32 {
    (before & 0o666) | if executable { (before & 0o444) >> 2 } else { 0 }
}

/// Check every obstructing file before mutation. Git checkout/reset can delete
/// ignored obstructions, so those paths are explicitly protected here.
fn restore_files(lock: &Lock, workspace: &GitWorkspace, backup: &str, commit: &str) -> Result<()> {
    validate(workspace)?;
    let root = &workspace.directory;
    let changed = metadata(
        lock,
        root,
        true,
        &[
            "diff-tree",
            "--no-commit-id",
            "--name-only",
            "--no-renames",
            "-r",
            "-z",
            backup,
            commit,
            "--",
        ],
    )?;
    let changed: BTreeSet<_> = changed
        .split(|c| *c == 0)
        .filter(|p| !p.is_empty())
        .map(relative)
        .collect::<Result<_>>()?;
    let current = paths(lock, root, true)?.selected;
    let target = metadata(
        lock,
        root,
        true,
        &["ls-tree", "-r", "--name-only", "-z", commit],
    )?;
    let target: BTreeSet<_> = target
        .split(|c| *c == 0)
        .filter(|p| !p.is_empty())
        .map(relative)
        .collect::<Result<BTreeSet<_>>>()?
        .intersection(&changed)
        .cloned()
        .collect();
    let ignored = metadata(
        lock,
        root,
        true,
        &[
            "ls-files",
            "--others",
            "--ignored",
            "--exclude-standard",
            "--directory",
            "-z",
        ],
    )?;
    for ignored in ignored.split(|c| *c == 0).filter(|p| !p.is_empty()) {
        let ignored = relative(ignored.strip_suffix(b"/").unwrap_or(ignored))?;
        ensure!(
            !target
                .iter()
                .any(|p| p.starts_with(&ignored) || ignored.starts_with(p)),
            "An ignored path blocks restoring this snapshot: {}",
            ignored.display()
        );
    }
    // Check parent links without following them. A selected file/link may be
    // replaced by a directory, but an unselected obstruction must survive.
    for path in &target {
        let mut part = PathBuf::new();
        for component in path.components() {
            part.push(component);
            match fs::symlink_metadata(root.join(&part)) {
                Ok(info) if !info.is_dir() => {
                    ensure!(
                        current.contains(&part),
                        "An untracked path blocks restoring this snapshot: {}",
                        part.display()
                    );
                    break;
                }
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => break,
                Err(e) => return Err(e.into()),
            }
        }
    }
    let mut remove = Vec::new();
    // A snapshot is a Git tree, which keeps only the executable bit. A file
    // that is rewritten keeps the other permission bits it has now.
    let mut modes = Vec::new();
    for path in current.intersection(&changed) {
        if let Some((absolute, info)) = entry(root, path)? {
            ensure!(
                info.is_file() || info.is_symlink(),
                "Unsupported workspace entry: {}",
                path.display()
            );
            if info.is_file() && target.contains(path) {
                modes.push((absolute.clone(), info.permissions().mode()));
            }
            remove.push(absolute);
        }
    }
    // No recursive removal: ignored contents and nested repositories survive.
    // Empty directories obstructing a target are removed only after selected
    // files have gone. Remaining contents cause restore to fail safely.
    for path in remove {
        fs::remove_file(&path)?;
        let mut parent = path.parent();
        while let Some(directory) = parent.filter(|p| *p != root) {
            if fs::remove_dir(directory).is_err() {
                break;
            }
            parent = directory.parent();
        }
    }
    for path in &target {
        let absolute = root.join(path);
        if fs::symlink_metadata(&absolute).is_ok_and(|m| m.is_dir()) {
            fs::remove_dir(&absolute)
                .with_context(|| format!("A directory blocks restoring {}", path.display()))?;
        }
    }
    // Only changed target paths are materialized through a private index. The
    // real index follows HEAD so snapshot-only files remain untracked.
    let temporary = tempfile::tempdir()?;
    let index = temporary.path().join("index");
    let files = Some(GitFiles {
        index: Some(&index),
        objects: None,
    });
    let overrides = without_filters(lock, root, true)?;
    if !target.is_empty() {
        let mut values = overrides.clone();
        values.extend(args(&["read-tree", commit]));
        git(lock, root, true, &values, None, files, 1024)?;
        let mut records = Vec::new();
        for path in &target {
            records.extend_from_slice(path.as_os_str().as_encoded_bytes());
            records.push(0);
        }
        let mut values = overrides.clone();
        values.extend(super::workspace::parallel_checkout(lock, root));
        values.extend(args(&["checkout-index", "--force", "-z", "--stdin"]));
        git(lock, root, true, &values, Some(&records), files, 1024)?;
    }
    for (path, before) in modes {
        let info = fs::symlink_metadata(&path)?;
        if !info.is_file() {
            continue;
        }
        let written = info.permissions().mode() & 0o777;
        let mode = restored_mode(before, written & 0o111 != 0);
        if mode != written {
            fs::set_permissions(&path, fs::Permissions::from_mode(mode))?;
        }
    }
    let mut values = overrides;
    values.extend(args(&["read-tree", "--reset", "HEAD"]));
    git(lock, root, true, &values, None, None, 1024)?;
    Ok(())
}

/// The task view reads the latest restore on every refresh, and every turn
/// start and Changes read checks all tasks for an unfinished one. Most tasks
/// have none; this index keeps those reads from decoding every checkpoint.
pub(crate) fn install(db: &rusqlite::Connection) -> Result<()> {
    db.execute_batch("CREATE INDEX IF NOT EXISTS checkpoints_restore ON checkpoints(task_id,id) WHERE json_extract(data,'$.workspace_snapshot.restore') IS NOT NULL;")?;
    Ok(())
}
impl Store {
    pub fn workspace_restore_status(&self, task_id: i64) -> Result<Option<WorkspaceRestoreStatus>> {
        self.task(task_id)?;
        let raw: Option<String> = self.db.query_row(
            "SELECT data FROM checkpoints INDEXED BY checkpoints_restore WHERE task_id=?1 AND json_extract(data,'$.workspace_snapshot.restore') IS NOT NULL ORDER BY id DESC LIMIT 1",
            [task_id], |r| r.get(0),
        ).optional()?;
        let Some(raw) = raw else { return Ok(None) };
        let checkpoint: Checkpoint = store::decode(raw)?;
        let restore = checkpoint
            .workspace_snapshot
            .as_ref()
            .and_then(|s| s.restore.as_ref())
            .context("Missing workspace restore")?;
        let original = self.attempt(restore.attempt_id)?;
        let role = if let Some(binding) = &original.assignment.crew {
            self.crew_revision(binding.crew)?
                .config
                .role(&original.assignment.role)?
                .name
                .clone()
        } else {
            original.assignment.role.clone()
        };
        // Admission records its input checkpoint transactionally. Unlike wall-clock
        // timestamps this also orders a new execution in the same millisecond.
        let execution_started = self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM attempts WHERE task_id=?1 AND json_extract(data,'$.input_checkpoint')>=?2)",
            params![task_id, checkpoint.id], |r| r.get(0),
        )?;
        // Count saved writing role attempts and direct turns, not read-only calls, Lead turns or
        // loaded thread rows. Undo retains the original rewind's call boundary.
        let mut boundary = checkpoint.clone();
        while let Some(id) = boundary
            .workspace_snapshot
            .as_ref()
            .and_then(|s| s.restore.as_ref())
            .and_then(|r| r.undo_of)
        {
            boundary = self.checkpoint(id)?;
        }
        let later_calls: i64 = self.db.query_row(
            &format!("SELECT count(*) FROM attempts WHERE task_id=?1 AND id>?2 AND {} AND coalesce(json_extract(data,'$.input_checkpoint'),0)<?3", store::WRITING_CALL),
            params![task_id, original.id, boundary.id], |r| r.get(0),
        )?;
        Ok(Some(WorkspaceRestoreStatus {
            checkpoint_id: store::latest_checkpoint(&self.db, task_id)?
                .context("Missing task checkpoint")?
                .id,
            checkpoint,
            role,
            later_calls: later_calls.try_into()?,
            execution_started,
        }))
    }

    pub fn attempt_snapshots(&self, task_id: i64, attempt_id: i64) -> Result<AttemptSnapshots> {
        self.task(task_id)?;
        commits(&self.db, task_id, attempt_id)
    }

    /// The role filter needs paths and counts only. Missing snapshots are normal.
    pub fn attempt_file_list(
        &self,
        task_id: i64,
        attempt_id: i64,
    ) -> Result<Option<AttemptFileList>> {
        let snapshots = self.attempt_snapshots(task_id, attempt_id)?;
        if snapshots.running || !snapshots.writes_workspace {
            return Ok(None);
        }
        let (Some(start), Some(end)) = (&snapshots.start, &snapshots.end) else {
            return Ok(None);
        };
        let (Ok(start), Ok(end)) = (snapshot_commit(start), snapshot_commit(end)) else {
            return Ok(None);
        };
        let Some(workspace) = load(&self.db, task_id)? else {
            return Ok(None);
        };
        let lock = Lock::acquire(self)?;
        let root = repository(&workspace)?;
        let directory = root.to_str().context("Invalid Git directory path")?;
        let files = changed_files(
            &lock,
            root,
            false,
            (start, end),
            None,
            &outside_checkout(directory, end),
        )?;
        Ok(Some(AttemptFileList {
            attempt_id,
            start_commit: start.into(),
            end_commit: end.into(),
            files,
        }))
    }

    pub fn attempt_diff(&self, task_id: i64, attempt_id: i64) -> Result<AttemptDiff> {
        let snapshots = self.attempt_snapshots(task_id, attempt_id)?;
        ensure!(snapshots.start.is_some(), "The call has no start snapshot");
        ensure!(snapshots.end.is_some(), "The call has no end snapshot");
        self.diff_between(task_id, &snapshots, &snapshots)?
            .context("The task has no managed Git workspace")
    }

    /// What a run of calls changed, from the first call's start snapshot to
    /// the last one's end. None when either boundary is missing.
    pub(crate) fn calls_diff(&self, task_id: i64, calls: &[i64]) -> Result<Option<AttemptDiff>> {
        let (Some(&first), Some(&last)) = (calls.first(), calls.last()) else {
            return Ok(None);
        };
        let first = commits(&self.db, task_id, first)?;
        let last = commits(&self.db, task_id, last)?;
        let Some(mut diff) = self.diff_between(task_id, &first, &last)? else {
            return Ok(None);
        };
        // The two ends' overlap is already in the boundaries' reads.
        for id in calls.iter().skip(1).take(calls.len().saturating_sub(2)) {
            diff.terminal_overlap |= crate::terminal::overlaps(&self.db, task_id, *id)?;
        }
        Ok(Some(diff))
    }

    fn diff_between(
        &self,
        task_id: i64,
        first: &AttemptSnapshots,
        last: &AttemptSnapshots,
    ) -> Result<Option<AttemptDiff>> {
        let (Some(start), Some(end)) = (&first.start, &last.end) else {
            return Ok(None);
        };
        let Some(workspace) = load(&self.db, task_id)? else {
            return Ok(None);
        };
        let lock = Lock::acquire(self)?;
        let mut diff = compare(
            &lock,
            &workspace,
            last.attempt_id,
            snapshot_commit(start)?,
            snapshot_commit(end)?,
        )?;
        diff.terminal_overlap = first.terminal_overlap || last.terminal_overlap;
        Ok(Some(diff))
    }

    #[cfg(test)]
    /// The durable restore checkpoint holds a lease from before backup capture until
    /// the resulting fingerprint is committed. Branch refs and HEAD stay put;
    /// only changed files are written and the real index follows HEAD.
    pub fn restore_attempt(
        &mut self,
        task_id: i64,
        attempt_id: i64,
        expected_checkpoint: i64,
    ) -> Result<Checkpoint> {
        self.restore_attempt_cleaning(task_id, attempt_id, expected_checkpoint, None)
    }

    pub(crate) fn restore_attempt_cleaning(
        &mut self,
        task_id: i64,
        attempt_id: i64,
        expected_checkpoint: i64,
        cleanup: Option<&mut dyn FnMut() -> Result<()>>,
    ) -> Result<Checkpoint> {
        let snapshots = self.attempt_snapshots(task_id, attempt_id)?;
        let start = snapshots.start.context("The call has no start snapshot")?;
        self.restore_snapshot(
            task_id,
            attempt_id,
            snapshot_commit(&start)?.to_owned(),
            None,
            expected_checkpoint,
            cleanup,
        )
    }

    #[cfg(test)]
    pub fn undo_workspace_restore(
        &mut self,
        task_id: i64,
        restore_checkpoint: i64,
        expected_checkpoint: i64,
    ) -> Result<Checkpoint> {
        self.undo_workspace_restore_cleaning(task_id, restore_checkpoint, expected_checkpoint, None)
    }

    pub(crate) fn undo_workspace_restore_cleaning(
        &mut self,
        task_id: i64,
        restore_checkpoint: i64,
        expected_checkpoint: i64,
        cleanup: Option<&mut dyn FnMut() -> Result<()>>,
    ) -> Result<Checkpoint> {
        let checkpoint = self.checkpoint(restore_checkpoint)?;
        ensure!(
            checkpoint.task_id == task_id,
            "The restore belongs to another task"
        );
        let restore = checkpoint
            .workspace_snapshot
            .as_ref()
            .and_then(|s| s.restore.as_ref())
            .context("This checkpoint is not a workspace restore")?;
        self.restore_snapshot(
            task_id,
            restore.attempt_id,
            snapshot_commit(&checkpoint)?.to_owned(),
            Some(restore_checkpoint),
            expected_checkpoint,
            cleanup,
        )
    }

    fn restore_snapshot(
        &mut self,
        task_id: i64,
        attempt_id: i64,
        target: String,
        undo_of: Option<i64>,
        expected_checkpoint: i64,
        cleanup: Option<&mut dyn FnMut() -> Result<()>>,
    ) -> Result<Checkpoint> {
        let lock = Lock::acquire(self)?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let task = store::task(&tx, task_id)?;
        ensure!(
            matches!(
                task.state,
                TaskState::Ready
                    | TaskState::Waiting
                    | TaskState::Interrupted
                    | TaskState::Completed
            ),
            "Stop the task before restoring files"
        );
        crate::trash::ensure_workspace_available(&tx, &task.workspace)?;
        store::workspace_executions_free(&tx, &task.workspace)?;
        if cleanup.is_none() {
            crate::terminal::ensure_workspace_idle(&task.workspace)?;
        }
        ensure_no_workspace_restore(&tx, &task.workspace, Some(task_id))?;
        let previous =
            store::latest_checkpoint(&tx, task_id)?.context("The task checkpoint is missing")?;
        ensure!(
            previous.id == expected_checkpoint,
            "The task changed. Reload it before restoring files"
        );
        let workspace = load(&tx, task_id)?.context("The task has no managed Git workspace")?;
        validate(&workspace)?;
        ensure!(!workspace.retired, "Restore the managed worktree first");
        if let Some(flow) = crate::orchestration::storage::read_state(&tx, task_id)? {
            ensure!(
                flow.active.is_none()
                    || matches!(
                        flow.active,
                        Some(crate::orchestration::ActiveStep::Cancelled)
                    ),
                "Stop the task before restoring files"
            );
        }
        // Reserve the folder before the backup, so Git and fingerprint reads
        // need no SQLite writer. Until the backup is durable no files may change.
        let mut saved = store::save_checkpoint_record(
            &tx,
            &task,
            None,
            previous.progress,
            previous.workspace_revision,
        )?;
        saved.workspace_snapshot = Some(WorkspaceSnapshot {
            phase: if undo_of.is_some() {
                SnapshotPhase::Undo
            } else {
                SnapshotPhase::Restore
            },
            commit: None,
            error: None,
            restore: Some(WorkspaceRestore {
                attempt_id,
                target_commit: target.clone(),
                undo_of,
                pending: true,
                applied: false,
            }),
        });
        // Replacing our own pending lease is explicit recovery. The inherited
        // Git lock above proves no earlier Git child can still write the folder.
        tx.execute("UPDATE checkpoints SET data=json_set(data,'$.workspace_snapshot.restore.pending',json('false')) WHERE task_id=?1 AND json_extract(data,'$.workspace_snapshot.restore.pending')=1", [task_id])?;
        put(&tx, &saved)?;
        tx.commit()?;
        let result = (|| {
            // Targets, revisions and task eligibility were checked before the
            // durable reservation. Release SQLite's writer before terminal
            // cleanup, whose ownership receipt also needs a database write.
            if let Some(cleanup) = cleanup {
                cleanup()?;
            }
            crate::terminal::ensure_workspace_idle(&task.workspace)?;
            let revision = store::task_workspace_revision(&self.db, &task.workspace)?;
            let backup = capture(
                &lock,
                &self.path,
                &workspace,
                &prefix(&self.db, task_id)?,
                &saved.id.to_string(),
            )?;
            let tx = self
                .db
                .transaction_with_behavior(TransactionBehavior::Immediate)?;
            ensure!(
                store::latest_checkpoint(&tx, task_id)?.map(|c| c.id) == Some(saved.id),
                "The restore checkpoint changed"
            );
            saved.workspace_revision = revision;
            saved
                .workspace_snapshot
                .as_mut()
                .context("Missing restore record")?
                .commit = Some(backup.clone());
            put(&tx, &saved)?;
            tx.commit()?;
            restore_files(&lock, &workspace, &backup, &target)?;
            store::task_workspace_revision(&self.db, &task.workspace)
        })();
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        ensure!(
            store::latest_checkpoint(&tx, task_id)?.map(|c| c.id) == Some(saved.id),
            "The restore checkpoint changed"
        );
        match result {
            Ok(revision) => {
                saved.workspace_revision = revision;
                let restore = saved
                    .workspace_snapshot
                    .as_mut()
                    .and_then(|s| s.restore.as_mut())
                    .context("Missing restore record")?;
                crate::blocking_problem::restore_problems(
                    &tx, task_id, attempt_id, saved.id, undo_of,
                )?;
                restore.applied = true;
                restore.pending = false;
                if let Some(mut flow) = crate::orchestration::storage::read_state(&tx, task_id)? {
                    flow.workspace_conflict = None;
                    crate::orchestration::storage::update(&tx, &mut flow)?;
                }
                put(&tx, &saved)?;
                tx.commit()?;
                Ok(saved)
            }
            Err(error) => {
                // Preserve the undo backup even if checkout or fingerprinting
                // failed partway. The old fingerprint forces reconciliation.
                let snapshot = saved
                    .workspace_snapshot
                    .as_mut()
                    .context("Missing restore record")?;
                snapshot.error = Some(format!("{error:#}"));
                // A Git child with unconfirmed termination retains both its OS
                // lock and the durable lease. Recovery may retry only after it stops.
                snapshot
                    .restore
                    .as_mut()
                    .context("Missing restore record")?
                    .pending = lock.child_running.get();
                let backup_saved = snapshot.commit.is_some();
                put(&tx, &saved)?;
                tx.commit()?;
                Err(error.context(if backup_saved {
                    format!("Restore failed; undo backup is checkpoint {}", saved.id)
                } else {
                    "Snapshot backup failed; no workspace files were changed. Retry the restore."
                        .into()
                }))
            }
        }
    }

    /// A receipt is saved with the accepted prompt, scoped to the provider's
    /// actual conversation. Other resumed roles still receive their own notice.
    pub(crate) fn workspace_restore_notice(
        &self,
        task_id: i64,
        attempt_id: i64,
    ) -> Result<Option<(i64, String)>> {
        let raw: Option<String> = self.db.query_row(
            "SELECT data FROM checkpoints WHERE task_id=?1 AND json_extract(data,'$.workspace_snapshot.restore.applied')=1 ORDER BY id DESC LIMIT 1",
            [task_id], |r| r.get(0),
        ).optional()?;
        let Some(raw) = raw else {
            return Ok(None);
        };
        let checkpoint: Checkpoint = store::decode(raw)?;
        let receipt = checkpoint.id;
        if let Some(conversation) = crate::providers::conversation_identity(self, attempt_id)? {
            let mut query = self.db.prepare(
                "SELECT DISTINCT p.attempt_id FROM prompt_inputs p JOIN attempts a ON a.id=p.attempt_id WHERE a.task_id=?1 AND json_extract(p.data,'$.workspace_restore_checkpoint')=?2",
            )?;
            for id in query.query_map(params![task_id, receipt], |r| r.get::<_, i64>(0))? {
                if crate::providers::conversation_identity(self, id?)?.as_ref()
                    == Some(&conversation)
                {
                    return Ok(None);
                }
            }
        }
        let restore = checkpoint
            .workspace_snapshot
            .and_then(|s| s.restore)
            .context("Missing workspace restore")?;
        let original = self.attempt(restore.attempt_id)?;
        let role = if let Some(binding) = &original.assignment.crew {
            self.crew_revision(binding.crew)?
                .config
                .role(&original.assignment.role)?
                .name
                .clone()
        } else {
            original.assignment.role
        };
        // One role working alone reads this itself: it has turns, and knows
        // neither a role name nor an attempt id.
        let action = match (
            restore.undo_of.is_some(),
            crate::task_plan::is_chat(&self.db, task_id)?,
        ) {
            (true, true) => "Undid the file restore; restored the files saved immediately before that restore.".into(),
            (true, false) => format!("Undid the file restore for the {role} call (attempt {}); restored the files saved immediately before that restore.", original.id),
            (false, true) => "Restored files to the state before one of your earlier turns.".into(),
            (false, false) => format!(
                "Restored files to the state before the {role} call (attempt {}).",
                original.id
            ),
        };
        Ok(Some((
            receipt,
            format!("[Bremen workspace restore] {action} The model conversation was not rewound."),
        )))
    }

    /// Checkpoints of one task can share a snapshot ref, so refs leave only
    /// with the task's whole prefix.
    pub(crate) fn remove_workspace_snapshots(&self, task_id: i64) -> Result<()> {
        let Some(workspace) = load(&self.db, task_id)? else {
            return Ok(());
        };
        // Refs in a repository the user moved, deleted or replaced are out of
        // reach; the records must not wait for them.
        let repository = match &workspace.worktree {
            Some(worktree) if source_repository_present(worktree)? => &worktree.common_directory,
            _ => return Ok(()),
        };
        let directory = repository.to_str().context("Invalid Git directory path")?;
        let lock = Lock::acquire(self)?;
        let prefix = prefix(&self.db, task_id)?;
        let refs = metadata(
            &lock,
            repository,
            false,
            &[
                "--git-dir",
                directory,
                "for-each-ref",
                "--format=%(refname)",
                &prefix,
            ],
        )?;
        for reference in std::str::from_utf8(&refs)?.lines() {
            ensure!(
                reference.starts_with(&prefix),
                "Unexpected snapshot reference"
            );
            metadata(
                &lock,
                repository,
                false,
                &["--git-dir", directory, "update-ref", "-d", reference],
            )?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;
    use std::time::Instant;

    #[test]
    fn a_rewritten_file_keeps_who_may_read_it_and_follows_the_snapshot_for_running() {
        for (before, executable, restored) in [
            (0o600, false, 0o600),
            (0o600, true, 0o700),
            (0o644, true, 0o755),
            (0o755, false, 0o644),
            (0o640, true, 0o750),
        ] {
            assert_eq!(restored_mode(before, executable), restored, "{before:o}");
        }
    }

    #[test]
    fn only_a_tasks_latest_pending_restore_holds_its_workspace() -> Result<()> {
        let root = tempfile::tempdir()?;
        let project = root.path().join("project");
        let other = root.path().join("other");
        fs::create_dir_all(&project)?;
        fs::create_dir_all(&other)?;
        let mut store = Store::open(&root.path().join("tasks.sqlite"))?;
        let restoring = store.create_task("restore", &project)?;
        let finished = store.create_task("finished", &other)?.id;
        let (restoring, project) = (restoring.id, restoring.workspace);
        let checkpoint = |task: i64, pending: Option<bool>| -> Result<()> {
            let data = pending.map_or_else(
                || serde_json::json!({}),
                |p| serde_json::json!({"workspace_snapshot":{"restore":{"pending":p}}}),
            );
            store.db.execute(
                "INSERT INTO checkpoints(task_id,data) VALUES(?1,?2)",
                params![task, data.to_string()],
            )?;
            Ok(())
        };
        checkpoint(restoring, None)?;
        checkpoint(restoring, Some(true))?;
        // An older pending restore no longer counts once a later one finished.
        checkpoint(finished, Some(true))?;
        checkpoint(finished, Some(false))?;
        let busy = |path: &Path, recovering: Option<i64>| {
            ensure_no_workspace_restore(&store.db, path, recovering)
                .is_err_and(|e| e.is::<store::WorkspaceBusy>())
        };
        assert!(busy(&project, None));
        assert!(
            busy(&project.join("src"), None),
            "A folder inside is held too"
        );
        assert!(
            !busy(&project, Some(restoring)),
            "Its own recovery may enter"
        );
        assert!(!busy(&other, None));
        checkpoint(restoring, None)?;
        assert!(!busy(&project, None), "Only the latest checkpoint counts");
        Ok(())
    }

    /// Offline comparison on a clean Bremen checkout, or on the local
    /// repository `APP_MEASURE_REPOSITORY` names. Each pair observes the
    /// same managed worktree; alternating order reduces warm-cache bias. No
    /// timing threshold: this checks snapshot stability and prints measurements.
    #[test]
    #[ignore = "clones Bremen and measures 20 snapshot/fingerprint pairs; run explicitly"]
    fn bremen_snapshot_and_fingerprint_measurement() -> Result<()> {
        let temporary = tempfile::tempdir()?;
        let source = temporary.path().join("bremen");
        let repository = std::env::var_os("APP_MEASURE_REPOSITORY").map_or_else(
            || Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."),
            PathBuf::from,
        );
        let clone = Command::new("/usr/bin/git")
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .args([
                "-c",
                "core.hooksPath=/dev/null",
                "clone",
                "--quiet",
                "--no-hardlinks",
            ])
            .arg(&repository)
            .arg(&source)
            .output()?;
        ensure!(
            clone.status.success(),
            "Could not clone the measurement fixture: {}",
            String::from_utf8_lossy(&clone.stderr)
        );
        // The measurement is local; task creation need not contact any remote.
        ensure!(
            Command::new("/usr/bin/git")
                .arg("-C")
                .arg(&source)
                .args(["remote", "remove", "origin"])
                .status()?
                .success(),
            "Could not prepare the measurement fixture"
        );
        let mut store = Store::open(&temporary.path().join("measurement.sqlite"))?;
        let task = store.create_git_task("Snapshot measurement", &source)?;
        let workspace = store
            .git_workspace(task.id)?
            .context("Missing measurement worktree")?;
        let lock = Lock::acquire(&store)?;
        let expected = store::task_workspace_revision(&store.db, &task.workspace)?;
        let initial = capture(
            &lock,
            &store.path,
            &workspace,
            "refs/bremen/measurement/warmup/",
            "snapshot",
        )?;
        let expected_tree = metadata(
            &lock,
            &task.workspace,
            true,
            &["rev-parse", &format!("{initial}^{{tree}}")],
        )?;
        let files = paths(&lock, &task.workspace, true)?.selected.len();
        let mut snapshot_ms = Vec::new();
        let mut fingerprint_ms = Vec::new();
        for pass in 0..20 {
            for snapshot in if pass % 2 == 0 {
                [true, false]
            } else {
                [false, true]
            } {
                let started = Instant::now();
                if snapshot {
                    let commit = capture(
                        &lock,
                        &store.path,
                        &workspace,
                        &format!("refs/bremen/measurement/{pass}/"),
                        "snapshot",
                    )?;
                    snapshot_ms.push(started.elapsed().as_secs_f64() * 1000.);
                    assert_eq!(
                        metadata(
                            &lock,
                            &task.workspace,
                            true,
                            &["rev-parse", &format!("{commit}^{{tree}}")]
                        )?,
                        expected_tree
                    );
                } else {
                    let revision = store::task_workspace_revision(&store.db, &task.workspace)?;
                    fingerprint_ms.push(started.elapsed().as_secs_f64() * 1000.);
                    assert_eq!(revision, expected);
                }
            }
        }
        // The task diff takes the Git lock itself.
        drop(lock);
        let mut diff_ms = Vec::new();
        for _ in 0..5 {
            let started = Instant::now();
            store.git_diff(task.id)?;
            diff_ms.push(started.elapsed().as_secs_f64() * 1000.);
        }
        diff_ms.sort_by(f64::total_cmp);
        println!(
            "task diff median {:.3} ms (min {:.3}, max {:.3})",
            diff_ms[2], diff_ms[0], diff_ms[4]
        );
        snapshot_ms.sort_by(f64::total_cmp);
        fingerprint_ms.sort_by(f64::total_cmp);
        println!("Bremen {}: {files} files; warmup + 20 alternating pairs; snapshot capture median {:.3} ms (min {:.3}, max {:.3}); fingerprint median {:.3} ms (min {:.3}, max {:.3})",
            workspace.source_head,
            (snapshot_ms[9] + snapshot_ms[10]) / 2., snapshot_ms[0], snapshot_ms[19],
            (fingerprint_ms[9] + fingerprint_ms[10]) / 2., fingerprint_ms[0], fingerprint_ms[19]);
        Ok(())
    }
}
