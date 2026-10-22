//! Provider-observed PR results attached by the lead from any role's commands.
//! Git/gh execution belongs to the lead's native tools.
use crate::{store::*, *};
use anyhow::{ensure, Context, Result};
use rusqlite::{params, Connection, OptionalExtension};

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
    let crew = crate::limits::effective_execution(db, flow.task_id)?;
    ensure!(
        owner.task_id == flow.task_id
            && crew.config.orchestrator.as_deref() == Some(owner.assignment.role.as_str()),
        "only the lead can attach a PR observation"
    );
    // Query this task's tool records from any role, since the role that opened
    // the PR usually checked it; never search prose or parse shell text.
    // Claude/Antigravity may omit the exit code. A returned PR object is display
    // evidence only; accepting it never turns unknown exit status into success.
    let row: Option<(i64, String)> = db
        .query_row(
            "SELECT id,json_extract(data,'$.tool.Command.output') FROM agent_tools
         WHERE task_id=?1 AND json_extract(data,'$.status')='Completed'
         AND (json_extract(data,'$.tool.Command.exit_code') IS NULL OR json_extract(data,'$.tool.Command.exit_code')=0)
         AND json_extract(data,'$.tool.Command.output_truncated')=0
         AND CASE WHEN json_valid(json_extract(data,'$.tool.Command.output'))
             THEN json_extract(json_extract(data,'$.tool.Command.output'),'$.url') END=?2
         ORDER BY id DESC LIMIT 1",
            params![flow.task_id, url],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let (tool_id, raw) = row.context(
        "PR URL needs a complete native command JSON result without a reported error from this task",
    )?;
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Observed {
        url: String,
        number: u64,
        state: String,
        head_ref_oid: String,
        base_ref_name: String,
        title: Option<String>,
        additions: Option<u64>,
        deletions: Option<u64>,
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
        // Reattaching a saved tool result is not a fresh GitHub observation.
        observed_ms: flow
            .pull_requests
            .iter()
            .find(|saved| saved.tool_id == tool_id)
            .map_or_else(now, |saved| Ok(saved.observed_ms))?,
        pr: PublishedPullRequest {
            number: observed.number,
            url: observed.url,
            state,
            head_commit: observed.head_ref_oid,
            base: observed.base_ref_name,
            title: observed.title.filter(|t| !t.trim().is_empty()),
            additions: observed.additions,
            deletions: observed.deletions,
        },
    };
    audit(
        db,
        flow.task_id,
        Some(attempt_id),
        "pull_request_observed",
        &value,
    )?;
    // A task can open several PRs; observing one again replaces its entry.
    match flow
        .pull_requests
        .iter_mut()
        .find(|saved| saved.pr.url == value.pr.url)
    {
        Some(saved) => *saved = value,
        None => flow.pull_requests.push(value),
    }
    Ok(())
}
