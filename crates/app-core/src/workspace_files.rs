//! The panel's Files tab: the workspace's files and a read-only preview of one.
//! Both stay inside the task's workspace, follow no link, read a bounded number
//! of bytes and call no model. Neither waits for or blocks a running role.
use crate::current_folder::WorkspaceEntryKind;
use crate::{Store, WorkspaceKind};
use anyhow::{ensure, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

// Display budgets for listing a folder without Git, never task limits.
// Product decision: 20,000 entries or 300ms, whichever comes first.
const WALK_ENTRIES: usize = 20_000;
const WALK_TIME: Duration = Duration::from_millis(300);
/// Text past this size is not previewed.
// Product decision: 1MiB.
const PREVIEW_BYTES: u64 = 1024 * 1024;
/// A NUL in the first bytes marks a file as binary.
const SNIFF_BYTES: usize = 8 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceTree {
    pub entries: Vec<WorkspaceTreeEntry>,
    /// A folder without Git listed only up to the display budget.
    pub truncated: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceTreeEntry {
    /// Raw relative path bytes, as in `FileChange`.
    pub path: Vec<u8>,
    pub display_path: String,
    pub kind: WorkspaceEntryKind,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceFileContent {
    pub path: Vec<u8>,
    pub display_path: String,
    /// For Quick Look; checked to be a regular file inside the workspace.
    pub absolute_path: PathBuf,
    pub size: u64,
    /// UTF-8 text of at most `PREVIEW_BYTES`; `None` for binary or larger files.
    pub text: Option<String>,
    pub binary: bool,
}

impl Store {
    pub fn workspace_tree(&mut self, task_id: i64) -> Result<WorkspaceTree> {
        let (root, managed) = self.files_root(task_id)?;
        if managed || root.join(".git").try_exists()? {
            let listed = crate::git_workspace::listed_paths(&self.path, &root, managed)?;
            Ok(from_git(&root, listed))
        } else {
            walk(&root)
        }
    }

    pub fn workspace_file(&mut self, task_id: i64, path: &[u8]) -> Result<WorkspaceFileContent> {
        let (root, _) = self.files_root(task_id)?;
        read(&root, path)
    }

    fn files_root(&self, task_id: i64) -> Result<(PathBuf, bool)> {
        let location = self.workspace_location(task_id)?;
        crate::trash::ensure_workspace_available(&self.db, &location.path)?;
        crate::git_workspace::validate_managed(&self.db, &location.path)?;
        ensure!(
            location.path.is_dir(),
            "The task's folder is no longer on disk"
        );
        ensure!(
            location.path.canonicalize()? == location.path,
            "workspace identity changed"
        );
        Ok((location.path, location.mode == WorkspaceKind::GitWorktree))
    }
}

fn entry(path: &[u8], kind: WorkspaceEntryKind) -> WorkspaceTreeEntry {
    WorkspaceTreeEntry {
        path: path.to_vec(),
        display_path: String::from_utf8_lossy(path).into_owned(),
        kind,
    }
}

fn kind_of(info: &fs::Metadata) -> Option<WorkspaceEntryKind> {
    let kind = info.file_type();
    if kind.is_symlink() {
        Some(WorkspaceEntryKind::Symlink)
    } else if kind.is_dir() {
        Some(WorkspaceEntryKind::Directory)
    } else if kind.is_file() {
        Some(WorkspaceEntryKind::File)
    } else {
        None
    }
}

// Git lists files; their folders come from the paths. A listed path that is
// gone from disk, such as a tracked file a role deleted, is left out.
fn from_git(root: &Path, listed: Vec<Vec<u8>>) -> WorkspaceTree {
    let mut entries = BTreeMap::new();
    for raw in listed {
        let relative = PathBuf::from(std::ffi::OsString::from_vec(raw.clone()));
        if !relative
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
        {
            continue;
        }
        let Some(kind) = fs::symlink_metadata(root.join(&relative))
            .ok()
            .as_ref()
            .and_then(kind_of)
        else {
            continue;
        };
        for parent in relative.ancestors().skip(1) {
            if parent.as_os_str().is_empty() {
                break;
            }
            let bytes = parent.as_os_str().as_bytes();
            entries
                .entry(bytes.to_vec())
                .or_insert_with(|| entry(bytes, WorkspaceEntryKind::Directory));
        }
        entries.insert(raw.clone(), entry(&raw, kind));
    }
    WorkspaceTree {
        entries: entries.into_values().collect(),
        truncated: false,
    }
}

// A folder without Git, breadth first so a cut keeps the top of the tree.
fn walk(root: &Path) -> Result<WorkspaceTree> {
    let deadline = Instant::now() + WALK_TIME;
    let mut entries = Vec::new();
    let mut folders = std::collections::VecDeque::from([PathBuf::new()]);
    while let Some(folder) = folders.pop_front() {
        // A folder the app may not read, such as one macOS privacy guards,
        // shows empty instead of failing the whole list.
        let listing = match fs::read_dir(root.join(&folder)) {
            Ok(listing) => listing,
            Err(_) if !folder.as_os_str().is_empty() => continue,
            Err(error) => return Err(error.into()),
        };
        let mut children = listing.filter_map(|child| child.ok()).collect::<Vec<_>>();
        children.sort_by_key(|child| child.file_name());
        for child in children {
            if folder.as_os_str().is_empty() && child.file_name() == ".git" {
                continue;
            }
            if entries.len() >= WALK_ENTRIES || Instant::now() >= deadline {
                entries.sort_by(|a: &WorkspaceTreeEntry, b| a.path.cmp(&b.path));
                return Ok(WorkspaceTree {
                    entries,
                    truncated: true,
                });
            }
            let Some(kind) = fs::symlink_metadata(child.path())
                .ok()
                .as_ref()
                .and_then(kind_of)
            else {
                continue;
            };
            let relative = folder.join(child.file_name());
            if kind == WorkspaceEntryKind::Directory {
                folders.push_back(relative.clone());
            }
            entries.push(entry(relative.as_os_str().as_bytes(), kind));
        }
    }
    entries.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(WorkspaceTree {
        entries,
        truncated: false,
    })
}

fn read(root: &Path, raw: &[u8]) -> Result<WorkspaceFileContent> {
    let relative = PathBuf::from(std::ffi::OsString::from_vec(raw.to_vec()));
    ensure!(
        !raw.is_empty()
            && relative
                .components()
                .all(|c| matches!(c, Component::Normal(_))),
        "The file is outside the task's folder"
    );
    // Every folder on the way must be a real folder, so no link leads out.
    let mut parent = root.to_path_buf();
    for part in relative.parent().unwrap_or(Path::new("")).components() {
        parent.push(part);
        ensure!(
            fs::symlink_metadata(&parent)?.is_dir(),
            "The file is outside the task's folder"
        );
    }
    let absolute = root.join(&relative);
    let info = fs::symlink_metadata(&absolute)?;
    ensure!(!info.file_type().is_symlink(), "Links are not previewed");
    ensure!(info.is_file(), "Only files are previewed");
    let mut file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(&absolute)?;
    let opened = file.metadata()?;
    ensure!(opened.is_file(), "Only files are previewed");
    let size = opened.len();
    let mut head = vec![0; SNIFF_BYTES.min(size as usize)];
    file.read_exact(&mut head)?;
    let binary = head.contains(&0);
    let text = if binary || size > PREVIEW_BYTES {
        None
    } else {
        let mut bytes = head;
        file.take(PREVIEW_BYTES - bytes.len() as u64)
            .read_to_end(&mut bytes)?;
        String::from_utf8(bytes).ok()
    };
    Ok(WorkspaceFileContent {
        path: raw.to_vec(),
        display_path: String::from_utf8_lossy(raw).into_owned(),
        absolute_path: absolute,
        size,
        binary: binary || (text.is_none() && size <= PREVIEW_BYTES),
        text,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn names(tree: &WorkspaceTree) -> Vec<String> {
        tree.entries
            .iter()
            .map(|e| e.display_path.clone())
            .collect()
    }

    #[test]
    fn walk_lists_folders_first_and_skips_git_metadata() -> Result<()> {
        let dir = tempfile::tempdir()?;
        fs::create_dir_all(dir.path().join("src/ui"))?;
        fs::create_dir(dir.path().join(".git"))?;
        fs::write(dir.path().join(".git/HEAD"), "ref")?;
        fs::write(dir.path().join("src/ui/a.ts"), "a")?;
        fs::write(dir.path().join("README.md"), "r")?;
        std::os::unix::fs::symlink("/etc", dir.path().join("out"))?;
        fs::create_dir(dir.path().join("src/locked"))?;
        fs::set_permissions(
            dir.path().join("src/locked"),
            fs::Permissions::from_mode(0o000),
        )?;
        let tree = super::walk(dir.path());
        fs::set_permissions(
            dir.path().join("src/locked"),
            fs::Permissions::from_mode(0o755),
        )?;
        let tree = tree?;
        assert_eq!(
            names(&tree),
            [
                "README.md",
                "out",
                "src",
                "src/locked",
                "src/ui",
                "src/ui/a.ts"
            ]
        );
        assert_eq!(tree.entries[1].kind, WorkspaceEntryKind::Symlink);
        assert!(!tree.truncated);
        Ok(())
    }

    #[test]
    fn git_listing_adds_folders_and_drops_missing_files() -> Result<()> {
        let dir = tempfile::tempdir()?;
        fs::create_dir_all(dir.path().join("a/b"))?;
        fs::write(dir.path().join("a/b/c.rs"), "c")?;
        fs::create_dir(dir.path().join("nested"))?;
        let tree = super::from_git(
            dir.path(),
            vec![
                b"a/b/c.rs".to_vec(),
                b"gone.rs".to_vec(),
                b"nested".to_vec(),
                b"../x".to_vec(),
            ],
        );
        assert_eq!(names(&tree), ["a", "a/b", "a/b/c.rs", "nested"]);
        assert_eq!(tree.entries[3].kind, WorkspaceEntryKind::Directory);
        Ok(())
    }

    #[test]
    fn read_returns_text_and_marks_binary_and_large_files() -> Result<()> {
        let dir = tempfile::tempdir()?;
        fs::write(dir.path().join("a.ts"), "const a = 1\n")?;
        fs::write(dir.path().join("b.png"), [0x89, b'P', b'N', b'G', 0, 1])?;
        fs::write(
            dir.path().join("big.txt"),
            vec![b'x'; PREVIEW_BYTES as usize + 1],
        )?;
        let text = super::read(dir.path(), b"a.ts")?;
        assert_eq!(text.text.as_deref(), Some("const a = 1\n"));
        assert!(!text.binary && text.size == 12);
        assert_eq!(text.absolute_path, dir.path().join("a.ts"));
        let image = super::read(dir.path(), b"b.png")?;
        assert!(image.binary && image.text.is_none());
        let big = super::read(dir.path(), b"big.txt")?;
        assert!(!big.binary && big.text.is_none() && big.size == PREVIEW_BYTES + 1);
        Ok(())
    }

    #[test]
    fn read_keeps_inside_the_folder_and_follows_no_link() -> Result<()> {
        let outside = tempfile::tempdir()?;
        fs::write(outside.path().join("secret"), "s")?;
        let dir = tempfile::tempdir()?;
        fs::create_dir(dir.path().join("src"))?;
        std::os::unix::fs::symlink(outside.path().join("secret"), dir.path().join("leaf"))?;
        std::os::unix::fs::symlink(outside.path(), dir.path().join("linked"))?;
        for path in [
            &b"../secret"[..],
            b"/etc/hosts",
            b"",
            b"src/../../secret",
            b"leaf",
            b"linked/secret",
        ] {
            assert!(
                super::read(dir.path(), path).is_err(),
                "{}",
                String::from_utf8_lossy(path)
            );
        }
        assert!(super::read(dir.path(), b"src").is_err());
        Ok(())
    }

    #[test]
    fn read_takes_back_the_listed_path_bytes() -> Result<()> {
        // APFS stores names as UTF-8, so a decomposed Korean name stands in
        // for raw bytes that a lossy string would not keep.
        let dir = tempfile::tempdir()?;
        fs::write(dir.path().join("\u{1100}\u{1161}.md"), "ok")?;
        let tree = super::walk(dir.path())?;
        assert_eq!(
            super::read(dir.path(), &tree.entries[0].path)?
                .text
                .as_deref(),
            Some("ok")
        );
        Ok(())
    }
}
