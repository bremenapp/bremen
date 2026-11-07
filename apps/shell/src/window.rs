//! The app's life: the one window, its events, and quitting.
use crate::{commands, menu, native};
use std::sync::Arc;
use tauri::utils::config::BackgroundThrottlingPolicy;
use tauri::{
    Emitter, LogicalPosition, Manager, RunEvent, TitleBarStyle, WebviewUrl, WebviewWindow,
    WebviewWindowBuilder, WindowEvent,
};

pub const MAIN: &str = "main";

pub fn run() {
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .manage(commands::Host::start())
        .manage(native::Activity::default())
        .invoke_handler(tauri::generate_handler![
            commands::core,
            commands::bootstrap,
            commands::ready,
            commands::set_status,
            commands::open_url,
            commands::open_path,
            commands::copy_text,
            commands::hide_window,
            commands::exit_app,
            commands::pick_folder,
            commands::pick_files,
            commands::show_menu,
            commands::notify,
            commands::notifications_seen,
            commands::paste_attachments,
            commands::defaults_get,
            commands::defaults_set,
            commands::open_privacy_settings,
            commands::log,
        ])
        .menu(menu::build)
        .on_menu_event(menu::handle)
        .setup(|app| {
            create(app.handle())?;
            let handle = app.handle().clone();
            // Rust may call from any writer thread. The callback only schedules
            // a refresh in the page; it never reenters the host.
            app_desktop::observe(Some(Arc::new(move |scopes| {
                let _ = handle.emit_to(MAIN, "core-changed", scopes);
            })));
            native::notifications::start(app.handle());
            native::terminate::install(app.handle());
            // Show the window even if the page never says it drew.
            let late = app.handle().clone();
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_secs(2));
                first_show(&late);
            });
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("the Tauri app must build from its checked-in configuration");
    app.run(|app, event| match event {
        // Clicking the Dock icon brings the window back.
        RunEvent::Reopen { .. } => show(app),
        // Every way out ends here, including one that skipped the page's
        // question: stop the core so it ends its CLI children before the
        // process exits.
        RunEvent::Exit => {
            app_desktop::observe(None);
            let _ = app_desktop::request(br#"{"op":"shutdown"}"#);
        }
        _ => {}
    });
}

fn create(app: &tauri::AppHandle) -> tauri::Result<WebviewWindow> {
    let window = WebviewWindowBuilder::new(app, MAIN, WebviewUrl::App("index.html".into()))
        .title("Bremen")
        .inner_size(1280.0, 800.0)
        // Product decision: keep the sidebar and settings readable at 820 × 620 points or larger.
        .min_inner_size(820.0, 620.0)
        // The sidebar runs under the traffic lights, as in the canvas.
        .title_bar_style(TitleBarStyle::Overlay)
        .hidden_title(true)
        .traffic_light_position(LogicalPosition::new(15.0, 20.0))
        // Hidden until the page drew its first frame, so it never opens blank.
        .visible(false)
        // A hidden window still reads Home for the Dock badge, notifications
        // and the sleep assertion.
        .background_throttling(BackgroundThrottlingPolicy::Disabled)
        .center()
        .build()?;
    let events = window.clone();
    window.on_window_event(move |event| match event {
        WindowEvent::CloseRequested { api, .. } => {
            // The window only hides: closing would drop the page and its state.
            api.prevent_close();
            if native::defaults::flag("closeNoticeShown") {
                hide(&events);
            } else {
                // The first close says once that work keeps going without the window.
                let _ = events.emit_to(MAIN, "close-requested", ());
            }
        }
        WindowEvent::Focused(focused) => visibility(&events, *focused),
        WindowEvent::Resized(_) => visibility(&events, events.is_focused().unwrap_or(false)),
        WindowEvent::DragDrop(tauri::DragDropEvent::Drop { paths, position }) => {
            let scale = events.scale_factor().unwrap_or(2.0);
            let point = position.to_logical::<f64>(scale);
            let paths: Vec<String> = paths.iter().map(|p| p.display().to_string()).collect();
            let _ = events.emit_to(
                MAIN,
                "attach",
                serde_json::json!({ "paths": paths, "x": point.x, "y": point.y }),
            );
        }
        _ => {}
    });
    Ok(window)
}

fn visibility(window: &WebviewWindow, active: bool) {
    let visible = window.is_visible().unwrap_or(false) && !window.is_minimized().unwrap_or(false);
    let _ = window.emit_to(
        MAIN,
        "visibility",
        serde_json::json!({ "visible": visible, "active": active }),
    );
}

static SHOWN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub fn first_show(app: &tauri::AppHandle) {
    if !SHOWN.swap(true, std::sync::atomic::Ordering::Relaxed) {
        show(app);
    }
}

pub fn show(app: &tauri::AppHandle) {
    if let Some(window) = app.get_webview_window(MAIN) {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
        visibility(&window, true);
    }
}

pub fn hide(window: &WebviewWindow) {
    let _ = window.hide();
    visibility(window, false);
}
