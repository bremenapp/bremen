//! Historical publication records and provider-observed PR results.
//! Git/gh execution belongs to the lead's native tools.
use crate::{store::*, *};
use anyhow::{ensure, Context, Result};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};

fn load(db: &Connection, id: i64) -> Result<GitPublication> {
    decode(
        db.query_row("SELECT data FROM publications WHERE id=?1", [id], |r| {
            r.get(0)
        })?,
    )
}
impl Store {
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
}

/// Attach only a full, completed provider-observed command result selected
/// by the lead. It does not authorize execution or certify remote CI/completion.
pub(crate) fn accept_observation(
    db: &Connection,
    flow: &mut crate::orchestration::Workflow,
    attempt_id: i64,
    url: Option<&str>,
) -> Result<()> {
    let Some(url) = url else {
        return Ok(());
    };
    let owner = attempt(db, attempt_id)?;
    let team = crate::limits::effective_execution(db, flow.task_id)?;
    ensure!(
        owner.task_id == flow.task_id
            && team.config.orchestrator.as_deref() == Some(owner.assignment.role.as_str()),
        "only the lead can attach a PR observation"
    );
    // Query this attempt's tool records, never search prose or parse shell text.
    // Claude/Gemini may omit the exit code. A returned PR object is display
    // evidence only; accepting it never turns unknown exit status into success.
    let row: Option<(i64, String)> = db
        .query_row(
            "SELECT id,json_extract(data,'$.tool.Command.output') FROM agent_tools
         WHERE task_id=?1 AND attempt_id=?2 AND json_extract(data,'$.status')='Completed'
         AND (json_extract(data,'$.tool.Command.exit_code') IS NULL OR json_extract(data,'$.tool.Command.exit_code')=0)
         AND json_extract(data,'$.tool.Command.output_truncated')=0
         AND CASE WHEN json_valid(json_extract(data,'$.tool.Command.output'))
             THEN json_extract(json_extract(data,'$.tool.Command.output'),'$.url') END=?3
         ORDER BY id DESC LIMIT 1",
            params![flow.task_id, attempt_id, url],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let (tool_id, raw) = row.context(
        "PR URL needs a complete native command JSON result without a reported error from this lead attempt",
    )?;
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Observed {
        url: String,
        number: u64,
        state: String,
        head_ref_oid: String,
        base_ref_name: String,
    }
    let observed: Observed = serde_json::from_str(&raw)?;
    let parts: Vec<_> = observed
        .url
        .strip_prefix("https://")
        .context("PR link must use HTTPS")?
        .split('/')
        .collect();
    ensure!(
        parts.len() == 5
            && !parts[0].is_empty()
            && parts[0]
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b".-:".contains(&b))
            && [parts[1], parts[2]].iter().all(|p| !p.is_empty()
                && p.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)))
            && parts[3] == "pull"
            && parts[4].parse::<u64>()? == observed.number
            && observed.number > 0,
        "invalid observed PR link"
    );
    let state = observed.state.to_ascii_lowercase();
    ensure!(
        matches!(state.as_str(), "open" | "closed" | "merged")
            && matches!(observed.head_ref_oid.len(), 40 | 64)
            && observed.head_ref_oid.bytes().all(|b| b.is_ascii_hexdigit())
            && !observed.base_ref_name.trim().is_empty(),
        "incomplete observed PR state"
    );
    let value = PullRequestObservation {
        tool_id,
        attempt_id,
        observed_ms: now()?,
        pr: PublishedPullRequest {
            number: observed.number,
            url: observed.url,
            state,
            head_commit: observed.head_ref_oid,
            base: observed.base_ref_name,
        },
    };
    audit(
        db,
        flow.task_id,
        Some(attempt_id),
        "pull_request_observed",
        &value,
    )?;
    flow.pull_request = Some(value);
    Ok(())
}
