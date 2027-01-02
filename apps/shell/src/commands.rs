//! What the page may ask of the shell. The main window's capability grants
//! these commands, event listening, and the title bar's drag and zoom; other
//! plugins are called from here, never from the page.
use crate::window::hide;
use crate::{native, tray};
use app_desktop::Product;
use serde::{Deserialize, Serialize};
use std::fmt::Display;
use std::path::PathBuf;
use std::sync::mpsc;
use tauri::async_runtime::{channel, Sender};
use tauri::ipc::Response;
use tauri::menu::{ContextMenu, IconMenuItem, Menu, MenuItem, PredefinedMenuItem};
use tauri::{AppHandle, LogicalPosition, LogicalSize, Manager, State, Window};
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_opener::OpenerExt;

// Command errors reach the page as their message.
fn text(error: impl Display) -> String {
    error.to_string()
}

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

/// A host request: JSON in, the host's JSON reply out, unchanged. The reply
/// goes to the page as JSON as it is, without a second encoding.
#[tauri::command]
pub async fn core(host: State<'_, Host>, input: String) -> Result<Response, String> {
    let (reply, mut answer) = channel(1);
    host.0
        .send((input, reply))
        .map_err(|_| "The app host stopped".to_owned())?;
    answer
        .recv()
        .await
        .map(Response::new)
        .ok_or_else(|| "The app host stopped".to_owned())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Bootstrap {
    data_directory: PathBuf,
}

/// Where the core keeps its data: `DESKTOP_APP_DATA`, else Application Support.
pub fn data_directory(app: &AppHandle) -> tauri::Result<PathBuf> {
    Ok(match std::env::var_os("DESKTOP_APP_DATA") {
        Some(path) => PathBuf::from(path),
        None => app.path().data_dir()?.join(&Product::current().storage_id),
    })
}

#[tauri::command]
pub fn bootstrap(app: AppHandle) -> Result<Bootstrap, String> {
    Ok(Bootstrap {
        data_directory: data_directory(&app).map_err(text)?,
    })
}

/// The page drew its first frame: show the window, which starts hidden so it
/// never opens blank.
///
/// Returns a task to open that arrived before the page listened.
#[tauri::command]
pub fn ready(app: AppHandle) -> Option<i64> {
    crate::window::page_ready(&app)
}

/// The Dock badge and the menu bar item count tasks waiting for the user;
/// running work keeps the Mac awake and shows in the menu bar item.
#[tauri::command]
pub fn set_status(
    app: AppHandle,
    window: Window,
    activity: State<'_, native::Activity>,
    badge: u64,
    active: bool,
    tasks: tray::Tasks,
    usage: Vec<tray::Usage>,
) {
    let _ = window.set_badge_label((badge > 0).then(|| badge.to_string()));
    activity.set(active);
    tray::update(&app, tasks, usage, badge, active);
}

/// Settings › Show in Menu Bar.
#[tauri::command]
pub fn menu_bar_shown() -> bool {
    tray::shown()
}
#[tauri::command]
pub fn set_menu_bar_shown(app: AppHandle, shown: bool) {
    tray::set_shown(&app, shown);
}

/// The Go menu's ⌘1–9 items take the titles of the tasks the sidebar shows.
#[tauri::command]
pub fn set_task_titles(app: AppHandle, titles: Vec<String>) -> Result<(), String> {
    crate::menu::name_tasks(&app, &titles).map_err(text)
}

/// Split view needs room for two task panes beside the sidebar; one pane
/// returns the window to its usual minimum. A narrower window widens.
#[tauri::command]
pub fn set_split(window: Window, split: bool) -> Result<(), String> {
    let width = if split {
        crate::window::SPLIT_MIN_WIDTH
    } else {
        crate::window::MIN_WIDTH
    };
    let minimum = LogicalSize::new(width, crate::window::MIN_HEIGHT);
    window.set_min_size(Some(minimum)).map_err(text)?;
    let scale = window.scale_factor().map_err(text)?;
    let size = window.inner_size().map_err(text)?.to_logical::<f64>(scale);
    if size.width < width {
        window
            .set_size(LogicalSize::new(width, size.height))
            .map_err(text)?;
    }
    Ok(())
}

/// Links from the page open in the browser; nothing else is opened from text.
#[tauri::command]
pub fn open_url(app: AppHandle, url: String) -> Result<(), String> {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return Err("Only web links open from the page".into());
    }
    app.opener().open_url(url, None::<&str>).map_err(text)
}

/// Shows a file or folder in Finder, or opens a folder in the default source
/// editor or Terminal. Off the main thread, as launching an app can take a while.
#[tauri::command(async)]
pub fn open_path(app: AppHandle, path: String, with: String) -> Result<(), String> {
    let opener = app.opener();
    match with.as_str() {
        "finder" => opener.reveal_item_in_dir(&path).map_err(text),
        name @ ("editor" | "terminal") => {
            let path = crate::preview::folder(&path)?.display().to_string();
            let app = native::named_app(name).ok_or("No source code editor")?;
            opener.open_path(path, Some(app)).map_err(text)
        }
        _ => Err("Unknown app".into()),
    }
}

/// Opens a role's checked preview file: a page in the editor, the rest in its default app.
#[tauri::command(async)]
pub fn open_preview(app: AppHandle, token: String, path: String) -> Result<(), String> {
    let (file, page) = crate::preview::to_open(&token, &path)?;
    let with = if page {
        Some(native::named_app("editor").ok_or("No source code editor")?)
    } else {
        None
    };
    app.opener()
        .open_path(file.display().to_string(), with)
        .map_err(text)
}

/// The token the page's preview addresses use for a workspace folder.
#[tauri::command]
pub fn allow_preview(root: String) -> Result<String, String> {
    crate::preview::allow(&root)
}

#[tauri::command]
pub fn copy_text(text: String) -> Result<(), String> {
    native::pasteboard::write_string(&text)
        .then_some(())
        .ok_or_else(|| "Could not copy to the clipboard.".to_owned())
}

/// The window only hides: closing would drop the page and its state. The first
/// close's notice is remembered.
#[tauri::command]
pub fn hide_window(window: Window, remember: bool) {
    if remember {
        native::defaults::set_flag(native::defaults::CLOSE_NOTICE_SHOWN, true);
    }
    hide(&window);
}

/// Brings the window forward, for a question the page has to ask.
#[tauri::command]
pub fn show_window(app: AppHandle) {
    crate::window::show(&app);
}

/// The page's answer to a quit request: quit after it stopped the core, or
/// decided nothing needed stopping; otherwise keep running.
#[tauri::command]
pub fn end_quit(quit: bool) {
    native::terminate::answer(quit);
}

#[tauri::command]
pub async fn pick_folder(app: AppHandle) -> Option<String> {
    app.dialog()
        .file()
        .set_can_create_directories(false)
        .set_title("Choose a project")
        .blocking_pick_folder()
        .and_then(|path| path.into_path().ok())
        .map(|path| path.display().to_string())
}

#[tauri::command]
pub async fn pick_files(app: AppHandle) -> Vec<String> {
    app.dialog()
        .file()
        .blocking_pick_files()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|path| path.into_path().ok())
        .map(|path| path.display().to_string())
        .collect()
}

#[derive(Deserialize)]
pub struct MenuEntry {
    id: String,
    title: String,
    #[serde(default)]
    separator: bool,
    /// An app whose own icon leads the item: "finder", "editor" or "terminal".
    #[serde(default)]
    app: Option<String>,
}

/// A native menu at a point in the page. Action menus (…) and right-click
/// menus stay system menus. A pick arrives as a `context-menu` event with the
/// item's id; closing the menu without one sends nothing.
#[tauri::command]
pub fn show_menu(window: Window, items: Vec<MenuEntry>, x: f64, y: f64) -> Result<(), String> {
    let app = window.app_handle();
    let menu = Menu::new(app).map_err(text)?;
    for entry in &items {
        let added = if entry.separator {
            PredefinedMenuItem::separator(app).and_then(|item| menu.append(&item))
        } else {
            let id = format!("context:{}", entry.id);
            match entry.app.as_deref().and_then(native::app_icon) {
                Some(icon) => {
                    IconMenuItem::with_id(app, id, &entry.title, true, Some(icon), None::<&str>)
                        .and_then(|item| menu.append(&item))
                }
                None => MenuItem::with_id(app, id, &entry.title, true, None::<&str>)
                    .and_then(|item| menu.append(&item)),
            }
        };
        added.map_err(text)?;
    }
    menu.popup_at(window, LogicalPosition::new(x, y))
        .map_err(text)
}

/// Posts a task notification; a newer one for the same task replaces it.
#[tauri::command]
pub fn notify(task: i64, title: String, body: String, sound: Option<native::notifications::Sound>) {
    native::notifications::post(task, &title, &body, sound);
}

/// The tasks shown to an active app clear their delivered notifications.
#[tauri::command]
pub fn notifications_seen(tasks: Vec<i64>, ask: bool) {
    native::notifications::seen(&tasks, ask);
}

#[derive(Serialize)]
pub struct Pasted {
    paths: Vec<String>,
    // Pasted image data saved to a temporary file, removed after import.
    temporary: bool,
}

/// Files attach; an image attaches only when nothing was copied as text, so
/// text with a picture beside it pastes as text. None means paste as usual.
/// Off the main thread, as a large picture takes a while to convert and save.
#[tauri::command(async)]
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
    let file =
        save_pasted("Image.png", &png).map_err(|e| format!("Couldn't save the image: {e}"))?;
    Ok(Some(Pasted {
        paths: vec![file],
        temporary: true,
    }))
}

// Pasted data waits here, one folder per paste so its file keeps a plain
// name, until Bremen has copied it into its own attachments. The page imports
// a paste as soon as it arrives, so no draft refers to this folder after
// that, in this launch or the next.
const PASTE_PREFIX: &str = "bremen-paste-";
fn paste_root() -> PathBuf {
    std::env::temp_dir().join(format!("{PASTE_PREFIX}{}", std::process::id()))
}

/// Removes this launch's paste root, for pastes still waiting at quit.
pub(crate) fn discard_paste_root() {
    let _ = std::fs::remove_dir_all(paste_root());
}

/// Removes paste roots that launches which crashed or were forced to quit
/// left beside this one. It can be slow, so it runs on its own thread.
pub(crate) fn reap_stale_paste_roots() {
    std::thread::spawn(|| reap_stale(&std::env::temp_dir(), std::process::id(), alive));
}

// Only `ESRCH` means no process has the id. A pid that another live process
// reuses keeps its folder until a later launch, and another running Bremen,
// such as a debug build, shares this temporary folder and keeps its own.
fn alive(pid: libc::pid_t) -> bool {
    // SAFETY: signal 0 sends nothing; it only checks that the pid exists.
    let found = unsafe { libc::kill(pid, 0) } == 0;
    found || std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
}

// Removes `<temp>/bremen-paste-<pid>` folders whose pid is not `own` and not
// alive. Symbolic links, files and other names stay.
fn reap_stale(temp: &std::path::Path, own: u32, alive: impl Fn(libc::pid_t) -> bool) {
    let Ok(entries) = std::fs::read_dir(temp) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(pid) = name
            .to_str()
            .and_then(|name| name.strip_prefix(PASTE_PREFIX))
            // Digits only: `parse` would take a leading `+`.
            .filter(|digits| digits.bytes().all(|b| b.is_ascii_digit()))
            .and_then(|digits| digits.parse::<libc::pid_t>().ok())
            // `kill(0, 0)` would ask about this process group.
            .filter(|&pid| pid > 0 && pid.cast_unsigned() != own)
        else {
            continue;
        };
        // The entry's own type: a symbolic link is not followed.
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) && !alive(pid) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}
pub(crate) fn save_pasted(name: &str, data: &[u8]) -> std::io::Result<String> {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    let folder = paste_root().join(stamp.to_string());
    std::fs::create_dir_all(&folder)?;
    let file = folder.join(name);
    std::fs::write(&file, data)?;
    Ok(file.display().to_string())
}

/// The composer counts lines once for the paste threshold and the file name.
#[tauri::command(async)]
pub fn paste_text(text: String, lines: usize) -> Result<String, String> {
    let unit = if lines == 1 { "line" } else { "lines" };
    save_pasted(&format!("Pasted text, {lines} {unit}.txt"), text.as_bytes())
        .map_err(|e| format!("Couldn't save the pasted text: {e}"))
}

/// The task's browser, made if needed; returns its label. Without an address
/// it offers the task's own development server; with one it opens it, if it is
/// a web page.
#[tauri::command]
pub fn open_browser(
    app: AppHandle,
    task: i64,
    project: String,
    url: Option<String>,
) -> Result<String, String> {
    let data = data_directory(&app).map_err(text)?;
    crate::browser::show(
        &app,
        std::path::Path::new(&project),
        &data,
        task,
        url.as_deref(),
    )
    .map_err(text)
}

/// Where the page draws the browser: a box in the window's points, or none
/// to put it out of sight; `covered` hides it under the page's own layers.
#[tauri::command]
pub fn browser_place(
    app: AppHandle,
    label: String,
    rect: Option<[f64; 4]>,
    covered: bool,
) -> Result<(), String> {
    crate::browser::place(&app, &label, rect, covered).map_err(text)
}

/// Back, forward, reload, or an address typed in the browser's controls.
#[tauri::command]
pub fn browser_go(label: String, action: String, address: Option<String>) -> Result<(), String> {
    let go = match action.as_str() {
        "back" => crate::browser::Go::Back,
        "forward" => crate::browser::Go::Forward,
        "reload" => crate::browser::Go::Reload,
        "address" => crate::browser::Go::Address(address.unwrap_or_default()),
        other => return Err(format!("Unknown browser action {other}")),
    };
    crate::browser::go(&label, go);
    Ok(())
}

/// The main page knows the task title shown in the sidebar.
#[tauri::command]
pub fn browser_note_title(label: String, task: i64, title: String) {
    crate::browser::name_recipient(label, task, title);
}

/// Point: the user picks something on the page to note.
#[tauri::command]
pub fn browser_point(label: String, on: bool) {
    crate::browser::point(&label, on);
}

/// Stops roles in the browser, or lets them back in.
#[tauri::command]
pub fn browser_pause(label: String, paused: bool) {
    crate::browser::pause(&label, paused);
}

/// Moves the browser into a window of its own.
#[tauri::command]
pub fn browser_detach(app: AppHandle, label: String) -> Result<(), String> {
    crate::browser::detach(&app, &label).map_err(text)
}

/// The browser as a picture, to lay in its place under the page's layers.
#[tauri::command(async)]
pub fn browser_picture(label: String) -> Result<tauri::ipc::Response, String> {
    crate::browser::picture(&label)
        .map(tauri::ipc::Response::new)
        .map_err(text)
}

/// Removes a pasted file's folder once it is imported. Only paste folders go.
#[tauri::command(async)]
pub fn discard_pasted(path: String) {
    if let Some(folder) = pasted_folder(&paste_root(), std::path::Path::new(&path)) {
        let _ = std::fs::remove_dir_all(folder);
    }
}

// The paste folder holding `file`: `<root>/<folder>/<file>` with plain names,
// so `..` cannot reach the temporary folder around the paste root.
fn pasted_folder(root: &std::path::Path, file: &std::path::Path) -> Option<PathBuf> {
    use std::path::Component::Normal;
    let parts: Vec<_> = file.strip_prefix(root).ok()?.components().collect();
    match parts[..] {
        [Normal(folder), Normal(_)] => Some(root.join(folder)),
        _ => None,
    }
}

// Screen preferences the native app kept in user defaults, read and written as
// the same keys so they survive the move.
const DEFAULTS: &[&str] = &["seenActivity", "foldedGroups", "tidiedGroups"];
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

/// A System Settings pane: Privacy & Security › Files & Folders, where macOS
/// grants folder access, or Notifications › Bremen.
#[tauri::command]
pub fn open_privacy_settings(app: AppHandle, pane: Option<String>) -> Result<(), String> {
    let url = match pane.as_deref() {
        Some("notifications") => format!(
            "x-apple.systempreferences:com.apple.Notifications-Settings.extension?id={}",
            native::bundle_id().unwrap_or_else(|| app.config().identifier.clone())
        ),
        _ => {
            "x-apple.systempreferences:com.apple.preference.security?Privacy_FilesAndFolders".into()
        }
    };
    app.opener().open_url(url, None::<&str>).map_err(text)
}

/// Settings › Appearance: "light", "dark" or "system".
#[tauri::command]
pub fn appearance() -> &'static str {
    native::appearance::saved()
}
#[tauri::command]
pub fn set_appearance(app: AppHandle, value: String) -> Result<(), String> {
    if !matches!(value.as_str(), "light" | "dark" | "system") {
        return Err("Unknown appearance".into());
    }
    native::appearance::save(&value);
    // A launch pinned to one appearance keeps it; the choice applies next launch.
    if !native::appearance::pinned() {
        let theme = native::appearance::theme(&value);
        app.set_theme(theme);
        // The window's theme event redraws the Dock icon for the Mac's own.
        if let Some(theme) = theme {
            native::dock_icon(theme);
        }
    }
    Ok(())
}

/// Settings › Open at login.
#[tauri::command]
pub fn open_at_login() -> bool {
    native::login_item::on()
}
#[tauri::command]
pub fn set_open_at_login(on: bool) -> Result<bool, String> {
    native::login_item::set(on)?;
    Ok(native::login_item::on())
}

/// Settings › Notifications: "allowed", "denied" or "`not_asked`"; null without
/// a notification center. `ask` asks macOS first.
#[tauri::command]
pub async fn notification_permission(
    ask: bool,
) -> Result<Option<native::notifications::Permission>, String> {
    let (reply, mut answer) = channel(1);
    let done = move |state| {
        let _ = reply.try_send(state);
    };
    if ask {
        native::notifications::ask(done);
    } else {
        native::notifications::permission(done);
    }
    Ok(answer.recv().await.flatten())
}

/// Settings › Advanced: the diagnostics log, shown in Finder, or the folder
/// of task copies (`tasks.workspaces` beside the database), opened in Finder.
#[tauri::command]
pub fn show_app_data(app: AppHandle, what: String) -> Result<(), String> {
    let data = data_directory(&app).map_err(text)?;
    let opener = app.opener();
    match what.as_str() {
        "logs" => opener
            .reveal_item_in_dir(data.join(app_desktop::diagnostics::FILE_NAME))
            .map_err(text),
        "task_copies" => {
            let copies = data.join("tasks.workspaces");
            let folder = if copies.is_dir() { copies } else { data };
            opener
                .open_path(folder.display().to_string(), None::<&str>)
                .map_err(text)
        }
        _ => Err("Unknown folder".into()),
    }
}

#[tauri::command]
pub fn log(text: String) {
    if std::env::var_os("BREMEN_WEB_LOG").is_some() {
        eprintln!("web: {text}");
    }
}

#[cfg(test)]
mod tests {
    use super::{pasted_folder, reap_stale};
    use std::path::Path;

    #[test]
    fn only_a_paste_folder_is_discarded() {
        let root = Path::new("/tmp/bremen-paste-1");
        assert_eq!(
            pasted_folder(root, &root.join("123/shot.png")),
            Some(root.join("123"))
        );
        // A climb out of the paste root, a file at its top, a deeper file or
        // another folder: kept.
        for path in [
            "/tmp/bremen-paste-1/../shot.png",
            "/tmp/bremen-paste-1/123/../../x",
            "/tmp/bremen-paste-1/shot.png",
            "/tmp/bremen-paste-1/123/a/shot.png",
            "/tmp/other/123/shot.png",
        ] {
            assert_eq!(pasted_folder(root, Path::new(path)), None, "{path}");
        }
    }

    #[test]
    fn only_stale_paste_roots_are_reaped() {
        let temp = tempfile::tempdir().expect("temp dir");
        let elsewhere = tempfile::tempdir().expect("temp dir");
        let dir = temp.path();
        let make = |name: &str| {
            std::fs::create_dir_all(dir.join(name).join("1")).expect("folder");
            std::fs::write(dir.join(name).join("1/shot.png"), b"png").expect("file");
        };
        // Pid 7 is dead, 8 is alive and 9 is this launch.
        make("bremen-paste-7");
        let kept = [
            "bremen-paste-8",
            "bremen-paste-9",
            "bremen-paste-",
            "bremen-paste-0",
            "bremen-paste-+7",
            "bremen-paste-7x",
            "bremen-paste-99999999999",
            "xbremen-paste-7",
        ];
        for name in kept {
            make(name);
        }
        std::fs::write(dir.join("bremen-paste-70"), b"file").expect("file");
        std::fs::write(elsewhere.path().join("keep"), b"x").expect("file");
        std::os::unix::fs::symlink(elsewhere.path(), dir.join("bremen-paste-71")).expect("link");

        reap_stale(dir, 9, |pid| pid == 8);

        assert!(!dir.join("bremen-paste-7").exists());
        for name in kept {
            assert!(dir.join(name).join("1/shot.png").exists(), "{name}");
        }
        assert!(dir.join("bremen-paste-70").is_file());
        assert!(dir.join("bremen-paste-71").is_symlink());
        assert!(elsewhere.path().join("keep").exists());
    }
}
