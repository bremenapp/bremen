// Included by orchestration.rs to exercise the real adapter, store and Git runner.
use super::*;
use std::{os::unix::fs::PermissionsExt, path::PathBuf};

pub(super) fn fixture() -> Result<(Project, Models)> {
    let mut p = Project::new()?;
    fs::write(p.workspace.join("api.py"), GOOD)?;
    git(&p, &["init", "-q", "--initial-branch=main"])?;
    git(&p, &["add", "."])?;
    git(
        &p,
        &["-c", "commit.gpgSign=false", "commit", "-qm", "fixture"],
    )?;
    git(&p, &["config", "user.name", "Fixture"])?;
    git(&p, &["config", "user.email", "fixture@example.test"])?;
    git(&p, &["config", "commit.gpgSign", "false"])?;
    git(
        &p,
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/fixture/project.git",
        ],
    )?;
    let source = p.workspace.clone();
    p.task = p
        .store
        .create_git_task("Complete and publish the API", &source)?;
    p.workspace = p.task.workspace.clone();
    fs::write(p.workspace.join("result.txt"), "Verified result\n")?;
    p.store
        .reconcile_workspace(p.task.id, Progress::default())?;
    let models = setup(&mut p, &[Provider::Codex])?;
    let first = request(
        &models.catalog,
        Provider::Codex,
        "orchestrator",
        flow::Purpose::Work,
    );
    start(&mut p, first, &[])?;
    response(
        &p,
        Provider::Codex,
        &decision(
            &p,
            flow::Action::Complete {
                assessment: Assessment {
                    summary: "Result ready".into(),
                    evidence: "Inspected fixture files".into(),
                    limitations: vec![],
                },
            },
        ),
        None,
    )?;
    assert_eq!(
        models.advance(&mut p, &mut Host::new())?,
        flow::Status::Advanced
    );
    assert_eq!(
        models.advance(&mut p, &mut Host::new())?,
        flow::Status::Completed
    );
    Ok((p, models))
}

pub(super) fn publication_response(p: &Project) -> Result<()> {
    response(
        p,
        Provider::Codex,
        &serde_json::to_string(&flow::Decision {
            response: Some("PR 게시를 준비했습니다".into()),
            plan: None,
            contribution: None,
            progress: Progress::default(),
            action: flow::Action::Publish {
                request: PublicationRequest {
                    remote: "origin".into(),
                    base: "main".into(),
                    commit_message: "feat: deliver verified result".into(),
                    title: "Deliver verified result".into(),
                    body: "The result was inspected in the task workspace.\n".into(),
                },
            },
        })?,
        None,
    )
}

struct PublicationHost {
    workspace: PathBuf,
    remote: PathBuf,
    gh: PathBuf,
    approvals: usize,
}
impl flow::Host for PublicationHost {
    fn publication_permission(
        &mut self,
        value: &GitPublication,
    ) -> Result<Option<CommandPermission>> {
        if let Some(permission) = &value.permission {
            return Ok(Some(permission.clone()));
        }
        self.approvals += 1;
        let status = Command::new("/usr/bin/git")
            .arg("-C")
            .arg(&self.workspace)
            .args([
                "config",
                &format!("url.{}.insteadOf", self.remote.display()),
                "https://github.com/fixture/project.git",
            ])
            .status()?;
        ensure!(status.success(), "failed local network substitution");
        Ok(Some(CommandPermission {
            policy_revision: "fixture".into(),
            allowed: true,
            reason: "Test authorizes this exact publication into a private bare repository".into(),
        }))
    }
    fn github_executable(&self) -> Result<PathBuf> {
        Ok(self.gh.clone())
    }
    fn command_permission(&mut self, _: &CommandRequest) -> Result<Option<CommandPermission>> {
        anyhow::bail!("publication must use its scoped grant, not arbitrary command permission")
    }
    fn command_stop(&mut self, command: &CommandRun) -> Result<CommandStop> {
        Ok(CommandStop {
            command_id: Some(command.id),
            external_writers_stopped: true,
            detail: "Synchronous fixture Git and API processes have no external writers".into(),
        })
    }
    fn cancelled(&mut self, _: flow::Active) -> Result<bool> {
        Ok(false)
    }
}

#[test]
fn chat_publishes_verified_result_and_reuses_grant_after_lost_pr_receipt() -> Result<()> {
    let (mut p, models) = fixture()?;
    let original = p.store.workflow(p.task.id)?.unwrap().verification;
    let remote = p.root.path().join("remote.git");
    git(&p, &["init", "--bare", "--quiet", remote.to_str().unwrap()])?;
    git(&p, &["push", remote.to_str().unwrap(), "main"])?;
    let gh = p.root.path().join("github-peer");
    let state = p.root.path().join("pr-created");
    let branch = p.store.git_delivery_status(p.task.id)?.task_branch;
    fs::write(
        &gh,
        format!(
            r#"#!/usr/bin/python3
import json, pathlib, subprocess, sys
remote = {remote}
branch = {branch}
state = pathlib.Path({state})
args = sys.argv[1:]
method = args[args.index('--method')+1]
endpoint = args[args.index('--method')+2]
if method == 'GET' and not state.exists():
    print('[]'); sys.exit(0)
sha = subprocess.check_output(['/usr/bin/git','--git-dir',remote,'rev-parse','refs/heads/'+branch],text=True).strip()
pr = {{'number':1,'html_url':'https://github.com/fixture/project/pull/1','state':'open','merged_at':None,'head':{{'ref':branch,'sha':sha,'repo':{{'full_name':'fixture/project'}}}},'base':{{'ref':'main','repo':{{'full_name':'fixture/project'}}}}}}
if method == 'POST':
    assert not state.exists(), 'duplicate PR'
    state.write_text('created once')
    sys.exit(1) # GitHub created the PR, but the response was lost.
print(json.dumps(pr if endpoint.endswith('/1') else [pr]))
"#,
            remote = serde_json::to_string(remote.to_str().unwrap())?,
            branch = serde_json::to_string(&branch)?,
            state = serde_json::to_string(state.to_str().unwrap())?
        ),
    )?;
    fs::set_permissions(&gh, fs::Permissions::from_mode(0o755))?;
    publication_response(&p)?;
    p.store.send_message(p.task.id, "publish", "PR 만들어줘")?;
    assert_eq!(
        models.advance(&mut p, &mut Host::new())?,
        flow::Status::Advanced
    );
    assert_eq!(p.store.task(p.task.id)?.state, TaskState::Completed);
    assert_eq!(p.store.workflow(p.task.id)?.unwrap().verification, original);
    let mut host = PublicationHost {
        workspace: p.workspace.clone(),
        remote,
        gh,
        approvals: 0,
    };
    let status = models.advance(&mut p, &mut host)?;
    assert!(matches!(status, flow::Status::Paused(_)));
    assert!(state.exists(), "{status:?}");
    let value = p.store.publications(p.task.id)?.pop().unwrap();
    assert!(value.permission.is_some());
    p.reopen()?;
    assert_eq!(models.advance(&mut p, &mut host)?, flow::Status::Completed);
    let restored = p.store.publication(value.id)?;
    assert_eq!(
        restored.pull_request.unwrap().url,
        "https://github.com/fixture/project/pull/1"
    );
    assert_eq!(host.approvals, 1);
    assert_eq!(p.store.report(p.task.id)?.attempts.len(), 2);
    assert_eq!(p.store.publications(p.task.id)?.len(), 1);
    assert_eq!(
        p.store
            .commands(p.task.id)?
            .iter()
            .filter(|c| c
                .publication
                .as_ref()
                .is_some_and(|v| v.step == PublicationStep::CreatePullRequest))
            .count(),
        1
    );
    let flow = p.store.workflow(p.task.id)?.unwrap();
    assert!(matches!(flow.action, flow::Action::Reply));
    assert!(flow.last_response.unwrap().contains("/pull/1"));
    Ok(())
}

#[test]
fn another_controller_can_supersede_publication_without_accepting_stale_authority() -> Result<()> {
    struct SupersedingHost<'a> {
        db: PathBuf,
        task_id: i64,
        models: &'a Models,
        revise: bool,
    }
    impl flow::Host for SupersedingHost<'_> {
        fn publication_permission(
            &mut self,
            _: &GitPublication,
        ) -> Result<Option<CommandPermission>> {
            let mut other = Store::open(&self.db)?;
            other.send_message(
                self.task_id,
                "new-intent",
                "Do not publish; just explain the result",
            )?;
            let status = flow::advance(
                &mut other,
                self.task_id,
                &self.models.clients,
                &self.models.catalog,
                &self.models.policy,
                &mut Host::new(),
            )?;
            assert_eq!(status, flow::Status::Advanced);
            assert_eq!(other.task(self.task_id)?.state, TaskState::Completed);
            if self.revise {
                // Prepare the changed scope on the second controller while the
                // first still holds its old approval prompt.
                let error = flow::advance(
                    &mut other,
                    self.task_id,
                    &self.models.clients,
                    &self.models.catalog,
                    &self.models.policy,
                    &mut Host::new(),
                )
                .unwrap_err();
                assert!(
                    error.to_string().contains("host must authorize"),
                    "{error:#}"
                );
                assert_eq!(
                    other.publications(self.task_id)?[0].request.title,
                    "Corrected title"
                );
            } else {
                assert!(matches!(
                    other.workflow(self.task_id)?.unwrap().action,
                    flow::Action::Reply
                ));
            }
            Ok(Some(CommandPermission {
                policy_revision: "fixture".into(),
                allowed: true,
                reason: "Stale answer from the first controller".into(),
            }))
        }
        fn command_permission(&mut self, _: &CommandRequest) -> Result<Option<CommandPermission>> {
            anyhow::bail!("must not execute")
        }
        fn command_stop(&mut self, _: &CommandRun) -> Result<CommandStop> {
            anyhow::bail!("must not execute")
        }
        fn cancelled(&mut self, _: flow::Active) -> Result<bool> {
            Ok(false)
        }
    }
    for revise in [false, true] {
        let (mut p, models) = fixture()?;
        publication_response(&p)?;
        p.store.send_message(p.task.id, "publish", "PR 만들어줘")?;
        assert_eq!(
            models.advance(&mut p, &mut Host::new())?,
            flow::Status::Advanced
        );
        let mut changed = match p.store.workflow(p.task.id)?.unwrap().action {
            flow::Action::Publish { request } => request,
            _ => unreachable!(),
        };
        changed.title = "Corrected title".into();
        response(
            &p,
            Provider::Codex,
            &serde_json::to_string(&flow::Decision {
                response: Some("Result explained without publishing".into()),
                plan: None,
                contribution: None,
                progress: Progress::default(),
                action: if revise {
                    flow::Action::Publish { request: changed }
                } else {
                    flow::Action::Reply
                },
            })?,
            None,
        )?;
        let mut host = SupersedingHost {
            db: p.db.clone(),
            task_id: p.task.id,
            models: &models,
            revise,
        };
        let error = models.advance(&mut p, &mut host).unwrap_err();
        assert!(
            error.to_string().contains(if revise {
                "scope changed"
            } else {
                "no longer the requested"
            }),
            "{error:#}"
        );
        assert!(p.store.commands(p.task.id)?.is_empty());
        assert!(p
            .store
            .publications(p.task.id)?
            .iter()
            .all(|p| p.permission.is_none()));
    }
    Ok(())
}

#[test]
fn durable_publication_cancellation_revokes_a_waiting_controller() -> Result<()> {
    struct CancellingHost {
        db: PathBuf,
    }
    impl flow::Host for CancellingHost {
        fn publication_permission(
            &mut self,
            value: &GitPublication,
        ) -> Result<Option<CommandPermission>> {
            Store::open(&self.db)?.cancel_publication(value.id)?;
            Ok(None)
        }
        fn command_permission(&mut self, _: &CommandRequest) -> Result<Option<CommandPermission>> {
            anyhow::bail!("must not execute")
        }
        fn command_stop(&mut self, _: &CommandRun) -> Result<CommandStop> {
            anyhow::bail!("must not execute")
        }
        fn cancelled(&mut self, _: flow::Active) -> Result<bool> {
            Ok(false)
        }
    }
    let (mut p, models) = fixture()?;
    publication_response(&p)?;
    p.store.send_message(p.task.id, "publish", "PR 만들어줘")?;
    assert_eq!(
        models.advance(&mut p, &mut Host::new())?,
        flow::Status::Advanced
    );
    let mut host = CancellingHost { db: p.db.clone() };
    assert_eq!(
        models.advance(&mut p, &mut host)?,
        flow::Status::Interrupted
    );
    assert!(p.store.commands(p.task.id)?.is_empty());
    assert!(p
        .store
        .publications(p.task.id)?
        .iter()
        .all(|p| p.cancelled && p.permission.is_none()));
    Ok(())
}
