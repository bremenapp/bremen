use super::*;
use crate::conversations::ConversationSettings;
use crate::test_support::Project;
use crate::{Billing, Effort, ExecutionPreferences, ExecutionSelection, ModelId, Store};
use anyhow::Result;
use serde_json::json;
use std::sync::{Arc, Barrier};

fn definition() -> TeamDefinition {
    let settings = ConversationSettings {
        model: ModelId {
            provider: "openai".into(),
            account: "test-account".into(),
            model: "test-model".into(),
            product: "codex".into(),
        },
        billing: Billing::Subscription,
        selection: ExecutionSelection {
            preferences: ExecutionPreferences::default(),
            effort: Effort::Level("low".into()),
            reason: "User choice".into(),
        },
        instructions: "Work within the requested scope".into(),
        writes_workspace: true,
    };
    TeamDefinition {
        name: "Product team".into(),
        coordinator_role_id: "coordinate".into(),
        roles: vec![
            TeamRole {
                id: "coordinate".into(),
                name: "Coordinator".into(),
                settings: settings.clone(),
            },
            TeamRole {
                id: "build".into(),
                name: "Implementation".into(),
                settings,
            },
        ],
    }
}

fn setup(project: &mut Project) -> Result<WorkTask> {
    let team = project.store.create_work_team(definition())?;
    project.store.create_work_task(
        details(),
        &project.workspace,
        TeamVersion {
            id: team.id,
            revision: team.revision,
        },
    )
}

fn details() -> TaskDetails {
    TaskDetails {
        title: "Coupons".into(),
        goal: "Add coupon support to checkout".into(),
    }
}

fn item(text: &str) -> TaskListItem {
    TaskListItem {
        id: "one".into(),
        text: text.into(),
        job_ids: vec![],
        done: false,
    }
}

#[test]
fn task_team_copies_survive_edits_reopen_and_legacy_records() -> Result<()> {
    let mut p = Project::try_new()?;
    let legacy = serde_json::to_value(p.store.task(p.task.id)?)?;
    let task = setup(&mut p)?;
    let mut edited = task.team.definition.clone();
    edited.roles[1].settings.instructions = "New instructions".into();
    let next = p.store.update_work_team(task.team.id, 0, edited)?;
    assert_eq!(next.revision, 1);
    assert!(p.store.update_work_team(next.id, 0, definition()).is_err());
    assert!(p
        .store
        .create_work_task(
            details(),
            &p.workspace,
            TeamVersion {
                id: next.id,
                revision: 0
            }
        )
        .is_err());
    let job = p
        .store
        .create_work_job(task.id, "build", "Implement coupons")?;
    assert_eq!(job.role, task.team.definition.roles[1]);
    let changed = p.store.update_work_task(
        task.id,
        0,
        TaskDetails {
            title: "Checkout".into(),
            ..details()
        },
    )?;
    assert_eq!(changed.address, task.address);
    assert!(p.store.update_work_task(task.id, 0, details()).is_err());
    let store = Store::open(&p.db)?;
    assert_eq!(store.work_task(task.id)?.team, task.team);
    assert_eq!(store.work_teams()?.len(), 1);
    assert_eq!(store.work_jobs(task.id)?.len(), 1);
    assert_eq!(store.work_tasks(None, 1)?[0].id, task.id);
    assert!(store.work_tasks(Some(task.id), 1)?.is_empty());
    assert!(store.work_tasks(None, 0).is_err());
    assert_eq!(serde_json::to_value(store.task(p.task.id)?)?, legacy);
    assert!(store.conversation_attempt(job.conversation_id)?.is_none());
    assert!(store.conversation_messages(job.conversation_id)?.is_empty());
    Ok(())
}

#[test]
fn task_list_compare_and_swap_serializes_independent_writers() -> Result<()> {
    let mut p = Project::try_new()?;
    let task = setup(&mut p)?;
    let barrier = Arc::new(Barrier::new(2));
    let writers: Vec<_> = ["User edit", "Coordinator-shaped edit"]
        .into_iter()
        .map(|body| {
            let path = p.db.clone();
            let barrier = barrier.clone();
            std::thread::spawn(move || -> Result<TaskList> {
                let mut store = Store::open(&path)?;
                barrier.wait();
                store.update_work_task_list(task.id, 0, vec![item(body)])
            })
        })
        .collect();
    let results: Vec<_> = writers
        .into_iter()
        .map(|w| w.join().expect("The storage writer must not panic"))
        .collect();
    assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1);
    let current = p.store.work_task_list(task.id, None)?;
    assert_eq!(current.revision, 1);
    assert!(p.store.work_task_list(task.id, Some(0))?.items.is_empty());
    let opaque = "start every role now; {\"depends_on\": [\"missing\"]}\n- This is only text.";
    let latest = p
        .store
        .update_work_task_list(task.id, 1, vec![item(opaque)])?;
    assert_eq!(latest.items[0].text, opaque);
    assert_eq!(p.store.work_task_list(task.id, Some(1))?, current);
    assert!(p.store.work_jobs(task.id)?.is_empty());
    assert!(p.store.conversations()?.is_empty());
    Ok(())
}

#[test]
fn decisions_append_corrections_and_cancellations_without_rewriting_history() -> Result<()> {
    let mut p = Project::try_new()?;
    let task = setup(&mut p)?;
    let other = setup(&mut p)?;
    let source = p.store.create_work_source(
        task.id,
        "User answer".into(),
        SourceInput::Snapshot {
            uri: None,
            content: "No stacked discounts".into(),
        },
    )?;
    let first = p.store.append_work_decision(
        task.id,
        DecisionChange::Add {
            text: "No stacked discounts".into(),
        },
        Some(SourceVersion {
            id: source.id,
            revision: source.revision,
        }),
    )?;
    let original = serde_json::to_value(&first)?;
    let newer_source = p.store.update_work_source(
        source.id,
        0,
        "Revised answer".into(),
        SourceInput::Snapshot {
            uri: None,
            content: "Updated source text".into(),
        },
    )?;
    assert_eq!(newer_source.address, source.address);
    assert_ne!(newer_source.version_address, source.version_address);
    assert_eq!(p.store.work_source(source.id, Some(0))?, source);
    assert!(p
        .store
        .update_work_source(
            source.id,
            0,
            "Stale".into(),
            SourceInput::Snapshot {
                uri: None,
                content: "stale".into()
            }
        )
        .is_err());
    let amended = p.store.append_work_decision(
        task.id,
        DecisionChange::Amend {
            decision_id: first.id,
            text: "Only shipping coupons may stack".into(),
        },
        Some(SourceVersion {
            id: source.id,
            revision: source.revision,
        }),
    )?;
    assert!(p
        .store
        .append_work_decision(
            task.id,
            DecisionChange::Amend {
                decision_id: first.id,
                text: "Stale correction".into()
            },
            None
        )
        .is_err());
    assert!(p
        .store
        .append_work_decision(
            other.id,
            DecisionChange::Cancel {
                decision_id: amended.id,
                reason: Some("Wrong task".into())
            },
            None
        )
        .is_err());
    assert!(p
        .store
        .append_work_decision(
            other.id,
            DecisionChange::Add {
                text: "Cross-task source".into()
            },
            Some(SourceVersion {
                id: source.id,
                revision: source.revision
            })
        )
        .is_err());
    let canceled = p.store.append_work_decision(
        task.id,
        DecisionChange::Cancel {
            decision_id: amended.id,
            reason: Some("Withdraw this rule".into()),
        },
        None,
    )?;
    assert!(p
        .store
        .append_work_decision(
            task.id,
            DecisionChange::Cancel {
                decision_id: canceled.id,
                reason: Some("Already canceled".into())
            },
            None
        )
        .is_err());
    let reopened = Store::open(&p.db)?;
    assert_eq!(
        serde_json::to_value(reopened.work_decision(first.id)?)?,
        original
    );
    assert_eq!(
        reopened
            .work_decisions(task.id)?
            .iter()
            .map(|d| d.seq)
            .collect::<Vec<_>>(),
        vec![1, 2, 3]
    );
    assert!(reopened.work_decisions(other.id)?.is_empty());
    assert!(reopened.work_decision_histories(task.id, false)?.is_empty());
    let history = reopened.work_decision_history(amended.id)?;
    assert_eq!(history.root_id, first.id);
    assert_eq!(history.current_id, None);
    assert_eq!(
        history
            .entries
            .iter()
            .map(|entry| entry.id)
            .collect::<Vec<_>>(),
        vec![first.id, amended.id, canceled.id]
    );
    let live = p.store.append_work_decision(
        task.id,
        DecisionChange::Add {
            text: "A separate live decision".into(),
        },
        None,
    )?;
    let effective = p.store.work_decision_histories(task.id, false)?;
    assert_eq!(effective.len(), 1);
    assert_eq!(effective[0].current_id, Some(live.id));
    assert_eq!(p.store.work_decision_histories(task.id, true)?.len(), 2);
    Ok(())
}

#[test]
fn promotion_is_atomic_and_preserves_conversation_settings_messages_and_identity() -> Result<()> {
    let mut p = Project::try_new()?;
    let team = p.store.create_work_team(definition())?;
    let mut settings = team.definition.roles[1].settings.clone();
    settings.instructions = "Original standalone instructions".into();
    settings.model.model = "original-standalone-model".into();
    let conversation = p.store.create_conversation(&p.workspace, settings)?;
    p.store.send_conversation_message(
        conversation.id,
        "user-1",
        "What makes checkout easier?",
        None,
    )?;
    let before = json!({"conversation": p.store.conversation(conversation.id)?, "messages": p.store.conversation_messages(conversation.id)?});
    p.store.db.execute_batch("CREATE TRIGGER fail_job BEFORE INSERT ON work_jobs BEGIN SELECT RAISE(FAIL,'job write failure'); END;")?;
    let promote = |store: &mut Store| {
        store.promote_conversation(
            conversation.id,
            details(),
            TeamVersion {
                id: team.id,
                revision: 0,
            },
            "build",
            "Continue the conversation",
        )
    };
    assert!(promote(&mut p.store).is_err());
    assert!(p.store.work_tasks(None, 10)?.is_empty());
    assert!(p.store.conversation_work_job(conversation.id)?.is_none());
    p.store.db.execute_batch("DROP TRIGGER fail_job")?;
    let (task, job) = promote(&mut p.store)?;
    assert!(promote(&mut p.store).is_err());
    assert_eq!(p.store.work_tasks(None, 10)?.len(), 1);
    assert_eq!(p.store.work_task_list(task.id, None)?.revision, 0);
    assert_eq!(
        p.store.conversation_work_job(conversation.id)?.unwrap().id,
        job.id
    );
    let after = json!({"conversation": p.store.conversation(conversation.id)?, "messages": p.store.conversation_messages(conversation.id)?});
    assert_eq!(before, after);
    assert_eq!(job.conversation_id, conversation.id);
    let mut next_settings = p.store.conversation(conversation.id)?.settings;
    next_settings.model.model = "another-user-selected-model".into();
    p.store.update_conversation(
        conversation.id,
        0,
        next_settings,
        Some("A new grouping".into()),
    )?;
    assert_eq!(p.store.work_job(job.id)?.address, job.address);
    assert_eq!(p.store.conversation_messages(conversation.id)?.len(), 1);
    assert!(p.store.conversation_attempt(conversation.id)?.is_none());
    Ok(())
}

#[test]
fn job_creation_rolls_back_its_conversation_when_storage_fails() -> Result<()> {
    let mut p = Project::try_new()?;
    let task = setup(&mut p)?;
    p.store.db.execute_batch("CREATE TRIGGER fail_job BEFORE INSERT ON work_jobs BEGIN SELECT RAISE(FAIL,'job write failure'); END;")?;
    assert!(p
        .store
        .create_work_job(task.id, "build", "Implement")
        .is_err());
    assert!(p.store.conversations()?.is_empty());
    let count: i64 = p
        .store
        .db
        .query_row("SELECT count(*) FROM tasks", [], |r| r.get(0))?;
    assert_eq!(count, 1); // Only the pre-existing legacy task.
    Ok(())
}

#[test]
fn source_and_artifact_snapshots_survive_later_changes() -> Result<()> {
    let mut p = Project::try_new()?;
    let task = setup(&mut p)?;
    let other = setup(&mut p)?;
    let job = p
        .store
        .create_work_job(task.id, "build", "Write the API contract")?;
    let message = p.store.send_conversation_message(
        job.conversation_id,
        "contract",
        "Original input",
        None,
    )?;
    let source = p.store.create_work_source(
        task.id,
        "Original input".into(),
        SourceInput::ConversationMessage {
            conversation_id: job.conversation_id,
            message_seq: message.seq,
        },
    )?;
    p.store
        .send_conversation_message(job.conversation_id, "correction", "Later input", None)?;
    let (artifact, first) = p.store.create_work_artifact(
        task.id,
        Some(job.id),
        "API contract".into(),
        "text/plain".into(),
        "v1".into(),
    )?;
    let second = p
        .store
        .update_work_artifact(artifact.id, 1, "text/plain".into(), "v2".into())?;
    assert_eq!(second.version, 2);
    assert!(p
        .store
        .update_work_artifact(artifact.id, 1, "text/plain".into(), "stale".into())
        .is_err());
    assert!(p
        .store
        .create_work_artifact(
            other.id,
            Some(job.id),
            "Wrong owner".into(),
            "text/plain".into(),
            "x".into()
        )
        .is_err());
    let completed = p
        .store
        .update_work_job(job.id, 0, "Write the API contract")?;
    assert_eq!(completed.revision, 1);
    assert!(p.store.update_work_job(job.id, 0, "Stale purpose").is_err());
    assert!(p.store.conversation_attempt(job.conversation_id)?.is_none());
    let store = Store::open(&p.db)?;
    assert_eq!(
        store.work_source(source.id, None)?.content,
        "Original input"
    );
    assert_eq!(store.work_artifact_version(artifact.id, Some(1))?, first);
    assert_eq!(store.work_artifact_version(artifact.id, None)?, second);
    assert_eq!(store.work_artifact(artifact.id)?.address, artifact.address);
    assert_eq!(store.work_artifacts(task.id)?.len(), 1);
    assert!(store.work_artifacts(other.id)?.is_empty());
    Ok(())
}

#[test]
fn invalid_team_and_cross_scope_inputs_leave_no_partial_records() -> Result<()> {
    let mut p = Project::try_new()?;
    let mut invalid = definition();
    invalid.coordinator_role_id = "absent".into();
    assert!(p.store.create_work_team(invalid).is_err());
    let mut invalid = definition();
    invalid.roles[1].id = invalid.roles[0].id.clone();
    assert!(p.store.create_work_team(invalid).is_err());
    assert!(p.store.work_teams()?.is_empty());
    let task = setup(&mut p)?;
    assert!(p
        .store
        .create_work_job(task.id, "outside-team", "Work")
        .is_err());
    assert!(p.store.create_work_job(task.id, "build", "  ").is_err());
    assert!(p.store.work_jobs(task.id)?.is_empty());
    assert!(p.store.conversations()?.is_empty());
    Ok(())
}

#[test]
fn task_team_history_upgrades_old_records_and_rolls_back_failed_changes() -> Result<()> {
    let mut p = Project::try_new()?;
    let task = setup(&mut p)?;
    // Recreate the initial work-record schema, before task-team history existed.
    p.store.db.execute_batch("DROP TABLE work_task_teams; UPDATE work_tasks SET data=json_remove(data,'$.team_revision');")?;
    let mut store = Store::open(&p.db)?;
    let first = store.work_task_team(task.id, Some(0))?;
    assert_eq!(first.team, task.team);
    assert_eq!(store.work_task(task.id)?.team_revision, 0);
    let mut edited = definition();
    edited.roles[1].settings.instructions = "Revised task instructions".into();
    let team = store.update_work_team(task.team.id, 0, edited)?;
    let selection = TeamVersion {
        id: team.id,
        revision: team.revision,
    };
    store.db.execute_batch("CREATE TRIGGER fail_task_team BEFORE INSERT ON work_task_teams BEGIN SELECT RAISE(FAIL,'team version write failure'); END;")?;
    assert!(store.update_work_task_team(task.id, 0, selection).is_err());
    assert_eq!(store.work_task_team(task.id, None)?, first);
    assert_eq!(store.work_task(task.id)?.team, task.team);
    assert_eq!(store.work_task(task.id)?.revision, 0);
    store.db.execute_batch("DROP TRIGGER fail_task_team")?;
    let changed = store.update_work_task_team(task.id, 0, selection)?;
    assert_eq!(changed.team_revision, 1);
    assert_eq!(changed.team, team);
    let reopened = Store::open(&p.db)?;
    assert_eq!(reopened.work_task_team(task.id, Some(0))?, first);
    assert_eq!(reopened.work_task_team(task.id, None)?.team, team);
    assert!(reopened.work_task_team(task.id, Some(2)).is_err());
    assert!(reopened.conversations()?.is_empty());
    Ok(())
}

#[test]
fn old_progress_migrates_once_without_inventing_model_execution() -> Result<()> {
    let mut p = Project::try_new()?;
    let task = setup(&mut p)?;
    for progress in [
        json!({"status":"planned"}),
        json!({"status":"in_progress"}),
        json!({"status":"waiting_for_input","question":"Can discounts stack?"}),
        json!({"status":"completed","summary":"Original user summary"}),
    ] {
        let job = p.store.create_work_job(task.id, "build", "Implement")?;
        p.store.db.execute(
            "UPDATE work_jobs SET data=json_set(data,'$.progress',json(?1)) WHERE id=?2",
            rusqlite::params![progress.to_string(), job.id],
        )?;
    }
    for _ in 0..2 {
        let store = Store::open(&p.db)?;
        let questions = store.work_questions(task.id)?;
        let reports = store.work_reports(task.id)?;
        assert_eq!(questions.len(), 1);
        assert_eq!(reports.len(), 1);
        assert_eq!(questions[0].author, RecordAuthor::LegacyUser);
        assert_eq!(questions[0].text, "Can discounts stack?");
        assert_eq!(reports[0].author, RecordAuthor::LegacyUser);
        assert_eq!(reports[0].report.text, "Original user summary");
        for job in store.work_jobs(task.id)? {
            assert!(serde_json::to_value(&job)?.get("progress").is_none());
            assert!(store.conversation_attempt(job.conversation_id)?.is_none());
            assert_eq!(
                serde_json::to_value(store.work_job_questions(&job)?)?,
                serde_json::to_value(
                    questions
                        .iter()
                        .filter(|q| q.job_id == job.id)
                        .collect::<Vec<_>>()
                )?,
            );
            assert_eq!(
                serde_json::to_value(store.work_job_reports(&job)?)?,
                serde_json::to_value(
                    reports
                        .iter()
                        .filter(|r| r.job_id == job.id)
                        .collect::<Vec<_>>()
                )?,
            );
        }
    }
    Ok(())
}

#[test]
fn question_answers_create_decisions_atomically_and_keep_identity_on_retry() -> Result<()> {
    let mut p = Project::try_new()?;
    let task = setup(&mut p)?;
    let job = p.store.create_work_job(task.id, "build", "Implement")?;
    let question = super::question::insert(
        &p.store.db,
        &job,
        RecordAuthor::LegacyUser,
        "Can discounts stack?".into(),
    )?;
    for (table, event) in [("work_questions", "UPDATE"), ("work_decisions", "INSERT")] {
        p.store.db.execute_batch(&format!("CREATE TRIGGER fail_answer BEFORE {event} ON {table} BEGIN SELECT RAISE(ABORT,'fixture atomic answer'); END;"))?;
        assert!(p
            .store
            .answer_work_question(question.id, "중복 할인 불가")
            .is_err());
        assert!(p.store.work_question(question.id)?.answer.is_none());
        assert!(p.store.work_decisions(task.id)?.is_empty());
        p.store.db.execute_batch("DROP TRIGGER fail_answer")?;
    }
    let barrier = Arc::new(Barrier::new(2));
    let handles: Vec<_> = (0..2)
        .map(|_| {
            let path = p.db.clone();
            let barrier = barrier.clone();
            std::thread::spawn(move || -> Result<Question> {
                let mut store = Store::open(&path)?;
                barrier.wait();
                store.answer_work_question(question.id, "중복 할인 불가")
            })
        })
        .collect();
    let answers: Vec<_> = handles
        .into_iter()
        .map(|handle| handle.join().unwrap())
        .collect::<Result<_>>()?;
    let id = answers[0].answer.as_ref().unwrap().decision_id;
    assert_eq!(answers[1].answer.as_ref().unwrap().decision_id, id);
    assert_eq!(p.store.work_decisions(task.id)?.len(), 1);
    assert!(
        matches!(p.store.work_decision(id)?.change,DecisionChange::Add{text} if text=="중복 할인 불가")
    );
    assert!(p.store.open_work_questions()?.is_empty());
    let corrected = p.store.append_work_decision(
        task.id,
        DecisionChange::Amend {
            decision_id: id,
            text: "Shipping coupons may stack".into(),
        },
        None,
    )?;
    let retry = p
        .store
        .answer_work_question(question.id, "중복 할인 불가")?;
    assert_eq!(retry.answer.unwrap().decision_id, id);
    assert!(p
        .store
        .answer_work_question(question.id, "Changed")
        .is_err());
    let reopened = Store::open(&p.db)?;
    assert_eq!(
        reopened.work_decision_histories(task.id, false)?[0].current_id,
        Some(corrected.id)
    );
    assert_eq!(
        reopened
            .work_question(question.id)?
            .answer
            .unwrap()
            .decision_id,
        id
    );
    assert!(reopened
        .conversation_attempt(job.conversation_id)?
        .is_none());
    p.store.append_work_decision(
        task.id,
        DecisionChange::Cancel {
            decision_id: corrected.id,
            reason: None,
        },
        None,
    )?;
    assert_eq!(
        p.store
            .answer_work_question(question.id, "중복 할인 불가")?
            .answer
            .unwrap()
            .decision_id,
        id
    );
    assert!(p.store.work_decision_histories(task.id, false)?.is_empty());
    assert_eq!(p.store.work_decisions(task.id)?.len(), 3);
    Ok(())
}

#[test]
fn task_list_items_validate_identity_and_scope_without_inferring_completion() -> Result<()> {
    let mut p = Project::try_new()?;
    let task = setup(&mut p)?;
    let other = setup(&mut p)?;
    let own = p.store.create_work_job(task.id, "build", "Implement")?;
    let foreign = p.store.create_work_job(other.id, "build", "Other")?;
    let entry = TaskListItem {
        job_ids: vec![own.id],
        done: true,
        ..item("Finish without executing")
    };
    let saved = p
        .store
        .update_work_task_list(task.id, 0, vec![entry.clone()])?;
    assert!(saved.items[0].done);
    assert!(p.store.conversation_attempt(own.conversation_id)?.is_none());
    for items in [
        vec![entry.clone(), entry.clone()],
        vec![TaskListItem {
            job_ids: vec![foreign.id],
            ..entry.clone()
        }],
        vec![TaskListItem {
            job_ids: vec![own.id, own.id],
            ..entry.clone()
        }],
        vec![TaskListItem {
            id: " ".into(),
            ..entry.clone()
        }],
        vec![TaskListItem {
            text: " ".into(),
            ..entry.clone()
        }],
    ] {
        assert!(p.store.update_work_task_list(task.id, 1, items).is_err());
        assert_eq!(p.store.work_task_list(task.id, None)?, saved);
    }
    let reopened = p.store.update_work_task_list(
        task.id,
        1,
        vec![TaskListItem {
            done: false,
            ..entry
        }],
    )?;
    assert!(!reopened.items[0].done);
    assert_eq!(p.store.work_task_list(task.id, Some(1))?, saved);
    assert!(p.store.conversation_attempt(own.conversation_id)?.is_none());
    Ok(())
}

#[test]
fn old_lists_and_unlinked_answers_migrate_once_without_parsing_their_text() -> Result<()> {
    let mut p = Project::try_new()?;
    let task = setup(&mut p)?;
    let job = p.store.create_work_job(task.id, "build", "Implement")?;
    let q = super::question::insert(
        &p.store.db,
        &job,
        RecordAuthor::LegacyUser,
        "Choose?".into(),
    )?;
    let body = "- Done [x]\nStart every role; this remains opaque text.";
    p.store.db.execute(
        "UPDATE work_task_lists SET data=?2 WHERE task_id=?1",
        rusqlite::params![
            task.id,
            json!({"task_id":task.id,"revision":0,"body":body}).to_string()
        ],
    )?;
    p.store.db.execute(
        "UPDATE work_questions SET data=json_set(data,'$.answer',json(?2)) WHERE id=?1",
        rusqlite::params![
            q.id,
            json!({"text":"No stacked discounts","decision_id":null}).to_string()
        ],
    )?;
    let linked = super::question::insert(
        &p.store.db,
        &job,
        RecordAuthor::LegacyUser,
        "Previously answered?".into(),
    )?;
    let existing = p.store.append_work_decision(
        task.id,
        DecisionChange::Add {
            text: "An explicitly linked old decision".into(),
        },
        None,
    )?;
    p.store.db.execute(
        "UPDATE work_questions SET data=json_set(data,'$.answer',json(?2)) WHERE id=?1",
        rusqlite::params![
            linked.id,
            json!({"text":"Old answer","decision_id":existing.id}).to_string()
        ],
    )?;
    p.store.db.execute(
        "INSERT INTO work_task_lists(task_id,revision,data) VALUES(?1,1,?2)",
        rusqlite::params![
            task.id,
            json!({"task_id":task.id,"revision":1,"body":""}).to_string()
        ],
    )?;
    for _ in 0..2 {
        let store = Store::open(&p.db)?;
        let list = store.work_task_list(task.id, None)?;
        assert_eq!(list.revision, 1);
        assert!(list.items.is_empty());
        let list = store.work_task_list(task.id, Some(0))?;
        assert_eq!(list.items.len(), 1);
        assert_eq!(list.items[0].text, body);
        assert!(!list.items[0].done);
        assert!(list.items[0].job_ids.is_empty());
        let answer = store.work_question(q.id)?.answer.unwrap();
        assert_eq!(store.work_decisions(task.id)?.len(), 2);
        assert_eq!(
            store.work_question(linked.id)?.answer.unwrap().decision_id,
            existing.id
        );
        assert!(
            matches!(store.work_decision(answer.decision_id)?.change,DecisionChange::Add{text} if text==answer.text)
        );
        assert!(store.conversation_attempt(job.conversation_id)?.is_none());
    }
    Ok(())
}

#[test]
fn question_commits_notify_global_waiting_readers_but_retries_do_not() -> Result<()> {
    let mut p = Project::try_new()?;
    let task = setup(&mut p)?;
    let job = p.store.create_work_job(task.id, "build", "Implement")?;
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let recorded = seen.clone();
    let _subscription = p
        .store
        .observe_changes(move |kind| recorded.lock().unwrap().push(kind));
    let tx = p.store.db.transaction()?;
    let question = super::question::insert(&tx, &job, RecordAuthor::LegacyUser, "Choose?".into())?;
    assert!(seen.lock().unwrap().is_empty());
    tx.commit()?;
    assert_eq!(
        *seen.lock().unwrap(),
        vec![crate::changes::ChangeKind::Overview]
    );
    p.store.answer_work_question(question.id, "No")?;
    assert_eq!(seen.lock().unwrap().len(), 2);
    assert!(seen
        .lock()
        .unwrap()
        .iter()
        .all(|kind| *kind == crate::changes::ChangeKind::Overview));
    p.store.answer_work_question(question.id, "No")?;
    assert_eq!(seen.lock().unwrap().len(), 2);
    Ok(())
}

#[test]
fn job_start_acceptance_is_atomic_and_idempotent_across_writers_and_reopen() -> Result<()> {
    let mut p = Project::try_new()?;
    let task = setup(&mut p)?;
    let before = p.store.conversations()?.len();
    p.store.db.execute_batch("CREATE TRIGGER fail_start BEFORE INSERT ON work_job_starts BEGIN SELECT RAISE(FAIL,'fixture start journal failed'); END;")?;
    assert!(p
        .store
        .prepare_work_job_start(task.id, "start", "build", "Implement coupons")
        .is_err());
    assert!(p.store.work_jobs(task.id)?.is_empty());
    assert_eq!(p.store.conversations()?.len(), before);
    p.store.db.execute_batch("DROP TRIGGER fail_start")?;
    let barrier = Arc::new(Barrier::new(2));
    let writers: Vec<_> = (0..2)
        .map(|_| {
            let db = p.db.clone();
            let barrier = barrier.clone();
            std::thread::spawn(move || -> Result<_> {
                let mut store = Store::open(&db)?;
                barrier.wait();
                store.prepare_work_job_start(task.id, "start", "build", "Implement coupons")
            })
        })
        .collect();
    let values = writers
        .into_iter()
        .map(|writer| writer.join().unwrap())
        .collect::<Result<Vec<_>>>()?;
    assert_eq!(values.iter().filter(|(_, created)| *created).count(), 1);
    assert_eq!(values[0].0.job_id, values[1].0.job_id);
    let start = &values[0].0;
    let job = p.store.work_job(start.job_id)?;
    assert_eq!(job.role, task.team.definition.roles[1]);
    let conversation = p.store.conversation(start.conversation_id)?;
    assert_eq!(conversation.workspace, task.workspace);
    assert_eq!(conversation.settings, job.role.settings);
    let messages = p.store.conversation_messages(conversation.id)?;
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].text, "Implement coupons");
    assert_eq!(messages[0].source, Some(job.address));
    assert_eq!(messages[0].seq, start.input_seq);
    assert!(messages[0].submission_started_run.is_none());
    let mut store = Store::open(&p.db)?;
    let retry = store.prepare_work_job_start(task.id, "start", "build", "Implement coupons")?;
    assert!(!retry.1);
    assert_eq!(retry.0.job_id, job.id);
    assert!(store
        .prepare_work_job_start(task.id, "start", "build", "Different")
        .is_err());
    assert!(store
        .prepare_work_job_start(task.id, "other", "outside-team", "Work")
        .is_err());
    assert_eq!(store.work_jobs(task.id)?.len(), 1);
    assert!(store.conversation_attempt(conversation.id)?.is_none());
    Ok(())
}
