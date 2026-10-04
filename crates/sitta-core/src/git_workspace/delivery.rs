//! Local delivery observations share the workspace lock and writer checks with
//! diff previews. They neither refresh a remote nor grant execution authority.
use super::*;
use sha2::{Digest, Sha256};

#[derive(Debug, PartialEq, Eq)]
struct Observed {
    head: String,
    branch: Option<String>,
    changes: Vec<GitFileStatus>,
    revision: String,
    operation: bool,
}

fn parse(bytes: &[u8]) -> Result<(String, Option<String>, Vec<GitFileStatus>)> {
    ensure!(bytes.last() == Some(&0), "incomplete Git status response");
    let mut head = None;
    let mut branch = None;
    let mut changes = Vec::new();
    for row in bytes.split(|b| *b == 0).filter(|r| !r.is_empty()) {
        if let Some(value) = row.strip_prefix(b"# branch.oid ") {
            ensure!(head.is_none(), "duplicate Git HEAD response");
            head = Some(oid(value)?);
        } else if let Some(value) = row.strip_prefix(b"# branch.head ") {
            ensure!(branch.is_none(), "duplicate Git branch response");
            let name = std::str::from_utf8(value)?;
            ensure!(!name.is_empty(), "missing Git branch name");
            branch = Some((name != "(detached)").then(|| name.to_string()));
        } else if row.starts_with(b"# ") {
            // Porcelain v2 headers are extensible. Upstream headers are local
            // cache observations and intentionally are not remote status.
        } else if let Some(path) = row.strip_prefix(b"? ") {
            changes.push(GitFileStatus {
                path: relative(path)?,
                status: "??".into(),
                conflicted: false,
            });
        } else {
            let conflict = row.starts_with(b"u ");
            ensure!(
                conflict || row.starts_with(b"1 "),
                "unsupported Git status entry"
            );
            let count = if conflict { 11 } else { 9 };
            let fields: Vec<_> = row.splitn(count, |b| *b == b' ').collect();
            ensure!(
                fields.len() == count && fields[2] == b"N...",
                "unsupported Git status fields or submodule"
            );
            let xy = fields[1];
            ensure!(
                xy.len() == 2 && xy.iter().all(|b| b".MTADU".contains(b)),
                "invalid Git file status"
            );
            changes.push(GitFileStatus {
                path: relative(fields[count - 1])?,
                status: std::str::from_utf8(xy)?.into(),
                conflicted: conflict,
            });
        }
    }
    // Git can report a staged removal and an untracked replacement at the
    // same path. Preserve both records, in their native order for equal paths.
    changes.sort_by(|a, b| a.path.cmp(&b.path));
    Ok((
        head.context("missing Git HEAD")?,
        branch.context("missing Git branch")?,
        changes,
    ))
}

fn observe(lock: &Lock, value: &GitWorkspace, overrides: &[OsString]) -> Result<Observed> {
    let mut command = overrides.to_vec();
    command.extend(args(&[
        "status",
        "--porcelain=v2",
        "--branch",
        "--no-ahead-behind",
        "-z",
        "--untracked-files=all",
        "--ignore-submodules=none",
        "--ignored=no",
        "--no-renames",
    ]));
    let raw = git(
        lock,
        &value.directory,
        true,
        &command,
        None,
        None,
        METADATA_LIMIT,
    )?;
    ensure!(
        raw.total <= METADATA_LIMIT as u64,
        "Git status exceeds the supported size"
    );
    let (head, branch, changes) = parse(&raw.bytes)?;
    let index = metadata(
        lock,
        &value.directory,
        true,
        &["ls-files", "--stage", "-v", "-z"],
    )?;
    let directory = &value
        .worktree
        .as_ref()
        .context("missing Git worktree")?
        .git_directory;
    let mut operation = false;
    for name in [
        "MERGE_HEAD",
        "CHERRY_PICK_HEAD",
        "REVERT_HEAD",
        "rebase-apply",
        "rebase-merge",
        "sequencer",
    ] {
        match fs::symlink_metadata(directory.join(name)) {
            Ok(_) => operation = true,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
    }
    let mut hash = Sha256::new();
    hash.update(b"sitta-git-delivery-v1");
    hash.update((raw.bytes.len() as u64).to_le_bytes());
    hash.update(&raw.bytes);
    hash.update(&index);
    hash.update([u8::from(operation)]);
    Ok(Observed {
        head,
        branch,
        changes,
        revision: format!("{:x}", hash.finalize()),
        operation,
    })
}

impl Store {
    /// Read actual HEAD/branch and staged, unstaged, untracked or conflicted
    /// paths without changing the index. Use git_diff for the task-wide patch.
    /// Native status respects Git index flags; workspace_revision separately
    /// hashes actual task files, including files hidden by assume-unchanged.
    pub fn git_delivery_status(&mut self, task_id: i64) -> Result<GitDeliveryStatus> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let status = read(&tx, &self.path, task_id)?;
        tx.commit()?;
        Ok(status)
    }

    /// Recheck a local review before handing control to an authorized publisher.
    /// This check does not authorize a side effect or hold a lock after returning.
    /// The publisher must still bind its mutation to the observed ref/index and
    /// independently check the remote; no remote or PR state is inferred here.
    pub fn check_git_delivery_status(&mut self, expected: &GitDeliveryStatus) -> Result<()> {
        let current = self.git_delivery_status(expected.task_id)?;
        ensure!(
            current == *expected,
            "Git delivery review is stale; read current status again"
        );
        ensure!(
            current.branch.as_deref() == Some(&current.task_branch),
            "return to the task branch before delivery"
        );
        ensure!(
            !current.operation_in_progress && !current.changes.iter().any(|f| f.conflicted),
            "finish or abort the Git operation before delivery"
        );
        Ok(())
    }
}

// Caller holds its admission/read transaction. Keep status and writer admission
// in one transaction when binding a publication command to a reviewed state.
pub(crate) fn read(db: &Connection, store_path: &Path, task_id: i64) -> Result<GitDeliveryStatus> {
    let lock = Lock::at(&store_path.with_extension("git-lock"))?;
    let value = load(db, task_id)?.context("task has no managed Git workspace")?;
    workspace_free(db, &value.directory)?;
    let overrides = without_filters(&lock, &value.directory, true)?;
    let before = observe(&lock, &value, &overrides)?;
    let revision =
        crate::workspace::revision_with_baseline(&value.directory, Some(&value.source_head))?;
    let after = observe(&lock, &value, &overrides)?;
    ensure!(
        before == after,
        "Git state changed while reading delivery status"
    );
    ensure!(
        crate::workspace::revision_with_baseline(&value.directory, Some(&value.source_head))?
            == revision,
        "workspace changed while reading delivery status"
    );
    validate(&value)?;
    let task_branch = value.worktree.as_ref().unwrap().branch.clone();
    Ok(GitDeliveryStatus {
        task_id,
        workspace: value.directory,
        task_branch,
        branch: after.branch,
        head_commit: after.head,
        baseline_commit: value.source_head,
        workspace_revision: revision,
        git_revision: after.revision,
        changes: after.changes,
        operation_in_progress: after.operation,
    })
}
