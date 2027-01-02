//! Open PR for team and solo tasks: what the card names, the
//! commit Bremen makes, the push to a local bare remote, and a fake `gh`
//! that logs what it was asked and answers as GitHub's CLI does.
use super::creation::task_with_workflow;
use super::*;
use crate::{PullRequestOpening, PullRequestPlan, PullRequestStop, PullRequestTools};

const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";

/// A one-role task in a worktree whose repository has `origin`, a bare
/// remote, and a `.gitignore` that leaves out `*.log`.
struct Fixture {
    p: Project,
    task: Task,
    remote: PathBuf,
    bin: PathBuf,
}
impl Fixture {
    fn new() -> Self {
        let mut p = Project::new();
        fs::write(p.source.join(".gitignore"), "*.log\n").unwrap();
        p.git(&["add", ".gitignore"]);
        p.git(&["commit", "-qm", "ignore logs"]);
        let (task, _) = task_with_workflow(&mut p).unwrap();
        crate::task_plan::mark_alone(&p.store.db, task.id).unwrap();
        let remote = p.root.path().join("remote.git");
        let out = Command::new("/usr/bin/git")
            .args(["init", "--quiet", "--bare"])
            .arg(&remote)
            .output()
            .unwrap();
        assert!(out.status.success());
        p.git(&["remote", "add", "origin", remote.to_str().unwrap()]);
        p.git(&["push", "--quiet", "origin", "main"]);
        let bin = p.root.path().join("bin");
        fs::create_dir(&bin).unwrap();
        Self {
            p,
            task,
            remote,
            bin,
        }
    }
    fn directory(&self) -> PathBuf {
        self.p
            .store
            .git_workspace(self.task.id)
            .unwrap()
            .unwrap()
            .directory
    }
    fn log(&self) -> PathBuf {
        self.p.root.path().join("gh.log")
    }
    /// `gh` as GitHub's CLI answers: signed in, no open PR for the branch,
    /// `pr create` prints the new URL, `pr view` its JSON. `mode` changes one
    /// answer: `signed_out` or `existing`.
    fn install_gh(&self, mode: &str) {
        let script = format!(
            r#"#!/bin/sh
printf '%s\n' "$*" >> '{log}'
case "$1 $2" in
  "auth status") [ '{mode}' = signed_out ] && {{ echo 'You are not logged into any GitHub hosts.' >&2; exit 1; }}; exit 0 ;;
  "pr list") if [ '{mode}' = existing ]; then echo '[{{"url":"https://github.com/o/r/pull/7","number":7,"state":"OPEN","headRefOid":"{HEAD}","baseRefName":"main","title":"Earlier"}}]'; else echo '[]'; fi ;;
  "pr create") echo 'https://github.com/o/r/pull/8' ;;
  "pr view") echo '{{"url":"https://github.com/o/r/pull/8","number":8,"state":"OPEN","headRefOid":"{HEAD}","baseRefName":"main","title":"Add a greeting","additions":1,"deletions":0}}' ;;
  *) exit 2 ;;
esac
"#,
            log = self.log().display(),
        );
        let gh = self.bin.join("gh");
        fs::write(&gh, script).unwrap();
        fs::set_permissions(&gh, fs::Permissions::from_mode(0o755)).unwrap();
    }
    fn tools(&self) -> PullRequestTools {
        let mut path = OsString::from(&self.bin);
        path.push(":/usr/bin:/bin");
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
            path,
            env: env.iter().map(|(k, v)| (k.into(), v.into())).collect(),
        }
    }
    fn plan(&self) -> PullRequestPlan {
        self.p
            .store
            .pull_request_plan(self.task.id, &self.tools())
            .unwrap()
    }
    /// The card's Open PR action: commit, then push and open the PR.
    fn allow(&mut self, title: &str) -> PullRequestOpening {
        let plan = self.plan();
        let plan = self
            .p
            .store
            .commit_for_pull_request(self.task.id, &plan, title, &self.tools())
            .unwrap();
        PullRequestOpening::run(
            &self.directory(),
            &plan,
            title,
            "Reviewed description",
            &self.tools(),
        )
    }
    fn remote_git(&self, args: &[&str]) -> String {
        let out = Command::new("/usr/bin/git")
            .arg("--git-dir")
            .arg(&self.remote)
            .args(args)
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    }
    /// The task's PRs, as Home reads them for the row and the result card.
    fn shown_pull_requests(&self) -> Vec<u64> {
        let raw: Option<String> = self
            .p
            .store
            .db
            .query_row(
                "SELECT pull_requests FROM orchestration_facts WHERE task_id=?1",
                [self.task.id],
                |r| r.get(0),
            )
            .unwrap();
        let list: Vec<serde_json::Value> =
            serde_json::from_str(raw.as_deref().unwrap_or("[]")).unwrap();
        list.iter()
            .map(|pr| pr["number"].as_u64().unwrap())
            .collect()
    }
}

#[test]
fn open_pr_commits_what_git_does_not_ignore_then_pushes_and_shows_the_pr() {
    let mut f = Fixture::new();
    f.install_gh("");
    let directory = f.directory();
    fs::write(directory.join("tracked.txt"), "changed\n").unwrap();
    fs::write(directory.join("greeting.txt"), "hello\n").unwrap();
    fs::write(directory.join("build.log"), "noise\n").unwrap();
    let plan = f.plan();
    let branch = plan.branch.clone();
    assert_eq!(plan.remote.as_deref(), Some("origin"));
    assert_eq!(plan.base, "main");
    assert!(plan.commits.is_empty(), "{plan:?}");
    // The card lists what Bremen commits; the ignored log is not among them.
    assert_eq!(plan.uncommitted, ["greeting.txt", "tracked.txt"]);

    let opened = f.allow("Add a greeting");
    assert_eq!((opened.stop, opened.existing), (None, false), "{opened:?}");
    // The remote branch has one commit, titled by the task, without the log.
    assert_eq!(
        f.remote_git(&["log", "--format=%s", &format!("main..{branch}")]),
        "Add a greeting"
    );
    let files = f.remote_git(&["ls-tree", "--name-only", &branch]);
    assert!(
        files.contains("greeting.txt") && !files.contains("build.log"),
        "{files}"
    );
    // The request stays private.
    let log = fs::read_to_string(f.log()).unwrap();
    let request = f.p.store.task(f.task.id).unwrap().request;
    assert!(!log.contains(&request));
    assert!(
        log.contains(&format!(
            "pr create --base main --head {branch} --title Add a greeting --body Reviewed description"
        )),
        "{log}"
    );
    f.p.store
        .record_opened_pull_request(f.task.id, opened.observed.as_deref().unwrap())
        .unwrap();
    assert_eq!(f.shown_pull_requests(), [8]);
    // Nothing is left to commit or push.
    let after = f.plan();
    assert!(
        after.uncommitted.is_empty() && after.commits.is_empty(),
        "{after:?}"
    );
}

#[test]
fn an_open_pr_for_the_branch_is_shown_instead_of_a_new_one() {
    let mut f = Fixture::new();
    f.install_gh("existing");
    fs::write(f.directory().join("greeting.txt"), "hello\n").unwrap();
    let opened = f.allow("Add a greeting");
    assert!(opened.existing && opened.stop.is_none(), "{opened:?}");
    assert!(!fs::read_to_string(f.log()).unwrap().contains("pr create"));
    f.p.store
        .record_opened_pull_request(f.task.id, opened.observed.as_deref().unwrap())
        .unwrap();
    assert_eq!(f.shown_pull_requests(), [7]);
}

#[test]
fn without_gh_or_its_sign_in_bremen_pushes_and_stops() {
    for (mode, stop) in [
        ("missing", PullRequestStop::GhMissing),
        ("signed_out", PullRequestStop::GhSignedOut),
    ] {
        let mut f = Fixture::new();
        if mode != "missing" {
            f.install_gh(mode);
        }
        fs::write(f.directory().join("greeting.txt"), "hello\n").unwrap();
        let branch = f.plan().branch;
        let opened = f.allow("Add a greeting");
        assert_eq!(opened.stop, Some(stop), "{mode}: {opened:?}");
        assert_eq!(
            f.remote_git(&["log", "--format=%s", "-1", &branch]),
            "Add a greeting",
            "{mode}"
        );
        assert!(f.shown_pull_requests().is_empty());
    }
}

#[test]
fn a_remote_ahead_of_the_branch_rejects_the_push() {
    let mut f = Fixture::new();
    f.install_gh("");
    let branch = f.plan().branch;
    // Someone else pushed the same branch name with other work.
    let other = f.p.root.path().join("other");
    let clone = |args: &[&str]| {
        let out = Command::new("/usr/bin/git")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_AUTHOR_NAME", "Other")
            .env("GIT_AUTHOR_EMAIL", "other@example.test")
            .env("GIT_COMMITTER_NAME", "Other")
            .env("GIT_COMMITTER_EMAIL", "other@example.test")
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    clone(&[
        "clone",
        "--quiet",
        f.remote.to_str().unwrap(),
        other.to_str().unwrap(),
    ]);
    let at = other.to_str().unwrap();
    clone(&["-C", at, "checkout", "-qb", &branch]);
    fs::write(other.join("theirs.txt"), "theirs\n").unwrap();
    clone(&["-C", at, "add", "."]);
    clone(&["-C", at, "commit", "-qm", "theirs"]);
    clone(&["-C", at, "push", "--quiet", "origin", &branch]);

    fs::write(f.directory().join("greeting.txt"), "hello\n").unwrap();
    let opened = f.allow("Add a greeting");
    assert_eq!(
        opened.stop,
        Some(PullRequestStop::PushRejected),
        "{opened:?}"
    );
    assert!(opened.text.is_some());
    assert_eq!(
        f.remote_git(&["log", "--format=%s", "-1", &branch]),
        "theirs"
    );
}

#[test]
fn a_repository_without_a_remote_pushes_nothing() {
    let f = Fixture::new();
    f.p.git(&["remote", "remove", "origin"]);
    let plan = f.plan();
    assert_eq!(plan.remote, None);
    let opened = PullRequestOpening::run(&f.directory(), &plan, "Add a greeting", "", &f.tools());
    assert_eq!(opened.stop, Some(PullRequestStop::NoRemote));
}

#[test]
fn files_that_changed_after_the_card_showed_are_not_committed() {
    let f = Fixture::new();
    fs::write(f.directory().join("greeting.txt"), "hello\n").unwrap();
    let plan = f.plan();
    fs::write(f.directory().join("late.txt"), "late\n").unwrap();
    let error =
        f.p.store
            .commit_for_pull_request(f.task.id, &plan, "Add a greeting", &f.tools())
            .unwrap_err();
    assert!(error.to_string().contains("changed since"), "{error:#}");
    assert_eq!(f.plan().head, plan.head);
}

#[test]
fn a_team_uses_the_same_plan_as_a_solo_role() {
    let mut p = Project::new();
    let (task, _) = task_with_workflow(&mut p).unwrap();
    let plan = p
        .store
        .pull_request_plan(task.id, &PullRequestTools::user())
        .unwrap();
    assert_eq!(plan.base, "main");
    assert!(!plan.head.is_empty());
}

#[test]
fn a_second_push_url_blocks_publication() {
    let f = Fixture::new();
    f.p.git(&["remote", "set-url", "--add", "--push", "origin", "/first"]);
    f.p.git(&["remote", "set-url", "--add", "--push", "origin", "/second"]);
    let error =
        f.p.store
            .pull_request_plan(f.task.id, &f.tools())
            .unwrap_err();
    assert!(error.to_string().contains("single push destination"));
}

#[test]
fn approval_is_bound_to_the_branch_base_remote_and_push_urls() {
    let f = Fixture::new();
    fs::write(f.directory().join("greeting.txt"), "hello").unwrap();
    let plan = f.plan();
    for field in ["branch", "base", "remote", "url"] {
        let mut approved = plan.clone();
        match field {
            "branch" => approved.branch.push_str("-old"),
            "base" => approved.base = "release".into(),
            "remote" => approved.remote = Some("fork".into()),
            _ => {
                f.p.git(&["remote", "set-url", "--push", "origin", "/changed"]);
            }
        };
        let error =
            f.p.store
                .commit_for_pull_request(f.task.id, &approved, "Greeting", &f.tools())
                .unwrap_err();
        assert!(error.to_string().contains("destination"), "{error:#}");
        assert_eq!(f.plan().head, plan.head);
    }
    let result = PullRequestOpening::run(&f.directory(), &plan, "Greeting", "", &f.tools());
    assert_eq!(result.stop, Some(PullRequestStop::DestinationChanged));
}

#[test]
fn changing_the_branch_after_review_stops_the_background_push() {
    let f = Fixture::new();
    let before = f.plan();
    fs::write(f.directory().join("new.txt"), "new").unwrap();
    let dirty = f.plan();
    let committed =
        f.p.store
            .commit_for_pull_request(f.task.id, &dirty, "Local change", &f.tools())
            .unwrap();
    assert_ne!(before.head, committed.head);
    for plan in [before, dirty] {
        let result =
            PullRequestOpening::run(&f.directory(), &plan, "Do not publish", "", &f.tools());
        assert_eq!(result.stop, Some(PullRequestStop::DestinationChanged));
        assert_eq!(f.remote_git(&["branch", "--list", &plan.branch]), "");
    }
}

#[test]
fn github_plan_names_the_destination_without_credentials() {
    let f = Fixture::new();
    for url in [
        "git@github.com:org/project.git",
        "https://example:secret@github.com/org/project.git",
    ] {
        f.p.git(&["remote", "set-url", "--push", "origin", url]);
        let plan = f.plan();
        assert_eq!(plan.repository.as_deref(), Some("github.com/org/project"));
        assert!(!serde_json::to_string(&plan).unwrap().contains("secret"));
    }
}

#[test]
fn merge_only_the_recorded_pr_at_the_confirmed_branch_and_head() {
    let mut f = Fixture::new();
    f.p.git(&[
        "remote",
        "set-url",
        "--push",
        "origin",
        "https://github.com/org/project.git",
    ]);
    let plan = f.plan();
    let pr = serde_json::json!({
        "url":"https://github.com/org/project/pull/8","number":8,"state":"OPEN",
        "headRefName":plan.branch,"headRefOid":plan.head,"baseRefName":plan.base,
        "isDraft":false,"isCrossRepository":false
    });
    let tools = f.tools();
    assert!(f
        .p
        .store
        .reviewed_pull_request(f.task.id, &plan, 8, &tools)
        .is_err());
    f.p.store
        .record_opened_pull_request(f.task.id, &pr.to_string())
        .unwrap();
    assert!(f
        .p
        .store
        .reviewed_pull_request(f.task.id, &plan, 7, &tools)
        .is_err());
    let reviewed =
        f.p.store
            .reviewed_pull_request(f.task.id, &plan, 8, &tools)
            .unwrap();
    let gh = f.bin.join("gh");
    let view = f.bin.join("pr.json");
    fs::write(
        &gh,
        format!(
            r#"#!/bin/sh
case "$1" in
  pr) cat '{}' ;;
  api) echo "$*" >> '{}'; echo '{{"merged":true}}' ;;
  *) exit 1 ;;
esac
"#,
            view.display(),
            f.log().display()
        ),
    )
    .unwrap();
    fs::set_permissions(&gh, fs::Permissions::from_mode(0o755)).unwrap();
    for (field, value) in [
        ("baseRefName", serde_json::json!("release")),
        ("headRefName", serde_json::json!("other")),
        ("headRefOid", serde_json::json!(HEAD)),
        ("isDraft", serde_json::json!(true)),
        ("isCrossRepository", serde_json::json!(true)),
        ("state", serde_json::json!("CLOSED")),
    ] {
        let mut changed = pr.clone();
        changed[field] = value;
        fs::write(&view, changed.to_string()).unwrap();
        assert!(
            PullRequestOpening::merge(&reviewed, 8, &tools).is_err(),
            "{field}"
        );
        assert!(!f.log().exists());
    }
    fs::write(&view, pr.to_string()).unwrap();
    let result = PullRequestOpening::merge(&reviewed, 8, &tools).unwrap();
    let merged = result.observed.unwrap();
    assert_eq!(
        crate::publication::observation(0, 0, &merged)
            .unwrap()
            .pr
            .state,
        "merged"
    );
    assert_eq!(
        fs::read_to_string(f.log()).unwrap().trim(),
        format!(
            "api --hostname github.com --method PUT repos/org/project/pulls/8/merge -f sha={}",
            plan.head
        )
    );
    f.p.store
        .record_opened_pull_request(f.task.id, &merged)
        .unwrap();
    assert!(f
        .p
        .store
        .reviewed_pull_request(f.task.id, &plan, 8, &tools)
        .is_err());
}
