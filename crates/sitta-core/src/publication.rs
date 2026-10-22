//! Provider-observed PR results attached by the lead from any role's commands.
//! Git/gh execution belongs to the lead's native tools.
use crate::{store::*, *};
use anyhow::{ensure, Context, Result};
use rusqlite::{params, Connection};

/// Record every complete PR object observed in this task's native command
/// results since the last refresh, one entry per URL. No prose is parsed and
/// this does not authorize publication.
pub(crate) fn refresh_observation(
    db: &Connection,
    flow: &mut crate::orchestration::Workflow,
    attempt_id: i64,
) -> Result<()> {
    // Tool ids only grow, so outputs already recorded are never read or
    // re-stamped again.
    let seen = flow
        .pull_requests
        .iter()
        .map(|o| o.tool_id)
        .max()
        .unwrap_or(0);
    let mut stmt = db.prepare(
        "SELECT id,json_extract(json_extract(data,'$.tool.Command.output'),'$.url'),
         json_extract(data,'$.tool.Command.output') FROM agent_tools
         WHERE task_id=?1 AND id>?2 AND json_extract(data,'$.status')='Completed'
         AND (json_extract(data,'$.tool.Command.exit_code') IS NULL OR json_extract(data,'$.tool.Command.exit_code')=0)
         AND json_extract(data,'$.tool.Command.output_truncated')=0
         AND CASE WHEN json_valid(json_extract(data,'$.tool.Command.output'))
             THEN json_extract(json_extract(data,'$.tool.Command.output'),'$.url') END IS NOT NULL
         ORDER BY id",
    )?;
    let rows = stmt
        .query_map(params![flow.task_id, seen], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (i, (tool_id, url, raw)) in rows.iter().enumerate() {
        // Only the newest output per URL in this batch is recorded, as before.
        if rows[i + 1..].iter().any(|(_, later, _)| later == url) {
            continue;
        }
        // An unrelated JSON object is not a PR observation. Its command still
        // remains in the timeline with its original result.
        let _ = accept_observation(db, flow, attempt_id, *tool_id, raw);
    }
    Ok(())
}

/// Attach only a full, completed provider-observed command result. It does not
/// authorize execution or certify remote CI/completion.
fn accept_observation(
    db: &Connection,
    flow: &mut crate::orchestration::Workflow,
    attempt_id: i64,
    tool_id: i64,
    raw: &str,
) -> Result<()> {
    let owner = attempt(db, attempt_id)?;
    let crew = crate::limits::effective_execution(db, flow.task_id)?;
    ensure!(
        owner.task_id == flow.task_id
            && crew.config.orchestrator.as_deref() == Some(owner.assignment.role.as_str()),
        "only the lead can attach a PR observation"
    );
    // The rows come from this task's tool records from any role, since the role
    // that opened the PR usually checked it; never search prose or parse shell
    // text. Claude/Antigravity may omit the exit code. A returned PR object is
    // display evidence only; accepting it never turns unknown exit status into success.
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Observed {
        url: String,
        number: u64,
        state: String,
        head_ref_oid: String,
        base_ref_name: String,
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        additions: Option<u64>,
        #[serde(default)]
        deletions: Option<u64>,
    }
    let observed: Observed = serde_json::from_str(raw)?;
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
            title: observed
                .title
                .map(|t| t.trim().to_owned())
                .filter(|t| !t.is_empty()),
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
    // Same URL, same PR: refresh it in place so it keeps its creation order.
    match flow
        .pull_requests
        .iter_mut()
        .find(|o| o.pr.url == value.pr.url)
    {
        Some(old) => *old = value,
        None => flow.pull_requests.push(value),
    }
    Ok(())
}
