//! The files and folders a message may name with `@`. Only the paths are
//! listed; the model decides whether to read a named file.
use crate::workspace::git_ignoring;
use anyhow::{ensure, Result};
use serde::Serialize;
use std::collections::BTreeSet;
use std::path::Path;

/// Product decision: at most 20,000 files, about 1 MB of paths, so a large
/// repository still lists in one reply. Beyond it the list says it is cut.
pub const WORKSPACE_FILES_LIMIT: usize = 20_000;

#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct WorkspaceEntry {
    /// Relative to the workspace, with `/` between names and no trailing `/`.
    pub path: String,
    pub folder: bool,
}

#[derive(Debug, Serialize)]
pub struct WorkspaceFiles {
    /// Folders and files in path order, a folder before what it holds.
    pub entries: Vec<WorkspaceEntry>,
    pub truncated: bool,
}

impl WorkspaceFiles {
    /// Tracked and untracked files that still exist, without what Git ignores,
    /// and the folders that hold them.
    pub fn read(workspace: &Path) -> Result<Self> {
        let output = git_ignoring(
            workspace,
            &[
                "ls-files",
                "--cached",
                "--others",
                "--exclude-standard",
                "-z",
            ],
        )?;
        ensure!(output.status.success(), "cannot list the workspace's files");
        let mut files = BTreeSet::new();
        let mut truncated = false;
        for raw in output.stdout.split(|byte| *byte == 0) {
            let Ok(path) = std::str::from_utf8(raw) else {
                continue;
            };
            // Removed from the folder but still in the index.
            if path.is_empty() || !workspace.join(path).exists() {
                continue;
            }
            if files.len() == WORKSPACE_FILES_LIMIT {
                truncated = true;
                break;
            }
            files.insert(path.to_owned());
        }
        let mut folders = BTreeSet::new();
        for file in &files {
            let mut end = file.len();
            while let Some(slash) = file[..end].rfind('/') {
                if !folders.insert(file[..slash].to_owned()) {
                    break;
                }
                end = slash;
            }
        }
        // A folder sorts before its contents when `/` sorts as the lowest byte.
        let key = |path: &str| path.replace('/', "\u{0}");
        let mut entries: Vec<WorkspaceEntry> = folders
            .into_iter()
            .map(|path| WorkspaceEntry { path, folder: true })
            .chain(files.into_iter().map(|path| WorkspaceEntry {
                path,
                folder: false,
            }))
            .collect();
        entries.sort_by_cached_key(|entry| key(&entry.path));
        Ok(Self { entries, truncated })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn run(dir: &Path, args: &[&str]) {
        let status = Command::new("/usr/bin/git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .status()
            .expect("git runs in tests");
        assert!(status.success(), "git {args:?}");
    }

    #[test]
    fn lists_files_and_folders_without_ignored_or_removed_ones() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path();
        run(root, &["init", "-q"]);
        std::fs::create_dir_all(root.join("src/app")).expect("folders");
        std::fs::create_dir_all(root.join("target")).expect("folders");
        for file in [
            "src/app/main.rs",
            "src/lib.rs",
            "README.md",
            "target/out",
            ".gitignore",
            "gone.txt",
        ] {
            std::fs::write(root.join(file), "x").expect("file");
        }
        std::fs::write(root.join(".gitignore"), "target/\n").expect("ignore");
        run(root, &["add", "src/lib.rs", "gone.txt"]);
        std::fs::remove_file(root.join("gone.txt")).expect("remove");

        let listed = WorkspaceFiles::read(root).expect("listed");
        let paths: Vec<(&str, bool)> = listed
            .entries
            .iter()
            .map(|e| (e.path.as_str(), e.folder))
            .collect();
        assert_eq!(
            paths,
            [
                (".gitignore", false),
                ("README.md", false),
                ("src", true),
                ("src/app", true),
                ("src/app/main.rs", false),
                ("src/lib.rs", false),
            ]
        );
        assert!(!listed.truncated);
    }

    #[test]
    fn a_folder_outside_git_is_an_error() {
        let dir = tempfile::tempdir().expect("temp dir");
        assert!(WorkspaceFiles::read(dir.path()).is_err());
    }
}
