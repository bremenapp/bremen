//! A project's browser window and its state. It applies the core's rules to
//! `WebKit`: a profile per project, frames that load only web pages, new
//! windows opened in place, and downloads in Bremen's folder for the project.
use super::chrome;
use anyhow::{Context, Result};
use app_desktop::browser;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use tauri::webview::{DownloadEvent, NewWindowResponse, PageLoadEvent};
use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder, WindowEvent};

pub struct Tab {
    pub label: String,
    /// One step at a time, from any task of the project.
    pub busy: Mutex<()>,
}

static TABS: LazyLock<Mutex<HashMap<String, Arc<Tab>>>> = LazyLock::new(Mutex::default);
/// Projects whose roles the user paused in the browser. The pause belongs to
/// the project, not the window: closing the window keeps it until the user
/// resumes, so roles cannot open the window again on their own.
static PAUSED: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Mutex::default);

/// Why a role's step stops while the user has paused roles.
pub const PAUSED_ERROR: &str =
    "The user paused roles in the browser. Don't retry; say what you were doing and wait for the user.";

fn label(project: &Path) -> String {
    let id = browser::profile(project);
    let hex = u64::from_be_bytes(id[..8].try_into().expect("a profile ID has 16 bytes"));
    format!("browser-{hex:016x}")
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

fn is_paused(label: &str) -> bool {
    PAUSED.lock().is_ok_and(|paused| paused.contains(label))
}

/// Pauses or resumes roles in the window and says which it is now.
pub fn toggle_pause(label: &str) -> bool {
    let Ok(mut paused) = PAUSED.lock() else {
        return false;
    };
    !paused.remove(label) && paused.insert(label.to_owned())
}

/// The project's window, opened without taking focus if it is not.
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
    if let (Some(tab), Some(_)) = (find(&label), app.get_webview_window(&label)) {
        return Ok(tab);
    }
    let downloads = data
        .join("Browser Downloads")
        .join(&label["browser-".len()..]);
    let window = build(app, &label, project, downloads)?;
    let tab = Arc::new(Tab {
        label: label.clone(),
        busy: Mutex::new(()),
    });
    TABS.lock()
        .map_err(|_| anyhow::anyhow!("The browser state is unavailable"))?
        .insert(label.clone(), tab.clone());
    let closing = label;
    window.on_window_event(move |event| {
        if matches!(event, WindowEvent::Destroyed) {
            chrome::forget(&closing);
            if let Ok(mut tabs) = TABS.lock() {
                tabs.remove(&closing);
            }
        }
    });
    chrome::install(&window, project);
    Ok(tab)
}

/// The user opens the task's window: it comes forward and offers the task's
/// server. An address opens only if it is a web page.
pub fn show(
    app: &AppHandle,
    project: &Path,
    data: &Path,
    task: i64,
    url: Option<&str>,
) -> Result<()> {
    let url = url
        .map(|url| {
            browser::allowed_url(url)?;
            url.parse::<tauri::Url>()
                .context("The address is not a URL")
        })
        .transpose()?;
    let tab = open(app, project, data)?;
    let window = app
        .get_webview_window(&tab.label)
        .context("The browser window closed")?;
    chrome::home(&window, app_desktop::task_port::home(task), task);
    if let Some(url) = url {
        window.navigate(url)?;
    }
    window.show()?;
    window.set_focus()?;
    Ok(())
}

fn build(
    app: &AppHandle,
    label: &str,
    project: &Path,
    downloads: PathBuf,
) -> Result<WebviewWindow> {
    let opener = app.clone();
    let opened = label.to_owned();
    let started = Mutex::new(browser::Downloads::default());
    let name = project
        .file_name()
        .map_or_else(|| "Browser".into(), |n| n.to_string_lossy().into_owned());
    WebviewWindowBuilder::new(
        app,
        label,
        WebviewUrl::External("about:blank".parse().context("about:blank")?),
    )
    .title(&name)
    // Product decision: a new browser window opens at 1200 × 820 points, a laptop-sized page.
    .inner_size(1200.0, 820.0)
    .min_inner_size(480.0, 360.0)
    .focused(false)
    // Each project keeps its own logins and cookies, apart from the user's
    // own browser and from other projects.
    .data_store_identifier(browser::profile(project))
    .initialization_script(include_str!("console.js"))
    // Every frame loads only web pages: no file:, no other schemes.
    .on_navigation(|url| browser::loads(url.as_str()))
    // A page's new windows open in this one.
    .on_new_window(move |url, _| {
        if browser::loads(url.as_str()) {
            if let Some(window) = opener.get_webview_window(&opened) {
                let _ = window.navigate(url);
            }
        }
        NewWindowResponse::Deny
    })
    .on_page_load(move |window, payload| {
        if payload.event() == PageLoadEvent::Finished {
            chrome::loaded(&window);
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
    })
    .build()
    .context("Couldn't open the browser window")
}

impl Tab {
    pub fn paused(&self) -> bool {
        is_paused(&self.label)
    }
}

#[cfg(test)]
mod tests {
    /// The pause belongs to the project, so a closed window keeps it.
    #[test]
    fn a_pause_lasts_until_the_user_resumes() {
        let project = std::path::Path::new("/tmp/paused-project");
        let label = super::label(project);
        assert!(!super::paused(project));
        assert!(super::toggle_pause(&label));
        assert!(super::paused(project));
        assert!(!super::toggle_pause(&label));
        assert!(!super::paused(project));
    }

    /// Browser pages never reach Bremen's commands: every capability names
    /// the main window alone and no remote page.
    #[test]
    fn no_capability_reaches_a_browser_window() {
        let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/capabilities");
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            let text = std::fs::read_to_string(&path).unwrap();
            let capability: serde_json::Value = serde_json::from_str(&text).unwrap();
            assert_eq!(
                capability["windows"],
                serde_json::json!(["main"]),
                "{path:?}"
            );
            assert!(capability.get("webviews").is_none(), "{path:?}");
            assert!(capability.get("remote").is_none(), "{path:?}");
        }
    }
}
