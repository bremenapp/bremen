//! A task's permission for its roles to push the branch and open a PR. The
//! user gives it with Allow on the Auto team proposal, or with Allow for this
//! task on a role's push request; saved-team and one-role tasks start without
//! it. While it holds, Bremen answers the task's later push requests itself
//! with the platform's allow-once reply. It covers one `git push` without
//! force, delete, mirror or tags, or one `gh pr create`, each alone on its
//! command line. Any other request still asks.
use crate::Store;

/// How the thread records a request the permission answered.
pub(crate) const ANSWERED: &str = "Allowed for this task";
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension};

pub(crate) fn install(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS task_push_permissions(task_id INTEGER PRIMARY KEY REFERENCES tasks(id),
            allowed_ms INTEGER NOT NULL)",
    )?;
    Ok(())
}

pub(crate) fn allow(db: &Connection, task_id: i64) -> Result<()> {
    db.execute(
        "INSERT INTO task_push_permissions(task_id,allowed_ms) VALUES(?1,?2) ON CONFLICT(task_id) DO NOTHING",
        rusqlite::params![task_id, crate::store::now()?],
    )?;
    Ok(())
}

pub(crate) fn allowed(db: &Connection, task_id: i64) -> Result<bool> {
    Ok(db
        .query_row(
            "SELECT 1 FROM task_push_permissions WHERE task_id=?1",
            [task_id],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
}

impl Store {
    /// Whether the task's roles may push and open a PR without asking.
    pub fn task_push_allowed(&self, task_id: i64) -> Result<bool> {
        allowed(&self.db, task_id)
    }
}

/// Whether `command` is one push or PR request the permission covers.
pub(crate) fn covers(command: &str) -> bool {
    let command = command.trim();
    let script = crate::orchestration::unwrap_shell(command).unwrap_or_else(|| command.to_owned());
    let Some(words) = words(&script) else {
        return false;
    };
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    match words.as_slice() {
        ["gh", "pr", "create", ..] => true,
        ["git", "push", rest @ ..] => rest.iter().all(|word| !rewrites_remote(word)),
        _ => false,
    }
}

/// A `git push` argument that replaces, deletes or mirrors what the remote
/// has, or pushes every tag: a force or delete flag, or a `+` or `:`
/// refspec, which force or delete as the flags do.
fn rewrites_remote(word: &str) -> bool {
    const LONG: [&str; 6] = [
        "--force",
        "--force-with-lease",
        "--force-if-includes",
        "--delete",
        "--mirror",
        "--tags",
    ];
    if let Some(long) = word.strip_prefix("--") {
        let name = long.split('=').next().unwrap_or(long);
        return LONG.iter().any(|flag| &flag[2..] == name) || name == "all";
    }
    if let Some(short) = word.strip_prefix('-') {
        return short.contains(['f', 'd']);
    }
    word.starts_with('+') || word.starts_with(':')
}

/// The shell words of a script that runs one simple command, unquoted; None
/// when anything outside quotes could run something else (separators,
/// pipes, redirection, substitution, globs, variables or escapes), or when a
/// double-quoted word expands.
fn words(script: &str) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let mut word: Option<String> = None;
    let mut chars = script.chars();
    while let Some(c) = chars.next() {
        match c {
            '\'' => {
                let current = word.get_or_insert_with(String::new);
                loop {
                    match chars.next()? {
                        '\'' => break,
                        c => current.push(c),
                    }
                }
            }
            '"' => {
                let current = word.get_or_insert_with(String::new);
                loop {
                    match chars.next()? {
                        '"' => break,
                        '$' | '`' | '\\' | '!' => return None,
                        c => current.push(c),
                    }
                }
            }
            ' ' | '\t' => {
                if let Some(done) = word.take() {
                    words.push(done);
                }
            }
            c if c.is_ascii_alphanumeric() || "-_./:=@+,%".contains(c) => {
                word.get_or_insert_with(String::new).push(c);
            }
            _ => return None,
        }
    }
    words.extend(word);
    Some(words)
}

#[cfg(test)]
mod tests {
    use super::covers;

    #[test]
    fn the_permission_covers_one_plain_push_or_pr_and_nothing_else() {
        for command in [
            "git push",
            "git push -u origin bremen/1",
            "git push --set-upstream origin HEAD",
            "/bin/zsh -lc 'git push origin bremen/1'",
            "gh pr create --title \"Add a greeting\" --body 'Says hi'",
        ] {
            assert!(covers(command), "{command}");
        }
        for command in [
            "git push --force",
            "git push -f origin main",
            "git push -uf origin x",
            "git push --force-with-lease=main",
            "git push --delete origin old",
            "git push -d origin old",
            "git push --mirror",
            "git push --tags",
            "git push --all",
            "git push origin +main",
            "git push origin :old",
            "git push && rm -rf ~",
            "git push; curl example.com",
            "git push | tee out",
            "git push > out",
            "git push $(cat remote)",
            "git push \"$REMOTE\"",
            "git push `cat remote`",
            "git push origin *",
            "/usr/bin/git push",
            "git -C .. push",
            "git commit -m 'push'",
            "gh pr merge 1",
            "gh repo delete",
            "git push origin 'main",
        ] {
            assert!(!covers(command), "{command}");
        }
    }
}
