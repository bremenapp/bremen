//! Publish completed managed tasks through Git and the authenticated GitHub CLI.
//! Local verification, command cleanup and remote observations remain distinct.
//! Reopening never executes this workflow; publish() is an explicit host action.
mod storage;

use crate::{
    commands::RunningCommand,
    orchestration::{Active, Host},
    store::*,
    *,
};
use anyhow::{bail, ensure, Context, Result};
use rusqlite::TransactionBehavior;
use serde_json::{json, Value};
use std::{io::Write, path::Path, time::Duration};
pub(crate) use storage::{admit, verify};

pub(crate) fn validate_request(request: &PublicationRequest) -> Result<()> {
    for (label, value, limit) in [
        ("remote", request.remote.as_str(), 256),
        ("base", request.base.as_str(), 1024),
        ("commit message", request.commit_message.as_str(), 64 * 1024),
        ("PR title", request.title.as_str(), 256),
        ("PR body", request.body.as_str(), 64 * 1024),
    ] {
        ensure!(
            value.len() <= limit
                && !value.contains('\0')
                && (label == "PR body" || !value.trim().is_empty()),
            "invalid publication {label}"
        );
    }
    ensure!(
        !request.remote.starts_with('-') && !request.remote.contains(['\r', '\n']),
        "invalid Git remote name"
    );
    ensure!(
        !request.base.starts_with('-') && !request.base.contains(['\r', '\n']),
        "invalid PR base branch"
    );
    Ok(())
}

fn github_repository(url: &str) -> Result<String> {
    let value = url
        .strip_prefix("https://github.com/")
        .or_else(|| url.strip_prefix("git@github.com:"))
        .or_else(|| url.strip_prefix("ssh://git@github.com/"))
        .context("publication currently requires a github.com HTTPS or SSH push destination")?;
    let value = value.strip_suffix(".git").unwrap_or(value);
    let parts: Vec<_> = value.split('/').collect();
    ensure!(
        parts.len() == 2
            && parts.iter().all(|s| !s.is_empty()
                && *s != "."
                && *s != ".."
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))),
        "invalid GitHub repository destination"
    );
    Ok(value.to_string())
}

fn oid(raw: &[u8]) -> Result<String> {
    let text = std::str::from_utf8(raw)?.trim();
    ensure!(
        [40, 64].contains(&text.len()) && text.bytes().all(|b| b.is_ascii_hexdigit()),
        "invalid Git commit or tree identity"
    );
    Ok(text.to_string())
}
fn encode_query(value: &str) -> String {
    value
        .bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

struct Runner<'a, H> {
    store: &'a mut Store,
    host: &'a mut H,
    gh: &'a Path,
    value: GitPublication,
}
impl<H: Host> Runner<'_, H> {
    fn persist(&mut self) -> Result<()> {
        let tx = self
            .store
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        // Another controller can save approval while command permission is pending.
        let current = storage::load(&tx, self.value.id)?;
        self.value.cancelled = current.cancelled;
        self.value.permission = current.permission;
        storage::save(&tx, &self.value)?;
        audit(&tx, self.value.task_id, None, "publication", &self.value)?;
        tx.commit()?;
        Ok(())
    }
    fn cancelled(&mut self, active: Active) -> Result<bool> {
        if self.store.publication(self.value.id)?.cancelled || self.host.cancelled(active)? {
            self.store.cancel_publication(self.value.id)?;
            return Ok(true);
        }
        Ok(false)
    }
    fn status(&mut self) -> Result<GitDeliveryStatus> {
        verify(&self.store.db, self.value.id)?;
        let status = self.store.git_delivery_status(self.value.task_id)?;
        if let Some(committed) = &self.value.committed_review {
            ensure!(
                status == *committed,
                "Git state changed after the publication commit; inspect it before resuming"
            );
        }
        ensure!(
            status.workspace_revision == self.value.review.workspace_revision,
            "completed files changed; verify them before publication"
        );
        ensure!(
            status.branch.as_deref() == Some(&self.value.review.task_branch)
                && !status.operation_in_progress
                && !status.changes.iter().any(|f| f.conflicted),
            "publication requires the task branch without conflicts or an unfinished Git operation"
        );
        Ok(status)
    }
    fn has_step(&self, step: PublicationStep) -> Result<bool> {
        Ok(self.store.commands(self.value.task_id)?.iter().any(|c| {
            c.publication
                .as_ref()
                .is_some_and(|p| p.publication_id == self.value.id && p.step == step)
        }))
    }
    fn local(&self, args: &[&str]) -> Result<Vec<u8>> {
        let mut command = vec!["--no-replace-objects"];
        command.extend_from_slice(args);
        self.store
            .publication_metadata(self.value.task_id, &command, false)
    }
    fn git(&self, args: &[&str], network: bool) -> Result<CommandRequest> {
        let mut values = vec![
            "--no-replace-objects".into(),
            "--git-dir".into(),
            self.value
                .review
                .workspace
                .join(".git")
                .to_str()
                .context("Git path must be UTF-8")?
                .into(),
            "--work-tree".into(),
            self.value
                .review
                .workspace
                .to_str()
                .context("Git path must be UTF-8")?
                .into(),
        ];
        for setting in [
            "core.hooksPath=/dev/null",
            "core.fsmonitor=false",
            "core.untrackedCache=false",
            "core.splitIndex=false",
            "core.autocrlf=false",
            "core.filemode=true",
            "core.sparseCheckout=false",
            "core.sparseCheckoutCone=false",
            "core.attributesFile=/dev/null",
            "gc.auto=0",
            "maintenance.auto=false",
        ] {
            values.extend(["-c".into(), setting.into()]);
        }
        if !network {
            values.extend(["-c".into(), "protocol.allow=never".into()]);
        }
        values.extend(self.store.publication_filters(self.value.task_id)?);
        values.extend(args.iter().map(|s| (*s).into()));
        Ok(CommandRequest {
            program: "/usr/bin/git".into(),
            args: values,
            directory: ".".into(),
        })
    }
    fn gh(&self, args: &[&str]) -> CommandRequest {
        CommandRequest {
            program: self.gh.into(),
            args: args.iter().map(|s| (*s).into()).collect(),
            directory: ".".into(),
        }
    }
    fn run(
        &mut self,
        step: PublicationStep,
        request: CommandRequest,
        expected: &GitDeliveryStatus,
    ) -> Result<Vec<u8>> {
        let permission = loop {
            ensure!(
                !self.cancelled(Active::Task(self.value.task_id))?,
                "publication cancelled"
            );
            if let Some(permission) = self.host.command_permission(&request)? {
                break permission;
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        let command = PublicationCommand {
            publication_id: self.value.id,
            step,
        };
        ensure!(
            !self.cancelled(Active::Task(self.value.task_id))?,
            "publication cancelled before command admission"
        );
        let mut running = RunningCommand::start_publication(
            self.store,
            &command,
            expected,
            request,
            &permission,
        )?;
        let id = running.id();
        loop {
            if self.cancelled(Active::Command(id))? {
                let stopped = running.settle(self.store)?;
                let evidence = self.host.command_stop(&stopped)?;
                running.cancel(self.store, evidence)?;
                bail!("publication cancelled; inspect remote results before resuming");
            }
            if running.poll(self.store, Duration::from_millis(50))? {
                break;
            }
        }
        let stopped = running.settle(self.store)?;
        let evidence = self.host.command_stop(&stopped)?;
        let result = running.finish(self.store, evidence)?;
        ensure!(
            result.stop.as_ref().is_some_and(StopEvidence::confirmed),
            "publication command {id} requires writer cleanup before resuming"
        );
        ensure!(result.outcome == Some(Outcome::Succeeded), "publication command {id} failed; inspect its saved output and reconcile before retrying");
        ensure!(
            result.final_revision.as_ref() == Some(&self.value.review.workspace_revision),
            "publication command changed the verified files"
        );
        let out = self.store.command_output(id, OutputStream::Stdout)?;
        ensure!(
            out.closed && !out.truncated(),
            "publication command response is incomplete"
        );
        Ok(out.bytes)
    }
    fn index_tree(&mut self, status: &GitDeliveryStatus) -> Result<String> {
        let request = self.git(&["write-tree"], false)?;
        oid(&self.run(PublicationStep::Inspect, request, status)?)
    }
    fn commit(&mut self) -> Result<()> {
        let mut status = self.status()?;
        if let Some(commit) = &self.value.commit {
            ensure!(
                status.head_commit == *commit,
                "task HEAD changed after the publication commit"
            );
            return Ok(());
        }
        if status.head_commit == self.value.review.head_commit {
            if status != self.value.review {
                ensure!(
                    self.has_step(PublicationStep::Stage)?
                        && self.index_tree(&status)? == self.value.tree,
                    "Git review changed before publication; inspect the index before retrying"
                );
            }
            let head_tree = oid(&self.local(&[
                "rev-parse",
                "--verify",
                &format!("{}^{{tree}}", status.head_commit),
            ])?)?;
            if head_tree == self.value.tree {
                self.value.committed_review = Some(status.clone());
                self.value.commit = Some(status.head_commit);
                return self.persist();
            }
            let stage = self.git(&["add", "--all", "--", "."], false)?;
            self.run(PublicationStep::Stage, stage, &status)?;
            status = self.status()?;
            ensure!(status.head_commit == self.value.review.head_commit && self.index_tree(&status)? == self.value.tree, "staged tree differs from the verified working files; inspect index flags and staging before retrying");
            let commit = self.git(
                &[
                    "commit",
                    "--cleanup=verbatim",
                    "-m",
                    &self.value.request.commit_message,
                ],
                false,
            )?;
            self.run(PublicationStep::Commit, commit, &status)?;
            status = self.status()?;
        }
        ensure!(
            self.has_step(PublicationStep::Commit)?,
            "task HEAD changed before publication committed"
        );
        let raw = self.local(&["cat-file", "commit", &status.head_commit])?;
        let raw = std::str::from_utf8(&raw)?;
        let (headers, message) = raw.split_once("\n\n").context("invalid created commit")?;
        let parents: Vec<_> = headers
            .lines()
            .filter_map(|s| s.strip_prefix("parent "))
            .collect();
        let tree = headers.lines().find_map(|s| s.strip_prefix("tree "));
        ensure!(
            parents == [self.value.review.head_commit.as_str()]
                && tree == Some(self.value.tree.as_str())
                && message.trim_end_matches('\n')
                    == self.value.request.commit_message.trim_end_matches('\n'),
            "HEAD does not match the intended publication commit; do not replay the commit"
        );
        self.value.committed_review = Some(status.clone());
        self.value.commit = Some(status.head_commit);
        self.persist()
    }
    fn api(&mut self, endpoint: &str) -> Result<Value> {
        let status = self.status()?;
        let request = self.gh(&[
            "api",
            "--hostname",
            "github.com",
            "--method",
            "GET",
            endpoint,
        ]);
        Ok(serde_json::from_slice(&self.run(
            PublicationStep::Inspect,
            request,
            &status,
        )?)?)
    }
    fn parse_pr(&self, value: &Value, exact_commit: bool) -> Result<PublishedPullRequest> {
        let number = value["number"].as_u64().context("missing PR number")?;
        let url = value["html_url"].as_str().context("missing PR URL")?;
        let commit = value["head"]["sha"]
            .as_str()
            .context("missing PR head commit")?;
        ensure!(
            url.eq_ignore_ascii_case(&format!(
                "https://github.com/{}/pull/{number}",
                self.value.repository
            )) && value["head"]["repo"]["full_name"]
                .as_str()
                .is_some_and(|s| s.eq_ignore_ascii_case(&self.value.repository))
                && value["base"]["repo"]["full_name"]
                    .as_str()
                    .is_some_and(|s| s.eq_ignore_ascii_case(&self.value.repository))
                && value["head"]["ref"].as_str() == Some(&self.value.review.task_branch)
                && value["base"]["ref"].as_str() == Some(&self.value.request.base),
            "PR does not match the admitted repository and branches"
        );
        oid(commit.as_bytes())?;
        ensure!(
            !exact_commit || Some(commit) == self.value.commit.as_deref(),
            "PR has not observed the publication commit"
        );
        let state = match value["state"].as_str() {
            Some("open") => "open",
            Some("closed") if value["merged_at"].is_string() => "merged",
            Some("closed") => "closed",
            _ => bail!("unknown PR state"),
        };
        Ok(PublishedPullRequest {
            number,
            url: url.into(),
            state: state.into(),
            head_commit: commit.into(),
            base: self.value.request.base.clone(),
        })
    }
    fn find_pr(&mut self) -> Result<Option<PublishedPullRequest>> {
        if let Some(pr) = &self.value.pull_request {
            let endpoint = format!("repos/{}/pulls/{}", self.value.repository, pr.number);
            let raw = self.api(&endpoint)?;
            return Ok(Some(self.parse_pr(&raw, false)?));
        }
        let owner = self.value.repository.split('/').next().unwrap();
        let endpoint = format!(
            "repos/{}/pulls?state=all&head={}&base={}&per_page=100",
            self.value.repository,
            encode_query(&format!("{owner}:{}", self.value.review.task_branch)),
            encode_query(&self.value.request.base)
        );
        let raw = self.api(&endpoint)?;
        let rows = raw.as_array().context("invalid PR list response")?;
        ensure!(rows.len() <= 1, "multiple existing PRs match this task branch; select the intended PR before publication");
        rows.first().map(|r| self.parse_pr(r, false)).transpose()
    }
    fn remote_head(&mut self) -> Result<Option<String>> {
        let status = self.status()?;
        let branch = format!("refs/heads/{}", self.value.review.task_branch);
        let request = self.git(
            &["ls-remote", "--refs", "--", &self.value.remote_url, &branch],
            true,
        )?;
        let raw = self.run(PublicationStep::Inspect, request, &status)?;
        let text = std::str::from_utf8(&raw)?;
        let rows: Vec<_> = text.lines().collect();
        ensure!(rows.len() <= 1, "ambiguous remote branch response");
        rows.first()
            .map(|r| {
                let (commit, reference) = r
                    .split_once('\t')
                    .context("invalid remote branch response")?;
                ensure!(reference == branch, "remote returned a different branch");
                oid(commit.as_bytes())
            })
            .transpose()
    }
    fn publish(&mut self) -> Result<()> {
        self.commit()?;
        let existing = self.find_pr()?;
        if let Some(pr) = &existing {
            if pr.state != "open" {
                ensure!(
                    Some(&pr.head_commit) == self.value.commit.as_ref(),
                    "existing PR is closed; inspect it before publishing more changes"
                );
                self.value.pull_request = existing;
                return self.persist();
            }
        }
        if self.remote_head()?.as_ref() != self.value.commit.as_ref() {
            let status = self.status()?;
            ensure!(
                Some(&status.head_commit) == self.value.commit.as_ref(),
                "task HEAD changed before push"
            );
            let request = self.git(
                &[
                    "push",
                    "--porcelain",
                    "--no-verify",
                    "--no-follow-tags",
                    "--",
                    &self.value.remote_url,
                    &format!(
                        "{}:refs/heads/{}",
                        self.value.commit.as_ref().unwrap(),
                        self.value.review.task_branch
                    ),
                ],
                true,
            )?;
            self.run(PublicationStep::Push, request, &status)?;
            ensure!(
                self.remote_head()?.as_ref() == self.value.commit.as_ref(),
                "remote branch does not match the publication commit"
            );
        }
        let pr = if let Some(pr) = existing {
            let endpoint = format!("repos/{}/pulls/{}", self.value.repository, pr.number);
            let raw = self.api(&endpoint)?;
            self.parse_pr(&raw, true)?
        } else {
            // Requery on every resume, including a lost create response. GitHub
            // also rejects a second open PR for this same repository/head/base.
            let mut body = tempfile::NamedTempFile::new_in(self.store.path.parent().unwrap())?;
            serde_json::to_writer(
                &mut body,
                &json!({"title":self.value.request.title,"body":self.value.request.body,"head":self.value.review.task_branch,"base":self.value.request.base}),
            )?;
            body.flush()?;
            let endpoint = format!("repos/{}/pulls", self.value.repository);
            let request = self.gh(&[
                "api",
                "--hostname",
                "github.com",
                "--method",
                "POST",
                &endpoint,
                "--input",
                body.path()
                    .to_str()
                    .context("PR input path must be UTF-8")?,
            ]);
            let status = self.status()?;
            let raw: Value = serde_json::from_slice(&self.run(
                PublicationStep::CreatePullRequest,
                request,
                &status,
            )?)?;
            self.parse_pr(&raw, true)?
        };
        self.value.pull_request = Some(pr);
        self.persist()
    }
}

/// Execute or reconcile a prepared publication. Host permission is requested
/// for each exact command; hosts may reuse already established user authority.
/// The host must provide fresh writer cleanup evidence. Cancellation is sticky;
/// resume_publication explicitly clears it after cleanup. No model is invoked.
pub fn publish(
    store: &mut Store,
    id: i64,
    gh: &Path,
    host: &mut impl Host,
) -> Result<GitPublication> {
    ensure!(
        gh.is_absolute() && gh.is_file(),
        "GitHub CLI must be an existing absolute executable path"
    );
    let _claim = crate::git_workspace::Lock::at(&store.path.with_extension("publication-lock"))?;
    let value = verify(&store.db, id)?;
    ensure!(
        value.request.base != value.review.task_branch,
        "publication head and base must differ"
    );
    let mut runner = Runner {
        store,
        host,
        gh,
        value,
    };
    let result = runner.publish();
    runner.value.last_error = result.as_ref().err().map(|e| format!("{e:#}"));
    runner.persist()?;
    result?;
    Ok(runner.value)
}
