//! The window's own controls, drawn by `AppKit` under the title bar: back,
//! forward, reload, the address, open in the default browser, stop roles and a
//! menu with Clear Browsing Data. Pages cannot reach them; the window's
//! subtitle says which role acts.
use super::{note, tab};
use app_desktop::browser;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, Sel};
use objc2::{define_class, msg_send, sel, DefinedClass, MainThreadOnly};
use objc2_app_kit::{
    NSAccessibility, NSAlert, NSAlertFirstButtonReturn, NSAlertStyle, NSBezelStyle, NSButton,
    NSButtonType, NSImage, NSLayoutAttribute, NSLayoutConstraintOrientation,
    NSLayoutPriorityDefaultLow, NSMenu, NSStackView, NSTextField,
    NSTitlebarAccessoryViewController, NSUserInterfaceLayoutOrientation, NSWindow,
};
use objc2_foundation::{MainThreadMarker, NSEdgeInsets, NSPoint, NSString};
use objc2_web_kit::WKWebView;
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use tauri::{Manager, WebviewWindow};
use tauri_plugin_dialog::{DialogExt, MessageDialogKind};
use tauri_plugin_opener::OpenerExt;

struct Views {
    address: Retained<NSTextField>,
    pick: Retained<NSButton>,
    pause: Retained<NSButton>,
    more: Retained<NSButton>,
    target: Retained<Target>,
    project: PathBuf,
    /// The window's web view, kept once Tauri hands it over.
    view: Option<Retained<WKWebView>>,
    /// The development server of the task that last used the window.
    home: String,
    /// The task that last used the window: the user's notes go to its Lead.
    task: Option<i64>,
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
        /// Return in the address field. An empty field opens the task's own
        /// development server.
        #[unsafe(method(navigate:))]
        fn navigate(&self, _sender: &AnyObject) {
            let label = &self.ivars().label;
            let typed = VIEWS.with_borrow(|views| {
                let views = views.get(label)?;
                let typed = views.address.stringValue().to_string();
                Some(if typed.trim().is_empty() {
                    views.home.clone()
                } else {
                    address(&typed)
                })
            });
            let (Some(typed), Some(window)) = (typed, window(label)) else {
                return;
            };
            match typed.parse() {
                Ok(url) if browser::allowed_url(&typed).is_ok() => {
                    let _ = window.navigate(url);
                }
                _ => subtitle(&window, "Only http and https pages open"),
            }
        }

        #[unsafe(method(togglePick:))]
        fn toggle_pick(&self, _sender: &AnyObject) {
            let label = &self.ivars().label;
            // The on-off button has already flipped its own state.
            let on = VIEWS.with_borrow(|views| views.get(label).is_some_and(|v| v.pick.state() != 0));
            if let Some(main) = MainThreadMarker::new() {
                with_view(label, |view| {
                    // The page takes the keys and the first click; otherwise
                    // the click only moves focus off the address field.
                    if let Some(window) = view.window() {
                        window.makeFirstResponder(Some(view));
                    }
                    note::pick(view, main, on);
                });
            }
        }

        #[unsafe(method(goBack:))]
        fn go_back(&self, _sender: &AnyObject) {
            // SAFETY: plain WebKit navigation on the main thread.
            web(&self.ivars().label, |view| unsafe {
                view.goBack();
            });
        }

        #[unsafe(method(goForward:))]
        fn go_forward(&self, _sender: &AnyObject) {
            // SAFETY: as above.
            web(&self.ivars().label, |view| unsafe {
                view.goForward();
            });
        }

        #[unsafe(method(reload:))]
        fn reload(&self, _sender: &AnyObject) {
            // SAFETY: as above.
            web(&self.ivars().label, |view| unsafe {
                view.reload();
            });
        }

        #[unsafe(method(openOutside:))]
        fn open_outside(&self, _sender: &AnyObject) {
            let Some(window) = window(&self.ivars().label) else {
                return;
            };
            if let Ok(url) = window.url() {
                if matches!(url.scheme(), "http" | "https") {
                    let _ = window.opener().open_url(url.as_str(), None::<&str>);
                }
            }
        }

        #[unsafe(method(togglePause:))]
        fn toggle_pause(&self, _sender: &AnyObject) {
            let label = &self.ivars().label;
            let paused = tab::toggle_pause(label);
            VIEWS.with_borrow(|views| {
                if let Some(views) = views.get(label) {
                    pause_look(&views.pause, paused);
                }
            });
            if let Some(window) = window(label) {
                subtitle(&window, idle(paused));
            }
        }

        #[unsafe(method(showMore:))]
        fn show_more(&self, _sender: &AnyObject) {
            let Some(main) = MainThreadMarker::new() else { return };
            VIEWS.with_borrow(|views| {
                let Some(views) = views.get(&self.ivars().label) else {
                    return;
                };
                let menu = NSMenu::new(main);
                // SAFETY: the item targets this object, which outlives the menu.
                unsafe {
                    let item = menu.addItemWithTitle_action_keyEquivalent(
                        &NSString::from_str("Clear Browsing Data…"),
                        Some(sel!(clearData:)),
                        &NSString::new(),
                    );
                    item.setTarget(Some(&views.target));
                }
                let below = NSPoint::new(0.0, views.more.bounds().size.height + 4.0);
                menu.popUpMenuPositioningItem_atLocation_inView(None, below, Some(&views.more));
            });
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

pub fn web(label: &str, act: impl FnOnce(&WKWebView) + Send + 'static) {
    if let Some(window) = window(label) {
        let _ = window.with_webview(move |webview| {
            // SAFETY: on macOS the platform web view is Tauri's WKWebView,
            // used here on the main thread where with_webview runs.
            act(unsafe { &*webview.inner().cast::<WKWebView>() });
        });
    }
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

/// An icon button with its words as tooltip and accessibility name.
fn icon(
    main: MainThreadMarker,
    target: &Target,
    symbol: &str,
    words: &str,
    action: Sel,
) -> Retained<NSButton> {
    let button = NSButton::new(main);
    button.setBezelStyle(NSBezelStyle::Toolbar);
    look(&button, symbol, words);
    // SAFETY: the target outlives the button; VIEWS keeps both.
    unsafe {
        button.setTarget(Some(target));
        button.setAction(Some(action));
    }
    button
}

pub fn look(button: &NSButton, symbol: &str, words: &str) {
    let words = NSString::from_str(words);
    button.setImage(
        NSImage::imageWithSystemSymbolName_accessibilityDescription(
            &NSString::from_str(symbol),
            Some(&words),
        )
        .as_deref(),
    );
    button.setToolTip(Some(&words));
    button.setAccessibilityLabel(Some(&words));
}

// Stop has the task Stop's square; while stopped, play lets roles back in.
fn pause_look(button: &NSButton, paused: bool) {
    if paused {
        look(button, "play.circle", "Let Roles Use the Browser");
    } else {
        look(button, "stop.circle", "Stop Roles in the Browser");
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
        // SAFETY: the target outlives the field; VIEWS keeps both.
        unsafe {
            address.setTarget(Some(&target));
            address.setAction(Some(sel!(navigate:)));
        }
        let back = icon(main, &target, "chevron.left", "Back", sel!(goBack:));
        let forward = icon(main, &target, "chevron.right", "Forward", sel!(goForward:));
        let reload = icon(main, &target, "arrow.clockwise", "Reload", sel!(reload:));
        let outside = icon(
            main,
            &target,
            "arrow.up.forward.square",
            "Open in Default Browser",
            sel!(openOutside:),
        );
        let pause = icon(
            main,
            &target,
            "stop.circle",
            "Stop Roles in the Browser",
            sel!(togglePause:),
        );
        // A window the user closed with roles paused opens still paused.
        if tab::paused(&project) {
            pause_look(&pause, true);
            subtitle(&window, idle(true));
        }
        let more = icon(main, &target, "ellipsis.circle", "More", sel!(showMore:));
        let pick = icon(
            main,
            &target,
            "scope",
            "Point at Something to Note",
            sel!(togglePick:),
        );
        pick.setButtonType(NSButtonType::PushOnPushOff);
        let row = NSStackView::new(main);
        row.setOrientation(NSUserInterfaceLayoutOrientation::Horizontal);
        // Product decision: the controls sit 10 points in from the window's sides.
        row.setEdgeInsets(NSEdgeInsets {
            top: 2.0,
            left: 10.0,
            bottom: 8.0,
            right: 10.0,
        });
        row.setSpacing(6.0);
        for view in [&back, &forward, &reload] {
            row.addArrangedSubview(view);
        }
        row.addArrangedSubview(&address);
        for view in [&pick, &outside, &pause, &more] {
            row.addArrangedSubview(view);
        }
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
                label.clone(),
                Views {
                    address,
                    pick,
                    pause,
                    more,
                    target,
                    project,
                    view: None,
                    home: String::new(),
                    task: None,
                },
            );
        });
        // After the views are in place: on the main thread this runs at once.
        let kept = label;
        let _ = window.with_webview(move |webview| {
            let Some(main) = MainThreadMarker::new() else {
                return;
            };
            // SAFETY: on macOS the platform web view is Tauri's WKWebView,
            // alive while the window is; this runs on the main thread.
            let Some(view) = (unsafe { Retained::retain(webview.inner().cast::<WKWebView>()) })
            else {
                return;
            };
            note::install(&view, &kept, main);
            VIEWS.with_borrow_mut(|views| {
                if let Some(views) = views.get_mut(&kept) {
                    views.view = Some(view);
                }
            });
        });
    });
}

/// The task that last used the window: an empty address opens its server.
pub fn home(window: &WebviewWindow, home: String, task: i64) {
    let label = window.label().to_owned();
    let _ = window.run_on_main_thread(move || {
        VIEWS.with_borrow_mut(|views| {
            if let Some(views) = views.get_mut(&label) {
                views.task = Some(task);
                if views.home != home {
                    views
                        .address
                        .setPlaceholderString(Some(&NSString::from_str(&home)));
                    views.home = home;
                }
            }
        });
    });
}

/// The window closed; its controls go with it.
pub fn forget(label: &str) {
    if MainThreadMarker::new().is_some() {
        VIEWS.with_borrow_mut(|views| views.remove(label));
        note::forget(label);
    }
}

/// The task whose Lead gets the user's notes, if a task has used the window.
pub fn task(label: &str) -> Option<i64> {
    VIEWS.with_borrow(|views| views.get(label)?.task)
}

/// Runs `act` with the window's web view on the main thread, if it is there.
pub fn with_view<T>(label: &str, act: impl FnOnce(&WKWebView) -> T) -> Option<T> {
    VIEWS.with_borrow(|views| views.get(label)?.view.as_deref().map(act))
}

/// The page ended pointing: the button shows it is off.
pub fn picked(label: &str) {
    VIEWS.with_borrow(|views| {
        if let Some(views) = views.get(label) {
            views.pick.setState(0);
        }
    });
}

pub fn say(label: &str, text: &str) {
    if let Some(window) = window(label) {
        subtitle(&window, text);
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
    web(window.label(), move |view| {
        // SAFETY: a plain property read on the main thread.
        let title = unsafe { view.title() };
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

pub fn downloaded(label: &str, path: &Path) {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    say(label, &format!("Downloaded {name} to Bremen's downloads"));
}

pub fn download_failed(label: &str, path: Option<&Path>) {
    let name = path
        .and_then(Path::file_name)
        .map(|n| n.to_string_lossy())
        .unwrap_or_default();
    say(label, &failed_download_text(&name));
}

fn failed_download_text(name: &str) -> String {
    if name.is_empty() {
        "Couldn't finish the download".into()
    } else {
        format!("Couldn't download {name}")
    }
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
    let app = window.app_handle().clone();
    if let Err(error) = window.destroy() {
        app_desktop::diagnostic!(
            "shell",
            "could not close the browser to clear its data: {error}"
        );
        clear_failed(&app);
        return;
    }
    // The window's Destroyed handler forgets its controls.
    let profile = browser::profile(&project);
    tauri::async_runtime::spawn(async move {
        // WebKit refuses while the closing web view still holds the store.
        for attempt in 1..=20 {
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
            match app.remove_data_store(profile).await {
                Ok(()) => return,
                Err(error) if attempt == 20 => {
                    app_desktop::diagnostic!("shell", "could not clear browsing data: {error}");
                }
                Err(_) => {}
            }
        }
        clear_failed(&app);
    });
}

/// Clearing is a privacy request, so a failure is said out loud rather than
/// left looking done.
fn clear_failed(app: &tauri::AppHandle) {
    app.dialog()
        .message("Logins, cookies and site data for this project are still saved. Open the browser and choose Clear Browsing Data again.")
        .title("Couldn't clear browsing data")
        .kind(MessageDialogKind::Error)
        .show(|_| {});
}

#[cfg(test)]
mod tests {
    use super::{address, failed_download_text};

    #[test]
    fn typed_hosts_get_a_scheme() {
        assert_eq!(address("localhost:3000"), "http://localhost:3000");
        assert_eq!(address("127.0.0.1:8080/a"), "http://127.0.0.1:8080/a");
        assert_eq!(address("example.com"), "https://example.com");
        assert_eq!(address(" https://a.test "), "https://a.test");
        assert_eq!(address("file:///etc"), "file:///etc");
    }

    #[test]
    fn a_failed_download_names_the_file_when_it_can() {
        assert_eq!(
            failed_download_text("report.pdf"),
            "Couldn't download report.pdf"
        );
        assert_eq!(failed_download_text(""), "Couldn't finish the download");
    }
}
