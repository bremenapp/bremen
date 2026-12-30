use super::*;
use app_core::TaskState;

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
    host.update_project_preferences(&project, |p| p.hidden = true)?;
    let first = host.home(None)?;
    assert_eq!(first["tasks"].as_array().unwrap().len(), 50);
    assert_eq!(first["notification_tasks"].as_array().unwrap().len(), 57);
    assert!(first["notification_tasks"]
        .as_array()
        .unwrap()
        .iter()
        .all(|t| t.get("status").is_none()
            && t.get("limit").is_none()
            && t.get("title").is_none()));
    assert!(!first["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["id"] == oldest.id));
    let before = first["next_before"].as_i64().unwrap();
    let second = host.home(Some(before))?;
    let folders = host.dispatch(Request::TaskFolders { before })?;
    assert_eq!(folders.as_object().unwrap().len(), 7);
    assert_eq!(folders[oldest.id.to_string()], json!(oldest.workspace));
    let page = host.dispatch(Request::OlderTasks { before })?;
    let single = host.dispatch(Request::ListedTask { task_id: oldest.id })?;
    assert_eq!(single, page["tasks"][6]);
    assert!(host
        .dispatch(Request::ListedTask { task_id: 999 })?
        .is_null());
    assert_eq!(
        page,
        json!({"tasks": second["tasks"], "next_before": second["next_before"]})
    );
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
    assert!(host.views.is_empty());
    assert_eq!(host.runtime.active_task_count(), 0);
    Ok(())
}

#[test]
fn notification_defaults_and_saved_preferences_remain_readable_without_a_mutation_request(
) -> Result<()> {
    let root = tempfile::tempdir()?;
    let mut host = AppHost::open(root.path())?;
    let defaults = json!({"response_needed":"sound","completed":"sound","failed":"silent"});
    assert_eq!(host.home(None)?["notifications"], defaults);
    host.save_settings(&host.settings)?;
    host.dispatch(Request::Shutdown {})?;
    drop(host);
    let path = root.path().join("settings.json");
    let mut saved: Value = serde_json::from_slice(&fs::read(&path)?)?;
    saved.as_object_mut().unwrap().remove("notifications");
    fs::write(&path, serde_json::to_vec(&saved)?)?;
    let mut host = AppHost::open(root.path())?;
    assert_eq!(host.home(None)?["notifications"], defaults);
    host.dispatch(Request::Shutdown {})?;
    drop(host);
    let preferences = json!({"response_needed":"off","completed":"sound","failed":"silent"});
    saved["notifications"] = preferences.clone();
    fs::write(&path, serde_json::to_vec(&saved)?)?;
    let host = AppHost::open(root.path())?;
    assert_eq!(host.home(None)?["notifications"], preferences);
    assert_eq!(serde_json::from_slice::<Value>(&fs::read(path)?)?, saved);
    Ok(())
}
