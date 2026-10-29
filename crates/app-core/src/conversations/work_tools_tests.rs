use super::*;
use crate::test_support::{Project, Provider};
use crate::work::{self, TaskDetails, TeamDefinition, TeamRole, TeamVersion};
use crate::Store;
use anyhow::Result;
use serde_json::json;

fn job(p: &mut Project, settings: ConversationSettings) -> Result<work::Job> {
    let team = p.store.create_work_team(TeamDefinition {
        name: "Team".into(),
        coordinator_role_id: "coordinate".into(),
        roles: vec![
            TeamRole {
                id: "coordinate".into(),
                name: "Coordinator".into(),
                settings: settings.clone(),
            },
            TeamRole {
                id: "work".into(),
                name: "Worker".into(),
                settings,
            },
        ],
    })?;
    let task = p.store.create_work_task(
        TaskDetails {
            title: "Coupons".into(),
            goal: "Add coupons".into(),
        },
        &p.workspace,
        TeamVersion {
            id: team.id,
            revision: team.revision,
        },
    )?;
    p.store
        .create_work_job(task.id, "work", "Implement coupons")
}

#[test]
fn every_adapter_records_questions_and_reports_through_its_native_tools() -> Result<()> {
    for provider in [Provider::Codex, Provider::Claude, Provider::Antigravity] {
        let mut p = Project::try_new()?;
        let (client, settings, policy) = super::tests::setup(&mut p, provider)?;
        let job = job(&mut p, settings)?;
        let ask = json!({"name":"work_ask","arguments":{"request_id":"question-1","question":"Can discounts stack?"}});
        let report = json!({"name":"work_report","arguments":{"request_id":"result-1","report":{"kind":"result","text":"Coupon validation implemented"}}});
        let directory = p.root.path().join(provider.name());
        std::fs::write(directory.join("mode"), "crew-tools")?;
        std::fs::write(
            directory.join("crew-workflow.json"),
            serde_json::to_vec(
                &json!({"conversation":[{"calls":[ask.clone(),ask,report.clone(),report],"text":"Done"}]}),
            )?,
        )?;
        p.store.send_conversation_message(
            job.conversation_id,
            "start",
            "Implement coupons",
            None,
        )?;
        let mut session =
            ConversationSession::start(Store::open(&p.db)?, job.conversation_id, &client, &policy)?;
        super::tests::complete(&mut session)?;
        let questions = p.store.work_questions(job.task_id)?;
        let reports = p.store.work_reports(job.task_id)?;
        assert_eq!(questions.len(), 1, "{provider:?}");
        assert_eq!(reports.len(), 1, "{provider:?}");
        assert_eq!(
            questions[0].author,
            work::RecordAuthor::Model {
                run_id: session.run().attempt_id
            }
        );
        assert!(questions[0].answer.is_none());
        assert!(work::execute_tool(
            &mut p.store,
            session.run().attempt_id,
            "work_ask",
            json!({"request_id":"late","question":"Late?"}),
            || false
        )
        .is_err());
        let closed = p
            .store
            .answer_work_question(questions[0].id, "No stacked discounts")?;
        let decision_id = closed.answer.as_ref().unwrap().decision_id;
        p.store
            .answer_work_question(questions[0].id, "No stacked discounts")?;
        assert!(p
            .store
            .answer_work_question(questions[0].id, "Different")
            .is_err());
        assert_eq!(p.store.work_decisions(job.task_id)?.len(), 1);
        assert!(
            matches!(p.store.work_decision(decision_id)?.change, work::DecisionChange::Add { text } if text == "No stacked discounts")
        );
    }
    Ok(())
}

#[test]
fn work_tools_check_scope_replays_stop_and_team_authority_in_the_write_transaction() -> Result<()> {
    let mut p = Project::try_new()?;
    let (client, settings, policy) = super::tests::setup(&mut p, Provider::Codex)?;
    let own = job(&mut p, settings.clone())?;
    let other = job(&mut p, settings)?;
    p.store
        .send_conversation_message(own.conversation_id, "start", "Work", None)?;
    let mut session =
        ConversationSession::start(Store::open(&p.db)?, own.conversation_id, &client, &policy)?;
    let run = session.run().attempt_id;
    let ask = json!({"request_id":"same","question":"Choose?"});
    let first = work::execute_tool(&mut p.store, run, "work_ask", ask.clone(), || false)?;
    assert_eq!(
        work::execute_tool(&mut p.store, run, "work_ask", ask, || false)?,
        first
    );
    assert!(work::execute_tool(
        &mut p.store,
        run,
        "work_ask",
        json!({"request_id":"same","question":"Changed?"}),
        || false
    )
    .is_err());
    assert!(work::execute_tool(
        &mut p.store,
        run,
        "work_ask",
        json!({"request_id":"spoof","question":"Other?","job_id":other.id}),
        || false
    )
    .is_err());
    for name in ["work_start", "work_stop", "team_role_0"] {
        assert!(work::execute_tool(&mut p.store, run, name, json!({}), || false).is_err());
    }
    for address in [
        format!("bremen://jobs/{}", other.id),
        format!("bremen://tasks/{}", other.task_id),
        format!("bremen://conversations/{}", other.conversation_id),
    ] {
        assert!(work::execute_tool(
            &mut p.store,
            run,
            "work_read",
            json!({"address":address}),
            || false
        )
        .is_err());
    }
    assert!(work::execute_tool(
        &mut p.store,
        run,
        "work_ask",
        json!({"request_id":"stopped","question":"No"}),
        || true
    )
    .is_err());
    let task = p.store.work_task(own.task_id)?;
    p.store.update_work_task_team(
        task.id,
        task.revision,
        TeamVersion {
            id: task.team.id,
            revision: task.team.revision,
        },
    )?;
    assert!(work::execute_tool(
        &mut p.store,
        run,
        "work_list",
        json!({"kind":"jobs"}),
        || false
    )
    .is_err());
    assert_eq!(p.store.work_questions(own.task_id)?.len(), 1);
    super::tests::complete(&mut session)?;
    Ok(())
}

#[test]
fn work_reads_page_utf8_and_reject_changed_content_and_cross_task_report_references() -> Result<()>
{
    let mut p = Project::try_new()?;
    let (client, settings, policy) = super::tests::setup(&mut p, Provider::Codex)?;
    let own = job(&mut p, settings.clone())?;
    let other = job(&mut p, settings)?;
    let input = work::SourceInput::Snapshot {
        uri: None,
        content: "할인 🌏 ".repeat(2000),
    };
    let source = p
        .store
        .create_work_source(own.task_id, "Original".into(), input.clone())?;
    let foreign = p
        .store
        .create_work_source(other.task_id, "Foreign".into(), input)?;
    let artifact = p.store.create_work_artifact(
        own.task_id,
        Some(own.id),
        "Result".into(),
        "text/plain".into(),
        "v1".into(),
    )?;
    p.store
        .send_conversation_message(own.conversation_id, "start", "Work", None)?;
    let mut session =
        ConversationSession::start(Store::open(&p.db)?, own.conversation_id, &client, &policy)?;
    let run = session.run().attempt_id;
    let mut offset = 0;
    let mut etag = None::<String>;
    let mut content = String::new();
    loop {
        let page = work::execute_tool(
            &mut p.store,
            run,
            "work_read",
            json!({"address":source.version_address,"offset":offset,"etag":etag,"max_bytes":511}),
            || false,
        )?;
        let chunk = page["text"].as_str().unwrap();
        assert!(chunk.len() <= 511);
        content.push_str(chunk);
        etag = Some(page["etag"].as_str().unwrap().into());
        match page["next_offset"].as_u64() {
            Some(next) => offset = next,
            None => break,
        }
    }
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&content)?,
        serde_json::to_value(&source)?
    );
    let page = work::execute_tool(
        &mut p.store,
        run,
        "work_read",
        json!({"address":source.address,"max_bytes":100}),
        || false,
    )?;
    p.store.update_work_source(
        source.id,
        0,
        "Changed".into(),
        work::SourceInput::Snapshot {
            uri: None,
            content: "v2".into(),
        },
    )?;
    assert!(work::execute_tool(
        &mut p.store,
        run,
        "work_read",
        json!({"address":source.address,"offset":page["next_offset"],"etag":page["etag"]}),
        || false
    )
    .is_err());
    assert!(work::execute_tool(
        &mut p.store,
        run,
        "work_read",
        json!({"address":source.version_address,"offset":4}),
        || false
    )
    .is_err());
    for reference in [
        json!({"id":foreign.id,"revision":0}),
        json!({"id":source.id,"revision":99}),
    ] {
        assert!(work::execute_tool(&mut p.store,run,"work_report",json!({"request_id":"report","report":{"kind":"result","text":"Done","sources":[reference]}}),||false).is_err());
    }
    let args = json!({"request_id":"report","report":{"kind":"result","text":"Done","sources":[{"id":source.id,"revision":0}],"artifacts":[{"id":artifact.0.id,"version":1}]}});
    let result = work::execute_tool(&mut p.store, run, "work_report", args.clone(), || false)?;
    let mut reopened = Store::open(&p.db)?;
    assert_eq!(
        work::execute_tool(&mut reopened, run, "work_report", args, || false)?,
        result
    );
    let list = work::execute_tool(
        &mut p.store,
        run,
        "work_list",
        json!({"kind":"sources","limit":1}),
        || false,
    )?;
    assert_eq!(list["records"].as_array().unwrap().len(), 1);
    assert_eq!(list["records"][0]["id"], source.id);
    assert!(list["next_after"].is_null());
    super::tests::complete(&mut session)?;
    Ok(())
}

#[test]
fn record_and_request_receipt_roll_back_together_and_require_execution_ownership() -> Result<()> {
    let mut p = Project::try_new()?;
    let (client, settings, policy) = super::tests::setup(&mut p, Provider::Codex)?;
    let own = job(&mut p, settings)?;
    p.store
        .send_conversation_message(own.conversation_id, "start", "Work", None)?;
    let mut session =
        ConversationSession::start(Store::open(&p.db)?, own.conversation_id, &client, &policy)?;
    let run = session.run().attempt_id;
    p.store.db.execute_batch("CREATE TRIGGER fail_request BEFORE INSERT ON work_tool_requests BEGIN SELECT RAISE(ABORT,'receipt persistence failed'); END;")?;
    let args = json!({"request_id":"retry","question":"Choose?"});
    assert!(work::execute_tool(&mut p.store, run, "work_ask", args.clone(), || false).is_err());
    assert!(p.store.work_questions(own.task_id)?.is_empty());
    p.store.db.execute_batch("DROP TRIGGER fail_request")?;
    let result = work::execute_tool(&mut p.store, run, "work_ask", args.clone(), || false)?;
    let mut handles = Vec::new();
    for _ in 0..2 {
        let path = p.db.clone();
        let args = args.clone();
        handles.push(std::thread::spawn(move || -> Result<serde_json::Value> {
            work::execute_tool(&mut Store::open(&path)?, run, "work_ask", args, || false)
        }));
    }
    for handle in handles {
        assert_eq!(handle.join().unwrap()?, result);
    }
    assert_eq!(p.store.work_questions(own.task_id)?.len(), 1);
    let lease: (String, i64) = p.store.db.query_row(
        "SELECT workspace,task_id FROM leases WHERE attempt_id=?1",
        [run],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    p.store
        .db
        .execute("DELETE FROM leases WHERE attempt_id=?1", [run])?;
    assert!(work::execute_tool(
        &mut p.store,
        run,
        "work_list",
        json!({"kind":"jobs"}),
        || false
    )
    .is_err());
    p.store.db.execute(
        "INSERT INTO leases(workspace,task_id,attempt_id) VALUES(?1,?2,?3)",
        rusqlite::params![lease.0, lease.1, run],
    )?;
    super::tests::complete(&mut session)?;
    Ok(())
}

#[test]
fn work_admission_rechecks_team_authority_and_reserves_one_execution_slot() -> Result<()> {
    use std::sync::{Arc, Barrier};
    let mut p = Project::try_new()?;
    let (client, settings, policy) = super::tests::setup(&mut p, Provider::Codex)?;
    let job = job(&mut p, settings)?;
    p.store
        .send_conversation_message(job.conversation_id, "initial", "Implement coupons", None)?;
    let conversation = p.store.conversation(job.conversation_id)?;
    let authority =
        work::ToolConnection::bind(&p.store.db, conversation.id, &conversation.settings)?.unwrap();
    let discovery = client.discover(&mut p.store, &p.workspace)?;
    let connection = ConversationConnection {
        provider: client.provider,
        account: discovery.account().into(),
        billing: crate::Billing::Subscription,
        executable: client.executable,
        profile: client.profile,
        cli_version: discovery.cli_version().into(),
    };
    let observations = discovery.observations().to_vec();
    let task = p.store.work_task(job.task_id)?;
    let mut definition = task.team.definition;
    definition.roles[1].settings.instructions = "Changed for future jobs".into();
    let team = p
        .store
        .update_work_team(task.team.id, task.team.revision, definition)?;
    p.store.update_work_task_team(
        task.id,
        task.revision,
        TeamVersion {
            id: team.id,
            revision: team.revision,
        },
    )?;
    assert!(p
        .store
        .admit_conversation(
            &conversation,
            connection.clone(),
            &policy,
            &observations,
            Some(&authority)
        )
        .is_err());
    assert!(p.store.conversation_attempt(conversation.id)?.is_none());
    let authority =
        work::ToolConnection::bind(&p.store.db, conversation.id, &conversation.settings)?.unwrap();
    let barrier = Arc::new(Barrier::new(2));
    let writers: Vec<_> = (0..2)
        .map(|_| {
            let db = p.db.clone();
            let conversation = conversation.clone();
            let connection = connection.clone();
            let policy = policy.clone();
            let observations = observations.clone();
            let authority = authority.clone();
            let barrier = barrier.clone();
            std::thread::spawn(move || -> Result<_> {
                let mut store = Store::open(&db)?;
                barrier.wait();
                store.admit_conversation(
                    &conversation,
                    connection,
                    &policy,
                    &observations,
                    Some(&authority),
                )
            })
        })
        .collect();
    let results: Vec<_> = writers
        .into_iter()
        .map(|writer| writer.join().unwrap())
        .collect();
    assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 1);
    let runs = p.store.conversation_runs(conversation.id)?;
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].work, Some(authority));
    assert!(p.store.process(runs[0].attempt_id)?.is_none());
    Ok(())
}

#[test]
fn accepted_job_dispatch_rejects_settings_or_team_changes_before_the_worker_starts() -> Result<()> {
    let mut p = Project::try_new()?;
    let (client, settings, policy) = super::tests::setup(&mut p, Provider::Codex)?;
    let first = job(&mut p, settings.clone())?;
    let (start, _) =
        p.store
            .prepare_work_job_start(first.task_id, "start", "work", "Implement coupons")?;
    let mut edited = settings.clone();
    edited.instructions = "Use these instructions on the next explicit start".into();
    p.store
        .update_conversation(start.conversation_id, 0, edited, None)?;
    let mut runtime = ConversationRuntime::new();
    assert!(runtime
        .start_work_job(Store::open(&p.db)?, &start, client.clone(), policy.clone())
        .is_err());
    p.store
        .update_conversation(start.conversation_id, 1, settings, None)?;
    let task = p.store.work_task(first.task_id)?;
    p.store.update_work_task_team(
        task.id,
        task.revision,
        TeamVersion {
            id: task.team.id,
            revision: task.team.revision,
        },
    )?;
    assert!(runtime
        .start_work_job(Store::open(&p.db)?, &start, client, policy)
        .is_err());
    assert_eq!(runtime.active_count(), 0);
    assert!(p
        .store
        .conversation_attempt(start.conversation_id)?
        .is_none());
    Ok(())
}
