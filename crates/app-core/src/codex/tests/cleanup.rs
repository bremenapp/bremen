use super::Project;
use crate::codex::{CodexAttempt, CodexState};
use crate::providers::{Client, Provider};
use crate::Store;
use anyhow::Result;
use rusqlite::params;
use serde_json::{json, Value};
use std::fs;

fn conversation(p: &mut Project) -> Result<CodexState> {
    let mut session = CodexAttempt::connect_native(&mut p.store, p.attempt.id, &p.discovery)?;
    assert!(!serde_json::to_value(session.state())?["storage"]["sqlite_home"].is_null());
    assert!(session.close(&mut p.store)?.confirmed());
    Ok(session.state().clone())
}

fn expire(p: &mut Project) -> Result<()> {
    p.store.trash_task(p.task.id)?;
    p.store.expire_trashed(Some(p.task.id))
}

fn ledger(p: &Project) -> Result<Value> {
    Ok(serde_json::from_slice(&fs::read(
        p.root.path().join("native-thread-metadata.json"),
    )?)?)
}

fn write_ledger(p: &Project, value: &Value) -> Result<()> {
    fs::write(
        p.root.path().join("native-thread-metadata.json"),
        serde_json::to_vec(value)?,
    )?;
    Ok(())
}

fn client(p: &Project) -> Client {
    let mut client = Client::new(Provider::Codex, p.discovery.executable.clone());
    client.account = Some(p.discovery.account.clone());
    client
}

fn rewrite_state(p: &Project, state: &CodexState) -> Result<()> {
    p.store.db.execute(
        "UPDATE provider_states SET data=?2 WHERE attempt_id=?1",
        params![state.attempt_id, serde_json::to_string(state)?],
    )?;
    Ok(())
}

#[test]
fn trash_and_restore_keep_codex_history_permanent_deletion_removes_only_owned_threads() -> Result<()>
{
    let mut p = Project::new("normal");
    let state = conversation(&mut p)?;
    let id = state.thread_id.as_deref().unwrap();
    let mut data = ledger(&p)?;
    data["child"] = json!({"parentThreadId":id});
    data["personal"] = json!({"originator":"codex_cli_rs"});
    write_ledger(&p, &data)?;
    // Reused conversations are recorded by more than one attempt.
    let mut attempt = p.store.attempt(p.attempt.id)?;
    attempt.id += 100;
    let mut duplicate = state.clone();
    duplicate.attempt_id = attempt.id;
    let mut binding = serde_json::to_value(duplicate.storage.as_ref().unwrap())?;
    binding["sqlite_home"] = Value::Null;
    duplicate.storage = Some(serde_json::from_value(binding)?);
    p.store.db.execute(
        "INSERT INTO attempts VALUES(?1,?2,?3)",
        params![attempt.id, p.task.id, serde_json::to_string(&attempt)?],
    )?;
    p.store.db.execute(
        "INSERT INTO provider_states VALUES(?1,?2)",
        params![attempt.id, serde_json::to_string(&duplicate)?],
    )?;
    p.store.trash_task(p.task.id)?;
    assert!(p.store.purge_expired_tasks()?.is_empty());
    assert_eq!(ledger(&p)?, data);
    p.store.restore_task(p.task.id)?;
    assert_eq!(ledger(&p)?, data);
    expire(&mut p)?;
    assert!(p.store.purge_expired_tasks()?.is_empty());
    assert_eq!(
        ledger(&p)?,
        json!({"personal":{"originator":"codex_cli_rs"}})
    );
    assert_eq!(
        fs::read_to_string(p.root.path().join("delete-requests"))?
            .lines()
            .count(),
        1
    );
    assert!(p.store.trashed_tasks(None, 50)?.is_empty());
    assert!(
        p.task.workspace.exists(),
        "The user's original project stays"
    );
    assert!(!p.root.path().join("turn-requests").exists());
    Ok(())
}

#[test]
fn changed_databases_keep_separate_deletion_receipts_across_retries() -> Result<()> {
    let mut p = Project::new("normal");
    let mut state = conversation(&mut p)?;
    let mut attempt = p.store.attempt(p.attempt.id)?;
    attempt.id += 100;
    let mut latest = state.clone();
    latest.attempt_id = attempt.id;
    p.store.db.execute(
        "INSERT INTO attempts VALUES(?1,?2,?3)",
        params![attempt.id, p.task.id, serde_json::to_string(&attempt)?],
    )?;
    p.store.db.execute(
        "INSERT INTO provider_states VALUES(?1,?2)",
        params![attempt.id, serde_json::to_string(&latest)?],
    )?;
    let unavailable = p.root.path().canonicalize()?.join("unavailable-database");
    let mut binding = serde_json::to_value(state.storage.as_ref().unwrap())?;
    binding["sqlite_home"] = json!(unavailable);
    state.storage = Some(serde_json::from_value(binding)?);
    rewrite_state(&p, &state)?;
    expire(&mut p)?;
    assert_eq!(p.store.purge_expired_tasks()?.len(), 1);
    assert!(
        p.store
            .provider_state::<CodexState>(attempt.id)?
            .unwrap()
            .conversation_deleted
    );
    assert!(
        !p.store
            .provider_state::<CodexState>(p.attempt.id)?
            .unwrap()
            .conversation_deleted
    );
    fs::create_dir(&unavailable)?;
    assert!(p.store.purge_expired_tasks()?.is_empty());
    assert!(p.store.trashed_tasks(None, 50)?.is_empty());
    assert_eq!(
        fs::read_to_string(p.root.path().join("delete-requests"))?
            .lines()
            .count(),
        2
    );
    Ok(())
}

#[test]
fn cleanup_errors_and_lost_replies_keep_records_and_retry_without_resuming() -> Result<()> {
    for failure in [
        "cleanup-delete-error",
        "cleanup-lost-reply",
        "cleanup-read-error",
    ] {
        let mut p = Project::new("normal");
        let state = conversation(&mut p)?;
        fs::write(p.root.path().join(failure), "")?;
        expire(&mut p)?;
        assert_eq!(p.store.purge_expired_tasks()?.len(), 1, "{failure}");
        assert!(p
            .store
            .provider_state::<CodexState>(p.attempt.id)?
            .is_some());
        assert!(p.store.trashed_tasks(None, 50)?[0].purging);
        assert!(p.task.workspace.exists());
        if failure != "cleanup-lost-reply" {
            assert!(ledger(&p)?
                .get(state.thread_id.as_deref().unwrap())
                .is_some());
            fs::remove_file(p.root.path().join(failure))?;
        }
        if failure == "cleanup-read-error" {
            assert!(!p.root.path().join("delete-requests").exists());
        }
        p.store = Store::open(&p.root.path().join("tasks.sqlite"))?;
        assert!(p.store.purge_expired_tasks()?.is_empty(), "{failure}");
        assert!(p.store.trashed_tasks(None, 50)?.is_empty());
        let requests = fs::read_to_string(p.root.path().join("thread-requests"))?;
        assert_eq!(
            requests.lines().count(),
            1,
            "Cleanup must not resume or create a conversation"
        );
        assert!(!p.root.path().join("turn-requests").exists());
    }
    Ok(())
}

#[test]
fn changed_account_profile_cannot_redirect_cleanup_and_legacy_requires_ownership() -> Result<()> {
    for legacy in [false, true] {
        let mut p = Project::new("normal");
        let mut state = conversation(&mut p)?;
        let mut current = client(&p);
        if legacy {
            state.storage = None;
            rewrite_state(&p, &state)?;
        } else {
            let replacement = p.root.path().join("another-account-home");
            fs::create_dir(&replacement)?;
            current.profile = Some(replacement);
        }
        expire(&mut p)?;
        if legacy {
            assert_eq!(
                p.store.purge_expired_tasks()?.len(),
                1,
                "Legacy cleanup needs the original account connection"
            );
            assert!(!p.root.path().join("delete-requests").exists());
        }
        assert!(p
            .store
            .purge_expired_tasks_while(&[current], || true)?
            .errors
            .is_empty());
        let request: Value = serde_json::from_str(
            fs::read_to_string(p.root.path().join("delete-requests"))?
                .lines()
                .next()
                .unwrap(),
        )?;
        assert_eq!(
            request["home"],
            p.discovery.codex_home.logical.to_str().unwrap()
        );
    }
    Ok(())
}

#[test]
fn legacy_cleanup_survives_removed_workspaces_and_inherited_originators() -> Result<()> {
    for removed_workspace in [false, true] {
        let mut p = Project::new("normal");
        let mut state = conversation(&mut p)?;
        state.storage = None;
        rewrite_state(&p, &state)?;
        let mut data = ledger(&p)?;
        data[state.thread_id.as_deref().unwrap()]["originator"] = json!("Codex Desktop");
        write_ledger(&p, &data)?;
        let clients = [client(&p)];
        expire(&mut p)?;
        if removed_workspace {
            fs::remove_dir_all(&p.task.workspace)?;
        }
        let errors = p.store.purge_expired_tasks_while(&clients, || true)?.errors;
        assert!(errors.is_empty(), "{errors:?}");
        assert!(p.store.trashed_tasks(None, 50)?.is_empty());
    }
    Ok(())
}

#[test]
fn unknown_database_location_does_not_turn_missing_threads_into_deletion_receipts() -> Result<()> {
    let mut p = Project::new("normal");
    let mut state = conversation(&mut p)?;
    let mut binding = serde_json::to_value(state.storage.as_ref().unwrap())?;
    binding["sqlite_home"] = Value::Null;
    state.storage = Some(serde_json::from_value(binding)?);
    rewrite_state(&p, &state)?;
    write_ledger(&p, &json!({}))?;
    expire(&mut p)?;
    assert_eq!(p.store.purge_expired_tasks()?.len(), 1);
    let saved: CodexState = p.store.provider_state(p.attempt.id)?.unwrap();
    assert!(!saved.conversation_deleted);
    assert!(!p.root.path().join("delete-requests").exists());
    Ok(())
}

#[test]
fn cleanup_refuses_active_wrong_workspace_unrecorded_ids_and_shared_conversations() -> Result<()> {
    for problem in ["active", "workspace", "storage", "id", "shared"] {
        let mut p = Project::new("normal");
        let mut state = conversation(&mut p)?;
        let id = state.thread_id.as_deref().unwrap();
        let mut data = ledger(&p)?;
        match problem {
            "active" => data[id]["status"]["type"] = json!("active"),
            "workspace" => data[id]["cwd"] = json!("/another-project"),
            "storage" => fs::write(p.root.path().join("cleanup-storage-changed"), "")?,
            "id" => {
                data[id]["id"] = json!("unrecorded-thread");
                state.storage = None;
                rewrite_state(&p, &state)?;
            }
            "shared" => {
                let task = p.store.create_task("another task", &p.task.workspace)?;
                let mut attempt = p.store.attempt(p.attempt.id)?;
                attempt.id += 100;
                attempt.task_id = task.id;
                p.store.db.execute(
                    "INSERT INTO attempts VALUES(?1,?2,?3)",
                    params![attempt.id, task.id, serde_json::to_string(&attempt)?],
                )?;
                p.store.db.execute(
                    "INSERT INTO provider_states VALUES(?1,?2)",
                    params![attempt.id, serde_json::to_string(&state)?],
                )?;
            }
            _ => unreachable!(),
        }
        write_ledger(&p, &data)?;
        let clients = [client(&p)];
        expire(&mut p)?;
        assert_eq!(
            p.store
                .purge_expired_tasks_while(&clients, || true)?
                .errors
                .len(),
            1,
            "{problem}"
        );
        assert_eq!(ledger(&p)?, data);
        assert!(!p.root.path().join("delete-requests").exists());
    }
    Ok(())
}

// Real provider protocol, temporary homes and zero model turns. This catches
// storage and deletion behavior that a protocol peer cannot establish.
#[test]
#[ignore = "requires APP_CODEX_BIN pointing to an installed Codex CLI; no login or model calls"]
fn installed_cli_purges_recorded_conversations_without_model_turns() -> Result<()> {
    use crate::codex::wire::Wire;
    use crate::codex::{cleanup, codex_attempt, runtime};
    use anyhow::Context;
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};

    let executable = std::env::var("APP_CODEX_BIN").context("Set APP_CODEX_BIN")?;
    let quote = |value: &str| format!("'{}'", value.replace('\'', "'\\''"));
    for scenario in ["pinned", "legacy", "retired-profile", "moved-database"] {
        let mut p = Project::new("normal");
        let mut state = conversation(&mut p)?;
        let home = p.root.path().join("native-home");
        let database = p.root.path().join("native-database");
        let alias = p.root.path().join("database-alias");
        fs::create_dir(&home)?;
        fs::create_dir(&database)?;
        let id = "00000000-0000-4000-8000-000000000001".to_owned();
        let unrelated = "00000000-0000-4000-8000-000000000002".to_owned();
        // Seed historical transcripts only in this test's disposable home, as
        // Codex's own deletion tests do. thread/start without a model turn does
        // not materialize a durable rollout in the installed CLI.
        let sessions = home.join("sessions/2026/10/26");
        fs::create_dir_all(&sessions)?;
        for (thread, cwd) in [
            (&id, p.task.workspace.as_path()),
            (&unrelated, p.root.path()),
        ] {
            let stamp = "2026-10-26T00:00:00Z";
            let lines = [
                json!({"timestamp":stamp,"type":"session_meta","payload":{"id":thread,"session_id":thread,"timestamp":stamp,"cwd":cwd,"originator":"Codex Desktop","cli_version":"0.159.2","source":"vscode","thread_source":"chatgpt_hidden","model_provider":"openai","selected_capability_roots":[]}}),
                json!({"timestamp":stamp,"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"Deletion contract fixture"}]}}),
                json!({"timestamp":stamp,"type":"event_msg","payload":{"type":"user_message","message":"Deletion contract fixture","images":[]}}),
            ];
            fs::write(
                sessions.join(format!("rollout-2026-10-26T00-00-00-{thread}.jsonl")),
                lines
                    .iter()
                    .map(Value::to_string)
                    .collect::<Vec<_>>()
                    .join("\n")
                    + "\n",
            )?;
        }
        std::os::unix::fs::symlink(&database, &alias)?;
        let wrapper = p.root.path().join("native-wrapper");
        fs::write(&wrapper, format!("#!/bin/sh\nexport CODEX_SQLITE_HOME={}\nexport CODEX_INTERNAL_ORIGINATOR_OVERRIDE='Codex Desktop'\nexec {} \"$@\"\n", quote(alias.to_str().unwrap()), quote(&executable)))?;
        fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o700))?;
        let capture = |database: &std::path::Path| -> Result<cleanup::Storage> {
            let mut spec = codex_attempt::command(&wrapper, true)?;
            codex_attempt::apply_profile(&mut spec, Some(&home));
            let mut command = Command::new(&spec.program);
            command
                .args(&spec.args)
                .envs(&spec.env)
                .current_dir(&p.task.workspace)
                .process_group(0)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            for name in &spec.env_remove {
                command.env_remove(name);
            }
            let mut child = command.spawn()?;
            let mut wire = Wire::try_new(
                child.stdin.take().unwrap(),
                child.stdout.take().unwrap(),
                child.stderr.take().unwrap(),
            )?;
            let guard = codex_attempt::MetadataProcess::new(child);
            let initialized = codex_attempt::initialize(&mut wire)?;
            let pid = runtime::process_id(&mut wire)?;
            let storage = cleanup::Storage::capture(&wrapper, &initialized, pid)?;
            assert_eq!(
                serde_json::to_value(&storage)?["sqlite_home"],
                json!(database.canonicalize()?),
                "{scenario}: the child launcher chooses the real SQLite location"
            );
            for thread in [&id, &unrelated] {
                let read = wire.call(
                    "thread/read",
                    json!({"threadId":thread,"includeTurns":false}),
                    codex_attempt::metadata_event,
                )?;
                assert_eq!(read["thread"]["id"], json!(thread));
            }
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            loop {
                let list = wire.call(
                    "thread/list",
                    json!({"useStateDbOnly":true,"sourceKinds":["vscode"],"limit":100}),
                    codex_attempt::metadata_event,
                )?;
                let ids: Vec<_> = list["data"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter_map(|t| t["id"].as_str())
                    .collect();
                if ids.contains(&id.as_str()) && ids.contains(&unrelated.as_str()) {
                    break;
                }
                anyhow::ensure!(
                    std::time::Instant::now() < deadline,
                    "Native fixtures did not reach the state database"
                );
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            guard.stop()?;
            Ok(storage)
        };
        let storage = capture(&database)?;
        let mut databases = vec![database.clone()];
        let moved_storage = if scenario == "moved-database" {
            let next = p.root.path().join("next-database");
            fs::create_dir(&next)?;
            fs::remove_file(&alias)?;
            std::os::unix::fs::symlink(&next, &alias)?;
            let storage = capture(&next)?;
            databases.push(next);
            Some(storage)
        } else {
            None
        };
        state.thread_id = Some(id.clone());
        state.storage = (scenario != "legacy").then_some(storage);
        rewrite_state(&p, &state)?;
        let second_attempt = p.attempt.id + 100;
        if let Some(storage) = moved_storage {
            let mut attempt = p.store.attempt(p.attempt.id)?;
            attempt.id = second_attempt;
            let mut resumed = state.clone();
            resumed.attempt_id = second_attempt;
            resumed.storage = Some(storage);
            p.store.db.execute(
                "INSERT INTO attempts VALUES(?1,?2,?3)",
                params![attempt.id, p.task.id, serde_json::to_string(&attempt)?],
            )?;
            p.store.db.execute(
                "INSERT INTO provider_states VALUES(?1,?2)",
                params![attempt.id, serde_json::to_string(&resumed)?],
            )?;
        }
        let mut current = client(&p);
        current.executable = wrapper;
        current.profile = Some(home.clone());
        if scenario == "retired-profile" {
            p.store.remove_codex_profile_conversations(&current)?;
            fs::remove_dir_all(&home)?;
        }
        expire(&mut p)?;
        if scenario == "legacy" {
            fs::remove_dir_all(&p.task.workspace)?;
        }
        if scenario == "moved-database" {
            // The latest binding succeeds while the older location is offline.
            // Its receipt must not hide the unfinished deletion on retry.
            let offline = p.root.path().join("offline-database");
            fs::rename(&database, &offline)?;
            let errors = p
                .store
                .purge_expired_tasks_while(std::slice::from_ref(&current), || true)?
                .errors;
            assert_eq!(errors.len(), 1);
            assert!(
                p.store
                    .provider_state::<CodexState>(second_attempt)?
                    .unwrap()
                    .conversation_deleted
            );
            assert!(
                !p.store
                    .provider_state::<CodexState>(p.attempt.id)?
                    .unwrap()
                    .conversation_deleted
            );
            fs::rename(&offline, &database)?;
        }
        let errors = p
            .store
            .purge_expired_tasks_while(&[current], || true)?
            .errors;
        assert!(errors.is_empty(), "{scenario}: {errors:?}");
        assert!(p.store.trashed_tasks(None, 50)?.is_empty());
        // Read-only evidence that the original database, rather than a default
        // database accidentally created in CODEX_HOME, lost only the target row.
        for database in databases {
            let file = fs::read_dir(&database)?
                .filter_map(std::result::Result::ok)
                .map(|entry| entry.path())
                .find(|path| {
                    path.file_name()
                        .unwrap()
                        .to_string_lossy()
                        .starts_with("state_")
                        && path.extension().is_some_and(|ext| ext == "sqlite")
                })
                .context("Missing native state database")?;
            let db = rusqlite::Connection::open_with_flags(
                file,
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
            )?;
            let exists = |id: &str| -> rusqlite::Result<bool> {
                db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM threads WHERE id=?1)",
                    [id],
                    |r| r.get(0),
                )
            };
            assert!(!exists(&id)?, "{scenario}");
            assert!(
                exists(&unrelated)?,
                "{scenario}: unrelated conversation must remain"
            );
        }
    }
    Ok(())
}
