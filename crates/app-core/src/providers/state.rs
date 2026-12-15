//! Saved adapter data projected at the adapter boundary, without rewriting history.
use super::{
    ClaudeState, CodexState, Deserialize, Provider, ProviderUsage, QuotaObservation, Result,
    Serialize, TurnStatus, UsageWindow,
};
use serde::de::DeserializeOwned;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct Transition {
    pub conversation_id: Option<String>,
    pub turn_id: Option<String>,
    pub turn_status: Option<TurnStatus>,
    pub protocol_failed: bool,
    /// None means this provider has no equivalent field, not proof of cleanup.
    pub external_writers_possible: Option<bool>,
}

/// Resume only a confirmed, successful turn. Each adapter then checks its
/// own protocol, persistence and usage evidence.
pub(crate) fn previous_session<S: State>(
    store: &crate::Store,
    owner: &crate::Attempt,
) -> Result<Option<S>> {
    if !owner.assignment.writes_workspace
        && owner.question_for.is_none()
        && !crate::role_tools::is_lead(store, owner)?
    {
        return Ok(None);
    }
    let target = conversation_target::<S>(store, owner)?;
    let mut query = store
        .db
        .prepare("SELECT data FROM attempts WHERE task_id=?1 AND id<?2 ORDER BY id DESC")?;
    let rows = query.query_map(rusqlite::params![owner.task_id, owner.id], |r| {
        r.get::<_, String>(0)
    })?;
    for raw in rows {
        let previous: crate::Attempt = crate::store::decode(raw?)?;
        if !conversation_matches::<S>(store, owner, &previous, target.as_deref())? {
            // A normal role turn cannot jump back over a model or account
            // change. Direct replies stay anchored to their original call.
            if owner.question_for.is_none()
                && previous.question_for.is_none()
                && owner.assignment.role == previous.assignment.role
                && owner.assignment.model != previous.assignment.model
            {
                return Ok(None);
            }
            continue;
        }
        // Never skip a failed recent attempt to recover an older conversation.
        if previous.outcome != Some(crate::Outcome::Succeeded)
            || !previous
                .stop
                .as_ref()
                .is_some_and(crate::StopEvidence::confirmed)
        {
            return Ok(None);
        }
        return store.provider_state(previous.id);
    }
    Ok(None)
}

// A direct question belongs to one call's conversation even though its turn
// has stricter permissions. Later work must use that conversation's latest
// usage baseline, including the question, rather than charge its tokens twice.
fn conversation_target<S: State>(
    store: &crate::Store,
    owner: &crate::Attempt,
) -> Result<Option<String>> {
    let Some(root) = owner.question_for else {
        return Ok(None);
    };
    let mut query = store.db.prepare("SELECT data FROM attempts WHERE task_id=?1 AND id<?2 AND (id=?3 OR json_extract(data,'$.question_for')=?3) ORDER BY id DESC")?;
    let rows = query.query_map(rusqlite::params![owner.task_id, owner.id, root], |r| {
        r.get::<_, String>(0)
    })?;
    for raw in rows {
        let previous: crate::Attempt = crate::store::decode(raw?)?;
        if owner.assignment.model == previous.assignment.model
            && owner.assignment.role == previous.assignment.role
            && owner.assignment.crew == previous.assignment.crew
        {
            return Ok(store
                .provider_state::<S>(previous.id)?
                .and_then(|s| s.transition().conversation_id));
        }
    }
    Ok(None)
}

fn conversation_matches<S: State>(
    store: &crate::Store,
    owner: &crate::Attempt,
    previous: &crate::Attempt,
    target: Option<&str>,
) -> Result<bool> {
    if let Some(git) = store.git_workspace(owner.task_id)? {
        if previous.id <= git.session_boundary {
            return Ok(false);
        }
    }
    if owner.question_for.is_none() && owner.assignment.purpose == Some(crate::Purpose::Review) {
        return Ok(false);
    }
    if owner.question_for.is_none() {
        if let Some(binding) = &owner.assignment.crew {
            let crew = store.crew_revision(binding.crew)?;
            let role = crew.config.role(&owner.assignment.role)?;
            // Old pinned snapshots predate fresh_session metadata.
            if role.fresh_session || role.name == "Review" {
                return Ok(false);
            }
        }
    }
    if owner.task_id != previous.task_id || owner.assignment.model != previous.assignment.model {
        return Ok(false);
    }
    if owner.question_for.is_some() {
        return Ok(target.is_some()
            && owner.assignment.role == previous.assignment.role
            && owner.assignment.crew == previous.assignment.crew
            && store
                .provider_state::<S>(previous.id)?
                .and_then(|s| s.transition().conversation_id)
                .as_deref()
                == target);
    }
    let original = previous
        .question_for
        .map(|id| store.attempt(id))
        .transpose()?;
    let earlier = &original.as_ref().unwrap_or(previous).assignment;
    if owner.assignment.same_execution(earlier) {
        return Ok(true);
    }
    // The Lead's tools name no role and its input carries the roster again
    // when the team changes, so a new team revision, such as Auto's approval,
    // keeps its session. A resumed session keeps the rules it started with,
    // so they must be the same in both revisions.
    Ok(owner.assignment.same_run(earlier)
        && crate::role_tools::is_lead(store, owner)?
        && rules_in_revision(store, owner.task_id, &owner.assignment)?
            == rules_in_revision(store, owner.task_id, earlier)?)
}

/// The rules a session of `assignment` started with under its team revision.
fn rules_in_revision(
    store: &crate::Store,
    task_id: i64,
    assignment: &crate::Assignment,
) -> Result<Option<String>> {
    assignment
        .crew
        .as_ref()
        .map(|binding| {
            let crew = store.crew_revision(binding.crew)?.config;
            crate::orchestration::session_instructions_in(store, task_id, assignment, &crew)
        })
        .transpose()
}

/// The turn ledger fields that both providers save under the same name and
/// with the same meaning, borrowed from the saved state.
pub(crate) struct Ledger<'a> {
    pub attempt_id: i64,
    /// The connection reopened an earlier attempt's conversation.
    pub resumed: bool,
    /// Turns this attempt has submitted, counting the one being submitted.
    pub turns_started: u64,
    pub turn_id: Option<&'a str>,
    pub turn_status: Option<TurnStatus>,
    /// The turn whose writers and background work the adapter confirmed ended.
    pub settled_turn: Option<&'a str>,
    pub protocol_failed: bool,
    pub external_writers_possible: bool,
}

pub(crate) trait State: Serialize + DeserializeOwned {
    fn ledger(&self) -> Ledger<'_>;
    fn conversation_id(&self) -> Option<String>;
    fn transition(&self) -> Transition {
        let ledger = self.ledger();
        Transition {
            conversation_id: self.conversation_id(),
            turn_id: ledger.turn_id.map(Into::into),
            turn_status: ledger.turn_status,
            protocol_failed: ledger.protocol_failed,
            external_writers_possible: Some(ledger.external_writers_possible),
        }
    }
}

macro_rules! ledger {
    ($state:expr) => {
        Ledger {
            attempt_id: $state.attempt_id,
            resumed: $state.resumed,
            turns_started: $state.turns_started,
            turn_id: $state.turn_id.as_deref(),
            turn_status: $state.turn_status,
            settled_turn: $state.settled_turn.as_deref(),
            protocol_failed: $state.protocol_failed,
            external_writers_possible: $state.external_writers_possible,
        }
    };
}

impl State for CodexState {
    fn ledger(&self) -> Ledger<'_> {
        ledger!(self)
    }
    fn conversation_id(&self) -> Option<String> {
        self.thread_id.clone()
    }
}
impl State for ClaudeState {
    fn ledger(&self) -> Ledger<'_> {
        ledger!(self)
    }
    fn conversation_id(&self) -> Option<String> {
        Some(self.session_id.clone())
    }
}
/// Stable identity of the actual CLI conversation, including its account.
pub(crate) fn conversation_identity(store: &crate::Store, id: i64) -> Result<Option<String>> {
    let attempt = store.attempt(id)?;
    let conversation = match attempt.assignment.model.provider.as_str() {
        "openai" => store
            .provider_state::<CodexState>(id)?
            .and_then(|s| s.transition().conversation_id),
        "anthropic" => store
            .provider_state::<ClaudeState>(id)?
            .and_then(|s| s.transition().conversation_id),
        _ => None,
    };
    conversation
        .map(|id| {
            serde_json::to_string(&(
                &attempt.assignment.model.provider,
                &attempt.assignment.model.account,
                id,
            ))
            .map_err(Into::into)
        })
        .transpose()
}

pub(crate) fn saved_usage(key: &str, account: String, raw: &str) -> Result<Option<ProviderUsage>> {
    // All supported quota snapshots expose these display fields. Keep the
    // historical fallback here; enforcement reads each adapter's full quota.
    #[derive(Deserialize)]
    struct Display {
        #[serde(default)]
        plan: Option<String>,
        observations: Vec<QuotaObservation>,
        #[serde(default)]
        display_windows: Option<Vec<UsageWindow>>,
    }
    let Some(provider) = Provider::ALL
        .into_iter()
        .find(|p| p.usage_snapshot_key() == key)
    else {
        return Ok(None);
    };
    let saved: Display = serde_json::from_str(raw)?;
    let mut windows = saved.display_windows.unwrap_or_else(|| {
        saved
            .observations
            .iter()
            .map(UsageWindow::from_observation)
            .collect()
    });
    // Codex persists slot names so sparse updates can replace the right meter.
    // The screen joins supported meters to policy and limit-question window IDs.
    // Normalize only this projection; keep unknown durations and products intact.
    if provider.properties().duration_slot_windows {
        for index in 0..windows.len() {
            let window = &windows[index];
            if window.product == provider.identity().1
                && matches!(window.window.as_str(), "primary" | "secondary")
            {
                if let Some(minutes) = window.duration_minutes.filter(|n| *n > 0) {
                    if windows
                        .iter()
                        .filter(|w| {
                            w.product == provider.identity().1
                                && w.duration_minutes == Some(minutes)
                        })
                        .count()
                        == 1
                    {
                        windows[index].window = format!("{minutes}m");
                    }
                }
            }
        }
    }
    Ok(Some(ProviderUsage {
        plan: saved.plan,
        provider: provider.identity().0.into(),
        account,
        windows,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn screen_window_mapping_does_not_guess_unknown_or_unrelated_scopes() {
        for (key, product, window, minutes, expected) in [
            ("openai", "codex", "primary", Some(300), "300m"),
            ("openai", "codex", "secondary", Some(10080), "10080m"),
            ("openai", "codex", "primary", None, "primary"),
            ("openai", "codex", "primary", Some(0), "primary"),
            ("openai", "codex", "300m", Some(300), "300m"),
            ("openai", "codex", "custom", Some(300), "custom"),
            ("openai", "other", "primary", Some(300), "primary"),
            ("anthropic", "claude-code", "primary", Some(300), "primary"),
        ] {
            let original = UsageWindow::observed(product, window.into(), minutes, None, None, 123);
            let raw = serde_json::json!({"observations":[], "display_windows":[original]});
            let usage = super::saved_usage(key, "fixture".into(), &raw.to_string())
                .unwrap()
                .unwrap();
            let mut projected = original;
            projected.window = expected.into();
            assert_eq!(usage.windows, vec![projected]);
            assert_eq!(raw["display_windows"][0]["window"], window);
        }
        let duplicate: Vec<_> = ["primary", "secondary"]
            .into_iter()
            .map(|slot| {
                UsageWindow::observed("codex", slot.into(), Some(300), Some(90.), None, 123)
            })
            .collect();
        let raw = serde_json::json!({"observations":[], "display_windows":duplicate});
        assert_eq!(
            super::saved_usage("openai", "fixture".into(), &raw.to_string())
                .unwrap()
                .unwrap()
                .windows,
            duplicate
        );
    }

    #[test]
    fn usage_plan_is_only_metadata_and_missing_values_stay_empty() {
        for plan in [None, Some("pro"), Some("max")] {
            let raw = serde_json::json!({"plan":plan,"observations":[],"display_windows":[{"product":"claude-code","window":"300m","duration_minutes":300,"used_percent":null,"resets_ms":null,"observed_ms":123}]}).to_string();
            let usage = super::saved_usage("anthropic", "account-named-max".into(), &raw)
                .unwrap()
                .unwrap();
            assert_eq!(usage.plan.as_deref(), plan);
            assert_eq!(usage.windows[0].observed_ms, 123);
            assert_eq!(usage.windows[0].used_percent, None);
        }
        let old = super::saved_usage("openai", "Pro".into(), r#"{"observations":[]}"#)
            .unwrap()
            .unwrap();
        assert_eq!(old.plan, None);
        assert!(old.windows.is_empty());
    }
}
