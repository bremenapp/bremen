use super::*;
use crate::{
    orchestration::{Active, Host},
    publication::publish,
};
use anyhow::{bail, Result};
use serde_json::{json, Value};

struct Publisher {
    allow: bool,
    cancel: bool,
    lose_receipt: Option<PublicationStep>,
    change_on_approval: Option<PathBuf>,
    change_on_stop: Option<PathBuf>,
    cancel_on_approval: bool,
}
impl Default for Publisher {
    fn default() -> Self {
        Self {
            allow: true,
            cancel: false,
            lose_receipt: None,
            change_on_approval: None,
            change_on_stop: None,
            cancel_on_approval: false,
        }
    }
}
impl Host for Publisher {
    fn command_permission(&mut self, _: &CommandRequest) -> Result<Option<CommandPermission>> {
        if let Some(path) = self.change_on_approval.take() {
            fs::write(path, "changed while approving\n")?;
        }
        if self.cancel_on_approval {
            self.cancel = true;
        }
        let mut value = permission();
        value.allowed = self.allow;
        Ok(Some(value))
    }
    fn command_stop(&mut self, run: &CommandRun) -> Result<CommandStop> {
        if let Some(path) = self.change_on_stop.take() {
            fs::write(path, "changed during publication\n")?;
        }
        if self.lose_receipt.is_some()
            && run
                .publication
                .as_ref()
                .is_some_and(|p| Some(p.step) == self.lose_receipt)
        {
            self.lose_receipt = None;
            bail!("fixture host lost the push receipt");
        }
        Ok(proof(run.id))
    }
    fn cancelled(&mut self, _: Active) -> Result<bool> {
        Ok(self.cancel)
    }
}

fn request() -> PublicationRequest {
    PublicationRequest {
        remote: "origin".into(),
        base: "main".into(),
        commit_message: "feat: publish fixture change".into(),
        title: "Publish fixture change".into(),
        body: "Verified fixture change.\n".into(),
    }
}
fn finish(p: &mut Project, task: &Task) {
    p.store
        .reconcile_workspace(task.id, Progress::default())
        .unwrap();
    let checked = run(
        &mut p.store,
        task.id,
        "from pathlib import Path; assert Path('tracked.txt').read_text() == 'published\\n'",
    );
    let id = p
        .store
        .record_command_verification(task.id, &[checked.id], "fixture")
        .unwrap();
    p.store.complete_task(task.id, id).unwrap();
}

struct Fixture {
    p: Project,
    task: Task,
    value: GitPublication,
    gh: PathBuf,
    remote: PathBuf,
    state: PathBuf,
}
impl Fixture {
    fn new() -> Self {
        Self::with_index_flag(false)
    }
    fn with_index_flag(flag: bool) -> Self {
        Self::with_setup(flag, |_, _| {})
    }
    fn with_setup(flag: bool, setup: impl FnOnce(&mut Project, &Task)) -> Self {
        let mut p = Project::new();
        p.git(&["config", "user.name", "Fixture"]);
        p.git(&["config", "user.email", "fixture@example.test"]);
        p.git(&["config", "commit.gpgSign", "false"]);
        p.git(&[
            "remote",
            "add",
            "origin",
            "https://github.com/fixture/project.git",
        ]);
        let remote = p.root.path().join("remote.git");
        p.git(&["init", "--bare", "--quiet", remote.to_str().unwrap()]);
        p.git(&["push", remote.to_str().unwrap(), "main"]);
        let task = p.create();
        fs::write(task.workspace.join("tracked.txt"), "published\n").unwrap();
        setup(&mut p, &task);
        finish(&mut p, &task);
        if flag {
            let source = std::mem::replace(&mut p.source, task.workspace.clone());
            p.git(&["update-index", "--assume-unchanged", "tracked.txt"]);
            p.source = source;
        }
        let status = p.store.git_delivery_status(task.id).unwrap();
        let value = p.store.prepare_publication(&status, request()).unwrap();
        // All network activity is replaced by a private local bare repository.
        // The API fixture independently observes the branch actually pushed there.
        p.git(&[
            "config",
            &format!("url.{}.insteadOf", remote.display()),
            "https://github.com/fixture/project.git",
        ]);
        let state = p.root.path().join("github.json");
        fs::write(&state, "{\"creates\":0}").unwrap();
        let gh = p.root.path().join("gh-fixture");
        let script = format!(
            r#"#!/usr/bin/python3
import json, pathlib, subprocess, sys, urllib.parse
state_path = pathlib.Path({state})
remote = {remote}
branch = {branch}
s = json.loads(state_path.read_text())
args = sys.argv[1:]
method = args[args.index('--method')+1]
endpoint = args[args.index('--method')+2]
def current():
    return subprocess.check_output(['/usr/bin/git', '--git-dir', remote, 'rev-parse', 'refs/heads/'+branch], text=True).strip()
def pr():
    return {{'number':1, 'html_url':'https://github.com/fixture/project/pull/1', 'state':s.get('pr_state','open'), 'merged_at':s.get('merged_at'), 'head':{{'ref':branch,'sha':current(),'repo':{{'full_name':'fixture/project'}}}}, 'base':{{'ref':'main','repo':{{'full_name':'fixture/project'}}}}}}
if method == 'POST':
    payload = json.loads(pathlib.Path(args[args.index('--input')+1]).read_text())
    assert payload['head'] == branch and payload['base'] == 'main'
    assert not s.get('exists'), 'duplicate PR create'
    s['exists'] = True
    s['creates'] += 1
    state_path.write_text(json.dumps(s))
    if s.get('lose_create_receipt'): sys.exit(1)
    print(json.dumps(pr()))
elif endpoint.endswith('/1'):
    assert s.get('exists')
    print(json.dumps(pr()))
else:
    assert '/pulls?' in endpoint
    print(json.dumps([pr()] if s.get('exists') else []))
"#,
            state = serde_json::to_string(state.to_str().unwrap()).unwrap(),
            remote = serde_json::to_string(remote.to_str().unwrap()).unwrap(),
            branch = serde_json::to_string(&value.review.task_branch).unwrap()
        );
        fs::write(&gh, script).unwrap();
        fs::set_permissions(&gh, fs::Permissions::from_mode(0o755)).unwrap();
        Self {
            p,
            task,
            value,
            gh,
            remote,
            state,
        }
    }
    fn publish(&mut self, host: &mut Publisher) -> Result<GitPublication> {
        publish(&mut self.p.store, self.value.id, &self.gh, host)
    }
    fn state(&self) -> Value {
        serde_json::from_slice(&fs::read(&self.state).unwrap()).unwrap()
    }
    fn count(&self, step: PublicationStep) -> usize {
        self.p
            .store
            .commands(self.task.id)
            .unwrap()
            .iter()
            .filter(|c| c.publication.as_ref().is_some_and(|p| p.step == step))
            .count()
    }
}

#[test]
fn unapproved_publication_can_be_revised_but_old_scope_cannot_authorize_it() {
    let mut f = Fixture::new();
    f.p.git(&[
        "config",
        "--unset",
        &format!("url.{}.insteadOf", f.remote.display()),
    ]);
    f.p.store.cancel_publication(f.value.id).unwrap();
    let mut revised = request();
    revised.commit_message = "fix: deliver corrected result".into();
    revised.title = "Corrected title".into();
    let review = f.p.store.git_delivery_status(f.task.id).unwrap();
    let updated =
        f.p.store
            .prepare_publication(&review, revised.clone())
            .unwrap();
    assert_eq!(updated.id, f.value.id);
    assert!(updated.cancelled);
    assert!(updated.permission.is_none());
    f.p.reopen();
    f.p.store.resume_publication(updated.id).unwrap();
    assert_eq!(f.p.store.publication(updated.id).unwrap().request, revised);
    assert!(f
        .p
        .store
        .authorize_publication(&f.value, permission())
        .unwrap_err()
        .to_string()
        .contains("scope changed"));
    assert!(f
        .p
        .store
        .publication(updated.id)
        .unwrap()
        .permission
        .is_none());
    f.p.store
        .authorize_publication(&updated, permission())
        .unwrap();
    assert!(f
        .p
        .store
        .prepare_publication(&review, request())
        .unwrap_err()
        .to_string()
        .contains("approved or started"));
    let same = f.p.store.prepare_publication(&review, revised).unwrap();
    assert!(same.permission.is_some());
    assert_eq!(f.p.store.publications(f.task.id).unwrap().len(), 1);
    assert_eq!(f.count(PublicationStep::Stage), 0);
}

#[test]
fn failed_publisher_preserves_approval_saved_by_another_controller() {
    struct ConcurrentApproval {
        db: PathBuf,
        displayed: GitPublication,
        approved: bool,
    }
    impl Host for ConcurrentApproval {
        fn command_permission(&mut self, _: &CommandRequest) -> Result<Option<CommandPermission>> {
            Store::open(&self.db)?.authorize_publication(&self.displayed, permission())?;
            self.approved = true;
            let mut denied = permission();
            denied.allowed = false;
            Ok(Some(denied))
        }
        fn command_stop(&mut self, _: &CommandRun) -> Result<CommandStop> {
            bail!("denied command must not start")
        }
        fn cancelled(&mut self, _: Active) -> Result<bool> {
            Ok(false)
        }
    }

    let mut f = Fixture::new();
    let mut host = ConcurrentApproval {
        db: f.p.store.path.clone(),
        displayed: f.value.clone(),
        approved: false,
    };
    assert!(publish(&mut f.p.store, f.value.id, &f.gh, &mut host).is_err());
    assert!(host.approved);
    let saved = f.p.store.publication(f.value.id).unwrap();
    assert!(saved.permission.is_some());
    assert!(saved.last_error.is_some());
    assert_eq!(f.count(PublicationStep::Stage), 0);
    f.p.git(&[
        "config",
        "--unset",
        &format!("url.{}.insteadOf", f.remote.display()),
    ]);
    let mut revised = request();
    revised.title = "Must remain frozen after concurrent approval".into();
    let review = f.p.store.git_delivery_status(f.task.id).unwrap();
    assert!(f
        .p
        .store
        .prepare_publication(&review, revised)
        .unwrap_err()
        .to_string()
        .contains("approved or started"));
}

#[test]
fn live_publisher_and_started_commands_prevent_scope_revision() {
    let mut f = Fixture::new();
    f.p.git(&[
        "config",
        "--unset",
        &format!("url.{}.insteadOf", f.remote.display()),
    ]);
    let mut revised = request();
    revised.title = "Must not replace running scope".into();
    let claim = Lock::at(&f.p.store.path.with_extension("publication-lock")).unwrap();
    let review = f.p.store.git_delivery_status(f.task.id).unwrap();
    assert!(f
        .p
        .store
        .prepare_publication(&review, revised.clone())
        .unwrap_err()
        .to_string()
        .contains("owned by another"));
    drop(claim);
    // An admitted command freezes scope even before a commit receipt exists.
    let mut running = RunningCommand::start_publication(
        &mut f.p.store,
        &PublicationCommand {
            publication_id: f.value.id,
            step: PublicationStep::Inspect,
        },
        &review,
        CommandRequest {
            program: "/usr/bin/true".into(),
            args: vec![],
            directory: ".".into(),
        },
        &permission(),
    )
    .unwrap();
    while !running
        .poll(&mut f.p.store, Duration::from_millis(5))
        .unwrap()
    {}
    let id = running.id();
    running.finish(&mut f.p.store, proof(id)).unwrap();
    let saved = f.p.store.publication(f.value.id).unwrap();
    assert!(saved.permission.is_none() && saved.commit.is_none());
    let review = f.p.store.git_delivery_status(f.task.id).unwrap();
    assert!(f
        .p
        .store
        .prepare_publication(&review, revised)
        .unwrap_err()
        .to_string()
        .contains("approved or started"));
    assert_eq!(f.count(PublicationStep::Inspect), 1);
    assert_eq!(f.state()["creates"], 0);
}

#[test]
fn completed_task_publishes_without_turning_git_commands_into_checks() {
    let mut f = Fixture::new();
    let source_head = f.p.git(&["rev-parse", "HEAD"]);
    let result = f.publish(&mut Publisher::default()).unwrap();
    assert_eq!(
        result.pull_request.as_ref().unwrap().url,
        "https://github.com/fixture/project/pull/1"
    );
    assert_eq!(
        f.p.store.task(f.task.id).unwrap().state,
        TaskState::Completed
    );
    assert_eq!(f.p.git(&["rev-parse", "HEAD"]), source_head);
    assert_eq!(f.count(PublicationStep::Commit), 1);
    assert_eq!(f.count(PublicationStep::Push), 1);
    assert_eq!(f.state()["creates"], 1);
    let command = f.p.store.commands(f.task.id).unwrap().last().unwrap().id;
    assert!(f
        .p
        .store
        .record_command_verification(f.task.id, &[command], "not a check")
        .is_err());
    f.p.reopen();
    let again = f.publish(&mut Publisher::default()).unwrap();
    assert_eq!(again.commit, result.commit);
    assert_eq!(f.count(PublicationStep::Commit), 1);
    assert_eq!(f.count(PublicationStep::Push), 1);
    assert_eq!(f.state()["creates"], 1);
    assert!(f
        .p
        .store
        .git_delivery_status(f.task.id)
        .unwrap()
        .changes
        .is_empty());
    let page = f.p.store.timeline(f.task.id, None, 100).unwrap();
    assert!(page.entries.iter().any(|e| e.text == "PR 게시 확인"));
    assert!(!page
        .entries
        .iter()
        .filter(|e| e.text.contains("게시"))
        .any(|e| matches!(e.kind, crate::timeline::TimelineKind::Check)));
}

#[test]
fn lost_create_receipt_is_reconciled_after_reopen_without_duplicate_pr() {
    let mut f = Fixture::new();
    fs::write(
        &f.state,
        json!({"creates":0,"lose_create_receipt":true}).to_string(),
    )
    .unwrap();
    let error = f.publish(&mut Publisher::default()).unwrap_err();
    assert_eq!(f.state()["creates"], 1, "{error:#}");
    f.p.reopen();
    let result = f.publish(&mut Publisher::default()).unwrap();
    assert_eq!(result.pull_request.unwrap().number, 1);
    assert_eq!(f.count(PublicationStep::Commit), 1);
    assert_eq!(f.count(PublicationStep::Push), 1);
    assert_eq!(f.count(PublicationStep::CreatePullRequest), 1);
}

#[test]
fn lost_push_receipt_requires_cleanup_then_observes_existing_remote_commit() {
    let mut f = Fixture::new();
    let mut host = Publisher {
        lose_receipt: Some(PublicationStep::Push),
        ..Publisher::default()
    };
    assert!(f.publish(&mut host).is_err());
    let command = f.p.store.commands(f.task.id).unwrap().last().unwrap().id;
    f.p.reopen();
    assert!(f.publish(&mut host).is_err());
    crate::commands::recover(&mut f.p.store, command, proof(command)).unwrap();
    assert!(f.publish(&mut host).unwrap().pull_request.is_some());
    assert_eq!(f.count(PublicationStep::Push), 1);
    assert_eq!(f.state()["creates"], 1);
}

#[test]
fn denied_or_cancelled_publication_preserves_completed_artifacts_and_requires_explicit_resume() {
    let mut f = Fixture::new();
    assert!(f
        .publish(&mut Publisher {
            allow: false,
            ..Publisher::default()
        })
        .is_err());
    assert_eq!(f.count(PublicationStep::Stage), 0);
    assert_eq!(
        f.p.store.task(f.task.id).unwrap().state,
        TaskState::Completed
    );
    assert!(f
        .publish(&mut Publisher {
            cancel: true,
            ..Publisher::default()
        })
        .is_err());
    f.p.reopen();
    assert!(f.publish(&mut Publisher::default()).is_err());
    f.p.store.resume_publication(f.value.id).unwrap();
    assert!(f
        .publish(&mut Publisher::default())
        .unwrap()
        .pull_request
        .is_some());
}

#[test]
fn changed_files_or_branch_block_publication_before_any_mutation() {
    for branch in [false, true] {
        let mut f = Fixture::new();
        if branch {
            f.p.source = f.task.workspace.clone();
            f.p.git(&["switch", "-c", "other"]);
        } else {
            fs::write(f.task.workspace.join("tracked.txt"), "not verified\n").unwrap();
        }
        assert!(f.publish(&mut Publisher::default()).is_err());
        assert_eq!(f.count(PublicationStep::Stage), 0);
        assert_eq!(f.state()["creates"], 0);
    }
}

#[test]
fn lost_commit_receipt_does_not_create_a_second_commit() {
    let mut f = Fixture::new();
    let mut host = Publisher {
        lose_receipt: Some(PublicationStep::Commit),
        ..Publisher::default()
    };
    assert!(f.publish(&mut host).is_err());
    let id = f.p.store.commands(f.task.id).unwrap().last().unwrap().id;
    f.p.reopen();
    crate::commands::recover(&mut f.p.store, id, proof(id)).unwrap();
    assert!(f.publish(&mut host).unwrap().pull_request.is_some());
    assert_eq!(f.count(PublicationStep::Commit), 1);
}

#[test]
fn divergent_remote_is_preserved_without_force_push_or_pr_creation() {
    let mut f = Fixture::new();
    f.p.git(&["commit", "--allow-empty", "-qm", "unrelated remote history"]);
    let foreign = f.p.git(&["rev-parse", "HEAD"]);
    f.p.git(&[
        "push",
        f.remote.to_str().unwrap(),
        &format!("HEAD:refs/heads/{}", f.value.review.task_branch),
    ]);
    assert!(f.publish(&mut Publisher::default()).is_err());
    assert_eq!(f.state()["creates"], 0);
    assert_eq!(
        f.p.git(&[
            "--git-dir",
            f.remote.to_str().unwrap(),
            "rev-parse",
            &format!("refs/heads/{}", f.value.review.task_branch)
        ]),
        foreign
    );
    assert_eq!(
        f.p.store.task(f.task.id).unwrap().state,
        TaskState::Completed
    );
}

#[test]
fn schema_v15_upgrade_preserves_completion_and_does_not_publish() {
    let mut f = Fixture::new();
    f.p.store
        .db
        .execute_batch("ALTER TABLE tasks DROP COLUMN initial_delivery; DROP INDEX IF EXISTS timeline_chapters; ALTER TABLE user_messages DROP COLUMN delivery; ALTER TABLE user_messages DROP COLUMN delivered_ms; ALTER TABLE user_messages DROP COLUMN delivered_attempt_id; DROP TABLE IF EXISTS task_model_changes; DROP TABLE IF EXISTS task_limits; DROP TABLE IF EXISTS team_roles; DROP TABLE IF EXISTS role_revisions; DROP TABLE IF EXISTS roles; DROP TABLE publications; DROP TABLE task_trash; DROP TRIGGER task_sequence_insert; DROP TABLE task_sequence; ALTER TABLE timeline_heads DROP COLUMN capture_start_seq; DROP TABLE IF EXISTS workspace_files; DROP TABLE IF EXISTS workspace_texts; DROP TABLE IF EXISTS workspace_baselines; PRAGMA user_version=15;")
        .unwrap();
    f.p.reopen();
    assert_eq!(
        f.p.store.task(f.task.id).unwrap().state,
        TaskState::Completed
    );
    assert!(f.p.store.publications(f.task.id).unwrap().is_empty());
    assert_eq!(f.state()["creates"], 0);
    let reader = crate::timeline::TimelineReader::open(&f.p.store.path).unwrap();
    reader.page(f.task.id, None, 10).unwrap();
}

#[test]
fn approval_cannot_admit_changed_artifacts_or_a_cancelled_request() {
    for cancel in [false, true] {
        let mut f = Fixture::new();
        let mut host = Publisher {
            cancel_on_approval: cancel,
            change_on_approval: (!cancel).then(|| f.task.workspace.join("tracked.txt")),
            ..Publisher::default()
        };
        assert!(f.publish(&mut host).is_err());
        assert_eq!(f.count(PublicationStep::Stage), 0);
        assert_eq!(f.state()["creates"], 0);
    }
}

#[test]
fn publication_does_not_commit_files_hidden_by_index_flags() {
    let mut f = Fixture::with_index_flag(true);
    let error = f.publish(&mut Publisher::default()).unwrap_err();
    assert!(
        error.to_string().contains("staged tree differs"),
        "{error:#}"
    );
    assert_eq!(f.count(PublicationStep::Commit), 0);
    f.p.source = f.task.workspace.clone();
    f.p.git(&["update-index", "--no-assume-unchanged", "tracked.txt"]);
    f.p.git(&["add", "tracked.txt"]);
    assert!(f
        .publish(&mut Publisher::default())
        .unwrap()
        .pull_request
        .is_some());
}

#[test]
fn existing_pr_is_updated_by_push_and_closed_pr_is_observed_without_recreation() {
    let mut f = Fixture::new();
    f.p.git(&[
        "push",
        f.remote.to_str().unwrap(),
        &format!(
            "{}:refs/heads/{}",
            f.value.review.head_commit, f.value.review.task_branch
        ),
    ]);
    fs::write(&f.state, json!({"creates":0,"exists":true}).to_string()).unwrap();
    assert_eq!(
        f.publish(&mut Publisher::default())
            .unwrap()
            .pull_request
            .unwrap()
            .number,
        1
    );
    assert_eq!(f.count(PublicationStep::CreatePullRequest), 0);
    fs::write(
        &f.state,
        json!({"creates":0,"exists":true,"pr_state":"closed"}).to_string(),
    )
    .unwrap();
    assert_eq!(
        f.publish(&mut Publisher::default())
            .unwrap()
            .pull_request
            .unwrap()
            .state,
        "closed"
    );
    assert_eq!(f.count(PublicationStep::Push), 1);
    assert_eq!(f.count(PublicationStep::CreatePullRequest), 0);
}

#[test]
fn post_commit_git_changes_block_further_publication() {
    let mut f = Fixture::new();
    f.publish(&mut Publisher::default()).unwrap();
    f.p.source = f.task.workspace.clone();
    f.p.git(&["commit", "--allow-empty", "-qm", "different head"]);
    assert!(f.publish(&mut Publisher::default()).is_err());
    assert_eq!(f.count(PublicationStep::Push), 1);
    assert_eq!(f.state()["creates"], 1);
}

#[test]
fn publication_does_not_run_repository_hooks_filters_or_fsmonitor() {
    let mut f = Fixture::new();
    let marker = f.p.root.path().join("extension-ran");
    let hook = f.p.source.join(".git/hooks/pre-commit");
    fs::write(&hook, format!("#!/bin/sh\ntouch {}\n", marker.display())).unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    fs::copy(&hook, f.p.source.join(".git/hooks/pre-push")).unwrap();
    fs::write(
        f.p.source.join(".git/info/attributes"),
        "*.txt filter=fixture\n",
    )
    .unwrap();
    for property in ["clean", "smudge", "process"] {
        f.p.git(&[
            "config",
            &format!("filter.fixture.{property}"),
            &format!("touch {}; exit 1", marker.display()),
        ]);
    }
    f.p.git(&["config", "filter.fixture.required", "true"]);
    f.p.git(&["config", "core.fsmonitor", hook.to_str().unwrap()]);
    assert!(f
        .publish(&mut Publisher::default())
        .unwrap()
        .pull_request
        .is_some());
    assert!(!marker.exists());
}

#[test]
fn publication_pushes_only_the_task_branch_when_follow_tags_is_configured() {
    let mut f = Fixture::new();
    f.p.git(&["tag", "-a", "private-release", "-m", "private tag"]);
    f.p.git(&["config", "push.followTags", "true"]);
    f.publish(&mut Publisher::default()).unwrap();
    let tags =
        f.p.git(&["--git-dir", f.remote.to_str().unwrap(), "tag", "--list"]);
    assert!(
        tags.is_empty(),
        "publication unexpectedly pushed tags: {}",
        String::from_utf8_lossy(&tags)
    );
}

#[test]
fn publication_preserves_global_ignore_rules_and_commit_identity() {
    const CHILD: &str = "SITTA_PUBLICATION_IGNORE_CHILD";
    if std::env::var_os(CHILD).is_none() {
        for use_explicit_file in [true, false] {
            let profile = tempfile::tempdir().unwrap();
            fs::create_dir_all(profile.path().join("xdg/git")).unwrap();
            let rules = "generated.env\ntracked.txt\n";
            fs::write(profile.path().join("xdg/git/ignore"), rules).unwrap();
            fs::write(profile.path().join("ignore"), rules).unwrap();
            let mut config = String::from(
                "[user]\nname = Publication Identity\nemail = publication@example.test\n",
            );
            if use_explicit_file {
                config.push_str(&format!(
                    "[core]\nexcludesFile = {}\n",
                    profile.path().join("ignore").display()
                ));
            }
            fs::write(profile.path().join(".gitconfig"), config).unwrap();
            let test = concat!(
                module_path!(),
                "::publication_preserves_global_ignore_rules_and_commit_identity"
            );
            let (_, test) = test.split_once("::").unwrap();
            let output = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", test, "--nocapture"])
                .env(CHILD, "1")
                .env("HOME", profile.path())
                .env("XDG_CONFIG_HOME", profile.path().join("xdg"))
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
        }
        return;
    }
    let mut f = Fixture::with_setup(false, |p, task| {
        fs::write(task.workspace.join("generated.env"), "local-only config\n").unwrap();
        p.git(&["config", "--unset", "user.name"]);
        p.git(&["config", "--unset", "user.email"]);
    });
    let result = f.publish(&mut Publisher::default()).unwrap();
    f.p.source = f.task.workspace.clone();
    let names = f.p.git(&[
        "ls-tree",
        "-r",
        "--name-only",
        result.commit.as_ref().unwrap(),
    ]);
    assert!(!String::from_utf8_lossy(&names)
        .lines()
        .any(|name| name == "generated.env"));
    assert_eq!(
        f.p.git(&[
            "show",
            &format!("{}:tracked.txt", result.commit.as_ref().unwrap())
        ]),
        b"published\n"
    );
    assert_eq!(
        f.p.git(&["log", "-1", "--format=%an"]),
        b"Publication Identity\n"
    );
    assert!(f.task.workspace.join("generated.env").is_file());
    f.p.reopen();
    assert_eq!(
        f.publish(&mut Publisher::default()).unwrap().commit,
        result.commit
    );
    assert_eq!(f.count(PublicationStep::Commit), 1);
}

#[test]
fn changed_files_after_publication_cleanup_can_be_reverified() {
    let mut f = Fixture::new();
    let mut host = Publisher {
        change_on_stop: Some(f.task.workspace.join("tracked.txt")),
        ..Publisher::default()
    };
    assert!(f.publish(&mut host).is_err());
    assert_eq!(f.p.store.task(f.task.id).unwrap().state, TaskState::Waiting);
    f.p.reopen();
    f.p.store
        .reconcile_workspace(f.task.id, Progress::default())
        .unwrap();
    let checked = run(&mut f.p.store, f.task.id, "from pathlib import Path; assert Path('tracked.txt').read_text() == 'changed during publication\\n'");
    let id =
        f.p.store
            .record_command_verification(f.task.id, &[checked.id], "fresh artifact check")
            .unwrap();
    f.p.store.complete_task(f.task.id, id).unwrap();
    assert_ne!(id, f.value.verification_id);
    assert!(f.publish(&mut host).is_err());
    assert_eq!(f.count(PublicationStep::Commit), 0);
    assert_eq!(f.state()["creates"], 0);
}
