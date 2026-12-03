//! Turns a plain folder into a Git repository so a task can branch from it.
//! The preview counts what the first commit would hold without writing to the
//! folder; the setup writes `.git` and that commit only after the user agrees,
//! and removes the `.git` it made when it cannot finish.
use super::workspace::{git_in, Capture, Lock, METADATA_LIMIT};
use super::{args, GitContext};
use crate::store::Store;
use anyhow::{ensure, Context, Result};
use serde::Serialize;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

/// Product decision: environment files and Finder metadata stay out of the
/// first commit. They are local exclusions, so the folder gains no
/// `.gitignore`, and tasks still receive `.env` files as ignored copies.
const EXCLUDED: &str = ".env\n.env.*\n.DS_Store\n";
const FALLBACK_NAME: &str = "Bremen";
const FALLBACK_EMAIL: &str = "setup@bremen.local";

/// Why a chosen folder is not a task source, and what setting up Git would do.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GitSetup {
    /// The first commit would hold these files.
    New { files: u64, bytes: u64 },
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
            .prefix("app-git-setup-")
            .tempdir()?;
        let git_dir = scratch.path().join("git");
        git_in(
            &lock,
            scratch.path(),
            GitContext::Source,
            &[
                "init".into(),
                "--quiet".into(),
                "--bare".into(),
                git_dir.clone().into(),
            ],
            None,
            None,
            METADATA_LIMIT,
        )?;
        fs::create_dir_all(git_dir.join("info"))?;
        fs::write(git_dir.join("info/exclude"), EXCLUDED)?;
        let mut values = vec!["--git-dir".into(), git_dir.into_os_string()];
        values.extend(["--work-tree".into(), source.clone().into_os_string()]);
        values.extend(args(&["ls-files", "--others", "--exclude-standard", "-z"]));
        let listed = git_in(
            &lock,
            &source,
            GitContext::Source,
            &values,
            None,
            None,
            METADATA_LIMIT,
        )?;
        ensure!(
            listed.total <= METADATA_LIMIT as u64,
            "This folder has too many files to set up Git here"
        );
        refuse_embedded(&listed.bytes)?;
        let mut files = 0;
        let mut bytes = 0;
        for path in listed.bytes.split(|b| *b == 0).filter(|p| !p.is_empty()) {
            let path = source.join(std::str::from_utf8(path)?);
            if let Ok(metadata) = fs::symlink_metadata(&path) {
                files += 1;
                bytes += metadata.size();
            }
        }
        Ok(GitSetup::New { files, bytes })
    }

    /// Creates the repository and one commit of every file the preview counted.
    pub fn set_up_git(&self, source: &Path) -> Result<()> {
        crate::folder_access::ensure(source)?;
        let source = source.canonicalize()?;
        let lock = Lock::acquire(self)?;
        ensure!(
            enclosing_repository(&lock, &source)?.is_none(),
            "This folder is already in a Git repository"
        );
        let run = |values: &[&str]| {
            git_in(
                &lock,
                &source,
                GitContext::Source,
                &args(values),
                None,
                None,
                METADATA_LIMIT,
            )
        };
        let git_directory = source.join(".git");
        ensure!(
            fs::symlink_metadata(&git_directory).is_err(),
            "This folder already has Git data"
        );
        let made = make_repository(&run, &git_directory);
        if made.is_err() {
            // A repository without its first commit is not a task source and
            // would stop the next attempt. This call made it, under the lock.
            let _ = fs::remove_dir_all(&git_directory);
        }
        made
    }
}

/// Initialize the repository at `git_directory` and commit every file that
/// is not excluded.
fn make_repository(run: &dyn Fn(&[&str]) -> Result<Capture>, git_directory: &Path) -> Result<()> {
    run(&["init", "--quiet"])?;
    let exclude = git_directory.join("info/exclude");
    let mut excluded = fs::read_to_string(&exclude).unwrap_or_default();
    if !excluded.is_empty() && !excluded.ends_with('\n') {
        excluded.push('\n');
    }
    excluded.push_str(EXCLUDED);
    fs::create_dir_all(git_directory.join("info"))?;
    fs::write(&exclude, excluded)?;
    // The preview refused this too; a repository made since then is caught
    // here, before Git adds it as a submodule link or stops on it.
    refuse_embedded(&run(&["ls-files", "--others", "--exclude-standard", "-z"])?.bytes)?;
    run(&["add", "--all"])?;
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

        assert!(store.set_up_git(&folder).is_err());
        assert!(!folder.join(".git").exists());
        // The folder is still a plain folder, so the user can try again.
        assert!(matches!(
            store.git_setup_preview(&folder).expect("a preview"),
            GitSetup::New { .. }
        ));
        fs::set_permissions(&unreadable, fs::Permissions::from_mode(0o644)).expect("a mode");
        store.set_up_git(&folder).expect("a repository");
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
            GitSetup::New { files: 1, bytes: 5 }
        );
        store.set_up_git(&folder).expect("a repository");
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
            let setup = store.set_up_git(&folder).unwrap_err();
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
        store.set_up_git(&repository).expect("a repository");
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
        assert!(store.set_up_git(&subfolder).is_err());
        assert!(!subfolder.join(".git").exists());

        let plain = root.path().join("plain");
        fs::create_dir(&plain).expect("a folder");
        assert!(matches!(
            store.git_setup_preview(&plain).expect("a preview"),
            GitSetup::New { .. }
        ));
    }
}
