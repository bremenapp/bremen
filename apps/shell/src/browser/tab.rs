//! A project's browser window and its state.
use super::chrome;
use anyhow::{Context, Result};
use app_desktop::browser;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tauri::webview::{DownloadEvent, NewWindowResponse, PageLoadEvent};
use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder, WindowEvent};

pub struct Tab {
    pub label: String,
    /// The user paused roles in this window; their steps fail until resumed.
    pub paused: AtomicBool,
    /// One step at a time, from any task of the project.
    pub busy: Mutex<()>,
}

static TABS: Mutex<Option<HashMap<String, Arc<Tab>>>> = Mutex::new(None);

fn label(project: &Path) -> String {
    let id = browser::profile(project);
    let hex: String = id[..8].iter().map(|b| format!("{b:02x}")).collect();
    format!("browser-{hex}")
}

pub fn find(label: &str) -> Option<Arc<Tab>> {
    TABS.lock().ok()?.as_ref()?.get(label).cloned()
}

pub fn existing(project: &Path) -> Option<Arc<Tab>> {
    find(&label(project))
}

/// The project's window, opened if it is not. A role's first step opens it
/// without taking focus; the user's Open brings it forward.
pub fn open(app: &AppHandle, project: &Path, data: &Path, focus: bool) -> Result<Arc<Tab>> {
    let label = label(project);
    if let (Some(tab), Some(window)) = (find(&label), app.get_webview_window(&label)) {
        if focus {
            let _ = window.show();
            let _ = window.set_focus();
        }
        return Ok(tab);
    }
    let downloads = data.join("Browser Downloads").join(&label["browser-".len()..]);
    let window = build(app, &label, project, downloads, focus)?;
    let tab = Arc::new(Tab {
        label: label.clone(),
        paused: AtomicBool::new(false),
        busy: Mutex::new(()),
    });
    TABS.lock()
        .map_err(|_| anyhow::anyhow!("The browser state is unavailable"))?
        .get_or_insert_default()
        .insert(label.clone(), tab.clone());
    let closing = label.clone();
    window.on_window_event(move |event| {
        if matches!(event, WindowEvent::Destroyed) {
            chrome::forget(&closing);
            if let Ok(mut tabs) = TABS.lock() {
                if let Some(tabs) = tabs.as_mut() {
                    tabs.remove(&closing);
                }
            }
        }
    });
    chrome::install(&window, project);
    Ok(tab)
}

fn build(
    app: &AppHandle,
    label: &str,
    project: &Path,
    downloads: PathBuf,
    focus: bool,
) -> Result<WebviewWindow> {
    let opener = app.clone();
    let opened = label.to_owned();
    let loaded = label.to_owned();
    let saved = label.to_owned();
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
    .focused(focus)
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
            chrome::loaded(&window, &loaded);
        }
    })
    // Downloads land in Bremen's folder for this project, never in a worktree
    // or the user's folders.
    .on_download(move |webview, event| match event {
        DownloadEvent::Requested { destination, .. } => {
            let suggested = destination
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            if std::fs::create_dir_all(&downloads).is_err() {
                return false;
            }
            *destination = browser::download_path(&downloads, &suggested);
            true
        }
        DownloadEvent::Finished { path, success, .. } => {
            if let (true, Some(path), Some(window)) =
                (success, path, webview.app_handle().get_webview_window(&saved))
            {
                chrome::downloaded(&window, &path);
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
        self.paused.load(Ordering::SeqCst)
    }
}

#[cfg(test)]
mod tests {
    /// Browser pages never reach Bremen's commands: every capability names
    /// the main window alone and no remote page.
    #[test]
    fn no_capability_reaches_a_browser_window() {
        let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/capabilities");
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            let text = std::fs::read_to_string(&path).unwrap();
            let capability: serde_json::Value = serde_json::from_str(&text).unwrap();
            assert_eq!(capability["windows"], serde_json::json!(["main"]), "{path:?}");
            assert!(capability.get("webviews").is_none(), "{path:?}");
            assert!(capability.get("remote").is_none(), "{path:?}");
        }
    }
}
