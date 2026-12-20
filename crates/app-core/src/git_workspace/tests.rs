use super::*;
use crate::git_workspace::workspace::DIFF_LIMIT;
use crate::supervisor::tests::{finish_confirmed, try_admit};
use crate::workspace;
use crate::AccountLabel;
use crate::CheckResult;
use crate::Checkpoint;
use crate::CompositionKind;
use crate::EffortSupport;
use crate::FileChange;
use crate::FileChangeStatus;
use crate::GitWorkspace;
use crate::GitWorkspacePhase;
use crate::GitWorktree;
use crate::ModelCapabilities;
use crate::ModelId;
use crate::Outcome;
use crate::Progress;
use crate::StopEvidence;
use crate::TaskState;
use crate::Verification;
use crate::WorkspaceKind;
use std::ffi::OsString;
use std::fs;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::Command;
use std::process::Stdio;
use std::thread;
use std::time::{Duration, Instant};
use tempfile::TempDir;

#[path = "tests_creation.rs"]
mod creation;
#[path = "tests_local_merge.rs"]
mod local_merge;
#[path = "tests_objects.rs"]
mod objects;
#[path = "tests_pull_request.rs"]
mod pull_request;
#[path = "tests_snapshot.rs"]
pub(super) mod snapshots;

thread_local! {
    static AFTER_CHECK: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = const { std::cell::RefCell::new(None) };
}
/// Runs once where a read or a removal has checked the task and released the
/// database writer, so a test can change the task in between.
pub(super) fn after_check() {
    if let Some(hook) = AFTER_CHECK.with_borrow_mut(Option::take) {
        hook();
    }
}
struct CheckHook;
impl CheckHook {
    fn install(hook: impl FnOnce() + 'static) -> Self {
        AFTER_CHECK.with_borrow_mut(|slot| {
            assert!(slot.is_none());
            *slot = Some(Box::new(hook));
        });
        Self
    }
}
impl Drop for CheckHook {
    fn drop(&mut self) {
        AFTER_CHECK.with_borrow_mut(|slot| *slot = None);
    }
}

struct Project {
    root: TempDir,
    source: PathBuf,
    store: Store,
}

#[test]
fn current_subfolder_uses_its_owning_repository_metadata() -> Result<()> {
    let mut p = Project::new();
    let managed = p.create();
    let linked = p.store.task(managed.id)?.workspace;
    for repository in [&p.source, &linked] {
        let folder = repository.join("subfolder");
        fs::create_dir(&folder)?;
        let task = p.store.create_task("current subfolder", &folder)?;
        let directories = p.store.git_write_directories(task.id)?;
        assert_eq!(directories.len(), 2);
        assert_eq!(
            directories[1].canonicalize()?,
            p.source.join(".git").canonicalize()?
        );
        let expected = if repository == &linked {
            p.store
                .git_workspace(managed.id)?
                .unwrap()
                .worktree
                .unwrap()
                .git_directory
        } else {
            p.source.join(".git")
        };
        assert_eq!(directories[0].canonicalize()?, expected.canonicalize()?);
    }
    let folder = p.root.path().join("not-a-repository");
    fs::create_dir(&folder)?;
    let task = p.store.create_task("plain folder", &folder)?;
    assert!(p.store.git_write_directories(task.id)?.is_empty());
    Ok(())
}

#[test]
fn git_task_preserves_initial_account_name_after_rename_and_removal() -> Result<()> {
    let mut p = Project::new();
    let model = ModelId {
        provider: "openai".into(),
        account: "personal".into(),
        product: "codex".into(),
        model: "fixture".into(),
    };
    let label = AccountLabel {
        provider: model.provider.clone(),
        account: model.account.clone(),
        product: model.product.clone(),
        label: "Personal".into(),
    };
    p.store.set_account_labels(std::slice::from_ref(&label))?;
    let crew = p.store.default_crew()?;
    let role = p
        .store
        .role_revision(crew.config.roles[0].definition.unwrap())?;
    let mut definition = role.definition;
    definition.model = Some(model.clone());
    definition.effort = Some("high".into());
    let catalog = [ModelCapabilities {
        model: model.clone(),
        effort: EffortSupport::Levels(vec!["high".into()]),
        default_effort: None,
        unavailable_efforts: vec![],
        speeds: vec![],
        unavailable_speeds: vec![],
    }];
    p.store.update_role(role.reference, definition, &catalog)?;
    let task = p.create();
    let snapshot = p.store.task_crew_revision(task.id)?;
    assert_eq!(p.store.report(task.id)?.account_labels, vec![label.clone()]);
    p.store.set_account_labels(&[AccountLabel {
        label: "Renamed".into(),
        ..label.clone()
    }])?;
    let uses = p
        .store
        .account_uses(&model.provider, &model.account, None)?;
    p.store.remove_account_models(
        &model.provider,
        &model.account,
        None,
        Some(&uses),
        || Ok(()),
    )?;
    assert_eq!(p.store.report(task.id)?.account_labels, vec![label]);
    assert_eq!(p.store.task_crew_revision(task.id)?, snapshot);
    Ok(())
}
impl Project {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("source");
        fs::create_dir(&source).unwrap();
        let store = Store::open(&root.path().join("tasks.sqlite")).unwrap();
        let value = Self {
            root,
            source,
            store,
        };
        // Skip the system template. Tests that exercise hooks install their own.
        value.git(&["init", "--quiet", "--initial-branch=main", "--template="]);
        fs::write(value.source.join("tracked.txt"), "base\n").unwrap();
        value.git(&["add", "."]);
        value.git(&["commit", "--quiet", "-m", "base"]);
        value
    }
    fn git(&self, values: &[&str]) -> Vec<u8> {
        let out = self.try_git(values);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        out.stdout
    }
    /// For a command the test expects Git to refuse.
    fn try_git(&self, values: &[&str]) -> std::process::Output {
        let git = std::env::var_os("BREMEN_FIXTURE_GIT").unwrap_or_else(|| "/usr/bin/git".into());
        Command::new(git)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_AUTHOR_NAME", "Fixture")
            .env("GIT_AUTHOR_EMAIL", "fixture@example.test")
            .env("GIT_COMMITTER_NAME", "Fixture")
            .env("GIT_COMMITTER_EMAIL", "fixture@example.test")
            .args([
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "commit.gpgSign=false",
                // Ephemeral repositories never need a maintenance subprocess.
                "-c",
                "maintenance.auto=false",
            ])
            .args(values)
            .current_dir(&self.source)
            .output()
            .unwrap()
    }
    fn create(&mut self) -> Task {
        let task = self
            .store
            .create_git_task("edit and check in isolation", &self.source)
            .unwrap();
        let page = self.store.timeline(task.id, None, 10).unwrap();
        assert_eq!(page.entries.len(), 2);
        assert!(!page.prior_history_unavailable);
        assert_eq!(page.entries[0].detail, task.request);
        task
    }
    fn worktree(&self, id: i64) -> GitWorktree {
        self.store
            .git_workspace(id)
            .unwrap()
            .unwrap()
            .worktree
            .unwrap()
    }
    fn reopen(&mut self) {
        self.store = Store::open(&self.store.path).unwrap();
    }
}
/// Holds the Git lock the way another process does: its own open file with
/// an advisory lock, outside this host's coordination of its own threads.
/// Like `Lock`, it unlocks on drop instead of relying on close: a Git child
/// that another test forks keeps this descriptor until its exec.
struct ForeignLock(File);
impl Drop for ForeignLock {
    fn drop(&mut self) {
        self.0.unlock().expect("this file holds the lock");
    }
}
fn foreign_lock(store: &Store) -> ForeignLock {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(store.path.with_extension("git-lock"))
        .unwrap();
    file.try_lock().expect("no one else holds the Git lock");
    ForeignLock(file)
}
/// A Git read on another thread of this host that ends after `wait`.
fn read_on_another_thread(store: &Store, wait: Duration) -> thread::JoinHandle<()> {
    let read = Lock::acquire(store).unwrap();
    thread::spawn(move || {
        thread::sleep(wait);
        drop(read);
    })
}
/// Move the task to await verification and return a passing check of
/// `checkpoint`.
fn await_check(store: &Store, task: i64, checkpoint: &Checkpoint) -> Verification {
    crate::store::state(&store.db, task, TaskState::Waiting).unwrap();
    Verification {
        assessment: None,
        checkpoint_id: checkpoint.id,
        workspace_revision: checkpoint.workspace_revision.clone(),
        verifier: "fixture".into(),
        checks: vec![CheckResult {
            command: vec!["fixture-check".into()],
            exit_code: 0,
        }],
    }
}

#[test]
fn source_summary_lists_branches_and_uncommitted_paths_without_changes() {
    let p = Project::new();
    p.git(&["checkout", "--quiet", "-b", "feature/a"]);
    fs::write(p.source.join("tracked.txt"), "changed\n").unwrap();
    fs::write(p.source.join("new.txt"), "new\n").unwrap();
    fs::write(p.source.join("moved.txt"), "base\n").unwrap();
    p.git(&["add", "moved.txt"]);
    p.git(&["mv", "moved.txt", "renamed.txt"]);
    let before = p.git(&["status", "--porcelain=v1", "-z"]);
    let summary = p.store.git_source_summary(&p.source).unwrap().unwrap();
    // Without origin/HEAD, the local default is preferred over the checkout.
    assert!(summary.branches[0].default);
    assert_eq!(summary.branches[0].name, "main");
    assert!(summary.branches[1].current);
    assert_eq!(
        summary
            .branches
            .iter()
            .map(|b| b.name.as_str())
            .collect::<Vec<_>>(),
        vec!["main", "feature/a"]
    );
    assert_eq!(summary.uncommitted, 3);
    assert!(!summary.truncated);
    assert_eq!(p.git(&["status", "--porcelain=v1", "-z"]), before);

    let plain = p.root.path().join("plain");
    fs::create_dir(&plain).unwrap();
    assert_eq!(p.store.git_source_summary(&plain).unwrap(), None);
    let nested = p.source.join("nested");
    fs::create_dir(&nested).unwrap();
    assert_eq!(p.store.git_source_summary(&nested).unwrap(), None);
}

#[test]
fn source_summary_respects_source_eol_and_filemode_settings() {
    for eol in [false, true] {
        let p = Project::new();
        let contents: &[u8] = if eol { b"base\r\n" } else { b"base\n" };
        if eol {
            p.git(&["config", "core.autocrlf", "true"]);
        } else {
            p.git(&["config", "core.filemode", "false"]);
            fs::set_permissions(
                p.source.join("tracked.txt"),
                fs::Permissions::from_mode(0o755),
            )
            .unwrap();
        }
        fs::write(p.source.join("tracked.txt"), contents).unwrap();
        p.git(&["add", "tracked.txt"]);
        assert!(p.git(&["status", "--porcelain=v1"]).is_empty());
        fs::write(p.source.join("tracked.txt"), contents).unwrap();
        let index = fs::read(p.source.join(".git/index")).unwrap();
        assert_eq!(
            p.store
                .git_source_summary(&p.source)
                .unwrap()
                .unwrap()
                .uncommitted,
            0,
            "eol={eol}"
        );
        assert_eq!(fs::read(p.source.join(".git/index")).unwrap(), index);
        assert_eq!(fs::read(p.source.join("tracked.txt")).unwrap(), contents);
    }
}

#[test]
fn checkout_warns_only_for_matching_filters_without_running_them() -> Result<()> {
    let mut p = Project::new();
    fs::write(
        p.source.join(".gitattributes"),
        "*.bin filter=trap\ntracked.txt -filter\n",
    )?;
    p.git(&["add", ".gitattributes"]);
    p.git(&["commit", "-m", "Unused driver"]);
    let ordinary = p.create();
    assert!(!p.store.workspace_location(ordinary.id)?.skipped_filters);
    fs::create_dir(p.source.join("nested"))?;
    fs::write(
        p.source.join("nested/.gitattributes"),
        "*.txt filter=trap\n",
    )?;
    fs::write(p.source.join("nested/a b.txt"), "pointer")?;
    p.git(&["add", "nested"]);
    p.git(&["commit", "-m", "Use the driver"]);
    p.git(&["config", "filter.trap.smudge", "touch filter-ran; cat"]);
    p.git(&["config", "filter.trap.required", "true"]);
    let task = p.create();
    assert!(p.store.workspace_location(task.id)?.skipped_filters);
    assert!(!task.workspace.join("filter-ran").exists());
    assert_eq!(fs::read(task.workspace.join("nested/a b.txt"))?, b"pointer");
    Ok(())
}

#[test]
fn source_summary_never_executes_configured_filters() {
    let p = Project::new();
    fs::write(p.source.join(".gitattributes"), "tracked.txt filter=trap\n").unwrap();
    p.git(&["config", "filter.trap.clean", "touch filter-ran; cat"]);
    p.git(&["config", "filter.trap.required", "true"]);
    // Equal size forces Git to compare content instead of only stat metadata.
    fs::write(p.source.join("tracked.txt"), "edit\n").unwrap();
    let index = fs::read(p.source.join(".git/index")).unwrap();
    let summary = p.store.git_source_summary(&p.source).unwrap().unwrap();
    assert_eq!(summary.uncommitted, 2);
    assert!(!p.source.join("filter-ran").exists());
    assert_eq!(fs::read(p.source.join(".git/index")).unwrap(), index);
    assert_eq!(fs::read(p.source.join("tracked.txt")).unwrap(), b"edit\n");
}

#[test]
fn source_summary_skips_submodule_filters_but_counts_changed_submodule_heads() {
    let p = Project::new();
    p.git(&[
        "-c",
        "protocol.file.allow=always",
        "submodule",
        "add",
        p.source.to_str().unwrap(),
        "nested",
    ]);
    p.git(&["commit", "-qm", "add submodule"]);
    let nested = p.source.join("nested");
    let directory = nested.to_str().unwrap();
    let next = p.git(&[
        "-C",
        directory,
        "commit-tree",
        "HEAD^{tree}",
        "-p",
        "HEAD",
        "-m",
        "next submodule commit",
    ]);
    fs::write(nested.join(".gitattributes"), "tracked.txt filter=trap\n").unwrap();
    p.git(&[
        "-C",
        directory,
        "config",
        "filter.trap.clean",
        "touch filter-ran; cat",
    ]);
    p.git(&["-C", directory, "config", "filter.trap.required", "true"]);
    fs::write(nested.join("tracked.txt"), "edit\n").unwrap();
    let index = fs::read(p.source.join(".git/index")).unwrap();
    assert_eq!(
        p.store
            .git_source_summary(&p.source)
            .unwrap()
            .unwrap()
            .uncommitted,
        0
    );
    assert!(!nested.join("filter-ran").exists());
    p.git(&[
        "-C",
        directory,
        "update-ref",
        "HEAD",
        std::str::from_utf8(&next).unwrap().trim(),
    ]);
    assert_eq!(
        p.store
            .git_source_summary(&p.source)
            .unwrap()
            .unwrap()
            .uncommitted,
        1
    );
    assert!(!nested.join("filter-ran").exists());
    assert_eq!(fs::read(p.source.join(".git/index")).unwrap(), index);
    assert_eq!(fs::read(nested.join("tracked.txt")).unwrap(), b"edit\n");
}

#[test]
fn dirty_source_index_files_and_ignored_data_are_preserved() {
    let mut p = Project::new();
    fs::write(p.source.join(".gitignore"), "ignored/\n").unwrap();
    fs::create_dir(p.source.join("removed")).unwrap();
    fs::write(p.source.join("removed/file"), "gone").unwrap();
    p.git(&["add", "."]);
    p.git(&["commit", "--quiet", "-m", "files"]);
    fs::write(p.source.join("tracked.txt"), "staged\n").unwrap();
    p.git(&["add", "tracked.txt"]);
    fs::write(p.source.join("tracked.txt"), "unstaged\n").unwrap();
    fs::remove_dir_all(p.source.join("removed")).unwrap();
    fs::write(p.source.join("new binary\nfile"), [0, 255, 1]).unwrap();
    fs::write(p.source.join("run"), "#!/bin/sh\n").unwrap();
    fs::set_permissions(p.source.join("run"), fs::Permissions::from_mode(0o751)).unwrap();
    std::os::unix::fs::symlink("tracked.txt", p.source.join("link")).unwrap();
    fs::create_dir(p.source.join("ignored")).unwrap();
    fs::write(
        p.source.join("ignored/local.env"),
        "local fixture configuration",
    )
    .unwrap();
    let before = workspace::workspace_revision(&p.source).unwrap();
    let index = fs::read(p.source.join(".git/index")).unwrap();
    let head = p.git(&["rev-parse", "HEAD"]);
    let task = p.create();
    assert_eq!(
        fs::read_to_string(task.workspace.join("tracked.txt")).unwrap(),
        "base\n"
    );
    for path in ["new binary\nfile", "run", "link", "ignored"] {
        assert!(!task.workspace.join(path).exists());
    }
    assert!(task.workspace.join("removed/file").exists());
    assert_eq!(workspace::workspace_revision(&p.source).unwrap(), before);
    assert_eq!(fs::read(p.source.join(".git/index")).unwrap(), index);
    assert_eq!(p.git(&["rev-parse", "HEAD"]), head);
    assert!(p.store.git_diff(task.id).unwrap().patch.is_empty());
    fs::write(task.workspace.join("tracked.txt"), "task edit\n").unwrap();
    let diff = p.store.git_diff(task.id).unwrap();
    let patch = String::from_utf8_lossy(&diff.patch);
    assert!(patch.contains("-base") && patch.contains("+task edit"));
    assert!(!patch.contains("unstaged"));
    assert_eq!(workspace::workspace_revision(&p.source).unwrap(), before);
    p.reopen();
    let recovered = p.store.recover_git_workspace(task.id).unwrap();
    assert_eq!(recovered.phase, GitWorkspacePhase::Ready);
    assert_eq!(p.store.git_diff(task.id).unwrap().patch, diff.patch);
}

#[test]
fn git_task_creation_pins_the_selected_team_without_changing_the_default() {
    let mut p = Project::new();
    let initial = p.store.default_crew().unwrap();
    let selected = p
        .store
        .copy_crew(initial.reference, "Project crew".into())
        .unwrap();
    let before = p.git(&["worktree", "list", "--porcelain"]);
    assert!(p
        .store
        .create_git_task_with_saved_crew("invalid crew", &p.source, "HEAD", Some(-1))
        .is_err());
    assert_eq!(p.git(&["worktree", "list", "--porcelain"]), before);
    let task = p
        .store
        .create_git_task_with_saved_crew(
            "selected crew",
            &p.source,
            "HEAD",
            Some(selected.reference.id),
        )
        .unwrap();
    assert_eq!(task.crew, Some(selected.reference));
    assert_eq!(p.store.default_crew().unwrap(), initial);
    p.store.delete_crew(selected.reference).unwrap();
    p.reopen();
    p.store.recover_git_workspace(task.id).unwrap();
    assert!(p.store.git_diff(task.id).unwrap().patch.is_empty());
    assert_eq!(p.store.handoff(task.id).unwrap().crew.unwrap(), selected);
}

#[test]
fn native_checkout_and_diff_handle_attributes_without_running_extensions() {
    let mut p = Project::new();
    fs::write(
        p.source.join(".gitattributes"),
        "*.txt text eol=crlf filter=fixture\n",
    )
    .unwrap();
    p.git(&["add", "."]);
    p.git(&["commit", "--quiet", "-m", "attributes"]);
    let marker = p.root.path().join("extension-ran");
    for property in ["clean", "smudge", "process"] {
        p.git(&[
            "config",
            &format!("filter.fixture.{property}"),
            &format!("touch {}; exit 1", marker.display()),
        ]);
    }
    p.git(&["config", "filter.fixture.required", "true"]);
    fs::create_dir_all(p.source.join(".git/hooks")).unwrap();
    let hook = p.source.join(".git/hooks/post-checkout");
    fs::write(&hook, format!("#!/bin/sh\ntouch {}\n", marker.display())).unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(p.source.join("tracked.txt"), "uncommitted\n").unwrap();
    let task = p.create();
    assert_eq!(
        fs::read(task.workspace.join("tracked.txt")).unwrap(),
        b"base\r\n"
    );
    assert!(p.store.git_diff(task.id).unwrap().patch.is_empty());
    fs::write(task.workspace.join("tracked.txt"), b"changed\r\n").unwrap();
    assert!(
        String::from_utf8_lossy(&p.store.git_diff(task.id).unwrap().patch).contains("+changed\n")
    );
    p.git(&["config", "core.fsmonitor", hook.to_str().unwrap()]);
    p.store.git_diff(task.id).unwrap();
    assert!(!marker.exists());
}

#[test]
fn missing_promisor_objects_never_launch_repository_helpers() {
    for during_diff in [false, true] {
        let mut p = Project::new();
        let task = during_diff.then(|| p.create());
        let blob = String::from_utf8(p.git(&["rev-parse", "HEAD:tracked.txt"])).unwrap();
        let blob = blob.trim();
        let marker = p.root.path().join("fetch-helper-ran");
        let helper = p.root.path().join("ssh-fixture");
        fs::write(
            &helper,
            format!("#!/bin/sh\ntouch '{}'\nexit 1\n", marker.display()),
        )
        .unwrap();
        fs::set_permissions(&helper, fs::Permissions::from_mode(0o755)).unwrap();
        p.git(&[
            "config",
            "remote.origin.url",
            "ssh://example.invalid/fixture",
        ]);
        p.git(&["config", "remote.origin.promisor", "true"]);
        p.git(&["config", "remote.origin.partialclonefilter", "blob:none"]);
        p.git(&["config", "extensions.partialClone", "origin"]);
        p.git(&["config", "core.sshCommand", helper.to_str().unwrap()]);
        p.git(&["config", "protocol.ssh.allow", "always"]);
        fs::remove_file(
            p.source
                .join(".git/objects")
                .join(&blob[..2])
                .join(&blob[2..]),
        )
        .unwrap();
        if let Some(task) = task {
            fs::write(task.workspace.join("tracked.txt"), "changed\n").unwrap();
            assert!(p.store.git_diff(task.id).is_err());
        } else {
            assert!(p
                .store
                .create_git_task("missing object", &p.source)
                .is_err());
        }
        assert!(
            !marker.exists(),
            "automatic Git operation ran a fetch helper"
        );
    }
}

#[test]
fn clean_diff_preserves_tracked_crlf_and_emulated_symlinks() {
    let mut p = Project::new();
    fs::write(p.source.join("tracked.txt"), b"base\r\n").unwrap();
    std::os::unix::fs::symlink("tracked.txt", p.source.join("link")).unwrap();
    p.git(&["add", "."]);
    p.git(&["commit", "--quiet", "-m", "CRLF and link"]);
    fs::write(p.source.join(".gitattributes"), "*.txt text=auto\n").unwrap();
    p.git(&["add", ".gitattributes"]);
    p.git(&["commit", "--quiet", "-m", "later attributes"]);
    p.git(&["config", "core.symlinks", "false"]);
    let task = p.create();
    assert!(task.workspace.join("link").is_file());
    assert_eq!(
        fs::read(task.workspace.join("tracked.txt")).unwrap(),
        b"base\r\n"
    );
    let index_path = p.worktree(task.id).git_directory.join("index");
    let index = fs::read(&index_path).unwrap();
    assert!(p.store.git_diff(task.id).unwrap().patch.is_empty());
    assert_eq!(fs::read(&index_path).unwrap(), index);
    p.source = task.workspace.clone();
    assert!(p.git(&["status", "--porcelain"]).is_empty());
    p.git(&["add", "--all"]);
    assert!(p.git(&["diff", "--cached"]).is_empty());
    fs::write(task.workspace.join("tracked.txt"), b"changed\r\n").unwrap();
    fs::write(task.workspace.join("link"), "other.txt").unwrap();
    let diff = p.store.git_diff(task.id).unwrap();
    p.git(&["add", "--all"]);
    assert_eq!(
        diff.patch,
        p.git(&["diff", "--cached", "--binary", "--no-renames"])
    );
}

#[test]
fn diff_preserves_current_index_conversion_metadata_without_stat_flags() {
    let mut p = Project::new();
    let task = p.create();
    p.source = task.workspace.clone();
    fs::write(p.source.join("added.txt"), b"added\r\n").unwrap();
    p.git(&["add", "added.txt"]);
    fs::write(p.source.join(".gitattributes"), "*.txt text=auto\n").unwrap();
    p.git(&["update-index", "--assume-unchanged", "tracked.txt"]);
    fs::write(p.source.join("tracked.txt"), "changed\n").unwrap();
    let index_path = p.worktree(task.id).git_directory.join("index");
    let index = fs::read(&index_path).unwrap();
    let diff = p.store.git_diff(task.id).unwrap();
    assert_eq!(fs::read(&index_path).unwrap(), index);
    p.git(&["update-index", "--no-assume-unchanged", "tracked.txt"]);
    p.git(&["add", "--all"]);
    assert_eq!(
        diff.patch,
        p.git(&["diff", "--cached", "--binary", "--no-renames"])
    );
}

/// Give only an isolated child a fixture HOME; parallel tests retain the host
/// environment. The named test is the child's entry point: the parent gets
/// None after the child passes, and the child gets its HOME.
pub(super) fn fixture_home(test: &str) -> Option<PathBuf> {
    if std::env::var_os("APP_GIT_HOME_FIXTURE").is_some() {
        return Some(PathBuf::from(std::env::var_os("HOME").unwrap()));
    }
    let fixture_home = tempfile::tempdir().unwrap();
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture"])
        .env("HOME", fixture_home.path())
        .env_remove("XDG_CONFIG_HOME")
        .env("APP_GIT_HOME_FIXTURE", "1")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    None
}

#[test]
fn managed_git_expands_home_includes_without_loading_global_config() {
    let Some(fixture_home) = fixture_home(
        "git_workspace::tests::managed_git_expands_home_includes_without_loading_global_config",
    ) else {
        return;
    };
    fs::write(
        fixture_home.join(".gitconfig"),
        "[app]\n globalValue = must-not-load\n",
    )
    .unwrap();
    fs::write(
        fixture_home.join("shared.config"),
        "[app]\n localValue = included\n",
    )
    .unwrap();
    let mut p = Project::new();
    p.git(&["config", "include.path", "~/shared.config"]);
    fs::write(p.source.join("tracked.txt"), "uncommitted source\n").unwrap();
    let source_revision = workspace::workspace_revision(&p.source).unwrap();
    let source_index = fs::read(p.source.join(".git/index")).unwrap();
    let task = p.create();
    assert!(p.store.git_diff(task.id).unwrap().patch.is_empty());
    p.reopen();
    p.store.recover_git_workspace(task.id).unwrap();
    let lock = Lock::acquire(&p.store).unwrap();
    let settings = super::metadata(
        &lock,
        &task.workspace,
        true,
        &["config", "--get-regexp", "^app\\."],
    )
    .unwrap();
    assert_eq!(settings, b"app.localvalue included\n");
    drop(lock);
    fs::write(task.workspace.join("tracked.txt"), "task edit\n").unwrap();
    assert!(
        String::from_utf8_lossy(&p.store.git_diff(task.id).unwrap().patch).contains("+task edit")
    );
    assert_eq!(
        workspace::workspace_revision(&p.source).unwrap(),
        source_revision
    );
    assert_eq!(fs::read(p.source.join(".git/index")).unwrap(), source_index);
}

#[test]
fn task_worktree_edits_verify_after_reopen_and_leave_the_source() {
    let mut p = Project::new();
    let task = p.create();
    let before = p
        .store
        .reconcile_workspace(task.id, Progress::default())
        .unwrap();
    fs::write(task.workspace.join("tracked.txt"), "changed").unwrap();
    let stale = await_check(&p.store, task.id, &before);
    assert!(p.store.record_verification(task.id, stale).is_err());
    let after = p
        .store
        .reconcile_workspace(task.id, Progress::default())
        .unwrap();
    p.reopen();
    p.store.recover_git_workspace(task.id).unwrap();
    let current = await_check(&p.store, task.id, &after);
    let verified = p.store.record_verification(task.id, current).unwrap();
    p.store.complete_task(task.id, verified).unwrap();
    assert_eq!(
        fs::read_to_string(p.source.join("tracked.txt")).unwrap(),
        "base\n"
    );
    assert!(
        String::from_utf8_lossy(&p.store.git_diff(task.id).unwrap().patch).contains("+changed")
    );
}

#[test]
fn diff_scan_allows_other_workspace_cancellation() {
    let mut p = Project::new();
    let task = p.create();
    let other_task = p.store.create_task("other", &p.source).unwrap();
    let attempt = try_admit(&mut p.store, other_task.id).unwrap();
    let mut other = Store::open(&p.store.path).unwrap();
    other.db.busy_timeout(Duration::ZERO).unwrap();
    let _hook = CheckHook::install(move || {
        other.request_stop(attempt.id, Outcome::Cancelled).unwrap();
    });
    assert!(p.store.git_diff(task.id).unwrap().patch.is_empty());
    assert_eq!(
        p.store.attempt(attempt.id).unwrap().stop_requested,
        Some(Outcome::Cancelled)
    );
}

#[test]
fn diff_scan_rejects_overlapping_execution_even_after_it_finishes() {
    for finish in [false, true] {
        let mut p = Project::new();
        let task = p.create();
        let borrower = p.store.create_task("borrower", &task.workspace).unwrap();
        let mut other = Store::open(&p.store.path).unwrap();
        other.db.busy_timeout(Duration::ZERO).unwrap();
        let _hook = CheckHook::install(move || {
            let attempt = try_admit(&mut other, borrower.id).unwrap();
            if finish {
                finish_confirmed(&mut other, attempt.id).unwrap();
            }
        });
        assert!(p.store.git_diff(task.id).is_err());
    }
}

#[test]
fn replaced_workspace_or_git_directory_blocks_new_execution() {
    for replace_git in [false, true] {
        let mut p = Project::new();
        let task = p.create();
        let target = if replace_git {
            task.workspace.join(".git")
        } else {
            task.workspace.clone()
        };
        fs::rename(&target, p.root.path().join("saved")).unwrap();
        fs::create_dir(&target).unwrap();
        p.reopen();
        assert!(p.store.recover_git_workspace(task.id).is_err());
        assert!(try_admit(&mut p.store, task.id).is_err());
        assert!(p.store.git_diff(task.id).is_err());
    }
}

#[test]
fn baseline_files_remain_in_diff_after_index_and_ignore_changes() {
    let mut p = Project::new();
    let task = p.create();
    let saved = std::mem::replace(&mut p.source, task.workspace.clone());
    p.git(&["rm", "--cached", "tracked.txt"]);
    fs::write(task.workspace.join(".gitignore"), "tracked.txt\n").unwrap();
    fs::write(task.workspace.join("tracked.txt"), "still part of task\n").unwrap();
    p.source = saved;
    let patch = p.store.git_diff(task.id).unwrap().patch;
    assert!(String::from_utf8_lossy(&patch).contains("+still part of task"));
}

type CopyHook = Box<dyn FnOnce(&GitWorkspace)>;
thread_local! {
    static AFTER_CHECKOUT: std::cell::RefCell<Option<CopyHook>> = const {std::cell::RefCell::new(None)};
}
pub(super) fn after_checkout(value: &GitWorkspace) {
    AFTER_CHECKOUT.with_borrow_mut(|hook| {
        if let Some(hook) = hook.take() {
            hook(value);
        }
    });
}

#[test]
fn source_changes_during_checkout_do_not_change_the_pinned_base() {
    let mut p = Project::new();
    let source = p.source.clone();
    AFTER_CHECKOUT.with_borrow_mut(|hook| {
        *hook = Some(Box::new(move |_| {
            fs::write(source.join("tracked.txt"), "new external edit").unwrap();
        }))
    });
    let task = p.create();
    assert_eq!(
        fs::read_to_string(task.workspace.join("tracked.txt")).unwrap(),
        "base\n"
    );
    assert_eq!(
        fs::read_to_string(p.source.join("tracked.txt")).unwrap(),
        "new external edit"
    );
    p.reopen();
    p.store.recover_git_workspace(task.id).unwrap();
}

#[test]
fn sealed_preparation_recovers_after_the_final_transaction_fails() {
    let mut p = Project::new();
    p.store.db.execute_batch("CREATE TRIGGER fail_ready BEFORE INSERT ON events WHEN NEW.kind='git_workspace_ready' BEGIN SELECT RAISE(FAIL,'fixture storage failure'); END;").unwrap();
    assert!(p.store.create_git_task("capture", &p.source).is_err());
    let id = p
        .store
        .db
        .query_row("SELECT max(id) FROM tasks", [], |r| r.get(0))
        .unwrap();
    assert_eq!(
        p.store.git_workspace(id).unwrap().unwrap().phase,
        GitWorkspacePhase::Prepared
    );
    p.store.db.execute_batch("DROP TRIGGER fail_ready").unwrap();
    p.reopen();
    let value = p.store.recover_git_workspace(id).unwrap();
    assert_eq!(value.phase, GitWorkspacePhase::Ready);
    assert_eq!(p.store.task(id).unwrap().state, TaskState::Ready);
    assert!(p.store.git_diff(id).unwrap().patch.is_empty());
}

#[test]
fn large_diff_is_bounded_without_staging_or_changing_files() {
    let mut p = Project::new();
    let task = p.create();
    use std::fmt::Write as _;
    let mut content = String::new();
    for i in 0..100_000 {
        writeln!(content, "new content line {i:08}").unwrap();
    }
    fs::write(task.workspace.join("large.txt"), &content).unwrap();
    let index = fs::read(p.worktree(task.id).git_directory.join("index")).unwrap();
    let objects =
        workspace::workspace_revision(&p.worktree(task.id).common_directory.join("objects"))
            .unwrap();
    let diff = p.store.git_diff(task.id).unwrap();
    assert!(diff.truncated);
    assert_eq!(diff.patch.len(), DIFF_LIMIT);
    assert!(diff.total_bytes > DIFF_LIMIT as u64);
    assert_eq!(
        workspace::workspace_revision(&p.worktree(task.id).common_directory.join("objects"))
            .unwrap(),
        objects
    );
    assert_eq!(
        fs::read_to_string(task.workspace.join("large.txt")).unwrap(),
        content
    );
    assert_eq!(
        fs::read(p.worktree(task.id).git_directory.join("index")).unwrap(),
        index
    );
}

#[test]
fn source_index_is_not_a_checkout_input_but_committed_submodules_are_rejected() {
    let mut p = Project::new();
    fs::create_dir(p.source.join("folder")).unwrap();
    fs::write(p.source.join("folder/file"), "inside").unwrap();
    p.git(&["add", "."]);
    p.git(&["commit", "--quiet", "-m", "folder"]);
    fs::remove_dir_all(p.source.join("folder")).unwrap();
    std::os::unix::fs::symlink(p.root.path(), p.source.join("folder")).unwrap();
    let task = p.create();
    assert_eq!(
        fs::read_to_string(task.workspace.join("folder/file")).unwrap(),
        "inside"
    );
    let head = String::from_utf8(p.git(&["rev-parse", "HEAD"])).unwrap();
    p.git(&[
        "update-index",
        "--add",
        "--cacheinfo",
        &format!("160000,{},module", head.trim()),
    ]);
    p.create(); // Uncommitted index entries do not affect the chosen commit.
    p.git(&["commit", "--quiet", "-m", "submodule"]);
    assert!(p.store.create_git_task("checkout", &p.source).is_err());
}

#[test]
#[ignore = "subprocess fixture launched by Git workspace crash test"]
fn crash_host() {
    let Ok(db) = std::env::var("APP_GIT_TEST_DB") else {
        return;
    };
    let source = std::env::var("APP_GIT_TEST_SOURCE").unwrap();
    let ready = std::env::var("APP_GIT_TEST_READY").unwrap();
    AFTER_CHECKOUT.with_borrow_mut(|hook| {
        *hook = Some(Box::new(move |value| {
            let temporary = Path::new(&ready).with_extension("writing");
            fs::write(&temporary, value.task_id.to_string()).unwrap();
            fs::rename(temporary, ready).unwrap();
            loop {
                thread::park();
            }
        }))
    });
    let mut store = Store::open(Path::new(&db)).unwrap();
    store
        .create_git_task("interrupted capture", Path::new(&source))
        .unwrap();
}
#[test]
fn killed_checkout_host_never_replays_or_exposes_partial_files() {
    struct Host(std::process::Child);
    impl Drop for Host {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let mut p = Project::new();
    let ready = p.root.path().join("host-ready");
    let before = workspace::workspace_revision(&p.source).unwrap();
    let mut host = Host(
        Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "git_workspace::tests::crash_host",
                "--ignored",
                "--nocapture",
            ])
            .env("APP_GIT_TEST_DB", &p.store.path)
            .env("APP_GIT_TEST_SOURCE", &p.source)
            .env("APP_GIT_TEST_READY", &ready)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap(),
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    while !ready.exists() {
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(10));
    }
    let id = fs::read_to_string(&ready).unwrap().parse().unwrap();
    assert!(p.store.recover_git_workspace(id).is_err());
    assert!(Lock::acquire(&p.store).is_err());
    host.0.kill().unwrap();
    host.0.wait().unwrap();
    p.reopen();
    assert!(Lock::acquire(&p.store).is_ok());
    assert!(p.store.recover_git_workspace(id).is_err());
    assert_eq!(p.store.task(id).unwrap().state, TaskState::Blocked);
    assert!(try_admit(&mut p.store, id).is_err());
    assert_eq!(workspace::workspace_revision(&p.source).unwrap(), before);
    let partial = p.store.task(id).unwrap().workspace;
    fs::write(partial.join("after-crash"), "preserve this edit").unwrap();
    let retry = p.store.workspace_retry_info(id).unwrap().retry.unwrap();
    let task = p
        .store
        .retry_git_workspace(id, &retry.token, &GitCreationControl::new(|| {}))
        .unwrap();
    assert_eq!(task.id, id);
    assert_ne!(task.workspace, partial);
    assert_eq!(
        fs::read_to_string(partial.join("after-crash")).unwrap(),
        "preserve this edit"
    );
    assert_eq!(task.state, TaskState::Ready);
}

#[test]
fn nested_task_cannot_bypass_an_incomplete_workspace() {
    let mut p = Project::new();
    fs::create_dir(p.source.join("folder")).unwrap();
    fs::write(p.source.join("folder/file"), "inside").unwrap();
    p.git(&["add", "."]);
    p.git(&["commit", "--quiet", "-m", "folder"]);
    // Persisted checkout is sealed, but activation fails and must remain blocked.
    p.store.db.execute_batch("CREATE TRIGGER fail_ready BEFORE INSERT ON events WHEN NEW.kind='git_workspace_ready' BEGIN SELECT RAISE(FAIL,'fixture storage failure'); END;").unwrap();
    assert!(p.store.create_git_task("capture", &p.source).is_err());
    let id = p
        .store
        .db
        .query_row("SELECT max(id) FROM tasks", [], |r| r.get(0))
        .unwrap();
    let value = p.store.git_workspace(id).unwrap().unwrap();
    let nested = p
        .store
        .create_task("nested path", &value.directory.join("folder"))
        .unwrap();
    assert!(try_admit(&mut p.store, nested.id).is_err());
}

#[test]
fn committed_links_cannot_point_back_to_original_or_external_files() {
    for target in ["../outside", "tracked.txt", ".git/config"] {
        let mut p = Project::new();
        let target = if target == "tracked.txt" {
            p.source.join(target)
        } else {
            PathBuf::from(target)
        };
        std::os::unix::fs::symlink(target, p.source.join("unsafe-link")).unwrap();
        p.git(&["add", "."]);
        p.git(&["commit", "--quiet", "-m", "unsafe link"]);
        assert!(p.store.create_git_task("capture", &p.source).is_err());
        assert_eq!(
            fs::read_to_string(p.source.join("tracked.txt")).unwrap(),
            "base\n"
        );
    }
}

#[test]
fn dangling_links_resolve_existing_components_before_parent_traversal() {
    let mut p = Project::new();
    std::os::unix::fs::symlink(".", p.source.join("pivot")).unwrap();
    std::os::unix::fs::symlink("pivot/pivot/../../source/new-file", p.source.join("escape"))
        .unwrap();
    p.git(&["add", "."]);
    p.git(&["commit", "--quiet", "-m", "escaping chain"]);
    assert!(p.store.create_git_task("capture", &p.source).is_err());
    assert!(!p.source.join("new-file").exists());
    fs::remove_file(p.source.join("escape")).unwrap();

    // An internal dangling chain is still safe to copy and use in the task.
    fs::create_dir(p.source.join("folder")).unwrap();
    std::os::unix::fs::symlink("folder", p.source.join("alias")).unwrap();
    std::os::unix::fs::symlink("alias/new-file", p.source.join("safe")).unwrap();
    std::os::unix::fs::symlink("safe", p.source.join("chain")).unwrap();
    p.git(&["add", "-A"]);
    p.git(&["commit", "--quiet", "-m", "safe chain"]);
    let task = p.create();
    fs::create_dir(task.workspace.join("folder")).unwrap();
    fs::write(task.workspace.join("chain"), "task only").unwrap();
    assert_eq!(
        fs::read_to_string(task.workspace.join("folder/new-file")).unwrap(),
        "task only"
    );
    assert!(!p.source.join("folder/new-file").exists());
    assert!(
        String::from_utf8_lossy(&p.store.git_diff(task.id).unwrap().patch).contains("+task only")
    );
}

#[test]
fn file_directory_replacements_diff_without_staging() {
    for directory_to_file in [false, true] {
        let mut p = Project::new();
        if directory_to_file {
            fs::remove_file(p.source.join("tracked.txt")).unwrap();
            fs::create_dir(p.source.join("tracked.txt")).unwrap();
            fs::write(p.source.join("tracked.txt/child"), "old child\n").unwrap();
            p.git(&["add", "."]);
            p.git(&["commit", "--quiet", "-m", "directory"]);
        }
        let replace = |root: &Path| {
            let path = root.join("tracked.txt");
            if directory_to_file {
                fs::remove_dir_all(&path).unwrap();
                fs::write(path, "new file\n").unwrap();
            } else {
                fs::remove_file(&path).unwrap();
                fs::create_dir(&path).unwrap();
                fs::write(path.join("child"), "new child\n").unwrap();
            }
        };
        let task = p.create();
        replace(&task.workspace);
        let index = fs::read(p.worktree(task.id).git_directory.join("index")).unwrap();
        let diff = p.store.git_diff(task.id).unwrap();
        let patch = String::from_utf8_lossy(&diff.patch);
        assert!(patch.contains("deleted file mode") && patch.contains("new file mode"));
        assert!(patch.contains("tracked.txt/child"));
        assert_eq!(
            fs::read(p.worktree(task.id).git_directory.join("index")).unwrap(),
            index
        );
        replace(&p.source);
        let source_index = fs::read(p.source.join(".git/index")).unwrap();
        let source_revision = workspace::workspace_revision(&p.source).unwrap();
        let captured = p.create();
        assert_eq!(
            workspace::workspace_revision(&p.source).unwrap(),
            source_revision
        );
        assert!(p.store.git_diff(captured.id).unwrap().patch.is_empty());
        assert_eq!(fs::read(p.source.join(".git/index")).unwrap(), source_index);
    }
}

#[test]
fn untracked_nested_repository_stays_in_source_and_is_rejected_in_task_diff() {
    let mut p = Project::new();
    let nested = p.source.join("nested");
    fs::create_dir(&nested).unwrap();
    let outer = std::mem::replace(&mut p.source, nested.clone());
    p.git(&["init", "--quiet"]);
    fs::write(nested.join("file"), "nested content").unwrap();
    p.git(&["add", "."]);
    p.git(&["commit", "--quiet", "-m", "nested"]);
    p.source = outer;
    let task = p.create();
    assert!(!task.workspace.join("nested").exists());
    fs::rename(nested, task.workspace.join("nested")).unwrap();
    assert!(format!("{:#}", p.store.git_diff(task.id).unwrap_err()).contains("nested Git"));
}

#[test]
fn completed_git_operation_unlocks_despite_an_unrelated_pre_exec_child() {
    // Keep the intentional fork out of the parallel test host: it would also
    // inherit unrelated tests' output pipes before exec and delay their EOF.
    let result = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "git_workspace::tests::unrelated_child_host",
            "--ignored",
            "--nocapture",
        ])
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
}

#[test]
#[ignore = "isolated subprocess for inherited Git lock test"]
fn unrelated_child_host() {
    use std::os::unix::net::UnixStream;
    struct Child {
        pid: i32,
        gate: UnixStream,
    }
    impl Drop for Child {
        fn drop(&mut self) {
            let _ = self.gate.write_all(&[1]);
            // SAFETY: The guard owns this forked child; a null status pointer is allowed by waitpid.
            unsafe { libc::waitpid(self.pid, std::ptr::null_mut(), 0) };
        }
    }
    // Like the supervisor's pre-exec gate, the unrelated child inherits every
    // lock descriptor and waits before exec. Only async-signal-safe calls run.
    fn unrelated_child() -> Child {
        let (parent, child) = UnixStream::pair().unwrap();
        // SAFETY: The child below uses only async-signal-safe calls and exits without running Rust destructors.
        let pid = unsafe { libc::fork() };
        assert!(pid >= 0);
        if pid == 0 {
            // SAFETY: Both descriptors predate fork; byte is writable for one byte. Only close/read/_exit run in the child.
            unsafe {
                libc::close(parent.as_raw_fd());
                let mut byte = 0u8;
                libc::read(child.as_raw_fd(), (&mut byte as *mut u8).cast(), 1);
                libc::_exit(0);
            }
        }
        Child { pid, gate: parent }
    }
    let mut p = Project::new();
    let task = p.create();
    let lock = Lock::acquire(&p.store).unwrap();
    let child = unrelated_child();
    super::metadata(&lock, &task.workspace, true, &["rev-parse", "HEAD"]).unwrap();
    drop(lock);
    assert!(p.store.git_diff(task.id).unwrap().patch.is_empty());
    drop(child);
    // The tests' stand-in for another process must release the same way.
    let foreign = foreign_lock(&p.store);
    let _child = unrelated_child();
    drop(foreign);
    drop(Lock::acquire(&p.store).unwrap());
}

#[test]
#[ignore = "subprocess fixture for Git ownership after host death"]
fn git_child_host() {
    let db = std::env::var("APP_GIT_TEST_DB").unwrap();
    let fifo = std::env::var("APP_GIT_TEST_FIFO").unwrap();
    let store = Store::open(Path::new(&db)).unwrap();
    let lock = Lock::acquire(&store).unwrap();
    crate::git_workspace::workspace::git(
        &lock,
        store.path.parent().unwrap(),
        false,
        &super::args(&["hash-object", "--", &fifo]),
        None,
        None,
        1024,
    )
    .unwrap();
}

#[test]
fn killed_host_keeps_lock_until_its_actual_git_child_exits() {
    struct Host(std::process::Child);
    impl Drop for Host {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let p = Project::new();
    let fifo = p.root.path().join("git-input");
    let name = std::ffi::CString::new(fifo.as_os_str().as_encoded_bytes()).unwrap();
    // SAFETY: name is a live, NUL-terminated CString for this fixture path.
    assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
    let mut host = Host(
        Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "git_workspace::tests::git_child_host",
                "--ignored",
            ])
            .env("APP_GIT_TEST_DB", &p.store.path)
            .env("APP_GIT_TEST_FIFO", &fifo)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap(),
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    // A nonblocking writer opens only once the actual Git reader has arrived.
    // Keep the writer open so Git remains alive after its host is killed.
    let mut writer = loop {
        match OpenOptions::new()
            .write(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(&fifo)
        {
            Ok(writer) => break writer,
            Err(error) if error.raw_os_error() == Some(libc::ENXIO) => {
                assert!(Instant::now() < deadline);
                thread::sleep(Duration::from_millis(10));
            }
            Err(error) => panic!("cannot open Git input: {error}"),
        }
    };
    host.0.kill().unwrap();
    host.0.wait().unwrap();
    assert!(Lock::acquire(&p.store).is_err());
    writer.write_all(b"fixture").unwrap();
    drop(writer);
    while Lock::acquire(&p.store).is_err() {
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn a_branch_named_task_does_not_block_task_branches() {
    let mut p = Project::new();
    p.git(&["branch", "task"]);
    let task = p.create();
    let branch = p.worktree(task.id).branch;
    assert!(!branch.starts_with("task/"), "{branch}");
    p.git(&["rev-parse", "--verify", &format!("refs/heads/{branch}")]);
}

#[test]
fn worktrees_share_a_base_but_keep_branches_and_indexes_separate() {
    let mut p = Project::new();
    p.git(&[
        "remote",
        "add",
        "origin",
        "https://example.test/project.git",
    ]);
    let original_head = p.git(&["rev-parse", "HEAD"]);
    let original_index = fs::read(p.source.join(".git/index")).unwrap();
    fs::write(p.source.join("tracked.txt"), "first starting files\n").unwrap();
    let first = p.create();
    fs::write(p.source.join("tracked.txt"), "second starting files\n").unwrap();
    let second = p.create();
    let a = p.store.git_workspace(first.id).unwrap().unwrap();
    let b = p.store.git_workspace(second.id).unwrap().unwrap();
    assert_eq!(a.source_head, b.source_head);
    let aw = a.worktree.unwrap();
    let bw = b.worktree.unwrap();
    assert_eq!(
        aw.common_directory,
        p.source.join(".git").canonicalize().unwrap()
    );
    assert_eq!(aw.common_directory, bw.common_directory);
    assert_ne!(aw.git_directory, bw.git_directory);
    assert_ne!(aw.branch, bw.branch);
    assert!(first.workspace.join(".git").is_file());
    assert!(aw.git_directory.join("locked").is_file());
    let list = String::from_utf8(p.git(&["worktree", "list", "--porcelain"])).unwrap();
    assert!(list.contains(first.workspace.to_str().unwrap()));
    assert!(list.contains(second.workspace.to_str().unwrap()));
    assert_eq!(p.git(&["rev-parse", "HEAD"]), original_head);
    assert_eq!(
        fs::read(p.source.join(".git/index")).unwrap(),
        original_index
    );
    let source = p.source.clone();
    for task in [&first, &second] {
        p.source = task.workspace.clone();
        assert_eq!(p.git(&["rev-parse", "HEAD"]), original_head);
        assert_eq!(
            p.git(&["symbolic-ref", "--short", "HEAD"]),
            format!("{}\n", p.worktree(task.id).branch).as_bytes()
        );
        assert_eq!(
            p.git(&["remote", "get-url", "origin"]),
            b"https://example.test/project.git\n"
        );
    }
    p.source = first.workspace.clone();
    fs::write(first.workspace.join("tracked.txt"), "first task edit\n").unwrap();
    p.git(&["add", "."]);
    p.git(&["commit", "--quiet", "-m", "task edit"]);
    p.source = source;
    assert_eq!(p.git(&["rev-parse", "HEAD"]), original_head);
    assert_eq!(
        fs::read(p.source.join(".git/index")).unwrap(),
        original_index
    );
    assert!(p.store.git_diff(second.id).unwrap().patch.is_empty());
    assert!(
        String::from_utf8_lossy(&p.store.git_diff(first.id).unwrap().patch)
            .contains("+first task edit")
    );
    // Normal branch ancestry keeps the base reachable without a private ref.
    p.source = first.workspace.clone();
    p.git(&[
        "update-ref",
        "HEAD",
        std::str::from_utf8(&original_head).unwrap().trim(),
    ]);
    p.source = p.store.git_workspace(first.id).unwrap().unwrap().source;
    p.git(&["reflog", "expire", "--expire=now", "--all"]);
    p.git(&["gc", "--prune=now"]);
    assert!(
        String::from_utf8_lossy(&p.store.git_diff(first.id).unwrap().patch)
            .contains("+first task edit")
    );
    p.reopen();
    p.store.recover_git_workspace(first.id).unwrap();
    p.store.recover_git_workspace(second.id).unwrap();
}

#[test]
fn source_can_itself_be_a_linked_worktree() {
    let mut p = Project::new();
    let linked = p.root.path().join("existing-worktree");
    p.git(&[
        "worktree",
        "add",
        "--detach",
        linked.to_str().unwrap(),
        "HEAD",
    ]);
    let common = p.source.join(".git").canonicalize().unwrap();
    p.source = linked;
    fs::write(p.source.join("tracked.txt"), "linked source edit\n").unwrap();
    let before = workspace::workspace_revision(&p.source).unwrap();
    let task = p.create();
    assert_eq!(p.worktree(task.id).common_directory, common);
    assert_eq!(workspace::workspace_revision(&p.source).unwrap(), before);
    assert_eq!(
        fs::read_to_string(task.workspace.join("tracked.txt")).unwrap(),
        "base\n"
    );
    assert!(p.store.git_diff(task.id).unwrap().patch.is_empty());
    p.reopen();
    p.store.recover_git_workspace(task.id).unwrap();
}

#[test]
fn replaced_worktree_connections_block_execution_and_recovery() {
    for name in ["gitdir", "commondir", "admin"] {
        let mut p = Project::new();
        let first = p.create();
        let second = p.create();
        let a = p.worktree(first.id);
        let b = p.worktree(second.id);
        match name {
            "gitdir" => fs::write(
                a.git_directory.join("gitdir"),
                second.workspace.join(".git").as_os_str().as_encoded_bytes(),
            )
            .unwrap(),
            "commondir" => fs::write(
                a.git_directory.join("commondir"),
                p.root.path().as_os_str().as_encoded_bytes(),
            )
            .unwrap(),
            _ => {
                fs::rename(&a.git_directory, p.root.path().join("saved-admin")).unwrap();
                fs::create_dir(&a.git_directory).unwrap();
            }
        }
        p.reopen();
        assert!(p.store.recover_git_workspace(first.id).is_err());
        assert!(p.store.git_diff(first.id).is_err());
        assert!(try_admit(&mut p.store, first.id).is_err());
        assert!(b.git_directory.exists());
        assert!(p.store.git_diff(second.id).unwrap().patch.is_empty());
    }
}

#[test]
fn chosen_base_and_task_branch_publish_only_task_changes() {
    let mut p = Project::new();
    let base = String::from_utf8(p.git(&["rev-parse", "HEAD"])).unwrap();
    fs::write(p.source.join("later.txt"), "later source commit").unwrap();
    p.git(&["add", "."]);
    p.git(&["commit", "--quiet", "-m", "later"]);
    fs::write(p.source.join("tracked.txt"), "user dirty edit").unwrap();
    fs::write(p.source.join("untracked"), "user untracked").unwrap();
    let source_before = workspace::workspace_revision(&p.source).unwrap();
    let source_index = fs::read(p.source.join(".git/index")).unwrap();
    let task = p
        .store
        .create_git_task_from("feature", &p.source, base.trim())
        .unwrap();
    assert!(!task.workspace.join("later.txt").exists());
    assert!(!task.workspace.join("untracked").exists());
    assert!(p.store.git_diff(task.id).unwrap().patch.is_empty());
    let original = std::mem::replace(&mut p.source, task.workspace.clone());
    fs::write(task.workspace.join("feature.txt"), "feature\n").unwrap();
    p.git(&["add", "."]);
    p.git(&["commit", "--quiet", "-m", "feature"]);
    assert_eq!(
        p.git(&["diff", "--name-only", "main...HEAD"]),
        b"feature.txt\n"
    );
    let remote = p.root.path().join("remote.git");
    p.git(&["init", "--quiet", "--bare", remote.to_str().unwrap()]);
    let branch = p.worktree(task.id).branch;
    p.git(&[
        "push",
        remote.to_str().unwrap(),
        &format!("HEAD:refs/heads/{branch}"),
    ]);
    assert!(
        String::from_utf8_lossy(&p.git(&["ls-remote", remote.to_str().unwrap(), &branch]))
            .contains(&branch)
    );
    p.source = original;
    assert_eq!(
        workspace::workspace_revision(&p.source).unwrap(),
        source_before
    );
    assert_eq!(fs::read(p.source.join(".git/index")).unwrap(), source_index);
    // Resuming the same task creates neither a branch nor another worktree.
    let list = p.git(&["worktree", "list", "--porcelain"]);
    p.reopen();
    assert_eq!(
        p.store.recover_git_workspace(task.id).unwrap().directory,
        task.workspace
    );
    assert_eq!(p.git(&["worktree", "list", "--porcelain"]), list);
    assert!(p.git(&["for-each-ref", "refs/app/"]).is_empty());
}

#[test]
fn diff_keeps_binary_modes_literal_paths_and_staged_ignored_files() {
    let mut p = Project::new();
    fs::write(p.source.join(".gitignore"), "ignored*\n").unwrap();
    p.git(&["add", "."]);
    p.git(&["commit", "--quiet", "-m", "ignore"]);
    let task = p.create();
    fs::set_permissions(
        task.workspace.join("tracked.txt"),
        fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    fs::write(task.workspace.join("literal[1]\nfile"), [0, 255, 1]).unwrap();
    fs::write(task.workspace.join("ignored-staged"), "staged\n").unwrap();
    fs::write(task.workspace.join("ignored-untracked"), "omit\n").unwrap();
    p.source = task.workspace.clone();
    p.git(&["add", "-f", "ignored-staged"]);
    let index = fs::read(p.worktree(task.id).git_directory.join("index")).unwrap();
    let diff = p.store.git_diff(task.id).unwrap();
    let patch = String::from_utf8_lossy(&diff.patch);
    assert!(patch.contains("GIT binary patch") && patch.contains("literal[1]"));
    assert!(patch.contains("old mode 100644") && patch.contains("new mode 100755"));
    assert!(patch.contains("ignored-staged") && !patch.contains("ignored-untracked"));
    assert_eq!(
        fs::read(p.worktree(task.id).git_directory.join("index")).unwrap(),
        index
    );
}

#[test]
fn starting_files_remain_verified_after_committed_index_removal() {
    for removal in ["none", "staged", "committed"] {
        let mut p = Project::new();
        fs::write(p.source.join(".gitignore"), "tracked.txt\ncache/\n").unwrap();
        p.git(&["add", ".gitignore"]);
        p.git(&["commit", "-qm", "ignore generated files"]);
        let task = p.create();
        p.source = task.workspace.clone();
        if removal != "none" {
            p.git(&["rm", "--cached", "tracked.txt"]);
            if removal == "committed" {
                p.git(&["commit", "-qm", "stop tracking source"]);
            }
        }
        let checked = p
            .store
            .reconcile_workspace(task.id, Progress::default())
            .unwrap();
        let current = await_check(&p.store, task.id, &checked);
        let verified = p.store.record_verification(task.id, current).unwrap();
        let before = p.store.git_diff(task.id).unwrap();
        fs::create_dir(task.workspace.join("cache")).unwrap();
        fs::write(task.workspace.join("cache/output"), "generated").unwrap();
        assert_eq!(
            p.store.git_diff(task.id).unwrap().workspace_revision,
            before.workspace_revision
        );
        fs::write(task.workspace.join("tracked.txt"), "broken\n").unwrap();
        let after = p.store.git_diff(task.id).unwrap();
        assert_ne!(
            after.workspace_revision, before.workspace_revision,
            "{removal}"
        );
        assert_ne!(after.patch, before.patch, "{removal}");
        p.reopen();
        assert!(
            p.store.complete_task(task.id, verified).is_err(),
            "{removal}"
        );
        let stale = await_check(&p.store, task.id, &checked);
        assert!(p.store.record_verification(task.id, stale).is_err());
        assert!(try_admit(&mut p.store, task.id).is_err());
        fs::write(task.workspace.join("tracked.txt"), "base\n").unwrap();
        p.store.complete_task(task.id, verified).unwrap();
    }
}

fn expire_trash(store: &Store, task_id: i64) {
    store
        .db
        .execute(
            "UPDATE task_trash SET expires_ms=0 WHERE task_id=?1",
            [task_id],
        )
        .unwrap();
}

/// A source project that ignores its local files and names one for worktrees.
fn project_with_local_files() -> Project {
    let p = Project::new();
    fs::write(
        p.source.join(".gitignore"),
        ".env\n.env.*\nnode_modules/\n*.log\nlocal.db\n",
    )
    .unwrap();
    fs::write(p.source.join(".worktreeinclude"), "local.db\n").unwrap();
    p.git(&["add", "."]);
    p.git(&["commit", "--quiet", "-m", "ignore local files"]);
    fs::write(p.source.join(".env"), "TOKEN=source\n").unwrap();
    fs::write(p.source.join("local.db"), "source rows\n").unwrap();
    p
}

#[test]
fn retirement_removes_a_checkout_whose_ignored_files_can_be_made_again() -> Result<()> {
    let mut p = project_with_local_files();
    let task = p.create();
    assert_eq!(
        fs::read_to_string(task.workspace.join(".env"))?,
        "TOKEN=source\n"
    );
    // Installed dependencies and build output do not keep the checkout, even
    // when a dependency ships its own environment file.
    fs::create_dir_all(task.workspace.join("node_modules/package"))?;
    fs::write(
        task.workspace.join("node_modules/package/.env.example"),
        "A=1\n",
    )?;
    fs::write(task.workspace.join("build.log"), "output\n")?;
    assert!(p.store.retire_git_workspace(task.id)?);
    assert!(!task.workspace.exists());
    // Recreating it copies the source's local files again.
    p.store.continue_git_workspace(task.id)?;
    assert_eq!(
        fs::read_to_string(task.workspace.join(".env"))?,
        "TOKEN=source\n"
    );
    assert_eq!(
        fs::read_to_string(task.workspace.join("local.db"))?,
        "source rows\n"
    );
    Ok(())
}

#[test]
fn retirement_ignores_a_source_file_that_changed_after_it_was_copied() -> Result<()> {
    let mut p = project_with_local_files();
    let task = p.create();
    // The user rotates a secret and the app writes its database in the
    // source project. The worktree's copies were not touched.
    fs::write(p.source.join(".env"), "TOKEN=rotated\n")?;
    fs::write(p.source.join("local.db"), "many more source rows\n")?;
    assert!(p.store.retire_git_workspace(task.id)?);
    // The same holds for the copies a restore brings in.
    p.store.continue_git_workspace(task.id)?;
    fs::write(p.source.join(".env"), "TOKEN=rotated again\n")?;
    assert!(p.store.retire_git_workspace(task.id)?);
    Ok(())
}

#[test]
fn retirement_keeps_a_checkout_whose_local_files_exist_nowhere_else() -> Result<()> {
    for (name, text) in [
        (".env", "TOKEN=task\n"),
        (".env.local", "ONLY=here\n"),
        ("local.db", "task rows\n"),
    ] {
        let mut p = project_with_local_files();
        let task = p.create();
        fs::write(task.workspace.join(name), text)?;
        assert!(!p.store.retire_git_workspace(task.id)?, "{name}");
        assert_eq!(fs::read_to_string(task.workspace.join(name))?, text);
        if name != ".env" {
            continue;
        }
        // Neither Trash nor permanent deletion removes the file.
        p.store.trash_task(task.id)?;
        assert!(!p.store.retire_git_workspace(task.id)?, "{name}");
        expire_trash(&p.store, task.id);
        assert!(p.store.purge_expired_tasks()?.is_empty());
        assert_eq!(fs::read_to_string(task.workspace.join(name))?, text);
        assert!(p.store.trashed_tasks(None, 50)?.is_empty());
    }
    Ok(())
}

#[test]
fn retirement_keeps_a_checkout_that_left_its_task_branch() -> Result<()> {
    for state in [
        "detached",
        "stopped rebase",
        "branch without a commit",
        "another branch",
    ] {
        let mut p = Project::new();
        let task = p.create();
        let workspace = task.workspace.to_str().unwrap();
        let head = |p: &Project| p.try_git(&["-C", workspace, "rev-parse", "HEAD"]).stdout;
        let commit = |p: &Project| {
            p.git(&[
                "-C",
                workspace,
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "work",
            ]);
        };
        match state {
            "detached" => {
                p.git(&["-C", workspace, "checkout", "-q", "--detach"]);
                commit(&p);
            }
            "stopped rebase" => {
                commit(&p);
                // The command fails after the first replayed commit, which leaves
                // the rebase stopped with a clean detached checkout.
                let rebase = ["-C", workspace, "rebase", "-q", "--exec", "false", "HEAD~1"];
                assert!(!p.try_git(&rebase).status.success());
            }
            "another branch" => {
                // The record keeps naming the task branch, which is the one
                // the task may push, so a restore could not return here.
                p.git(&["-C", workspace, "switch", "-q", "-c", "made-by-a-role"]);
                commit(&p);
            }
            _ => {
                // Git cannot name a commit for HEAD here, and the index
                // still holds the files of the branch that was left.
                p.git(&["-C", workspace, "checkout", "-q", "--orphan", "empty"]);
            }
        }
        let kept = head(&p);
        let branch = p.worktree(task.id).branch;
        assert!(!p.store.retire_git_workspace(task.id)?, "{state}");
        assert_eq!(p.worktree(task.id).branch, branch);
        purge_keeps_the_folder(&mut p, &task);
        assert_eq!(head(&p), kept, "{state}");
    }
    Ok(())
}

/// Permanent deletion leaves the checkout and still removes the records.
fn purge_keeps_the_folder(p: &mut Project, task: &Task) {
    p.store.trash_task(task.id).unwrap();
    expire_trash(&p.store, task.id);
    let purge = p.store.purge_expired_tasks_while(&[], || true).unwrap();
    assert!(purge.errors.is_empty(), "{:?}", purge.errors);
    assert_eq!(purge.kept_worktrees, std::slice::from_ref(&task.workspace));
    assert!(p.store.trashed_tasks(None, 50).unwrap().is_empty());
    assert!(task.workspace.join(".git").exists());
}

#[test]
fn retirement_keeps_a_checkout_whose_local_files_cannot_be_checked() -> Result<()> {
    let mut p = project_with_local_files();
    let task = p.create();
    // The list of local files is a link now, which is never read through.
    fs::remove_file(p.source.join(".worktreeinclude"))?;
    std::os::unix::fs::symlink("elsewhere", p.source.join(".worktreeinclude"))?;
    assert!(!p.store.retire_git_workspace(task.id)?);
    // The reason stays in the task's record.
    let reasons: i64 = p.store.db.query_row(
        "SELECT count(*) FROM events WHERE task_id=?1 AND kind='git_workspace_kept'",
        [task.id],
        |row| row.get(0),
    )?;
    assert_eq!(reasons, 1);
    purge_keeps_the_folder(&mut p, &task);
    assert!(task.workspace.join(".env").exists());
    Ok(())
}

#[test]
fn permanent_deletion_finishes_after_the_source_repository_is_gone() -> Result<()> {
    for (gone, retired) in [
        ("moved", false),
        ("moved", true),
        ("deleted", false),
        ("replaced", true),
    ] {
        let mut p = Project::new();
        let task = p.create();
        if retired {
            assert!(p.store.retire_git_workspace(task.id)?);
        }
        p.store.trash_task(task.id)?;
        expire_trash(&p.store, task.id);
        match gone {
            "deleted" => fs::remove_dir_all(&p.source)?,
            _ => fs::rename(&p.source, p.root.path().join("moved"))?,
        }
        if gone == "replaced" {
            fs::create_dir(&p.source)?;
            p.git(&["init", "--quiet"]);
        }
        let purge = p.store.purge_expired_tasks_while(&[], || true)?;
        assert_eq!(purge.errors, Vec::<String>::new(), "{gone}");
        if retired {
            assert!(purge.kept_worktrees.is_empty());
        } else {
            assert_eq!(purge.kept_worktrees, std::slice::from_ref(&task.workspace));
        }
        assert!(p.store.trashed_tasks(None, 50)?.is_empty());
        // A checkout that can no longer be checked for changes stays.
        assert_eq!(task.workspace.join("tracked.txt").exists(), !retired);
    }
    Ok(())
}

#[test]
fn permanent_deletion_unlocks_the_registration_of_a_checkout_it_leaves() -> Result<()> {
    let mut p = Project::new();
    let task = p.create();
    fs::write(task.workspace.join("tracked.txt"), "uncommitted\n")?;
    let locked = |p: &Project| {
        String::from_utf8_lossy(&p.git(&["worktree", "list", "--porcelain"])).contains("\nlocked")
    };
    assert!(locked(&p));
    p.store.trash_task(task.id)?;
    expire_trash(&p.store, task.id);
    assert!(p.store.purge_expired_tasks()?.is_empty());
    assert!(p.store.trashed_tasks(None, 50)?.is_empty());
    assert!(!locked(&p));
    assert_eq!(
        fs::read_to_string(task.workspace.join("tracked.txt"))?,
        "uncommitted\n"
    );
    Ok(())
}

#[test]
fn trash_retains_nested_git_used_by_managed_and_external_worktrees() {
    let mut p = Project::new();
    let parent = p.create();
    p.source = parent.workspace.join("nested");
    fs::create_dir(&p.source).unwrap();
    p.git(&["init", "-q"]);
    fs::write(p.source.join("nested.txt"), "retained history").unwrap();
    p.git(&["add", "."]);
    p.git(&["commit", "-qm", "nested history"]);
    let child = p.store.create_git_task("nested task", &p.source).unwrap();
    let child_branch = p.worktree(child.id).branch;
    let external = p.root.path().join("external");
    p.git(&[
        "worktree",
        "add",
        "-q",
        "-b",
        "external",
        external.to_str().unwrap(),
    ]);
    p.store.trash_task(parent.id).unwrap();
    for source in [&parent.workspace, &p.source] {
        let error = p
            .store
            .create_git_task("retired source", source)
            .unwrap_err();
        assert!(error
            .to_string()
            .contains("workspace belongs to a trashed task"));
    }
    expire_trash(&p.store, parent.id);
    let errors = p.store.purge_expired_tasks().unwrap();
    assert!(errors
        .iter()
        .any(|e| e.contains("another task's Git repository")));
    p.store.recover_git_workspace(child.id).unwrap();
    p.git(&["-C", external.to_str().unwrap(), "status", "--porcelain"]);

    // The child's retained branch and external checkout still need the common
    // repository after the child itself has expired and left the database.
    p.store.trash_task(child.id).unwrap();
    expire_trash(&p.store, child.id);
    p.store.purge_expired_tasks().unwrap();
    assert!(!child.workspace.exists());
    let errors = p.store.purge_expired_tasks().unwrap();
    assert!(errors.iter().any(|e| e.contains("separate Git repository")));
    assert!(parent.workspace.exists());
    p.git(&["rev-parse", "--verify", &child_branch]);
    p.git(&["-C", external.to_str().unwrap(), "status", "--porcelain"]);
}

#[test]
fn trash_retains_nested_git_pointer_and_bare_repository() {
    for bare in [false, true] {
        let mut p = Project::new();
        let task = p.create();
        let nested = task.workspace.join("nested");
        if bare {
            p.git(&["clone", "-q", "--bare", ".", nested.to_str().unwrap()]);
        } else {
            p.git(&["worktree", "add", "-q", nested.to_str().unwrap()]);
            assert!(nested.join(".git").is_file());
        }
        p.store.trash_task(task.id).unwrap();
        expire_trash(&p.store, task.id);
        let errors = p.store.purge_expired_tasks().unwrap();
        assert!(errors.iter().any(|e| e.contains("separate Git repository")));
        p.git(&[
            "-C",
            nested.to_str().unwrap(),
            "rev-parse",
            "--verify",
            "HEAD",
        ]);
    }
}

#[test]
fn trash_keeps_an_uncommitted_link_without_following_it() {
    let mut p = Project::new();
    let task = p.create();
    std::os::unix::fs::symlink(&p.source, task.workspace.join("external")).unwrap();
    p.store.trash_task(task.id).unwrap();
    expire_trash(&p.store, task.id);
    assert!(p.store.purge_expired_tasks().unwrap().is_empty());
    assert!(task.workspace.join("external").is_symlink());
    p.git(&["rev-parse", "--verify", "HEAD"]);
}

#[test]
fn trash_resumes_partial_checkout_removal_only_for_original_directory() {
    for replaced in [false, true] {
        let mut p = Project::new();
        let task = p.create();
        let admin = p.worktree(task.id).git_directory;
        p.store.trash_task(task.id).unwrap();
        expire_trash(&p.store, task.id);
        p.store
            .db
            .execute(
                "UPDATE task_trash SET purging=1 WHERE task_id=?1",
                [task.id],
            )
            .unwrap();
        // Simulate interruption after Git unlinked .git but before the other
        // checkout files and registration were removed.
        fs::remove_file(task.workspace.join(".git")).unwrap();
        if replaced {
            fs::rename(&task.workspace, task.workspace.with_extension("saved")).unwrap();
            fs::create_dir(&task.workspace).unwrap();
            fs::write(task.workspace.join("user.txt"), "preserve replacement").unwrap();
        }
        let errors = p.store.purge_expired_tasks().unwrap();
        if replaced {
            assert!(!errors.is_empty());
            assert!(task.workspace.join("user.txt").exists());
            assert!(admin.exists());
        } else {
            assert!(errors.is_empty(), "{errors:?}");
            assert!(task.workspace.join("tracked.txt").exists());
            assert!(admin.exists());
            assert!(p.store.trashed_tasks(None, 50).unwrap().is_empty());
        }
        p.git(&["rev-parse", "--verify", "HEAD"]);
    }
}

#[test]
fn trash_retains_original_directory_converted_to_shared_bare_repository() {
    let mut p = Project::new();
    let task = p.create();
    let original = crate::git_workspace::workspace::identity(&task.workspace).unwrap();
    p.store.trash_task(task.id).unwrap();
    expire_trash(&p.store, task.id);
    fs::remove_file(task.workspace.join(".git")).unwrap();
    let bare = task.workspace.to_str().unwrap();
    p.git(&["init", "-q", "--bare", "--initial-branch=main", bare]);
    p.git(&[
        "--git-dir",
        bare,
        "fetch",
        "-q",
        p.source.to_str().unwrap(),
        "HEAD:refs/heads/main",
    ]);
    let external = p.root.path().join("external-bare-checkout");
    p.git(&[
        "--git-dir",
        bare,
        "worktree",
        "add",
        "-q",
        external.to_str().unwrap(),
        "main",
    ]);
    assert_eq!(
        crate::git_workspace::workspace::identity(&task.workspace).unwrap(),
        original
    );
    let errors = p.store.purge_expired_tasks().unwrap();
    assert!(errors.iter().any(|e| e.contains("separate Git repository")));
    p.git(&[
        "-C",
        external.to_str().unwrap(),
        "rev-parse",
        "--verify",
        "HEAD",
    ]);
    assert!(task.workspace.join("objects").exists());
    assert_eq!(p.store.trashed_tasks(None, 50).unwrap().len(), 1);
}

#[test]
fn ad_hoc_roles_pin_a_managed_worktree_without_creating_a_saved_team() {
    let mut p = Project::new();
    let teams = p.store.saved_crews().unwrap();
    let role = p
        .store
        .roles()
        .unwrap()
        .into_iter()
        .find(|r| r.definition.name == "Lead")
        .unwrap();
    let model = ModelId {
        provider: "fixture".into(),
        account: "fixture".into(),
        product: "subscription".into(),
        model: "role-model".into(),
    };
    let catalog = [ModelCapabilities {
        default_effort: None,
        speeds: Default::default(),
        unavailable_speeds: Default::default(),
        unavailable_efforts: Vec::new(),
        model: model.clone(),
        effort: EffortSupport::ModelDefined,
    }];
    let mut definition = role.definition.clone();
    definition.model = Some(model);
    definition.effort = Some(crate::Effort::ModelDefined);
    let role = p
        .store
        .update_role(role.reference, definition, &catalog)
        .unwrap();
    let task = p
        .store
        .create_git_task_with_roles(
            "one role",
            &p.source,
            "HEAD",
            &[role.reference],
            Some(role.reference.id),
        )
        .unwrap();
    let config = p.store.crew_revision(task.crew.unwrap()).unwrap();
    assert_eq!(config.config.composition, CompositionKind::AdHoc);
    assert_eq!(config.config.roles[0].definition, Some(role.reference));
    assert_eq!(p.store.saved_crews().unwrap(), teams);
    assert_eq!(
        fs::read_to_string(task.workspace.join("tracked.txt")).unwrap(),
        "base\n"
    );
    assert!(p
        .store
        .git_workspace(task.id)
        .unwrap()
        .unwrap()
        .worktree
        .is_some());
    let mut definition = role.definition;
    definition.instructions = "New definition".into();
    p.store
        .update_role(role.reference, definition, &[])
        .unwrap();
    assert_eq!(p.store.crew_revision(task.crew.unwrap()).unwrap(), config);
}

#[test]
fn unresolved_effort_rejects_git_task_without_leaving_a_workspace() {
    let mut p = Project::new();
    let crew = p.store.default_crew().unwrap();
    let mut config = crew.config;
    config.roles[0].effort_requires_selection = true;
    // Simulate an immutable legacy snapshot that still requires effort selection.
    p.store
        .db
        .execute(
            "UPDATE team_revisions SET data=?3 WHERE team_id=?1 AND revision=?2",
            rusqlite::params![
                crew.reference.id,
                crew.reference.revision,
                serde_json::to_string(&config).unwrap()
            ],
        )
        .unwrap();
    let branches = p.git(&["branch", "--list"]);
    let error = p
        .store
        .create_git_task_with_saved_crew(
            "blocked effort",
            &p.source,
            "HEAD",
            Some(crew.reference.id),
        )
        .unwrap_err();
    assert!(error.to_string().contains("supported effort"));
    assert_eq!(
        p.store
            .db
            .query_row("SELECT count(*) FROM tasks", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        0
    );
    assert_eq!(
        fs::read_dir(p.store.path.with_extension("workspaces"))
            .unwrap()
            .count(),
        0
    );
    assert_eq!(p.git(&["branch", "--list"]), branches);
}

#[test]
fn screen_common_diff_preserves_raw_paths_counts_types_modes_and_old_location_gaps() {
    use std::os::unix::ffi::OsStringExt;
    let mut p = Project::new();
    fs::write(p.source.join("mode"), "mode\n").unwrap();
    fs::write(p.source.join("type"), "plain\n").unwrap();
    fs::write(p.source.join("delete"), "gone\n").unwrap();
    fs::write(p.source.join("binary-mode"), b"\0unchanged").unwrap();
    p.git(&["add", "."]);
    p.git(&["commit", "-qm", "more files"]);
    let task = p.create();
    let location = p.store.workspace_location(task.id).unwrap();
    assert_eq!(location.mode, WorkspaceKind::GitWorktree);
    assert_eq!(location.base_branch.as_deref(), Some("main"));
    let raw = b"odd\t\nfile.txt".to_vec();
    fs::write(
        task.workspace.join(OsString::from_vec(raw.clone())),
        "new\nsecond\n",
    )
    .unwrap();
    fs::write(task.workspace.join("tracked.txt"), "changed\nextra\n").unwrap();
    fs::write(task.workspace.join("binary"), b"\0binary").unwrap();
    fs::set_permissions(
        task.workspace.join("mode"),
        fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    fs::remove_file(task.workspace.join("type")).unwrap();
    std::os::unix::fs::symlink("tracked.txt", task.workspace.join("type")).unwrap();
    fs::remove_file(task.workspace.join("delete")).unwrap();
    fs::set_permissions(
        task.workspace.join("binary-mode"),
        fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    p.git(&["config", "color.ui", "always"]);
    let diff = p.store.workspace_changes(task.id).unwrap();
    assert!(diff.baseline_available);
    assert!(diff.latest_edit_ms.is_some());
    assert_eq!(
        p.store.result_checks(task.id).unwrap().latest_edit_ms,
        diff.latest_edit_ms
    );
    let file = |name: &[u8]| diff.files.iter().find(|f| f.path == name).unwrap();
    assert_eq!(
        (file(&raw).additions, file(&raw).deletions),
        (Some(2), Some(0))
    );
    assert_eq!(file(b"tracked.txt").status, FileChangeStatus::Modified);
    assert_eq!(
        (
            file(b"tracked.txt").additions,
            file(b"tracked.txt").deletions
        ),
        (Some(2), Some(1))
    );
    assert!(file(b"tracked.txt")
        .patch
        .as_ref()
        .unwrap()
        .contains("+changed"));
    assert_eq!(file(b"delete").status, FileChangeStatus::Deleted);
    assert_eq!(file(b"binary-mode").status, FileChangeStatus::ModeChanged);
    assert_eq!(file(b"mode").status, FileChangeStatus::ModeChanged);
    assert_eq!(file(b"type").status, FileChangeStatus::TypeChanged);
    assert!(file(b"binary").additions.is_none() && file(b"binary").patch.is_none());
    let versions = file(b"binary").versions.as_ref().unwrap();
    fs::write(task.workspace.join("binary"), b"\0another version").unwrap();
    let changed = p.store.workspace_changes(task.id).unwrap();
    let binary = changed.files.iter().find(|f| f.path == b"binary").unwrap();
    assert_ne!(binary.versions.as_ref().unwrap(), versions);
    assert_eq!(p.git(&["status", "--porcelain"]), b"");
    // Removing only a display field reproduces a pre-change saved workspace.
    p.store
        .db
        .execute(
            "UPDATE git_workspaces SET data=json_remove(data,'$.base_branch') WHERE task_id=?1",
            [task.id],
        )
        .unwrap();
    assert!(p
        .store
        .workspace_location(task.id)
        .unwrap()
        .base_branch
        .is_none());
}

#[test]
fn screen_truncated_patch_never_attaches_partial_or_binary_contents_to_another_file() {
    let mut files = vec![
        FileChange {
            path: b"one".to_vec(),
            display_path: "one".into(),
            status: FileChangeStatus::Modified,
            additions: Some(1),
            deletions: Some(1),
            patch: None,
            patch_omitted: true,
            versions: None,
        };
        3
    ];
    files[1].additions = None;
    let patch=b"diff --git a/one b/one\n@@ -1 +1 @@\n-old\n+new\ndiff --git a/two b/two\nGIT binary patch\nopaque\ndiff --git a/three b/three\n@@ -1 +1 @@\n-par";
    crate::git_workspace::diff::attach_patches(&mut files, patch, true);
    assert!(files[0].patch.as_ref().unwrap().ends_with("+new\n"));
    assert!(files[1].patch.is_none() && files[2].patch.is_none());
}

#[test]
fn explicit_checkout_retry_preserves_partial_files_and_rejects_old_tickets() {
    let mut p = Project::new();
    let task = p.create();
    let mut value = p.store.git_workspace(task.id).unwrap().unwrap();
    value.phase = GitWorkspacePhase::Preparing;
    super::workspace::save(&p.store.db, &value).unwrap();
    p.store
        .db
        .execute(
            "UPDATE tasks SET state='\"Blocked\"' WHERE id=?1",
            [task.id],
        )
        .unwrap();
    fs::write(task.workspace.join("tracked.txt"), "partial user edit\n").unwrap();
    fs::write(task.workspace.join("keep-me"), "retained\n").unwrap();
    let before = workspace::workspace_revision(&task.workspace).unwrap();
    let info = p.store.workspace_retry_info(task.id).unwrap();
    let retry = info.retry.unwrap();
    assert_eq!(retry.preserved_path.as_ref(), Some(&task.workspace));
    assert!(p.store.recover_git_workspace(task.id).is_err());
    assert_eq!(
        workspace::workspace_revision(&task.workspace).unwrap(),
        before
    );
    let control = GitCreationControl::new(|| {});
    let next = p
        .store
        .retry_git_workspace(task.id, &retry.token, &control)
        .unwrap();
    assert_eq!(next.id, task.id);
    assert_ne!(next.workspace, task.workspace);
    assert_eq!(
        fs::read_to_string(next.workspace.join("tracked.txt")).unwrap(),
        "base\n"
    );
    assert_eq!(
        workspace::workspace_revision(&task.workspace).unwrap(),
        before
    );
    assert!(task.workspace.join(".git").exists());
    assert_eq!(
        p.store
            .workspace_retry_info(task.id)
            .unwrap()
            .preserved_paths,
        [task.workspace]
    );
    assert!(p
        .store
        .retry_git_workspace(task.id, &retry.token, &control)
        .is_err());
}

#[test]
fn restoration_retry_keeps_task_commits_and_the_original_diff_baseline() -> Result<()> {
    let mut p = Project::new();
    let task = p.create();
    let baseline = p.store.git_workspace(task.id)?.unwrap().source_head;
    fs::write(task.workspace.join("tracked.txt"), "task commit\n")?;
    for args in [
        vec!["add", "."],
        vec![
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.test",
            "commit",
            "-qm",
            "task change",
        ],
    ] {
        assert!(Command::new("/usr/bin/git")
            .current_dir(&task.workspace)
            .args(args)
            .status()?
            .success());
    }
    let commit = String::from_utf8(
        Command::new("/usr/bin/git")
            .current_dir(&task.workspace)
            .args(["rev-parse", "HEAD"])
            .output()?
            .stdout,
    )?
    .trim()
    .to_owned();
    // Ownership is sealed before restoration starts checkout. The partial
    // checkout can contain user edits that are unrelated to that commit.
    let mut value = p.store.git_workspace(task.id)?.unwrap();
    let old_branch = value.worktree.as_ref().unwrap().branch.clone();
    value.phase = GitWorkspacePhase::Restoring;
    value.checkout_commit = Some(commit.clone());
    super::workspace::save(&p.store.db, &value)?;
    fs::write(
        task.workspace.join("tracked.txt"),
        "partial restoration edit\n",
    )?;
    let retry = p.store.workspace_retry_info(task.id)?.retry.unwrap();
    assert_eq!(retry.checkout_commit, commit);
    let next =
        p.store
            .retry_git_workspace(task.id, &retry.token, &GitCreationControl::new(|| {}))?;
    assert_eq!(
        fs::read_to_string(next.workspace.join("tracked.txt"))?,
        "task commit\n"
    );
    assert_eq!(
        fs::read_to_string(task.workspace.join("tracked.txt"))?,
        "partial restoration edit\n"
    );
    let value = p.store.git_workspace(task.id)?.unwrap();
    assert_eq!(value.source_head, baseline);
    assert_ne!(value.worktree.unwrap().branch, old_branch);
    assert!(p
        .store
        .git_diff(task.id)?
        .patch
        .windows(b"+task commit".len())
        .any(|v| v == b"+task commit"));
    Ok(())
}

/// A retired task with one commit on its branch.
fn retired_with_task_commit() -> Result<(Project, Task, String)> {
    let mut p = Project::new();
    let task = p.create();
    let workspace = task.workspace.to_str().unwrap();
    fs::write(task.workspace.join("tracked.txt"), "task commit\n")?;
    p.git(&["-C", workspace, "commit", "-qam", "task change"]);
    let branch = p.worktree(task.id).branch;
    assert!(p.store.retire_git_workspace(task.id)?);
    Ok((p, task, branch))
}

#[test]
fn a_refused_restore_leaves_the_task_retired_and_able_to_try_again() -> Result<()> {
    let (mut p, task, branch) = retired_with_task_commit()?;
    // The user checks the task branch out in their own project, so Git
    // refuses a second checkout of it.
    p.git(&["checkout", "-q", &branch]);
    for _ in 0..2 {
        let error = p.store.continue_git_workspace(task.id).unwrap_err();
        assert!(format!("{error:#}").contains("already used by worktree"));
        let value = p.store.git_workspace(task.id)?.unwrap();
        assert!(value.retired && value.phase == GitWorkspacePhase::Ready);
        assert!(!task.workspace.exists());
    }
    p.git(&["checkout", "-q", "main"]);
    p.store.continue_git_workspace(task.id)?;
    assert_eq!(
        fs::read_to_string(task.workspace.join("tracked.txt"))?,
        "task commit\n"
    );
    Ok(())
}

#[test]
fn restoring_recreates_a_deleted_task_branch_at_its_last_commit() -> Result<()> {
    let (mut p, task, branch) = retired_with_task_commit()?;
    let commit = p.git(&["rev-parse", &branch]);
    p.git(&["branch", "-q", "-D", &branch]);
    p.store.continue_git_workspace(task.id)?;
    assert_eq!(p.git(&["rev-parse", &branch]), commit);
    assert_eq!(
        fs::read_to_string(task.workspace.join("tracked.txt"))?,
        "task commit\n"
    );
    assert!(p
        .store
        .git_diff(task.id)?
        .patch
        .windows(b"+task commit".len())
        .any(|v| v == b"+task commit"));
    Ok(())
}

#[test]
fn a_restore_left_unfinished_by_an_earlier_version_recovers() -> Result<()> {
    // An earlier version saved the phase and made the folder before Git
    // refused. Nothing was registered, so the task simply continues.
    let (mut p, task, _) = retired_with_task_commit()?;
    let mut value = p.store.git_workspace(task.id)?.unwrap();
    value.phase = GitWorkspacePhase::Restoring;
    super::workspace::save(&p.store.db, &value)?;
    fs::create_dir(&task.workspace)?;
    p.store.continue_git_workspace(task.id)?;
    assert_eq!(
        fs::read_to_string(task.workspace.join("tracked.txt"))?,
        "task commit\n"
    );

    // A folder with files in it is kept, and the explicit retry starts a
    // new checkout from the branch.
    let (mut p, task, branch) = retired_with_task_commit()?;
    let mut value = p.store.git_workspace(task.id)?.unwrap();
    value.phase = GitWorkspacePhase::Restoring;
    super::workspace::save(&p.store.db, &value)?;
    fs::create_dir(&task.workspace)?;
    fs::write(task.workspace.join("partial"), "keep")?;
    assert!(p.store.continue_git_workspace(task.id).is_err());
    let retry = p.store.workspace_retry_info(task.id)?.retry.unwrap();
    assert_eq!(retry.preserved_path.as_ref(), Some(&task.workspace));
    assert_eq!(
        retry.checkout_commit.as_bytes(),
        p.git(&["rev-parse", &branch]).trim_ascii_end()
    );
    let next =
        p.store
            .retry_git_workspace(task.id, &retry.token, &GitCreationControl::new(|| {}))?;
    assert_eq!(
        fs::read_to_string(next.workspace.join("tracked.txt"))?,
        "task commit\n"
    );
    assert_eq!(fs::read_to_string(task.workspace.join("partial"))?, "keep");
    Ok(())
}

#[test]
fn a_restore_git_registered_waits_for_a_retry_after_its_folder_is_deleted() -> Result<()> {
    let (mut p, task, branch) = retired_with_task_commit()?;
    // The host stopped after Git registered the worktree and before the
    // record was sealed.
    let folder = task.workspace.to_str().unwrap();
    p.git(&[
        "worktree",
        "add",
        "-q",
        "--no-checkout",
        "--lock",
        folder,
        &branch,
    ]);
    let mut value = p.store.git_workspace(task.id)?.unwrap();
    value.phase = GitWorkspacePhase::Restoring;
    super::workspace::save(&p.store.db, &value)?;
    assert!(p.store.continue_git_workspace(task.id).is_err());
    // The user deletes the folder the error named. Git still holds its
    // locked registration, so restoring in place would fail every time.
    fs::remove_dir_all(&task.workspace)?;
    assert!(p.store.continue_git_workspace(task.id).is_err());
    assert_eq!(
        p.store.git_workspace(task.id)?.unwrap().phase,
        GitWorkspacePhase::Restoring
    );
    let retry = p.store.workspace_retry_info(task.id)?.retry.unwrap();
    let next =
        p.store
            .retry_git_workspace(task.id, &retry.token, &GitCreationControl::new(|| {}))?;
    assert_eq!(
        fs::read_to_string(next.workspace.join("tracked.txt"))?,
        "task commit\n"
    );
    Ok(())
}

#[test]
fn a_deleted_branch_is_recreated_only_from_the_commit_saved_at_retirement() -> Result<()> {
    // An earlier version retired this record. Its checkout commit is the
    // commit of an older restore, which later task commits moved past.
    let (mut p, task, branch) = retired_with_task_commit()?;
    let mut value = p.store.git_workspace(task.id)?.unwrap();
    value.checkout_commit = Some(value.source_head.clone());
    value.worktree.as_mut().unwrap().retired_commit = None;
    super::workspace::save(&p.store.db, &value)?;
    p.git(&["branch", "-q", "-D", &branch]);
    let error = p.store.continue_git_workspace(task.id).unwrap_err();
    assert!(format!("{error:#}").contains("was deleted"), "{error:#}");
    assert!(!p
        .try_git(&[
            "show-ref",
            "--verify",
            "--quiet",
            &format!("refs/heads/{branch}")
        ])
        .status
        .success());
    assert!(!task.workspace.exists());
    Ok(())
}

#[test]
fn checkout_retry_rejects_a_replaced_directory() -> Result<()> {
    let mut p = Project::new();
    let task = p.create();
    let mut value = p.store.git_workspace(task.id)?.unwrap();
    value.phase = GitWorkspacePhase::Preparing;
    super::workspace::save(&p.store.db, &value)?;
    let retry = p.store.workspace_retry_info(task.id)?.retry.unwrap();
    fs::rename(&task.workspace, task.workspace.with_extension("preserved"))?;
    fs::create_dir(&task.workspace)?;
    fs::write(task.workspace.join("keep"), "unrelated directory")?;
    assert!(p.store.workspace_retry_info(task.id).is_err());
    assert!(p
        .store
        .retry_git_workspace(task.id, &retry.token, &GitCreationControl::new(|| {}))
        .is_err());
    assert_eq!(
        fs::read_to_string(task.workspace.join("keep"))?,
        "unrelated directory"
    );
    Ok(())
}

#[test]
fn changes_during_an_owned_writer_are_pending_not_a_failed_diff() -> Result<()> {
    let mut p = Project::new();
    let task = p.create();
    let writer = try_admit(&mut p.store, task.id)?;
    fs::write(task.workspace.join("tracked.txt"), "writer edit\n")?;
    let busy = p.store.workspace_changes(task.id)?;
    assert!(busy.updating && busy.files.is_empty() && busy.baseline_available);
    // Display reads do not grant execution or clear the writer's lease.
    assert!(p.store.git_diff(task.id).is_err());
    finish_confirmed(&mut p.store, writer.id)?;
    let ready = p.store.workspace_changes(task.id)?;
    assert!(!ready.updating);
    assert!(ready.files.iter().any(|file| file.path == b"tracked.txt"));
    Ok(())
}

#[test]
fn changes_during_a_git_operation_are_pending_and_real_lock_errors_are_preserved() -> Result<()> {
    let mut p = Project::new();
    let task = p.create();
    fs::write(task.workspace.join("tracked.txt"), "pending edit\n")?;
    let lock_path = p.store.path.with_extension("git-lock");
    let lock = super::workspace::Lock::at(&lock_path)?;
    let busy = p.store.workspace_changes(task.id)?;
    assert!(busy.updating && busy.files.is_empty() && busy.baseline_available);
    assert!(p
        .store
        .git_diff(task.id)
        .unwrap_err()
        .is::<GitWorkspaceBusy>());
    drop(lock);
    let ready = p.store.workspace_changes(task.id)?;
    assert!(!ready.updating);
    assert!(ready.files.iter().any(|file| file.path == b"tracked.txt"));

    fs::remove_file(&lock_path)?;
    std::os::unix::fs::symlink(p.root.path(), &lock_path)?;
    let error = p.store.workspace_changes(task.id).unwrap_err();
    assert!(!error.is::<GitWorkspaceBusy>());
    Ok(())
}

#[test]
fn execution_waits_for_a_git_read_on_another_thread_but_not_for_another_process() -> Result<()> {
    let mut p = Project::new();
    let task = p.create();
    // A screen read of the new task's changes on the host thread.
    let reader = read_on_another_thread(&p.store, Duration::from_millis(300));
    let started = Instant::now();
    p.store
        .continue_git_workspace(task.id)?
        .context("The task keeps its worktree")?;
    assert!(started.elapsed() >= Duration::from_millis(200));
    reader.join().unwrap();
    // Reads never wait: the screen shows the changes as updating.
    let execution = Lock::acquire_waiting(&p.store)?;
    let busy = p.store.workspace_changes(task.id)?;
    assert!(busy.updating);
    drop(execution);
    let foreign = foreign_lock(&p.store);
    let started = Instant::now();
    assert!(p
        .store
        .continue_git_workspace(task.id)
        .unwrap_err()
        .is::<GitWorkspaceBusy>());
    assert!(started.elapsed() < Duration::from_secs(1));
    drop(foreign);
    p.store.continue_git_workspace(task.id)?;
    Ok(())
}

#[test]
fn checkouts_use_parallel_workers_unless_the_repository_chose_a_count() {
    let mut p = Project::new();
    let task = p.create();
    let lock = Lock::acquire(&p.store).unwrap();
    assert_eq!(
        super::workspace::parallel_checkout(&lock, &task.workspace),
        super::args(&["-c", "checkout.workers=4"])
    );
    super::metadata(
        &lock,
        &task.workspace,
        true,
        &["config", "checkout.workers", "1"],
    )
    .unwrap();
    assert!(super::workspace::parallel_checkout(&lock, &task.workspace).is_empty());
}

#[test]
fn a_worktree_git_link_replaced_by_a_fifo_never_blocks_git() {
    let mut p = Project::new();
    let task = p.create();
    let link = task.workspace.join(".git");
    fs::remove_file(&link).unwrap();
    let name = std::ffi::CString::new(link.as_os_str().as_encoded_bytes()).unwrap();
    // SAFETY: name is a live, NUL-terminated CString for this fixture path.
    assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
    let lock = Lock::acquire(&p.store).unwrap();
    // Reading the link used to wait for a writer that never comes.
    assert!(super::metadata(&lock, &task.workspace, true, &["rev-parse", "HEAD"]).is_err());
}

#[test]
fn a_task_restored_from_archive_during_cleanup_keeps_its_checkout() -> Result<()> {
    let mut p = Project::new();
    let task = p.create();
    p.store.set_task_archived(task.id, true)?;
    let (path, id) = (p.store.path.clone(), task.id);
    let refused = std::rc::Rc::new(std::cell::Cell::new(false));
    let seen = refused.clone();
    let _hook = CheckHook::install(move || {
        // The user restores the task from Archive and opens its terminal
        // while the archived checkout is being scanned for removal.
        let mut user = Store::open(&path).unwrap();
        user.set_task_archived(id, false).unwrap();
        let opened = crate::terminal::Terminal::spawn_shell(
            &mut user,
            id,
            80,
            24,
            Path::new("/bin/zsh"),
            &["-f", "-i"],
        );
        seen.set(opened.is_err_and(|e| e.is::<crate::store::WorkspaceBusy>()));
    });
    assert!(!p.store.retire_archived_git_workspace(task.id)?);
    assert!(refused.get(), "the terminal waits for the cleanup");
    assert!(task.workspace.is_dir());
    assert!(!p.store.git_workspace(task.id)?.unwrap().retired);
    crate::git_workspace::validate_managed(&p.store.db, &task.workspace)?;
    Ok(())
}
