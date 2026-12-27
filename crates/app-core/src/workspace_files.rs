//! The files and folders a message may name with `@`. Only the paths are
//! listed; the model decides whether to read a named file.
use crate::workspace::git_ignoring;
use anyhow::{ensure, Result};
use serde::Serialize;
use std::collections::BTreeSet;
use std::path::Path;

/// Product decision: return at most 20,000 matching files per reply.
/// The page must search the repository again to narrow a truncated reply.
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
        Self::search(workspace, "")
    }

    fn paths(workspace: &Path) -> Result<Vec<u8>> {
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
        Ok(output.stdout)
    }

    /// Restore all pills in one local Git read, including names containing spaces.
    /// Only paths from Git are looked up on disk. The draft stays in memory.
    pub fn mentioned(workspace: &Path, draft: &str) -> Result<Self> {
        let paths = Self::paths(workspace)?;
        // Bound comparisons for pasted logs with long runs of @ characters.
        let longest = paths
            .split(|byte| *byte == 0)
            .map(<[u8]>::len)
            .max()
            .unwrap_or(0);
        let mut suffixes: Vec<_> = draft
            .match_indices('@')
            .map(|(i, _)| {
                let suffix = &draft[i + 1..];
                &suffix[..suffix.floor_char_boundary(longest)]
            })
            .collect();
        suffixes.sort_unstable();
        let named = |path: &str| {
            let pos = suffixes.partition_point(|suffix| *suffix < path);
            suffixes
                .get(pos)
                .is_some_and(|suffix| suffix.starts_with(path))
        };
        let mut found = BTreeSet::new();
        let mut truncated = false;
        'files: for raw in paths.split(|byte| *byte == 0) {
            let Ok(file) = std::str::from_utf8(raw) else {
                continue;
            };
            if file.is_empty() {
                continue;
            }
            let mut exists = None;
            for end in file
                .match_indices('/')
                .map(|(i, _)| i + 1)
                .chain([file.len()])
            {
                let path = &file[..end];
                if !found.contains(path)
                    && named(path)
                    && *exists.get_or_insert_with(|| workspace.join(file).exists())
                {
                    if found.len() == WORKSPACE_FILES_LIMIT {
                        truncated = true;
                        break 'files;
                    }
                    found.insert(path.to_owned());
                }
            }
        }
        let entries = found
            .into_iter()
            .map(|path| WorkspaceEntry {
                folder: path.ends_with('/'),
                path: path.trim_end_matches('/').to_owned(),
            })
            .collect();
        Ok(Self { entries, truncated })
    }

    pub fn search(workspace: &Path, query: &str) -> Result<Self> {
        Ok(Self::matching(
            workspace,
            &Self::paths(workspace)?,
            query,
            WORKSPACE_FILES_LIMIT,
        ))
    }

    fn matching(workspace: &Path, paths: &[u8], query: &str, limit: usize) -> Self {
        let query = query.to_lowercase();
        let mut files = BTreeSet::new();
        let mut truncated = false;
        for raw in paths.split(|byte| *byte == 0) {
            let Ok(path) = std::str::from_utf8(raw) else {
                continue;
            };
            // Filter before checking the filesystem and before applying the cap.
            if !query.is_empty() && !path.to_lowercase().contains(&query) {
                continue;
            }
            // Removed from the folder but still in the index.
            if path.is_empty() || !workspace.join(path).exists() {
                continue;
            }
            if files.len() == limit {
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
        Self { entries, truncated }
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

        let paths = b"README.md\0src/lib.rs\0src/app/main.rs\0";
        assert!(WorkspaceFiles::matching(root, paths, "", 1).truncated);
        let found = WorkspaceFiles::matching(root, paths, "APP/MAIN", 1);
        assert!(!found.truncated);
        assert_eq!(found.entries.last().unwrap().path, "src/app/main.rs");
        assert!(WorkspaceFiles::search(root, "target")
            .unwrap()
            .entries
            .is_empty());
        assert!(WorkspaceFiles::search(root, "gone")
            .unwrap()
            .entries
            .is_empty());
        let restored =
            WorkspaceFiles::mentioned(root, "@src/app/ @src/lib.rs, @gone.txt @target/out")
                .expect("restore mentions");
        assert_eq!(
            restored.entries,
            [
                WorkspaceEntry {
                    path: "src".into(),
                    folder: true
                },
                WorkspaceEntry {
                    path: "src/app".into(),
                    folder: true
                },
                WorkspaceEntry {
                    path: "src/lib.rs".into(),
                    folder: false
                },
            ]
        );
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
