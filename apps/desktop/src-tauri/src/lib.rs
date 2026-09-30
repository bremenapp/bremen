pub mod policy;
pub mod process;
pub mod runtime;
pub mod store;

use runtime::{Request, Runtime};
use std::sync::atomic::{AtomicBool, Ordering};
use tauri::{Emitter, Manager};

#[tauri::command]
async fn list_tasks(runtime: tauri::State<'_, Runtime>) -> Result<Vec<store::Task>, String> {
    runtime.tasks().await.map_err(|e| e.to_string())
}
#[tauri::command]
async fn fixture_usage(
    runtime: tauri::State<'_, Runtime>,
) -> Result<Vec<runtime::UsageView>, String> {
    Ok(runtime.usage().await)
}
#[tauri::command]
async fn task_events(
    runtime: tauri::State<'_, Runtime>,
    id: i64,
) -> Result<Vec<store::Event>, String> {
    runtime.events(id).await.map_err(|e| e.to_string())
}
#[tauri::command]
async fn task_report(
    runtime: tauri::State<'_, Runtime>,
    id: i64,
) -> Result<Vec<store::RunReport>, String> {
    runtime.report(id).await.map_err(|e| e.to_string())
}
#[tauri::command]
async fn submit_task(runtime: tauri::State<'_, Runtime>, request: Request) -> Result<i64, String> {
    runtime.submit(request).await.map_err(|e| e.to_string())
}
#[tauri::command]
async fn cancel_task(runtime: tauri::State<'_, Runtime>, id: i64) -> Result<(), String> {
    runtime.cancel(id).await.map_err(|e| e.to_string())
}
#[tauri::command]
async fn reset_fixture_usage(runtime: tauri::State<'_, Runtime>) -> Result<(), String> {
    runtime
        .reset_fixture_usage()
        .await
        .map_err(|e| e.to_string())
}
#[tauri::command]
async fn quit_app(app: tauri::AppHandle) {
    app.exit(0);
}
struct ExitState {
    started: AtomicBool,
    allowed: AtomicBool,
}

pub fn run() {
    tauri::Builder::default()
        .setup(|app| {
            let root = app.path().app_data_dir()?.join("foundation");
            let handle = app.handle().clone();
            let runtime = Runtime::open(root, std::env::current_exe()?, move || {
                let _ = handle.emit_to("main", "tasks-changed", ());
            })?;
            app.manage(runtime);
            app.manage(ExitState {
                started: AtomicBool::new(false),
                allowed: AtomicBool::new(false),
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            list_tasks,
            fixture_usage,
            task_events,
            task_report,
            submit_task,
            cancel_task,
            reset_fixture_usage,
            quit_app
        ])
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.hide();
            }
        })
        .build(tauri::generate_context!())
        .expect("Sitta를 시작하지 못했습니다.")
        .run(|app, event| {
            if let tauri::RunEvent::Reopen { .. } = event {
                if let Some(window) = app.get_webview_window("main") {
                    let _ = window.show();
                    let _ = window.set_focus();
                }
            }
            if let tauri::RunEvent::ExitRequested { api, .. } = event {
                let state = app.state::<ExitState>();
                if state.allowed.load(Ordering::SeqCst) {
                    return;
                }
                api.prevent_exit();
                if state.started.swap(true, Ordering::SeqCst) {
                    return;
                }
                let runtime = app.state::<Runtime>().inner().clone();
                let handle = app.clone();
                tauri::async_runtime::spawn(async move {
                    match runtime.shutdown().await {
                        Ok(()) => {
                            handle
                                .state::<ExitState>()
                                .allowed
                                .store(true, Ordering::SeqCst);
                            handle.exit(0);
                        }
                        Err(error) => {
                            handle
                                .state::<ExitState>()
                                .started
                                .store(false, Ordering::SeqCst);
                            if let Some(window) = handle.get_webview_window("main") {
                                let _ = window.show();
                            }
                            let _ = handle.emit_to("main", "shutdown-error", error.to_string());
                        }
                    }
                });
            }
        });
}
