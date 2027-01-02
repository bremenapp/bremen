//! Merge into main for a task in a repository without a remote: what the
//! card names, the merge into the local starting branch (checked out in the
//! user's folder or not), a stop when it moved on, and every stop leaving
//! both branches and the files as they were.
use super::creation::task_with_workflow;
use super::*;
use crate::{MergePlan, MergeStop, PullRequestTools};

struct Fixture {
    p: Project,
    task: Task,
}
impl Fixture {
    fn new() -> Self {
        let mut p = Project::new();
        let (task, _) = task_with_workflow(&mut p).unwrap();
        Self { p, task }
    }
    fn directory(&self) -> PathBuf {
        self.p
            .store
            .git_workspace(self.task.id)
            .unwrap()
            .unwrap()
            .directory
    }
    /// Git in the task's worktree, as a role runs it.
    fn role_git(&self, args: &[&str]) -> String {
        let directory = self.directory();
        let mut all = vec!["-C", directory.to_str().unwrap()];
        all.extend_from_slice(args);
        String::from_utf8_lossy(&self.p.git(&all)).trim().to_owned()
    }
    /// A role's commit of `path` in the worktree.
    fn role_commits(&self, path: &str, text: &str, message: &str) {
        fs::write(self.directory().join(path), text).unwrap();
        self.role_git(&["add", path]);
        self.role_git(&["commit", "--quiet", "-m", message]);
    }
    fn source_git(&self, args: &[&str]) -> String {
        String::from_utf8_lossy(&self.p.git(args)).trim().to_owned()
    }
    fn tools(&self) -> PullRequestTools {
        let env = [
            ("GIT_CONFIG_NOSYSTEM", "1"),
            ("GIT_CONFIG_GLOBAL", "/dev/null"),
            ("GIT_AUTHOR_NAME", "Fixture"),
            ("GIT_AUTHOR_EMAIL", "fixture@example.test"),
            ("GIT_COMMITTER_NAME", "Fixture"),
            ("GIT_COMMITTER_EMAIL", "fixture@example.test"),
        ];
        PullRequestTools {
            git: "/usr/bin/git".into(),
            path: "/usr/bin:/bin".into(),
            env: env.iter().map(|(k, v)| (k.into(), v.into())).collect(),
        }
    }
    fn plan(&self) -> Option<MergePlan> {
        self.p
            .store
            .merge_plan(self.task.id, &self.tools())
            .unwrap()
    }
    fn merge(&mut self, title: &str) -> crate::MergeOutcome {
        let plan = self.plan().expect("something to merge");
        let tools = self.tools();
        self.p
            .store
            .merge_into_base(self.task.id, &plan, title, &tools)
            .unwrap()
    }
    fn local_merge(&self) -> Option<crate::LocalMerge> {
        self.p
            .store
            .workflow(self.task.id)
            .unwrap()
            .unwrap()
            .local_merge
    }
}

#[test]
fn merge_into_main_brings_the_commits_and_uncommitted_files_and_removes_the_worktree() {
    let mut f = Fixture::new();
    f.role_commits("greeting.txt", "hello\n", "Add a greeting");
    fs::write(f.directory().join("notes.txt"), "draft\n").unwrap();
    let plan = f.plan().unwrap();
    // No remote, one commit, one file Bremen commits, main where the task started.
    assert_eq!(plan.remote, None);
    assert_eq!((plan.base.as_str(), plan.commits), ("main", 1));
    assert_eq!(plan.uncommitted, ["notes.txt"]);
    assert!(!plan.moved_on && !plan.kept, "{plan:?}");

    let outcome = f.merge("Greet the user");
    assert_eq!(outcome.stop, None, "{outcome:?}");
    // main is checked out in the user's folder: its files and log follow.
    assert_eq!(
        f.source_git(&["log", "--format=%s", "-3"]),
        "Greet the user\nAdd a greeting\nbase"
    );
    assert_eq!(
        fs::read_to_string(f.p.source.join("notes.txt")).unwrap(),
        "draft\n"
    );
    assert!(f.source_git(&["status", "--porcelain"]).is_empty());
    let merged = f.local_merge().unwrap();
    assert!(!merged.rebased, "{merged:?}");
    assert_eq!(merged.commit, f.source_git(&["rev-parse", "main"]));
    // The worktree is gone and nothing is left to ask about.
    assert!(!f.directory().exists());
    assert_eq!(f.plan(), None);
}

#[test]
fn a_moved_base_requires_a_branch_update_and_fresh_approval() {
    let mut f = Fixture::new();
    f.role_commits("greeting.txt", "hello\n", "Add a greeting");
    // main moves on in a folder where it is not checked out.
    f.source_git(&["switch", "--quiet", "-c", "elsewhere"]);
    fs::write(f.p.source.join("other.txt"), "other\n").unwrap();
    f.source_git(&["add", "other.txt"]);
    f.source_git(&["commit", "--quiet", "-m", "Other work"]);
    f.source_git(&["branch", "--force", "main", "elsewhere"]);
    let before = f.plan().unwrap();
    assert!(before.moved_on);
    assert_eq!(f.merge("Greet").stop, Some(MergeStop::MovedOn));
    assert_eq!(f.plan().unwrap(), before);
    f.role_git(&["rebase", "main"]);
    assert!(!f.plan().unwrap().moved_on);

    let outcome = f.merge("Greet");
    assert_eq!(outcome.stop, None, "{outcome:?}");
    assert_eq!(
        f.source_git(&["log", "--format=%s", "-3", "main"]),
        "Add a greeting\nOther work\nbase"
    );
    assert!(!f.local_merge().unwrap().rebased);
}

#[test]
fn a_moved_base_leaves_uncommitted_files_untouched() {
    let mut f = Fixture::new();
    f.role_commits("tracked.txt", "task\n", "Change tracked");
    fs::write(f.directory().join("notes.txt"), "draft\n").unwrap();
    fs::write(f.p.source.join("tracked.txt"), "main\n").unwrap();
    f.source_git(&["commit", "--quiet", "-am", "Change tracked on main"]);
    let before = f.plan().unwrap();
    let main = f.source_git(&["rev-parse", "main"]);

    let outcome = f.merge("Greet");
    assert_eq!(outcome.stop, Some(MergeStop::MovedOn), "{outcome:?}");
    assert!(outcome.files.is_empty());
    // Both branches and the uncommitted file are as the card showed them.
    assert_eq!(f.source_git(&["rev-parse", "main"]), main);
    let after = f.plan().unwrap();
    assert_eq!(
        (after.head, after.uncommitted),
        (before.head, before.uncommitted)
    );
    assert!(!f.role_git(&["status"]).contains("rebase"));
    assert!(f
        .role_git(&["status", "--porcelain"])
        .contains("?? notes.txt"));
    assert_eq!(f.local_merge(), None);
}

#[test]
fn the_plan_follows_the_tracking_ref_without_a_push_record() {
    let f = Fixture::new();
    f.source_git(&["remote", "add", "origin", "."]);
    f.role_commits("file", "one", "first");
    let plan = f.plan().unwrap();
    assert_eq!(plan.tracked_head, None);
    f.source_git(&[
        "update-ref",
        &format!("refs/remotes/origin/{}", plan.branch),
        &plan.head,
    ]);
    assert_eq!(f.plan().unwrap().tracked_head.as_ref(), Some(&plan.head));
    f.role_commits("file", "two", "second");
    let next = f.plan().unwrap();
    assert_ne!(next.tracked_head, Some(next.head));
}

#[test]
fn a_pushed_branch_is_not_rewritten_when_main_moved_on() {
    let mut f = Fixture::new();
    f.role_commits("greeting.txt", "hello\n", "Add a greeting");
    let branch = f.plan().unwrap().branch;
    let head = f.role_git(&["rev-parse", "HEAD"]);
    f.source_git(&[
        "update-ref",
        &format!("refs/remotes/backup/{branch}"),
        &head,
    ]);
    fs::write(f.p.source.join("other.txt"), "other\n").unwrap();
    f.source_git(&["add", "other.txt"]);
    f.source_git(&["commit", "--quiet", "-m", "Other work"]);

    let outcome = f.merge("Greet");
    assert_eq!(outcome.stop, Some(MergeStop::MovedOn), "{outcome:?}");
    assert_eq!(f.role_git(&["rev-parse", "HEAD"]), head);
}

#[test]
fn local_changes_in_main_stop_the_merge_only_where_it_changes_them() {
    let mut f = Fixture::new();
    f.role_commits("tracked.txt", "task\n", "Change tracked");
    fs::write(f.p.source.join("tracked.txt"), "mine\n").unwrap();
    let main = f.source_git(&["rev-parse", "main"]);
    let outcome = f.merge("Greet");
    assert_eq!(outcome.stop, Some(MergeStop::LocalChanges), "{outcome:?}");
    assert_eq!(outcome.files, ["tracked.txt"]);
    assert_eq!(f.source_git(&["rev-parse", "main"]), main);
    assert_eq!(
        fs::read_to_string(f.p.source.join("tracked.txt")).unwrap(),
        "mine\n"
    );

    // A change to a file the merge does not touch stays, and the merge goes.
    f.source_git(&["checkout", "--", "tracked.txt"]);
    fs::write(f.p.source.join("mine.txt"), "mine\n").unwrap();
    assert_eq!(f.merge("Greet").stop, None);
    assert_eq!(
        fs::read_to_string(f.p.source.join("tracked.txt")).unwrap(),
        "task\n"
    );
    assert!(f.p.source.join("mine.txt").exists());
}

#[test]
fn keep_the_branch_holds_until_the_branch_moves() {
    let mut f = Fixture::new();
    f.role_commits("greeting.txt", "hello\n", "Add a greeting");
    let head = f.plan().unwrap().head;
    f.p.store.keep_branch(f.task.id, &head).unwrap();
    assert!(f.plan().unwrap().kept);
    f.role_commits("more.txt", "more\n", "More");
    assert!(!f.plan().unwrap().kept);
}

#[test]
fn the_next_message_after_the_merge_continues_on_a_new_branch_from_main() {
    let mut f = Fixture::new();
    f.role_commits("greeting.txt", "hello\n", "Add a greeting");
    let old = f.plan().unwrap().branch;
    assert_eq!(f.merge("Greet").stop, None);
    let main = f.source_git(&["rev-parse", "main"]);

    let next =
        f.p.store
            .continue_git_workspace(f.task.id)
            .unwrap()
            .unwrap();
    assert_eq!(next.source_head, main);
    assert!(f.local_merge().unwrap().continued);
    let branch = next.worktree.map(|w| w.branch).unwrap_or_default();
    assert!(!branch.is_empty() && branch != old, "{branch}");
}
