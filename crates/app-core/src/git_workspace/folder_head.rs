//! The branch a folder's own checkout is on, read from its `.git/HEAD`
//! without running Git, for the first-run folder rows (E08). A folder whose
//! `.git` is missing, or that only sits inside another repository, is not
//! Git here, as New task treats it. A folder macOS has not allowed is read
//! as not Git, so the rows never wait on its prompt.
use super::workspace::admin_file;
use serde::Serialize;
use std::path::Path;

/// What a Git folder's checkout is on.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct FolderHead {
    pub path: String,
    /// The checked-out branch, or the first 7 characters of the commit when
    /// the checkout is detached; nil for a repository whose HEAD Bremen
    /// cannot read.
    pub branch: Option<String>,
}

/// The folder's head, or none when the folder is not a Git checkout.
#[must_use]
pub fn folder_head(folder: &Path) -> Option<FolderHead> {
    crate::folder_access::ensure(folder).ok()?;
    let dot = folder.join(".git");
    let meta = std::fs::symlink_metadata(&dot).ok()?;
    let directory = if meta.is_dir() {
        dot
    } else if meta.is_file() {
        // A linked worktree or submodule: `gitdir: <path>`.
        let text = String::from_utf8(admin_file(&dot, 16384).ok()?).ok()?;
        let target = text.trim_end().strip_prefix("gitdir: ")?;
        folder.join(target)
    } else {
        return None;
    };
    let branch = admin_file(&directory.join("HEAD"), 1024)
        .ok()
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .and_then(|head| {
            let head = head.trim_end();
            match head.strip_prefix("ref: ") {
                Some(reference) => Some(
                    reference
                        .strip_prefix("refs/heads/")
                        .unwrap_or(reference)
                        .to_owned(),
                ),
                None => super::oid(head.as_bytes())
                    .ok()
                    .map(|oid| oid[..7].to_owned()),
            }
        });
    Some(FolderHead {
        path: folder.to_string_lossy().into_owned(),
        branch,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn a_folder_shows_its_own_checkouts_branch_and_nothing_else() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let root = root.path().canonicalize()?;
        let head = |folder: &Path| folder_head(folder).map(|h| h.branch);
        // A repository on a branch, and a subfolder of it.
        let repo = root.join("repo");
        fs::create_dir_all(repo.join(".git"))?;
        fs::create_dir_all(repo.join("app"))?;
        fs::write(repo.join(".git/HEAD"), "ref: refs/heads/feat/sync\n")?;
        assert_eq!(head(&repo), Some(Some("feat/sync".into())));
        assert_eq!(head(&repo.join("app")), None);
        // A linked worktree, whose `.git` file names its Git folder.
        let linked = root.join("linked");
        fs::create_dir_all(repo.join(".git/worktrees/linked"))?;
        fs::create_dir_all(&linked)?;
        fs::write(
            repo.join(".git/worktrees/linked/HEAD"),
            format!("{}\n", "a1b2c3d".repeat(6).get(..40).unwrap()),
        )?;
        fs::write(
            linked.join(".git"),
            "gitdir: ../repo/.git/worktrees/linked\n",
        )?;
        assert_eq!(head(&linked), Some(Some("a1b2c3d".into())));
        // A repository whose HEAD Bremen cannot read is still Git.
        let odd = root.join("odd");
        fs::create_dir_all(odd.join(".git"))?;
        assert_eq!(head(&odd), Some(None));
        // A plain folder and a missing one are not.
        let plain = root.join("plain");
        fs::create_dir_all(&plain)?;
        assert_eq!(head(&plain), None);
        assert_eq!(head(&root.join("gone")), None);
        Ok(())
    }
}
