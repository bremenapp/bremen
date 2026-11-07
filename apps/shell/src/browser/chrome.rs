//! The window's own controls, drawn by `AppKit` under the title bar: the
//! address, Pause Roles and Clear Data. Pages cannot reach them; the window's
//! subtitle says which role acts.
use super::tab;
use app_desktop::browser;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject};
use objc2::{define_class, msg_send, sel, DefinedClass, MainThreadOnly};
use objc2_app_kit::{
    NSAlert, NSAlertFirstButtonReturn, NSAlertStyle, NSButton, NSLayoutAttribute,
    NSLayoutConstraintOrientation, NSLayoutPriorityDefaultLow, NSStackView, NSTextField,
    NSTitlebarAccessoryViewController, NSUserInterfaceLayoutOrientation, NSWindow,
};
use objc2_foundation::{MainThreadMarker, NSEdgeInsets, NSString};
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use tauri::{Manager, WebviewWindow};

struct Views {
    address: Retained<NSTextField>,
    pause: Retained<NSButton>,
    _target: Retained<Target>,
    project: PathBuf,
}

thread_local! {
    // AppKit objects live on the main thread, which is the only one that reads this.
    static VIEWS: RefCell<HashMap<String, Views>> = RefCell::new(HashMap::new());
}

pub struct Ivars {
    label: String,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "BremenBrowserChrome"]
    #[ivars = Ivars]
    struct Target;

    impl Target {
        #[unsafe(method(navigate:))]
        fn navigate(&self, _sender: &AnyObject) {
            let label = &self.ivars().label;
            let typed = VIEWS.with_borrow(|views| {
                views.get(label).map(|v| v.address.stringValue().to_string())
            });
            let (Some(typed), Some(window)) = (typed, window(label)) else {
                return;
            };
            let typed = address(&typed);
            match typed.parse() {
                Ok(url) if browser::allowed_url(&typed).is_ok() => {
                    let _ = window.navigate(url);
                }
                _ => subtitle(&window, "Only http and https pages open"),
            }
        }

        #[unsafe(method(togglePause:))]
        fn toggle_pause(&self, _sender: &AnyObject) {
            let label = &self.ivars().label;
            let Some(tab) = tab::find(label) else { return };
            let paused = !tab.paused.fetch_xor(true, Ordering::SeqCst);
            VIEWS.with_borrow(|views| {
                if let Some(views) = views.get(label) {
                    let title = if paused { "Resume Roles" } else { "Pause Roles" };
                    views.pause.setTitle(&NSString::from_str(title));
                }
            });
            if let Some(window) = window(label) {
                subtitle(&window, idle(paused));
            }
        }

        #[unsafe(method(clearData:))]
        fn clear_data(&self, _sender: &AnyObject) {
            clear(&self.ivars().label);
        }
    }
);

fn window(label: &str) -> Option<WebviewWindow> {
    crate::window::APP.get()?.get_webview_window(label)
}

/// What the user typed, as an address: a bare host gets a scheme, http for
/// this Mac and https elsewhere.
fn address(typed: &str) -> String {
    let typed = typed.trim();
    if typed.contains("://") || typed.starts_with("about:") {
        return typed.into();
    }
    let host = typed.split(['/', ':']).next().unwrap_or_default();
    let local = host == "localhost" || host.ends_with(".localhost") || host.starts_with("127.");
    format!("{}://{typed}", if local { "http" } else { "https" })
}

fn ns_window(window: &WebviewWindow) -> Option<&NSWindow> {
    // SAFETY: Tauri's window handle on macOS is its NSWindow, alive while the
    // Tauri window is; callers run on the main thread.
    window
        .ns_window()
        .ok()
        .map(|pointer| unsafe { &*pointer.cast::<NSWindow>() })
}

fn subtitle(window: &WebviewWindow, text: &str) {
    if let Some(ns) = ns_window(window) {
        ns.setSubtitle(&NSString::from_str(text));
    }
}

/// Adds the controls to a new window.
pub fn install(window: &WebviewWindow, project: &Path) {
    let window = window.clone();
    let project = project.to_owned();
    let _ = window.clone().run_on_main_thread(move || {
        let (Some(main), Some(ns)) = (MainThreadMarker::new(), ns_window(&window)) else {
            return;
        };
        let label = window.label().to_owned();
        let target = Target::alloc(main).set_ivars(Ivars {
            label: label.clone(),
        });
        // SAFETY: Target is an NSObject subclass whose plain init needs no arguments.
        let target: Retained<Target> = unsafe { msg_send![super(target), init] };
        let address = NSTextField::new(main);
        address.setPlaceholderString(Some(&NSString::from_str("Enter an address")));
        let button = |title: &str, action| {
            let button = NSButton::new(main);
            button.setTitle(&NSString::from_str(title));
            // SAFETY: the target outlives the button; it is kept in VIEWS with it.
            unsafe {
                button.setTarget(Some(&target));
                button.setAction(Some(action));
            }
            button
        };
        let pause = button("Pause Roles", sel!(togglePause:));
        let clear = button("Clear Data…", sel!(clearData:));
        // SAFETY: as above, for the address field's Return.
        unsafe {
            address.setTarget(Some(&target));
            address.setAction(Some(sel!(navigate:)));
        }
        let row = NSStackView::new(main);
        row.setOrientation(NSUserInterfaceLayoutOrientation::Horizontal);
        // Product decision: the controls sit 10 points in from the window's sides.
        row.setEdgeInsets(NSEdgeInsets {
            top: 2.0,
            left: 10.0,
            bottom: 8.0,
            right: 10.0,
        });
        row.setSpacing(8.0);
        row.addArrangedSubview(&address);
        row.addArrangedSubview(&pause);
        row.addArrangedSubview(&clear);
        address.setContentHuggingPriority_forOrientation(
            NSLayoutPriorityDefaultLow - 1.0,
            NSLayoutConstraintOrientation::Horizontal,
        );
        let accessory = NSTitlebarAccessoryViewController::new(main);
        accessory.setView(&row);
        accessory.setLayoutAttribute(NSLayoutAttribute::Bottom);
        ns.addTitlebarAccessoryViewController(&accessory);
        VIEWS.with_borrow_mut(|views| {
            views.insert(
                label,
                Views {
                    address,
                    pause,
                    _target: target,
                    project,
                },
            );
        });
    });
}

/// The window closed; its controls go with it.
pub fn forget(label: &str) {
    if MainThreadMarker::new().is_some() {
        VIEWS.with_borrow_mut(|views| views.remove(label));
    }
}

/// A page finished loading: show its address and title. `WebKit` may name the
/// page a moment after it finishes, so an untitled page is read again.
pub fn loaded(window: &WebviewWindow) {
    shown(window, window.label().to_owned(), 5);
}

fn shown(window: &WebviewWindow, label: String, tries: u8) {
    let url = window.url().map(|u| u.to_string()).unwrap_or_default();
    let again = window.clone();
    let _ = window.clone().with_webview(move |webview| {
        // SAFETY: on macOS the platform web view is Tauri's WKWebView, used
        // here on the main thread where with_webview runs.
        let title = unsafe { (*webview.inner().cast::<objc2_web_kit::WKWebView>()).title() };
        match title.map(|t| t.to_string()).filter(|t| !t.is_empty()) {
            Some(title) => {
                if let Some(ns) = ns_window(&again) {
                    ns.setTitle(&NSString::from_str(&title));
                }
            }
            None if tries > 0 => {
                tauri::async_runtime::spawn(async move {
                    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
                    shown(&again, label, tries - 1);
                });
                return;
            }
            None => {}
        }
        VIEWS.with_borrow(|views| {
            if let Some(views) = views.get(&label) {
                let shown = if url == "about:blank" {
                    ""
                } else {
                    url.as_str()
                };
                views.address.setStringValue(&NSString::from_str(shown));
            }
        });
    });
}

/// The subtitle while no role acts.
pub fn idle(paused: bool) -> &'static str {
    if paused {
        "Roles paused"
    } else {
        ""
    }
}

/// Says which role acts, or clears it.
pub fn status(window: &WebviewWindow, text: String) {
    let shown = window.clone();
    let _ = window.run_on_main_thread(move || subtitle(&shown, &text));
}

pub fn downloaded(window: &WebviewWindow, path: &Path) {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    subtitle(window, &format!("Downloaded {name} to Bremen's downloads"));
}

/// Asks, then closes the window and removes the project's logins, cookies and
/// site data. Downloads stay.
fn clear(label: &str) {
    let (Some(main), Some(window)) = (MainThreadMarker::new(), window(label)) else {
        return;
    };
    let Some(project) = VIEWS.with_borrow(|views| views.get(label).map(|v| v.project.clone()))
    else {
        return;
    };
    let alert = NSAlert::new(main);
    alert.setAlertStyle(NSAlertStyle::Warning);
    alert.setMessageText(&NSString::from_str("Clear this project's browsing data?"));
    alert.setInformativeText(&NSString::from_str(
        "Logins, cookies and site data for this project are removed, and the browser closes. Downloads stay.",
    ));
    alert
        .addButtonWithTitle(&NSString::from_str("Clear Data"))
        .setHasDestructiveAction(true);
    alert.addButtonWithTitle(&NSString::from_str("Cancel"));
    if alert.runModal() != NSAlertFirstButtonReturn {
        return;
    }
    VIEWS.with_borrow_mut(|views| views.remove(label));
    let app = window.app_handle().clone();
    let _ = window.destroy();
    tauri::async_runtime::spawn(async move {
        // WebKit refuses while the closing web view still holds the store.
        for _ in 0..20 {
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
            if app
                .remove_data_store(browser::profile(&project))
                .await
                .is_ok()
            {
                return;
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::address;

    #[test]
    fn typed_hosts_get_a_scheme() {
        assert_eq!(address("localhost:3000"), "http://localhost:3000");
        assert_eq!(address("127.0.0.1:8080/a"), "http://127.0.0.1:8080/a");
        assert_eq!(address("example.com"), "https://example.com");
        assert_eq!(address(" https://a.test "), "https://a.test");
        assert_eq!(address("file:///etc"), "file:///etc");
    }
}
