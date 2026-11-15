//! Which saved Claude session a run resumes, and the usage it adds on top of
//! that session. The Lead, even when read-only, a run that writes the task
//! and a user's direct turn to a role resume their last cleanly finished
//! session; Review and other read-only role calls start a new one each time.
use super::{
    ensure, Attempt, ClaudeState, Cost, Outcome, Result, StopEvidence, Store, TurnStatus, Usage,
};

pub(super) fn previous(
    store: &Store,
    owner: &Attempt,
    cli_version: &str,
) -> Result<Option<ClaudeState>> {
    if !owner.assignment.writes_workspace
        && owner.question_for.is_none()
        && !crate::role_tools::is_lead(store, owner)?
    {
        return Ok(None);
    }
    let target = crate::providers::conversation_target::<ClaudeState>(store, owner)?;
    let mut query = store
        .db
        .prepare("SELECT data FROM attempts WHERE task_id=?1 AND id<?2 ORDER BY id DESC")?;
    let rows = query.query_map(rusqlite::params![owner.task_id, owner.id], |r| {
        r.get::<_, String>(0)
    })?;
    for raw in rows {
        let previous: Attempt = crate::store::decode(raw?)?;
        if !crate::providers::conversation_matches::<ClaudeState>(
            store,
            owner,
            &previous,
            target.as_deref(),
        )? {
            continue;
        }
        // Never skip a failed recent attempt to recover an older conversation.
        if previous.outcome != Some(Outcome::Succeeded)
            || !previous.stop.as_ref().is_some_and(StopEvidence::confirmed)
        {
            return Ok(None);
        }
        let state: Option<ClaudeState> = store.provider_state(previous.id)?;
        return Ok(state.filter(|s| {
            s.session_persisted
                && s.cli_version == cli_version
                && s.account == owner.assignment.model.account
                && !s.protocol_failed
                && !s.external_writers_possible
                && s.turn_status == Some(TurnStatus::Completed)
                && s.turn_id.is_some()
                && s.settled_turn == s.turn_id
                && s.usage_turn_id == s.turn_id
                && !s.conversation_usage.is_empty()
        }));
    }
    Ok(None)
}

// modelUsage includes earlier turns and the spend restored by --resume. Keep
// the conversation total for future resumes, but charge only this attempt's
// increase to its meter. The meter remains cumulative within one connection.
pub(super) fn usage_since(total: &Usage, baseline: &[Usage]) -> Result<Usage> {
    let Some(before) = baseline.iter().find(|u| u.model == total.model) else {
        return Ok(total.clone());
    };
    let delta = |value: Option<i64>, old: Option<i64>| -> Result<Option<i64>> {
        match (value, old) {
            (Some(value), Some(old)) => {
                ensure!(
                    value >= old,
                    "Resumed Claude usage is lower than the saved cumulative usage"
                );
                Ok(Some(value - old))
            }
            _ => Ok(None),
        }
    };
    let mut usage = total.clone();
    usage.input_tokens = delta(total.input_tokens, before.input_tokens)?;
    usage.output_tokens = delta(total.output_tokens, before.output_tokens)?;
    usage.cached_input_tokens = delta(total.cached_input_tokens, before.cached_input_tokens)?;
    usage.cache_creation_input_tokens = delta(
        total.cache_creation_input_tokens,
        before.cache_creation_input_tokens,
    )?;
    usage.reasoning_output_tokens = delta(
        total.reasoning_output_tokens,
        before.reasoning_output_tokens,
    )?;
    usage.cost = match (&total.cost, &before.cost) {
        (Some(total), Some(before)) => {
            ensure!(
                total.currency == before.currency
                    && total.basis == before.basis
                    && total.micros >= before.micros,
                "The cumulative Claude cost or its baseline changed after resuming"
            );
            Some(Cost {
                micros: total.micros - before.micros,
                ..total.clone()
            })
        }
        _ => None,
    };
    Ok(usage)
}
