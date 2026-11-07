//! The menu bar. Commands that the page handles go to it as events; Find has
//! no built-in item for a web view, so its items do too.
use crate::window::{show, MAIN};
use tauri::menu::{
    AboutMetadata, Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu, SubmenuBuilder,
};
use tauri::{AppHandle, Emitter, Wry};

pub fn build(app: &AppHandle) -> tauri::Result<Menu<Wry>> {
    let item =
        |id: &str, title: &str, key: Option<&str>| MenuItem::with_id(app, id, title, true, key);
    let app_menu = SubmenuBuilder::new(app, "Bremen")
        .item(&PredefinedMenuItem::about(
            app,
            Some("About Bremen"),
            Some(AboutMetadata::default()),
        )?)
        .separator()
        .item(&item("settings", "Settings…", Some("CmdOrCtrl+,"))?)
        .separator()
        .item(&PredefinedMenuItem::services(app, None)?)
        .separator()
        .item(&PredefinedMenuItem::hide(app, Some("Hide Bremen"))?)
        .item(&PredefinedMenuItem::hide_others(app, None)?)
        .item(&PredefinedMenuItem::show_all(app, None)?)
        .separator()
        // Quitting asks first while work runs, so this is the page's command.
        .item(&item("quit", "Quit Bremen", Some("CmdOrCtrl+Q"))?)
        .build()?;
    let file = SubmenuBuilder::new(app, "File")
        .item(&item("newTask", "New Task", Some("CmdOrCtrl+N"))?)
        .separator()
        .item(&item(
            "openWindow",
            "Open Task Window",
            Some("CmdOrCtrl+0"),
        )?)
        .item(&PredefinedMenuItem::close_window(
            app,
            Some("Close Window"),
        )?)
        .build()?;
    let find = Submenu::with_items(
        app,
        "Find",
        true,
        &[
            &item("find:show", "Find…", Some("CmdOrCtrl+F"))?,
            &item("find:next", "Find Next", Some("CmdOrCtrl+G"))?,
            &item("find:previous", "Find Previous", Some("CmdOrCtrl+Shift+G"))?,
            &item(
                "find:selection",
                "Use Selection for Find",
                Some("CmdOrCtrl+E"),
            )?,
        ],
    )?;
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
        .item(&item("togglePane", "Right Panel", Some("CmdOrCtrl+Alt+0"))?)
        .build()?;
    // macOS lists open windows here and keeps Minimize and Zoom on their usual keys.
    let windows = SubmenuBuilder::new(app, "Window")
        .minimize()
        .maximize()
        .separator()
        .item(&PredefinedMenuItem::bring_all_to_front(app, None)?)
        .build()?;
    Menu::with_items(app, &[&app_menu, &file, &edit, &view, &windows])
}

pub fn handle(app: &AppHandle, event: MenuEvent) {
    let id = event.id().as_ref();
    match id {
        "openWindow" => show(app),
        "newTask" | "togglePane" | "settings" | "quit" => {
            show(app);
            let name = if id == "settings" { "openSettings" } else { id };
            let _ = app.emit_to(MAIN, "command", name);
        }
        _ => {
            if let Some(action) = id.strip_prefix("find:") {
                let _ = app.emit_to(MAIN, "find", action);
            } else if let Some(item) = id.strip_prefix("context:") {
                let _ = app.emit_to(MAIN, "context-menu", item);
            }
        }
    }
}
