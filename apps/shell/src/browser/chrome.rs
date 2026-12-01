//! The browser's controls and what the main window's page shows of it. Docked
//! in a task's column, the page draws back, forward, reload, the address,
//! Point and Stop roles and calls the commands that end here; the shell tells
//! the page the address, title and which role acts through the `browser`
//! event. Moved into its own window, the browser gets `AppKit` controls under
//! that window's title bar, with Open in Default Browser and Clear Browsing
//! Data in its menu. Pages reach neither.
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
use serde::Serialize;
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use tauri::{Emitter, Manager, Webview, Window};
use tauri_plugin_dialog::{DialogExt, MessageDialogKind};
use tauri_plugin_opener::OpenerExt;

/// The `AppKit` controls of a browser in its own window.
struct Controls {
    address: Retained<NSTextField>,
    pick: Retained<NSButton>,
    pause: Retained<NSButton>,
    more: Retained<NSButton>,
    _target: Retained<Target>,
    window: Retained<NSWindow>,
}

struct Views {
    project: PathBuf,
    /// The web view, kept once Tauri hands it over.
    view: Option<Retained<WKWebView>>,
    /// The development server of the task that last used the browser.
    home: String,
    /// The task that last used the browser: the user's notes go to its Lead.
    task: Option<i64>,
    url: String,
    title: String,
    /// The role acting now.
    acting: Option<Acting>,
    /// A passing line, such as a finished download.
    notice: String,
    picking: bool,
    controls: Option<Controls>,
}

/// Which role acts in the browser, for which task, doing what.
#[derive(Clone, Serialize)]
pub struct Acting {
    pub role: String,
    pub task: i64,
    pub doing: String,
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
        /// Return in the address field.
        #[unsafe(method(navigate:))]
        fn navigate(&self, _sender: &AnyObject) {
            let label = &self.ivars().label;
            let typed = VIEWS.with_borrow(|views| {
                Some(views.get(label)?.controls.as_ref()?.address.stringValue().to_string())
            });
            if let Some(typed) = typed {
                go(label, Go::Address(typed));
            }
        }

        #[unsafe(method(togglePick:))]
        fn toggle_pick(&self, _sender: &AnyObject) {
            let label = &self.ivars().label;
            let on = !VIEWS.with_borrow(|views| views.get(label).is_some_and(|v| v.picking));
            point(label, on);
        }

        #[unsafe(method(goBack:))]
        fn go_back(&self, _sender: &AnyObject) {
            go(&self.ivars().label, Go::Back);
        }

        #[unsafe(method(goForward:))]
        fn go_forward(&self, _sender: &AnyObject) {
            go(&self.ivars().label, Go::Forward);
        }

        #[unsafe(method(reload:))]
        fn reload(&self, _sender: &AnyObject) {
            go(&self.ivars().label, Go::Reload);
        }

        #[unsafe(method(openOutside:))]
        fn open_outside(&self, _sender: &AnyObject) {
            open_outside(&self.ivars().label);
        }

        #[unsafe(method(togglePause:))]
        fn toggle_pause(&self, _sender: &AnyObject) {
            let label = &self.ivars().label;
            pause(label, !tab::is_paused(label));
        }

        #[unsafe(method(showMore:))]
        fn show_more(&self, _sender: &AnyObject) {
            let Some(main) = MainThreadMarker::new() else { return };
            VIEWS.with_borrow(|views| {
                let Some(controls) = views.get(&self.ivars().label).and_then(|v| v.controls.as_ref()) else {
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
                    item.setTarget(Some(self));
                }
                let below = NSPoint::new(0.0, controls.more.bounds().size.height + 4.0);
                menu.popUpMenuPositioningItem_atLocation_inView(None, below, Some(&controls.more));
            });
        }

        #[unsafe(method(clearData:))]
        fn clear_data(&self, _sender: &AnyObject) {
            clear(&self.ivars().label);
        }
    }
);

pub fn webview(label: &str) -> Option<Webview> {
    crate::window::APP.get()?.get_webview(label)
}

/// Runs `act` with the web view on the main thread.
pub fn web(label: &str, act: impl FnOnce(&WKWebView) + Send + 'static) {
    if let Some(webview) = webview(label) {
        let _ = webview.with_webview(move |webview| {
            // SAFETY: on macOS the platform web view is Tauri's WKWebView,
            // used here on the main thread where with_webview runs.
            act(unsafe { &*webview.inner().cast::<WKWebView>() });
        });
    }
}

fn on_main(act: impl FnOnce() + Send + 'static) {
    if MainThreadMarker::new().is_some() {
        act();
    } else if let Some(app) = crate::window::APP.get() {
        let _ = app.run_on_main_thread(act);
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

pub enum Go {
    Back,
    Forward,
    Reload,
    /// What the user typed; empty opens the last task's development server.
    Address(String),
}

pub fn go(label: &str, go: Go) {
    match go {
        // SAFETY: plain WebKit navigation on the main thread.
        Go::Back => web(label, |view| unsafe {
            view.goBack();
        }),
        // SAFETY: as above.
        Go::Forward => web(label, |view| unsafe {
            view.goForward();
        }),
        // SAFETY: as above.
        Go::Reload => web(label, |view| unsafe {
            view.reload();
        }),
        Go::Address(typed) => {
            let label = label.to_owned();
            on_main(move || {
                let home = VIEWS.with_borrow(|views| views.get(&label).map(|v| v.home.clone()));
                let Some(home) = home else { return };
                let typed = if typed.trim().is_empty() {
                    home
                } else {
                    address(&typed)
                };
                match (typed.parse(), webview(&label)) {
                    (Ok(url), Some(webview)) if browser::allowed_url(&typed).is_ok() => {
                        let _ = webview.navigate(url);
                    }
                    _ => say(&label, "Only http and https pages open"),
                }
            });
        }
    }
}

/// Starts or ends pointing at something to note.
pub fn point(label: &str, on: bool) {
    let label = label.to_owned();
    on_main(move || {
        let Some(main) = MainThreadMarker::new() else {
            return;
        };
        with_view(&label, |view| {
            // The page takes the keys and the first click; otherwise the click
            // only moves focus off the address field.
            if let Some(window) = view.window() {
                window.makeFirstResponder(Some(view));
            }
            note::pick(view, main, on);
        });
        VIEWS.with_borrow_mut(|views| {
            if let Some(views) = views.get_mut(&label) {
                views.picking = on;
                if let Some(controls) = &views.controls {
                    controls.pick.setState(isize::from(on));
                }
            }
        });
        tell(&label);
    });
}

/// Stops roles in the browser, or lets them back in.
pub fn pause(label: &str, paused: bool) {
    tab::set_paused(label, paused);
    let label = label.to_owned();
    on_main(move || {
        VIEWS.with_borrow(|views| {
            if let Some(controls) = views.get(&label).and_then(|v| v.controls.as_ref()) {
                pause_look(&controls.pause, paused);
            }
        });
        tell(&label);
    });
}

fn open_outside(label: &str) {
    let Some(webview) = webview(label) else {
        return;
    };
    if let Ok(url) = webview.url() {
        if matches!(url.scheme(), "http" | "https") {
            let _ = webview.opener().open_url(url.as_str(), None::<&str>);
        }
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

/// Keeps the new web view's state and lets its page report what the user
/// points at.
pub fn attach(webview: &Webview, project: &Path) {
    let label = webview.label().to_owned();
    let project = project.to_owned();
    let kept = webview.clone();
    on_main(move || {
        VIEWS.with_borrow_mut(|views| {
            views.insert(
                label.clone(),
                Views {
                    project,
                    view: None,
                    home: String::new(),
                    task: None,
                    url: String::new(),
                    title: String::new(),
                    acting: None,
                    notice: String::new(),
                    picking: false,
                    controls: None,
                },
            );
        });
        let _ = kept.with_webview(move |webview| {
            let Some(main) = MainThreadMarker::new() else {
                return;
            };
            // SAFETY: on macOS the platform web view is Tauri's WKWebView,
            // alive while the web view is; this runs on the main thread.
            let Some(view) = (unsafe { Retained::retain(webview.inner().cast::<WKWebView>()) })
            else {
                return;
            };
            note::install(&view, &label, main);
            VIEWS.with_borrow_mut(|views| {
                if let Some(views) = views.get_mut(&label) {
                    views.view = Some(view);
                }
            });
        });
    });
}

fn ns_window(window: &Window) -> Option<Retained<NSWindow>> {
    // SAFETY: Tauri's window handle on macOS is its NSWindow, alive while the
    // Tauri window is; callers run on the main thread.
    window
        .ns_window()
        .ok()
        .and_then(|pointer| unsafe { Retained::retain(pointer.cast::<NSWindow>()) })
}

/// Adds the controls to the browser's own window.
pub fn install(window: &Window, label: &str) {
    let window = window.clone();
    let label = label.to_owned();
    on_main(move || {
        let (Some(main), Some(ns)) = (MainThreadMarker::new(), ns_window(&window)) else {
            return;
        };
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
        let paused = tab::is_paused(&label);
        let pause = icon(main, &target, "stop.circle", "", sel!(togglePause:));
        pause_look(&pause, paused);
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
            if let Some(views) = views.get_mut(&label) {
                address.setStringValue(&NSString::from_str(&views.url));
                address.setPlaceholderString(Some(&NSString::from_str(&views.home)));
                pick.setState(isize::from(views.picking));
                ns.setTitle(&NSString::from_str(&views.title));
                views.controls = Some(Controls {
                    address,
                    pick,
                    pause,
                    more,
                    _target: target,
                    window: ns,
                });
            }
        });
        tell(&label);
    });
}

/// The browser's own window closed; the page draws its controls again.
pub fn uninstall(label: &str) {
    let label = label.to_owned();
    on_main(move || {
        VIEWS.with_borrow_mut(|views| {
            if let Some(views) = views.get_mut(&label) {
                views.controls = None;
            }
        });
        tell(&label);
    });
}

/// The task that last used the browser: an empty address opens its server.
pub fn home(label: &str, home: String, task: i64) {
    let label = label.to_owned();
    on_main(move || {
        VIEWS.with_borrow_mut(|views| {
            if let Some(views) = views.get_mut(&label) {
                views.task = Some(task);
                if views.home != home {
                    if let Some(controls) = &views.controls {
                        controls
                            .address
                            .setPlaceholderString(Some(&NSString::from_str(&home)));
                    }
                    views.home = home;
                }
            }
        });
        tell(&label);
    });
}

/// The web view closed; its state goes with it.
pub fn forget(label: &str) {
    if MainThreadMarker::new().is_some() {
        VIEWS.with_borrow_mut(|views| views.remove(label));
        note::forget(label);
    }
}

/// The project folder the browser belongs to.
pub fn project(label: &str) -> Option<PathBuf> {
    VIEWS.with_borrow(|views| Some(views.get(label)?.project.clone()))
}

/// The browser closed for good: the page forgets it.
pub fn closed(label: &str) {
    if let Some(app) = crate::window::APP.get() {
        let _ = app.emit_to(
            crate::window::MAIN,
            "browser",
            serde_json::json!({ "label": label, "closed": true }),
        );
    }
}

/// The task whose Lead gets the user's notes, if a task has used the browser.
pub fn task(label: &str) -> Option<i64> {
    VIEWS.with_borrow(|views| views.get(label)?.task)
}

/// Runs `act` with the web view on the main thread, if it is there.
pub fn with_view<T>(label: &str, act: impl FnOnce(&WKWebView) -> T) -> Option<T> {
    VIEWS.with_borrow(|views| views.get(label)?.view.as_deref().map(act))
}

/// The page ended pointing.
pub fn picked(label: &str) {
    VIEWS.with_borrow_mut(|views| {
        if let Some(views) = views.get_mut(label) {
            views.picking = false;
            if let Some(controls) = &views.controls {
                controls.pick.setState(0);
            }
        }
    });
    tell(label);
}

/// A passing line under the controls, until a role acts or the page changes.
pub fn say(label: &str, text: &str) {
    let label = label.to_owned();
    let text = text.to_owned();
    on_main(move || {
        VIEWS.with_borrow_mut(|views| {
            if let Some(views) = views.get_mut(&label) {
                views.notice = text;
            }
        });
        tell(&label);
    });
}

/// A page finished loading: show its address and title. `WebKit` may name the
/// page a moment after it finishes, so an untitled page is read again.
pub fn loaded(webview: &Webview) {
    shown(webview.clone(), 5);
}

fn shown(webview: Webview, tries: u8) {
    let url = webview.url().map(|u| u.to_string()).unwrap_or_default();
    let label = webview.label().to_owned();
    web(&label.clone(), move |view| {
        // SAFETY: a plain property read on the main thread.
        let title = unsafe { view.title() };
        let title = title.map(|t| t.to_string()).filter(|t| !t.is_empty());
        if title.is_none() && tries > 0 {
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(300)).await;
                shown(webview, tries - 1);
            });
        }
        VIEWS.with_borrow_mut(|views| {
            if let Some(views) = views.get_mut(&label) {
                views.url = if url == "about:blank" {
                    String::new()
                } else {
                    url
                };
                views.title = title.unwrap_or_default();
                views.notice.clear();
                if let Some(controls) = &views.controls {
                    controls
                        .address
                        .setStringValue(&NSString::from_str(&views.url));
                    controls.window.setTitle(&NSString::from_str(&views.title));
                }
            }
        });
        tell(&label);
    });
}

/// Says which role acts, or clears it.
pub fn acting(label: &str, acting: Option<Acting>) {
    let label = label.to_owned();
    on_main(move || {
        VIEWS.with_borrow_mut(|views| {
            if let Some(views) = views.get_mut(&label) {
                views.acting = acting;
                if views.acting.is_some() {
                    views.notice.clear();
                }
            }
        });
        tell(&label);
    });
}

/// What the main window's page shows of one browser.
#[derive(Serialize)]
struct Shown<'a> {
    label: &'a str,
    project: String,
    url: &'a str,
    title: &'a str,
    acting: Option<&'a Acting>,
    notice: &'a str,
    paused: bool,
    picking: bool,
    /// In its own window rather than a task's column.
    detached: bool,
    task: Option<i64>,
}

/// Tells the main window's page what the browser shows now; in its own window
/// the subtitle says which role acts.
pub fn tell(label: &str) {
    let Some(app) = crate::window::APP.get() else {
        return;
    };
    let paused = tab::is_paused(label);
    VIEWS.with_borrow(|views| {
        let Some(views) = views.get(label) else {
            return;
        };
        if let Some(controls) = &views.controls {
            let line = match &views.acting {
                Some(acting) => format!("{} is {}", acting.role, acting.doing),
                None if paused => "Roles paused".into(),
                None => views.notice.clone(),
            };
            controls.window.setSubtitle(&NSString::from_str(&line));
        }
        let shown = Shown {
            label,
            project: views.project.display().to_string(),
            url: &views.url,
            title: &views.title,
            acting: views.acting.as_ref(),
            notice: &views.notice,
            paused,
            picking: views.picking,
            detached: views.controls.is_some(),
            task: views.task,
        };
        let _ = app.emit_to(crate::window::MAIN, "browser", &shown);
    });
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

/// Asks, then closes the browser and removes the project's logins, cookies and
/// site data. Downloads stay.
fn clear(label: &str) {
    let (Some(main), Some(webview)) = (MainThreadMarker::new(), webview(label)) else {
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
    let app = webview.app_handle().clone();
    if let Err(error) = tab::close(&app, label) {
        app_desktop::diagnostic!(
            "shell",
            "could not close the browser to clear its data: {error}"
        );
        clear_failed(&app);
        return;
    }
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
