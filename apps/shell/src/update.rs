//! Release builds update themselves from GitHub Releases: they check at launch
//! and then every few hours, and install a newer signed build in place of the
//! running bundle, which the next launch runs. The app menu's item then reads
//! Restart to Update. Builds made from source never update, so a developer's
//! own build is never replaced by a release.
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use std::time::Duration;
use tauri::menu::MenuItem;
use tauri::{AppHandle, Wry};
use tauri_plugin_dialog::{DialogExt, MessageDialogKind};
use tauri_plugin_updater::UpdaterExt;

/// scripts/release-macos.sh sets this; a source build leaves it unset.
pub const ENABLED: bool = option_env!("BREMEN_RELEASE").is_some();

/// The app menu item that checks, then restarts once an update is installed.
pub const ITEM: &str = "update";

// Product decision: a release reaches running apps within this long; a check
// is one small request to GitHub.
const INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);

static MENU_ITEM: OnceLock<MenuItem<Wry>> = OnceLock::new();
static CHECKING: AtomicBool = AtomicBool::new(false);
// A newer build is installed in place of this running one.
static INSTALLED: AtomicBool = AtomicBool::new(false);
// Restart to Update asked for the next quit request.
static RESTART_ASKED: AtomicBool = AtomicBool::new(false);
// The current quit request relaunches the installed bundle on exit.
static RELAUNCH: AtomicBool = AtomicBool::new(false);

pub fn plugin() -> tauri::plugin::TauriPlugin<Wry, tauri_plugin_updater::Config> {
    tauri_plugin_updater::Builder::new().build()
}

/// The app menu item, built once with the menu.
pub fn menu_item(app: &AppHandle) -> tauri::Result<MenuItem<Wry>> {
    let item = MenuItem::with_id(app, ITEM, "Check for Updates…", true, None::<&str>)?;
    let _ = MENU_ITEM.set(item.clone());
    Ok(item)
}

/// Checks now and then every `INTERVAL` until an update is installed.
pub fn start(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        loop {
            check(&app, false).await;
            if INSTALLED.load(Ordering::Relaxed) {
                break;
            }
            tokio::time::sleep(INTERVAL).await;
        }
    });
}

/// The menu item: restart into an installed update, or check now.
pub fn chosen(app: &AppHandle) {
    if INSTALLED.load(Ordering::Relaxed) {
        RESTART_ASKED.store(true, Ordering::Relaxed);
        // The same quit as the menu's, so the page asks first while work runs.
        let _ = app.run_on_main_thread(|| {
            if let Some(main) = objc2_foundation::MainThreadMarker::new() {
                objc2_app_kit::NSApplication::sharedApplication(main).terminate(None);
            }
        });
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move { check(&app, true).await });
}

/// Each new quit request takes its own answer, so a plain Quit after a
/// cancelled restart stays a quit. A confirmed retry of the same request
/// does not come here and keeps it.
pub fn quit_requested() {
    RELAUNCH.store(
        RESTART_ASKED.swap(false, Ordering::Relaxed),
        Ordering::Relaxed,
    );
}

/// On exit after Restart to Update, opens the installed bundle once this
/// process is gone; `open` would otherwise bring back the exiting one.
pub fn exiting() {
    if !RELAUNCH.load(Ordering::Relaxed) {
        return;
    }
    let Some(bundle) = bundle() else { return };
    let _ = std::process::Command::new("/bin/sh")
        .arg("-c")
        .arg(r#"while kill -0 "$1" 2>/dev/null; do sleep 0.2; done; exec /usr/bin/open "$2""#)
        .arg("sh")
        .arg(std::process::id().to_string())
        .arg(bundle)
        .spawn();
}

async fn check(app: &AppHandle, asked: bool) {
    if CHECKING.swap(true, Ordering::Relaxed) {
        return;
    }
    let result = install(app).await;
    CHECKING.store(false, Ordering::Relaxed);
    match result {
        Ok(true) => {
            INSTALLED.store(true, Ordering::Relaxed);
            if let Some(item) = MENU_ITEM.get() {
                let _ = item.set_text("Restart to Update");
            }
        }
        Ok(false) if asked => {
            let version = app.package_info().version.to_string();
            app.dialog()
                .message(format!("Bremen {version} is the latest version."))
                .title("Bremen is up to date")
                .show(|_| {});
        }
        Ok(false) => {}
        Err(error) => {
            eprintln!("Bremen could not update: {error:#}");
            if asked {
                app.dialog()
                    .message(format!("{error:#}"))
                    .title("Couldn't check for updates")
                    .kind(MessageDialogKind::Error)
                    .show(|_| {});
            }
        }
    }
}

/// Installs a newer release in place of this bundle, if there is one.
/// The updater checks the archive against the public key in tauri.conf.json.
async fn install(app: &AppHandle) -> anyhow::Result<bool> {
    let Some(update) = app.updater()?.check().await? else {
        return Ok(false);
    };
    update.download_and_install(|_, _| {}, || {}).await?;
    Ok(true)
}

/// The running .app, from Contents/MacOS/DesktopApp.
fn bundle() -> Option<PathBuf> {
    let executable = std::env::current_exe().ok()?;
    let bundle = executable.parent()?.parent()?.parent()?;
    (bundle.extension()? == "app").then(|| bundle.to_path_buf())
}
