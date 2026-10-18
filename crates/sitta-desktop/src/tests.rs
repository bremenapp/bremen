use super::*;
use crate::test_support as support;
use sitta_core::interactive::{Action, Snapshot};
use std::time::{Duration, Instant};
use support::{Project, Provider as FixtureProvider};

#[path = "account_tests.rs"]
mod accounts;
#[path = "notification_tests.rs"]
mod notifications;
#[path = "recommendation_tests.rs"]
mod recommendations;

fn fixture() -> Result<(Project, AppHost)> {
    let mut p = Project::new()?;
    let client = p.fixture(FixtureProvider::Codex)?;
    let mut host = AppHost::open(p.root.path())?;
    host.dispatch(Request::Connect {
        client: Client::new(Provider::Codex, client.executable),
        workspace: Some(p.workspace.clone()),
        max_percent: 90.0,
        limits: BTreeMap::new(),
    })?;
    host.dispatch(Request::ConfigureTeam {
        expected: host.store.default_team()?.reference,
        model: host.settings.catalog[0].model.clone(),
        effort: "high".into(),
    })?;
    p.pin_fixture_team(host.store.default_team()?.reference)?;
    // These fixtures exercise retained approval prompts and stale UI receipts
    // on historical tasks. New delegated execution is covered in core control tests.
    p.use_legacy_permissions()?;
    host.dispatch(Request::PrepareTask { task_id: p.task.id })?;
    Ok((p, host))
}
fn snapshot(host: &AppHost) -> Result<Snapshot> {
    host.view.as_ref().unwrap().1.snapshot()
}
fn apply(host: &mut AppHost, action: Action) -> Result<Value> {
    host.dispatch(Request::Action {
        task_id: host.view.as_ref().unwrap().0,
        action,
    })
}
fn run(host: &mut AppHost) -> Result<()> {
    let s = snapshot(host)?;
    apply(
        host,
        Action::Run {
            session: s.session,
            revision: s.revision,
            workflow_revision: s.workflow_revision,
        },
    )?;
    Ok(())
}
fn respond(host: &mut AppHost, s: &Snapshot) -> Result<Value> {
    apply(
        host,
        Action::Respond {
            session: s.session.clone(),
            revision: s.revision,
            request_id: s.pending.as_ref().unwrap().id,
            accept: true,
        },
    )
}
fn approve_fixture_file(host: &mut AppHost) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut last_request = None;
    loop {
        let state = snapshot(host)?;
        if !state.running {
            return Ok(());
        }
        if let Some(request) = &state.pending {
            if Some(request.id) != last_request {
                ensure!(
                    request.kind == "codex_approval"
                        && request.detail["method"] == "item/fileChange/requestApproval",
                    "unexpected fixture request: {request:?}"
                );
                respond(host, &state)?;
                last_request = Some(request.id);
            }
        }
        ensure!(Instant::now() < deadline, "unexpected state: {state:?}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn wait(host: &AppHost, predicate: impl Fn(&Snapshot) -> bool) -> Result<Snapshot> {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let s = snapshot(host)?;
        if predicate(&s) {
            return Ok(s);
        }
        ensure!(Instant::now() < deadline, "unexpected state: {s:?}");
        std::thread::sleep(Duration::from_millis(10));
    }
}
fn response(p: &Project, host: &AppHost, action: flow::Action) -> Result<()> {
    let workflow = host.store.workflow(p.task.id)?.unwrap();
    let team = host.store.execution_snapshot(workflow.team)?;
    let plan = host
        .store
        .task_plan(p.task.id)?
        .is_none()
        .then(|| TaskPlan {
            responsibilities: team
                .config
                .roles
                .iter()
                .filter(|r| r.required || r.id == workflow.source.role)
                .map(|r| RoleResponsibility {
                    requires_review: false,
                    role: r.id.clone(),
                    scope: "Inspect the temporary project".into(),
                    acceptance: "The local fixture completes".into(),
                })
                .collect(),
            omitted: team
                .config
                .roles
                .iter()
                .filter(|r| !r.required && r.id != workflow.source.role)
                .map(|r| OmittedRole {
                    role: r.id.clone(),
                    reason: "Unneeded for this fixture".into(),
                })
                .collect(),
            reason: "Local app host test".into(),
        });
    let text = serde_json::to_string(&flow::Decision {
        next_instruction: None,
        notes: vec![],
        pull_request: None,
        response: Some("로컬 앱 실행 확인".into()),
        plan,
        contribution: Some(Assessment {
            summary: "Inspected fixture".into(),
            evidence: "The temporary project was inspected".into(),
            limitations: vec![],
        }),
        progress: Progress {
            completed: vec!["inspected".into()],
            remaining: vec![],
            constraints: vec![],
        },
        action,
    })?;
    p.mode(FixtureProvider::Codex, "workflow")?;
    fs::write(
        p.root.path().join("codex/workflow.json"),
        serde_json::to_vec(&json!({"text":text,"write":null}))?,
    )?;
    Ok(())
}
fn command(p: &Project, host: &AppHost, code: &str) -> Result<()> {
    response(
        p,
        host,
        flow::Action::Check {
            commands: vec![CommandRequest {
                program: "/usr/bin/python3".into(),
                args: vec!["-c".into(), code.into()],
                directory: ".".into(),
            }],
            on_success: None,
            on_failure: host.store.workflow(p.task.id)?.unwrap().source,
        },
    )
}

#[test]
fn settings_tasks_and_teams_survive_restart_without_execution() -> Result<()> {
    let (p, mut host) = fixture()?;
    assert!(AppHost::open(p.root.path()).is_err());
    let configured = host.store.default_team()?;
    assert!(configured
        .config
        .roles
        .iter()
        .all(|r| !r.inherits_role_model));
    assert!(host
        .store
        .roles()?
        .iter()
        .all(|r| r.definition.model.is_none()));
    let team = host.store.default_team()?.reference;
    let view = host.dispatch(Request::CreateTask {
        project: Some(p.workspace.clone()),
        mode: WorkspaceMode::Current,
        base: "HEAD".into(),
        team,
        request: "A saved task".into(),
    })?;
    let id = view["task_id"].as_i64().unwrap();
    // Sending a new request runs it; the offline peer has no reply prepared.
    assert!(view["run_error"].is_null());
    approve_fixture_file(&mut host)?;
    wait(&host, |s| !s.running)?;
    let attempts = host.store.report(id)?.attempts.len();
    assert!(attempts > 0);
    host.dispatch(Request::CopyTeam {
        source: team,
        name: "Another team".into(),
    })?;
    let copied = host
        .store
        .teams()?
        .into_iter()
        .find(|t| t.config.name == "Another team")
        .unwrap();
    host.dispatch(Request::DefaultTeam {
        id: copied.reference.id,
    })?;
    assert!(host
        .dispatch(Request::ConfigureTeam {
            expected: team,
            model: host.settings.catalog[0].model.clone(),
            effort: "unsupported".into()
        })
        .is_err());
    host.dispatch(Request::Shutdown {})?;
    drop(host);
    let mut reopened = AppHost::open(p.root.path())?;
    assert_eq!(reopened.store.default_team()?.reference, copied.reference);
    assert_eq!(reopened.settings.runtime.clients.len(), 1);
    assert_eq!(
        reopened.settings.projects,
        vec![p.workspace.canonicalize()?]
    );
    reopened.dispatch(Request::OpenTask { task_id: id })?;
    // Reopening the app never runs a task again.
    assert!(!snapshot(&reopened)?.running);
    assert_eq!(reopened.store.report(id)?.attempts.len(), attempts);
    // Exclusive cursor pagination neither repeats nor omits task IDs.
    for n in 0..53 {
        reopened
            .store
            .create_task(&format!("Task {n}"), &p.workspace)?;
    }
    let first = reopened.dispatch(Request::Home { before: None })?;
    assert_eq!(first["tasks"].as_array().unwrap().len(), 50);
    let before = first["tasks"][49]["id"].as_i64().unwrap();
    let second = reopened.dispatch(Request::Home {
        before: Some(before),
    })?;
    assert_eq!(second["tasks"].as_array().unwrap().len(), 5);
    assert!(second["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .all(|t| t["id"].as_i64().unwrap() < before));
    Ok(())
}

#[test]
fn project_preferences_preserve_tasks_menu_and_history_across_restart() -> Result<()> {
    let (p, mut host) = fixture()?;
    let project = p.workspace.canonicalize()?;
    let key = project.to_str().unwrap();
    host.settings.projects = vec![project.clone()];
    let before = host.home(None)?;
    let timeline = host.current(None, None)?["timeline"].clone();
    let renamed = host.dispatch(serde_json::from_value(json!({
        "op": "rename_project", "project": project, "name": "  내 프로젝트  "
    }))?)?;
    assert_eq!(
        renamed["project_preferences"][key]["display_name"],
        "내 프로젝트"
    );
    assert_eq!(renamed["project_preferences"][key]["hidden"], false);
    let hidden = host.dispatch(Request::SetProjectHidden {
        project: project.clone(),
        hidden: true,
    })?;
    for field in ["tasks", "projects", "response_needed"] {
        assert_eq!(hidden[field], before[field]);
    }
    assert_eq!(host.current(None, None)?["timeline"], timeline);
    assert!(host.store.report(p.task.id)?.attempts.is_empty());
    host.dispatch(Request::Shutdown {})?;
    drop(host);
    let mut host = AppHost::open(p.root.path())?;
    let reopened = host.home(None)?;
    assert_eq!(
        reopened["project_preferences"],
        hidden["project_preferences"]
    );
    // An older task page still receives the full project preferences.
    assert_eq!(
        host.home(Some(1))?["project_preferences"],
        hidden["project_preferences"]
    );
    host.dispatch(Request::OpenTask { task_id: p.task.id })?;
    assert_eq!(host.current(None, None)?["timeline"], timeline);
    assert_eq!(host.home(None)?["project_preferences"][key]["hidden"], true);
    assert!(host.store.report(p.task.id)?.attempts.is_empty());
    for name in [Some(" \n\t".into()), None] {
        host.dispatch(Request::RenameProject {
            project: project.clone(),
            name: Some("Name".into()),
        })?;
        let cleared = host.dispatch(Request::RenameProject {
            project: project.clone(),
            name,
        })?;
        assert!(cleared["project_preferences"][key]["display_name"].is_null());
        assert_eq!(cleared["project_preferences"][key]["hidden"], true);
    }
    let revealed = host.dispatch(Request::SetProjectHidden {
        project,
        hidden: false,
    })?;
    assert_eq!(revealed["project_preferences"], json!({}));
    assert_eq!(revealed["projects"], before["projects"]);
    Ok(())
}

#[test]
fn project_preferences_load_legacy_settings_and_edit_unavailable_folders_atomically() -> Result<()>
{
    let root = tempfile::tempdir()?;
    let mut legacy = serde_json::to_value(Settings::default())?;
    legacy
        .as_object_mut()
        .unwrap()
        .remove("project_preferences");
    fs::write(
        root.path().join("settings.json"),
        serde_json::to_vec(&legacy)?,
    )?;
    let mut host = AppHost::open(root.path())?;
    assert_eq!(host.home(None)?["project_preferences"], json!({}));
    let project = root.path().join("unavailable");
    let key = project.to_str().unwrap();
    let home = host.dispatch(Request::RenameProject {
        project: project.clone(),
        name: Some("Saved name".into()),
    })?;
    assert_eq!(
        home["project_preferences"][key]["display_name"],
        "Saved name"
    );
    assert_eq!(home["projects"], json!([]));
    assert!(!project.exists());
    assert!(host
        .dispatch(Request::SetProjectHidden {
            project: "relative".into(),
            hidden: true
        })
        .is_err());
    // A failed settings replacement must not change the in-memory preferences.
    fs::remove_file(root.path().join("settings.json"))?;
    fs::create_dir(root.path().join("settings.json"))?;
    assert!(host
        .dispatch(Request::SetProjectHidden {
            project,
            hidden: true
        })
        .is_err());
    assert_eq!(
        host.home(None)?["project_preferences"],
        home["project_preferences"]
    );
    Ok(())
}

#[test]
fn shutdown_status_counts_detached_approval_beyond_the_home_page() -> Result<()> {
    let (p, mut host) = fixture()?;
    command(&p, &host, "pass")?;
    assert_eq!(
        host.dispatch(Request::ShutdownStatus {})?["running_tasks"],
        0
    );
    run(&mut host)?;
    wait(&host, |s| s.running && s.pending.is_some())?;
    let current = host.home(None)?;
    assert_eq!(current["tasks"][0]["status"]["kind"], "response_needed");
    for _ in 0..51 {
        host.store.create_task("Newer task", &p.workspace)?;
    }
    let home = host.home(None)?;
    assert_eq!(home["tasks"].as_array().unwrap().len(), 50);
    assert!(!home["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["id"] == p.task.id));
    host.dispatch(Request::Detach {})?;
    let before = serde_json::to_value(host.store.workflow(p.task.id)?)?;
    for _ in 0..2 {
        let status = host.dispatch(Request::ShutdownStatus {})?;
        assert_eq!(
            status,
            json!({"running_tasks":1,"creating_task":false,"connecting":false})
        );
    }
    assert_eq!(
        serde_json::to_value(host.store.workflow(p.task.id)?)?,
        before
    );
    assert!(host.runtime.has_active_work());
    host.dispatch(Request::Shutdown {})?;
    assert_eq!(host.runtime.active_task_count(), 0);
    Ok(())
}

#[test]
fn detached_approval_requires_new_session_and_shutdown_stops_hidden_writer() -> Result<()> {
    let (p, mut host) = fixture()?;
    command(&p, &host, "import time; open('started','w').close(); time.sleep(2); open('late-write','w').close(); time.sleep(30)")?;
    run(&mut host)?;
    let old = wait(&host, |s| s.pending.is_some())?;
    host.dispatch(Request::Detach {})?;
    assert!(host.runtime.has_active_work());
    assert!(host
        .dispatch(Request::Connect {
            client: host.settings.runtime.clients[0].clone(),
            workspace: Some(p.workspace.clone()),
            max_percent: 90.0,
            limits: BTreeMap::new(),
        })
        .is_err());
    host.dispatch(Request::OpenTask { task_id: p.task.id })?;
    let fresh = snapshot(&host)?;
    assert_ne!(old.session, fresh.session);
    assert_eq!(
        old.pending.as_ref().unwrap().id,
        fresh.pending.as_ref().unwrap().id
    );
    assert!(respond(&mut host, &old).is_err());
    assert!(host
        .dispatch(Request::Poll {
            task_id: p.task.id,
            session: old.session,
            cursor: None,
            state_only: None,
            report_revision: None,
        })
        .is_err());
    respond(&mut host, &fresh)?;
    let end = Instant::now() + Duration::from_secs(10);
    while !p.workspace.join("started").exists() {
        ensure!(Instant::now() < end, "writer did not start");
        std::thread::sleep(Duration::from_millis(10));
    }
    host.dispatch(Request::Detach {})?;
    host.dispatch(Request::Shutdown {})?;
    assert!(!host.runtime.has_active_work());
    let commands = host.store.commands(p.task.id)?;
    assert!(commands[0].stop.as_ref().unwrap().owned_processes_stopped);
    assert!(!commands[0].stop.as_ref().unwrap().confirmed());
    drop(host);
    std::thread::sleep(Duration::from_millis(2200));
    assert!(!p.workspace.join("late-write").exists());
    let mut host = AppHost::open(p.root.path())?;
    host.dispatch(Request::OpenTask { task_id: p.task.id })?;
    assert!(!snapshot(&host)?.running);
    assert!(snapshot(&host)?.recovery.is_some());
    assert_eq!(host.store.report(p.task.id)?.attempts.len(), 1);
    Ok(())
}

#[test]
fn failed_shutdown_keeps_claim_and_retries_persistence() -> Result<()> {
    let (p, mut host) = fixture()?;
    command(&p, &host, "print('check')")?;
    run(&mut host)?;
    wait(&host, |s| s.pending.is_some())?;
    let db = rusqlite::Connection::open(&p.db)?;
    db.execute_batch("CREATE TRIGGER reject_cancel BEFORE INSERT ON events WHEN NEW.kind='user_cancelled' BEGIN SELECT RAISE(FAIL,'injected'); END;")?;
    assert!(host.dispatch(Request::Shutdown {}).is_err());
    assert!(AppHost::open(p.root.path()).is_err());
    assert!(!snapshot(&host)?.running);
    assert!(host.runtime.has_active_work()); // Cancellation still needs saving.
    assert!(host
        .dispatch(Request::OpenTask { task_id: p.task.id })
        .is_err());
    db.execute_batch("DROP TRIGGER reject_cancel;")?;
    host.dispatch(Request::Shutdown {})?;
    assert_eq!(host.store.task(p.task.id)?.state, TaskState::Interrupted);
    Ok(())
}

#[test]
fn followup_is_persisted_and_cancel_survives_restart() -> Result<()> {
    let (p, mut host) = fixture()?;
    command(&p, &host, "print('check')")?;
    run(&mut host)?;
    let s = wait(&host, |s| s.pending.is_some())?;
    apply(
        &mut host,
        Action::Message {
            session: s.session,
            message_id: "native-followup".into(),
            text: "Use the new direction".into(),
            reply_to: None,
        },
    )?;
    let s = snapshot(&host)?;
    apply(
        &mut host,
        Action::Cancel {
            session: s.session,
            revision: s.revision,
        },
    )?;
    wait(&host, |s| !s.running)?;
    drop(host);
    let mut host = AppHost::open(p.root.path())?;
    host.dispatch(Request::OpenTask { task_id: p.task.id })?;
    assert!(!snapshot(&host)?.running);
    assert_eq!(host.store.task(p.task.id)?.state, TaskState::Interrupted);
    assert!(host.store.commands(p.task.id)?.is_empty());
    let messages = host.store.user_messages(p.task.id, 0, 10)?;
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].text, "Use the new direction");
    Ok(())
}

#[test]
fn worktree_creation_preserves_dirty_project() -> Result<()> {
    let (p, mut host) = fixture()?;
    for args in [
        &["init", "-q"][..],
        &["config", "user.name", "Fixture"],
        &["config", "user.email", "fixture@example.test"],
    ] {
        ensure!(
            std::process::Command::new("/usr/bin/git")
                .arg("-C")
                .arg(&p.workspace)
                .args(args)
                .status()?
                .success(),
            "git setup"
        );
    }
    fs::write(p.workspace.join("file"), "original")?;
    for args in [&["add", "file"][..], &["commit", "-qm", "fixture"]] {
        ensure!(
            std::process::Command::new("/usr/bin/git")
                .arg("-C")
                .arg(&p.workspace)
                .args(args)
                .status()?
                .success(),
            "git commit"
        );
    }
    fs::write(p.workspace.join("file"), "dirty")?;
    let team = host.store.default_team()?.reference;
    let value = host.dispatch(Request::CreateTask {
        project: Some(p.workspace.clone()),
        mode: WorkspaceMode::GitWorktree,
        base: "HEAD".into(),
        team,
        request: "Work separately".into(),
    })?;
    let task = host.store.task(value["task_id"].as_i64().unwrap())?;
    assert_ne!(task.workspace, p.workspace);
    assert_eq!(fs::read_to_string(task.workspace.join("file"))?, "original");
    assert_eq!(fs::read_to_string(p.workspace.join("file"))?, "dirty");
    approve_fixture_file(&mut host)?;
    wait(&host, |s| !s.running)?;
    assert_eq!(fs::read_to_string(p.workspace.join("file"))?, "dirty");
    Ok(())
}

#[test]
#[ignore = "creates a retained, offline-only data directory for native UI inspection"]
fn native_ui_fixture() -> Result<()> {
    let (p, host) = fixture()?;
    command(
        &p,
        &host,
        "import time; open('started','w').close(); time.sleep(60); open('late-write','w').close()",
    )?;
    drop(host);
    println!("SITTA_APP_DATA={}", p.root.keep().display());
    Ok(())
}

#[test]
#[ignore = "requires the Swift protocol checker built by scripts/test-macos.sh"]
fn native_contract_matches_swift() -> Result<()> {
    let checker = std::env::var_os("SITTA_NATIVE_CONTRACT_CHECK")
        .context("missing Swift protocol checker")?;
    let (p, mut host) = fixture()?;
    fs::write(
        p.workspace.join("baseline-fixture"),
        "changed after creation",
    )?;
    let initial = snapshot(&host)?;
    let changes = host.dispatch(Request::CurrentFolderChanges {
        task_id: p.task.id,
        session: initial.session.clone(),
    })?;
    assert!(host
        .dispatch(Request::CurrentFolderChanges {
            task_id: p.task.id,
            session: "stale".into()
        })
        .is_err());
    let diff = host.dispatch(Request::Diff {
        task_id: p.task.id,
        session: initial.session,
    })?;
    assert_eq!(diff["location"]["mode"], "current");
    assert_eq!(
        diff["files"][0]["display_path"],
        changes["changes"][0]["display_path"]
    );
    assert_eq!(diff["files"][0]["additions"], 1);
    fs::remove_file(p.workspace.join("baseline-fixture"))?;
    command(&p, &host, "print('must not execute without approval')")?;
    let s = snapshot(&host)?;
    let action = apply(
        &mut host,
        Action::Run {
            session: s.session,
            revision: s.revision,
            workflow_revision: s.workflow_revision,
        },
    )?;
    let pending = wait(&host, |s| s.pending.is_some())?;
    let mut replies = serde_json::Map::new();
    replies.insert(
        "usage_views".into(),
        serde_json::to_value(usage_contract_replies()?)?,
    );
    use sitta_core::timeline::{
        AssignedWork, AttemptChapter, AttemptEndReason, MessageDelivery, MessageDeliveryState,
        RoleHandoff, TimelinePayload, TimelineSource, ToolActivity, ToolKind, ToolMetadata,
        ToolTarget,
    };
    let work = AssignedWork {
        plan_revision: 1,
        responsibility: RoleResponsibility {
            role: "review".into(),
            scope: "Inspect changes".into(),
            acceptance: "Recorded evidence".into(),
            requires_review: true,
        },
    };
    let assessment = Assessment {
        summary: "Reviewed".into(),
        evidence: "Inspected changed files".into(),
        limitations: vec!["No live CLI run".into()],
    };
    let shared_notes = vec![
        flow::SharedNote {
            id: 7,
            attempt_id: 42,
            role: "review".into(),
            note: flow::WorkNote::Fact {
                text: "The file contains a greeting".into(),
                references: vec!["api.py:1".into()],
            },
        },
        flow::SharedNote {
            id: 8,
            attempt_id: 42,
            role: "review".into(),
            note: flow::WorkNote::Question {
                text: "Should empty names be rejected?".into(),
                target: "implementation".into(),
            },
        },
        flow::SharedNote {
            id: 9,
            attempt_id: 42,
            role: "review".into(),
            note: flow::WorkNote::Concern {
                text: "Empty names need a decision".into(),
            },
        },
    ];
    replies.insert("shared_notes".into(), serde_json::to_value(&shared_notes)?);
    let handoff = RoleHandoff {
        note_refs: vec![7, 8],
        from: "review".into(),
        to: "implementation".into(),
        reason: "Apply findings".into(),
    };
    replies.insert(
        "chapter".into(),
        serde_json::to_value(AttemptChapter {
            attempt_id: 42,
            source: TimelineSource {
                attempt_id: 42,
                function: None,
                role: "review".into(),
                provider: "openai".into(),
                model: "fixture".into(),
            },
            role_name: Some("Review".into()),
            role_symbol: Some(RoleSymbol::Eye),
            planned_work: Some(work.clone()),
            started_ms: 100,
            ended_ms: Some(200),
            end_reason: Some(AttemptEndReason::Completed),
            assessment: Some(assessment.clone()),
            handoff: Some(handoff.clone()),
        })?,
    );
    replies.insert(
        "payloads".into(),
        serde_json::to_value(vec![
            TimelinePayload::Assignment {
                planned_work: Some(work),
            },
            TimelinePayload::Transition {
                end_reason: AttemptEndReason::ChecksFailedReturn,
                assessment: Some(assessment),
                handoff: Some(handoff),
                planned_work: None,
            },
            TimelinePayload::MessageDelivery { ids: vec![7] },
            TimelinePayload::Tool {
                activity: ToolActivity {
                    turn_id: "turn".into(),
                    item_id: "read".into(),
                    status: AgentToolStatus::Completed,
                    metadata: ToolMetadata {
                        kind: ToolKind::Read,
                        targets: vec![ToolTarget {
                            path: "file".into(),
                            additions: None,
                            deletions: None,
                        }],
                        working_directory: None,
                        command: None,
                    },
                },
            },
        ])?,
    );
    replies.insert(
        "receipt".into(),
        serde_json::to_value(MessageDelivery {
            text: Some("Pending instruction".into()),
            editable: false,
            deleted: false,
            message_id: 7,
            state: Some(MessageDeliveryState::Delivered),
            delivered_ms: Some(150),
            attempt_id: Some(42),
        })?,
    );
    replies.insert(
        "pending_receipt".into(),
        serde_json::to_value(MessageDelivery {
            text: Some("Edited instruction".into()),
            editable: true,
            deleted: false,
            message_id: 8,
            state: Some(MessageDeliveryState::Pending),
            delivered_ms: None,
            attempt_id: None,
        })?,
    );
    replies.insert(
        "deleted_receipt".into(),
        serde_json::to_value(MessageDelivery {
            text: Some("".into()),
            editable: false,
            deleted: true,
            message_id: 9,
            state: Some(MessageDeliveryState::Cancelled),
            delivered_ms: None,
            attempt_id: None,
        })?,
    );
    replies.insert(
        "usage".into(),
        serde_json::to_value(vec![ProviderUsage {
            plan: Default::default(),
            provider: "google".into(),
            account: "fixture".into(),
            windows: vec![UsageWindow {
                product: "antigravity-cli".into(),
                window: "gemini-weekly".into(),
                duration_minutes: Some(10080),
                used_percent: Some(25.),
                resets_ms: None,
                observed_ms: 100,
            }],
        }])?,
    );

    replies.insert(
        "role_symbols".into(),
        serde_json::to_value([
            RoleSymbol::Compass,
            RoleSymbol::MagnifyingGlass,
            RoleSymbol::Code,
            RoleSymbol::ShieldCheck,
            RoleSymbol::Sparkles,
            RoleSymbol::Pen,
            RoleSymbol::Eye,
            RoleSymbol::Flask,
            RoleSymbol::Book,
            RoleSymbol::Bug,
            RoleSymbol::Layers,
            RoleSymbol::Nodes,
            RoleSymbol::Cursor,
        ])?,
    );
    for (key, payload) in [
        (
            "task_requested_payload",
            sitta_core::timeline::TimelinePayload::TaskRequested,
        ),
        (
            "task_resumed_payload",
            sitta_core::timeline::TimelinePayload::TaskResumed,
        ),
    ] {
        replies.insert(key.into(), serde_json::to_value(payload)?);
    }
    replies.insert(
        "model_change_payload".into(),
        serde_json::to_value(sitta_core::timeline::TimelinePayload::TaskModelChanged)?,
    );
    replies.insert(
        "computer_use_role".into(),
        serde_json::to_value(saved_computer_use_role(&mut host)?)?,
    );
    let lead = configured_host_lead(&mut host)?;
    let created_role = host.dispatch(Request::CreateRole {
        definition: RoleDefinition {
            requires_computer_use: false,
            conversation: None,
            speed: Default::default(),
            symbol: RoleSymbol::Sparkles,
            effort: Some(Effort::Level("low".into())),
            model: Some(host.settings.catalog[0].model.clone()),
            name: "Protocol role".into(),
            instructions: "Inspect the fixture".into(),
            functions: vec![],
        },
    })?;
    let role: RoleRevision = serde_json::from_value(created_role.clone())?;
    let mut definition = role.definition;
    definition.instructions = "Inspect the fixture without writes".into();
    definition.symbol = RoleSymbol::Eye;
    let updated_role = host.dispatch(Request::UpdateRole {
        expected: role.reference,
        definition,
    })?;
    let role: RoleRevision = serde_json::from_value(updated_role.clone())?;
    let team_value = host.dispatch(Request::CreateRoleTeam {
        name: "Protocol team".into(),
        bindings: vec![
            RoleBinding {
                model_unset: false,
                speed: Default::default(),
                effort: None,
                role: role.reference,
                model: None,
                required: true,
            },
            host_lead_binding(lead.reference),
        ],
        planner: None,
    })?;
    let team: ExecutionSnapshot = serde_json::from_value(team_value.clone())?;
    let override_value = host.dispatch(Request::SetRoleModel {
        expected: team.reference,
        role: role.reference.id,
        model: role.definition.model.clone(),
    })?;
    let override_team: ExecutionSnapshot = serde_json::from_value(override_value.clone())?;
    let inherited_value = host.dispatch(Request::SetRoleModel {
        expected: override_team.reference,
        role: role.reference.id,
        model: None,
    })?;
    let inherited_team: ExecutionSnapshot = serde_json::from_value(inherited_value.clone())?;
    let effort_override = host.dispatch(Request::SetRoleExecution {
        speed: Default::default(),
        expected: inherited_team.reference,
        role: role.reference.id,
        model: None,
        effort: Some("high".into()),
    })?;
    let configured: ExecutionSnapshot = serde_json::from_value(effort_override.clone())?;
    replies.insert(
        "updated_team".into(),
        host.dispatch(Request::UpdateRoleTeam {
            expected: configured.reference,
            bindings: vec![
                RoleBinding {
                    model_unset: false,
                    speed: Default::default(),
                    role: role.reference,
                    model: None,
                    effort: Some("high".into()),
                    required: true,
                },
                host_lead_binding(lead.reference),
            ],
            planner: None,
        })?,
    );
    let removed = create_host_role(&mut host, "Removed role")?;
    replies.insert(
        "deleted_role".into(),
        host.dispatch(Request::DeleteRole {
            expected: removed.reference,
        })?,
    );
    let original_default = host.store.default_team()?.reference;
    let deleted_team = host.store.copy_team(original_default, "Deleted crew")?;
    host.store.set_default_team(deleted_team.reference.id)?;
    replies.insert(
        "deleted_team_target".into(),
        serde_json::to_value(&deleted_team)?,
    );
    replies.insert(
        "deleted_team".into(),
        host.dispatch(Request::DeleteTeam {
            expected: deleted_team.reference,
            replacement_default: Some(original_default.id),
        })?,
    );
    replies.insert("effort_override".into(), effort_override);
    replies.insert(
        "task_execution".into(),
        host.dispatch(Request::TaskExecution {
            task_id: p.task.id,
            session: pending.session.clone(),
        })?,
    );
    replies.insert("crews".into(), host.dispatch(Request::Crews {})?);
    replies.insert("roles".into(), host.dispatch(Request::Roles {})?);
    replies.insert("teams".into(), host.dispatch(Request::Teams {})?);
    replies.insert("created_role".into(), created_role);
    replies.insert("updated_role".into(), updated_role);
    replies.insert("created_role_team".into(), team_value);
    replies.insert("overridden_role_team".into(), override_value);
    replies.insert("inherited_role_team".into(), inherited_value);
    replies.insert("changes".into(), changes);
    let mut attributed: WorkspaceChanges = serde_json::from_value(diff.clone())?;
    attributed.files[0].last_attempt_id = Some(42);
    attributed.files[0].last_role = Some(FileChangeRole {
        id: "implementation".into(),
        name: Some("Implementation".into()),
        symbol: Some(RoleSymbol::Code),
    });
    attributed.files[0].modifying_attempt_ids = vec![7, 42];
    replies.insert("attributed_diff".into(), serde_json::to_value(attributed)?);
    replies.insert("diff".into(), diff);
    replies.insert(
        "project_renamed".into(),
        host.dispatch(Request::RenameProject {
            project: p.workspace.clone(),
            name: Some("계약 프로젝트".into()),
        })?,
    );
    replies.insert(
        "project_hidden".into(),
        host.dispatch(Request::SetProjectHidden {
            project: p.workspace.clone(),
            hidden: true,
        })?,
    );
    replies.insert(
        "project_name_cleared".into(),
        host.dispatch(Request::RenameProject {
            project: p.workspace.clone(),
            name: None,
        })?,
    );
    replies.insert("home".into(), host.home(None)?);
    replies.insert(
        "notification_settings".into(),
        host.dispatch(Request::SetNotifications {
            notifications: serde_json::from_value(json!({
                "response_needed": "off", "completed": "sound", "failed": "silent"
            }))?,
        })?,
    );
    let (connection_fixture, mut connection_host) = fixture()?;
    connection_host.dispatch(Request::BeginConnection {
        account: None,
        provider: Provider::Codex,
        executable: None,
        workspace: None,
        max_percent: 90.,
        limits: BTreeMap::new(),
    })?;
    replies.insert(
        "home_connected".into(),
        connection_result(&mut connection_host)?,
    );
    connection_fixture.mode(FixtureProvider::Codex, "version-0.153.4")?;
    connection_host.dispatch(Request::BeginConnection {
        account: None,
        provider: Provider::Codex,
        executable: None,
        workspace: None,
        max_percent: 90.,
        limits: BTreeMap::new(),
    })?;
    replies.insert(
        "home_capabilities_verified".into(),
        connection_result(&mut connection_host)?,
    );
    connection_fixture.mode(FixtureProvider::Codex, "mixed-models")?;
    connection_host.dispatch(Request::BeginConnection {
        account: None,
        provider: Provider::Codex,
        executable: None,
        workspace: None,
        max_percent: 90.,
        limits: BTreeMap::new(),
    })?;
    replies.insert(
        "home_model_excluded".into(),
        connection_result(&mut connection_host)?,
    );
    connection_fixture.mode(FixtureProvider::Codex, "missing-resume-fallback")?;
    connection_host.dispatch(Request::BeginConnection {
        account: None,
        provider: Provider::Codex,
        executable: None,
        workspace: None,
        max_percent: 90.,
        limits: BTreeMap::new(),
    })?;
    replies.insert(
        "home_capability_missing".into(),
        connection_result(&mut connection_host)?,
    );
    connection_host.dispatch(Request::BeginConnection {
        account: None,
        provider: Provider::Codex,
        executable: Some(PathBuf::from("/missing/sitta-cli")),
        workspace: None,
        max_percent: 90.,
        limits: BTreeMap::new(),
    })?;
    replies.insert(
        "home_connection_failed".into(),
        connection_result(&mut connection_host)?,
    );
    replies.insert(
        "home_connection_cancelled".into(),
        runtime_check_connection_result(true)?,
    );
    replies.extend(synchronous_catalog_replies()?);
    replies.extend(recommendations::contract_replies()?);

    replies.insert("view".into(), host.current(None, None)?);
    replies.insert("action".into(), action);
    replies.insert(
        "state".into(),
        host.dispatch(Request::Poll {
            task_id: p.task.id,
            session: pending.session.clone(),
            cursor: None,
            state_only: Some(true),
            report_revision: None,
        })?,
    );
    replies.insert(
        "history".into(),
        host.dispatch(Request::History {
            task_id: p.task.id,
            session: pending.session,
            before: Some(i64::MAX),
        })?,
    );
    replies.insert("storage".into(), host.dispatch(Request::Storage {})?);
    replies.insert(
        "stream".into(),
        serde_json::to_value(sitta_core::timeline::TimelineStream {
            started_ms: Some(100),
            ended_ms: Some(200),
            turn_id: "turn".into(),
            item_id: "item".into(),
            part: 0,
            operation: sitta_core::content::ContentOperation::End,
            status: sitta_core::content::ContentStatus::Complete,
        })?,
    );
    host.dispatch(Request::TrashTask { task_id: p.task.id })?;
    replies.insert(
        "trash".into(),
        host.dispatch(Request::Trash { before: None })?,
    );
    // Exercise actual response constructors without a real provider or a model
    // request. The pending local command above was never approved.
    let client = host.settings.runtime.clients[0].clone();
    replies.insert(
        "connection".into(),
        host.dispatch(Request::Connect {
            client,
            workspace: Some(p.workspace.clone()),
            max_percent: 90.0,
            limits: BTreeMap::new(),
        })?,
    );
    let team = host.store.default_team()?.reference;
    replies.insert(
        "created".into(),
        host.dispatch(Request::CreateTask {
            project: Some(p.workspace.clone()),
            mode: WorkspaceMode::Current,
            base: "HEAD".into(),
            team,
            request: "Native contract fixture".into(),
        })?,
    );
    replies.insert(
        "project_info".into(),
        host.dispatch(Request::ProjectInfo {
            project: p.workspace.clone(),
        })?,
    );
    let chat = host.store.create_chat_task_notified(
        "Contract chat",
        &CrewSelection::Team { team },
        |_| {},
    )?;
    let chat_home = host.home(None)?;
    assert!(chat_home["chats"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["id"] == chat.id));
    replies.insert("home_chat".into(), chat_home);
    replies.insert("detach".into(), host.dispatch(Request::Detach {})?);
    replies.insert(
        "shutdown_status".into(),
        host.dispatch(Request::ShutdownStatus {})?,
    );
    replies.insert("shutdown".into(), host.dispatch(Request::Shutdown {})?);
    let (cleanup_project, mut cleanup_host) = fixture()?;
    command(&cleanup_project, &cleanup_host, "print('cleanup target')")?;
    run(&mut cleanup_host)?;
    let permission = wait(&cleanup_host, |s| s.pending.is_some())?;
    respond(&mut cleanup_host, &permission)?;
    let cleanup = wait(&cleanup_host, |s| {
        s.pending
            .as_ref()
            .is_some_and(|p| p.kind == "command_cleanup")
    })?;
    replies.insert(
        "cleanup_prompt".into(),
        serde_json::to_value(cleanup.pending.as_ref().unwrap())?,
    );
    cleanup_host.dispatch(Request::Shutdown {})?;
    let (limit_project, mut limit_host) = fixture()?;
    limit_project.mode(FixtureProvider::Codex, "quota-high")?;
    run(&mut limit_host)?;
    let limit = wait(&limit_host, |s| !s.running && s.limit_question.is_some())?;
    replies.insert("limit_control".into(), serde_json::to_value(limit)?);
    replies.insert(
        "native_plan".into(),
        serde_json::to_value(NativePlan {
            attempt_id: 42,
            role: "orchestrator".into(),
            turn_id: "turn".into(),
            steps: vec![NativePlanStep {
                step: "Inspect".into(),
                status: NativePlanStatus::InProgress,
            }],
        })?,
    );
    limit_host.dispatch(Request::Shutdown {})?;
    for with_options in [false, true] {
        let (question_project, mut question_host) = fixture()?;
        let options = if with_options {
            vec![
                flow::QuestionOption {
                    label: "Revise".into(),
                    description: "Update the result.".into(),
                    recommended: false,
                },
                flow::QuestionOption {
                    label: "Inspect".into(),
                    description: "Review the result.".into(),
                    recommended: true,
                },
            ]
        } else {
            vec![]
        };
        response(
            &question_project,
            &question_host,
            flow::Action::Ask {
                question: "다음에 무엇을 할까요?".into(),
                options,
            },
        )?;
        run(&mut question_host)?;
        let question = wait(&question_host, |s| !s.running && s.question.is_some())?;
        replies.insert(
            if with_options {
                "options_control"
            } else {
                "question_control"
            }
            .into(),
            serde_json::to_value(question)?,
        );
        question_host.dispatch(Request::Shutdown {})?;
    }
    replies.extend(conversation_contract_replies()?);
    replies.extend(accounts::contract()?);
    let path = p.root.path().join("native-contract.json");
    fs::write(&path, serde_json::to_vec(&replies)?)?;
    let output = std::process::Command::new(checker).arg(path).output()?;
    ensure!(
        output.status.success(),
        "Swift protocol checker failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let requests: Vec<Request> = serde_json::from_slice(&output.stdout)?;
    assert_eq!(requests.len(), 89);
    assert!(requests.iter().any(|r| matches!(r,
        Request::SetNotifications { notifications } if serde_json::to_value(notifications).unwrap()
            == json!({"response_needed":"off","completed":"sound","failed":"silent"})
    )));
    assert!(requests.iter().any(|r| matches!(r,
        Request::Action { action: Action::Message { message_id, text, reply_to, .. }, .. }
        if message_id == "option-reply" && text == "Inspect"
            && *reply_to == replies["options_control"]["workflow_revision"].as_i64()
    )));
    assert!(requests
        .iter()
        .any(|r| matches!(r, Request::ShutdownStatus {})));
    assert!(requests.iter().any(
        |r| matches!(r, Request::SetLimits { limits, .. } if limits.get("five_hour") == Some(&100.))
    ));
    assert!(requests.iter().any(|r| matches!(r, Request::RenameAccount { provider: Provider::Codex, label, .. } if label == "Renamed")));
    assert!(requests.iter().any(|r| matches!(
        r,
        Request::RemoveAccount {
            confirmed_uses: None,
            ..
        }
    )));
    assert!(requests.iter().any(|r| matches!(r, Request::RemoveAccount { confirmed_uses: Some(uses), .. } if serde_json::to_value(uses).unwrap() == replies["account_remove_preview"]["uses"])));
    assert!(requests
        .iter()
        .any(|r| matches!(r, Request::BeginAccountLogin {
        provider: Provider::Codex, label, executable: None, profile: None
    } if label == "회사")));
    assert!(requests
        .iter()
        .any(|r| matches!(r, Request::BeginAccountLogin {
        provider: Provider::Claude, label, executable: Some(_), profile: Some(_)
    } if label == "개인")));
    assert!(requests
        .iter()
        .any(|r| matches!(r, Request::CancelConnection {})));
    assert!(requests
        .iter()
        .any(|r| matches!(r, Request::BeginConnection {
        account: Some(account), ..
    } if account == "second")));
    assert!(requests.iter().any(|r| matches!(r, Request::SetLimits {
        account: Some(account), limits, ..
    } if account == "second" && limits.get("300m") == Some(&70.))));
    assert!(requests
        .iter()
        .any(|r| matches!(r, Request::BeginConnection {
        account: None,
        provider: Provider::Codex, executable: None, workspace: None, max_percent: 90.0, limits
    } if limits.is_empty())));
    assert!(requests
        .iter()
        .any(|r| matches!(r, Request::ConnectionStatus {})));
    for (provider, allowed) in [
        (Provider::Codex, true),
        (Provider::Claude, true),
        (Provider::Gemini, false),
    ] {
        assert!(requests
            .iter()
            .any(|r| matches!(r, Request::SetAccountCredits {
            provider: found, account, allowed: value
        } if *found == provider && account == "second" && *value == allowed)));
    }
    for name in [Some("계약 프로젝트"), Some(""), None] {
        assert!(requests.iter().any(|r| matches!(r,
            Request::RenameProject { project, name: value }
            if project == &p.workspace && value.as_deref() == name)));
    }
    for hidden in [true, false] {
        assert!(requests.iter().any(|r| matches!(r,
            Request::SetProjectHidden { project, hidden: value }
            if project == &p.workspace && *value == hidden)));
    }
    for replacement in [None, Some(original_default.id)] {
        assert!(requests.iter().any(|request| matches!(request,
            Request::DeleteTeam { expected, replacement_default }
                if *expected == deleted_team.reference && *replacement_default == replacement)));
    }
    assert!(requests
        .iter()
        .any(|r| matches!(r, Request::DeleteRole { .. })));
    assert!(requests.iter().any(|r| matches!(r, Request::UpdateRoleTeam { bindings, planner: None, .. } if bindings.len() == 1 && bindings[0].effort == Some("high".into()))));
    assert!(requests.iter().any(|r| matches!(
        r,
        Request::Action {
            action: Action::AnswerLimit {
                choice: LimitChoice::ContinueTo100,
                ..
            },
            ..
        }
    )));
    assert!(requests
        .iter()
        .any(|r| matches!(r, Request::CreateCrewTask { project: None, .. })));
    assert!(requests.iter().any(|r| matches!(
        r,
        Request::Action {
            action: Action::EditPendingMessage { .. },
            ..
        }
    )));
    assert!(requests.iter().any(|r| matches!(
        r,
        Request::Action {
            action: Action::DeletePendingMessage { .. },
            ..
        }
    )));
    assert!(requests.iter().any(|r| matches!(r, Request::Crews {})));
    for kind in ["role", "team", "ad_hoc"] {
        assert!(requests.iter().any(|r| match r {
            Request::CreateCrewTask { crew, .. } =>
                serde_json::to_value(crew).unwrap()["kind"] == kind,
            _ => false,
        }));
    }
    // The app omits the workspace mode, so every new task is created in the background.
    assert!(requests.iter().all(|r| match r {
        Request::CreateCrewTask { mode, .. } => *mode == WorkspaceMode::Auto,
        _ => true,
    }));
    assert!(requests
        .iter()
        .any(|r| matches!(r, Request::PollTaskCreation { .. })));
    assert!(requests
        .iter()
        .any(|r| matches!(r, Request::CancelTaskCreation { .. })));
    assert!(requests
        .iter()
        .any(|r| matches!(r, Request::ContinueWithoutWorktree { .. })));
    assert!(requests
        .iter()
        .any(|r| matches!(r, Request::ApplyRoleRecommendations { roles, .. } if roles.len() == 1)));
    assert!(requests
        .iter()
        .any(|r| matches!(r, Request::ApplyRoleRecommendations { roles, .. } if roles.len() == 2)));
    assert!(requests.iter().any(|r| matches!(r, Request::SetRoleExecution { effort: Some(Effort::Level(value)), .. } if value == "high")));
    assert!(requests.iter().any(|r| matches!(
        r,
        Request::SetRoleExecution {
            model: None,
            effort: None,
            ..
        }
    )));
    assert!(requests
        .iter()
        .any(|r| matches!(r, Request::TaskExecution { .. })));
    assert!(requests.iter().any(|r| matches!(
        r,
        Request::Action {
            action: Action::AnswerLimit {
                choice: LimitChoice::Switch {
                    effort: Some(Effort::Level(_)),
                    ..
                },
                ..
            },
            ..
        }
    )));
    let replies_override: ExecutionSnapshot =
        serde_json::from_value(replies["conversation_override"].clone())?;
    let replies_member = &replies_override.config.roles[0];
    for conversation in [replies_member.conversation.clone(), None] {
        assert!(requests.iter().any(|r| matches!(r,
            Request::SetRoleConversation { expected, role, conversation: value }
            if *expected == replies_override.reference
                && *role == replies_member.definition.unwrap().id && *value == conversation)));
    }
    assert!(matches!(requests.last(), Some(Request::Shutdown {})));
    println!("Rust/Swift native contract checks passed");
    Ok(())
}

#[test]
fn trash_detaches_controllers_and_restore_does_not_execute() -> Result<()> {
    let (p, mut host) = fixture()?;
    let old = snapshot(&host)?;
    let home = host.dispatch(Request::TrashTask { task_id: p.task.id })?;
    assert!(home["tasks"].as_array().unwrap().is_empty());
    assert!(host
        .dispatch(Request::OpenTask { task_id: p.task.id })
        .is_err());
    assert!(host
        .dispatch(Request::Poll {
            task_id: p.task.id,
            session: old.session,
            cursor: None,
            state_only: None,
            report_revision: None,
        })
        .is_err());
    let trash = host.dispatch(Request::Trash { before: None })?;
    assert_eq!(trash["tasks"][0]["task"]["id"], p.task.id);
    host.dispatch(Request::RestoreTask { task_id: p.task.id })?;
    host.dispatch(Request::OpenTask { task_id: p.task.id })?;
    assert!(!snapshot(&host)?.running);
    assert!(host.store.report(p.task.id)?.attempts.is_empty());
    Ok(())
}

#[test]
fn trash_cancels_a_pending_approval_before_hiding_the_task() -> Result<()> {
    let (p, mut host) = fixture()?;
    command(&p, &host, "open('must-not-run','w').close()")?;
    run(&mut host)?;
    let pending = wait(&host, |s| s.pending.is_some())?;
    host.dispatch(Request::TrashTask { task_id: p.task.id })?;
    assert!(!host.runtime.has_active_work());
    assert!(!p.workspace.join("must-not-run").exists());
    host.dispatch(Request::RestoreTask { task_id: p.task.id })?;
    host.dispatch(Request::OpenTask { task_id: p.task.id })?;
    assert!(!snapshot(&host)?.running);
    assert!(respond(&mut host, &pending).is_err());
    assert!(host.store.commands(p.task.id)?.is_empty());
    Ok(())
}

#[test]
fn failed_trash_can_reopen_without_losing_cancellation_or_replaying_approval() -> Result<()> {
    let (p, mut host) = fixture()?;
    command(&p, &host, "open('must-not-run','w').close()")?;
    run(&mut host)?;
    let pending = wait(&host, |s| s.pending.is_some())?;
    let db = rusqlite::Connection::open(&p.db)?;
    db.execute_batch("CREATE TRIGGER reject_cancel BEFORE INSERT ON events WHEN NEW.kind='user_cancelled' BEGIN SELECT RAISE(FAIL,'injected'); END;")?;
    assert!(host
        .dispatch(Request::TrashTask { task_id: p.task.id })
        .is_err());
    assert!(!snapshot(&host)?.running);
    assert!(host.runtime.has_active_work());
    assert!(host.store.trashed_tasks(None, 50)?.is_empty());
    let client = host.settings.runtime.clients[0].clone();
    assert!(host
        .connect(client, Some(&p.workspace), 90.0, &BTreeMap::new())
        .is_err());
    assert!(host
        .dispatch(Request::OpenTask { task_id: p.task.id })
        .is_err());
    db.execute_batch("DROP TRIGGER reject_cancel;")?;
    host.dispatch(Request::OpenTask { task_id: p.task.id })?;
    assert_eq!(host.store.task(p.task.id)?.state, TaskState::Interrupted);
    assert!(!snapshot(&host)?.running);
    assert!(!host.runtime.has_active_work());
    assert!(respond(&mut host, &pending).is_err());
    assert!(!p.workspace.join("must-not-run").exists());
    assert!(host.store.commands(p.task.id)?.is_empty());
    host.dispatch(Request::TrashTask { task_id: p.task.id })?;
    host.dispatch(Request::RestoreTask { task_id: p.task.id })?;
    host.dispatch(Request::OpenTask { task_id: p.task.id })?;
    assert_eq!(host.store.task(p.task.id)?.state, TaskState::Interrupted);
    assert!(!snapshot(&host)?.running);
    Ok(())
}

#[test]
fn project_mode_limits_and_source_summary_are_saved_without_reconnecting() -> Result<()> {
    let (p, mut host) = fixture()?;
    let project = p.workspace.canonicalize()?;
    // A plain folder can only be used as the current folder.
    let info = host.dispatch(Request::ProjectInfo {
        project: p.workspace.clone(),
    })?;
    assert!(info["git"].is_null());
    let team = host.store.default_team()?.reference;
    let created = host.dispatch(Request::CreateTask {
        project: Some(p.workspace.clone()),
        mode: WorkspaceMode::Current,
        base: "HEAD".into(),
        team,
        request: "Remember the location".into(),
    })?;
    assert_eq!(
        created["home"]["project_modes"][project.to_str().unwrap()],
        "current"
    );
    approve_fixture_file(&mut host)?;
    wait(&host, |s| !s.running)?;

    let windows: Vec<String> = host.settings.runtime.policy.models[0]
        .limits
        .iter()
        .map(|l| l.window.clone())
        .collect();
    assert!(!windows.is_empty());
    let revision = host.settings.runtime.policy.revision.clone();
    let limits: BTreeMap<String, f64> = windows.iter().map(|w| (w.clone(), 55.0)).collect();
    let home = host.dispatch(Request::SetLimits {
        account: None,
        provider: Provider::Codex,
        limits: limits.clone(),
    })?;
    assert_ne!(home["policy"]["revision"], revision.as_str());
    assert!(host.settings.runtime.policy.models[0]
        .limits
        .iter()
        .all(|l| l.max_percent == 55.0));
    assert!(host
        .dispatch(Request::SetLimits {
            account: None,
            provider: Provider::Codex,
            limits: BTreeMap::from([("unreported".into(), 50.0)]),
        })
        .is_err());
    assert!(host
        .dispatch(Request::SetLimits {
            account: None,
            provider: Provider::Codex,
            limits: windows.iter().map(|w| (w.clone(), 0.0)).collect(),
        })
        .is_err());

    host.dispatch(Request::Shutdown {})?;
    drop(host);
    let mut reopened = AppHost::open(p.root.path())?;
    assert_eq!(
        reopened.settings.project_modes.get(&project),
        Some(&WorkspaceMode::Current)
    );
    assert!(reopened.settings.runtime.policy.models[0]
        .limits
        .iter()
        .all(|l| l.max_percent == 55.0));
    // Connection checks need no project; discovery uses an empty app folder.
    let client = reopened.settings.runtime.clients[0].clone();
    reopened.dispatch(Request::Connect {
        client,
        workspace: None,
        max_percent: 80.0,
        limits: BTreeMap::new(),
    })?;
    assert!(p.root.path().join("discovery").is_dir());
    Ok(())
}

#[test]
fn closed_host_releases_claim_inherited_by_an_unrelated_child() -> Result<()> {
    let output = std::process::Command::new(std::env::current_exe()?)
        .args([
            "--exact",
            "host::tests::host_claim_inheritance_fixture",
            "--ignored",
            "--nocapture",
        ])
        .output()?;
    ensure!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

#[test]
#[ignore = "isolated fork fixture for desktop claim lifetime"]
fn host_claim_inheritance_fixture() -> Result<()> {
    use std::os::unix::net::UnixStream;
    struct ChildGuard {
        pid: i32,
        gate: UnixStream,
    }
    impl Drop for ChildGuard {
        fn drop(&mut self) {
            let _ = self.gate.write_all(&[1]);
            unsafe { libc::waitpid(self.pid, std::ptr::null_mut(), 0) };
        }
    }
    let root = tempfile::tempdir()?;
    let host = AppHost::open(root.path())?;
    assert!(AppHost::open(root.path()).is_err());
    let (parent, child) = UnixStream::pair()?;
    let pid = unsafe { libc::fork() };
    ensure!(pid >= 0, "fork failed");
    if pid == 0 {
        unsafe {
            libc::close(parent.as_raw_fd());
            let mut byte = 0u8;
            libc::read(child.as_raw_fd(), (&mut byte as *mut u8).cast(), 1);
            libc::_exit(0);
        }
    }
    let _child = ChildGuard { pid, gate: parent };
    drop(child);
    drop(host);
    let reopened = AppHost::open(root.path())?;
    drop(reopened);
    Ok(())
}

#[test]
fn native_host_answers_limit_questions_through_text_and_structured_requests() -> Result<()> {
    for (structured, answer) in [
        (false, "기다리기"),
        (false, "멈추기"),
        (true, "기다리기"),
        (true, "멈추기"),
    ] {
        let (p, mut host) = fixture()?;
        p.mode(FixtureProvider::Codex, "quota-high")?;
        run(&mut host)?;
        let question = wait(&host, |s| !s.running && s.limit_question.is_some())?;
        assert!(!question.can_run);
        assert!(question.question.is_none());
        let page = host.store.timeline(p.task.id, None, 200)?;
        let body = page
            .entries
            .iter()
            .map(|e| format!("{} {}", e.text, e.detail))
            .collect::<Vec<_>>()
            .join("\n");
        let details = question.limit_question.as_ref().unwrap();
        assert!(!body.contains(&details.model.account));
        for forbidden in ["모델 1:", "모델 번호", "답변:", " / effort "] {
            assert!(!body.contains(forbidden), "{body}");
        }
        assert!(body.contains(&details.role));
        assert!(body.contains(details.window.as_deref().unwrap()));
        assert!(details.resets_ms > 0);
        assert_eq!(details.model, host.settings.catalog[0].model);
        let request: Request = if structured {
            let choice = if answer == "기다리기" {
                LimitChoice::Wait
            } else {
                LimitChoice::Stop
            };
            for (session, revision, workflow_revision) in [
                (
                    "old-controller".to_owned(),
                    question.revision,
                    question.workflow_revision,
                ),
                (
                    question.session.clone(),
                    question.revision + 1,
                    question.workflow_revision,
                ),
                (
                    question.session.clone(),
                    question.revision,
                    question.workflow_revision + 1,
                ),
            ] {
                assert!(host
                    .dispatch(Request::Action {
                        task_id: p.task.id,
                        action: Action::AnswerLimit {
                            session,
                            revision,
                            workflow_revision,
                            choice: choice.clone()
                        },
                    })
                    .is_err());
            }
            serde_json::from_value(json!({
                "op":"action", "task_id":p.task.id,
                "action":{"action":"answer_limit","session":question.session,"revision":question.revision,
                    "workflow_revision":question.workflow_revision,"choice":choice}
            }))?
        } else {
            serde_json::from_value(json!({
                "op":"action", "task_id":p.task.id,
                "action":{"action":"message","session":question.session,"message_id":"limit-answer","text":answer,"reply_to":question.workflow_revision}
            }))?
        };
        host.dispatch(request)?;
        if answer == "기다리기" {
            let waiting = wait(&host, |s| s.waiting_until.is_some())?;
            host.dispatch(Request::OpenTask { task_id: p.task.id })?;
            let reopened = snapshot(&host)?;
            assert_eq!(reopened.workflow_revision, waiting.workflow_revision);
            assert_eq!(reopened.waiting_until, waiting.waiting_until);
            assert!(reopened.running);
            if structured {
                apply(
                    &mut host,
                    Action::AnswerLimit {
                        session: reopened.session,
                        revision: reopened.revision,
                        workflow_revision: reopened.workflow_revision,
                        choice: LimitChoice::Stop,
                    },
                )?;
                wait(&host, |s| !s.running)?;
                assert_eq!(host.store.task(p.task.id)?.state, TaskState::Interrupted);
            }
        } else {
            assert_eq!(host.store.task(p.task.id)?.state, TaskState::Interrupted);
        }
        host.dispatch(Request::Shutdown {})?;
        drop(host);
        let mut reopened = AppHost::open(p.root.path())?;
        reopened.dispatch(Request::OpenTask { task_id: p.task.id })?;
        let restored = snapshot(&reopened)?;
        assert!(!restored.running);
        assert!(restored.waiting_until.is_none());
        assert!(reopened.store.report(p.task.id)?.attempts.is_empty());
        if answer == "기다리기" && !structured {
            assert!(restored.limit_question.is_some());
        }
        reopened.dispatch(Request::Shutdown {})?;
    }
    Ok(())
}

#[test]
fn connecting_a_model_refreshes_the_pending_limit_question_without_execution() -> Result<()> {
    let (p, mut host) = fixture()?;
    p.mode(FixtureProvider::Codex, "quota-high")?;
    run(&mut host)?;
    let original = wait(&host, |s| !s.running && s.limit_question.is_some())?;
    assert!(host
        .store
        .limit_question(p.task.id)?
        .unwrap()
        .models
        .is_empty());
    let other = p.fixture(FixtureProvider::Claude)?;
    host.dispatch(Request::Connect {
        client: Client::new(Provider::Claude, other.executable),
        workspace: Some(p.workspace.clone()),
        max_percent: 90.0,
        limits: BTreeMap::new(),
    })?;
    host.dispatch(Request::OpenTask { task_id: p.task.id })?;
    let refreshed = snapshot(&host)?;
    let choices = host.store.limit_question(p.task.id)?.unwrap();
    assert!(!choices.models.is_empty());
    assert_ne!(original.workflow_revision, refreshed.workflow_revision);
    assert!(!refreshed.running);
    assert!(host.store.report(p.task.id)?.attempts.is_empty());
    assert!(host
        .store
        .send_message_at(
            p.task.id,
            "stale-choice",
            "모델 1",
            Some(original.workflow_revision)
        )
        .is_err());
    host.dispatch(Request::OpenTask { task_id: p.task.id })?;
    assert_eq!(
        snapshot(&host)?.workflow_revision,
        refreshed.workflow_revision
    );
    assert!(host.store.send_message_at(
        p.task.id,
        "new-choice",
        "모델 1",
        Some(refreshed.workflow_revision)
    )?);
    assert_eq!(
        host.store.task_model_changes(p.task.id)?[0].model,
        choices.models[0].model
    );
    assert!(host.store.report(p.task.id)?.attempts.is_empty());
    Ok(())
}

#[test]
fn a_new_limit_question_rejects_only_unreceived_unbound_messages() -> Result<()> {
    let (p, mut host) = fixture()?;
    p.mode(FixtureProvider::Codex, "quota-high")?;
    let initial = snapshot(&host)?;
    assert!(initial.question.is_none());
    let unbound = |id: &str| Action::Message {
        session: initial.session.clone(),
        message_id: id.into(),
        text: "멈추기".into(),
        reply_to: None,
    };
    let db = rusqlite::Connection::open(&p.db)?;
    db.execute_batch("CREATE TRIGGER fail_message_receipt BEFORE INSERT ON user_messages BEGIN SELECT RAISE(ABORT,'receipt unavailable'); END;")?;
    assert!(!apply(&mut host, unbound("unreceived"))
        .unwrap_err()
        .is::<StaleMessageQuestion>());
    assert!(host.store.user_messages(p.task.id, 0, 100)?.is_empty());
    db.execute_batch("DROP TRIGGER fail_message_receipt;")?;
    // A different message was committed while the view still had no question.
    host.store
        .send_message_at(p.task.id, "saved", "멈추기", None)?;
    run(&mut host)?;
    let question = wait(&host, |s| !s.running && s.limit_question.is_some())?;
    apply(&mut host, unbound("saved"))?;
    assert!(snapshot(&host)?.limit_question.is_some());
    assert!(apply(&mut host, unbound("unreceived"))
        .unwrap_err()
        .is::<StaleMessageQuestion>());
    assert_eq!(host.store.user_messages(p.task.id, 0, 100)?.len(), 1);
    apply(
        &mut host,
        Action::Message {
            session: question.session,
            message_id: "current-question-answer".into(),
            text: "멈추기".into(),
            reply_to: Some(question.workflow_revision),
        },
    )?;
    assert_eq!(host.store.user_messages(p.task.id, 0, 100)?.len(), 2);
    assert!(snapshot(&host)?.question.is_none());
    assert!(host.store.report(p.task.id)?.attempts.is_empty());
    host.dispatch(Request::Shutdown {})?;
    Ok(())
}

#[test]
fn a_committed_answer_retries_once_after_the_response_snapshot_fails() -> Result<()> {
    let (p, mut host) = fixture()?;
    p.mode(FixtureProvider::Codex, "quota-high")?;
    run(&mut host)?;
    let question = wait(&host, |s| !s.running && s.limit_question.is_some())?;
    let db = rusqlite::Connection::open(&p.db)?;
    // Fail the host's post-action snapshot, after the receipt and stop decision
    // commit. The execution gate does not read this display plan on that path.
    db.execute_batch("CREATE TRIGGER fail_answer_snapshot AFTER INSERT ON user_messages BEGIN INSERT OR REPLACE INTO task_plans(task_id,data) VALUES(NEW.task_id,'{'); END;")?;
    let reply = || Action::Message {
        session: question.session.clone(),
        message_id: "answer-with-lost-response".into(),
        text: "멈추기".into(),
        reply_to: Some(question.workflow_revision),
    };
    let error = apply(&mut host, reply()).unwrap_err();
    assert!(!error.is::<StaleMessageQuestion>());
    assert_eq!(host.store.user_messages(p.task.id, 0, 100)?.len(), 1);
    assert!(host.store.limit_question(p.task.id)?.is_none());
    assert_eq!(host.store.task(p.task.id)?.state, TaskState::Interrupted);
    db.execute_batch("DROP TRIGGER fail_answer_snapshot; DELETE FROM task_plans;")?;
    assert!(snapshot(&host)?.question.is_none());
    apply(&mut host, reply())?;
    assert_eq!(host.store.user_messages(p.task.id, 0, 100)?.len(), 1);
    assert!(host.store.report(p.task.id)?.attempts.is_empty());
    assert!(!snapshot(&host)?.running);

    let stale = apply(
        &mut host,
        Action::Message {
            session: question.session,
            message_id: "unreceived-answer".into(),
            text: "멈추기".into(),
            reply_to: Some(question.workflow_revision),
        },
    )
    .unwrap_err();
    assert!(stale.is::<StaleMessageQuestion>());
    assert_eq!(host.store.user_messages(p.task.id, 0, 100)?.len(), 1);
    host.dispatch(Request::Shutdown {})?;
    Ok(())
}

#[test]
fn handled_limit_reply_does_not_leave_a_completed_task_cancellable() -> Result<()> {
    let (p, mut host) = fixture()?;
    p.mode(FixtureProvider::Codex, "quota-high")?;
    run(&mut host)?;
    let question = wait(&host, |s| !s.running && s.limit_question.is_some())?;
    response(
        &p,
        &host,
        flow::Action::Complete {
            assessment: Assessment {
                summary: "Done".into(),
                evidence: "Observed fixture".into(),
                limitations: vec![],
            },
        },
    )?;
    // End the explicit wait now; dispatch must still use fresh admission.
    let db = rusqlite::Connection::open(&p.db)?;
    db.execute(
        "UPDATE task_limits SET data=json_set(data,'$.resets_ms',0) WHERE task_id=?1",
        [p.task.id],
    )?;
    let ceilings = host
        .settings
        .runtime
        .policy
        .models
        .iter()
        .flat_map(|m| &m.limits)
        .map(|l| (l.window.clone(), 100.0))
        .collect();
    host.set_limits(Provider::Codex, None, &ceilings)?;
    apply(
        &mut host,
        Action::Message {
            session: question.session,
            message_id: "wait".into(),
            text: "기다리기".into(),
            reply_to: Some(question.workflow_revision),
        },
    )?;
    let completed = wait(&host, |s| !s.running)?;
    assert_eq!(host.store.task(p.task.id)?.state, TaskState::Completed);
    assert_eq!(host.store.outstanding_messages(p.task.id)?, 0);
    assert!(!completed.can_cancel);
    assert!(apply(
        &mut host,
        Action::Cancel {
            session: completed.session,
            revision: completed.revision
        }
    )
    .is_err());
    assert_eq!(host.store.task(p.task.id)?.state, TaskState::Completed);
    assert_eq!(
        host.store.user_messages(p.task.id, 0, 100)?[0].status,
        "applied"
    );
    Ok(())
}

fn configured_host_lead(host: &mut AppHost) -> Result<RoleRevision> {
    let lead = host
        .store
        .roles()?
        .into_iter()
        .find(|r| r.definition.name == "Lead")
        .unwrap();
    let mut definition = lead.definition;
    definition.model = Some(host.settings.catalog[0].model.clone());
    definition.effort = Some(Effort::Level("low".into()));
    host.store
        .update_role(lead.reference, definition, &host.settings.catalog)
}
fn host_lead_binding(role: RoleRef) -> RoleBinding {
    RoleBinding {
        model_unset: false,
        speed: Default::default(),
        role,
        model: None,
        effort: None,
        required: true,
    }
}

fn create_host_role(host: &mut AppHost, name: &str) -> Result<RoleRevision> {
    let definition = RoleDefinition {
        requires_computer_use: false,
        conversation: None,
        speed: Default::default(),
        symbol: RoleSymbol::Sparkles,
        effort: Some(Effort::Level("low".into())),
        model: Some(host.settings.catalog[0].model.clone()),
        name: name.into(),
        instructions: "Handle the fixture request".into(),
        functions: vec![],
    };
    Ok(serde_json::from_value(
        host.dispatch(Request::CreateRole { definition })?,
    )?)
}

#[test]
fn role_and_team_requests_preserve_models_revisions_and_task_history() -> Result<()> {
    let (p, mut host) = fixture()?;
    let role = create_host_role(&mut host, "Inspect")?;
    let lead = configured_host_lead(&mut host)?;
    let listed = host.dispatch(Request::Roles {})?;
    assert!(listed["roles"]
        .as_array()
        .unwrap()
        .iter()
        .any(|r| r["reference"]["id"] == role.reference.id));
    assert!(!listed["models"].as_array().unwrap().is_empty());
    let team: ExecutionSnapshot =
        serde_json::from_value(host.dispatch(Request::CreateRoleTeam {
            name: "Read only".into(),
            bindings: vec![
                RoleBinding {
                    model_unset: false,
                    speed: Default::default(),
                    effort: None,
                    role: role.reference,
                    model: None,
                    required: true,
                },
                host_lead_binding(lead.reference),
            ],
            planner: None,
        })?)?;
    assert!(team.config.roles[0].inherits_role_model);
    assert_eq!(team.config.roles[0].kind, None);
    let task = host
        .store
        .create_task_with_team("Pinned", &p.workspace, Some(team.reference.id))?;
    let explicit: ExecutionSnapshot =
        serde_json::from_value(host.dispatch(Request::SetRoleModel {
            expected: team.reference,
            role: role.reference.id,
            model: role.definition.model.clone(),
        })?)?;
    assert!(!explicit.config.roles[0].inherits_role_model);
    assert!(host
        .dispatch(Request::SetRoleModel {
            expected: team.reference,
            role: role.reference.id,
            model: None,
        })
        .is_err());
    let restored: ExecutionSnapshot =
        serde_json::from_value(host.dispatch(Request::SetRoleModel {
            expected: explicit.reference,
            role: role.reference.id,
            model: None,
        })?)?;
    assert!(restored.config.roles[0].inherits_role_model);
    let mut definition = role.definition.clone();
    definition.instructions = "Read without modifying files".into();
    let updated: RoleRevision = serde_json::from_value(host.dispatch(Request::UpdateRole {
        expected: role.reference,
        definition: definition.clone(),
    })?)?;
    assert!(host
        .dispatch(Request::UpdateRole {
            expected: role.reference,
            definition
        })
        .is_err());
    let teams: Vec<ExecutionSnapshot> = serde_json::from_value(host.dispatch(Request::Teams {})?)?;
    let latest = teams
        .iter()
        .find(|t| t.reference.id == team.reference.id)
        .unwrap();
    assert_eq!(latest.config.roles[0].definition, Some(updated.reference));
    assert_eq!(host.store.task_execution_snapshot(task.id)?, team);
    assert!(host.store.report(task.id)?.attempts.is_empty());
    assert!(host.store.report(p.task.id)?.attempts.is_empty());
    let changed: ExecutionSnapshot =
        serde_json::from_value(host.dispatch(Request::SetRoleExecution {
            speed: Default::default(),
            expected: latest.reference,
            role: role.reference.id,
            model: None,
            effort: Some("high".into()),
        })?)?;
    assert!(!changed.config.roles[0].inherits_role_effort);
    assert!(changed.config.roles[0].inherits_role_model);
    assert_eq!(
        changed
            .config
            .configured_execution(&changed.config.roles[0].id, None)?
            .1,
        Effort::from("high")
    );
    for expected in [latest.reference, changed.reference] {
        assert!(host
            .dispatch(Request::SetRoleExecution {
                speed: Default::default(),
                expected,
                role: role.reference.id,
                model: None,
                effort: Some("unsupported".into()),
            })
            .is_err());
    }
    let reset: ExecutionSnapshot =
        serde_json::from_value(host.dispatch(Request::SetRoleExecution {
            speed: Default::default(),
            expected: changed.reference,
            role: role.reference.id,
            model: None,
            effort: None,
        })?)?;
    assert!(reset.config.roles[0].inherits_role_effort);
    assert_eq!(
        reset
            .config
            .configured_execution(&reset.config.roles[0].id, None)?
            .1,
        Effort::from("low")
    );
    assert!(host
        .dispatch(Request::TaskExecution {
            task_id: task.id,
            session: "wrong".into()
        })
        .is_err());
    host.dispatch(Request::PrepareTask { task_id: task.id })?;
    let session = snapshot(&host)?.session;
    let pinned: ExecutionSnapshot =
        serde_json::from_value(host.dispatch(Request::TaskExecution {
            task_id: task.id,
            session,
        })?)?;
    assert_eq!(pinned, team);
    let mut missing = updated.definition;
    missing.model = None;
    assert!(host
        .dispatch(Request::CreateRole {
            definition: missing
        })
        .is_err());
    Ok(())
}

#[test]
fn crew_and_legacy_requests_pin_roles_and_teams_in_current_and_git_workspaces() -> Result<()> {
    for (mode, kind) in [WorkspaceMode::Current, WorkspaceMode::GitWorktree]
        .into_iter()
        .flat_map(|mode| {
            ["legacy", "role", "team", "ad_hoc"]
                .into_iter()
                .map(move |kind| (mode, kind))
        })
    {
        let (p, mut host) = fixture()?;
        if mode == WorkspaceMode::GitWorktree {
            fs::write(p.workspace.join("tracked.txt"), "initial\n")?;
            for args in [
                vec!["init", "--quiet"],
                vec!["add", "tracked.txt"],
                vec![
                    "-c",
                    "user.name=Fixture",
                    "-c",
                    "user.email=fixture@example.invalid",
                    "commit",
                    "--quiet",
                    "-m",
                    "initial",
                ],
            ] {
                let output = std::process::Command::new("/usr/bin/git")
                    .current_dir(&p.workspace)
                    .args(args)
                    .output()?;
                ensure!(
                    output.status.success(),
                    "{}",
                    String::from_utf8_lossy(&output.stderr)
                );
            }
        }
        let first = if kind == "role" {
            let team = host.store.default_team()?;
            let lead = team
                .config
                .roles
                .iter()
                .find(|r| Some(r.id.as_str()) == team.config.orchestrator.as_deref())
                .unwrap()
                .definition
                .unwrap();
            let mut definition = host.store.role_revision(lead)?.definition;
            definition.model = Some(host.settings.catalog[0].model.clone());
            definition.effort = Some(Effort::Level("low".into()));
            host.store
                .update_role(lead, definition, &host.settings.catalog)?
        } else {
            configured_host_lead(&mut host)?
        };
        let mut roles = vec![first.reference];
        if kind == "ad_hoc" || (kind == "legacy" && mode == WorkspaceMode::GitWorktree) {
            roles.push(create_host_role(&mut host, "Explore")?.reference);
        }
        let crew = match kind {
            "team" => CrewSelection::Team {
                team: host
                    .store
                    .create_role_team(
                        "Saved crew",
                        &[RoleBinding {
                            model_unset: false,
                            speed: Default::default(),
                            role: first.reference,
                            model: None,
                            effort: None,
                            required: false,
                        }],
                        Some(first.reference.id),
                        &host.settings.catalog,
                    )?
                    .reference,
            },
            "role" => CrewSelection::Role {
                role: first.reference,
            },
            _ => CrewSelection::AdHoc {
                roles: roles.clone(),
                planner: Some(first.reference.id),
            },
        };
        let count = host.store.crews()?.len();
        p.mode(FixtureProvider::Codex, "quota-high")?;
        let request = if kind == "legacy" {
            Request::CreateTaskWithRoles {
                project: Some(p.workspace.clone()),
                mode,
                base: "HEAD".into(),
                roles: roles.clone(),
                planner: Some(first.reference.id),
                request: "Inspect this folder".into(),
            }
        } else {
            Request::CreateCrewTask {
                project: Some(p.workspace.clone()),
                mode,
                base: "HEAD".into(),
                crew,
                request: "Inspect this folder".into(),
            }
        };
        let result = host.dispatch(request)?;
        assert!(result["run_error"].is_null());
        let id = result["task_id"].as_i64().unwrap();
        let question = wait(&host, |s| !s.running && s.limit_question.is_some())?;
        let selected = host.store.task_execution_snapshot(id)?;
        assert_eq!(
            selected.config.composition,
            if kind == "team" {
                CompositionKind::SavedTeam
            } else {
                CompositionKind::AdHoc
            }
        );
        assert_eq!(selected.config.roles.len(), roles.len());
        assert_eq!(selected.config.roles[0].definition, Some(first.reference));
        assert_eq!(host.store.crews()?.len(), count);
        assert_eq!(
            host.store.git_workspace(id)?.is_some(),
            mode == WorkspaceMode::GitWorktree
        );
        assert!(host.store.report(id)?.attempts.is_empty());
        apply(
            &mut host,
            Action::AnswerLimit {
                session: question.session,
                revision: question.revision,
                workflow_revision: question.workflow_revision,
                choice: LimitChoice::Stop,
            },
        )?;
        assert_eq!(host.store.task(id)?.state, TaskState::Interrupted);
        host.dispatch(Request::Shutdown {})?;
    }
    Ok(())
}

#[test]
fn structured_limit_switch_uses_current_choices_and_preserves_starting_team() -> Result<()> {
    let (p, mut host) = fixture()?;
    p.mode(FixtureProvider::Codex, "quota-high")?;
    run(&mut host)?;
    let original = wait(&host, |s| !s.running && s.limit_question.is_some())?;
    let pinned = host.store.task_execution_snapshot(p.task.id)?;
    let other = p.fixture(FixtureProvider::Claude)?;
    host.dispatch(Request::Connect {
        client: Client::new(Provider::Claude, other.executable),
        workspace: Some(p.workspace.clone()),
        max_percent: 90.,
        limits: BTreeMap::new(),
    })?;
    host.dispatch(Request::OpenTask { task_id: p.task.id })?;
    let current = snapshot(&host)?;
    let model = current.limit_question.as_ref().unwrap().models[0]
        .model
        .clone();
    assert!(apply(
        &mut host,
        Action::AnswerLimit {
            session: current.session.clone(),
            revision: current.revision,
            workflow_revision: original.workflow_revision,
            choice: LimitChoice::Switch {
                effort: None,
                model: model.clone()
            },
        }
    )
    .is_err());
    let mut unknown = model.clone();
    unknown.model = "not-in-question".into();
    assert!(apply(
        &mut host,
        Action::AnswerLimit {
            session: current.session.clone(),
            revision: current.revision,
            workflow_revision: current.workflow_revision,
            choice: LimitChoice::Switch {
                effort: None,
                model: unknown
            },
        }
    )
    .is_err());
    apply(
        &mut host,
        Action::AnswerLimit {
            session: current.session.clone(),
            revision: current.revision,
            workflow_revision: current.workflow_revision,
            choice: LimitChoice::Wait,
        },
    )?;
    let current = wait(&host, |s| s.waiting_until.is_some())?;
    apply(
        &mut host,
        Action::AnswerLimit {
            session: current.session,
            revision: current.revision,
            workflow_revision: current.workflow_revision,
            choice: LimitChoice::Switch {
                effort: None,
                model: model.clone(),
            },
        },
    )?;
    let resumed = wait(&host, |s| s.pending.is_some() || !s.running)?;
    if resumed.running {
        assert_eq!(resumed.pending.as_ref().unwrap().kind, "claude_approval");
        assert!(!p.workspace.join("result.txt").exists());
        apply(
            &mut host,
            Action::Cancel {
                session: resumed.session,
                revision: resumed.revision,
            },
        )?;
        wait(&host, |s| !s.running)?;
    }
    assert_eq!(host.store.task_model_changes(p.task.id)?[0].model, model);
    assert_eq!(host.store.execution_snapshot(pinned.reference)?, pinned);
    host.dispatch(Request::Shutdown {})?;
    Ok(())
}

#[test]
fn task_view_exposes_current_native_steps_and_durable_responsibilities() -> Result<()> {
    let (p, mut host) = fixture()?;
    response(
        &p,
        &host,
        flow::Action::Ask {
            options: Vec::new(),
            question: "Inspect the saved plan".into(),
        },
    )?;
    let path = p.root.path().join("codex/workflow.json");
    let mut data: Value = serde_json::from_slice(&fs::read(&path)?)?;
    data["native_plan"] = json!([
        {"step":"Inspect", "status":"completed"},
        {"step":"Implement", "status":"inProgress"},
        {"step":"Check", "status":"pending"}
    ]);
    data["wait_before_complete"] = json!(true);
    fs::write(path, serde_json::to_vec(&data)?)?;
    run(&mut host)?;
    let current = wait(&host, |s| s.native_plan.is_some())?;
    let plan = current.native_plan.unwrap();
    assert_eq!(plan.role, "orchestrator");
    assert_eq!(plan.steps[1].status, NativePlanStatus::InProgress);
    assert_eq!(plan.steps[2].status, NativePlanStatus::Pending);
    host.dispatch(Request::Detach {})?;
    let reattached = host.dispatch(Request::OpenTask { task_id: p.task.id })?;
    assert_eq!(reattached["control"]["running"], true);
    assert_eq!(
        reattached["control"]["native_plan"],
        serde_json::to_value(&plan)?
    );
    fs::write(p.root.path().join("codex/turn-release"), "")?;
    let done = wait(&host, |s| !s.running && s.question.is_some())?;
    assert!(done.native_plan.is_none());
    let responsibilities = done.task_plan.unwrap();
    assert_eq!(
        responsibilities.plan.responsibilities[0].role,
        "orchestrator"
    );
    assert_eq!(responsibilities.evidence.len(), 1);
    let reopened = host.dispatch(Request::OpenTask { task_id: p.task.id })?;
    assert_eq!(
        reopened["control"]["task_plan"]["revision"],
        responsibilities.revision
    );
    assert!(reopened["control"]["native_plan"].is_null());
    host.dispatch(Request::Shutdown {})?;
    Ok(())
}

#[test]
fn structured_continue_uses_task_grant_with_live_desktop_policy() -> Result<()> {
    let (p, mut host) = fixture()?;
    let policy = serde_json::to_value(&host.settings.runtime.policy)?;
    p.mode(FixtureProvider::Codex, "quota-high")?;
    run(&mut host)?;
    let limit = wait(&host, |s| !s.running && s.limit_question.is_some())?;
    let question = limit.limit_question.as_ref().unwrap();
    assert_eq!(question.reason, "The Sitta usage cap has been reached.");
    assert!(question.text().contains("reached the usage limit"));
    response(
        &p,
        &host,
        flow::Action::Ask {
            options: Vec::new(),
            question: "Finished under task exception".into(),
        },
    )?;
    fs::write(p.root.path().join("codex/native-quota"), "95")?;
    apply(
        &mut host,
        Action::AnswerLimit {
            session: limit.session,
            revision: limit.revision,
            workflow_revision: limit.workflow_revision,
            choice: LimitChoice::ContinueTo100,
        },
    )?;
    let done = wait(&host, |s| {
        !s.running && s.question.as_deref() == Some("Finished under task exception")
    })?;
    assert!(done.limit_question.is_none());
    assert_eq!(serde_json::to_value(&host.settings.runtime.policy)?, policy);
    assert_eq!(host.store.report(p.task.id)?.attempts.len(), 1);
    host.dispatch(Request::Shutdown {})?;
    Ok(())
}

#[test]
fn saved_team_deletion_returns_current_crews_and_default_without_changing_history() -> Result<()> {
    let root = tempfile::tempdir()?;
    let workspace = tempfile::tempdir()?;
    let mut host = AppHost::open(root.path())?;
    let first = host.store.default_team()?;
    let roles = host.store.roles()?;
    let task = host.store.create_task_with_team(
        "Pinned crew",
        workspace.path(),
        Some(first.reference.id),
    )?;
    assert!(host
        .dispatch(Request::DeleteTeam {
            expected: first.reference,
            replacement_default: None,
        })
        .is_err());
    let second = host.store.copy_team(first.reference, "Second")?;
    let third = host.store.copy_team(first.reference, "Third")?;
    let mut renamed = second.config.clone();
    renamed.name = "Renamed".into();
    let second_current = host.store.update_team(second.reference, renamed)?;
    assert!(host
        .dispatch(Request::DeleteTeam {
            expected: second.reference,
            replacement_default: None,
        })
        .is_err());
    for replacement_default in [None, Some(-1), Some(first.reference.id)] {
        assert!(host
            .dispatch(Request::DeleteTeam {
                expected: first.reference,
                replacement_default,
            })
            .is_err());
        assert_eq!(host.store.default_team()?, first);
        assert_eq!(host.store.teams()?.len(), 3);
    }
    let deleted = host.dispatch(Request::DeleteTeam {
        expected: first.reference,
        replacement_default: Some(second_current.reference.id),
    })?;
    assert_eq!(deleted, host.dispatch(Request::Crews {})?);
    assert_eq!(
        deleted["default_team"],
        serde_json::to_value(second_current.reference)?
    );
    assert!(!deleted["crews"].as_array().unwrap().iter().any(
        |crew| crew["kind"] == "team" && crew["value"]["reference"]["id"] == first.reference.id
    ));
    assert_eq!(host.store.task_execution_snapshot(task.id)?, first);
    assert_eq!(host.store.roles()?, roles);
    let automatic = host.dispatch(Request::DeleteTeam {
        expected: second_current.reference,
        replacement_default: None,
    })?;
    assert_eq!(
        automatic["default_team"],
        serde_json::to_value(third.reference)?
    );
    let fourth = host.store.copy_team(third.reference, "Fourth")?;
    assert!(host
        .dispatch(Request::DeleteTeam {
            expected: fourth.reference,
            replacement_default: Some(third.reference.id),
        })
        .is_err());
    let unchanged_default = host.dispatch(Request::DeleteTeam {
        expected: fourth.reference,
        replacement_default: None,
    })?;
    assert_eq!(unchanged_default, automatic);
    assert!(host
        .dispatch(Request::DeleteTeam {
            expected: third.reference,
            replacement_default: None,
        })
        .is_err());
    host.dispatch(Request::Shutdown {})?;
    drop(host);
    let reopened = AppHost::open(root.path())?;
    assert_eq!(reopened.crews()?, automatic);
    assert_eq!(reopened.store.task_execution_snapshot(task.id)?, first);
    assert_eq!(reopened.store.roles()?, roles);
    Ok(())
}

#[test]
fn role_removal_and_team_membership_requests_preserve_pinned_tasks() -> Result<()> {
    let (p, mut host) = fixture()?;
    let lead = configured_host_lead(&mut host)?;
    let specialist = create_host_role(&mut host, "Designer")?;
    let team: ExecutionSnapshot = serde_json::from_value(
        host.dispatch(Request::CreateRoleTeam {
            name: "Design".into(),
            bindings: [lead.reference, specialist.reference]
                .into_iter()
                .map(|role| RoleBinding {
                    model_unset: false,
                    speed: Default::default(),
                    role,
                    model: None,
                    effort: None,
                    required: false,
                })
                .collect(),
            planner: Some(lead.reference.id),
        })?,
    )?;
    let task =
        host.store
            .create_task_with_team("Pinned design", &p.workspace, Some(team.reference.id))?;
    assert!(host
        .dispatch(Request::DeleteRole {
            expected: specialist.reference
        })
        .is_err());
    assert!(host
        .dispatch(Request::DeleteRole {
            expected: lead.reference
        })
        .is_err());
    let binding = |role| RoleBinding {
        model_unset: false,
        speed: Default::default(),
        role,
        model: None,
        effort: None,
        required: false,
    };
    assert!(host
        .dispatch(Request::UpdateRoleTeam {
            expected: team.reference,
            bindings: vec![binding(specialist.reference)],
            planner: None,
        })
        .is_err());
    assert!(host
        .dispatch(Request::UpdateRoleTeam {
            expected: team.reference,
            bindings: vec![RoleBinding {
                model_unset: false,
                effort: Some("unsupported".into()),
                ..binding(lead.reference)
            }],
            planner: None,
        })
        .is_err());
    let updated: ExecutionSnapshot =
        serde_json::from_value(host.dispatch(Request::UpdateRoleTeam {
            expected: team.reference,
            bindings: vec![binding(lead.reference)],
            planner: None,
        })?)?;
    assert_eq!(updated.config.name, team.config.name);
    assert_eq!(updated.config.orchestrator, team.config.orchestrator);
    assert_eq!(updated.config.instructions, team.config.instructions);
    assert!(host
        .dispatch(Request::UpdateRoleTeam {
            expected: team.reference,
            bindings: vec![binding(lead.reference)],
            planner: None,
        })
        .is_err());
    let added: ExecutionSnapshot =
        serde_json::from_value(host.dispatch(Request::UpdateRoleTeam {
            expected: updated.reference,
            bindings: vec![binding(lead.reference), binding(specialist.reference)],
            planner: None,
        })?)?;
    assert_eq!(added.config.roles.len(), 2);
    let removed: ExecutionSnapshot =
        serde_json::from_value(host.dispatch(Request::UpdateRoleTeam {
            expected: added.reference,
            bindings: vec![binding(lead.reference)],
            planner: None,
        })?)?;
    let crews = host.dispatch(Request::DeleteRole {
        expected: specialist.reference,
    })?;
    assert!(!crews["crews"]
        .as_array()
        .unwrap()
        .iter()
        .any(|c| c["kind"] == "role" && c["value"]["reference"]["id"] == specialist.reference.id));
    assert_eq!(host.store.task_execution_snapshot(task.id)?, team);
    assert!(host
        .dispatch(Request::UpdateRoleTeam {
            expected: removed.reference,
            bindings: vec![binding(lead.reference), binding(specialist.reference)],
            planner: None,
        })
        .is_err());
    assert!(host
        .dispatch(Request::UpdateRole {
            expected: specialist.reference,
            definition: specialist.definition
        })
        .is_err());
    assert!(host.store.report(task.id)?.attempts.is_empty());
    Ok(())
}

#[test]
fn unavailable_efforts_are_displayed_but_cannot_be_saved() -> Result<()> {
    let (p, mut host) = fixture()?;
    let model = host.settings.catalog[0].model.clone();
    let team = host.store.default_team()?;
    let roles = host.store.roles()?;
    let lead = roles.iter().find(|r| r.definition.name == "Lead").unwrap();
    let home = host.dispatch(Request::Home { before: None })?;
    let unavailable = &home["catalog"][0]["unavailable_efforts"][0];
    assert_eq!(unavailable["value"], "ultra");
    assert_eq!(unavailable["reason"], "uncontrolled_delegation");
    for request in [
        Request::ConfigureTeam {
            expected: team.reference,
            model: model.clone(),
            effort: "ultra".into(),
        },
        Request::SetRoleExecution {
            speed: Default::default(),
            expected: team.reference,
            role: lead.reference.id,
            model: Some(model.clone()),
            effort: Some("ultra".into()),
        },
        Request::CreateRole {
            definition: RoleDefinition {
                conversation: None,
                name: "Unsupported".into(),
                model: Some(model.clone()),
                effort: Some("ultra".into()),
                ..lead.definition.clone()
            },
        },
        Request::UpdateRole {
            expected: lead.reference,
            definition: RoleDefinition {
                model: Some(model.clone()),
                effort: Some("ultra".into()),
                ..lead.definition.clone()
            },
        },
    ] {
        assert!(host.dispatch(request).is_err());
        assert_eq!(host.store.default_team()?, team);
        assert_eq!(host.store.roles()?, roles);
    }
    host.dispatch(Request::Shutdown {})?;
    drop(host);
    let reopened = AppHost::open(p.root.path())?;
    assert_eq!(reopened.store.default_team()?, team);
    assert_eq!(
        reopened.settings.catalog[0].unavailable_efforts[0].value,
        "ultra"
    );
    Ok(())
}

// Model a role saved before Computer Use was removed from the starter list.
fn saved_computer_use_role(host: &mut AppHost) -> Result<RoleRevision> {
    host.store.create_role(
        RoleDefinition {
            requires_computer_use: true,
            conversation: None,
            symbol: RoleSymbol::Cursor,
            model: Some(host.settings.catalog[0].model.clone()),
            effort: Some("high".into()),
            speed: Default::default(),
            name: "Computer Use".into(),
            instructions: "Inspect the running app with screen tools.".into(),
            functions: vec![],
        },
        &host.settings.catalog,
    )
}

#[test]
fn crew_and_task_replies_expose_core_tool_availability_for_each_role() -> Result<()> {
    let (p, mut host) = fixture()?;
    let lead = configured_host_lead(&mut host)?;
    let screen = saved_computer_use_role(&mut host)?;
    let mut definition = screen.definition.clone();
    definition.name = "Screen inspection".into();
    definition.symbol = RoleSymbol::Eye;
    let edited = host.dispatch(Request::UpdateRole {
        expected: screen.reference,
        definition,
    })?;
    let reason = serde_json::to_value(&screen)?["tool_unavailability"].clone();
    assert!(reason.as_str().unwrap().contains("Computer Use"));
    assert_eq!(edited["tool_unavailability"], reason);
    let screen: RoleRevision = serde_json::from_value(edited)?;
    let team: ExecutionSnapshot =
        serde_json::from_value(host.dispatch(Request::CreateRoleTeam {
            name: "Display availability".into(),
            bindings: vec![
                host_lead_binding(lead.reference),
                RoleBinding {
                    model_unset: false,
                    role: screen.reference,
                    required: false,
                    ..host_lead_binding(lead.reference)
                },
            ],
            planner: None,
        })?)?;
    let crews = host.dispatch(Request::Crews {})?;
    let rows = crews["crews"].as_array().unwrap();
    let role = rows
        .iter()
        .find(|r| r["kind"] == "role" && r["value"]["reference"]["id"] == screen.reference.id)
        .unwrap();
    assert_eq!(role["value"]["tool_unavailability"], reason);
    let crew = rows
        .iter()
        .find(|r| r["kind"] == "team" && r["value"]["reference"]["id"] == team.reference.id)
        .unwrap();
    assert!(crew["value"]["config"]["roles"][0]
        .get("tool_unavailability")
        .unwrap()
        .is_null());
    assert_eq!(
        crew["value"]["config"]["roles"][1]["tool_unavailability"],
        reason
    );
    let teams = host.dispatch(Request::Teams {})?;
    let listed = teams
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["reference"]["id"] == team.reference.id)
        .unwrap();
    assert_eq!(listed["config"]["roles"], crew["value"]["config"]["roles"]);
    let home = host.home(None)?;
    let listed = home["teams"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["reference"]["id"] == team.reference.id)
        .unwrap();
    assert_eq!(listed["config"]["roles"], crew["value"]["config"]["roles"]);
    let workspace = p.root.path().join("availability");
    fs::create_dir(&workspace)?;
    let task = host.store.create_task_with_team(
        "Inspect availability",
        &workspace,
        Some(team.reference.id),
    )?;
    host.dispatch(Request::PrepareTask { task_id: task.id })?;
    let session = snapshot(&host)?.session;
    let task_reply = host.dispatch(Request::TaskExecution {
        task_id: task.id,
        session,
    })?;
    assert_eq!(
        task_reply["config"]["roles"],
        crew["value"]["config"]["roles"]
    );
    assert!(host.store.report(task.id)?.attempts.is_empty());
    Ok(())
}

// Read seeded historical attempts through the real host/store contract. This
// deliberately includes billing/models that current admission may not allow.
fn usage_contract_replies() -> Result<Vec<Value>> {
    let (p, mut host) = fixture()?;
    let db = rusqlite::Connection::open(&p.db)?;
    let mut replies = vec![host.dispatch(Request::OpenTask { task_id: p.task.id })?];
    assert_eq!(replies[0]["report"]["tokens"], json!([]));
    for (index, (provider, role, outcome)) in [
        ("primary", "implementation", Outcome::Failed),
        ("primary", "implementation", Outcome::Succeeded),
        ("primary", "review", Outcome::Failed),
        ("missing", "implementation", Outcome::Cancelled),
        ("fallback", "implementation", Outcome::Cancelled),
    ]
    .into_iter()
    .enumerate()
    {
        let mut attempt = Attempt {
            account_label: None,
            id: index as i64 + 1,
            task_id: p.task.id,
            assignment: Assignment {
                purpose: Some(Purpose::ReadOnly),
                model: ModelId {
                    provider: provider.into(),
                    account: "fixture".into(),
                    product: "subscription".into(),
                    model: "actual-model".into(),
                },
                selection: Some(ExecutionSelection {
                    preferences: ExecutionPreferences::default(),
                    effort: Effort::ModelDefined,
                    reason: "Historical fixture selection".into(),
                }),
                team: None,
                role: role.into(),
                billing: if index == 3 {
                    Billing::Api
                } else {
                    Billing::Subscription
                },
                writes_workspace: false,
            },
            started_ms: 100,
            ended_ms: None,
            last_seq: 2,
            outcome: None,
            stop_requested: None,
            stop: None,
            reason: "Historical fixture".into(),
            previous_attempt: None,
            previous_seq: None,
            input_checkpoint: None,
        };
        db.execute(
            "INSERT INTO attempts(id,task_id,data) VALUES(?1,?2,?3)",
            rusqlite::params![attempt.id, p.task.id, serde_json::to_string(&attempt)?],
        )?;
        // Saved outer requests: two turns in the first attempt, one retry,
        // absent historical data, a known zero, and an uncertain failed send.
        if index != 2 {
            let state = json!({
                "turns_started": if index == 0 { 2 } else if index == 3 { 0 } else { 1 },
                "protocol_failed": index == 4,
            });
            db.execute(
                "INSERT INTO provider_states(attempt_id,data) VALUES(?1,?2)",
                rusqlite::params![attempt.id, state.to_string()],
            )?;
        }
        if matches!(index, 0 | 1 | 4) {
            let usage = Usage {
                meter: "same-meter-name-across-attempts".into(),
                model: "actual-model".into(),
                input_tokens: Some(if index == 0 {
                    150
                } else if index == 1 {
                    50
                } else {
                    20
                }),
                output_tokens: if index == 4 {
                    None
                } else {
                    Some(if index == 0 { 15 } else { 5 })
                },
                cached_input_tokens: Some(10),
                cache_creation_input_tokens: Some(3),
                reasoning_output_tokens: (index != 4).then_some(2),
                cost: (index != 4).then(|| Cost {
                    currency: if index == 0 { "USD" } else { "KRW" }.into(),
                    micros: 123,
                    basis: if index == 0 {
                        CostBasis::Reported
                    } else {
                        CostBasis::Estimated
                    },
                }),
                is_final: index != 4,
            };
            db.execute(
                "INSERT INTO usage(attempt_id,meter,data) VALUES(?1,?2,?3)",
                rusqlite::params![attempt.id, usage.meter, serde_json::to_string(&usage)?],
            )?;
        }
        let running = host.current(None, None)?;
        assert!(running["report"]["tokens"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["provider"] == provider)
            .unwrap()["tokens"]["incomplete"]
            .as_bool()
            .unwrap());
        replies.push(running);
        attempt.ended_ms = Some(200);
        attempt.outcome = Some(outcome);
        attempt.stop = Some(StopEvidence {
            provider_finished: true,
            owned_processes_stopped: true,
            external_writers_stopped: true,
            detail: "Historical supervisor evidence".into(),
        });
        db.execute(
            "UPDATE attempts SET data=?1 WHERE id=?2",
            rusqlite::params![serde_json::to_string(&attempt)?, attempt.id],
        )?;
        let opened = host.dispatch(Request::OpenTask { task_id: p.task.id })?;
        for state_only in [Some(false), Some(true)] {
            let polled = host.dispatch(Request::Poll {
                task_id: p.task.id,
                session: opened["control"]["session"].as_str().unwrap().into(),
                cursor: None,
                state_only,
                report_revision: None,
            })?;
            assert_eq!(polled["report"], opened["report"]);
        }
        replies.push(opened);
    }
    let final_report = &replies.last().unwrap()["report"];
    let tokens = &final_report["tokens"];
    let subtotal = |provider: &str| {
        tokens
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["provider"] == provider)
            .unwrap()["tokens"]
            .clone()
    };
    assert_eq!(
        subtotal("primary"),
        json!({"input_tokens":200,"output_tokens":20,"incomplete":true})
    );
    assert_eq!(
        subtotal("fallback"),
        json!({"input_tokens":20,"output_tokens":null,"incomplete":true})
    );
    assert_eq!(
        subtotal("missing"),
        json!({"input_tokens":null,"output_tokens":null,"incomplete":true})
    );
    let attempts = final_report["attempts"].as_array().unwrap();
    assert_eq!(attempts.len(), 5);
    assert_eq!(
        attempts
            .iter()
            .map(|a| a["submitted_turns"].clone())
            .collect::<Vec<_>>(),
        vec![json!(2), json!(1), Value::Null, json!(0), Value::Null]
    );
    assert_eq!(attempts[0]["attempt"]["outcome"], "Failed");
    assert_eq!(attempts[0]["usage"][0]["cost"]["basis"], "Reported");
    assert_eq!(attempts[1]["usage"][0]["cost"]["basis"], "Estimated");
    assert_eq!(attempts[2]["usage"], json!([]));
    assert_eq!(attempts[3]["usage"], json!([]));
    assert_eq!(attempts[4]["attempt"]["outcome"], "Cancelled");
    assert!(attempts[4]["usage"][0]["cost"].is_null());
    assert_eq!(attempts[4]["usage"][0]["is_final"], false);
    host.dispatch(Request::Shutdown {})?;
    Ok(replies)
}

#[test]
fn task_usage_contract_preserves_failed_cancelled_and_missing_reports() -> Result<()> {
    usage_contract_replies()?;
    Ok(())
}

#[test]
fn role_speed_defaults_overrides_and_task_snapshots_remain_independent() -> Result<()> {
    let (_p, mut host) = fixture()?;
    host.settings.catalog[0].speeds = vec![Speed::Standard, Speed::Fast];
    host.settings.catalog[0].unavailable_speeds = vec![UnavailableSpeed {
        value: Speed::Ultrafast,
        reason: SpeedUnavailableReason::AdditionalBilling,
        provider_reason: None,
    }];
    let lead = host
        .store
        .roles()?
        .into_iter()
        .find(|r| r.definition.name == "Lead")
        .unwrap();
    let mut definition = lead.definition.clone();
    definition.model = Some(host.settings.catalog[0].model.clone());
    definition.effort = Some("high".into());
    definition.speed = Speed::Fast;
    let role: RoleRevision = serde_json::from_value(host.dispatch(Request::UpdateRole {
        expected: lead.reference,
        definition: definition.clone(),
    })?)?;
    let team = host.store.create_role_team(
        "speed crew",
        &[RoleBinding {
            model_unset: false,
            role: role.reference,
            model: None,
            effort: None,
            speed: None,
            required: false,
        }],
        None,
        &host.settings.catalog,
    )?;
    let id = team.config.roles[0].id.clone();
    let workspace = tempfile::tempdir()?;
    host.store.set_default_team(team.reference.id)?;
    let task = host.store.create_task("pin speed", workspace.path())?;
    assert_eq!(
        host.store
            .task_execution_snapshot(task.id)?
            .config
            .execution_preferences(&id, None)?
            .speed,
        Speed::Fast
    );
    let overridden = host.store.set_role_execution_with_speed(
        team.reference,
        role.reference.id,
        None,
        None,
        Some(Speed::Standard),
        &host.settings.catalog,
    )?;
    definition.speed = Speed::Standard;
    let changed =
        host.store
            .update_role(role.reference, definition.clone(), &host.settings.catalog)?;
    assert_eq!(
        host.store
            .task_execution_snapshot(task.id)?
            .config
            .execution_preferences(&id, None)?
            .speed,
        Speed::Fast
    );
    let current = host
        .store
        .teams()?
        .into_iter()
        .find(|t| t.reference.id == overridden.reference.id)
        .unwrap();
    assert_eq!(
        current.config.execution_preferences(&id, None)?.speed,
        Speed::Standard
    );
    let reset = host.store.set_role_execution_with_speed(
        current.reference,
        changed.reference.id,
        None,
        None,
        None,
        &host.settings.catalog,
    )?;
    assert!(reset.config.roles[0].inherits_role_speed);
    definition.speed = Speed::Fast;
    let changed = host.store.update_role(
        changed.reference,
        definition.clone(),
        &host.settings.catalog,
    )?;
    let current = host
        .store
        .teams()?
        .into_iter()
        .find(|t| t.reference.id == reset.reference.id)
        .unwrap();
    assert_eq!(
        current.config.execution_preferences(&id, None)?.speed,
        Speed::Fast
    );
    definition.speed = Speed::Ultrafast;
    assert!(host
        .dispatch(Request::UpdateRole {
            expected: changed.reference,
            definition
        })
        .is_err());
    assert!(host
        .dispatch(Request::SetRoleExecution {
            expected: current.reference,
            role: changed.reference.id,
            model: None,
            effort: None,
            speed: Some(Speed::Ultrafast)
        })
        .is_err());
    assert_eq!(host.store.execution_snapshot(current.reference)?, current);
    Ok(())
}

#[test]
fn crew_speed_edits_preserve_shared_model_and_effort_settings() -> Result<()> {
    let (_p, mut host) = fixture()?;
    host.settings.catalog[0].speeds = vec![Speed::Standard, Speed::Fast];
    let original = host.store.default_team()?;
    let member = &original.config.roles[0];
    let role = member.definition.unwrap().id;
    let changed: ExecutionSnapshot =
        serde_json::from_value(host.dispatch(Request::SetRoleSpeed {
            expected: original.reference,
            role,
            speed: Some(Speed::Fast),
        })?)?;
    let updated = &changed.config.roles[0];
    assert_eq!(updated.execution.model, member.execution.model);
    assert_eq!(updated.execution.effort, member.execution.effort);
    assert_eq!(updated.inherits_role_model, member.inherits_role_model);
    assert_eq!(updated.inherits_role_effort, member.inherits_role_effort);
    assert_eq!(
        changed
            .config
            .execution_preferences(&updated.id, None)?
            .speed,
        Speed::Fast
    );
    assert!(!updated.inherits_role_speed);
    let reset: ExecutionSnapshot =
        serde_json::from_value(host.dispatch(Request::SetRoleSpeed {
            expected: changed.reference,
            role,
            speed: None,
        })?)?;
    assert!(reset.config.roles[0].inherits_role_speed);
    assert_eq!(
        reset.config.execution_preferences(&updated.id, None)?.speed,
        Speed::Standard
    );
    assert!(host
        .dispatch(Request::SetRoleSpeed {
            expected: reset.reference,
            role,
            speed: Some(Speed::Ultrafast)
        })
        .is_err());
    Ok(())
}

#[test]
fn role_model_changes_revalidate_crew_speed_overrides_before_saving() -> Result<()> {
    let (_p, mut host) = fixture()?;
    host.settings.catalog[0].speeds = vec![Speed::Standard, Speed::Fast];
    let mut other = host.settings.catalog[0].clone();
    other.model.model = "standard-only".into();
    other.speeds = vec![Speed::Standard];
    host.settings.catalog.push(other.clone());
    let lead = host
        .store
        .roles()?
        .into_iter()
        .find(|r| r.definition.name == "Lead")
        .unwrap();
    let mut definition = lead.definition.clone();
    definition.model = Some(host.settings.catalog[0].model.clone());
    definition.effort = Some("high".into());
    let lead =
        host.store
            .update_role(lead.reference, definition.clone(), &host.settings.catalog)?;
    let team = host.store.create_role_team(
        "Fast override",
        &[RoleBinding {
            model_unset: false,
            role: lead.reference,
            model: None,
            effort: None,
            speed: Some(Speed::Fast),
            required: false,
        }],
        None,
        &host.settings.catalog,
    )?;
    host.store.set_default_team(team.reference.id)?;
    let workspace = tempfile::tempdir()?;
    let task = host
        .store
        .create_task("pin original model and speed", workspace.path())?;
    let pinned = host.store.task_execution_snapshot(task.id)?;
    definition.model = Some(other.model);
    assert!(host
        .store
        .update_role(lead.reference, definition, &host.settings.catalog)
        .is_err());
    assert_eq!(
        host.store
            .roles()?
            .into_iter()
            .find(|r| r.reference.id == lead.reference.id)
            .unwrap(),
        lead
    );
    assert_eq!(host.store.execution_snapshot(team.reference)?, team);
    assert_eq!(host.store.task_execution_snapshot(task.id)?, pinned);
    Ok(())
}

#[test]
fn claude_credit_permission_can_be_revoked_when_the_cli_is_unavailable() -> Result<()> {
    let (p, mut host) = fixture()?;
    let client = p.fixture(FixtureProvider::Claude)?;
    fs::write(
        client.executable.parent().unwrap().join("mode"),
        "fast-enabled",
    )?;
    host.dispatch(Request::Connect {
        client: Client::new(Provider::Claude, client.executable.clone()),
        workspace: None,
        max_percent: 80.0,
        limits: BTreeMap::new(),
    })?;
    let account = host
        .settings
        .runtime
        .clients
        .iter()
        .find(|c| c.provider == Provider::Claude)
        .unwrap()
        .account
        .clone()
        .unwrap();
    host.dispatch(Request::SetAccountCredits {
        provider: Provider::Claude,
        account: account.clone(),
        allowed: true,
    })?;
    fs::remove_file(&client.executable)?;
    host.dispatch(Request::SetAccountCredits {
        provider: Provider::Claude,
        account: account.clone(),
        allowed: false,
    })?;
    assert!(!host
        .settings
        .runtime
        .policy
        .allows_credits(Provider::Claude, &account));
    let capability = host
        .settings
        .catalog
        .iter()
        .find(|m| m.model.provider == "anthropic")
        .unwrap();
    assert!(capability.validate_speed(Speed::Fast).is_err());
    assert_eq!(
        capability.unavailable_speeds[0].reason,
        SpeedUnavailableReason::CreditsNotAllowed
    );
    assert!(host
        .dispatch(Request::SetAccountCredits {
            provider: Provider::Claude,
            account: account.clone(),
            allowed: true
        })
        .is_err());
    assert!(!host
        .settings
        .runtime
        .policy
        .allows_credits(Provider::Claude, &account));
    host.dispatch(Request::Shutdown {})?;
    drop(host);
    let mut reopened = AppHost::open(p.root.path())?;
    assert!(!reopened
        .settings
        .runtime
        .policy
        .allows_credits(Provider::Claude, &account));
    reopened.dispatch(Request::Shutdown {})?;
    Ok(())
}

#[test]
fn claude_credit_opt_in_only_opens_fast_with_verified_account_metadata() -> Result<()> {
    let (p, mut host) = fixture()?;
    let client = p.fixture(FixtureProvider::Claude)?;
    let directory = client.executable.parent().unwrap();
    fs::write(directory.join("mode"), "fast-enabled")?;
    host.dispatch(Request::Connect {
        client: Client::new(Provider::Claude, client.executable.clone()),
        workspace: None,
        max_percent: 80.0,
        limits: BTreeMap::new(),
    })?;
    let account = host
        .settings
        .runtime
        .clients
        .iter()
        .find(|c| c.provider == Provider::Claude)
        .unwrap()
        .account
        .clone()
        .unwrap();
    assert!(!host
        .settings
        .runtime
        .policy
        .allows_credits(Provider::Claude, &account));
    let capability = host
        .settings
        .catalog
        .iter()
        .find(|c| c.model.provider == "anthropic")
        .unwrap();
    assert!(!capability.speeds.contains(&Speed::Fast));
    assert_eq!(
        capability.unavailable_speeds[0].reason,
        SpeedUnavailableReason::CreditsNotAllowed
    );
    let model = capability.model.clone();
    let lead = host
        .store
        .roles()?
        .into_iter()
        .find(|r| r.definition.name == "Lead")
        .unwrap();
    let definition = RoleDefinition {
        model: Some(model),
        effort: Some("high".into()),
        speed: Speed::Fast,
        ..lead.definition.clone()
    };
    assert!(host
        .dispatch(Request::UpdateRole {
            expected: lead.reference,
            definition: definition.clone()
        })
        .is_err());
    host.dispatch(Request::SetAccountCredits {
        provider: Provider::Claude,
        account: account.clone(),
        allowed: true,
    })?;
    assert!(host
        .settings
        .catalog
        .iter()
        .find(|c| c.model.provider == "anthropic")
        .unwrap()
        .speeds
        .contains(&Speed::Fast));
    // The saved crew still uses a Standard-only Codex model. A role update
    // cannot save an unsupported inherited speed into that crew.
    assert!(host
        .dispatch(Request::UpdateRole {
            expected: lead.reference,
            definition: definition.clone(),
        })
        .is_err());
    let team = host.store.default_team()?;
    host.dispatch(Request::SetRoleSpeed {
        expected: team.reference,
        role: lead.reference.id,
        speed: Some(Speed::Standard),
    })?;
    let role: RoleRevision = serde_json::from_value(host.dispatch(Request::UpdateRole {
        expected: lead.reference,
        definition: definition.clone(),
    })?)?;
    // Known disabled and unknown states both remain closed even with permission.
    for mode in ["fast-disabled", "fast-unknown"] {
        fs::write(directory.join("mode"), mode)?;
        host.dispatch(Request::SetAccountCredits {
            provider: Provider::Claude,
            account: account.clone(),
            allowed: true,
        })?;
        let capability = host
            .settings
            .catalog
            .iter()
            .find(|c| c.model.provider == "anthropic")
            .unwrap();
        assert!(capability.validate_speed(Speed::Fast).is_err());
        assert!(host
            .dispatch(Request::CreateRole {
                definition: RoleDefinition {
                    conversation: None,
                    name: "Fast worker".into(),
                    ..definition.clone()
                }
            })
            .is_err());
    }
    host.dispatch(Request::SetAccountCredits {
        provider: Provider::Claude,
        account: account.clone(),
        allowed: false,
    })?;
    assert!(!host
        .settings
        .runtime
        .policy
        .allows_credits(Provider::Claude, &account));
    // Permission changes do not rewrite the role's requested speed.
    assert_eq!(
        host.store
            .roles()?
            .into_iter()
            .find(|r| r.reference == role.reference)
            .unwrap()
            .definition
            .speed,
        Speed::Fast
    );
    assert!(!directory.join("session-launches").exists());
    Ok(())
}

#[test]
fn reconnect_preserves_limits_roles_and_saved_connection() -> Result<()> {
    let (p, mut host) = fixture()?;
    let original = host.settings.runtime.clients[0].clone();
    let windows = host.settings.runtime.policy.models[0]
        .limits
        .iter()
        .map(|limit| (limit.window.clone(), 74.0))
        .collect();
    host.set_limits(Provider::Codex, None, &windows)?;
    let policy = serde_json::to_value(&host.settings.runtime.policy)?;
    let team = serde_json::to_value(host.store.default_team()?)?;
    let replacement = original.executable.with_file_name("another-peer");
    fs::copy(&original.executable, &replacement)?;
    host.switch_cli(Client::new(Provider::Codex, replacement.clone()))?;
    assert_eq!(host.settings.runtime.clients[0].executable, replacement);
    host.dispatch(Request::VerifyCliConnection {
        account: None,
        provider: Provider::Codex,
    })?;
    assert_eq!(serde_json::to_value(&host.settings.runtime.policy)?, policy);
    assert_eq!(serde_json::to_value(host.store.default_team()?)?, team);
    host.dispatch(Request::Shutdown {})?;
    drop(host);
    let reopened = AppHost::open(p.root.path())?;
    assert_eq!(reopened.settings.runtime.clients[0].executable, replacement);
    assert_eq!(
        serde_json::to_value(&reopened.settings.runtime.policy)?,
        policy
    );
    Ok(())
}

#[test]
fn cli_switch_failure_does_not_replace_connection_or_spending_policy() -> Result<()> {
    let (p, mut host) = fixture()?;
    let original = host.settings.runtime.clients[0].clone();
    let before = fs::read(p.root.path().join("settings.json"))?;
    fs::write(original.executable.parent().unwrap().join("mode"), "apikey")?;
    assert!(host.switch_cli(original.clone()).is_err());
    assert_eq!(fs::read(p.root.path().join("settings.json"))?, before);
    assert_eq!(
        host.settings.runtime.clients[0].executable,
        original.executable
    );
    Ok(())
}

#[test]
fn cli_switch_cannot_replace_a_running_runtime() -> Result<()> {
    let (_p, mut host) = fixture()?;
    let original = host.settings.runtime.clients[0].clone();
    run(&mut host)?;
    assert!(host.runtime.has_active_work());
    let error = host.switch_cli(original.clone()).unwrap_err().to_string();
    assert!(error.contains("running tasks"), "{error}");
    assert_eq!(
        host.settings.runtime.clients[0].executable,
        original.executable
    );
    host.dispatch(Request::Shutdown {})?;
    Ok(())
}

fn init_creation_project(p: &Project) -> Result<()> {
    fs::write(p.workspace.join("tracked.txt"), "base\n")?;
    for args in [
        vec!["init", "-q", "-b", "main"],
        vec!["add", "tracked.txt"],
        vec![
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.test",
            "commit",
            "-qm",
            "base",
        ],
        vec!["checkout", "-qb", "feature"],
    ] {
        let out = std::process::Command::new("/usr/bin/git")
            .current_dir(&p.workspace)
            .args(args)
            .output()?;
        ensure!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    fs::write(p.workspace.join("tracked.txt"), "dirty\n")?;
    Ok(())
}
fn begin_creation(host: &mut AppHost, project: &Path, base: Option<&str>) -> Result<String> {
    let mut request = json!({"op": "create_task", "project": project, "team": host.store.default_team()?.reference, "request": "Inspect independently"});
    if let Some(base) = base {
        request["base"] = json!(base);
    }
    let response = host.dispatch(serde_json::from_value(request)?)?;
    assert_eq!(response["state"], "preparing");
    assert_eq!(response["progress"]["phase"], "preparing");
    Ok(response["operation_id"].as_str().unwrap().to_owned())
}
fn finish_creation(host: &mut AppHost, id: &str) -> Result<Value> {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let value = host.dispatch(Request::PollTaskCreation {
            operation_id: id.into(),
        })?;
        if ["ready", "cancelled", "failed"].contains(&value["state"].as_str().unwrap_or("")) {
            return Ok(value);
        }
        ensure!(
            Instant::now() < deadline,
            "creation did not finish: {value}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn automatic_creation_uses_default_or_chosen_branch_and_reopening_reuses_workspace() -> Result<()> {
    let (p, mut host) = fixture()?;
    p.mode(FixtureProvider::Codex, "quota-high")?;
    init_creation_project(&p)?;
    let project = p.workspace.canonicalize()?;
    let key = project.to_str().unwrap();
    host.dispatch(Request::RenameProject {
        project: project.clone(),
        name: Some("Git project".into()),
    })?;
    // Filling the existing recent menu must not evict another project's preferences.
    host.settings.projects = (0..20)
        .map(|n| p.root.path().join(format!("old-{n}")))
        .collect();
    let oldest = host.settings.projects[19].clone();
    host.dispatch(Request::RenameProject {
        project: oldest.clone(),
        name: Some("Old project".into()),
    })?;
    host.settings
        .project_modes
        .insert(p.workspace.clone(), WorkspaceMode::Current);
    for (base, expected) in [(None, "main"), (Some("feature"), "feature")] {
        host.dispatch(Request::SetProjectHidden {
            project: project.clone(),
            hidden: true,
        })?;
        let id = begin_creation(&mut host, &p.workspace, base)?;
        assert_eq!(host.home(None)?["project_preferences"][key]["hidden"], true);
        let done = finish_creation(&mut host, &id)?;
        assert_eq!(done["state"], "ready", "{done}");
        assert_eq!(
            done["result"]["home"]["project_preferences"][key],
            json!({"display_name": "Git project", "hidden": false})
        );
        assert!(!host.settings.projects.contains(&oldest));
        assert_eq!(
            host.home(None)?["project_preferences"][oldest.to_str().unwrap()]["display_name"],
            "Old project"
        );
        assert_eq!(done["result"]["git_start"]["base_branch"], expected);
        assert_eq!(done["result"]["git_start"]["uncommitted"], 1);
        let task_id = done["result"]["task_id"].as_i64().unwrap();
        let task = host.store.task(task_id)?;
        assert_ne!(task.workspace, p.workspace);
        assert_eq!(
            fs::read_to_string(task.workspace.join("tracked.txt"))?,
            "base\n"
        );
        let stopped = wait(&host, |s| !s.running && s.limit_question.is_some())?;
        apply(
            &mut host,
            Action::AnswerLimit {
                session: stopped.session,
                revision: stopped.revision,
                workflow_revision: stopped.workflow_revision,
                choice: LimitChoice::Stop,
            },
        )?;
        assert_eq!(finish_creation(&mut host, &id)?, done);
        host.dispatch(Request::Detach {})?;
        host.dispatch(Request::OpenTask { task_id })?;
        assert_eq!(host.store.task(task_id)?.workspace, task.workspace);
        assert!(!snapshot(&host)?.running);
    }
    assert_eq!(
        fs::read_to_string(p.workspace.join("tracked.txt"))?,
        "dirty\n"
    );
    Ok(())
}

#[test]
fn automatic_creation_cancel_and_current_folder_fallback_are_scoped_to_one_request() -> Result<()> {
    let (p, mut host) = fixture()?;
    p.mode(FixtureProvider::Codex, "quota-high")?;
    init_creation_project(&p)?;
    let project = p.workspace.canonicalize()?;
    let key = project.to_str().unwrap();
    host.dispatch(Request::SetProjectHidden {
        project: project.clone(),
        hidden: true,
    })?;
    let invalid = begin_creation(&mut host, &project, Some("refs/heads/missing"))?;
    assert_eq!(finish_creation(&mut host, &invalid)?["state"], "failed");
    assert_eq!(host.home(None)?["project_preferences"][key]["hidden"], true);
    let original_view = host.view.as_ref().map(|v| v.0);
    let id = begin_creation(&mut host, &p.workspace, None)?;
    host.dispatch(Request::CancelTaskCreation {
        operation_id: id.clone(),
    })?;
    let cancelled = finish_creation(&mut host, &id)?;
    assert_eq!(cancelled["state"], "cancelled", "{cancelled}");
    assert_eq!(host.home(None)?["project_preferences"][key]["hidden"], true);
    assert_eq!(host.view.as_ref().map(|v| v.0), original_view);
    assert!(!host.runtime.has_active_work());
    assert!(host
        .dispatch(Request::ContinueWithoutWorktree { operation_id: id })
        .is_err());

    let id = begin_creation(&mut host, &p.workspace, None)?;
    // Also cover a stop arriving after preparation finished but before the host
    // accepts it: it must never run that prepared worktree.
    let deadline = Instant::now() + Duration::from_secs(10);
    while !host.creation.as_ref().unwrap().finished() {
        ensure!(Instant::now() < deadline, "worker did not finish");
        std::thread::sleep(Duration::from_millis(10));
    }
    host.dispatch(Request::ContinueWithoutWorktree {
        operation_id: id.clone(),
    })?;
    let fallback = finish_creation(&mut host, &id)?;
    assert_eq!(fallback["state"], "ready", "{fallback}");
    assert!(fallback["result"]["home"]["project_preferences"][key].is_null());
    assert_eq!(fallback["result"]["without_worktree"], true);
    assert_eq!(fallback["result"]["source_uncommitted"], 1);
    let fallback_id = fallback["result"]["task_id"].as_i64().unwrap();
    assert_eq!(
        host.store.task(fallback_id)?.workspace,
        p.workspace.canonicalize()?
    );
    assert!(host.store.git_workspace(fallback_id)?.is_none());
    wait(&host, |s| !s.running)?;
    let id = begin_creation(&mut host, &p.workspace, None)?;
    let next = finish_creation(&mut host, &id)?;
    assert_eq!(next["state"], "ready", "{next}");
    assert!(host
        .store
        .git_workspace(next["result"]["task_id"].as_i64().unwrap())?
        .is_some());
    wait(&host, |s| !s.running)?;
    host.dispatch(Request::OpenTask {
        task_id: fallback_id,
    })?;
    assert_eq!(
        host.store.task(fallback_id)?.workspace,
        p.workspace.canonicalize()?
    );
    assert!(!snapshot(&host)?.running);
    assert_eq!(
        fs::read_to_string(p.workspace.join("tracked.txt"))?,
        "dirty\n"
    );
    Ok(())
}

#[test]
fn automatic_creation_plain_folder_and_legacy_current_git_requests_follow_project_kind(
) -> Result<()> {
    let (p, mut host) = fixture()?;
    p.mode(FixtureProvider::Codex, "quota-high")?;
    let project = p.workspace.canonicalize()?;
    host.dispatch(Request::SetProjectHidden {
        project: project.clone(),
        hidden: true,
    })?;
    let id = begin_creation(&mut host, &p.workspace, None)?;
    let done = finish_creation(&mut host, &id)?;
    assert_eq!(done["state"], "ready", "{done}");
    assert!(done["result"]["home"]["project_preferences"][project.to_str().unwrap()].is_null());
    assert!(done["result"]["git_start"].is_null());
    assert_eq!(
        host.store
            .task(done["result"]["task_id"].as_i64().unwrap())?
            .workspace,
        p.workspace.canonicalize()?
    );
    wait(&host, |s| !s.running)?;
    init_creation_project(&p)?;
    let response = host.dispatch(Request::CreateTask {
        project: Some(p.workspace.clone()),
        mode: WorkspaceMode::Current,
        base: "".into(),
        team: host.store.default_team()?.reference,
        request: "legacy new request".into(),
    })?;
    assert!(host
        .store
        .git_workspace(response["task_id"].as_i64().unwrap())?
        .is_some());
    wait(&host, |s| !s.running)?;
    Ok(())
}

#[test]
fn shutdown_joins_pending_creation_and_keeps_it_out_of_execution() -> Result<()> {
    let (p, mut host) = fixture()?;
    init_creation_project(&p)?;
    let id = begin_creation(&mut host, &p.workspace, None)?;
    let deadline = Instant::now() + Duration::from_secs(10);
    while !host.creation.as_ref().unwrap().finished() {
        ensure!(Instant::now() < deadline, "worker did not finish");
        std::thread::sleep(Duration::from_millis(10));
    }
    let task_id = host
        .creation
        .as_ref()
        .unwrap()
        .control
        .snapshot()
        .task_id
        .unwrap();
    let preview = host.dispatch(Request::ShutdownStatus {})?;
    assert_eq!(preview["creating_task"], true);
    assert_eq!(preview["running_tasks"], 0);
    host.dispatch(Request::Shutdown {})?;
    assert!(host.store.task(task_id).is_err());
    assert!(host
        .store
        .trashed_tasks(None, 100)?
        .iter()
        .any(|row| row.task.id == task_id));
    assert!(!host.runtime.has_active_work());
    assert!(host
        .dispatch(Request::PollTaskCreation { operation_id: id })
        .is_err());
    Ok(())
}

#[test]
fn unconfirmed_creation_termination_blocks_fallback_new_creation_and_shutdown_confirmation(
) -> Result<()> {
    let (p, mut host) = fixture()?;
    init_creation_project(&p)?;
    let id = begin_creation(&mut host, &p.workspace, None)?;
    let deadline = Instant::now() + Duration::from_secs(10);
    while !host.creation.as_ref().unwrap().finished() {
        ensure!(Instant::now() < deadline, "worker did not finish");
        std::thread::sleep(Duration::from_millis(10));
    }
    // Inject a failed termination observation at the trusted worker boundary.
    host.creation
        .as_ref()
        .unwrap()
        .control
        .mark_termination_uncertain();
    let response = host.dispatch(Request::ContinueWithoutWorktree {
        operation_id: id.clone(),
    })?;
    assert_eq!(response["state"], "failed");
    assert_eq!(response["stop_confirmed"], false);
    assert!(!host.runtime.has_active_work());
    assert!(begin_creation(&mut host, &p.workspace, None).is_err());
    assert!(host.dispatch(Request::Shutdown {}).is_err());
    assert_eq!(
        fs::read_to_string(p.workspace.join("tracked.txt"))?,
        "dirty\n"
    );
    Ok(())
}

#[test]
fn pending_creation_cannot_be_prepared_or_trashed_through_saved_task_routes() -> Result<()> {
    let (p, mut host) = fixture()?;
    for git in [false, true] {
        if git {
            init_creation_project(&p)?;
        }
        let id = begin_creation(&mut host, &p.workspace, None)?;
        let deadline = Instant::now() + Duration::from_secs(10);
        while !host.creation.as_ref().unwrap().finished() {
            ensure!(Instant::now() < deadline, "worker did not finish");
            std::thread::sleep(Duration::from_millis(10));
        }
        let task_id = host
            .creation
            .as_ref()
            .unwrap()
            .control
            .snapshot()
            .task_id
            .unwrap();
        // The home list can see this saved task before the creation result is accepted.
        assert!(host.store.task(task_id).is_ok());
        assert!(
            host.dispatch(Request::PrepareTask { task_id }).is_err(),
            "pending creation was prepared through the saved-task route"
        );
        assert!(host.dispatch(Request::OpenTask { task_id }).is_err());
        assert!(host.dispatch(Request::TrashTask { task_id }).is_err());
        assert!(host.store.workflow(task_id)?.is_none());
        // Existing tasks remain available while a different task is being created.
        host.dispatch(Request::OpenTask { task_id: p.task.id })?;
        host.dispatch(Request::CancelTaskCreation {
            operation_id: id.clone(),
        })?;
        assert_eq!(finish_creation(&mut host, &id)?["state"], "cancelled");
        assert!(!host.runtime.has_active_work());
    }
    Ok(())
}

#[test]
fn shutdown_with_unaccepted_creation_retries_runtime_failure_before_trashing() -> Result<()> {
    for shared_folder in [false, true] {
        let (p, mut host) = fixture()?;
        command(&p, &host, "print('check')")?;
        run(&mut host)?;
        wait(&host, |s| s.pending.is_some())?;
        let project = if shared_folder {
            p.workspace.clone()
        } else {
            let path = p.root.path().join("other-project");
            fs::create_dir(&path)?;
            path
        };
        let _id = begin_creation(&mut host, &project, None)?;
        let deadline = Instant::now() + Duration::from_secs(10);
        while !host.creation.as_ref().unwrap().finished() {
            ensure!(Instant::now() < deadline, "worker did not finish");
            std::thread::sleep(Duration::from_millis(10));
        }
        let task_id = host
            .creation
            .as_ref()
            .unwrap()
            .control
            .snapshot()
            .task_id
            .unwrap();
        let db = rusqlite::Connection::open(&p.db)?;
        db.execute_batch("CREATE TRIGGER reject_cancel BEFORE INSERT ON events WHEN NEW.kind='user_cancelled' BEGIN SELECT RAISE(FAIL,'injected'); END;")?;
        assert!(host.dispatch(Request::Shutdown {}).is_err());
        assert!(AppHost::open(p.root.path()).is_err());
        assert!(!snapshot(&host)?.running);
        assert!(host.runtime.has_active_work());
        // Cleanup waits for runtime cancellation to be durably confirmed.
        assert!(host.store.task(task_id).is_ok());
        db.execute_batch("DROP TRIGGER reject_cancel;")?;
        host.dispatch(Request::Shutdown {})?;
        assert!(!host.runtime.has_active_work());
        assert!(host
            .store
            .trashed_tasks(None, 100)?
            .iter()
            .any(|row| row.task.id == task_id));
        host.dispatch(Request::Shutdown {})?;
    }
    Ok(())
}

#[test]
fn creation_commit_failure_releases_the_unpublished_task_reservation() -> Result<()> {
    for git in [false, true] {
        let (p, mut host) = fixture()?;
        if git {
            init_creation_project(&p)?;
        }
        let db = rusqlite::Connection::open(&p.db)?;
        db.execute_batch("CREATE TABLE rejected_creation(task_id INTEGER REFERENCES tasks(id) DEFERRABLE INITIALLY DEFERRED); CREATE TRIGGER reject_creation_commit AFTER INSERT ON tasks BEGIN INSERT INTO rejected_creation VALUES(-1); END;")?;
        let id = begin_creation(&mut host, &p.workspace, None)?;
        let result = finish_creation(&mut host, &id)?;
        assert_eq!(result["state"], "failed");
        assert!(result["retained_task_id"].is_null(), "{result}");
        assert!(host
            .creation
            .as_ref()
            .unwrap()
            .control
            .snapshot()
            .task_id
            .is_none());
        host.dispatch(Request::Shutdown {})?;
    }
    Ok(())
}

fn connection_result(host: &mut AppHost) -> Result<Value> {
    let until = Instant::now() + Duration::from_secs(15);
    loop {
        let home = host.dispatch(Request::ConnectionStatus {})?;
        if matches!(
            home["connection"]["stage"].as_str(),
            Some("connected" | "failed" | "cancelled")
        ) {
            return Ok(home);
        }
        ensure!(Instant::now() < until, "connection did not settle: {home}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn runtime_check_connection_result(cancel: bool) -> Result<Value> {
    let (p, mut host) = fixture()?;
    let client = host.settings.runtime.clients[0].clone();
    let root = client.executable.parent().unwrap();
    let saved = fs::read(p.root.path().join("settings.json"))?;
    fs::write(root.join("mode"), "pause-runtime-check")?;
    host.dispatch(Request::BeginConnection {
        account: None,
        provider: Provider::Codex,
        executable: None,
        workspace: None,
        max_percent: 50.,
        limits: BTreeMap::new(),
    })?;
    let until = Instant::now() + Duration::from_secs(10);
    while !root.join("runtime-ready").exists() {
        ensure!(Instant::now() < until, "runtime check did not start");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        host.dispatch(Request::ConnectionStatus {})?["connection"]["stage"],
        "checking_login"
    );
    if cancel {
        host.dispatch(Request::CancelConnection {})?;
    }
    // Closing the peer after cancellation must not turn it into a runtime failure.
    fs::write(root.join("runtime-release"), "")?;
    let done = connection_result(&mut host)?;
    assert_eq!(fs::read(p.root.path().join("settings.json"))?, saved);
    assert!(!host.connection.busy());
    assert!(!root.join("turn-requests").exists());
    Ok(done)
}

#[test]
fn cancelled_connection_suppresses_runtime_errors_but_failure_keeps_its_reason() -> Result<()> {
    let cancelled = runtime_check_connection_result(true)?;
    assert_eq!(cancelled["connection"]["stage"], "cancelled");
    assert!(cancelled["connection"]["error"].is_null());
    assert!(cancelled["connection"]["failed_stage"].is_null());
    assert_eq!(
        cancelled["connection"]["stages"],
        json!(["finding_executable", "checking_login", "cancelled"])
    );
    let failed = runtime_check_connection_result(false)?;
    assert_eq!(failed["connection"]["stage"], "failed");
    assert_eq!(failed["connection"]["failed_stage"], "checking_login");
    assert!(failed["connection"]["error"]
        .as_str()
        .unwrap()
        .contains("code-mode host handshake and runtime identity"));
    Ok(())
}

#[test]
fn shutdown_stops_running_work_before_waiting_for_connection_metadata() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let (p, mut host) = fixture()?;
    let stalled = p.root.path().join("stalled-cli");
    let release = p.root.path().join("release-metadata");
    fs::write(
        &stalled,
        format!(
            "#!/bin/sh\nwhile [ ! -f '{}' ]; do /bin/sleep .05; done\n",
            release.display()
        ),
    )?;
    fs::set_permissions(&stalled, fs::Permissions::from_mode(0o700))?;
    command(&p, &host, "import time; open('started','w').close(); time.sleep(1); open('late-write','w').close(); time.sleep(30)")?;
    host.dispatch(Request::BeginConnection {
        account: None,
        provider: Provider::Codex,
        executable: Some(stalled),
        workspace: None,
        max_percent: 90.,
        limits: BTreeMap::new(),
    })?;
    run(&mut host)?;
    let pending = wait(&host, |snapshot| snapshot.pending.is_some())?;
    respond(&mut host, &pending)?;
    let until = Instant::now() + Duration::from_secs(10);
    while !p.workspace.join("started").exists() {
        ensure!(Instant::now() < until, "writer did not start");
        std::thread::sleep(Duration::from_millis(10));
    }
    let unblock = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(3));
        fs::write(release, "")
    });
    let shutdown = host.dispatch(Request::Shutdown {});
    unblock.join().unwrap()?;
    shutdown?;
    assert!(!host.runtime.has_active_work());
    assert!(!p.workspace.join("late-write").exists());
    Ok(())
}

#[test]
fn connection_progress_arrives_before_metadata_finishes_and_preserves_policy() -> Result<()> {
    let (p, mut host) = fixture()?;
    let client = host.settings.runtime.clients[0].clone();
    let root = client.executable.parent().unwrap();
    let saved = fs::read(p.root.path().join("settings.json"))?;
    fs::write(root.join("mode"), "pause-model-list")?;
    let begin = host.dispatch(Request::BeginConnection {
        account: None,
        provider: Provider::Codex,
        executable: None,
        workspace: None,
        max_percent: 50.,
        limits: BTreeMap::new(),
    })?;
    assert_eq!(begin["connection"]["stages"][0], "finding_executable");
    let until = Instant::now() + Duration::from_secs(10);
    while !root.join("models-ready").exists() {
        ensure!(Instant::now() < until, "model metadata did not start");
        std::thread::sleep(Duration::from_millis(10));
    }
    let during = host.dispatch(Request::ConnectionStatus {})?;
    assert_eq!(during["connection"]["stage"], "loading_models");
    assert_eq!(
        during["connection"]["stages"],
        json!(["finding_executable", "checking_login", "loading_models"])
    );
    assert_eq!(fs::read(p.root.path().join("settings.json"))?, saved);
    fs::write(root.join("models-release"), "")?;
    let done = connection_result(&mut host)?;
    assert_eq!(done["connection"]["stage"], "connected");
    assert_eq!(done["connection"]["cli_version"], "0.159.2");
    assert_eq!(
        done["connection"]["compatibility"]["status"],
        "tested_version"
    );
    assert_eq!(fs::read(p.root.path().join("settings.json"))?, saved);
    assert_eq!(
        done["connections"][0]["inheritance"],
        done["connection"]["inheritance"]
    );
    assert!(!root.join("turn-requests").exists());
    Ok(())
}

#[test]
fn connection_evidence_is_saved_per_account_and_home_does_not_probe_cli() -> Result<()> {
    let (p, mut host) = fixture()?;
    let initial = host.home(None)?;
    assert_eq!(initial["clients"][0]["cli_version"], "0.159.2");
    assert_eq!(
        initial["clients"][0]["compatibility"]["status"],
        "tested_version"
    );
    for (fixture_provider, provider) in [
        (FixtureProvider::Claude, Provider::Claude),
        (FixtureProvider::Gemini, Provider::Gemini),
    ] {
        let client = p.fixture(fixture_provider)?;
        let connected = host.connect(
            Client::new(provider, client.executable),
            Some(&p.workspace),
            90.,
            &BTreeMap::new(),
        )?;
        let saved = connected["home"]["clients"]
            .as_array()
            .unwrap()
            .last()
            .unwrap();
        assert_eq!(saved["cli_version"], connected["cli_version"]);
        assert_eq!(saved["compatibility"], connected["compatibility"]);
    }
    let before = host.home(None)?;
    let other_accounts: Vec<_> = before["clients"].as_array().unwrap()[1..].to_vec();
    p.mode(FixtureProvider::Codex, "version-0.153.4")?;
    host.dispatch(Request::BeginConnection {
        account: host.settings.runtime.clients[0].account.clone(),
        provider: Provider::Codex,
        executable: None,
        workspace: None,
        max_percent: 90.,
        limits: BTreeMap::new(),
    })?;
    let connected = connection_result(&mut host)?;
    let clients = connected["clients"].as_array().unwrap();
    // Rechecking a connection preserves registration/default-account order.
    assert_eq!(clients[1..], other_accounts);
    assert_eq!(clients[0]["cli_version"], "0.153.4");
    assert_eq!(
        clients[0]["compatibility"],
        connected["connection"]["compatibility"]
    );
    assert_eq!(
        clients[0]["compatibility"]["status"],
        "capabilities_verified"
    );
    host.dispatch(Request::Shutdown {})?;
    drop(host);

    // Any attempted CLI launch leaves evidence, including at startup or on Home.
    let marker = p.root.path().join("unexpected-cli-probe");
    for client in clients {
        fs::write(
            client["executable"].as_str().unwrap(),
            format!("#!/bin/sh\n/usr/bin/touch '{}'\nexit 1\n", marker.display()),
        )?;
    }
    let mut reopened = AppHost::open(p.root.path())?;
    for _ in 0..2 {
        let home = reopened.dispatch(Request::Home { before: None })?;
        assert!(home["connection"].is_null());
        assert_eq!(home["clients"], connected["clients"]);
    }
    assert!(!marker.exists());
    Ok(())
}

#[test]
fn old_account_settings_have_no_connection_evidence() -> Result<()> {
    let (p, mut host) = fixture()?;
    host.dispatch(Request::Shutdown {})?;
    drop(host);
    let path = p.root.path().join("settings.json");
    let mut saved: Value = serde_json::from_slice(&fs::read(&path)?)?;
    let client = saved["runtime"]["clients"][0].as_object_mut().unwrap();
    client.remove("cli_version");
    client.remove("compatibility");
    let legacy = serde_json::to_vec(&saved)?;
    fs::write(&path, &legacy)?;
    let mut reopened = AppHost::open(p.root.path())?;
    let home = reopened.dispatch(Request::Home { before: None })?;
    assert!(reopened.settings.runtime.clients[0].cli_version.is_none());
    assert!(reopened.settings.runtime.clients[0].compatibility.is_none());
    assert!(home["clients"][0].get("cli_version").is_none());
    assert!(home["clients"][0].get("compatibility").is_none());
    assert_eq!(fs::read(&path)?, legacy);
    Ok(())
}

#[test]
fn failed_connection_keeps_existing_clients_tasks_and_limits() -> Result<()> {
    let (p, mut host) = fixture()?;
    let saved = fs::read(p.root.path().join("settings.json"))?;
    let task = host.store.task(p.task.id)?;
    host.dispatch(Request::BeginConnection {
        account: None,
        provider: Provider::Codex,
        executable: Some(p.root.path().join("missing")),
        workspace: None,
        max_percent: 50.,
        limits: BTreeMap::new(),
    })?;
    let failed = connection_result(&mut host)?;
    assert_eq!(failed["connection"]["stage"], "failed");
    assert_eq!(failed["connection"]["failed_stage"], "finding_executable");
    assert!(failed["connection"]["error"]
        .as_str()
        .unwrap()
        .contains("missing or not executable"));
    assert_eq!(fs::read(p.root.path().join("settings.json"))?, saved);
    assert_eq!(host.store.task(p.task.id)?.workspace, task.workspace);
    let client = host.settings.runtime.clients[0].clone();
    fs::write(client.executable.parent().unwrap().join("mode"), "apikey")?;
    host.dispatch(Request::BeginConnection {
        account: None,
        provider: Provider::Codex,
        executable: None,
        workspace: None,
        max_percent: 50.,
        limits: BTreeMap::new(),
    })?;
    let failed = connection_result(&mut host)?;
    assert_eq!(failed["connection"]["failed_stage"], "checking_login");
    assert_eq!(fs::read(p.root.path().join("settings.json"))?, saved);
    Ok(())
}

#[test]
fn legacy_cli_settings_migrate_without_deleting_active_executable_or_task() -> Result<()> {
    let (p, mut host) = fixture()?;
    let original = host.settings.runtime.clients[0].clone();
    let installed = p.root.path().join("cli/old/release/codex");
    fs::create_dir_all(installed.parent().unwrap())?;
    fs::copy(&original.executable, &installed)?;
    let settings_path = p.root.path().join("settings.json");
    let mut saved: Value = serde_json::from_slice(&fs::read(&settings_path)?)?;
    saved["runtime"]["clients"][0]["executable"] = json!(installed);
    saved["previous_clients"] = json!([original]);
    saved["runtime"]["policy"]
        .as_object_mut()
        .unwrap()
        .remove("account_credits");
    fs::write(&settings_path, serde_json::to_vec(&saved)?)?;
    fs::write(p.root.path().join("cli/releases.json"), "[]")?;
    host.dispatch(Request::Shutdown {})?;
    drop(host);
    let reopened = AppHost::open(p.root.path())?;
    assert_eq!(reopened.settings.runtime.clients[0].executable, installed);
    assert!(installed.is_file());
    assert_eq!(
        reopened.store.task(p.task.id)?.workspace,
        p.workspace.canonicalize()?
    );
    let migrated: Value = serde_json::from_slice(&fs::read(settings_path)?)?;
    assert!(migrated.get("previous_clients").is_none());
    assert!(!reopened.settings.runtime.policy.allows_credits(
        Provider::Codex,
        reopened.settings.runtime.clients[0]
            .account
            .as_deref()
            .unwrap()
    ));
    assert!(!reopened.settings.runtime.policy.allows_credits(
        Provider::Gemini,
        reopened.settings.runtime.clients[0]
            .account
            .as_deref()
            .unwrap()
    ));
    assert!(!p.root.path().join("cli/releases.json").exists());
    for op in [
        "cli_updates",
        "prepare_cli_login",
        "check_cli_updates",
        "install_cli_update",
        "apply_cli_update",
        "rollback_cli_update",
        "cancel_cli_update",
        "discard_cli_update",
    ] {
        assert!(serde_json::from_value::<Request>(json!({
            "op":op, "provider":"codex", "version":"0.159.2", "force":true
        }))
        .is_err());
    }
    Ok(())
}

#[test]
fn legacy_cleanup_cannot_block_saved_connections_or_traverse_a_relocated_cache() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    for relocated in [false, true] {
        let (p, mut host) = fixture()?;
        let client = host.settings.runtime.clients[0].clone();
        let task = serde_json::to_value(host.store.task(p.task.id)?)?;
        host.dispatch(Request::Shutdown {})?;
        drop(host);
        let external = tempfile::tempdir()?;
        let root = p.root.path().join("cli");
        if relocated {
            std::os::unix::fs::symlink(external.path(), &root)?;
        } else {
            fs::create_dir(&root)?;
        }
        let unused = root.join("codex-unused");
        fs::create_dir(&unused)?;
        fs::write(
            unused.join(".sitta-cli-owned"),
            b"Sitta CLI installation v1\n",
        )?;
        fs::write(unused.join("codex"), b"retired distribution")?;
        fs::write(root.join("releases.json"), b"[]")?;
        let settings_path = p.root.path().join("settings.json");
        let mut saved: Value = serde_json::from_slice(&fs::read(&settings_path)?)?;
        saved["previous_clients"] = json!([client]);
        fs::write(&settings_path, serde_json::to_vec(&saved)?)?;
        if !relocated {
            fs::set_permissions(&unused, fs::Permissions::from_mode(0o500))?;
        }
        let reopened = AppHost::open(p.root.path());
        // Restore permissions before assertions so fixture cleanup always works.
        fs::set_permissions(&unused, fs::Permissions::from_mode(0o700))?;
        let reopened = reopened?;
        assert_eq!(
            reopened.settings.runtime.clients[0].executable,
            client.executable
        );
        assert_eq!(serde_json::to_value(reopened.store.task(p.task.id)?)?, task);
        assert!(unused.join("codex").is_file());
        assert!(root.join("releases.json").is_file());
        let migrated: Value = serde_json::from_slice(&fs::read(settings_path)?)?;
        assert!(migrated.get("previous_clients").is_none());
    }
    Ok(())
}

#[test]
fn credit_permissions_are_independent_persisted_and_revocable_offline() -> Result<()> {
    let p = Project::new()?;
    let mut host = AppHost::open(p.root.path())?;
    let mut accounts = Vec::new();
    for (provider, fixture_provider) in [
        (Provider::Codex, FixtureProvider::Codex),
        (Provider::Gemini, FixtureProvider::Gemini),
        (Provider::Claude, FixtureProvider::Claude),
    ] {
        let fixture = p.fixture(fixture_provider)?;
        host.connect(
            Client::new(provider, fixture.executable),
            Some(&p.workspace),
            90.,
            &BTreeMap::new(),
        )?;
        let account = host
            .settings
            .runtime
            .clients
            .iter()
            .find(|c| c.provider == provider)
            .unwrap()
            .account
            .clone()
            .unwrap();
        assert!(!host
            .settings
            .runtime
            .policy
            .allows_credits(provider, &account));
        host.dispatch(Request::SetAccountCredits {
            provider,
            account: account.clone(),
            allowed: true,
        })?;
        assert!(host
            .settings
            .runtime
            .policy
            .allows_credits(provider, &account));
        accounts.push((provider, account));
    }
    host.dispatch(Request::Shutdown {})?;
    drop(host);
    let mut host = AppHost::open(p.root.path())?;
    for (provider, account) in accounts {
        assert!(host
            .settings
            .runtime
            .policy
            .allows_credits(provider, &account));
        host.dispatch(Request::SetAccountCredits {
            provider,
            account: account.clone(),
            allowed: false,
        })?;
        assert!(!host
            .settings
            .runtime
            .policy
            .allows_credits(provider, &account));
    }
    Ok(())
}

#[test]
fn codex_credit_revocation_removes_only_unconfirmed_speeds_offline() -> Result<()> {
    let (p, mut host) = fixture()?;
    let db = rusqlite::Connection::open(&p.db)?;
    let account = host.settings.catalog[0].model.account.clone();
    let original: String = db.query_row(
        "SELECT data FROM provider_snapshots WHERE provider='openai' AND account=?1",
        [&account],
        |row| row.get(0),
    )?;
    host.settings.catalog[0].speeds = vec![Speed::Standard, Speed::Fast, Speed::Ultrafast];
    let team = host.store.default_team()?;
    let role = team.config.roles[0].definition.unwrap().id;
    let saved: ExecutionSnapshot =
        serde_json::from_value(host.dispatch(Request::SetRoleSpeed {
            expected: team.reference,
            role,
            speed: Some(Speed::Ultrafast),
        })?)?;
    let roles = serde_json::to_value(host.store.roles()?)?;
    let task = serde_json::to_value(host.store.task(p.task.id)?)?;
    let mut sibling = host.settings.catalog[0].clone();
    sibling.model.account = "other-account".into();
    // No snapshot exists for this sibling. Revoking it by mistake would strip
    // these speeds, so the unchanged entry proves the account boundary.
    host.settings.catalog.push(sibling.clone());
    host.settings.runtime.clients[0].executable = p.root.path().join("offline-codex");
    for (plan, ordinary, available, expected) in [
        (
            Some("enterprise"),
            Some(true),
            vec![Speed::Standard, Speed::Fast, Speed::Ultrafast],
            vec![Speed::Standard, Speed::Fast],
        ),
        (
            Some("edu"),
            Some(true),
            vec![Speed::Standard, Speed::Fast, Speed::Ultrafast],
            vec![Speed::Standard],
        ),
        (
            Some("pro"),
            Some(false),
            vec![Speed::Standard, Speed::Fast, Speed::Ultrafast],
            vec![Speed::Standard],
        ),
        (
            Some("pro"),
            Some(true),
            vec![Speed::Standard, Speed::Fast, Speed::Ultrafast],
            vec![Speed::Standard, Speed::Fast, Speed::Ultrafast],
        ),
        (
            Some("pro"),
            Some(true),
            vec![Speed::Standard],
            vec![Speed::Standard],
        ),
        (
            None,
            Some(true),
            vec![Speed::Standard, Speed::Fast, Speed::Ultrafast],
            vec![Speed::Standard],
        ),
    ] {
        let mut snapshot: Value = serde_json::from_str(&original)?;
        snapshot["plan"] = json!(plan);
        snapshot["ordinary_usage_allowed"] = json!(ordinary);
        db.execute(
            "UPDATE provider_snapshots SET data=?1 WHERE provider='openai' AND account=?2",
            rusqlite::params![serde_json::to_string(&snapshot)?, account],
        )?;
        host.settings
            .runtime
            .policy
            .set_credits(Provider::Codex, &account, true);
        host.settings.catalog[0].speeds = available.clone();
        host.settings.catalog[0].unavailable_speeds.clear();
        host.dispatch(Request::SetAccountCredits {
            provider: Provider::Codex,
            account: account.clone(),
            allowed: false,
        })?;
        assert_eq!(
            host.settings.catalog[0].speeds, expected,
            "{plan:?}/{ordinary:?}"
        );
        for speed in available
            .into_iter()
            .filter(|speed| !expected.contains(speed))
        {
            assert!(
                host.settings.catalog[0]
                    .unavailable_speeds
                    .iter()
                    .any(|s| s.value == speed
                        && s.reason == SpeedUnavailableReason::CreditsNotAllowed)
            );
            assert!(host
                .dispatch(Request::SetRoleSpeed {
                    expected: saved.reference,
                    role,
                    speed: Some(speed)
                })
                .is_err());
        }
        assert_eq!(host.settings.catalog[1], sibling);
        assert_eq!(host.store.default_team()?, saved);
        assert_eq!(serde_json::to_value(host.store.roles()?)?, roles);
        assert_eq!(serde_json::to_value(host.store.task(p.task.id)?)?, task);
    }
    db.execute("DELETE FROM provider_snapshots WHERE provider='openai'", [])?;
    host.settings.catalog[0].speeds = vec![Speed::Standard, Speed::Fast];
    host.dispatch(Request::SetAccountCredits {
        provider: Provider::Codex,
        account: account.clone(),
        allowed: false,
    })?;
    assert_eq!(host.settings.catalog[0].speeds, vec![Speed::Standard]);
    assert_eq!(host.settings.catalog[1], sibling);
    Ok(())
}

#[test]
fn multiple_accounts_preserve_policies_and_reconnect_by_identity() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    for (provider, fixture_provider) in [
        (Provider::Codex, FixtureProvider::Codex),
        (Provider::Claude, FixtureProvider::Claude),
    ] {
        let p = Project::new()?;
        let fixture = p.fixture(fixture_provider)?;
        let root = fixture.executable.parent().unwrap();
        let mut host = AppHost::open(p.root.path())?;
        host.connect(
            Client::new(provider, fixture.executable.clone()),
            Some(&p.workspace),
            73.,
            &BTreeMap::new(),
        )?;
        let first = host.settings.catalog[0].model.clone();
        let policy = serde_json::to_value(&host.settings.runtime.policy.models)?;
        fs::write(root.join("login-account"), "second@example.test")?;
        host.dispatch(Request::BeginAccountLogin {
            provider,
            label: "회사".into(),
            executable: Some(fixture.executable.clone()),
            profile: None,
        })?;
        let done = connection_result(&mut host)?;
        assert_eq!(done["connection"]["stage"], "connected", "{done}");
        assert_eq!(host.settings.runtime.clients.len(), 2);
        assert_eq!(host.settings.catalog.len(), 2);
        let second = host
            .settings
            .runtime
            .clients
            .iter()
            .find(|c| c.profile.is_some())
            .unwrap()
            .clone();
        let profile = second.profile.clone().unwrap();
        assert_eq!(fs::metadata(&profile)?.permissions().mode() & 0o777, 0o700);
        assert_eq!(
            fs::read_to_string(root.join("login-profile"))?,
            profile.to_string_lossy()
        );
        assert_ne!(second.account.as_deref(), Some(first.account.as_str()));
        assert_eq!(
            serde_json::to_value(&host.settings.runtime.policy.models[..1])?,
            policy
        );
        assert!(!root.join("account-turns").exists());
        // One account's ceiling cannot overwrite its sibling's policy.
        let window = host.settings.runtime.policy.models[1].limits[0]
            .window
            .clone();
        host.set_limits(
            provider,
            second.account.as_deref(),
            &BTreeMap::from([(window, 61.)]),
        )?;
        assert_eq!(
            serde_json::to_value(&host.settings.runtime.policy.models[..1])?,
            policy
        );
        let saved = fs::read(p.root.path().join("settings.json"))?;
        fs::write(root.join("login-fails"), "")?;
        host.dispatch(Request::BeginAccountLogin {
            provider,
            label: "변경한 이름".into(),
            executable: None,
            profile: Some(profile.clone()),
        })?;
        assert_eq!(
            connection_result(&mut host)?["connection"]["stage"],
            "failed"
        );
        assert_eq!(fs::read(p.root.path().join("settings.json"))?, saved);
        fs::remove_file(root.join("login-fails"))?;
        host.dispatch(Request::BeginConnection {
            provider,
            account: second.account.clone(),
            executable: None,
            workspace: None,
            max_percent: 10.,
            limits: BTreeMap::new(),
        })?;
        assert_eq!(
            connection_result(&mut host)?["connection"]["stage"],
            "connected"
        );
        assert_eq!(fs::read(p.root.path().join("settings.json"))?, saved);
        fs::write(profile.join("fixture-account"), "unexpected@example.test")?;
        host.dispatch(Request::BeginConnection {
            provider,
            account: second.account.clone(),
            executable: None,
            workspace: None,
            max_percent: 10.,
            limits: BTreeMap::new(),
        })?;
        assert_eq!(
            connection_result(&mut host)?["connection"]["stage"],
            "failed"
        );
        assert_eq!(fs::read(p.root.path().join("settings.json"))?, saved);
        host.dispatch(Request::Shutdown {})?;
        drop(host);
        let host = AppHost::open(p.root.path())?;
        assert_eq!(host.settings.runtime.clients.len(), 2);
        assert_eq!(host.settings.catalog.len(), 2);
        assert_eq!(host.home(None)?["catalog"][1]["account_label"], "회사");
        assert_eq!(
            host.home(None)?["policy"]["windows"]
                .as_array()
                .unwrap()
                .len(),
            4
        );
    }
    Ok(())
}

#[test]
fn cancelled_account_login_stops_child_and_keeps_a_retryable_registration() -> Result<()> {
    for (provider, fixture_provider) in [
        (Provider::Codex, FixtureProvider::Codex),
        (Provider::Claude, FixtureProvider::Claude),
    ] {
        let p = Project::new()?;
        let fixture = p.fixture(fixture_provider)?;
        let root = fixture.executable.parent().unwrap();
        let mut host = AppHost::open(p.root.path())?;
        fs::write(root.join("login-blocked"), "")?;
        fs::write(root.join("login-child-writer"), "")?;
        host.dispatch(Request::BeginAccountLogin {
            provider,
            label: "개인".into(),
            executable: Some(fixture.executable.clone()),
            profile: None,
        })?;
        let until = Instant::now() + Duration::from_secs(10);
        while !root.join("login-ready").exists() || !root.join("login-writes").exists() {
            ensure!(Instant::now() < until, "login did not start");
            std::thread::sleep(Duration::from_millis(10));
        }
        let pid: i32 = fs::read_to_string(root.join("login-ready"))?.parse()?;
        let profile = host.settings.runtime.clients[0].profile.clone();
        host.dispatch(Request::CancelConnection {})?;
        let cancelled = connection_result(&mut host)?;
        assert_eq!(cancelled["connection"]["stage"], "cancelled");
        assert!(cancelled["connection"]["error"].is_null());
        assert!(cancelled["connection"]["failed_stage"].is_null());
        assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
        let last_write = fs::read(root.join("login-writes"))?;
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(fs::read(root.join("login-writes"))?, last_write);
        assert!(!host.connection.busy());
        assert!(host.settings.catalog.is_empty());
        assert!(host.settings.runtime.policy.models.is_empty());
        assert!(host.settings.runtime.clients[0].account.is_none());
        host.dispatch(Request::Shutdown {})?;
        drop(host);
        let mut host = AppHost::open(p.root.path())?;
        fs::remove_file(root.join("login-blocked"))?;
        fs::remove_file(root.join("login-child-writer"))?;
        host.dispatch(Request::BeginAccountLogin {
            provider,
            label: "개인".into(),
            executable: None,
            profile: profile.clone(),
        })?;
        let done = connection_result(&mut host)?;
        assert_eq!(done["connection"]["stage"], "connected", "{done}");
        assert_eq!(host.settings.runtime.clients.len(), 1);
        assert_eq!(host.settings.runtime.clients[0].profile, profile);
        assert!(host.settings.runtime.clients[0].account.is_some());
        assert!(!root.join("account-turns").exists());
    }
    Ok(())
}

#[test]
fn account_migration_and_failed_or_duplicate_login_preserve_existing_authority() -> Result<()> {
    for (provider, fixture_provider) in [
        (Provider::Codex, FixtureProvider::Codex),
        (Provider::Claude, FixtureProvider::Claude),
    ] {
        let p = Project::new()?;
        let fixture = p.fixture(fixture_provider)?;
        let root = fixture.executable.parent().unwrap();
        let mut host = AppHost::open(p.root.path())?;
        host.connect(
            Client::new(provider, fixture.executable.clone()),
            Some(&p.workspace),
            73.,
            &BTreeMap::new(),
        )?;
        let account = host.settings.catalog[0].model.account.clone();
        let policy = serde_json::to_value(&host.settings.runtime.policy)?;
        let roles = serde_json::to_value(host.store.roles()?)?;
        let team = host.store.default_team()?;
        host.dispatch(Request::Shutdown {})?;
        drop(host);
        let settings_path = p.root.path().join("settings.json");
        let mut legacy: Value = serde_json::from_slice(&fs::read(&settings_path)?)?;
        for client in legacy["runtime"]["clients"].as_array_mut().unwrap() {
            client.as_object_mut().unwrap().remove("account");
            client.as_object_mut().unwrap().remove("label");
        }
        fs::write(&settings_path, serde_json::to_vec(&legacy)?)?;
        let mut host = AppHost::open(p.root.path())?;
        assert_eq!(
            host.settings.runtime.clients[0].account.as_deref(),
            Some(account.as_str())
        );
        assert_eq!(
            host.settings.runtime.clients[0].label.as_deref(),
            Some("Existing account")
        );
        fs::write(root.join("login-fails"), "")?;
        host.dispatch(Request::BeginAccountLogin {
            provider,
            label: "회사".into(),
            executable: Some(fixture.executable.clone()),
            profile: None,
        })?;
        assert_eq!(
            connection_result(&mut host)?["connection"]["stage"],
            "failed"
        );
        let profile = host.settings.runtime.clients[1].profile.clone();
        fs::remove_file(root.join("login-fails"))?;
        // The fixture's default login identity is already registered.
        host.dispatch(Request::BeginAccountLogin {
            provider,
            label: "회사".into(),
            executable: None,
            profile: profile.clone(),
        })?;
        let duplicate = connection_result(&mut host)?;
        assert_eq!(duplicate["connection"]["stage"], "failed");
        assert!(duplicate["connection"]["error"]
            .as_str()
            .unwrap()
            .contains("already registered"));
        assert_eq!(host.settings.catalog.len(), 1);
        assert!(host.settings.runtime.clients[1].account.is_none());
        assert_eq!(serde_json::to_value(&host.settings.runtime.policy)?, policy);
        assert_eq!(serde_json::to_value(host.store.roles()?)?, roles);
        assert_eq!(host.store.default_team()?, team);
        fs::write(root.join("login-account"), "second@example.test")?;
        host.dispatch(Request::BeginAccountLogin {
            provider,
            label: "회사".into(),
            executable: None,
            profile,
        })?;
        assert_eq!(
            connection_result(&mut host)?["connection"]["stage"],
            "connected"
        );
        assert_eq!(host.settings.catalog.len(), 2);
        assert!(host.settings.runtime.policy.models[1]
            .limits
            .iter()
            .all(|limit| limit.max_percent == 90.));
        assert!(!root.join("account-turns").exists());
    }
    Ok(())
}

#[test]
fn polls_omit_only_unchanged_reports_and_still_reject_stale_views() -> Result<()> {
    let (p, mut host) = fixture()?;
    let opened = host.dispatch(Request::OpenTask { task_id: p.task.id })?;
    let session = opened["control"]["session"].as_str().unwrap().to_owned();
    let revision = opened["report_revision"].as_i64().unwrap();
    for state_only in [None, Some(true)] {
        let response = host.dispatch(Request::Poll {
            task_id: p.task.id,
            session: session.clone(),
            cursor: None,
            state_only,
            report_revision: Some(revision),
        })?;
        assert!(response["report"].is_null());
        assert_eq!(response["report_revision"], revision);
        assert!(response["control"].is_object());
    }
    let writer = rusqlite::Connection::open(&p.db)?;
    writer.execute(
        "UPDATE tasks SET request='updated request' WHERE id=?1",
        [p.task.id],
    )?;
    let changed = host.dispatch(Request::Poll {
        task_id: p.task.id,
        session: session.clone(),
        cursor: None,
        state_only: None,
        report_revision: Some(revision),
    })?;
    assert_eq!(changed["report"]["task"]["request"], "updated request");
    assert_ne!(changed["report_revision"], revision);
    assert!(host
        .dispatch(Request::Poll {
            task_id: p.task.id,
            session: "stale view".into(),
            cursor: None,
            state_only: Some(true),
            report_revision: changed["report_revision"].as_i64()
        })
        .is_err());
    // Clients without a revision keep the complete existing response contract.
    let legacy = host.dispatch(Request::Poll {
        task_id: p.task.id,
        session,
        cursor: None,
        state_only: Some(true),
        report_revision: None,
    })?;
    assert_eq!(legacy["report"], changed["report"]);
    Ok(())
}

#[test]
fn folderless_requests_return_chats_and_hide_internal_projects_without_rewriting_history(
) -> Result<()> {
    let (p, mut host) = fixture()?;
    p.mode(FixtureProvider::Codex, "quota-high")?;
    let old_folder = host.directory.join("role-recommendations");
    fs::create_dir_all(&old_folder)?;
    fs::write(old_folder.join("preserved.txt"), "history")?;
    let legacy = host
        .store
        .create_task("Legacy recommendation result", &old_folder)?;
    host.settings
        .projects
        .extend([old_folder.clone(), host.directory.join("discovery")]);
    host.settings.project_preferences.insert(
        old_folder.clone(),
        ProjectPreferences {
            display_name: Some("Legacy".into()),
            hidden: false,
        },
    );
    let saved = host.store.task(legacy.id)?;
    let request = serde_json::from_value(json!({"op":"create_crew_task",
        "crew":{"kind":"team","team":host.store.default_team()?.reference}, "request":"Start a chat"}))?;
    let pending = host.dispatch(request)?;
    let operation_id = pending["operation_id"].as_str().unwrap();
    let finished = host.finish_creation(operation_id, true)?;
    assert_eq!(finished["state"], "ready");
    let result = &finished["result"];
    assert!(result["git_start"].is_null());
    let id = result["task_id"].as_i64().unwrap();
    let task = host.store.task(id)?;
    assert!(task.workspace.starts_with(host.directory.join("chats")));
    wait(&host, |s| !s.running && s.limit_question.is_some())?;
    let home = host.home(None)?;
    assert!(home["chats"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["id"] == id));
    assert!(home["chats"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["id"] == legacy.id));
    assert!(!home["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["id"] == id));
    assert!(home["projects"]
        .as_array()
        .unwrap()
        .iter()
        .all(|path| !host.internal_workspace(Path::new(path.as_str().unwrap()))));
    assert!(home["project_preferences"]
        .get(old_folder.to_str().unwrap())
        .is_none());
    assert_eq!(home["next_before"], p.task.id);
    assert_eq!(host.store.task(legacy.id)?.request, saved.request);
    assert_eq!(host.store.task(legacy.id)?.workspace, saved.workspace);
    assert_eq!(
        fs::read_to_string(old_folder.join("preserved.txt"))?,
        "history"
    );
    // The removed operations cannot be dispatched, including for legacy tasks.
    for op in [
        "recommend_roles",
        "role_recommendations",
        "apply_role_recommendation",
    ] {
        assert!(serde_json::from_value::<Request>(json!({"op":op,"task_id":legacy.id})).is_err());
    }
    host.dispatch(Request::Shutdown {})?;
    drop(host);
    let host = AppHost::open(p.root.path())?;
    assert!(host.home(None)?["chats"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["id"] == id));
    assert_eq!(host.store.task(id)?.workspace, task.workspace);
    Ok(())
}

#[test]
fn no_cap_uses_100_and_preserves_credit_policy() -> Result<()> {
    let (p, mut host) = fixture()?;
    p.mode(FixtureProvider::Codex, "quota-high")?;
    let ceilings = host.settings.runtime.policy.models[0]
        .limits
        .iter()
        .map(|limit| (limit.window.clone(), 100.0))
        .collect();
    host.dispatch(Request::SetLimits {
        provider: Provider::Codex,
        account: None,
        limits: ceilings,
    })?;
    response(
        &p,
        &host,
        flow::Action::Ask {
            options: Vec::new(),
            question: "Above saved cap".into(),
        },
    )?;
    fs::write(p.root.path().join("codex/native-quota"), "95")?;
    run(&mut host)?;
    let done = wait(&host, |s| {
        !s.running && s.question.as_deref() == Some("Above saved cap")
    })?;
    assert!(done.limit_question.is_none());
    assert_eq!(
        host.settings.runtime.policy.models[0].limits[0].max_percent,
        100.0
    );
    assert!(!host.settings.runtime.policy.allows_credits(
        Provider::Codex,
        host.settings.runtime.clients[0].account.as_deref().unwrap()
    ));
    host.dispatch(Request::Shutdown {})?;
    drop(host);
    let host = AppHost::open(p.root.path())?;
    assert_eq!(
        host.settings.runtime.policy.models[0].limits[0].max_percent,
        100.0
    );
    assert!(!host.settings.runtime.policy.allows_credits(
        Provider::Codex,
        host.settings.runtime.clients[0].account.as_deref().unwrap()
    ));
    Ok(())
}

// These real host replies are also decoded by the Swift contract checker.
fn conversation_contract_replies() -> Result<BTreeMap<String, Value>> {
    let (_p, mut host) = fixture()?;
    let lead = configured_host_lead(&mut host)?;
    let mut replies = BTreeMap::new();
    let team = host.store.create_role_team(
        "Replies",
        &[host_lead_binding(lead.reference)],
        None,
        &host.settings.catalog,
    )?;
    assert!(team.config.roles[0].conversation.is_none());
    assert!(team.config.roles[0].inherits_role_conversation);
    replies.insert("conversation_unset".into(), team.display_value()?);
    let writer = ConversationModel {
        model: host.settings.catalog[0].model.clone(),
        effort: "low".into(),
    };
    let value = host.dispatch(Request::SetRoleConversation {
        expected: team.reference,
        role: lead.reference.id,
        conversation: Some(writer.clone()),
    })?;
    let overridden: ExecutionSnapshot = serde_json::from_value(value.clone())?;
    assert_eq!(overridden.config.roles[0].conversation, Some(writer));
    assert!(!overridden.config.roles[0].inherits_role_conversation);
    replies.insert("conversation_override".into(), value);
    let mut definition = lead.definition;
    definition.conversation = Some(ConversationModel {
        model: host.settings.catalog[0].model.clone(),
        effort: "high".into(),
    });
    host.dispatch(Request::UpdateRole {
        expected: lead.reference,
        definition: definition.clone(),
    })?;
    let current = host
        .store
        .teams()?
        .into_iter()
        .find(|t| t.reference.id == team.reference.id)
        .unwrap();
    assert_eq!(
        current.config.roles[0].conversation,
        overridden.config.roles[0].conversation
    );
    let reset = host.dispatch(Request::SetRoleConversation {
        expected: current.reference,
        role: lead.reference.id,
        conversation: None,
    })?;
    let team: ExecutionSnapshot = serde_json::from_value(reset.clone())?;
    assert!(team.config.roles[0].inherits_role_conversation);
    assert_eq!(team.config.roles[0].conversation, definition.conversation);
    replies.insert("conversation_reset".into(), reset);
    let lead = host
        .store
        .roles()?
        .into_iter()
        .find(|r| r.reference.id == lead.reference.id)
        .unwrap();
    definition.conversation = None;
    host.dispatch(Request::UpdateRole {
        expected: lead.reference,
        definition,
    })?;
    let current = host
        .store
        .teams()?
        .into_iter()
        .find(|t| t.reference.id == team.reference.id)
        .unwrap();
    let cleared = host.dispatch(Request::SetRoleConversation {
        expected: current.reference,
        role: lead.reference.id,
        conversation: None,
    })?;
    assert!(cleared["config"]["roles"][0]["conversation"].is_null());
    assert_eq!(
        cleared["config"]["roles"][0]["inherits_role_conversation"],
        true
    );
    replies.insert("conversation_cleared".into(), cleared);
    host.dispatch(Request::Shutdown {})?;
    Ok(replies)
}

#[test]
fn crew_conversation_native_requests_override_and_restore_inheritance() -> Result<()> {
    conversation_contract_replies()?;
    Ok(())
}

#[test]
fn reconnection_reports_new_models_without_granting_permissions() -> Result<()> {
    let (p, mut host) = fixture()?;
    let policy = serde_json::to_value(&host.settings.runtime.policy)?;
    let catalog = serde_json::to_value(&host.settings.catalog)?;
    p.mode(FixtureProvider::Codex, "new-models")?;
    host.dispatch(Request::BeginConnection {
        account: None,
        provider: Provider::Codex,
        executable: None,
        workspace: None,
        max_percent: 90.,
        limits: BTreeMap::new(),
    })?;
    let done = connection_result(&mut host)?;
    assert_eq!(done["connection"]["stage"], "connected");
    assert_eq!(
        done["connection"]["model_catalog"]["excluded"],
        json!([
            {"model":"new-model", "reason":"not_enabled_in_sitta"}
        ])
    );
    assert_eq!(serde_json::to_value(&host.settings.runtime.policy)?, policy);
    assert_eq!(serde_json::to_value(&host.settings.catalog)?, catalog);
    p.mode(FixtureProvider::Codex, "new-only-models")?;
    host.dispatch(Request::BeginConnection {
        account: None,
        provider: Provider::Codex,
        executable: None,
        workspace: None,
        max_percent: 90.,
        limits: BTreeMap::new(),
    })?;
    let failed = connection_result(&mut host)?;
    assert_eq!(failed["connection"]["stage"], "failed");
    assert_eq!(
        failed["connection"]["model_catalog"],
        done["connection"]["model_catalog"]
    );
    assert_eq!(serde_json::to_value(&host.settings.runtime.policy)?, policy);
    assert_eq!(serde_json::to_value(&host.settings.catalog)?, catalog);
    assert!(!host.settings.runtime.clients[0]
        .executable
        .parent()
        .unwrap()
        .join("turn-requests")
        .exists());
    Ok(())
}

fn synchronous_catalog_replies() -> Result<BTreeMap<String, Value>> {
    let (p, mut host) = fixture()?;
    let mut replies = BTreeMap::new();
    let saved = fs::read(p.root.path().join("settings.json"))?;
    p.mode(FixtureProvider::Codex, "new-models")?;
    let verified = host.dispatch(Request::VerifyCliConnection {
        provider: Provider::Codex,
        account: None,
    })?;
    assert!(verified["connection"].is_null());
    assert_eq!(verified["model_catalog"]["observed"], true);
    assert_eq!(
        verified["model_catalog"]["excluded"],
        json!([{"model":"new-model", "reason":"not_enabled_in_sitta"}])
    );
    let mut previous: Value = serde_json::from_slice(&saved)?;
    previous["runtime"]["clients"][0]["model_catalog"] = verified["model_catalog"].clone();
    let saved = fs::read(p.root.path().join("settings.json"))?;
    assert_eq!(serde_json::from_slice::<Value>(&saved)?, previous);

    p.mode(FixtureProvider::Codex, "new-only-models")?;
    let error = host
        .dispatch(Request::VerifyCliConnection {
            provider: Provider::Codex,
            account: None,
        })
        .unwrap_err();
    let rejected = crate::bridge::failure_response(&error);
    assert_eq!(rejected["ok"], false);
    assert_eq!(rejected["model_catalog"], verified["model_catalog"]);
    assert_eq!(
        rejected["error"],
        "No models support the saved usage limits. The existing connection is preserved."
    );
    assert_eq!(fs::read(p.root.path().join("settings.json"))?, saved);
    replies.insert("sync_catalog_verified".into(), verified);
    replies.insert("sync_catalog_not_permitted".into(), rejected);

    p.mode(FixtureProvider::Codex, "all-invalid-models")?;
    let error = host
        .dispatch(Request::Connect {
            client: host.settings.runtime.clients[0].clone(),
            workspace: Some(p.workspace.clone()),
            max_percent: 90.,
            limits: BTreeMap::new(),
        })
        .unwrap_err();
    let rejected = crate::bridge::failure_response(&error);
    assert_eq!(rejected["ok"], false);
    assert_eq!(rejected["model_catalog"]["observed"], true);
    assert_eq!(
        rejected["model_catalog"]["excluded"],
        json!([{"model":"bad-model", "reason":"invalid_metadata"}])
    );
    assert_eq!(rejected["error"], format!("{error:#}"));
    assert_eq!(fs::read(p.root.path().join("settings.json"))?, saved);
    replies.insert("sync_catalog_invalid".into(), rejected);
    assert!(!host.settings.runtime.clients[0]
        .executable
        .parent()
        .unwrap()
        .join("turn-requests")
        .exists());
    Ok(replies)
}

#[test]
fn synchronous_connections_preserve_catalog_evidence_and_saved_settings() -> Result<()> {
    synchronous_catalog_replies()?;
    Ok(())
}
