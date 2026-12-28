//! The app's life: the one window, its events, and quitting. At launch the
//! paste folders of ended launches go; on exit the browser driver closes
//! before the core stops, and then this launch's paste folder goes. A window
//! whose web content process macOS ended reloads its page.
use crate::{attachments, browser, commands, link, menu, native, preview, signals, tray, update};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use tauri::utils::config::BackgroundThrottlingPolicy;
use tauri::{
    AppHandle, Emitter, LogicalPosition, Manager, RunEvent, TitleBarStyle, WebviewUrl,
    WebviewWindow, WebviewWindowBuilder, Window, WindowEvent,
};

pub const MAIN: &str = "main";
// Product decision: keep the sidebar and settings readable at 820 × 620 points or larger.
pub const MIN_WIDTH: f64 = 820.0;
pub const MIN_HEIGHT: f64 = 620.0;
// Product decision: split view keeps both task panes at their 380-point
// minimum beside the 232-point sidebar.
pub const SPLIT_MIN_WIDTH: f64 = 992.0;

/// The app, for callbacks macOS makes outside any Tauri context.
pub static APP: OnceLock<AppHandle> = OnceLock::new();
static BROWSER: OnceLock<Arc<browser::ShellDriver>> = OnceLock::new();

macro_rules! handlers {
    ($($name:ident),*) => {
        tauri::generate_handler![$(commands::$name),*]
    };
}

pub fn run() {
    let mut builder = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init());
    if update::ENABLED {
        builder = builder.plugin(update::plugin());
    }
    let app = builder
        .manage(commands::Host::start())
        .manage(native::Activity::default())
        .invoke_handler(app_commands!(handlers))
        .register_asynchronous_uri_scheme_protocol(attachments::SCHEME, attachments::serve)
        .register_asynchronous_uri_scheme_protocol(preview::SCHEME, preview::serve)
        .menu(menu::build)
        .on_menu_event(menu::handle)
        .on_web_content_process_terminate(web_content_ended)
        .setup(|app| {
            let _ = APP.set(app.handle().clone());
            // Settings › Appearance, for every window and menu; none follows the Mac.
            app.handle().set_theme(native::appearance::current());
            create(app.handle())?;
            let handle = app.handle().clone();
            // Rust may call from any writer thread. The callback only schedules
            // a refresh in the page; it never reenters the host.
            app_desktop::observe(Some(Arc::new(move |notice| {
                let _ = handle.emit_to(MAIN, "core-changed", notice);
            })));
            // Roles reach the in-app browser through the core.
            let driver = Arc::new(browser::ShellDriver::new(
                app.handle().clone(),
                commands::data_directory(app.handle())?,
            ));
            app_desktop::browser::attach(Some(driver.clone()));
            let _ = BROWSER.set(driver);
            native::notifications::start();
            native::terminate::install();
            commands::reap_stale_paste_roots();
            // `kill` and Ctrl-C quit as a confirmed Quit does.
            let quitting = app.handle().clone();
            signals::install(move |_| quitting.exit(0))?;
            tray::install(app.handle())?;
            if update::ENABLED {
                update::start(app.handle());
            }
            // Show the window even if the page never says it drew.
            let late = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                first_show(&late);
            });
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("the Tauri app must build from its checked-in configuration");
    app.run(|app, event| match event {
        RunEvent::Ready => {
            if let Some(theme) = app.get_window(MAIN).and_then(|w| w.theme().ok()) {
                native::dock_icon(theme);
            }
        }
        // Clicking the Dock icon brings the window back.
        RunEvent::Reopen { .. } => show(app),
        RunEvent::Opened { urls } => {
            for task in urls.iter().filter_map(link::task) {
                open_task(app, task);
            }
        }
        // Every way out ends here, including one that skipped the page's
        // question: stop the core so it ends its CLI children before the
        // process exits.
        RunEvent::Exit => {
            app_desktop::observe(None);
            // A role's browser step waits for this thread; end it first.
            if let Some(driver) = BROWSER.get() {
                driver.close();
            }
            app_desktop::browser::attach(None);
            let _ = app_desktop::request(br#"{"op":"shutdown"}"#);
            // No import reads a pasted file once the core has stopped.
            commands::discard_paste_root();
            update::exiting();
        }
        _ => {}
    });
}

fn create(app: &AppHandle) -> tauri::Result<WebviewWindow> {
    let window = WebviewWindowBuilder::new(app, MAIN, WebviewUrl::App("index.html".into()))
        .title("Bremen")
        .inner_size(1280.0, 800.0)
        .min_inner_size(MIN_WIDTH, MIN_HEIGHT)
        // The sidebar runs under the traffic lights, as in the canvas.
        .title_bar_style(TitleBarStyle::Overlay)
        .hidden_title(true)
        .traffic_light_position(LogicalPosition::new(15.0, 20.0))
        // The page signals when its initial layout is ready.
        .visible(false)
        // A hidden window still reads Home for the Dock badge, notifications
        // and the sleep assertion.
        .background_throttling(BackgroundThrottlingPolicy::Disabled)
        .center()
        // The click that brings the window forward also reaches the page, so
        // its title bar moves the window at once instead of after a second
        // click, as the native title bar does.
        .accept_first_mouse(true)
        .build()?;
    // The window holds the browser's web view beside the page's, so it is no
    // longer a "web view window" to Tauri: look it up as a window.
    let events = window.as_ref().window();
    window.on_window_event(move |event| match event {
        WindowEvent::CloseRequested { api, .. } => {
            // The window only hides: closing would drop the page and its state.
            api.prevent_close();
            if native::defaults::flag(native::defaults::CLOSE_NOTICE_SHOWN) {
                hide(&events);
            } else {
                // The first close says once that work keeps going without the window.
                let _ = events.emit_to(MAIN, "close-requested", ());
            }
        }
        WindowEvent::ThemeChanged(theme) => native::dock_icon(*theme),
        WindowEvent::Focused(focused) => visibility(&events, *focused),
        WindowEvent::Resized(_) => visibility(&events, events.is_focused().unwrap_or(false)),
        // wry 0.57 reports drag positions in points, which tauri-runtime-wry
        // 2.12 labels physical; converting with the scale would halve them on
        // Retina. Points are the page's CSS pixels at zoom 1.
        WindowEvent::DragDrop(
            tauri::DragDropEvent::Enter { position, .. } | tauri::DragDropEvent::Over { position },
        ) => {
            let _ = events.emit_to(MAIN, "drag", serde_json::json!({ "x": position.x, "y": position.y }));
        }
        WindowEvent::DragDrop(tauri::DragDropEvent::Leave) => {
            let _ = events.emit_to(MAIN, "drag", ());
        }
        WindowEvent::DragDrop(tauri::DragDropEvent::Drop { paths, position }) => {
            let mut paths: Vec<String> = paths.iter().map(|p| p.display().to_string()).collect();
            // A picture that is not a file waits in the paste folder until imported.
            let temporary = paths.is_empty();
            let mut error = None;
            if temporary {
                let image = native::pasteboard::dragged_png()
                    .ok_or_else(|| "Drop a file or an image Bremen can read.".to_owned())
                    .and_then(|png| commands::save_pasted("Image.png", &png)
                        .map_err(|e| format!("Couldn’t save the dropped image. {e}")));
                match image {
                    Ok(path) => paths.push(path),
                    Err(reason) => error = Some(reason),
                }
            }
            let _ = events.emit_to(
                MAIN,
                "attach",
                serde_json::json!({ "paths": paths, "temporary": temporary, "error": error, "x": position.x, "y": position.y }),
            );
        }
        _ => {}
    });
    Ok(window)
}

/// macOS ended a window's web content process, under memory pressure or in a
/// crash, and the window went blank. A reload draws it again: the main page
/// opens the host it already has, and the browser loads its page again.
fn web_content_ended(webview: &tauri::Webview) {
    let main = webview.label() == MAIN;
    let window = if main { "main" } else { "browser" };
    app_desktop::diagnostic!("shell", "{window} window web content ended; reloading");
    if let (true, Some(window)) = (main, webview.app_handle().get_window(MAIN)) {
        // The new page starts with one pane and listens again from `ready`.
        let _ = commands::set_split(window, false);
        if let Ok(mut page) = PAGE.lock() {
            *page = Page::Loading(None);
        }
    }
    let _ = webview.reload();
}

static LAST_VISIBILITY: Mutex<Option<(bool, bool)>> = Mutex::new(None);

// Tells the page only when whether the window is open, or whether the app is
// active in it, changed; a live resize sends many window events. A minimized
// window stays open, so its task stays attached, but is not active.
fn visibility(window: &Window, focused: bool) {
    // AppKit counts a minimized window as not visible.
    let minimized = window.is_minimized().unwrap_or(false);
    let visible = minimized || window.is_visible().unwrap_or(false);
    let active = focused && visible && !minimized;
    if let Ok(mut last) = LAST_VISIBILITY.lock() {
        if *last == Some((visible, active)) {
            return;
        }
        *last = Some((visible, active));
    }
    let _ = window.emit_to(
        MAIN,
        "visibility",
        serde_json::json!({ "visible": visible, "active": active }),
    );
}

static SHOWN: AtomicBool = AtomicBool::new(false);
pub fn first_show(app: &AppHandle) {
    if !SHOWN.swap(true, Ordering::Relaxed) {
        show(app);
    }
}

// Before the page listens, a task to open waits here, as from a link that
// launched the app; `ready` hands it to the page.
enum Page {
    Loading(Option<i64>),
    Ready,
}
static PAGE: Mutex<Page> = Mutex::new(Page::Loading(None));

/// Opens a task in the window, from a notification, a link or the menu bar.
/// The page ignores a task that does not exist.
pub fn open_task(app: &AppHandle, task: i64) {
    let Ok(mut page) = PAGE.lock() else { return };
    match &mut *page {
        Page::Loading(waiting) => *waiting = Some(task),
        Page::Ready => {
            drop(page);
            show(app);
            let _ = app.emit_to(MAIN, "open-task", task);
        }
    }
}

/// The page listens now; returns the task that waited for it, if any.
pub fn page_ready(app: &AppHandle) -> Option<i64> {
    let task =
        PAGE.lock().ok().and_then(
            |mut page| match std::mem::replace(&mut *page, Page::Ready) {
                Page::Loading(waiting) => waiting,
                Page::Ready => None,
            },
        );
    // A page macOS reloaded starts out visible; tell it whether the window
    // is. The first page learns it as the window shows.
    if SHOWN.load(Ordering::Relaxed) {
        if let Ok(mut last) = LAST_VISIBILITY.lock() {
            *last = None;
        }
        if let Some(window) = app.get_window(MAIN) {
            visibility(&window, window.is_focused().unwrap_or(false));
        }
    }
    first_show(app);
    task
}

/// Brings the window forward and hands a menu command to the page.
pub fn send_command(app: &AppHandle, name: &str) {
    show(app);
    let _ = app.emit_to(MAIN, "command", name);
}

pub fn show(app: &AppHandle) {
    if let Some(window) = app.get_window(MAIN) {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
        visibility(&window, true);
    }
}

pub fn hide(window: &Window) {
    let _ = window.hide();
    visibility(window, false);
}
