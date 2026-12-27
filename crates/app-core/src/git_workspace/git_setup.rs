//! Turns a plain folder into a Git repository so a task can branch from it.
//! The preview counts what the first commit would hold without writing to the
//! folder. Setup stages only the confirmed paths in a temporary repository
//! and publishes its .git without replacing any existing Git data.
use super::workspace::{git_in, identity, Capture, Lock, METADATA_LIMIT};
use super::{args, GitContext};
use crate::store::Store;
use anyhow::{ensure, Context, Result};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::ffi::CString;
use std::fs;
use std::io::Write;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

/// Product decision: environment files and Finder metadata stay out of the
/// first commit. Keep the same patterns in Git’s local exclude file.
const EXCLUDED: &str = ".env\n.env.*\n.DS_Store\n";
const FALLBACK_NAME: &str = "Bremen";
const FALLBACK_EMAIL: &str = "setup@bremen.local";

/// Why a chosen folder is not a task source, and what setting up Git would do.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GitSetup {
    /// The first commit would hold these files.
    New {
        files: u64,
        bytes: u64,
        token: String,
    },
    /// The folder belongs to the repository at `root`; a nested repository
    /// would hide its files from that repository.
    Nested { root: PathBuf },
}

impl Store {
    pub fn git_setup_preview(&self, source: &Path) -> Result<GitSetup> {
        crate::folder_access::ensure(source)?;
        let source = source.canonicalize()?;
        ensure!(source.is_dir(), "project folder is missing");
        let lock = Lock::acquire(self)?;
        if let Some(root) = enclosing_repository(&lock, &source)? {
            return Ok(GitSetup::Nested { root });
        }
        let scratch = tempfile::Builder::new()
            .prefix("bremen-preview-")
            .tempdir()?;
        let repo = Setup::init(&lock, &source, scratch.path())?;
        let paths = repo.paths()?;
        preview(&source, &paths)
    }

    /// Only publish a complete repository matching the confirmed preview.
    pub fn set_up_git(&self, source: &Path, token: &str) -> Result<()> {
        crate::folder_access::ensure(source)?;
        let source = source.canonicalize()?;
        let lock = Lock::acquire(self)?;
        ensure!(
            enclosing_repository(&lock, &source)?.is_none(),
            "This folder is already in a Git repository"
        );
        prepare(&source, |scratch| {
            let repo = Setup::init(&lock, &source, scratch)?;
            let paths = repo.paths()?;
            confirm(&source, &paths, token)?;
            if !paths.is_empty() {
                repo.run(
                    &["add", "--pathspec-from-file=-", "--pathspec-file-nul"],
                    Some(&paths),
                )?;
            }
            let staged = repo.run(&["ls-files", "--cached", "-z"], None)?;
            ensure!(staged.bytes == paths, "{CHANGED}");
            confirm(&source, &staged.bytes, token)?;
            repo.commit()
        })
    }
}

const CHANGED: &str = "The folder changed. Review the files again before setting up Git.";

fn confirm(source: &Path, paths: &[u8], token: &str) -> Result<()> {
    ensure!(
        matches!(preview(source, paths)?, GitSetup::New { token: actual, .. } if actual == token),
        "{CHANGED}"
    );
    Ok(())
}

// Bind consent to the directory, paths and file metadata. Reading file contents
// while browsing a folder would load every file before the user opts in.
fn preview(source: &Path, paths: &[u8]) -> Result<GitSetup> {
    let mut hash = Sha256::new();
    let folder = identity(source)?;
    hash.update(folder.device.to_be_bytes());
    hash.update(folder.inode.to_be_bytes());
    hash.update(paths);
    let mut files = 0;
    let mut bytes = 0;
    for path in paths.split(|b| *b == 0).filter(|p| !p.is_empty()) {
        let file =
            fs::symlink_metadata(source.join(std::str::from_utf8(path)?)).context(CHANGED)?;
        ensure!(file.is_file() || file.is_symlink(), "{CHANGED}");
        hash.update(file.dev().to_be_bytes());
        hash.update(file.ino().to_be_bytes());
        hash.update(file.size().to_be_bytes());
        hash.update(file.ctime().to_be_bytes());
        hash.update(file.ctime_nsec().to_be_bytes());
        files += 1;
        bytes += file.size();
    }
    Ok(GitSetup::New {
        files,
        bytes,
        token: format!("{:x}", hash.finalize()),
    })
}

struct Setup<'a> {
    lock: &'a Lock,
    source: &'a Path,
    scratch: &'a Path,
}

impl<'a> Setup<'a> {
    fn init(lock: &'a Lock, source: &'a Path, scratch: &'a Path) -> Result<Self> {
        git_in(
            lock,
            scratch,
            GitContext::Source,
            &args(&["init", "--quiet"]),
            None,
            None,
            METADATA_LIMIT,
        )?;
        let exclude = scratch.join(".git/info/exclude");
        fs::create_dir_all(scratch.join(".git/info"))?;
        let mut file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(exclude)?;
        writeln!(file, "\n{EXCLUDED}")?;
        Ok(Self {
            lock,
            source,
            scratch,
        })
    }

    fn run(&self, values: &[&str], input: Option<&[u8]>) -> Result<Capture> {
        let mut command = vec![
            "--git-dir".into(),
            self.scratch.join(".git").into_os_string(),
            "--work-tree".into(),
            self.source.as_os_str().to_owned(),
        ];
        command.extend(args(values));
        let result = git_in(
            self.lock,
            self.source,
            GitContext::Source,
            &command,
            input,
            None,
            METADATA_LIMIT,
        )?;
        ensure!(
            result.total <= METADATA_LIMIT as u64,
            "This folder has too many files to set up Git here"
        );
        Ok(result)
    }

    fn paths(&self) -> Result<Vec<u8>> {
        // Command-line exclusions take precedence over .gitignore negations.
        let mut list = vec!["ls-files", "--others", "--exclude-standard", "-z"];
        for pattern in EXCLUDED.lines() {
            list.extend(["--exclude", pattern]);
        }
        let ignore;
        if self.scratch.parent() == Some(self.source) {
            ignore = format!(
                "/{}/",
                self.scratch
                    .file_name()
                    .context("Missing setup folder")?
                    .to_string_lossy()
            );
            list.extend(["--exclude", &ignore]);
        }
        let listed = self.run(&list, None)?;
        refuse_embedded(&listed.bytes)?;
        Ok(listed.bytes)
    }

    fn commit(&self) -> Result<()> {
        let run = |values: &[&str]| self.run(values, None);
        // The user's own identity signs the commit when Git has one.
        let named = run(&["config", "--get", "user.email"]).is_ok()
            && run(&["config", "--get", "user.name"]).is_ok();
        let name = format!("user.name={FALLBACK_NAME}");
        let email = format!("user.email={FALLBACK_EMAIL}");
        let mut commit = Vec::new();
        if !named {
            commit.extend(["-c", &name, "-c", &email]);
        }
        commit.extend(["commit", "--quiet", "--allow-empty", "-m", "Initial commit"]);
        run(&commit).context("Git couldn't make the first commit")?;
        Ok(())
    }
}

// Keep preparation on the same volume. Never clean up the destination .git:
// another tool may have created it while the user was reviewing the preview.
fn prepare(source: &Path, build: impl FnOnce(&Path) -> Result<()>) -> Result<()> {
    let scratch = tempfile::Builder::new()
        .prefix(".bremen-setup-")
        .tempdir_in(source)?;
    let path = scratch.keep();
    let owner = identity(&path)?;
    let check_owner = || -> Result<()> {
        ensure!(identity(&path)? == owner, "The temporary folder changed");
        Ok(())
    };
    let result = build(&path).and_then(|()| {
        check_owner()?;
        publish(&path.join(".git"), &source.join(".git"))
    });
    let cleanup = check_owner().and_then(|()| {
        if result.is_ok() {
            fs::remove_dir(&path)?;
        } else {
            fs::remove_dir_all(&path)?;
        }
        Ok(())
    });
    if let Err(error) = cleanup {
        let reason = match result {
            Ok(()) => "Git is ready.".to_owned(),
            Err(failure) => format!("{failure:#}"),
        };
        anyhow::bail!(
            "{reason} Check the temporary folder before removing it: {} ({error:#})",
            path.display()
        );
    }
    result
}

fn publish(from: &Path, to: &Path) -> Result<()> {
    let from = CString::new(from.as_os_str().as_bytes())?;
    let to = CString::new(to.as_os_str().as_bytes())?;
    // SAFETY: both NUL-terminated strings live through the call. RENAME_EXCL
    // refuses to replace even an empty directory at the destination.
    if unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_EXCL) } != 0 {
        return Err(std::io::Error::last_os_error()).context("Couldn't install the Git repository");
    }
    Ok(())
}

/// Refuses a listing of untracked paths that holds another repository: Git
/// lists one as its folder name with a trailing slash.
fn refuse_embedded(listed: &[u8]) -> Result<()> {
    if let Some(inner) = listed.split(|b| *b == 0).find(|path| path.ends_with(b"/")) {
        let path = String::from_utf8_lossy(inner);
        anyhow::bail!(
            "This folder holds another Git repository at {}. Move it out of this folder, or choose that repository's folder instead.",
            path.trim_end_matches('/')
        );
    }
    Ok(())
}

/// The repository that holds `source`. A Git failure means no repository
/// only when no folder up to the root has `.git`; otherwise Git refused one,
/// and setting up another inside it would hide its files.
fn enclosing_repository(lock: &Lock, source: &Path) -> Result<Option<PathBuf>> {
    let found = git_in(
        lock,
        source,
        GitContext::Source,
        &args(&["rev-parse", "--show-toplevel"]),
        None,
        None,
        METADATA_LIMIT,
    );
    let found = match found {
        Ok(found) => found,
        Err(_)
            if !source
                .ancestors()
                .any(|folder| fs::symlink_metadata(folder.join(".git")).is_ok()) =>
        {
            return Ok(None)
        }
        Err(error) => return Err(error),
    };
    let root = std::str::from_utf8(&found.bytes)?.trim_end_matches('\n');
    Ok(Some(PathBuf::from(root).canonicalize()?))
}

#[cfg(test)]
mod tests {
    use super::GitSetup;
    use crate::store::Store;
    use std::fs;
    use std::process::Command;

    fn token(store: &Store, folder: &std::path::Path) -> String {
        let GitSetup::New { token, .. } = store.git_setup_preview(folder).expect("a plain folder")
        else {
            panic!("expected a plain folder")
        };
        token
    }

    #[test]
    fn a_changed_selection_needs_a_new_confirmation() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::open(&root.path().join("tasks.sqlite"))?;
        let folder = root.path().join("plain");
        fs::create_dir(&folder)?;
        fs::write(folder.join("one"), "first")?;
        let before = token(&store, &folder);
        fs::write(folder.join("added"), "later")?;
        assert!(store.set_up_git(&folder, &before).is_err());
        assert!(!folder.join(".git").exists());
        let next = token(&store, &folder);
        fs::rename(folder.join("one"), folder.join("two"))?;
        assert!(store.set_up_git(&folder, &next).is_err());
        let latest = token(&store, &folder);
        fs::write(folder.join("two"), "newer")?;
        assert!(store.set_up_git(&folder, &latest).is_err());
        assert_eq!(fs::read_dir(&folder)?.count(), 2);
        store.set_up_git(&folder, &token(&store, &folder))?;
        Ok(())
    }

    #[test]
    fn exclusions_override_negations_and_literal_paths_survive() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::open(&root.path().join("tasks.sqlite"))?;
        let folder = root.path().join("plain");
        fs::create_dir_all(folder.join("src"))?;
        fs::write(folder.join(".gitignore"), "!.env\n!.env.*\n!.DS_Store\n")?;
        for path in [".env", ".env.example", "src/.env.local", "src/.DS_Store"] {
            fs::write(folder.join(path), "dummy")?;
        }
        fs::write(folder.join("src/-[*]\n"), "selected")?;
        let preview = store.git_setup_preview(&folder)?;
        let GitSetup::New { files, token, .. } = preview else {
            panic!("expected plain folder")
        };
        assert_eq!(files, 2);
        store.set_up_git(&folder, &token)?;
        let tree = Command::new("/usr/bin/git")
            .args(["ls-tree", "-rz", "--name-only", "HEAD"])
            .current_dir(&folder)
            .output()?;
        assert_eq!(tree.stdout, b".gitignore\0src/-[*]\n\0");
        Ok(())
    }

    #[test]
    fn setup_preserves_a_destination_or_scratch_replaced_by_another_owner() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let destination = root.path().join(".git");
        fs::create_dir(&destination)?;
        let original = super::identity(&destination)?;
        let failure = super::prepare(root.path(), |scratch| {
            fs::create_dir(scratch.join(".git"))?;
            Ok(())
        });
        assert!(failure.is_err());
        assert_eq!(super::identity(&destination)?, original);
        let error = super::prepare(root.path(), |scratch| {
            fs::rename(scratch, root.path().join("moved"))?;
            fs::create_dir(scratch)?;
            fs::write(scratch.join("keep"), "other owner")?;
            anyhow::bail!("setup failed")
        })
        .unwrap_err();
        assert!(error.to_string().contains("setup failed"));
        assert!(error.to_string().contains("temporary folder"));
        assert!(fs::read_dir(root.path())?
            .flatten()
            .any(|entry| entry.path().join("keep").exists()));
        Ok(())
    }

    #[test]
    fn a_failed_setup_leaves_no_repository_behind() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().expect("a test directory");
        let store = Store::open(&root.path().join("tasks.sqlite")).expect("a store");
        let folder = root.path().join("plain");
        fs::create_dir(&folder).expect("a folder");
        let unreadable = folder.join("unreadable.txt");
        fs::write(&unreadable, "Git cannot add this").expect("a file");
        fs::set_permissions(&unreadable, fs::Permissions::from_mode(0o000)).expect("a mode");

        assert!(store.set_up_git(&folder, &token(&store, &folder)).is_err());
        assert!(!folder.join(".git").exists());
        // The folder is still a plain folder, so the user can try again.
        assert!(matches!(
            store.git_setup_preview(&folder).expect("a preview"),
            GitSetup::New { .. }
        ));
        fs::set_permissions(&unreadable, fs::Permissions::from_mode(0o644)).expect("a mode");
        store
            .set_up_git(&folder, &token(&store, &folder))
            .expect("a repository");
        assert!(store
            .git_source_summary(&folder)
            .expect("a summary")
            .is_some());
    }

    #[test]
    fn setup_commits_the_counted_files_and_keeps_env_files_out() {
        let root = tempfile::tempdir().expect("a test directory");
        let store = Store::open(&root.path().join("tasks.sqlite")).expect("a store");
        let folder = root.path().join("plain");
        fs::create_dir_all(folder.join("src")).expect("a source folder");
        fs::write(folder.join("src/main.txt"), "hello").expect("a file");
        fs::write(folder.join(".env"), "SECRET=1").expect("an env file");

        assert_eq!(
            store.git_setup_preview(&folder).expect("a preview"),
            GitSetup::New {
                files: 1,
                bytes: 5,
                token: token(&store, &folder)
            }
        );
        store
            .set_up_git(&folder, &token(&store, &folder))
            .expect("a repository");
        let listed = Command::new("/usr/bin/git")
            .args(["ls-tree", "-r", "--name-only", "HEAD"])
            .current_dir(&folder)
            .output()
            .expect("git runs");
        assert_eq!(String::from_utf8_lossy(&listed.stdout), "src/main.txt\n");
        assert!(store
            .git_source_summary(&folder)
            .expect("a summary")
            .is_some_and(|summary| !summary.branches.is_empty()));
        assert_eq!(
            store
                .git_setup_preview(&folder.join("src"))
                .expect("a nested preview"),
            GitSetup::Nested {
                root: folder.canonicalize().expect("a folder")
            }
        );
    }

    #[test]
    fn a_folder_holding_another_repository_is_refused_with_its_path() {
        let root = tempfile::tempdir().expect("a test directory");
        let store = Store::open(&root.path().join("tasks.sqlite")).expect("a store");
        let folder = root.path().join("plain");
        let inner = folder.join("vendor/lib");
        fs::create_dir_all(&inner).expect("a folder");
        fs::write(folder.join("main.txt"), "hello").expect("a file");
        fs::write(inner.join("lib.txt"), "lib").expect("a file");
        let git = |values: &[&str]| {
            assert!(Command::new("/usr/bin/git")
                .args([
                    "-c",
                    "user.name=Fixture",
                    "-c",
                    "user.email=fixture@example.test"
                ])
                .args(values)
                .current_dir(&inner)
                .status()
                .expect("git runs")
                .success());
        };
        git(&["init", "--quiet"]);
        let refused = "holds another Git repository at vendor/lib.";
        // Without a commit Git stops on it; with one, Git adds a submodule link.
        for committed in [false, true] {
            if committed {
                git(&["add", "."]);
                git(&["commit", "--quiet", "-m", "lib"]);
            }
            let preview = store.git_setup_preview(&folder).unwrap_err();
            assert!(format!("{preview:#}").contains(refused), "{preview:#}");
            let setup = store.set_up_git(&folder, "stale").unwrap_err();
            assert!(format!("{setup:#}").contains(refused), "{setup:#}");
            assert!(!folder.join(".git").exists());
            assert!(inner.join(".git").exists());
        }
    }

    #[test]
    fn a_repository_git_refuses_is_an_error_not_a_plain_folder() {
        let root = tempfile::tempdir().expect("a test directory");
        let store = Store::open(&root.path().join("tasks.sqlite")).expect("a store");
        let repository = root.path().join("repository");
        fs::create_dir_all(repository.join("src")).expect("a folder");
        store
            .set_up_git(&repository, &token(&store, &repository))
            .expect("a repository");
        // Git refuses a repository format it does not know, as it refuses one
        // with dubious ownership.
        let config = repository.join(".git/config");
        let text = fs::read_to_string(&config).expect("the config");
        fs::write(
            &config,
            text.replace(
                "repositoryformatversion = 0",
                "repositoryformatversion = 99",
            ),
        )
        .expect("a config");

        let subfolder = repository.join("src");
        assert!(store.git_setup_preview(&subfolder).is_err());
        assert!(store.set_up_git(&subfolder, "stale").is_err());
        assert!(!subfolder.join(".git").exists());

        let plain = root.path().join("plain");
        fs::create_dir(&plain).expect("a folder");
        assert!(matches!(
            store.git_setup_preview(&plain).expect("a preview"),
            GitSetup::New { .. }
        ));
    }
}
