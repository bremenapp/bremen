//! Provider-observed PR results attached by the lead from any role's commands.
//! Git/gh execution belongs to the lead's native tools, except Open PR of a
//! task where one role works alone (`git_workspace::pull_request_plan`),
//! whose PR this module's parser reads the same way, and the one merge-time
//! lookup per merged PR whose observed output carried no time. That lookup
//! keeps its answer apart from the workflow, so a working task never
//! conflicts with it.
use crate::store;
use crate::{PublishedPullRequest, PullRequestObservation};
use anyhow::{ensure, Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use time::format_description::well_known::Rfc3339;
use time::OffsetDateTime;

/// Fields `gh pr view` and `gh pr list` give, the ones Bremen observes from
/// a role's own `gh` output.
pub(crate) const PR_FIELDS: &str =
    "url,number,state,headRefOid,baseRefName,title,additions,deletions,mergedAt,isDraft";

/// GitHub's merge time Bremen looked up for a merged PR, by URL. A row with no
/// time means the lookup failed and is not tried again.
pub(crate) fn install(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS pull_request_merge_times(url TEXT PRIMARY KEY NOT NULL, merged_ms INTEGER)",
    )?;
    Ok(())
}

/// The merge time a lookup found for `url`, if any.
pub(crate) fn looked_up_merge_time(db: &Connection, url: &str) -> Result<Option<i64>> {
    Ok(db
        .prepare_cached("SELECT merged_ms FROM pull_request_merge_times WHERE url=?1")?
        .query_row([url], |r| r.get(0))
        .optional()?
        .flatten())
}

/// The time in `gh pr view <url> --json mergedAt` output; none for anything else.
pub(crate) fn merge_time_from(output: &str) -> Option<i64> {
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Merged {
        merged_at: Option<String>,
    }
    serde_json::from_str::<Merged>(output)
        .ok()?
        .merged_at
        .as_deref()
        .and_then(merged_ms)
}

fn merged_ms(at: &str) -> Option<i64> {
    OffsetDateTime::parse(at, &Rfc3339)
        .ok()
        .map(|at| (at.unix_timestamp_nanos() / 1_000_000) as i64)
        .filter(|ms| *ms > 0)
}

impl store::Store {
    /// Whether Bremen already looked up this PR's merge time, found or not.
    pub fn merge_time_looked_up(&self, url: &str) -> Result<bool> {
        Ok(self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM pull_request_merge_times WHERE url=?1)",
            [url],
            |r| r.get(0),
        )?)
    }

    /// Keep a lookup's answer; the first one stays.
    pub fn record_merge_time(&self, url: &str, merged_ms: Option<i64>) -> Result<()> {
        self.db.execute(
            "INSERT OR IGNORE INTO pull_request_merge_times VALUES(?1,?2)",
            params![url, merged_ms],
        )?;
        Ok(())
    }
}

/// Record every complete PR object observed in this task's native command
/// results since the last refresh, one entry per URL. No prose is parsed and
/// this does not authorize publication.
pub(crate) fn refresh_observation(
    db: &Connection,
    flow: &mut crate::orchestration::Workflow,
    attempt_id: i64,
) -> Result<()> {
    // A tool id is taken when its command starts, so a command that started
    // earlier can end later. Read from the last point below which every
    // command had ended, and move that point only up to the oldest one still
    // running. A command of an ended attempt never changes again.
    let seen = flow.observed_through;
    let through: i64 = db.query_row(
        "SELECT coalesce((SELECT min(t.id)-1 FROM agent_tools t INDEXED BY agent_tools_running
             JOIN attempts a ON a.id=t.attempt_id WHERE t.task_id=?1 AND t.id>?2
             AND json_extract(t.data,'$.status')='Running' AND json_extract(a.data,'$.ended_ms') IS NULL),
             (SELECT max(id) FROM agent_tools WHERE task_id=?1),?2)",
        params![flow.task_id, seen],
        |r| r.get(0),
    )?;
    let mut stmt = db.prepare(
        "SELECT id,json_extract(data,'$.tool.Command.output') FROM agent_tools
         WHERE task_id=?1 AND id>?2 AND json_extract(data,'$.status')='Completed'
         AND (json_extract(data,'$.tool.Command.exit_code') IS NULL OR json_extract(data,'$.tool.Command.exit_code')=0)
         AND json_extract(data,'$.tool.Command.output_truncated')=0
         AND CASE WHEN json_valid(json_extract(data,'$.tool.Command.output'))
             THEN json_extract(json_extract(data,'$.tool.Command.output'),'$.url') END IS NOT NULL
         ORDER BY coalesce(json_extract(data,'$.ended_ms'),0),id",
    )?;
    let rows = stmt
        .query_map(params![flow.task_id, seen], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if !rows.is_empty() {
        let owner = store::attempt(db, attempt_id)?;
        let crew = crate::limits::effective_execution(db, flow.task_id)?;
        if owner.task_id != flow.task_id
            || crew.config.orchestrator.as_deref() != Some(owner.assignment.role.as_str())
        {
            // Only the lead attaches PR observations, so another role's
            // refresh leaves these outputs for the lead's.
            return Ok(());
        }
    }
    flow.observed_through = through;
    // An unrelated JSON object is not a PR observation. Its command still
    // remains in the timeline with its original result. Rows come in the order
    // their commands ended, so the latest output per URL in this batch wins
    // even when an earlier-started command ended last; only it is audited.
    // Commands that end in the same millisecond keep their start order.
    let mut fresh = Vec::new();
    for (tool_id, raw) in rows {
        if let Ok(value) = observation(attempt_id, tool_id, &raw) {
            merge(&mut fresh, value);
        }
    }
    for value in fresh {
        // An output read again because an older command was still running
        // keeps its first observation.
        if flow
            .pull_requests
            .iter()
            .any(|o| o.tool_id == value.tool_id && o.pr.url == value.pr.url)
        {
            continue;
        }
        store::audit(
            db,
            flow.task_id,
            Some(attempt_id),
            "pull_request_observed",
            &value,
        )?;
        merge(&mut flow.pull_requests, value);
    }
    Ok(())
}

/// Same URL, same PR: replace it in place so it keeps its creation order.
/// A merged PR keeps the merge time an earlier output carried, since a role
/// chooses its own `gh --json` fields.
pub(crate) fn merge(list: &mut Vec<PullRequestObservation>, mut value: PullRequestObservation) {
    match list.iter_mut().find(|o| o.pr.url == value.pr.url) {
        Some(old) => {
            if value.pr.state == "merged" && value.pr.merged_ms.is_none() {
                value.pr.merged_ms = old.pr.merged_ms;
            }
            if value.pr.state == "open" && old.pr.state == "open" && value.pr.is_draft.is_none() {
                value.pr.is_draft = old.pr.is_draft;
            }
            *old = value;
        }
        None => list.push(value),
    }
}

/// Accept only a full, completed provider-observed command result. It does not
/// authorize execution or certify remote CI/completion.
pub(crate) fn observation(
    attempt_id: i64,
    tool_id: i64,
    raw: &str,
) -> Result<PullRequestObservation> {
    // The rows come from this task's tool records from any role, since the role
    // that opened the PR usually checked it; never search prose or parse shell
    // text. Claude may omit the exit code. A returned PR object is
    // display evidence only; accepting it never turns unknown exit status into success.
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Observed {
        url: String,
        number: u64,
        state: String,
        is_draft: Option<bool>,
        head_ref_oid: String,
        base_ref_name: String,
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        additions: Option<u64>,
        #[serde(default)]
        deletions: Option<u64>,
        /// Read loosely: a missing or unreadable time drops only the time.
        #[serde(default)]
        merged_at: Option<serde_json::Value>,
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
    let merged_ms = observed
        .merged_at
        .as_ref()
        .and_then(serde_json::Value::as_str)
        .filter(|_| state == "merged")
        .and_then(merged_ms);
    Ok(PullRequestObservation {
        tool_id,
        attempt_id,
        observed_ms: store::now()?,
        pr: PublishedPullRequest {
            is_draft: observed.is_draft,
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
            merged_ms,
        },
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_gh_merge_time_reads_only_a_merged_at_time() {
        let read = super::merge_time_from;
        assert_eq!(
            read(r#"{"mergedAt":"2026-12-06T14:57:51Z"}"#),
            Some(1_796_569_071_000)
        );
        for output in [
            r#"{"mergedAt":null}"#,
            r#"{"mergedAt":"yesterday"}"#,
            "",
            "not json",
        ] {
            assert_eq!(read(output), None);
        }
    }
}
