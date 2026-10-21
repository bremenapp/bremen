use super::*;

#[test]
fn notification_settings_migrate_persist_and_reject_invalid_requests() -> Result<()> {
    let root = tempfile::tempdir()?;
    let mut host = AppHost::open(root.path())?;
    let defaults = json!({"response_needed":"sound","completed":"silent","failed":"silent"});
    assert_eq!(host.home(None)?["notifications"], defaults);
    let path = root.path().join("settings.json");
    // Simulate a pre-notification settings file. Other settings stay intact.
    host.save_settings(&host.settings)?;
    drop(host);
    let mut old: Value = serde_json::from_slice(&fs::read(&path)?)?;
    old.as_object_mut().unwrap().remove("notifications");
    fs::write(&path, serde_json::to_vec(&old)?)?;
    host = AppHost::open(root.path())?;
    assert_eq!(host.home(None)?["notifications"], defaults);
    let preferences = json!({"response_needed":"off","completed":"sound","failed":"silent"});
    let set: Request =
        serde_json::from_value(json!({"op":"set_notifications","notifications":preferences}))?;
    let saved = host.dispatch(set)?;
    assert_eq!(saved["notifications"], preferences);
    assert_eq!(saved["response_needed"], 0);
    for invalid in [
        json!({"response_needed":"sound","completed":"silent"}),
        json!({"response_needed":"unknown","completed":"silent","failed":"silent"}),
        json!({"response_needed":true,"completed":"silent","failed":"silent"}),
        json!({"response_needed":"off","completed":"silent","failed":"silent","extra":true}),
    ] {
        assert!(serde_json::from_value::<Request>(
            json!({"op":"set_notifications","notifications":invalid})
        )
        .is_err());
    }
    drop(host);
    host = AppHost::open(root.path())?;
    assert_eq!(host.home(None)?["notifications"], preferences);
    let saved_bytes = fs::read(&path)?;
    let mut written: Value = serde_json::from_slice(&saved_bytes)?;
    written.as_object_mut().unwrap().remove("notifications");
    assert_eq!(written, old);
    // A failed atomic write must not change the in-memory preferences.
    fs::remove_file(&path)?;
    fs::create_dir(&path)?;
    assert!(host
        .dispatch(Request::SetNotifications {
            notifications: NotificationPreferences::default()
        })
        .is_err());
    assert_eq!(host.home(None)?["notifications"], preferences);
    fs::remove_dir(&path)?;
    fs::write(&path, saved_bytes)?;
    Ok(())
}

#[test]
fn notification_snapshot_includes_old_hidden_and_chat_tasks_without_attaching() -> Result<()> {
    let root = tempfile::tempdir()?;
    let mut host = AppHost::open(root.path())?;
    let project = root.path().join("project");
    let chat = root.path().join("chats/old-chat");
    fs::create_dir_all(&project)?;
    fs::create_dir_all(&chat)?;
    let oldest = host.store.create_task("Old hidden task", &project)?;
    let chat_task = host.store.create_task("Old chat", &chat)?;
    for n in 0..55 {
        host.store.create_task(&format!("Recent {n}"), &project)?;
    }
    host.dispatch(Request::SetProjectHidden {
        project: project.clone(),
        hidden: true,
    })?;
    let first = host.home(None)?;
    assert_eq!(first["tasks"].as_array().unwrap().len(), 50);
    // Rows always carry the PR list Swift decodes; the badge scan does not.
    assert!(first["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .all(|t| t["pull_requests"] == serde_json::json!([])));
    assert_eq!(first["notification_tasks"].as_array().unwrap().len(), 57);
    assert!(first["notification_tasks"]
        .as_array()
        .unwrap()
        .iter()
        .all(|t| t["status"].is_null()));
    assert!(!first["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["id"] == oldest.id));
    let second = host.home(Some(first["next_before"].as_i64().unwrap()))?;
    assert_eq!(first["notification_tasks"], second["notification_tasks"]);
    // Change an older project task and chat without opening a task controller.
    let db = rusqlite::Connection::open(root.path().join("tasks.sqlite"))?;
    for id in [oldest.id, chat_task.id] {
        db.execute(
            "UPDATE tasks SET state=?1 WHERE id=?2",
            rusqlite::params![serde_json::to_string(&TaskState::Completed)?, id],
        )?;
    }
    let finished = host.home(None)?;
    for id in [oldest.id, chat_task.id] {
        let state = finished["notification_tasks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["id"] == id)
            .unwrap();
        assert_eq!(state["status"]["kind"], "done");
    }
    host.store.trash_task(oldest.id)?;
    assert!(!host.home(None)?["notification_tasks"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["id"] == oldest.id));
    host.store.restore_task(oldest.id)?;
    assert_eq!(
        host.home(None)?["notification_tasks"],
        finished["notification_tasks"]
    );
    assert!(host.view.is_none());
    assert_eq!(host.runtime.active_task_count(), 0);
    Ok(())
}
