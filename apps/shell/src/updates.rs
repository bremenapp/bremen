//! Bremen's own updates from the latest GitHub Release (tauri.conf.json's
//! updater endpoint). The shell checks by itself; downloading waits for the
//! user's yes in Settings, and installing and restarting wait until no task
//! runs, so an update never stops work.
use crate::native::Activity;
use crate::window::MAIN;
use serde::Serialize;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_updater::{Update, UpdaterExt};

// Product decision: check a minute after launch and then daily, since the app
// stays open in the menu bar for days.
const FIRST_CHECK: Duration = Duration::from_secs(60);
const CHECK_EVERY: Duration = Duration::from_secs(24 * 60 * 60);

/// Where an update stands, as Settings shows it.
#[derive(Clone, Serialize, PartialEq, Eq)]
#[serde(tag = "state", rename_all = "camelCase")]
pub enum UpdateState {
    /// A debug build: a release would replace it with a differently signed app.
    Off,
    NotChecked,
    Checking,
    Current,
    /// The check failed; offline, or no release is published yet.
    CheckFailed,
    Available {
        version: String,
    },
    Downloading {
        version: String,
    },
    /// Downloaded and verified; it installs and restarts once no task runs.
    Ready {
        version: String,
    },
    InstallFailed {
        version: String,
    },
}

/// The running version and the update state, which names the new version;
/// sent with every change as `update`.
#[derive(Clone, Serialize)]
pub struct UpdateStatus {
    current: String,
    #[serde(flatten)]
    state: UpdateState,
}

struct Pending {
    state: UpdateState,
    update: Option<Update>,
    bytes: Option<Vec<u8>>,
}

pub struct Updates(Mutex<Pending>);

impl Updates {
    pub fn new() -> Self {
        let state = if cfg!(debug_assertions) {
            UpdateState::Off
        } else {
            UpdateState::NotChecked
        };
        Self(Mutex::new(Pending {
            state,
            update: None,
            bytes: None,
        }))
    }

    fn state(&self) -> UpdateState {
        self.0
            .lock()
            .map_or(UpdateState::Off, |pending| pending.state.clone())
    }
}

pub fn status(app: &AppHandle) -> UpdateStatus {
    UpdateStatus {
        current: app.package_info().version.to_string(),
        state: app.state::<Updates>().state(),
    }
}

fn set(app: &AppHandle, change: impl FnOnce(&mut Pending)) {
    let updates = app.state::<Updates>();
    let Ok(mut pending) = updates.0.lock() else {
        return;
    };
    change(&mut pending);
    drop(pending);
    let _ = app.emit_to(MAIN, "update", status(app));
}

/// Checks a minute after launch and daily after that.
pub fn start(app: &AppHandle) {
    if app.state::<Updates>().state() == UpdateState::Off {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(FIRST_CHECK).await;
        loop {
            check(&app).await;
            tokio::time::sleep(CHECK_EVERY).await;
        }
    });
}

/// Asks the endpoint for a newer version, unless one is already found or on
/// its way.
pub async fn check(app: &AppHandle) {
    let can_check = matches!(
        app.state::<Updates>().state(),
        UpdateState::NotChecked | UpdateState::Current | UpdateState::CheckFailed
    );
    if !can_check {
        return;
    }
    set(app, |pending| pending.state = UpdateState::Checking);
    let found = match app.updater() {
        Ok(updater) => updater.check().await,
        Err(error) => Err(error),
    };
    set(app, |pending| match found {
        Ok(Some(update)) => {
            pending.state = UpdateState::Available {
                version: update.version.clone(),
            };
            pending.update = Some(update);
        }
        Ok(None) => pending.state = UpdateState::Current,
        Err(error) => {
            eprintln!("Bremen could not check for updates: {error}");
            pending.state = UpdateState::CheckFailed;
        }
    });
}

/// The user's yes: downloads and verifies the update, then installs and
/// restarts once no task runs.
pub async fn download(app: &AppHandle) {
    let update = {
        let updates = app.state::<Updates>();
        let Ok(pending) = updates.0.lock() else {
            return;
        };
        match (&pending.state, &pending.update) {
            (UpdateState::Available { .. } | UpdateState::InstallFailed { .. }, Some(update)) => {
                update.clone()
            }
            _ => return,
        }
    };
    let version = update.version.clone();
    set(app, |pending| {
        pending.state = UpdateState::Downloading {
            version: version.clone(),
        };
    });
    match update.download(|_, _| {}, || {}).await {
        Ok(bytes) => {
            set(app, |pending| {
                pending.state = UpdateState::Ready { version };
                pending.bytes = Some(bytes);
            });
            if !app.state::<Activity>().working() {
                install(app);
            }
        }
        Err(error) => {
            eprintln!("Bremen could not download {version}: {error}");
            set(app, |pending| {
                pending.state = UpdateState::InstallFailed { version };
            });
        }
    }
}

/// Running work stopped: a downloaded update installs and the app restarts.
pub fn work_stopped(app: &AppHandle) {
    if matches!(app.state::<Updates>().state(), UpdateState::Ready { .. }) {
        install(app);
    }
}

// Installing replaces the bundle on disk; until the restart the app keeps
// running from the files it already loaded. The plugin may ask for an
// administrator password on the main thread, so this runs off it.
fn install(app: &AppHandle) {
    let taken = {
        let updates = app.state::<Updates>();
        let Ok(mut pending) = updates.0.lock() else {
            return;
        };
        let UpdateState::Ready { version } = pending.state.clone() else {
            return;
        };
        let update = pending.update.clone();
        update
            .zip(pending.bytes.take())
            .map(|(u, b)| (version, u, b))
    };
    let Some((version, update, bytes)) = taken else {
        return;
    };
    let app = app.clone();
    tauri::async_runtime::spawn_blocking(move || match update.install(&bytes) {
        Ok(()) => restart(&app),
        Err(error) => {
            eprintln!("Bremen could not install {version}: {error}");
            set(&app, |pending| {
                pending.state = UpdateState::InstallFailed { version };
            });
        }
    });
}

// Info.plist prohibits a second instance, so LaunchServices ignores Tauri's
// restart, which opens the new app before this one exits. A detached shell
// opens the bundle once this process is gone instead. Exiting goes through
// RunEvent::Exit, which stops the core and its CLI children, without the quit
// question.
fn restart(app: &AppHandle) {
    let bundle = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.ancestors().nth(3).map(Path::to_path_buf))
        .filter(|bundle| bundle.extension().is_some_and(|e| e == "app"));
    let Some(bundle) = bundle else {
        app.request_restart();
        return;
    };
    let relaunch = Command::new("/bin/sh")
        .args([
            "-c",
            "while kill -0 \"$1\" 2> /dev/null; do sleep 0.1; done; exec /usr/bin/open \"$2\"",
            "bremen-relaunch",
        ])
        .arg(std::process::id().to_string())
        .arg(&bundle)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn();
    if let Err(error) = relaunch {
        eprintln!("Bremen could not relaunch after the update: {error}");
    }
    app.exit(0);
}
