//! What the page may ask of the shell. The main window's capability grants
//! these commands alone; plugins are called from here, never from the page.
use crate::native;
use crate::window::hide;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::mpsc;
use tauri::async_runtime::{channel, Sender};
use tauri::menu::{ContextMenu, Menu, MenuItem, PredefinedMenuItem};
use tauri::{AppHandle, LogicalPosition, Manager, State, WebviewWindow};
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_opener::OpenerExt;

type Job = (String, Sender<String>);

/// One thread enters the host, in the order requests arrive, so neither SQLite
/// nor shutdown blocks the window's run loop.
pub struct Host(mpsc::Sender<Job>);
impl Host {
    pub fn start() -> Self {
        let (jobs, inbox) = mpsc::channel::<Job>();
        std::thread::Builder::new()
            .name("bremen-host".into())
            .spawn(move || {
                for (input, reply) in inbox {
                    let _ = reply.blocking_send(app_desktop::request(input.as_bytes()));
                }
            })
            .expect("the host thread must start");
        Self(jobs)
    }
}

/// A host request: JSON in, the host's JSON reply out, unchanged.
#[tauri::command]
pub async fn core(host: State<'_, Host>, input: String) -> Result<String, String> {
    let (reply, mut answer) = channel(1);
    host.0
        .send((input, reply))
        .map_err(|_| "The app host stopped".to_owned())?;
    answer
        .recv()
        .await
        .ok_or_else(|| "The app host stopped".to_owned())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Bootstrap {
    data_directory: PathBuf,
    product_name: String,
}

/// Where the core keeps its data: `DESKTOP_APP_DATA`, else Application Support.
#[tauri::command]
pub fn bootstrap() -> Result<Bootstrap, String> {
    #[derive(Deserialize)]
    struct Product {
        display_name: String,
        storage_id: String,
    }
    let product: Product = serde_json::from_str(app_desktop::PRODUCT).map_err(|e| e.to_string())?;
    let data_directory = match std::env::var_os("DESKTOP_APP_DATA") {
        Some(path) => PathBuf::from(path),
        None => std::env::var_os("HOME")
            .map(PathBuf::from)
            .ok_or("HOME is not set")?
            .join("Library/Application Support")
            .join(product.storage_id),
    };
    Ok(Bootstrap {
        data_directory,
        product_name: product.display_name,
    })
}

/// The page drew its first frame: show the window, which starts hidden so it
/// never opens blank.
#[tauri::command]
pub fn ready(app: AppHandle) {
    crate::window::first_show(&app);
}

/// The Dock badge counts tasks waiting for the user; running work keeps the Mac awake.
#[tauri::command]
pub fn set_status(
    window: WebviewWindow,
    activity: State<'_, native::Activity>,
    badge: u64,
    active: bool,
) {
    let _ = window.set_badge_label((badge > 0).then(|| badge.to_string()));
    activity.set(active);
}

/// Links from the page open in the browser; nothing else is opened from text.
#[tauri::command]
pub fn open_url(app: AppHandle, url: String) -> Result<(), String> {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return Err("Only web links open from the page".into());
    }
    app.opener()
        .open_url(url, None::<&str>)
        .map_err(|e| e.to_string())
}

/// Opens a file or folder: in Finder, the default source editor, Terminal or the default app.
#[tauri::command]
pub fn open_path(app: AppHandle, path: String, with: Option<String>) -> Result<(), String> {
    match with.as_deref() {
        Some("finder") => app
            .opener()
            .reveal_item_in_dir(&path)
            .map_err(|e| e.to_string()),
        Some("editor") => native::open_with_editor(&path),
        Some("terminal") => app
            .opener()
            .open_path(&path, Some("Terminal"))
            .map_err(|e| e.to_string()),
        _ => app
            .opener()
            .open_path(&path, None::<&str>)
            .map_err(|e| e.to_string()),
    }
}

#[tauri::command]
pub fn copy_text(text: String) {
    native::pasteboard::write_string(&text);
}

/// The window only hides: closing would drop the page and its state. The first
/// close's notice is remembered.
#[tauri::command]
pub fn hide_window(window: WebviewWindow, remember: bool) {
    if remember {
        native::defaults::set_flag("closeNoticeShown", true);
    }
    hide(&window);
}

/// Quit after the page stopped the core, or decided nothing needed stopping.
#[tauri::command]
pub fn exit_app(app: AppHandle) {
    native::terminate::confirm();
    app.exit(0);
}

#[tauri::command]
pub async fn pick_folder(app: AppHandle) -> Option<String> {
    let (send, mut receive) = channel(1);
    app.dialog()
        .file()
        .set_can_create_directories(false)
        .set_title("Choose a project")
        .pick_folder(move |path| {
            let _ = send.blocking_send(
                path.and_then(|p| p.into_path().ok())
                    .map(|p| p.display().to_string()),
            );
        });
    receive.recv().await.flatten()
}

#[tauri::command]
pub async fn pick_files(app: AppHandle) -> Vec<String> {
    let (send, mut receive) = channel(1);
    app.dialog().file().pick_files(move |paths| {
        let paths = paths
            .unwrap_or_default()
            .into_iter()
            .filter_map(|p| p.into_path().ok());
        let _ = send.blocking_send(paths.map(|p| p.display().to_string()).collect::<Vec<_>>());
    });
    receive.recv().await.unwrap_or_default()
}

#[derive(Deserialize)]
pub struct MenuEntry {
    id: String,
    title: String,
    #[serde(default)]
    separator: bool,
}

/// A native menu at a point in the page. Action menus (…) and right-click
/// menus stay system menus. A pick arrives as a `context-menu` event with the
/// item's id; closing the menu without one sends nothing.
#[tauri::command]
pub fn show_menu(
    window: WebviewWindow,
    items: Vec<MenuEntry>,
    x: f64,
    y: f64,
) -> Result<(), String> {
    let app = window.app_handle();
    let menu = Menu::new(app).map_err(|e| e.to_string())?;
    for entry in &items {
        if entry.separator {
            menu.append(&PredefinedMenuItem::separator(app).map_err(|e| e.to_string())?)
                .map_err(|e| e.to_string())?;
        } else {
            let item = MenuItem::with_id(
                app,
                format!("context:{}", entry.id),
                &entry.title,
                true,
                None::<&str>,
            )
            .map_err(|e| e.to_string())?;
            menu.append(&item).map_err(|e| e.to_string())?;
        }
    }
    menu.popup_at(window.as_ref().window(), LogicalPosition::new(x, y))
        .map_err(|e| e.to_string())
}

/// Posts a task notification; a newer one for the same task replaces it.
#[tauri::command]
pub fn notify(task: i64, title: String, body: String, sound: bool) {
    native::notifications::post(task, &title, &body, sound);
}

/// The task shown to an active app clears its delivered notification.
#[tauri::command]
pub fn notifications_seen(task: Option<i64>, ask: bool) {
    native::notifications::seen(task, ask);
}

#[derive(Serialize)]
pub struct Pasted {
    paths: Vec<String>,
    // Pasted image data saved to a temporary file, removed after import.
    temporary: bool,
}

/// Files attach; an image attaches only when nothing was copied as text, so
/// text with a picture beside it pastes as text. None means paste as usual.
#[tauri::command]
pub fn paste_attachments() -> Result<Option<Pasted>, String> {
    let files = native::pasteboard::file_paths();
    if !files.is_empty() {
        return Ok(Some(Pasted {
            paths: files,
            temporary: false,
        }));
    }
    let Some(png) = native::pasteboard::image_png() else {
        return Ok(None);
    };
    let folder = std::env::temp_dir().join(format!("bremen-paste-{}", std::process::id()));
    std::fs::create_dir_all(&folder).map_err(|e| format!("Couldn't save the image: {e}"))?;
    let file = folder.join(format!(
        "Image-{}.png",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or_default()
    ));
    std::fs::write(&file, png).map_err(|e| format!("Couldn't save the image: {e}"))?;
    Ok(Some(Pasted {
        paths: vec![file.display().to_string()],
        temporary: true,
    }))
}

// Screen preferences the native app kept in user defaults, read and written as
// the same keys so they survive the move.
const DEFAULTS: &[&str] = &["seenActivity", "foldedGroups"];
#[tauri::command]
pub fn defaults_get(key: String) -> Option<String> {
    DEFAULTS
        .contains(&key.as_str())
        .then(|| native::defaults::data(&key))
        .flatten()
}
#[tauri::command]
pub fn defaults_set(key: String, value: String) {
    if DEFAULTS.contains(&key.as_str()) {
        native::defaults::set_data(&key, &value);
    }
}

/// Privacy & Security › Files & Folders, where macOS grants folder access.
#[tauri::command]
pub fn open_privacy_settings(app: AppHandle) -> Result<(), String> {
    app.opener()
        .open_url(
            "x-apple.systempreferences:com.apple.preference.security?Privacy_FilesAndFolders",
            None::<&str>,
        )
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn log(text: String) {
    if std::env::var_os("BREMEN_WEB_LOG").is_some() {
        eprintln!("web: {text}");
    }
}
