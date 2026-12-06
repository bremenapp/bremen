//! The app's menus and the menu bar item's choices. Commands that the page
//! handles go to it as events; Find has no built-in item for a web view, so
//! its items do too.
use crate::tray::TASK_ITEM;
use crate::update;
use crate::window::{open_task, send_command, show, MAIN};
use tauri::menu::{AboutMetadata, Menu, MenuEvent, MenuItem, SubmenuBuilder};
use tauri::{AppHandle, Emitter, Wry};

// Product decision: a fixed set of shortcuts, all in this menu bar and not
// remappable. The page answers the menu; it reads no keys itself apart from
// the message box's ⌘Return and ⌘. and the question sheet's 1–9, and the
// terminal, which sends the shell every key the menu does not take.
//   ⌘N New Task · ⌘, Settings · ⌘0 Open Task Window · ⌘W Close Window
//   ⌘1–⌘9 the first nine tasks the sidebar shows, by title · ⌘L the message box
//   ⇧⌘[ and ⇧⌘] the previous and next task the sidebar shows · ⌥⌘] the next task that needs the user
//   ⌘K a loaded task by name
//   ⌘\ sidebar · ⌥⌘0 right panel · ⌥⌘1 Plan · ⌥⌘2 Changes · ⌥⌘3 Record · ⌃` Terminal · ⇧⌘B Browser
//   ⌥⌘↓ and ⌥⌘↑ the next and previous changed file
//   ⌘F Find, in the terminal while it has the keyboard · ⌘G and ⇧⌘G next and previous · ⌘E use selection
// None takes a key that macOS or WebKit text editing uses, and menu keys act
// before the input method, so Korean composing keeps its own keys.

// Items whose id the page receives as a command.
const PAGE_COMMANDS: &[&str] = &[
    "newTask",
    "toggleSidebar",
    "togglePane",
    "toggleTerminal",
    "showTeam",
    "showPlan",
    "showChanges",
    "openSettings",
    "openBrowser",
    "focusMessage",
    "previousTask",
    "nextTask",
    "nextTaskNeedingYou",
    "goToTask",
    "nextFile",
    "previousFile",
];
const TASK_KEYS: usize = 9;
const GO: &str = "go";

pub fn build(app: &AppHandle) -> tauri::Result<Menu<Wry>> {
    let item =
        |id: &str, title: &str, key: &str| MenuItem::with_id(app, id, title, true, Some(key));
    let mut app_menu = SubmenuBuilder::new(app, "Bremen")
        .about_with_text("About Bremen", Some(AboutMetadata::default()));
    if update::ENABLED {
        app_menu = app_menu.item(&update::menu_item(app)?);
    }
    let app_menu = app_menu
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
        .item(&item("toggleSidebar", "Sidebar", "CmdOrCtrl+\\")?)
        .item(&item("togglePane", "Right Panel", "CmdOrCtrl+Alt+0")?)
        .item(&item("showTeam", "Team", "CmdOrCtrl+Alt+1")?)
        .item(&item("showPlan", "Plan", "CmdOrCtrl+Alt+2")?)
        .item(&item("showChanges", "Changes", "CmdOrCtrl+Alt+3")?)
        .item(&item(
            "nextFile",
            "Next Changed File",
            "CmdOrCtrl+Alt+Down",
        )?)
        .item(&item(
            "previousFile",
            "Previous Changed File",
            "CmdOrCtrl+Alt+Up",
        )?)
        .item(&item("toggleTerminal", "Terminal", "Ctrl+Backquote")?)
        .item(&item("openBrowser", "Browser", "CmdOrCtrl+Shift+B")?)
        .build()?;
    let mut go = SubmenuBuilder::with_id(app, GO, "Go")
        .item(&item("focusMessage", "Message Box", "CmdOrCtrl+L")?)
        .item(&item("goToTask", "Go to Task…", "CmdOrCtrl+K")?)
        .separator()
        .item(&item("previousTask", "Previous Task", "CmdOrCtrl+Shift+[")?)
        .item(&item("nextTask", "Next Task", "CmdOrCtrl+Shift+]")?)
        .item(&item(
            "nextTaskNeedingYou",
            "Next Task Needing You",
            "CmdOrCtrl+Alt+]",
        )?)
        .separator();
    // Empty and off until the page names the tasks (set_task_titles).
    for n in 1..=TASK_KEYS {
        go = go.item(&MenuItem::with_id(
            app,
            format!("task:{n}"),
            format!("Task {n}"),
            false,
            Some(format!("CmdOrCtrl+{n}")),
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
    } else if id == update::ITEM {
        update::chosen(app);
    } else if PAGE_COMMANDS.contains(&id) {
        send_command(app, id);
    } else if let Some(n) = id
        .strip_prefix("task:")
        .and_then(|n| n.parse::<usize>().ok())
    {
        show(app);
        let _ = app.emit_to(MAIN, "open-shown-task", n);
    } else if let Some(action) = id.strip_prefix("find:") {
        let _ = app.emit_to(MAIN, "find", action);
    } else if let Some(task) = id.strip_prefix(TASK_ITEM).and_then(|t| t.parse().ok()) {
        // The menu bar item's task rows.
        open_task(app, task);
    } else if let Some(item) = id.strip_prefix("context:") {
        let _ = app.emit_to(MAIN, "context-menu", item);
    }
}

/// Names ⌘1–9 after the tasks the sidebar shows, in order; a key with no task
/// is off.
pub fn name_tasks(app: &AppHandle, titles: &[String]) -> tauri::Result<()> {
    let Some(go) = app
        .menu()
        .and_then(|menu| menu.get(GO))
        .and_then(|item| item.as_submenu().cloned())
    else {
        return Ok(());
    };
    for n in 1..=TASK_KEYS {
        let Some(item) = go
            .get(&format!("task:{n}"))
            .and_then(|item| item.as_menuitem().cloned())
        else {
            continue;
        };
        let title = titles.get(n - 1);
        item.set_text(title.map_or_else(|| format!("Task {n}"), String::clone))?;
        item.set_enabled(title.is_some())?;
    }
    Ok(())
}
