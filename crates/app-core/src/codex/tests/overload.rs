use super::{finished, Project};
use crate::codex::{CodexAttempt, CodexEvent, TurnStatus};
use crate::providers::ApprovalDecision;
use crate::{LeadStopReason, Outcome, Store, TaskState};
use serde_json::{json, Value};
use std::fs;
use std::time::{Duration, Instant};

/// Starts a turn after setting the fixture in `mode` to reject the next
/// `count` turns as overloaded.
fn start(mode: &str, count: usize, after_work: bool) -> (Project, CodexAttempt) {
    let mut p = Project::new(mode);
    fs::write(p.root.path().join("overload"), count.to_string()).unwrap();
    if after_work {
        fs::write(p.root.path().join("overload-after-work"), "").unwrap();
    }
    let mut session = p.connect();
    session
        .start_turn(&mut p.store, "change the fixture")
        .unwrap();
    (p, session)
}

/// Polls until the first overload wait begins.
fn wait_for_retry(session: &mut CodexAttempt, store: &mut Store) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !matches!(
        session
            .next_event(store, Duration::from_millis(50))
            .unwrap(),
        Some(CodexEvent::RequestRetry { at_ms: Some(_) })
    ) {
        assert!(Instant::now() < deadline, "no overload wait");
    }
}

fn sends(p: &Project) -> usize {
    fs::read_to_string(p.root.path().join("turn-requests"))
        .unwrap()
        .lines()
        .count()
}

/// The fixture's `thread/revert` requests, in order.
fn reverts(p: &Project) -> Vec<Value> {
    fs::read_to_string(p.root.path().join("thread-reverts"))
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

/// The `thread/revert` requests that drop each of `turns` from `session`'s thread.
fn reverted(session: &CodexAttempt, turns: &[&str]) -> Vec<Value> {
    let thread = session.state.thread_id.as_deref().unwrap();
    turns
        .iter()
        .map(|turn| json!({"threadId":thread,"beforeTurnId":turn}))
        .collect()
}

/// How many turns in the thread's history hold the app's input.
fn inputs_in_history(session: &mut CodexAttempt, store: &mut Store) -> usize {
    let thread = session.state.thread_id.clone().unwrap();
    let turns = session
        .rpc(store, "thread/turns/list", json!({"threadId":thread}))
        .unwrap();
    turns["data"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|turn| {
            turn["items"][0]["content"] == json!([{"type":"text","text":"change the fixture"}])
        })
        .count()
}

/// Polls until the turn ends, approving requests, and returns the overload
/// notices in order.
fn run(session: &mut CodexAttempt, store: &mut Store) -> Vec<Option<i64>> {
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut notices = Vec::new();
    loop {
        assert!(Instant::now() < deadline, "fixture turn did not end");
        match session
            .next_event(store, Duration::from_millis(50))
            .unwrap()
        {
            Some(CodexEvent::RequestRetry { at_ms }) => notices.push(at_ms),
            Some(CodexEvent::RequestRetryEnded) => notices.push(None),
            Some(CodexEvent::Turn { status, .. }) if status != TurnStatus::Running => {
                return notices
            }
            _ => {}
        }
        if let Some(request) = session.pending_approval().cloned() {
            if let Err(error) = session.answer_approval(store, &request, ApprovalDecision::Approve)
            {
                assert!(
                    error.is::<crate::providers::ApprovalPendingInput>(),
                    "{error:#}"
                );
            }
        }
    }
}

#[test]
fn an_overloaded_turn_is_sent_again_on_the_same_thread_until_it_runs() {
    let (mut p, mut session) = start("", 2, false);
    assert!(p.discovery.thread_revert);
    let notices = run(&mut session, &mut p.store);
    // Each wait shows its send time, then clears when the input goes again.
    assert_eq!(notices.len(), 4, "{notices:?}");
    assert!(notices[0].is_some() && notices[1].is_none());
    assert!(notices[2].is_some() && notices[3].is_none());
    assert!(notices[2] > notices[0]);
    assert_eq!(session.state.turn_status, Some(TurnStatus::Completed));
    assert_eq!(sends(&p), 3);
    // Each rejected turn leaves history before its resend, so the input is there once.
    assert_eq!(reverts(&p), reverted(&session, &["turn-1", "turn-2"]));
    assert_eq!(inputs_in_history(&mut session, &mut p.store), 1);
    let turns: Vec<Value> = fs::read_to_string(p.root.path().join("native-turns"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert!(turns.iter().all(|turn| turn["thread"] == turns[0]["thread"]
        && turn["params"]["input"] == turns[0]["params"]["input"]));
    finished(&mut session, &mut p.store);
    assert!(session.close(&mut p.store).unwrap().confirmed());
    // The resends belong to the one turn the app started.
    assert_eq!(session.state.turns_started, 1);
    assert_eq!(p.store.lead_stop_reason(p.task.id).unwrap(), None);
}

#[test]
fn overload_past_the_last_retry_fails_as_before() {
    let (mut p, mut session) = start("", 9, false);
    let notices = run(&mut session, &mut p.store);
    assert_eq!(notices.iter().filter(|at| at.is_some()).count(), 3);
    assert_eq!(notices.last(), Some(&None));
    assert_eq!(session.state.turn_status, Some(TurnStatus::Failed));
    assert_eq!(sends(&p), 4);
    assert_eq!(
        reverts(&p),
        reverted(&session, &["turn-1", "turn-2", "turn-3"])
    );
    finished(&mut session, &mut p.store);
    assert!(session.close(&mut p.store).unwrap().confirmed());
    assert_eq!(
        p.store.lead_stop_reason(p.task.id).unwrap(),
        Some(LeadStopReason::Other)
    );
}

#[test]
fn without_thread_revert_an_overloaded_turn_is_sent_again_on_top() {
    let (mut p, mut session) = start("missing-thread-revert", 2, false);
    assert!(!p.discovery.thread_revert);
    run(&mut session, &mut p.store);
    assert_eq!(session.state.turn_status, Some(TurnStatus::Completed));
    assert_eq!(sends(&p), 3);
    assert!(reverts(&p).is_empty());
    assert_eq!(inputs_in_history(&mut session, &mut p.store), 3);
    finished(&mut session, &mut p.store);
    assert!(session.close(&mut p.store).unwrap().confirmed());
}

#[test]
fn a_refused_thread_revert_still_sends_the_turn_again() {
    let (mut p, mut session) = start("", 1, false);
    fs::write(p.root.path().join("revert-error"), "").unwrap();
    run(&mut session, &mut p.store);
    assert_eq!(session.state.turn_status, Some(TurnStatus::Completed));
    assert!(!session.state.protocol_failed);
    assert_eq!(reverts(&p), reverted(&session, &["turn-1"]));
    assert_eq!(inputs_in_history(&mut session, &mut p.store), 2);
    finished(&mut session, &mut p.store);
    assert!(session.close(&mut p.store).unwrap().confirmed());
}

#[test]
fn an_overload_after_the_turn_produced_output_is_not_sent_again() {
    let (mut p, mut session) = start("", 1, true);
    assert!(run(&mut session, &mut p.store).is_empty());
    assert_eq!(session.state.turn_status, Some(TurnStatus::Failed));
    assert_eq!(sends(&p), 1);
    assert!(reverts(&p).is_empty());
    finished(&mut session, &mut p.store);
    assert!(session.close(&mut p.store).unwrap().confirmed());
}

#[test]
fn stop_during_the_overload_wait_ends_the_turn_without_another_send() {
    let (mut p, mut session) = start("", 9, false);
    wait_for_retry(&mut session, &mut p.store);
    // The turn stays running while it waits, so the host keeps polling it.
    assert_eq!(session.state.turn_status, Some(TurnStatus::Running));
    session.interrupt(&mut p.store, Outcome::Cancelled).unwrap();
    assert_eq!(run(&mut session, &mut p.store), vec![None]);
    assert_eq!(session.state.turn_status, Some(TurnStatus::Interrupted));
    // Past the first wait (0.4s in tests), nothing else goes to Codex.
    let quiet = Instant::now() + Duration::from_secs(1);
    while Instant::now() < quiet {
        session
            .next_event(&mut p.store, Duration::from_millis(50))
            .unwrap();
    }
    assert_eq!(sends(&p), 1);
    assert!(reverts(&p).is_empty());
    finished(&mut session, &mut p.store);
    assert!(session.close(&mut p.store).unwrap().confirmed());
    assert_eq!(
        p.store.task(p.task.id).unwrap().state,
        TaskState::Interrupted
    );
}

#[test]
fn new_input_during_the_overload_wait_ends_the_turn_for_the_next_one() {
    let (mut p, mut session) = start("", 9, false);
    wait_for_retry(&mut session, &mut p.store);
    // This fixture has no workflow, so the message is saved directly.
    p.store
        .db
        .execute(
            "INSERT INTO user_messages(task_id,client_id,at_ms,text,context_bytes,status) VALUES(?1,'followup',0,'Additional instructions',23,'pending')",
            [p.task.id],
        )
        .unwrap();
    assert_eq!(run(&mut session, &mut p.store), vec![None]);
    assert_eq!(session.state.turn_status, Some(TurnStatus::Interrupted));
    assert_eq!(
        p.store.attempt(p.attempt.id).unwrap().stop_requested,
        Some(Outcome::Fallback)
    );
    assert_eq!(sends(&p), 1);
    assert!(reverts(&p).is_empty());
    finished(&mut session, &mut p.store);
    assert!(session.close(&mut p.store).unwrap().confirmed());
}

#[test]
fn a_stream_retry_shows_without_a_time_until_the_turn_answers() {
    let mut p = Project::new("");
    p.mode("stream-retry");
    let mut session = p.connect();
    session.start_turn(&mut p.store, "answer").unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    // Retry notices, usage and the answer in arrival order, until the turn ends.
    let mut seen = Vec::new();
    loop {
        assert!(Instant::now() < deadline, "the turn did not end: {seen:?}");
        match session
            .next_event(&mut p.store, Duration::from_millis(20))
            .unwrap()
        {
            Some(CodexEvent::RequestRetry { at_ms }) => seen.push(format!("retry {at_ms:?}")),
            Some(CodexEvent::RequestRetryEnded) => seen.push("ended".into()),
            Some(CodexEvent::Usage(_)) => seen.push("usage".into()),
            Some(CodexEvent::Message {
                final_answer: true, ..
            }) => seen.push("answer".into()),
            Some(CodexEvent::Turn { status, .. }) if status != TurnStatus::Running => break,
            _ => {}
        }
    }
    // The other turn's report shows nothing, and usage does not clear the retry.
    assert_eq!(seen, ["retry None", "usage", "ended", "answer"]);
    assert_eq!(session.state.turn_status, Some(TurnStatus::Completed));
    assert!(!session.state.protocol_failed);
    finished(&mut session, &mut p.store);
    assert!(session.close(&mut p.store).unwrap().confirmed());
}
