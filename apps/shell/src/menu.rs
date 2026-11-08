//! The menu bar. Commands that the page handles go to it as events; Find has
//! no built-in item for a web view, so its items do too.
use crate::window::{send_command, show, MAIN};
use tauri::menu::{AboutMetadata, Menu, MenuEvent, MenuItem, SubmenuBuilder};
use tauri::{AppHandle, Emitter, Wry};

// Items whose id the page receives as a command. ⌘1–9 are task1…task9. The
// shortcut set is a product decision in apps/web/src/app/shortcuts.ts.
const PAGE_COMMANDS: &[&str] = &[
    "newTask",
    "togglePane",
    "showPlan",
    "showChanges",
    "openSettings",
    "openBrowser",
    "nextNeedingUser",
    "focusMessage",
];
const TASK_KEYS: usize = 9;

pub fn build(app: &AppHandle) -> tauri::Result<Menu<Wry>> {
    let item =
        |id: &str, title: &str, key: &str| MenuItem::with_id(app, id, title, true, Some(key));
    let app_menu = SubmenuBuilder::new(app, "Bremen")
        .about_with_text("About Bremen", Some(AboutMetadata::default()))
        .separator()
        .item(&item("openSettings", "Settings…", "CmdOrCtrl+,")?)
        .separator()
        .services()
        .separator()
        .hide_with_text("Hide Bremen")
        .hide_others()
        .show_all()
        .separator()
        // Every quit, this one included, goes through applicationShouldTerminate:
        // (native.rs), which asks the page first.
        .quit_with_text("Quit Bremen")
        .build()?;
    let file = SubmenuBuilder::new(app, "File")
        .item(&item("newTask", "New Task", "CmdOrCtrl+N")?)
        .separator()
        .item(&item("openWindow", "Open Task Window", "CmdOrCtrl+0")?)
        .close_window_with_text("Close Window")
        .build()?;
    let find = SubmenuBuilder::new(app, "Find")
        .item(&item("find:show", "Find…", "CmdOrCtrl+F")?)
        .item(&item("find:next", "Find Next", "CmdOrCtrl+G")?)
        .item(&item(
            "find:previous",
            "Find Previous",
            "CmdOrCtrl+Shift+G",
        )?)
        .item(&item(
            "find:selection",
            "Use Selection for Find",
            "CmdOrCtrl+E",
        )?)
        .build()?;
    let edit = SubmenuBuilder::new(app, "Edit")
        .undo()
        .redo()
        .separator()
        .cut()
        .copy()
        .paste()
        .select_all()
        .separator()
        .item(&find)
        .build()?;
    let view = SubmenuBuilder::new(app, "View")
        .item(&item("togglePane", "Right Panel", "CmdOrCtrl+Alt+0")?)
        .item(&item("showPlan", "Plan", "CmdOrCtrl+Alt+1")?)
        .item(&item("showChanges", "Changes", "CmdOrCtrl+Alt+2")?)
        .item(&item("openBrowser", "Browser", "CmdOrCtrl+Shift+B")?)
        .build()?;
    let mut go = SubmenuBuilder::new(app, "Go")
        .item(&item(
            "nextNeedingUser",
            "Next Task Needing Response",
            "CmdOrCtrl+Alt+L",
        )?)
        .item(&item("focusMessage", "Message Box", "CmdOrCtrl+L")?)
        .separator();
    for n in 1..=TASK_KEYS {
        go = go.item(&item(
            &format!("task{n}"),
            &format!("Task {n}"),
            &format!("CmdOrCtrl+{n}"),
        )?);
    }
    let go = go.build()?;
    // macOS lists open windows here and keeps Minimize and Zoom on their usual keys.
    let windows = SubmenuBuilder::new(app, "Window")
        .minimize()
        .maximize()
        .separator()
        .bring_all_to_front()
        .build()?;
    Menu::with_items(app, &[&app_menu, &file, &edit, &view, &go, &windows])
}

pub fn handle(app: &AppHandle, event: MenuEvent) {
    let id = event.id().as_ref();
    if id == "openWindow" {
        show(app);
    } else if PAGE_COMMANDS.contains(&id) || is_task_key(id) {
        send_command(app, id);
    } else if let Some(action) = id.strip_prefix("find:") {
        let _ = app.emit_to(MAIN, "find", action);
    } else if let Some(item) = id.strip_prefix("context:") {
        let _ = app.emit_to(MAIN, "context-menu", item);
    }
}

fn is_task_key(id: &str) -> bool {
    id.strip_prefix("task")
        .and_then(|n| n.parse::<usize>().ok())
        .is_some_and(|n| (1..=TASK_KEYS).contains(&n))
}
