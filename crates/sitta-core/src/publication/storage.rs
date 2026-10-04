use super::*;
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};

pub(super) fn load(db: &Connection, id: i64) -> Result<GitPublication> {
    decode(
        db.query_row("SELECT data FROM publications WHERE id=?1", [id], |r| {
            r.get(0)
        })?,
    )
}
pub(super) fn save(db: &Connection, value: &GitPublication) -> Result<()> {
    db.execute(
        "UPDATE publications SET data=?2 WHERE id=?1",
        params![value.id, encode(value)?],
    )?;
    Ok(())
}

pub(super) fn has_step(
    db: &Connection,
    task_id: i64,
    publication_id: i64,
    step: PublicationStep,
) -> Result<bool> {
    // Any admitted attempt counts, including failed or interrupted commands.
    // Publication must inspect their effects rather than replaying them blindly.
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM commands WHERE task_id=?1 AND json_extract(data,'$.publication.publication_id')=?2 AND json_extract(data,'$.publication.step')=json_extract(?3,'$'))",
        params![task_id, publication_id, encode(&step)?],
        |r| r.get(0),
    )?)
}

fn completed(db: &Connection, task_id: i64, revision: &str) -> Result<i64> {
    ensure!(
        task(db, task_id)?.state == TaskState::Completed,
        "finish artifact verification before publication"
    );
    ensure!(
        crate::messages::pending(db, task_id)? == 0,
        "apply new user messages before publication"
    );
    let (id, raw): (i64, String) = db.query_row(
        "SELECT id,data FROM verifications WHERE task_id=?1 AND valid=1 ORDER BY id DESC LIMIT 1",
        [task_id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let verification: Verification = decode(raw)?;
    let checkpoint = latest_checkpoint(db, task_id)?.context("missing completed checkpoint")?;
    ensure!(
        (verification.checkpoint_id == checkpoint.id || retains_verification(db, task_id, id)?)
            && verification.workspace_revision == revision
            && checkpoint.workspace_revision == revision,
        "completed artifacts changed; verify them again"
    );
    Ok(id)
}

pub(crate) fn verify(db: &Connection, id: i64) -> Result<GitPublication> {
    let value = load(db, id)?;
    crate::orchestration::publication::check_intent(db, &value)?;
    ensure!(
        !value.cancelled,
        "publication was cancelled; explicitly resume it before execution"
    );
    ensure!(
        completed(db, value.task_id, &value.review.workspace_revision)? == value.verification_id,
        "publication verification was superseded"
    );
    Ok(value)
}

pub(crate) fn admit(
    db: &Connection,
    path: &Path,
    task_id: i64,
    command: &PublicationCommand,
    expected: &GitDeliveryStatus,
) -> Result<()> {
    let value = verify(db, command.publication_id)?;
    ensure!(
        value.task_id == task_id && expected.task_id == task_id,
        "publication belongs to a different task"
    );
    ensure!(
        expected.workspace_revision == value.review.workspace_revision,
        "publication artifacts changed"
    );
    ensure!(
        crate::git_workspace::delivery::read(db, path, task_id)? == *expected,
        "Git state changed before publication command admission"
    );
    Ok(())
}

impl Store {
    /// Freeze a local review and destination for a completed task. This records
    /// intent only; publish() still asks the trusted host to authorize commands.
    pub fn prepare_publication(
        &mut self,
        expected: &GitDeliveryStatus,
        request: PublicationRequest,
    ) -> Result<GitPublication> {
        validate_request(&request)?;
        // A publisher may be waiting for command permission before it has a
        // command record. Do not replace the scope held by that live runner.
        let _claim = crate::git_workspace::Lock::at(&self.path.with_extension("publication-lock"))?;
        self.check_git_delivery_status(expected)?;
        let (tree, revision) = self.publication_tree(expected.task_id)?;
        ensure!(
            revision == expected.workspace_revision,
            "publication review is stale"
        );
        let remote = self.publication_metadata(
            expected.task_id,
            &["remote", "get-url", "--push", "--all", &request.remote],
            true,
        )?;
        let urls: Vec<_> = std::str::from_utf8(&remote)?.lines().collect();
        ensure!(
            urls.len() == 1,
            "publication requires one explicit push destination"
        );
        let remote_url = urls[0].to_owned();
        let repository = github_repository(&remote_url)?;
        self.check_git_delivery_status(expected)?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let verification_id = completed(&tx, expected.task_id, &expected.workspace_revision)?;
        workspace_free(&tx, &expected.workspace)?;
        if let Some(id) = tx
            .query_row(
                "SELECT id FROM publications WHERE task_id=?1 AND verification_id=?2",
                params![expected.task_id, verification_id],
                |r| r.get::<_, i64>(0),
            )
            .optional()?
        {
            let mut saved = load(&tx, id)?;
            if saved.request == request && saved.remote_url == remote_url {
                return Ok(saved);
            }
            let started: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM commands WHERE task_id=?1 AND json_extract(data,'$.publication.publication_id')=?2)",
                params![expected.task_id, id],
                |row| row.get(0),
            )?;
            ensure!(
                saved.permission.is_none()
                    && saved.commit.is_none()
                    && saved.committed_review.is_none()
                    && saved.pull_request.is_none()
                    && !started,
                "approved or started publication scope cannot change; inspect and resume it"
            );
            saved.request = request;
            saved.review = expected.clone();
            saved.tree = tree;
            saved.remote_url = remote_url;
            saved.repository = repository;
            saved.last_error = None;
            // Preserve cancellation until the host explicitly resumes.
            save(&tx, &saved)?;
            audit(&tx, saved.task_id, None, "publication", &saved)?;
            tx.commit()?;
            return Ok(saved);
        }
        tx.execute(
            "INSERT INTO publications(task_id,verification_id,data) VALUES(?1,?2,'{}')",
            params![expected.task_id, verification_id],
        )?;
        let value = GitPublication {
            id: tx.last_insert_rowid(),
            task_id: expected.task_id,
            verification_id,
            request,
            review: expected.clone(),
            tree,
            remote_url,
            repository,
            commit: None,
            committed_review: None,
            pull_request: None,
            cancelled: false,
            last_error: None,
            permission: None,
        };
        save(&tx, &value)?;
        audit(&tx, value.task_id, None, "publication", &value)?;
        tx.commit()?;
        Ok(value)
    }

    /// Retain approval only for the scope the trusted application displayed.
    pub fn authorize_publication(
        &mut self,
        expected: &GitPublication,
        permission: CommandPermission,
    ) -> Result<()> {
        ensure!(
            permission.allowed
                && !permission.policy_revision.trim().is_empty()
                && !permission.reason.trim().is_empty(),
            "publication permission is missing"
        );
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut value = verify(&tx, expected.id)?;
        ensure!(
            value.task_id == expected.task_id
                && value.verification_id == expected.verification_id
                && value.request == expected.request
                && value.review == expected.review
                && value.tree == expected.tree
                && value.remote_url == expected.remote_url
                && value.repository == expected.repository,
            "publication scope changed; review it before approving"
        );
        value.permission = Some(permission);
        save(&tx, &value)?;
        audit(&tx, value.task_id, None, "publication_authorized", &value)?;
        tx.commit()?;
        Ok(())
    }

    pub fn publication(&self, id: i64) -> Result<GitPublication> {
        load(&self.db, id)
    }

    pub fn publications(&self, task_id: i64) -> Result<Vec<GitPublication>> {
        self.task(task_id)?;
        let mut query = self
            .db
            .prepare("SELECT data FROM publications WHERE task_id=?1 ORDER BY id")?;
        let rows = query.query_map([task_id], |r| r.get::<_, String>(0))?;
        rows.map(|raw| decode(raw?)).collect()
    }

    pub fn cancel_publication(&mut self, id: i64) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        crate::command_store::mark_publication_cancelled(&tx, id)?;
        let value = load(&tx, id)?;
        crate::orchestration::publication::cancel_linked_intent(&tx, &value)?;
        if let Some(command_id) = tx
            .query_row(
                "SELECT command_id FROM command_leases WHERE task_id=?1",
                [value.task_id],
                |r| r.get::<_, i64>(0),
            )
            .optional()?
        {
            let run: CommandRun = decode(tx.query_row(
                "SELECT data FROM commands WHERE id=?1",
                [command_id],
                |r| r.get(0),
            )?)?;
            if run
                .publication
                .as_ref()
                .is_some_and(|p| p.publication_id == id)
            {
                crate::command_store::stop_command(&tx, command_id, Outcome::Cancelled)?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Explicit resume only clears cancellation. Writer cleanup and all command
    /// permissions must still be established afresh by the trusted caller.
    pub fn resume_publication(&mut self, id: i64) -> Result<()> {
        self.resume_publication_at(id, None)
    }

    pub(crate) fn resume_publication_at(
        &mut self,
        id: i64,
        workflow_revision: Option<i64>,
    ) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut value = load(&tx, id)?;
        if let Some(revision) = workflow_revision {
            crate::orchestration::publication::check_revision(&tx, value.task_id, revision)?;
        }
        workspace_free(&tx, &value.review.workspace)?;
        completed(&tx, value.task_id, &value.review.workspace_revision)?;
        value.cancelled = false;
        save(&tx, &value)?;
        audit(&tx, value.task_id, None, "publication", &value)?;
        tx.commit()?;
        Ok(())
    }
}
