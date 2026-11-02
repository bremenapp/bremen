use super::*;
use crate::providers::{ApprovalDecision, ApprovalResponse, Client};
use crate::test_support::{Project, Provider};
use crate::{
    Billing, ExecutionPreferences, ExecutionSelection, ModelPolicy, Policy, QuotaLimit, Store,
};
use anyhow::{Context, Result};
use std::time::{Duration, Instant};

pub(super) fn setup(
    project: &mut Project,
    provider: Provider,
) -> Result<(Client, ConversationSettings, Policy)> {
    let fixture = project.fixture(provider)?;
    let mut client = fixture.configured();
    let discovery = client.discover(&mut project.store, &project.workspace)?;
    client.accept_discovery(&discovery)?;
    let capability = discovery
        .capabilities()
        .into_iter()
        .find(|c| c.model.model == fixture.model)
        .unwrap();
    let effort = match &capability.effort {
        crate::EffortSupport::Levels(levels) => levels[0].as_str().into(),
        crate::EffortSupport::ModelDefined => crate::Effort::ModelDefined,
    };
    let settings = ConversationSettings {
        model: capability.model.clone(),
        billing: Billing::Subscription,
        selection: ExecutionSelection::resolve(
            ExecutionPreferences::default(),
            &capability.model,
            effort,
            "User selected this model".into(),
            std::slice::from_ref(&capability),
        )?,
        instructions: "Complete the user's request and report the result.".into(),
        writes_workspace: true,
    };
    let policy = Policy {
        revision: "conversation-fixture".into(),
        account_credits: Default::default(),
        models: vec![ModelPolicy {
            model: settings.model.clone(),
            allow_workspace_write: true,
            limits: discovery
                .observations()
                .iter()
                .filter(|o| o.bucket.product == settings.model.product)
                .map(|o| QuotaLimit {
                    continue_until_reset: None,
                    window: o.bucket.window.clone(),
                    max_percent: 100.,
                    max_age_ms: 120_000,
                })
                .collect(),
        }],
    };
    Ok((client, settings, policy))
}

pub(super) fn complete(session: &mut ConversationSession) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        assert!(Instant::now() < deadline, "conversation did not settle");
        if session.poll(Duration::from_millis(20), |_| {})? {
            break;
        }
        if let Some(approval) = session.pending_approval() {
            session.answer(
                &approval,
                &ApprovalResponse {
                    decision: ApprovalDecision::Approve,
                    content: None,
                },
            )?;
        }
    }
    assert!(session.close()?.confirmed());
    Ok(())
}

#[test]
fn cleanup_persistence_can_retry_after_each_provider_transport_closes() -> Result<()> {
    for provider in [Provider::Codex, Provider::Claude, Provider::Antigravity] {
        for trigger in [
            "CREATE TRIGGER fail_close BEFORE UPDATE ON attempts WHEN json_extract(NEW.data,'$.ended_ms') IS NOT NULL BEGIN SELECT RAISE(FAIL,'fixture close persistence failed'); END;",
            "CREATE TRIGGER fail_close BEFORE UPDATE ON provider_states WHEN EXISTS (SELECT 1 FROM processes WHERE attempt_id=NEW.attempt_id AND json_extract(data,'$.phase')='GroupStopped') BEGIN SELECT RAISE(FAIL,'fixture close persistence failed'); END;",
            "CREATE TRIGGER fail_close BEFORE UPDATE ON processes WHEN json_extract(NEW.data,'$.phase')='GroupStopped' BEGIN SELECT RAISE(FAIL,'fixture close persistence failed'); END;",
        ] {
        let mut project = Project::try_new()?;
        let (client, settings, policy) = setup(&mut project, provider)?;
        let conversation = project
            .store
            .create_conversation(&project.workspace, settings)?;
        project.store.send_conversation_message(
            conversation.id,
            "one",
            "Complete this turn",
            None,
        )?;
        let mut session = ConversationSession::start(
            Store::open(&project.db)?,
            conversation.id,
            &client,
            &policy,
        )?;
        let deadline = Instant::now() + Duration::from_secs(30);
        while !session.poll(Duration::from_millis(20), |_| {})? {
            assert!(Instant::now() < deadline, "conversation did not settle");
            if let Some(approval) = session.pending_approval() {
                session.answer(&approval, &ApprovalDecision::Approve.into())?;
            }
        }
        project.store.db.execute_batch(trigger)?;
        let error = session.close().unwrap_err();
        assert!(format!("{error:#}").contains("fixture close persistence failed"));
        assert!(project
            .store
            .attempt(session.run().attempt_id)?
            .ended_ms
            .is_none());
        project
            .store
            .db
            .execute_batch("DROP TRIGGER fail_close")?;
        assert!(session.close()?.confirmed());
        assert!(project
            .store
            .attempt(session.run().attempt_id)?
            .stop
            .unwrap()
            .confirmed());
        }
    }
    Ok(())
}

#[test]
fn independent_conversation_runs_through_each_official_adapter_and_reopens() -> Result<()> {
    for provider in [Provider::Codex, Provider::Claude, Provider::Antigravity] {
        let mut project = Project::try_new()?;
        let (client, settings, policy) = setup(&mut project, provider)?;
        let conversation = project
            .store
            .create_conversation(&project.workspace, settings)?;
        project.store.send_conversation_message(
            conversation.id,
            "first",
            "Write the first result",
            None,
        )?;
        let mut run = ConversationSession::start(
            Store::open(&project.db)?,
            conversation.id,
            &client,
            &policy,
        )?;
        complete(&mut run)?;
        let first_run = run.run().clone();
        assert_eq!(run.messages()?[0].submitted_run, Some(first_run.attempt_id));
        drop(run);
        project.reopen()?;
        project.store.send_conversation_message(
            conversation.id,
            "second",
            "Continue with the next result",
            None,
        )?;
        let mut second = ConversationSession::start(
            Store::open(&project.db)?,
            conversation.id,
            &client,
            &policy,
        )?;
        complete(&mut second)?;
        assert_eq!(second.run().conversation_id, conversation.id);
        assert_ne!(second.run().attempt_id, first_run.attempt_id);
        assert_eq!(project.store.conversation_runs(conversation.id)?.len(), 2);
    }
    Ok(())
}

#[test]
fn pending_messages_settings_and_ownership_are_independent() -> Result<()> {
    let mut project = Project::try_new()?;
    let (client, settings, policy) = setup(&mut project, Provider::Codex)?;
    let a = project
        .store
        .create_conversation(&project.workspace, settings.clone())?;
    let b = project
        .store
        .create_conversation(&project.workspace, settings.clone())?;
    project
        .store
        .send_conversation_message(a.id, "a", "First", None)?;
    project
        .store
        .send_conversation_message(b.id, "b", "Independent", None)?;
    let mut first = ConversationSession::start(Store::open(&project.db)?, a.id, &client, &policy)?;
    assert!(ConversationSession::start(Store::open(&project.db)?, a.id, &client, &policy).is_err());
    let mut second = ConversationSession::start(Store::open(&project.db)?, b.id, &client, &policy)?;
    let queued = first.send("next", "Follow up", Some("bremen://conversation/2".into()))?;
    assert!(queued.submitted_run.is_none());
    let mut next = settings.clone();
    next.instructions = "New instructions".into();
    project.store.update_conversation(
        a.id,
        a.revision,
        next.clone(),
        Some("Optional group".into()),
    )?;
    assert_eq!(first.run().settings, settings);
    assert_eq!(project.store.conversation(a.id)?.settings, next);
    assert_eq!(project.store.conversation(b.id)?.settings, settings);
    assert!(project
        .store
        .update_conversation(a.id, a.revision, next, None)
        .is_err());
    complete(&mut first)?;
    complete(&mut second)?;
    assert!(first
        .messages()?
        .iter()
        .filter(|m| m.kind == MessageKind::User)
        .all(|m| m.submitted_run == Some(first.run().attempt_id)));
    Ok(())
}

#[test]
fn receipts_are_idempotent_and_api_billing_is_rejected() -> Result<()> {
    let mut project = Project::try_new()?;
    let (_, mut settings, _) = setup(&mut project, Provider::Codex)?;
    let conversation = project
        .store
        .create_conversation(&project.workspace, settings.clone())?;
    let a = project
        .store
        .send_conversation_message(conversation.id, "key", "Message", None)?;
    let b = project
        .store
        .send_conversation_message(conversation.id, "key", "Message", None)?;
    assert_eq!(a.seq, b.seq);
    assert!(project
        .store
        .send_conversation_message(conversation.id, "key", "Different", None)
        .is_err());
    settings.billing = Billing::Api;
    assert!(project
        .store
        .create_conversation(&project.workspace, settings)
        .is_err());
    Ok(())
}

#[test]
fn returning_to_a_provider_includes_the_intervening_conversation() -> Result<()> {
    let mut project = Project::try_new()?;
    let (codex, settings, policy) = setup(&mut project, Provider::Codex)?;
    let (claude, other_settings, other_policy) = setup(&mut project, Provider::Claude)?;
    let conversation = project
        .store
        .create_conversation(&project.workspace, settings.clone())?;
    project.store.send_conversation_message(
        conversation.id,
        "one",
        "original-codex-request",
        None,
    )?;
    let mut first =
        ConversationSession::start(Store::open(&project.db)?, conversation.id, &codex, &policy)?;
    complete(&mut first)?;
    drop(first);
    let changed = project
        .store
        .update_conversation(conversation.id, 0, other_settings, None)?;
    project.store.send_conversation_message(
        conversation.id,
        "two",
        "intervening-claude-decision",
        None,
    )?;
    let mut second = ConversationSession::start(
        Store::open(&project.db)?,
        conversation.id,
        &claude,
        &other_policy,
    )?;
    complete(&mut second)?;
    drop(second);
    project
        .store
        .update_conversation(conversation.id, changed.revision, settings, None)?;
    project
        .store
        .send_conversation_message(conversation.id, "three", "back-to-codex", None)?;
    let mut third =
        ConversationSession::start(Store::open(&project.db)?, conversation.id, &codex, &policy)?;
    complete(&mut third)?;
    let prompt = std::fs::read_to_string(codex.executable.parent().unwrap().join("turn-params"))?;
    assert!(prompt.contains("intervening-claude-decision"));
    assert!(prompt.contains("back-to-codex"));
    assert_eq!(project.store.conversation_runs(conversation.id)?.len(), 3);
    Ok(())
}

#[test]
fn cancellation_preserves_history_and_requires_confirmed_cleanup_before_resume() -> Result<()> {
    for provider in [Provider::Codex, Provider::Claude, Provider::Antigravity] {
        let mut project = Project::try_new()?;
        let (client, settings, policy) = setup(&mut project, provider)?;
        project.mode(provider, "hold")?;
        let conversation = project
            .store
            .create_conversation(&project.workspace, settings)?;
        project.store.send_conversation_message(
            conversation.id,
            "one",
            "Keep this request in history",
            None,
        )?;
        let mut run = ConversationSession::start(
            Store::open(&project.db)?,
            conversation.id,
            &client,
            &policy,
        )?;
        run.interrupt()?;
        assert!(ConversationSession::start(
            Store::open(&project.db)?,
            conversation.id,
            &client,
            &policy
        )
        .is_err());
        assert!(run.close()?.confirmed());
        let saved = project
            .store
            .conversation_attempt(conversation.id)?
            .unwrap();
        assert_eq!(saved.outcome, Some(crate::Outcome::Cancelled));
        drop(run);
        project.mode(provider, "handoff")?;
        project.store.send_conversation_message(
            conversation.id,
            "resume",
            "Continue from the saved state",
            None,
        )?;
        let mut resumed = ConversationSession::start(
            Store::open(&project.db)?,
            conversation.id,
            &client,
            &policy,
        )?;
        complete(&mut resumed)?;
        assert_eq!(resumed.messages()?[0].text, "Keep this request in history");
    }
    Ok(())
}

#[test]
fn uncertain_submission_survives_reopen_and_only_explicit_retry_can_replay_it() -> Result<()> {
    let mut project = Project::try_new()?;
    let (client, settings, policy) = setup(&mut project, Provider::Codex)?;
    let conversation = project
        .store
        .create_conversation(&project.workspace, settings)?;
    let message = project.store.send_conversation_message(
        conversation.id,
        "uncertain",
        "Explicitly retry this input only",
        None,
    )?;
    let mut run =
        ConversationSession::start(Store::open(&project.db)?, conversation.id, &client, &policy)?;
    complete(&mut run)?;
    let attempt = run.run().attempt_id;
    drop(run);
    // Simulate the durable intent left by a lost start receipt.
    project.store.db.execute("UPDATE conversation_messages SET data=json_set(data,'$.submitted_run',NULL) WHERE conversation_id=?1 AND seq=?2",rusqlite::params![conversation.id,message.seq])?;
    project.reopen()?;
    assert!(ConversationSession::start(
        Store::open(&project.db)?,
        conversation.id,
        &client,
        &policy
    )
    .is_err());
    assert_eq!(project.store.conversation_runs(conversation.id)?.len(), 1);
    assert!(project
        .store
        .retry_conversation_message(conversation.id, message.seq, attempt + 1)
        .is_err());
    project
        .store
        .retry_conversation_message(conversation.id, message.seq, attempt)?;
    let mut retried =
        ConversationSession::start(Store::open(&project.db)?, conversation.id, &client, &policy)?;
    complete(&mut retried)?;
    let prompt = std::fs::read_to_string(client.executable.parent().unwrap().join("turn-params"))?;
    assert!(prompt.contains("Explicitly retry this input only"));
    assert_eq!(project.store.tasks(None, 100)?.len(), 1);
    assert_eq!(project.store.conversations()?.len(), 1);
    assert!(!project
        .store
        .conversation_timeline(conversation.id, None, 100)?
        .entries
        .is_empty());
    Ok(())
}

#[test]
fn unavailable_native_session_rebuilds_context_only_after_confirmed_pre_turn_failure() -> Result<()>
{
    for provider in [Provider::Claude, Provider::Antigravity] {
        let mut project = Project::try_new()?;
        let (client, settings, policy) = setup(&mut project, provider)?;
        let conversation = project
            .store
            .create_conversation(&project.workspace, settings)?;
        project.store.send_conversation_message(
            conversation.id,
            "one",
            "Preserve this earlier decision",
            None,
        )?;
        let mut first = ConversationSession::start(
            Store::open(&project.db)?,
            conversation.id,
            &client,
            &policy,
        )?;
        complete(&mut first)?;
        drop(first);
        std::fs::write(
            client.executable.parent().unwrap().join("archive-resume"),
            "",
        )?;
        project.store.send_conversation_message(
            conversation.id,
            "next",
            "Continue after session removal",
            None,
        )?;
        let mut next = ConversationSession::start(
            Store::open(&project.db)?,
            conversation.id,
            &client,
            &policy,
        )?;
        complete(&mut next)?;
        assert_eq!(project.store.conversation_runs(conversation.id)?.len(), 3);
        assert_eq!(next.messages()?[0].text, "Preserve this earlier decision");
    }
    Ok(())
}

#[test]
fn an_old_approval_cannot_authorize_a_later_execution() -> Result<()> {
    let mut project = Project::try_new()?;
    let (client, settings, policy) = setup(&mut project, Provider::Codex)?;
    project.mode(Provider::Codex, "workflow")?;
    std::fs::write(
        project.root.path().join("codex/workflow.json"),
        serde_json::to_vec(
            &serde_json::json!({"text":"Complete", "approval":true, "write":{"path":"result.txt","content":"done"}}),
        )?,
    )?;

    let conversation = project
        .store
        .create_conversation(&project.workspace, settings)?;
    project
        .store
        .send_conversation_message(conversation.id, "one", "First execution", None)?;
    let mut first =
        ConversationSession::start(Store::open(&project.db)?, conversation.id, &client, &policy)?;
    let deadline = Instant::now() + Duration::from_secs(5);
    let old = loop {
        assert!(Instant::now() < deadline);
        first.poll(Duration::from_millis(20), |_| {})?;
        if let Some(approval) = first.pending_approval() {
            break approval;
        }
    };
    complete(&mut first)?;
    drop(first);
    project
        .store
        .send_conversation_message(conversation.id, "two", "Second execution", None)?;
    let mut second =
        ConversationSession::start(Store::open(&project.db)?, conversation.id, &client, &policy)?;
    assert!(second
        .answer(
            &old,
            &ApprovalResponse {
                decision: ApprovalDecision::Approve,
                content: None
            }
        )
        .is_err());
    complete(&mut second)?;
    Ok(())
}

#[test]
fn a_conversation_cannot_reenter_a_retired_managed_workspace() -> Result<()> {
    let mut project = Project::try_new()?;
    let (_, settings, _) = setup(&mut project, Provider::Codex)?;
    let crew = crate::CrewSelection::Saved {
        crew: project.store.default_crew()?.reference,
    };
    let task = project
        .store
        .create_chat_task_notified("Owned workspace", &crew, |_| {})?;
    project.store.trash_task(task.id)?;
    assert!(project
        .store
        .create_conversation(&task.workspace, settings)
        .is_err());
    Ok(())
}

#[test]
fn existing_workspace_guards_see_an_independent_conversation() -> Result<()> {
    let mut project = Project::try_new()?;
    let (client, settings, policy) = setup(&mut project, Provider::Codex)?;
    project.mode(Provider::Codex, "hold")?;
    let conversation = project
        .store
        .create_conversation(&project.workspace, settings)?;
    project
        .store
        .send_conversation_message(conversation.id, "one", "Keep working", None)?;
    let mut run =
        ConversationSession::start(Store::open(&project.db)?, conversation.id, &client, &policy)?;
    assert!(crate::store::workspace_free(&project.store.db, &project.workspace).is_err());
    assert!(project.store.trash_task(project.task.id).is_err());
    run.interrupt()?;
    assert!(run.close()?.confirmed());
    Ok(())
}

#[test]
fn a_rejection_before_input_submission_keeps_the_message_pending_and_resumable() -> Result<()> {
    let mut project = Project::try_new()?;
    let (client, settings, mut policy) = setup(&mut project, Provider::Claude)?;
    for limit in &mut policy.models[0].limits {
        limit.max_percent = 80.;
    }
    project.mode(Provider::Claude, "quota-before-first-turn")?;
    let conversation = project
        .store
        .create_conversation(&project.workspace, settings)?;
    project.store.send_conversation_message(
        conversation.id,
        "one",
        "Run after quota allows it",
        None,
    )?;
    assert!(ConversationSession::start(
        Store::open(&project.db)?,
        conversation.id,
        &client,
        &policy
    )
    .is_err());
    let message = project
        .store
        .conversation_messages(conversation.id)?
        .remove(0);
    assert!(message.submitted_run.is_none());
    assert!(
        message.submission_started_run.is_none(),
        "No input was sent before the quota rejection"
    );
    assert!(project
        .store
        .conversation_attempt(conversation.id)?
        .unwrap()
        .stop
        .unwrap()
        .confirmed());
    project.mode(Provider::Claude, "handoff")?;
    let mut resumed =
        ConversationSession::start(Store::open(&project.db)?, conversation.id, &client, &policy)?;
    complete(&mut resumed)?;
    Ok(())
}

#[test]
fn queued_input_waits_for_a_background_command_and_its_terminal_output() -> Result<()> {
    let mut project = Project::try_new()?;
    let (client, settings, policy) = setup(&mut project, Provider::Codex)?;
    project.mode(Provider::Codex, "workflow")?;
    std::fs::write(
        client.executable.parent().unwrap().join("workflow.json"),
        serde_json::to_vec(&serde_json::json!([
            {"text":"Command continues in background", "native_commands":[["/bin/sh","-c","touch command-started; while [ ! -f release-command ]; do sleep 0.02; done; touch command-finished"]], "parallel_commands":true,"finish_after_turn":true,"delay_background_result":true,"preapproved":true},
            {"text":"Follow-up complete"}
        ]))?,
    )?;
    let conversation = project
        .store
        .create_conversation(&project.workspace, settings)?;
    project
        .store
        .send_conversation_message(conversation.id, "one", "Run the command", None)?;
    let mut run =
        ConversationSession::start(Store::open(&project.db)?, conversation.id, &client, &policy)?;
    run.send("two", "Continue after the command", None)?;
    std::fs::write(project.workspace.join("finish-current"), "")?;
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        assert!(Instant::now() < deadline);
        run.poll(Duration::from_millis(20), |_| {})
            .context("waiting for initial response")?;
        if run
            .messages()?
            .iter()
            .any(|m| m.text == "Command continues in background")
        {
            break;
        }
    }
    // Observe the terminal event while the command is deliberately still alive.
    for _ in 0..10 {
        assert!(!run
            .poll(Duration::from_millis(10), |_| {})
            .context("waiting for background completion")?);
    }
    assert!(!project.workspace.join("background-killed").exists());
    std::fs::write(project.workspace.join("release-command"), "")?;
    while !project.workspace.join("background-process-exited").exists() {
        assert!(Instant::now() < deadline);
        assert!(!run
            .poll(Duration::from_millis(10), |_| {})
            .context("waiting for background completion")?);
    }
    assert!(run
        .messages()?
        .iter()
        .find(|m| m.text == "Continue after the command")
        .unwrap()
        .submitted_run
        .is_none());
    std::fs::write(project.workspace.join("publish-background-result"), "")?;
    complete(&mut run).context("completing the follow-up")?;
    assert!(project.workspace.join("command-finished").exists());
    assert!(!project.workspace.join("background-killed").exists());
    Ok(())
}

fn recovery_workflow(project: &Project) -> Result<()> {
    project.mode(Provider::Codex, "workflow")?;
    std::fs::write(
        project.root.path().join("codex/workflow.json"),
        r#"{"text":"Recovered result"}"#,
    )?;
    Ok(())
}

fn wait_execution(
    runtime: &mut ConversationRuntime,
    store: &Store,
    id: i64,
    predicate: impl Fn(&ConversationExecution) -> bool,
) -> Result<ConversationExecution> {
    let deadline = Instant::now() + Duration::from_secs(45);
    loop {
        let execution = runtime.execution(store, id)?;
        if predicate(&execution) {
            return Ok(execution);
        }
        anyhow::ensure!(
            Instant::now() < deadline,
            "Conversation did not reach expected state: {execution:?}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn quota_wait_does_not_launch_or_poll_and_shutdown_leaves_manual_resume() -> Result<()> {
    let mut project = Project::try_new()?;
    let (client, settings, policy) = setup(&mut project, Provider::Codex)?;
    std::fs::write(project.root.path().join("codex/native-quota"), "100")?;
    let conversation = project
        .store
        .create_conversation(&project.workspace, settings)?;
    project
        .store
        .send_conversation_message(conversation.id, "one", "Do the work", None)?;
    let mut runtime = ConversationRuntime::new();
    runtime.start(
        Store::open(&project.db)?,
        conversation.id,
        client.clone(),
        policy.clone(),
    )?;
    let waiting = wait_execution(&mut runtime, &project.store, conversation.id, |e| {
        e.phase == ConversationPhase::WaitingForQuota
    })?;
    assert!(waiting.active);
    assert!(!waiting.can_resume);
    assert!(waiting.recovery.unwrap().retry_at_ms.is_some());
    assert!(project
        .store
        .conversation_attempt(conversation.id)?
        .is_none());
    let reads = std::fs::read_to_string(project.root.path().join("codex/quota-reads"))?;
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(
        reads,
        std::fs::read_to_string(project.root.path().join("codex/quota-reads"))?
    );
    let stopping = Instant::now();
    runtime.shutdown()?;
    assert!(stopping.elapsed() < Duration::from_secs(1));
    drop(runtime);
    let mut runtime = ConversationRuntime::new();
    let reopened = runtime.execution(&project.store, conversation.id)?;
    assert_eq!(reopened.phase, ConversationPhase::Paused);
    assert!(!reopened.active);
    assert!(reopened.can_resume);
    assert!(reopened.recovery.unwrap().retry_at_ms.is_none());
    assert!(project
        .store
        .conversation_attempt(conversation.id)?
        .is_none());
    std::fs::write(project.root.path().join("codex/native-quota"), "10")?;
    std::fs::write(
        project.root.path().join("codex/quota-epoch"),
        (crate::store::now()? / 1000 + 60).to_string(),
    )?;
    recovery_workflow(&project)?;
    runtime.start(Store::open(&project.db)?, conversation.id, client, policy)?;
    let done = wait_execution(&mut runtime, &project.store, conversation.id, |e| !e.active)?;
    assert_eq!(done.phase, ConversationPhase::Completed);
    assert!(done.recovery.is_none());
    Ok(())
}

#[test]
fn quota_auto_resume_keeps_settings_and_receipts_and_delivers_queued_input() -> Result<()> {
    let mut project = Project::try_new()?;
    let (client, settings, mut policy) = setup(&mut project, Provider::Codex)?;
    for limit in &mut policy.models[0].limits {
        limit.max_percent = 80.;
    }
    // The real worker waits at least thirty seconds, then refreshes official quota.
    std::fs::write(
        project.root.path().join("codex/quota-epoch"),
        (crate::store::now()? / 1000 - 3580).to_string(),
    )?;
    project.mode(Provider::Codex, "quota-event")?;
    let conversation = project
        .store
        .create_conversation(&project.workspace, settings.clone())?;
    project
        .store
        .send_conversation_message(conversation.id, "one", "Do the work", None)?;
    let mut runtime = ConversationRuntime::new();
    runtime.start(Store::open(&project.db)?, conversation.id, client, policy)?;
    let waiting = wait_execution(&mut runtime, &project.store, conversation.id, |e| {
        e.phase == ConversationPhase::WaitingForQuota
    })?;
    let first = waiting.run.unwrap().attempt_id;
    assert_eq!(waiting.recovery.unwrap().resume_run, Some(first));
    assert!(waiting.attempt.unwrap().stop.unwrap().confirmed());
    let first_message = project.store.conversation_messages(conversation.id)?[0].clone();
    assert_eq!(first_message.submitted_run, Some(first));
    let mut next = settings.clone();
    next.instructions = "Use these instructions on the next explicit start".into();
    project.store.update_conversation(
        conversation.id,
        conversation.revision,
        next.clone(),
        None,
    )?;
    runtime.send(
        &mut project.store,
        conversation.id,
        "two",
        "Also report the result",
        None,
    )?;
    recovery_workflow(&project)?;
    std::fs::write(
        project.root.path().join("codex/quota-epoch"),
        (crate::store::now()? / 1000).to_string(),
    )?;
    let done = wait_execution(&mut runtime, &project.store, conversation.id, |e| !e.active)?;
    assert_eq!(done.phase, ConversationPhase::Completed);
    let last = done.run.unwrap();
    assert_ne!(last.attempt_id, first);
    assert_eq!(last.settings, settings);
    assert_eq!(last.continuation, Some(ContinuationStatus::Submitted));
    assert_eq!(project.store.conversation(conversation.id)?.settings, next);
    let messages = project.store.conversation_messages(conversation.id)?;
    assert_eq!(messages[0].submitted_run, Some(first));
    assert_eq!(messages[0].submission_started_run, Some(first));
    assert_eq!(messages[1].submitted_run, Some(last.attempt_id));
    assert!(done.recovery.is_none());
    Ok(())
}

#[test]
fn continuation_receipt_failure_survives_close_and_requires_explicit_retry() -> Result<()> {
    let mut project = Project::try_new()?;
    let (client, settings, policy) = setup(&mut project, Provider::Codex)?;
    recovery_workflow(&project)?;
    let conversation = project
        .store
        .create_conversation(&project.workspace, settings)?;
    project
        .store
        .send_conversation_message(conversation.id, "one", "Do the work", None)?;
    let mut session =
        ConversationSession::start(Store::open(&project.db)?, conversation.id, &client, &policy)?;
    complete(&mut session)?;
    let first = session.run().attempt_id;
    drop(session);
    project.store.save_conversation_recovery(
        conversation.id,
        Some(&ConversationRecovery {
            reason: RecoveryReason::Quota,
            detail: "Fixture quota pause".into(),
            window: Some("300m".into()),
            resets_ms: None,
            retry_at_ms: None,
            retry_count: 0,
            resume_run: Some(first),
        }),
    )?;
    project.store.db.execute_batch("CREATE TRIGGER fail_receipt BEFORE UPDATE ON conversation_runs WHEN json_extract(NEW.data,'$.continuation')='submitted' BEGIN SELECT RAISE(FAIL,'fixture receipt persistence failed'); END;")?;
    let result =
        ConversationSession::start(Store::open(&project.db)?, conversation.id, &client, &policy);
    assert!(result.is_err());
    project
        .store
        .db
        .execute_batch("DROP TRIGGER fail_receipt")?;
    let last = project
        .store
        .conversation_runs(conversation.id)?
        .pop()
        .unwrap();
    assert_eq!(last.continuation, Some(ContinuationStatus::Sending));
    assert!(project
        .store
        .conversation_cleanup_confirmed(conversation.id)?);
    let mut runtime = ConversationRuntime::new();
    assert!(
        !runtime
            .execution(&project.store, conversation.id)?
            .can_resume
    );
    runtime.start(
        Store::open(&project.db)?,
        conversation.id,
        client.clone(),
        policy.clone(),
    )?;
    let failed = wait_execution(&mut runtime, &project.store, conversation.id, |e| !e.active)?;
    assert_eq!(
        failed.recovery.unwrap().reason,
        RecoveryReason::DeliveryUncertain
    );
    assert_eq!(project.store.conversation_runs(conversation.id)?.len(), 2);
    project
        .store
        .retry_conversation_continuation(conversation.id, last.attempt_id)?;
    assert!(
        runtime
            .execution(&project.store, conversation.id)?
            .can_resume
    );
    runtime.start(Store::open(&project.db)?, conversation.id, client, policy)?;
    let done = wait_execution(&mut runtime, &project.store, conversation.id, |e| !e.active)?;
    assert_eq!(done.phase, ConversationPhase::Completed);
    assert_eq!(
        project.store.conversation_messages(conversation.id)?[0].submitted_run,
        Some(first)
    );
    Ok(())
}

#[test]
fn quota_before_a_queued_turn_does_not_continue_the_completed_work() -> Result<()> {
    let mut project = Project::try_new()?;
    let (client, settings, mut policy) = setup(&mut project, Provider::Codex)?;
    for limit in &mut policy.models[0].limits {
        limit.max_percent = 80.;
    }
    recovery_workflow(&project)?;
    std::fs::write(
        project.root.path().join("codex/workflow.json"),
        r#"{"text":"First work completed","next_quota":90,"wait_before_complete":true}"#,
    )?;
    let conversation = project
        .store
        .create_conversation(&project.workspace, settings)?;
    project
        .store
        .send_conversation_message(conversation.id, "one", "First task", None)?;
    let mut runtime = ConversationRuntime::new();
    runtime.start(
        Store::open(&project.db)?,
        conversation.id,
        client.clone(),
        policy.clone(),
    )?;
    let deadline = Instant::now() + Duration::from_secs(10);
    while !project.root.path().join("codex/turn-ready").exists() {
        anyhow::ensure!(
            Instant::now() < deadline,
            "Fixture did not finish its first work"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    runtime.send(
        &mut project.store,
        conversation.id,
        "two",
        "Second task",
        None,
    )?;
    std::fs::write(project.root.path().join("codex/turn-release"), "ready")?;
    let waiting = wait_execution(&mut runtime, &project.store, conversation.id, |e| {
        e.phase == ConversationPhase::WaitingForQuota
    })?;
    assert_eq!(waiting.recovery.unwrap().resume_run, None);
    let first = waiting.run.unwrap().attempt_id;
    runtime.interrupt(conversation.id)?;
    wait_execution(&mut runtime, &project.store, conversation.id, |e| !e.active)?;
    recovery_workflow(&project)?;
    std::fs::write(project.root.path().join("codex/native-quota"), "10")?;
    std::fs::write(
        project.root.path().join("codex/quota-epoch"),
        (crate::store::now()? / 1000 + 60).to_string(),
    )?;
    runtime.start(Store::open(&project.db)?, conversation.id, client, policy)?;
    let done = wait_execution(&mut runtime, &project.store, conversation.id, |e| !e.active)?;
    assert_eq!(done.phase, ConversationPhase::Completed);
    assert_eq!(done.run.unwrap().continuation, None);
    let messages = project.store.conversation_messages(conversation.id)?;
    assert_eq!(messages[0].submitted_run, Some(first));
    assert_ne!(messages[1].submitted_run, Some(first));
    Ok(())
}

#[test]
fn metadata_timeout_retries_without_submitting_input() -> Result<()> {
    let mut project = Project::try_new()?;
    let (mut client, settings, policy) = setup(&mut project, Provider::Codex)?;
    client.connection_evidence = None;
    project.mode(Provider::Codex, "pause-model-list")?;
    let conversation = project
        .store
        .create_conversation(&project.workspace, settings)?;
    project.store.send_conversation_message(
        conversation.id,
        "one",
        "Run after metadata recovers",
        None,
    )?;
    let mut runtime = ConversationRuntime::new();
    runtime.start(Store::open(&project.db)?, conversation.id, client, policy)?;
    let retrying = wait_execution(&mut runtime, &project.store, conversation.id, |e| {
        !e.active || e.phase == ConversationPhase::Retrying
    })?;
    assert_eq!(retrying.phase, ConversationPhase::Retrying);
    let recovery = retrying.recovery.unwrap();
    assert_eq!(recovery.reason, RecoveryReason::TemporaryError);
    assert_eq!(recovery.retry_count, 1);
    assert!(project
        .store
        .conversation_attempt(conversation.id)?
        .is_none());
    assert!(project.store.conversation_messages(conversation.id)?[0]
        .submission_started_run
        .is_none());
    recovery_workflow(&project)?;
    std::fs::write(project.root.path().join("codex/models-release"), "ready")?;
    let completed = wait_execution(&mut runtime, &project.store, conversation.id, |e| !e.active)?;
    assert_eq!(
        completed.phase,
        ConversationPhase::Completed,
        "{completed:?}"
    );
    assert_eq!(project.store.conversation_runs(conversation.id)?.len(), 1);
    Ok(())
}

#[test]
fn completion_observed_during_cleanup_does_not_schedule_a_continuation() -> Result<()> {
    let mut project = Project::try_new()?;
    let (client, settings, mut policy) = setup(&mut project, Provider::Codex)?;
    for limit in &mut policy.models[0].limits {
        limit.max_percent = 80.;
    }
    project.mode(Provider::Codex, "quota-completed")?;
    let conversation = project
        .store
        .create_conversation(&project.workspace, settings)?;
    project
        .store
        .send_conversation_message(conversation.id, "one", "Do the work", None)?;
    project.store.db.execute_batch("CREATE TRIGGER fail_answer BEFORE INSERT ON conversation_messages WHEN json_extract(NEW.data,'$.kind')='assistant' BEGIN SELECT RAISE(FAIL,'fixture answer persistence failed'); END;")?;
    let mut runtime = ConversationRuntime::new();
    runtime.start(Store::open(&project.db)?, conversation.id, client, policy)?;
    let execution = wait_execution(&mut runtime, &project.store, conversation.id, |e| {
        !e.active || e.phase == ConversationPhase::WaitingForQuota
    })?;
    assert!(
        !execution.active,
        "completed work must not wait for automatic replay: {execution:?}"
    );
    assert!(execution.attempt.unwrap().stop.unwrap().confirmed());
    let recovery = execution.recovery.unwrap();
    assert_eq!(recovery.reason, RecoveryReason::Failed);
    assert!(recovery.resume_run.is_none());
    assert!(recovery.retry_at_ms.is_none());
    assert!(recovery
        .detail
        .contains("fixture answer persistence failed"));
    Ok(())
}

#[test]
fn quota_continuation_survives_cleanup_persistence_retry_and_reopen() -> Result<()> {
    let mut project = Project::try_new()?;
    let (client, settings, mut policy) = setup(&mut project, Provider::Codex)?;
    for limit in &mut policy.models[0].limits {
        limit.max_percent = 80.;
    }
    project.mode(Provider::Codex, "quota-event")?;
    let conversation = project
        .store
        .create_conversation(&project.workspace, settings)?;
    project.store.send_conversation_message(
        conversation.id,
        "one",
        "Continue after quota recovers",
        None,
    )?;
    project.store.db.execute_batch("CREATE TRIGGER fail_close_cursor BEFORE UPDATE ON conversation_runs WHEN EXISTS(SELECT 1 FROM attempts WHERE id=NEW.attempt_id AND json_extract(data,'$.ended_ms') IS NOT NULL) BEGIN SELECT RAISE(FAIL,'fixture close cursor failed'); END;")?;
    let mut runtime = ConversationRuntime::new();
    runtime.start(
        Store::open(&project.db)?,
        conversation.id,
        client.clone(),
        policy.clone(),
    )?;
    let blocked = wait_execution(&mut runtime, &project.store, conversation.id, |e| {
        e.phase == ConversationPhase::CleanupRequired
    })?;
    assert!(!blocked.can_resume);
    project
        .store
        .db
        .execute_batch("DROP TRIGGER fail_close_cursor")?;
    runtime.shutdown()?;
    drop(runtime);
    let mut runtime = ConversationRuntime::new();
    let paused = runtime.execution(&project.store, conversation.id)?;
    assert!(
        paused.can_resume,
        "quota continuation must survive cleanup retry: {paused:?}"
    );
    assert_eq!(paused.phase, ConversationPhase::Paused);
    assert_eq!(paused.recovery.unwrap().reason, RecoveryReason::Quota);
    recovery_workflow(&project)?;
    std::fs::write(
        project.root.path().join("codex/quota-epoch"),
        (crate::store::now()? / 1000 + 60).to_string(),
    )?;
    runtime.start(Store::open(&project.db)?, conversation.id, client, policy)?;
    let done = wait_execution(&mut runtime, &project.store, conversation.id, |e| !e.active)?;
    assert_eq!(done.phase, ConversationPhase::Completed);
    assert_eq!(
        done.run.unwrap().continuation,
        Some(ContinuationStatus::Submitted)
    );
    Ok(())
}

#[test]
fn cleanup_crash_fixture_child() -> Result<()> {
    let Some(path) = std::env::var_os("BREMEN_CONVERSATION_CRASH_FIXTURE") else {
        return Ok(());
    };
    let path = std::path::PathBuf::from(path);
    let (db, id, client, policy): (std::path::PathBuf, i64, Client, Policy) =
        serde_json::from_slice(&std::fs::read(&path)?)?;
    let store = Store::open(&db)?;
    let mut runtime = ConversationRuntime::new();
    runtime.start(Store::open(&db)?, id, client, policy)?;
    wait_execution(&mut runtime, &store, id, |e| {
        e.phase == ConversationPhase::Running
    })?;
    std::fs::write(path.with_extension("ready"), "ready")?;
    loop {
        std::thread::park();
    }
}

struct CrashHost {
    child: std::process::Child,
    db: std::path::PathBuf,
    id: i64,
}
impl Drop for CrashHost {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Ok(mut store) = Store::open(&self.db) {
            if let Ok(Some(attempt)) = store.conversation_attempt(self.id) {
                if !attempt
                    .stop
                    .as_ref()
                    .is_some_and(crate::StopEvidence::confirmed)
                {
                    let _ = crate::supervisor::recover(&mut store, attempt.id, Default::default());
                }
            }
        }
    }
}

#[test]
fn cleanup_after_a_killed_host_preserves_input_and_requires_an_explicit_restart() -> Result<()> {
    for provider in [Provider::Codex, Provider::Claude, Provider::Antigravity] {
        let mut project = Project::try_new()?;
        let (client, settings, policy) = setup(&mut project, provider)?;
        project.mode(provider, "hold")?;
        let conversation = project
            .store
            .create_conversation(&project.workspace, settings)?;
        let id = conversation.id;
        project
            .store
            .send_conversation_message(id, "one", "Keep working", None)?;
        let path = project.root.path().join("crash-host.json");
        std::fs::write(
            &path,
            serde_json::to_vec(&(project.db.clone(), id, client, policy))?,
        )?;
        let mut host = CrashHost {
            child: std::process::Command::new(std::env::current_exe()?)
                .args([
                    "--exact",
                    "conversations::tests::cleanup_crash_fixture_child",
                    "--nocapture",
                ])
                .env("BREMEN_CONVERSATION_CRASH_FIXTURE", &path)
                .stdout(std::process::Stdio::null())
                .spawn()?,
            db: project.db.clone(),
            id,
        };
        let deadline = Instant::now() + Duration::from_secs(30);
        while !path.with_extension("ready").exists() {
            assert!(
                host.child.try_wait()?.is_none(),
                "fixture host exited before starting"
            );
            assert!(Instant::now() < deadline, "fixture host did not start");
            std::thread::sleep(Duration::from_millis(10));
        }
        let run_id = project.store.conversation_attempt(id)?.unwrap().id;
        let delivered = project.store.conversation_messages(id)?;
        assert_eq!(delivered[0].submitted_run, Some(run_id));
        let mut runtime = ConversationRuntime::new();
        // Even another runtime cannot stop a live supervisor through recovery.
        runtime.recover(Store::open(&project.db)?, id, run_id)?;
        let denied = wait_execution(&mut runtime, &project.store, id, |e| e.error.is_some())?;
        assert!(denied.error.unwrap().contains("active supervisor"));
        assert!(project.store.attempt(run_id)?.ended_ms.is_none());
        assert!(
            project.store.conversation_recovery(id)?.is_none(),
            "another live supervisor's state must not change"
        );
        assert!(host.child.try_wait()?.is_none());
        host.child.kill()?;
        host.child.wait()?;

        runtime.recover(Store::open(&project.db)?, id, run_id)?;
        let waiting = wait_execution(&mut runtime, &project.store, id, |e| e.approval.is_some())?;
        let approval = waiting.approval.unwrap();
        assert_eq!(approval.kind, "execution_cleanup");
        assert!(!waiting.can_resume);
        assert!(!waiting.can_recover);
        runtime.send(
            &mut project.store,
            id,
            "two",
            "Inspect the saved result",
            None,
        )?;
        runtime.answer(
            id,
            &approval.receipt,
            run_id,
            ApprovalDecision::Approve.into(),
        )?;
        let recovered = wait_execution(&mut runtime, &project.store, id, |e| !e.active)?;
        assert!(recovered.attempt.unwrap().stop.unwrap().confirmed());
        assert!(recovered.can_resume);
        assert!(!recovered.can_recover);
        assert!(recovered.recovery.unwrap().retry_at_ms.is_none());
        assert_eq!(project.store.conversation_runs(id)?.len(), 1);
        let after = project.store.conversation_messages(id)?;
        assert_eq!(
            serde_json::to_value(&after[0])?,
            serde_json::to_value(&delivered[0])?
        );
        assert!(after[1].submission_started_run.is_none());
        runtime.shutdown()?;
        let mut reopened = ConversationRuntime::new();
        let paused = reopened.execution(&project.store, id)?;
        assert!(!paused.active);
        assert!(paused.can_resume);
        assert!(paused.approval.is_none());
    }
    Ok(())
}

#[test]
fn cleanup_recovers_admission_before_launch_and_rejects_stale_or_foreign_runs() -> Result<()> {
    let mut project = Project::try_new()?;
    let (client, settings, policy) = setup(&mut project, Provider::Codex)?;
    let conversation = project
        .store
        .create_conversation(&project.workspace, settings.clone())?;
    let other = project
        .store
        .create_conversation(&project.workspace, settings)?;
    project
        .store
        .send_conversation_message(conversation.id, "one", "Run once", None)?;
    let discovery = client.discover(&mut project.store, &project.workspace)?;
    let connection = ConversationConnection {
        provider: client.provider,
        account: discovery.account().into(),
        billing: Billing::Subscription,
        executable: client.executable.clone(),
        profile: client.profile.clone(),
        cli_version: discovery.cli_version().into(),
    };
    let attempt = project.store.admit_conversation(
        &conversation,
        connection,
        &policy,
        discovery.observations(),
        None,
    )?;
    assert!(project.store.process(attempt.id)?.is_none());
    let mut runtime = ConversationRuntime::new();
    assert!(runtime
        .recover(Store::open(&project.db)?, other.id, attempt.id)
        .is_err());
    assert!(runtime
        .recover(Store::open(&project.db)?, conversation.id, attempt.id + 1)
        .is_err());
    runtime.recover(Store::open(&project.db)?, conversation.id, attempt.id)?;
    let recovered = wait_execution(&mut runtime, &project.store, conversation.id, |e| !e.active)?;
    assert!(recovered.can_resume);
    assert!(recovered.approval.is_none());
    assert!(recovered.attempt.unwrap().stop.unwrap().confirmed());
    assert!(project.store.process(attempt.id)?.is_none());
    assert!(project.store.prepare_process(attempt.id).is_err());
    assert!(project.store.conversation_messages(conversation.id)?[0]
        .submission_started_run
        .is_none());
    runtime.start(Store::open(&project.db)?, conversation.id, client, policy)?;
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let value = runtime.execution(&project.store, conversation.id)?;
        if !value.active {
            assert_eq!(value.phase, ConversationPhase::Completed);
            break;
        }
        if let Some(approval) = value.approval.filter(|a| !a.answering) {
            runtime.answer(
                conversation.id,
                &approval.receipt,
                approval.run_id,
                ApprovalDecision::Approve.into(),
            )?;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(runtime
        .recover(Store::open(&project.db)?, conversation.id, attempt.id)
        .is_err());
    Ok(())
}

#[test]
fn cleanup_status_persistence_failure_stays_blocked_after_reopen_until_reconciled() -> Result<()> {
    let mut project = Project::try_new()?;
    let (client, settings, policy) = setup(&mut project, Provider::Codex)?;
    let conversation = project
        .store
        .create_conversation(&project.workspace, settings)?;
    let id = conversation.id;
    project
        .store
        .send_conversation_message(id, "one", "Wait for an explicit start", None)?;
    let discovery = client.discover(&mut project.store, &project.workspace)?;
    let connection = ConversationConnection {
        provider: client.provider,
        account: discovery.account().into(),
        billing: Billing::Subscription,
        executable: client.executable,
        profile: client.profile,
        cli_version: discovery.cli_version().into(),
    };
    let attempt = project.store.admit_conversation(
        &conversation,
        connection,
        &policy,
        discovery.observations(),
        None,
    )?;
    project.store.db.execute_batch("CREATE TRIGGER fail_reconciled BEFORE UPDATE ON conversation_recovery WHEN json_extract(NEW.data,'$.reason')!='cleanup_required' BEGIN SELECT RAISE(FAIL,'fixture recovery persistence failed'); END;")?;
    let mut runtime = ConversationRuntime::new();
    runtime.recover(Store::open(&project.db)?, id, attempt.id)?;
    let failed = wait_execution(&mut runtime, &project.store, id, |e| {
        e.can_recover && e.error.is_some()
    })?;
    assert!(failed.attempt.unwrap().stop.unwrap().confirmed());
    assert!(!failed.can_resume);
    assert!(failed
        .error
        .unwrap()
        .contains("recovery persistence failed"));
    assert!(runtime.shutdown().is_err());
    drop(runtime);
    project.reopen()?;
    let mut runtime = ConversationRuntime::new();
    let reopened = runtime.execution(&project.store, id)?;
    assert_eq!(reopened.phase, ConversationPhase::CleanupRequired);
    assert!(reopened.can_recover);
    assert!(!reopened.can_resume);
    project
        .store
        .db
        .execute_batch("DROP TRIGGER fail_reconciled")?;
    runtime.recover(Store::open(&project.db)?, id, attempt.id)?;
    let recovered = wait_execution(&mut runtime, &project.store, id, |e| !e.active)?;
    assert!(recovered.can_resume);
    assert!(!recovered.can_recover);
    assert!(recovered.recovery.unwrap().retry_at_ms.is_none());
    assert_eq!(project.store.conversation_runs(id)?.len(), 1);
    assert!(project.store.conversation_messages(id)?[0]
        .submission_started_run
        .is_none());
    Ok(())
}

#[test]
fn cleanup_preserves_uncertain_message_and_continuation_journals_until_explicit_retry() -> Result<()>
{
    let mut project = Project::try_new()?;
    let (client, settings, policy) = setup(&mut project, Provider::Codex)?;
    let conversation = project
        .store
        .create_conversation(&project.workspace, settings)?;
    let id = conversation.id;
    project
        .store
        .send_conversation_message(id, "one", "Run once", None)?;
    let mut session = ConversationSession::start(Store::open(&project.db)?, id, &client, &policy)?;
    complete(&mut session)?;
    let run = session.run().attempt_id;
    drop(session);
    // Durable intents after transport acknowledgements were lost. Cleanup is
    // physically complete, but its final reconciliation has not committed.
    project.store.db.execute("UPDATE conversation_messages SET data=json_set(data,'$.submitted_run',NULL) WHERE conversation_id=?1 AND seq=1", [id])?;
    project.store.db.execute("UPDATE conversation_runs SET data=json_set(data,'$.continuation','sending') WHERE attempt_id=?1", [run])?;
    project
        .store
        .record_conversation_cleanup(id, run, "Interrupted cleanup status write")?;
    assert!(project
        .store
        .retry_conversation_continuation(id, run)
        .is_err());
    assert!(project
        .store
        .retry_conversation_message(id, 1, run)
        .is_err());
    let mut runtime = ConversationRuntime::new();
    runtime.recover(Store::open(&project.db)?, id, run)?;
    let recovered = wait_execution(&mut runtime, &project.store, id, |e| !e.active)?;
    assert!(!recovered.can_resume);
    assert_eq!(
        recovered.recovery.unwrap().reason,
        RecoveryReason::DeliveryUncertain
    );
    assert_eq!(
        project.store.conversation_run(run)?.unwrap().continuation,
        Some(ContinuationStatus::Sending)
    );
    let message = &project.store.conversation_messages(id)?[0];
    assert_eq!(message.submission_started_run, Some(run));
    assert!(message.submitted_run.is_none());
    project.store.retry_conversation_continuation(id, run)?;
    assert!(!runtime.execution(&project.store, id)?.can_resume);
    project.store.retry_conversation_message(id, 1, run)?;
    assert!(runtime.execution(&project.store, id)?.can_resume);
    assert_eq!(project.store.conversation_runs(id)?.len(), 1);
    Ok(())
}
