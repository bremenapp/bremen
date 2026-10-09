use crate::{store::*, *};
use anyhow::{ensure, Context, Result};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use std::path::Component;

#[cfg(all(test, target_os = "macos"))]
mod tests;

pub(crate) const OUTPUT_LIMIT: usize = 256 * 1024;

#[cfg(target_os = "macos")]
struct CommandWorkspace {
    task_id: i64,
    workspace: std::path::PathBuf,
    team: Option<ExecutionRef>,
    checkpoint: i64,
    managed: Option<GitWorkspace>,
    identity: FileIdentity,
    revision: String,
}

#[cfg(target_os = "macos")]
fn directory_identity(path: &std::path::Path) -> Result<FileIdentity> {
    use std::os::unix::fs::MetadataExt;
    let metadata = std::fs::symlink_metadata(path)?;
    ensure!(metadata.is_dir(), "workspace identity changed");
    Ok(FileIdentity {
        device: metadata.dev(),
        inode: metadata.ino(),
    })
}

#[cfg(target_os = "macos")]
impl CommandWorkspace {
    fn checkpoint(db: &Connection, task_id: i64) -> Result<i64> {
        db.query_row(
            "SELECT id FROM checkpoints WHERE task_id=?1 ORDER BY id DESC LIMIT 1",
            [task_id],
            |row| row.get(0),
        )
        .context("missing task checkpoint")
    }

    // The durable command lease excludes other Sitta writers throughout this
    // read transaction. Scanning must not hold SQLite's database-wide writer.
    fn observe(
        db: &Connection,
        id: i64,
        ready: impl FnOnce(&CommandRun) -> Result<()>,
    ) -> Result<Self> {
        let tx = db.unchecked_transaction()?;
        let value = run(&tx, id)?;
        owns(&tx, &value)?;
        ready(&value)?;
        let task = task(&tx, value.task_id)?;
        crate::git_workspace::validate_managed(&tx, &task.workspace)?;
        ensure!(
            task.workspace.canonicalize()? == task.workspace,
            "workspace identity changed"
        );
        let identity = directory_identity(&task.workspace)?;
        let checkpoint = Self::checkpoint(&tx, task.id)?;
        let managed = crate::git_workspace::for_workspace(&tx, &task.workspace)?;
        #[cfg(test)]
        tests::during_scan(id);
        let revision = task_workspace_revision(&tx, &task.workspace)?;
        tx.commit()?;
        #[cfg(test)]
        tests::after_scan(id);
        Ok(Self {
            task_id: task.id,
            workspace: task.workspace,
            team: task.team,
            checkpoint,
            managed,
            identity,
            revision,
        })
    }

    // The caller reloads the command and checks its lease/process/cancellation
    // inside the write transaction before using this observation.
    fn validate(&self, db: &Connection, task: &Task) -> Result<()> {
        ensure!(
            task.id == self.task_id
                && task.workspace == self.workspace
                && task.team == self.team
                && Self::checkpoint(db, task.id)? == self.checkpoint
                && crate::git_workspace::for_workspace(db, &task.workspace)? == self.managed,
            "command workspace context changed during inspection"
        );
        crate::git_workspace::validate_managed(db, &task.workspace)?;
        ensure!(
            task.workspace.canonicalize()? == task.workspace
                && directory_identity(&task.workspace)? == self.identity,
            "workspace identity changed during command inspection"
        );
        Ok(())
    }
}

#[cfg(target_os = "macos")]
fn ready_to_activate(value: &CommandRun) -> Result<()> {
    ensure!(
        value.ended_ms.is_none() && value.stop_requested.is_none(),
        "command cannot launch"
    );
    let process = value
        .process
        .as_ref()
        .context("command process was not prepared")?;
    ensure!(
        process.phase == ProcessPhase::Registered && process.leader.is_some(),
        "process is not registered"
    );
    Ok(())
}

#[cfg(target_os = "macos")]
fn ready_to_finish(value: &CommandRun) -> Result<()> {
    ensure!(
        value.process.as_ref().is_none_or(|p| matches!(
            p.phase,
            ProcessPhase::NeverExecuted | ProcessPhase::GroupStopped
        )),
        "command process cleanup has not been recorded"
    );
    Ok(())
}

fn run(db: &Connection, id: i64) -> Result<CommandRun> {
    decode(db.query_row("SELECT data FROM commands WHERE id=?1", [id], |r| r.get(0))?)
}

fn save(db: &Connection, value: &CommandRun) -> Result<()> {
    db.execute(
        "UPDATE commands SET data=?2 WHERE id=?1",
        params![value.id, encode(value)?],
    )?;
    Ok(())
}

fn owns(db: &Connection, value: &CommandRun) -> Result<()> {
    let owner: i64 = db.query_row(
        "SELECT command_id FROM command_leases WHERE task_id=?1",
        [value.task_id],
        |r| r.get(0),
    )?;
    ensure!(owner == value.id, "command does not own this workspace");
    Ok(())
}

fn stream_name(stream: OutputStream) -> &'static str {
    match stream {
        OutputStream::Stdout => "stdout",
        OutputStream::Stderr => "stderr",
    }
}

fn output(db: &Connection, id: i64, stream: OutputStream) -> Result<CommandOutput> {
    Ok(db.query_row(
        "SELECT bytes,total_bytes,closed FROM command_output WHERE command_id=?1 AND stream=?2",
        params![id, stream_name(stream)],
        |r| {
            Ok(CommandOutput {
                bytes: r.get(0)?,
                total_bytes: r.get(1)?,
                closed: r.get(2)?,
            })
        },
    )?)
}

// Cancellation changes persisted state even on hosts without a Git runtime.
pub(crate) fn mark_publication_cancelled(db: &Connection, id: i64) -> Result<()> {
    let raw: String = db.query_row("SELECT data FROM publications WHERE id=?1", [id], |r| {
        r.get(0)
    })?;
    let mut value: GitPublication = decode(raw)?;
    value.cancelled = true;
    db.execute(
        "UPDATE publications SET data=?2 WHERE id=?1",
        params![id, encode(&value)?],
    )?;
    audit(db, value.task_id, None, "publication", &value)
}

pub(crate) fn stop_command(db: &rusqlite::Connection, id: i64, outcome: Outcome) -> Result<()> {
    let mut value = run(db, id)?;
    owns(db, &value)?;
    if value.stop_requested != Some(Outcome::Cancelled) {
        value.stop_requested = Some(outcome);
    }
    if value.ended_ms.is_some() && outcome == Outcome::Cancelled {
        value.outcome = Some(Outcome::Cancelled);
    }
    save(db, &value)?;
    if let Some(publication) = &value.publication {
        if outcome == Outcome::Cancelled {
            mark_publication_cancelled(db, publication.publication_id)?;
        }
    } else {
        state(
            db,
            value.task_id,
            if value.ended_ms.is_some() {
                TaskState::Blocked
            } else {
                TaskState::Stopping
            },
        )?;
    }
    audit(
        db,
        value.task_id,
        None,
        "command_stop_requested",
        &(id, value.stop_requested),
    )?;
    Ok(())
}

impl Store {
    pub fn command(&self, id: i64) -> Result<CommandRun> {
        run(&self.db, id)
    }

    pub fn commands(&self, task_id: i64) -> Result<Vec<CommandRun>> {
        self.task(task_id)?;
        let mut query = self
            .db
            .prepare("SELECT data FROM commands WHERE task_id=?1 ORDER BY id")?;
        let rows = query.query_map([task_id], |r| r.get::<_, String>(0))?;
        rows.map(|raw| decode(raw?)).collect()
    }

    pub fn command_output(&self, id: i64, stream: OutputStream) -> Result<CommandOutput> {
        output(&self.db, id, stream)
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn admit_command(
        &mut self,
        task_id: i64,
        request: CommandRequest,
        permission: &CommandPermission,
        boundary: Option<WorkflowBoundary>,
    ) -> Result<CommandRun> {
        self.admit_command_for(task_id, request, permission, boundary, None)
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn admit_command_for(
        &mut self,
        task_id: i64,
        request: CommandRequest,
        permission: &CommandPermission,
        boundary: Option<WorkflowBoundary>,
        publication: Option<(&PublicationCommand, &GitDeliveryStatus)>,
    ) -> Result<CommandRun> {
        ensure!(permission.allowed, "command execution is not allowed");
        ensure!(
            !permission.policy_revision.trim().is_empty() && !permission.reason.trim().is_empty(),
            "command permission requires a policy revision and reason"
        );
        ensure!(
            request.program.is_absolute(),
            "executable path must be absolute"
        );
        ensure!(
            request.args.len() <= 4096
                && request.args.iter().map(String::len).sum::<usize>() <= 1024 * 1024,
            "command arguments exceed the recording limit"
        );
        ensure!(
            request.directory.components().all(|c| match c {
                Component::CurDir => true,
                Component::Normal(s) => !s.eq_ignore_ascii_case(".git"),
                _ => false,
            }),
            "command directory must be relative to the workspace and outside .git"
        );
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let task = task(&tx, task_id)?;
        if let Some((command, expected)) = publication {
            crate::publication::admit(&tx, &self.path, task_id, command, expected)?;
        } else {
            ensure!(
                matches!(task.state, TaskState::Ready | TaskState::Waiting),
                "task cannot execute a command in this state"
            );
        }
        workspace_free(&tx, &task.workspace)?;
        let working_directory = task.workspace.join(&request.directory).canonicalize()?;
        ensure!(
            working_directory.is_dir() && working_directory.starts_with(&task.workspace),
            "command directory is outside the workspace"
        );
        ensure!(
            !working_directory
                .strip_prefix(&task.workspace)?
                .components()
                .any(|c| matches!(c, Component::Normal(s) if s.eq_ignore_ascii_case(".git"))),
            "command directory resolves inside .git"
        );
        let input = match latest_checkpoint(&tx, task_id)? {
            Some(value) => value,
            None => checkpoint(&tx, &task, None, Progress::default())?,
        };
        check_workflow_boundary(&tx, task_id, input.id, boundary)?;
        ensure!(
            task_workspace_revision(&tx, &task.workspace)? == input.workspace_revision,
            "workspace changed after checkpoint; explicit reconciliation required"
        );
        tx.execute(
            "INSERT INTO commands(task_id,data) VALUES(?1,'{}')",
            [task_id],
        )?;
        let value = CommandRun {
            after_attempt_id: tx
                .query_row(
                    "SELECT id FROM attempts WHERE task_id=?1 ORDER BY id DESC LIMIT 1",
                    [task_id],
                    |r| r.get(0),
                )
                .optional()?,
            id: tx.last_insert_rowid(),
            task_id,
            publication: publication.map(|(command, _)| command.clone()),
            request,
            working_directory,
            policy_revision: permission.policy_revision.clone(),
            permission_reason: permission.reason.clone(),
            input_checkpoint: input.id,
            input_revision: input.workspace_revision,
            started_ms: now()?,
            ended_ms: None,
            outcome: None,
            stop_requested: None,
            stop: None,
            process: None,
            final_revision: None,
        };
        save(&tx, &value)?;
        tx.execute(
            "INSERT INTO command_leases(workspace,task_id,command_id) VALUES(?1,?2,?3)",
            params![task.workspace.to_str(), task_id, value.id],
        )?;
        for stream in ["stdout", "stderr"] {
            tx.execute(
                "INSERT INTO command_output VALUES(?1,?2,?3,0,0)",
                params![value.id, stream, Vec::<u8>::new()],
            )?;
        }
        // A newer check, including a failed launch, must invalidate an earlier pass.
        if publication.is_none() {
            tx.execute(
                "UPDATE verifications SET valid=0 WHERE task_id=?1",
                [task_id],
            )?;
            state(&tx, task_id, TaskState::Running)?;
        }
        audit(&tx, task_id, None, "command_admitted", &value)?;
        tx.commit()?;
        Ok(value)
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn prepare_command_process(&mut self, id: i64) -> Result<ProcessRecord> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut value = run(&tx, id)?;
        owns(&tx, &value)?;
        ensure!(
            value.ended_ms.is_none() && value.stop_requested.is_none(),
            "command cannot launch"
        );
        ensure!(
            value.process.is_none(),
            "command was already prepared; recover it without replaying"
        );
        let process = ProcessRecord {
            owner: ProcessOwner::Command { command_id: id },
            phase: ProcessPhase::Preparing,
            leader: None,
            members: Vec::new(),
            exit_code: None,
            exit_signal: None,
        };
        value.process = Some(process.clone());
        save(&tx, &value)?;
        audit(
            &tx,
            value.task_id,
            None,
            "command_process_prepared",
            &process,
        )?;
        tx.commit()?;
        Ok(process)
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn save_command_process(&mut self, process: &ProcessRecord) -> Result<()> {
        let ProcessOwner::Command { command_id } = process.owner else {
            anyhow::bail!("expected a command process");
        };
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut value = run(&tx, command_id)?;
        owns(&tx, &value)?;
        let old = value
            .process
            .as_ref()
            .context("command process was not prepared")?;
        ensure!(
            old.leader.is_none() || old.leader == process.leader,
            "process identity cannot change"
        );
        if old.phase != process.phase {
            audit(
                &tx,
                value.task_id,
                None,
                "command_process_transition",
                process,
            )?;
        }
        value.process = Some(process.clone());
        save(&tx, &value)?;
        tx.commit()?;
        Ok(())
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn activate_command_process(
        &mut self,
        id: i64,
        activate: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        let observed = CommandWorkspace::observe(&self.db, id, ready_to_activate)?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut value = run(&tx, id)?;
        owns(&tx, &value)?;
        ready_to_activate(&value)?;
        let task = task(&tx, value.task_id)?;
        observed.validate(&tx, &task)?;
        if let Some(publication) = &value.publication {
            crate::publication::verify(&tx, publication.publication_id)?;
        }
        ensure!(
            task.workspace
                .join(&value.request.directory)
                .canonicalize()?
                == value.working_directory
                && observed.revision == value.input_revision,
            "workspace changed before command activation"
        );
        let process = value
            .process
            .as_mut()
            .context("command process was not prepared")?;
        activate()?;
        process.phase = ProcessPhase::Running;
        audit(
            &tx,
            value.task_id,
            None,
            "command_process_transition",
            process,
        )?;
        save(&tx, &value)?;
        tx.commit()?;
        Ok(())
    }

    /// Persist cancellation before the execution layer signals the owned group.
    pub fn request_command_stop(&mut self, id: i64, outcome: Outcome) -> Result<()> {
        ensure!(
            matches!(outcome, Outcome::Cancelled | Outcome::Failed),
            "invalid command stop outcome"
        );
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        stop_command(&tx, id, outcome)?;
        tx.commit()?;
        Ok(())
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn append_command_output(
        &mut self,
        id: i64,
        stream: OutputStream,
        bytes: &[u8],
        closed: bool,
    ) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let value = run(&tx, id)?;
        owns(&tx, &value)?;
        let mut saved = output(&tx, id, stream)?;
        ensure!(!saved.closed, "command output is already closed");
        saved.total_bytes = saved
            .total_bytes
            .checked_add(bytes.len().try_into()?)
            .context("command output counter overflow")?;
        saved.bytes.extend_from_slice(bytes);
        if saved.bytes.len() > OUTPUT_LIMIT {
            saved.bytes.drain(..saved.bytes.len() - OUTPUT_LIMIT);
        }
        tx.execute("UPDATE command_output SET bytes=?3,total_bytes=?4,closed=?5 WHERE command_id=?1 AND stream=?2", params![id,stream_name(stream),saved.bytes,saved.total_bytes,closed])?;
        tx.commit()?;
        Ok(())
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn finish_command(
        &mut self,
        id: i64,
        outcome: Outcome,
        stop: StopEvidence,
    ) -> Result<CommandRun> {
        let observed = stop
            .confirmed()
            .then(|| CommandWorkspace::observe(&self.db, id, ready_to_finish))
            .transpose()?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut value = run(&tx, id)?;
        owns(&tx, &value)?;
        let task = task(&tx, value.task_id)?;
        value.ended_ms.get_or_insert(now()?);
        value.outcome = Some(value.stop_requested.or(value.outcome).unwrap_or(outcome));
        value.stop = Some(stop.clone());
        if let Some(observed) = observed {
            ready_to_finish(&value)?;
            observed.validate(&tx, &task)?;
            let revision = observed.revision;
            let previous = latest_checkpoint(&tx, task.id)?.context("missing task checkpoint")?;
            if previous.workspace_revision != revision {
                save_checkpoint_record(&tx, &task, None, previous.progress, revision.clone())?;
                if value.publication.is_some() {
                    tx.execute(
                        "UPDATE verifications SET valid=0 WHERE task_id=?1",
                        [task.id],
                    )?;
                }
            }
            value.final_revision = Some(revision);
            tx.execute("DELETE FROM command_leases WHERE command_id=?1", [id])?;
            state(
                &tx,
                task.id,
                if value.publication.is_some() {
                    if value.final_revision.as_ref() == Some(&value.input_revision) {
                        TaskState::Completed
                    } else {
                        // Cleanup is confirmed; permit fresh artifact checks.
                        // The invalid verification still blocks old publication.
                        TaskState::Waiting
                    }
                } else if value.outcome == Some(Outcome::Cancelled) {
                    TaskState::Interrupted
                } else {
                    TaskState::Waiting
                },
            )?;
        } else if value.publication.is_none() {
            state(&tx, task.id, TaskState::Blocked)?;
        }
        save(&tx, &value)?;
        audit(&tx, task.id, None, "command_ended", &value)?;
        tx.commit()?;
        Ok(value)
    }

    /// Build verification from durable process results, never model-reported exit codes.
    /// Every check must have examined the same unchanged checkpoint. A later command
    /// supersedes this evidence even when it leaves the files unchanged.
    pub fn record_command_verification(
        &mut self,
        task_id: i64,
        command_ids: &[i64],
        verifier: &str,
    ) -> Result<i64> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let id = record_command_verification(&tx, task_id, command_ids, verifier)?;
        tx.commit()?;
        Ok(id)
    }
}

pub(crate) fn record_command_verification(
    db: &Connection,
    task_id: i64,
    command_ids: &[i64],
    verifier: &str,
) -> Result<i64> {
    ensure!(
        !command_ids.is_empty(),
        "verification requires at least one command"
    );
    let saved = latest_checkpoint(db, task_id)?.context("missing task checkpoint")?;
    let latest: i64 = db.query_row(
        "SELECT max(id) FROM commands WHERE task_id=?1",
        [task_id],
        |r| r.get(0),
    )?;
    ensure!(
        command_ids.last() == Some(&latest) && command_ids.windows(2).all(|ids| ids[0] < ids[1]),
        "verification commands must be ordered, unique, and include the latest command"
    );
    let mut checks = Vec::new();
    for id in command_ids {
        let value = run(db, *id)?;
        ensure!(
            value.task_id == task_id
                && value.publication.is_none()
                && value.ended_ms.is_some()
                && value.stop_requested.is_none()
                && matches!(value.outcome, Some(Outcome::Succeeded | Outcome::Failed))
                && value.stop.as_ref().is_some_and(StopEvidence::confirmed),
            "command did not finish with confirmed cleanup"
        );
        ensure!(
            value.input_checkpoint == saved.id
                && value.input_revision == saved.workspace_revision
                && value.final_revision.as_ref() == Some(&saved.workspace_revision),
            "command checked different artifacts or changed the workspace"
        );
        let process = value.process.context("command has no process evidence")?;
        ensure!(
            process.phase == ProcessPhase::GroupStopped && process.exit_signal.is_none(),
            "command did not exit normally"
        );
        ensure!(
            [OutputStream::Stdout, OutputStream::Stderr]
                .into_iter()
                .all(|stream| output(db, *id, stream).is_ok_and(|o| o.closed)),
            "command output is incomplete"
        );
        let mut command = vec![value
            .request
            .program
            .to_str()
            .context("command path is not UTF-8")?
            .to_owned()];
        command.extend(value.request.args);
        checks.push(CheckResult {
            command,
            exit_code: process.exit_code.context("command exit code is missing")?,
        });
    }
    let verification = Verification {
        assessment: None,
        checkpoint_id: saved.id,
        workspace_revision: saved.workspace_revision,
        verifier: verifier.into(),
        checks,
    };
    let id = insert_verification(db, task_id, &verification)?;
    audit(
        db,
        task_id,
        None,
        "verification_commands",
        &(id, command_ids),
    )?;
    Ok(id)
}
