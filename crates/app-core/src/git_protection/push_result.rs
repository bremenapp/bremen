//! The last `git push` in a task's app-managed worktree, as the role's `git`
//! (`git.sh`) recorded it in `bremen-push` in the task's Git folder. The role
//! can write that folder, so the record is untrusted display evidence: Bremen
//! reads it size-bounded from a regular file, ignores a malformed one, and
//! classifies Git's own ref status markers, which Git does not translate.
use crate::orchestration::Workflow;
use crate::Store;
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::io::Read;
use std::path::Path;
use std::time::UNIX_EPOCH;

/// Name of the record in the task's Git folder; `git.sh` writes it.
pub(super) const RECORD: &str = "bremen-push";
/// The shim keeps the last 4096 bytes of Git's status and error output after its header.
const LIMIT: usize = 4096 + 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PushOutcome {
    Ok,
    /// The remote has commits the branch lacks (fetch first, non-fast-forward
    /// or a stale lease).
    Behind,
    /// The remote, its hook or Bremen's push guard refused the ref.
    Rejected,
    NoRemote,
    /// HEAD was on no branch and no refspec named what to push.
    Detached,
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushResult {
    pub outcome: PushOutcome,
    /// Git's "To" destination without its account or query; nil when Git
    /// printed none.
    pub remote: Option<String>,
    /// The first pushed ref's name on the remote; nil when Git printed none.
    pub branch: Option<String>,
    /// Git's error lines, masked and bounded; nil on success.
    pub text: Option<String>,
    /// When the shim wrote the record.
    pub at_ms: i64,
}

/// Save the task's latest push record into its workflow. A missing or
/// malformed record keeps the saved one, so a removed worktree keeps its last
/// result.
pub(crate) fn refresh(store: &Store, flow: &mut Workflow) -> Result<()> {
    let Some(worktree) = store.git_workspace(flow.task_id)?.and_then(|g| g.worktree) else {
        return Ok(());
    };
    if let Ok(result) = read(&worktree.git_directory.join(RECORD)) {
        flow.push = Some(result);
    }
    Ok(())
}

pub(super) fn read(path: &Path) -> Result<PushResult> {
    let file = crate::git_workspace::open_regular(path)?;
    let at_ms = file
        .metadata()?
        .modified()?
        .duration_since(UNIX_EPOCH)?
        .as_millis()
        .try_into()?;
    let mut bytes = Vec::new();
    file.take(LIMIT as u64 + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= LIMIT, "push record exceeds its size limit");
    parse(&bytes, at_ms)
}

fn parse(bytes: &[u8], at_ms: i64) -> Result<PushResult> {
    let text = String::from_utf8_lossy(bytes);
    let (header, output) = text
        .split_once("\n\n")
        .context("push record has no header")?;
    let mut fields = header.lines();
    ensure!(
        fields.next() == Some("bremen-push 1"),
        "unknown push record"
    );
    let mut field = |name: &str| -> Result<i32> {
        fields
            .next()
            .and_then(|line| line.strip_prefix(name))
            .and_then(|value| value.strip_prefix(' '))
            .context("push record field")?
            .parse()
            .context("push record value")
    };
    let exit = field("exit")?;
    let detached = field("detached")? == 1;
    let no_remote = field("no_remote")? == 1;
    ensure!(fields.next().is_none(), "push record has extra fields");

    let mut remote = None;
    let mut branch = None;
    let mut behind = false;
    let mut rejected = false;
    let mut errors = Vec::new();
    for line in output.lines() {
        // A hint such as "To push the history ..." is not a destination.
        if let Some(destination) = line.strip_prefix("To ").filter(|d| !d.contains(' ')) {
            if remote.is_none() {
                remote = shown(&without_credentials(destination));
            }
        } else if (line.starts_with(' ') && line.contains(" -> "))
            || line.as_bytes().get(1) == Some(&b'\t')
        {
            // Porcelain uses flag, from:to and summary separated by tabs.
            let to = if line.as_bytes().get(1) == Some(&b'\t') {
                line.split('\t')
                    .nth(1)
                    .and_then(|refs| refs.split_once(':'))
                    .map(|(_, to)| to)
            } else {
                line.split_once(" -> ")
                    .and_then(|(_, rest)| rest.split_whitespace().next())
            };
            if let (None, Some(to)) = (&branch, to) {
                branch = shown(to.strip_prefix("refs/heads/").unwrap_or(to));
            }
            if line.starts_with(" ! ") || line.starts_with("!\t") {
                if line.contains("[rejected]")
                    && ["(fetch first)", "(non-fast-forward)", "(stale info)"]
                        .iter()
                        .any(|reason| line.ends_with(reason))
                {
                    behind = true;
                } else {
                    rejected = true;
                }
                errors.push(line.trim());
            }
        } else if line.starts_with(super::PUSH_REJECTION) {
            // Bremen's pre-push guard refused the ref.
            rejected = true;
            errors.push(line.trim());
        } else if ["remote: ", "error: ", "fatal: "]
            .iter()
            .any(|prefix| line.starts_with(prefix))
        {
            errors.push(line.trim());
        }
    }
    let outcome = match () {
        () if exit == 0 => PushOutcome::Ok,
        () if rejected => PushOutcome::Rejected,
        () if behind => PushOutcome::Behind,
        () if no_remote => PushOutcome::NoRemote,
        () if detached => PushOutcome::Detached,
        () => PushOutcome::Other,
    };
    // Git pads its status columns; one space reads the same on one line.
    let text = (outcome != PushOutcome::Ok && !errors.is_empty()).then(|| {
        let words: Vec<_> = errors
            .iter()
            .flat_map(|line| line.split_whitespace())
            .collect();
        crate::provider_io::masked_text(&words.join(" "))
    });
    Ok(PushResult {
        outcome,
        remote,
        branch,
        text,
        at_ms,
    })
}

/// A destination without the account or query a URL may carry. Git already
/// hides a password in the "To" line; a user name and a query are dropped
/// here, so `git@github.com:owner/repo.git` reads `github.com:owner/repo.git`.
fn without_credentials(destination: &str) -> String {
    let destination = destination.split('?').next().unwrap_or_default();
    let (scheme, rest) = match destination.split_once("://") {
        Some((scheme, rest)) => (format!("{scheme}://"), rest),
        None => (String::new(), destination),
    };
    // The account ends at the last `@` before the path.
    let host_end = rest.find('/').unwrap_or(rest.len());
    let rest = match rest[..host_end].rfind('@') {
        Some(at) => &rest[at + 1..],
        None => rest,
    };
    format!("{scheme}{rest}")
}

/// A name the page shows as is: one line, bounded; nil when empty or when it
/// carries control characters.
fn shown(value: &str) -> Option<String> {
    (!value.is_empty() && !value.chars().any(char::is_control))
        .then(|| crate::timeline::clip(value, NAME).0)
}
/// Longest remote or branch name kept.
const NAME: usize = 300;

#[cfg(test)]
mod tests {
    use super::*;

    fn record(exit: i32, detached: u8, no_remote: u8, output: &str) -> Vec<u8> {
        format!(
            "bremen-push 1\nexit {exit}\ndetached {detached}\nno_remote {no_remote}\n\n{output}"
        )
        .into_bytes()
    }

    #[test]
    fn classifies_git_status_lines() -> Result<()> {
        let ok = parse(
            &record(
                0,
                0,
                0,
                "To ../remote.git\n * [new branch]      main -> main\n",
            ),
            7,
        )?;
        assert_eq!(
            ok,
            PushResult {
                outcome: PushOutcome::Ok,
                remote: Some("../remote.git".into()),
                branch: Some("main".into()),
                text: None,
                at_ms: 7,
            }
        );
        let behind = parse(
            &record(
                1,
                0,
                0,
                "To ../remote.git\n ! [rejected]        main -> main (fetch first)\nerror: failed to push some refs to '../remote.git'\nhint: Updates were rejected\n",
            ),
            0,
        )?;
        assert_eq!(behind.outcome, PushOutcome::Behind);
        assert_eq!(
            behind.text.as_deref(),
            Some("! [rejected] main -> main (fetch first) error: failed to push some refs to '../remote.git'")
        );
        let rejected = parse(
            &record(
                1,
                0,
                0,
                "remote: denied by policy        \nTo ../remote.git\n ! [remote rejected] main -> refs/heads/other (pre-receive hook declined)\n",
            ),
            0,
        )?;
        assert_eq!(rejected.outcome, PushOutcome::Rejected);
        assert_eq!(rejected.branch.as_deref(), Some("other"));
        assert!(rejected
            .text
            .unwrap()
            .starts_with("remote: denied by policy !"));
        // A ref status line outranks the flags the shim adds after a failure.
        assert_eq!(
            parse(
                &record(1, 1, 1, " ! [rejected] HEAD -> main (non-fast-forward)\n"),
                0
            )?
            .outcome,
            PushOutcome::Behind
        );
        assert_eq!(
            parse(
                &record(128, 1, 1, "fatal: No configured push destination.\n"),
                0
            )?
            .outcome,
            PushOutcome::NoRemote
        );
        assert_eq!(
            parse(
                &record(128, 1, 0, "fatal: You are not currently on a branch.\n"),
                0
            )?
            .outcome,
            PushOutcome::Detached
        );
        assert_eq!(
            parse(
                &record(
                    128,
                    0,
                    0,
                    "fatal: The current branch t has no upstream branch.\n"
                ),
                0
            )?
            .outcome,
            PushOutcome::Other
        );
        Ok(())
    }

    #[test]
    fn masks_the_text() -> Result<()> {
        let token = "ghp_0123456789abcdefghijklmnopqrstuvwxyz";
        let result = parse(
            &record(
                128,
                0,
                0,
                &format!("fatal: unable to access 'https://user@host/{token}/'\n"),
            ),
            0,
        )?;
        let text = result.text.unwrap();
        assert!(!text.contains(token) && !text.contains("user@"), "{text}");
        Ok(())
    }

    #[test]
    fn keeps_long_branch_names_and_drops_accounts() -> Result<()> {
        let branch = "bremen/fix-the-push-result-card-after-review";
        for (to, remote) in [
            (
                "git@github.com:owner/repository.git",
                "github.com:owner/repository.git",
            ),
            (
                "https://user@github.com/owner/repository.git?token=x",
                "https://github.com/owner/repository.git",
            ),
            ("../remote.git", "../remote.git"),
        ] {
            let result = parse(
                &record(
                    0,
                    0,
                    0,
                    &format!("To {to}\n * [new branch] HEAD -> {branch}\n"),
                ),
                0,
            )?;
            assert_eq!(result.remote.as_deref(), Some(remote));
            assert_eq!(result.branch.as_deref(), Some(branch));
        }
        Ok(())
    }

    #[test]
    fn ignores_records_it_cannot_trust() -> Result<()> {
        for malformed in [
            &b"exit 0\n\n"[..],
            b"bremen-push 2\nexit 0\ndetached 0\nno_remote 0\n\n",
            b"bremen-push 1\nexit zero\ndetached 0\nno_remote 0\n\n",
            b"bremen-push 1\nexit 0\ndetached 0\n\n",
            b"bremen-push 1\nexit 0\ndetached 0\nno_remote 0\nextra 1\n\n",
            b"bremen-push 1\nexit 0\ndetached 0\nno_remote 0\n",
        ] {
            assert!(parse(malformed, 0).is_err(), "{malformed:?}");
        }
        let folder = tempfile::tempdir()?;
        let path = folder.path().join(RECORD);
        std::fs::write(&path, record(0, 0, 0, &"x".repeat(LIMIT)))?;
        assert!(read(&path).is_err(), "oversize record");
        let target = folder.path().join("target");
        std::fs::write(&target, record(0, 0, 0, ""))?;
        assert!(read(&target).is_ok());
        std::fs::remove_file(&path)?;
        std::os::unix::fs::symlink(&target, &path)?;
        assert!(read(&path).is_err(), "symbolic link");
        std::fs::remove_file(&path)?;
        std::fs::create_dir(&path)?;
        assert!(read(&path).is_err(), "folder");
        Ok(())
    }
}
