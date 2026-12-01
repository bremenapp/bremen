//! A project's browser and its state. It applies the core's rules to
//! `WebKit`: a profile per project, frames that load only web pages, new
//! windows opened in place, and downloads in Bremen's folder for the project.
//!
//! Product decision: the browser is a child web view of the main window, so it
//! opens in a task's column (E49). This needs Tauri's `unstable` feature, pinned
//! in Cargo.toml: `Window::add_child` makes it, `Webview::set_bounds`,
//! `set_zoom`, `hide` and `show` place it, and `Webview::reparent` with
//! `Window::builder` moves it into a window of its own and back. With the
//! child, Tauri no longer counts "main" as a web view window, so the shell
//! finds it with `get_window`. Bremen's capability names the main web view,
//! not the window, so the browser's pages reach no command; the tests below
//! check that.
use super::chrome;
use anyhow::{Context, Result};
use app_desktop::browser;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use tauri::utils::config::BackgroundThrottlingPolicy;
use tauri::webview::{DownloadEvent, NewWindowResponse, PageLoadEvent};
use tauri::{
    AppHandle, LogicalPosition, LogicalSize, Manager, Webview, WebviewBuilder, WebviewUrl, Window,
    WindowEvent,
};

pub struct Tab {
    pub label: String,
    /// One step at a time, from any task of the project.
    pub busy: Mutex<()>,
}

static TABS: LazyLock<Mutex<HashMap<String, Arc<Tab>>>> = LazyLock::new(Mutex::default);
/// Projects whose roles the user paused in the browser. The pause belongs to
/// the project, not the browser: closing the browser keeps it until the user
/// resumes, so roles cannot open the browser again on their own.
static PAUSED: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Mutex::default);

/// Why a role's step stops while the user has paused roles.
pub const PAUSED_ERROR: &str =
    "The user paused roles in the browser. Don't retry; say what you were doing and wait for the user.";

// Product decision: roles see pages 1200 × 820 points, a laptop-sized page.
// In a task's column the page keeps that width and is drawn smaller.
pub const DESKTOP_WIDTH: f64 = 1200.0;
const DESKTOP_HEIGHT: f64 = 820.0;

fn label(project: &Path) -> String {
    let id = browser::profile(project);
    let hex = u64::from_be_bytes(id[..8].try_into().expect("a profile ID has 16 bytes"));
    format!("browser-{hex:016x}")
}

fn own_window(label: &str) -> String {
    format!("{label}-window")
}

pub fn find(label: &str) -> Option<Arc<Tab>> {
    TABS.lock().ok()?.get(label).cloned()
}

pub fn existing(project: &Path) -> Option<Arc<Tab>> {
    find(&label(project))
}

/// The user paused roles in the project's browser.
pub fn paused(project: &Path) -> bool {
    is_paused(&label(project))
}

pub fn is_paused(label: &str) -> bool {
    PAUSED.lock().is_ok_and(|paused| paused.contains(label))
}

/// Stops roles in the project's browser, or lets them back in.
pub fn set_paused(label: &str, paused: bool) {
    if let Ok(mut set) = PAUSED.lock() {
        if paused {
            set.insert(label.to_owned());
        } else {
            set.remove(label);
        }
    }
}

/// The project's browser, made out of sight if it is not there.
pub fn open(app: &AppHandle, project: &Path, data: &Path) -> Result<Arc<Tab>> {
    if objc2_foundation::MainThreadMarker::new().is_some() {
        return open_here(app, project, data);
    }
    // Roles of different tasks open from their own threads. Opening on the
    // main thread, as the user's Open does, finds a window another call is
    // still building instead of building a second one with the same label.
    let (sent, reply) = std::sync::mpsc::sync_channel(1);
    let (handle, project, data) = (app.clone(), project.to_owned(), data.to_owned());
    app.run_on_main_thread(move || {
        let _ = sent.send(open_here(&handle, &project, &data));
    })?;
    reply.recv().context("The browser window could not open")?
}

fn open_here(app: &AppHandle, project: &Path, data: &Path) -> Result<Arc<Tab>> {
    let label = label(project);
    if let (Some(tab), Some(_)) = (find(&label), app.get_webview(&label)) {
        return Ok(tab);
    }
    let downloads = data
        .join("Browser Downloads")
        .join(&label["browser-".len()..]);
    let main = app
        .get_window(crate::window::MAIN)
        .context("The main window is closed")?;
    let webview = main
        .add_child(
            builder(app, &label, project, downloads)?,
            parked(&main),
            LogicalSize::new(DESKTOP_WIDTH, DESKTOP_HEIGHT),
        )
        .context("Couldn't open the browser")?;
    let tab = Arc::new(Tab {
        label: label.clone(),
        busy: Mutex::new(()),
    });
    TABS.lock()
        .map_err(|_| anyhow::anyhow!("The browser state is unavailable"))?
        .insert(label, tab.clone());
    chrome::attach(&webview, project);
    Ok(tab)
}

/// The user opens the task's browser: it offers the task's server, and opens
/// an address only if it is a web page. The page places it in the task's
/// column; a browser in its own window comes forward instead.
pub fn show(
    app: &AppHandle,
    project: &Path,
    data: &Path,
    task: i64,
    url: Option<&str>,
) -> Result<String> {
    let url = url
        .map(|url| {
            browser::allowed_url(url)?;
            url.parse::<tauri::Url>()
                .context("The address is not a URL")
        })
        .transpose()?;
    let tab = open(app, project, data)?;
    let webview = app.get_webview(&tab.label).context("The browser closed")?;
    chrome::home(&tab.label, app_desktop::task_port::home(task), task);
    if let Some(url) = url {
        webview.navigate(url)?;
    }
    if let Some(window) = app.get_window(&own_window(&tab.label)) {
        window.show()?;
        window.set_focus()?;
    }
    Ok(tab.label.clone())
}

/// Out of sight in the main window: past its right edge, at the size roles
/// see, still drawn so a role's screenshot and timers work.
fn parked(main: &Window) -> LogicalPosition<f64> {
    let width = main
        .inner_size()
        .ok()
        .zip(main.scale_factor().ok())
        .map_or(4000.0, |(size, scale)| size.to_logical::<f64>(scale).width);
    LogicalPosition::new(width + 100.0, 0.0)
}

/// Where the page wants the browser: a box in the main window's points, or
/// none to put it out of sight. `covered` hides it while something of the page
/// lies over the box. A browser in its own window stays there.
pub fn place(app: &AppHandle, label: &str, rect: Option<[f64; 4]>, covered: bool) -> Result<()> {
    let webview = app.get_webview(label).context("The browser closed")?;
    if webview.window().label() != crate::window::MAIN {
        return Ok(());
    }
    match rect {
        Some(_) if covered => webview.hide()?,
        Some([x, y, width, height]) => {
            webview.set_bounds(bounds(
                LogicalPosition::new(x, y),
                LogicalSize::new(width, height),
            ))?;
            webview.set_zoom((width / DESKTOP_WIDTH).min(1.0))?;
            webview.show()?;
        }
        None => park(&webview)?,
    }
    Ok(())
}

fn bounds(position: LogicalPosition<f64>, size: LogicalSize<f64>) -> tauri::Rect {
    tauri::Rect {
        position: position.into(),
        size: size.into(),
    }
}

fn park(webview: &Webview) -> Result<()> {
    let main = webview.window();
    webview.set_zoom(1.0)?;
    webview.set_bounds(bounds(
        parked(&main),
        LogicalSize::new(DESKTOP_WIDTH, DESKTOP_HEIGHT),
    ))?;
    webview.show()?;
    Ok(())
}

/// Moves the browser into a window of its own, page and all, with `AppKit`
/// controls. Closing that window brings it back to the main window.
pub fn detach(app: &AppHandle, label: &str) -> Result<()> {
    let webview = app.get_webview(label).context("The browser closed")?;
    let name = own_window(label);
    if let Some(window) = app.get_window(&name) {
        window.set_focus()?;
        return Ok(());
    }
    let title = chrome::project(label)
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
        .unwrap_or_else(|| "Browser".into());
    let window = Window::builder(app, &name)
        .title(&title)
        .inner_size(DESKTOP_WIDTH, DESKTOP_HEIGHT)
        .min_inner_size(480.0, 360.0)
        .build()
        .context("Couldn't open the browser's window")?;
    webview.reparent(&window)?;
    webview.set_zoom(1.0)?;
    // Right after the move the window reports the web view's old size, so
    // the bounds come from the size the window was built with.
    let size = LogicalSize::new(DESKTOP_WIDTH, DESKTOP_HEIGHT);
    webview.set_bounds(bounds(LogicalPosition::new(0.0, 0.0), size))?;
    webview.set_auto_resize(true)?;
    webview.show()?;
    chrome::install(&window, label);
    let owner = app.clone();
    let docked = label.to_owned();
    window.on_window_event(move |event| {
        if let WindowEvent::CloseRequested { api, .. } = event {
            api.prevent_close();
            if let Err(error) = dock(&owner, &docked) {
                app_desktop::diagnostic!("shell", "could not bring the browser back: {error}");
            }
        }
    });
    Ok(())
}

/// Brings the browser back from its own window, out of sight until a column
/// shows it.
fn dock(app: &AppHandle, label: &str) -> Result<()> {
    let main = app
        .get_window(crate::window::MAIN)
        .context("The main window is closed")?;
    if let Some(webview) = app.get_webview(label) {
        webview.set_auto_resize(false)?;
        webview.reparent(&main)?;
        park(&webview)?;
    }
    chrome::uninstall(label);
    if let Some(window) = app.get_window(&own_window(label)) {
        window.destroy()?;
    }
    Ok(())
}

/// Closes the browser, for Clear Browsing Data.
pub fn close(app: &AppHandle, label: &str) -> Result<()> {
    if let Some(window) = app.get_window(&own_window(label)) {
        window.destroy()?;
    }
    if let Some(webview) = app.get_webview(label) {
        webview.close()?;
    }
    chrome::forget(label);
    if let Ok(mut tabs) = TABS.lock() {
        tabs.remove(label);
    }
    chrome::closed(label);
    Ok(())
}

fn builder(
    app: &AppHandle,
    label: &str,
    project: &Path,
    downloads: PathBuf,
) -> Result<WebviewBuilder<tauri::Wry>> {
    let opener = app.clone();
    let opened = label.to_owned();
    let started = Mutex::new(browser::Downloads::default());
    Ok(WebviewBuilder::new(
        label,
        WebviewUrl::External("about:blank".parse().context("about:blank")?),
    )
    // A browser out of sight still draws, so roles' screenshots and timers work.
    .background_throttling(BackgroundThrottlingPolicy::Disabled)
    // Each project keeps its own logins and cookies, apart from the user's
    // own browser and from other projects.
    .data_store_identifier(browser::profile(project))
    .initialization_script(include_str!("console.js"))
    // Every frame loads only web pages: no file:, no other schemes.
    .on_navigation(|url| browser::loads(url.as_str()))
    // A page's new windows open in this one.
    .on_new_window(move |url, _| {
        if browser::loads(url.as_str()) {
            if let Some(webview) = opener.get_webview(&opened) {
                let _ = webview.navigate(url);
            }
        }
        NewWindowResponse::Deny
    })
    .on_page_load(move |webview, payload| {
        if payload.event() == PageLoadEvent::Finished {
            chrome::loaded(&webview);
        }
    })
    // Downloads land in Bremen's folder for this project, never in a worktree
    // or the user's folders. WebKit reports where a download went only when it
    // starts, so its destination is kept by URL, in request order, until it
    // finishes.
    .on_download(move |webview, event| match event {
        DownloadEvent::Requested { url, destination } => {
            let mut started = started
                .lock()
                .expect("Download destinations must not be poisoned");
            if std::fs::create_dir_all(&downloads).is_ok() {
                let suggested = destination
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                *destination = started.start(url.to_string(), &downloads, &suggested);
                true
            } else {
                chrome::download_failed(webview.label(), Some(destination));
                started.keep(url.to_string(), destination.clone());
                false
            }
        }
        DownloadEvent::Finished { url, path, success } => {
            let saved = started
                .lock()
                .expect("Download destinations must not be poisoned")
                .finish(url.as_str());
            let path = path.or(saved);
            match (success, path) {
                (true, Some(path)) => chrome::downloaded(webview.label(), &path),
                (true, None) => {}
                (false, path) => chrome::download_failed(webview.label(), path.as_deref()),
            }
            true
        }
        _ => true,
    }))
}

impl Tab {
    pub fn paused(&self) -> bool {
        is_paused(&self.label)
    }
}

#[cfg(test)]
mod tests {
    use tauri::ipc::{CallbackFn, InvokeBody};
    use tauri::test::{get_ipc_response, mock_builder, INVOKE_KEY};
    use tauri::webview::InvokeRequest;
    use tauri::{LogicalPosition, LogicalSize, WebviewBuilder, WebviewUrl, WebviewWindowBuilder};

    /// The pause belongs to the project, so a closed browser keeps it.
    #[test]
    fn a_pause_lasts_until_the_user_resumes() {
        let project = std::path::Path::new("/tmp/paused-project");
        let label = super::label(project);
        assert!(!super::paused(project));
        super::set_paused(&label, true);
        assert!(super::paused(project));
        super::set_paused(&label, false);
        assert!(!super::paused(project));
    }

    /// Every capability names the main web view alone, never a window (which
    /// would reach the browser web view inside it) and never a remote page.
    #[test]
    fn capabilities_name_the_main_web_view_only() {
        let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/capabilities");
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            let text = std::fs::read_to_string(&path).unwrap();
            let capability: serde_json::Value = serde_json::from_str(&text).unwrap();
            assert_eq!(
                capability["webviews"],
                serde_json::json!(["main"]),
                "{path:?}"
            );
            assert!(capability.get("windows").is_none(), "{path:?}");
            assert!(capability.get("remote").is_none(), "{path:?}");
        }
    }

    // Stands in for Bremen's `log` command: the app's capabilities allow it
    // by name, so only the calling web view decides the answer.
    #[tauri::command]
    fn log() {}

    fn call(url: &str) -> InvokeRequest {
        InvokeRequest {
            cmd: "log".into(),
            callback: CallbackFn(0),
            error: CallbackFn(1),
            url: url.parse().unwrap(),
            body: InvokeBody::default(),
            headers: tauri::http::HeaderMap::default(),
            invoke_key: INVOKE_KEY.to_owned(),
        }
    }

    // `get_ipc_response` takes anything that holds a web view; a bare
    // `Webview` does not say it holds itself.
    struct Held(tauri::Webview<tauri::test::MockRuntime>);
    impl AsRef<tauri::Webview<tauri::test::MockRuntime>> for Held {
        fn as_ref(&self) -> &tauri::Webview<tauri::test::MockRuntime> {
            &self.0
        }
    }

    /// The browser web view sits in the main window, yet Bremen's commands
    /// refuse it, whether its page is a web page or claims the app's origin.
    #[test]
    fn bremen_commands_refuse_the_browser_web_view() {
        let app = mock_builder()
            .invoke_handler(tauri::generate_handler![log])
            .build(tauri::generate_context!(test = true))
            .unwrap();
        let main = WebviewWindowBuilder::new(&app, "main", WebviewUrl::default())
            .build()
            .unwrap();
        let page = "http://localhost:5173/";
        let browser = Held(
            main.as_ref()
                .window()
                .add_child(
                    WebviewBuilder::new(
                        "browser-0000000000000000",
                        WebviewUrl::External(page.parse().unwrap()),
                    ),
                    LogicalPosition::new(0.0, 0.0),
                    LogicalSize::new(400.0, 300.0),
                )
                .unwrap(),
        );
        let app_page = "tauri://localhost/";
        assert!(get_ipc_response(&main, call(app_page)).is_ok());
        assert!(get_ipc_response(&browser, call(app_page)).is_err());
        assert!(get_ipc_response(&browser, call(page)).is_err());
        assert!(get_ipc_response(&main, call(page)).is_err());
    }
}
