//! The user's notes on a page. The user points at an element or drags over an
//! area; `page.js` reports it through a handler that only `WebKit`'s client world
//! can reach, so the page cannot point for the user. The note is written in an
//! `AppKit` popover the page cannot touch, and goes to the main window's page,
//! which sends it to the task's Lead through the ordinary user-message path.
use super::{chrome, driver};
use app_desktop::browser::{self, Target};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{define_class, msg_send, sel, DefinedClass, MainThreadOnly};
use objc2_app_kit::{
    NSButton, NSColor, NSEventModifierFlags, NSImageSymbolConfiguration, NSPopover,
    NSPopoverBehavior, NSStackView, NSTextField, NSTextView, NSUserInterfaceLayoutOrientation,
    NSViewController,
};
use objc2_foundation::{
    MainThreadMarker, NSEdgeInsets, NSPoint, NSRect, NSRectEdge, NSSize, NSString,
};
use objc2_web_kit::{WKScriptMessage, WKScriptMessageHandler, WKUserContentController, WKWebView};
use std::cell::RefCell;
use std::collections::HashMap;
use tauri::Emitter;

// page.js posts to `webkit.messageHandlers.bremenNote`; the names must match.
const HANDLER: &str = "bremenNote";

struct Draft {
    target: Target,
    /// What the user pointed at, in the web view's points.
    rect: NSRect,
    task: Option<i64>,
    words: Retained<NSTextView>,
    popover: Retained<NSPopover>,
    _send: Retained<Send>,
}

thread_local! {
    // One open note per window, on the main thread.
    static DRAFTS: RefCell<HashMap<String, Draft>> = RefCell::new(HashMap::new());
}

pub struct Label {
    label: String,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "BremenBrowserNoteHandler"]
    #[ivars = Label]
    struct Handler;

    unsafe impl NSObjectProtocol for Handler {}

    unsafe impl WKScriptMessageHandler for Handler {
        #[unsafe(method(userContentController:didReceiveScriptMessage:))]
        fn did_receive(&self, _controller: &WKUserContentController, message: &WKScriptMessage) {
            // SAFETY: the body is what page.js posted: a JSON string.
            let body = unsafe { message.body() };
            let Some(body) = body.downcast_ref::<NSString>().map(|b| b.to_string()) else {
                return;
            };
            let label = &self.ivars().label;
            chrome::picked(label);
            // Escape posts {"cancel": true}; anything else is what the user pointed at.
            let cancelled = serde_json::from_str::<serde_json::Value>(&body)
                .is_ok_and(|message| message["cancel"] == true);
            if cancelled {
                return;
            }
            if let Ok(target) = serde_json::from_str::<Target>(&body) {
                compose(label, target);
            }
        }
    }
);

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "BremenBrowserNoteSend"]
    #[ivars = Label]
    struct Send;

    impl Send {
        #[unsafe(method(send:))]
        fn send(&self, _sender: &AnyObject) {
            send(&self.ivars().label);
        }
    }
);

/// Lets the window's client world report what the user points at.
pub fn install(view: &WKWebView, label: &str, main: MainThreadMarker) {
    let handler = Handler::alloc(main).set_ivars(Label {
        label: label.to_owned(),
    });
    // SAFETY: Handler is an NSObject subclass whose plain init needs no arguments.
    let handler: Retained<Handler> = unsafe { msg_send![super(handler), init] };
    // SAFETY: the content controller keeps the handler for the web view's life;
    // the handler belongs to the client world, which the page cannot reach.
    unsafe {
        view.configuration()
            .userContentController()
            .addScriptMessageHandler_contentWorld_name(
                ProtocolObject::from_ref(&*handler),
                &driver::client_world(main),
                &NSString::from_str(HANDLER),
            );
    }
}

/// Starts or ends pointing in the page.
pub fn pick(view: &WKWebView, main: MainThreadMarker, on: bool) {
    let step = serde_json::json!({ "action": if on { "pick" } else { "unpick" } });
    // SAFETY: WebKit runs the body in the client world; no result is needed.
    unsafe {
        view.callAsyncJavaScript_arguments_inFrame_inContentWorld_completionHandler(
            &NSString::from_str(&driver::page_script(&step)),
            None,
            None,
            &driver::client_world(main),
            None,
        );
    }
}

/// Opens the note popover beside what the user pointed at.
fn compose(label: &str, target: Target) {
    let Some(main) = MainThreadMarker::new() else {
        return;
    };
    let task = chrome::task(label);
    let send = Send::alloc(main).set_ivars(Label {
        label: label.to_owned(),
    });
    // SAFETY: Send is an NSObject subclass whose plain init needs no arguments.
    let send: Retained<Send> = unsafe { msg_send![super(send), init] };
    let column = NSStackView::new(main);
    column.setOrientation(NSUserInterfaceLayoutOrientation::Vertical);
    // Product decision: the note popover keeps 12 points of space around its parts.
    column.setEdgeInsets(NSEdgeInsets {
        top: 12.0,
        left: 12.0,
        bottom: 12.0,
        right: 12.0,
    });
    column.setSpacing(8.0);
    let to = NSTextField::labelWithString(
        &NSString::from_str(if task.is_some() {
            "To Lead"
        } else {
            "No task to send to"
        }),
        main,
    );
    to.setTextColor(Some(&NSColor::secondaryLabelColor()));
    let scroll = NSTextView::scrollableTextView(main);
    // Product decision: the note field is 300 × 72 points, room for three lines.
    scroll
        .widthAnchor()
        .constraintEqualToConstant(300.0)
        .setActive(true);
    scroll
        .heightAnchor()
        .constraintEqualToConstant(72.0)
        .setActive(true);
    let Some(words) = scroll
        .documentView()
        .and_then(|view| view.downcast::<NSTextView>().ok())
    else {
        return;
    };
    let button = NSButton::new(main);
    chrome::look(&button, "arrow.up.circle.fill", "Send to Lead (⌘↩)");
    button.setBordered(false);
    // Product decision: the send arrow is 20 points, the size of the composer's.
    button.setSymbolConfiguration(Some(
        &NSImageSymbolConfiguration::configurationWithPointSize_weight(20.0, 0.0),
    ));
    button.setKeyEquivalent(&NSString::from_str("\r"));
    button.setKeyEquivalentModifierMask(NSEventModifierFlags::Command);
    button.setEnabled(task.is_some());
    // SAFETY: the target outlives the button; DRAFTS keeps both.
    unsafe {
        button.setTarget(Some(&send));
        button.setAction(Some(sel!(send:)));
    }
    column.addArrangedSubview(&to);
    column.addArrangedSubview(&scroll);
    column.addArrangedSubview(&button);
    let controller = NSViewController::new(main);
    controller.setView(&column);
    let popover = NSPopover::new(main);
    popover.setBehavior(NSPopoverBehavior::Transient);
    popover.setContentViewController(Some(&controller));
    let [x, y, width, height] = target.rect;
    let rect = NSRect::new(
        NSPoint::new(x, y),
        NSSize::new(width.max(1.0), height.max(1.0)),
    );
    let shown = chrome::with_view(label, |view| {
        popover.showRelativeToRect_ofView_preferredEdge(rect, view, NSRectEdge::MaxY);
    });
    if shown.is_none() {
        return;
    }
    if let Some(window) = words.window() {
        window.makeFirstResponder(Some(&words));
    }
    DRAFTS.with_borrow_mut(|drafts| {
        if let Some(old) = drafts.insert(
            label.to_owned(),
            Draft {
                target,
                rect,
                task,
                words,
                popover,
                _send: send,
            },
        ) {
            old.popover.close();
        }
    });
}

/// Takes a picture of what the user pointed at and hands the note to the main
/// window's page, which sends it to the task's Lead.
fn send(label: &str) {
    let Some(draft) = DRAFTS.with_borrow_mut(|drafts| drafts.remove(label)) else {
        return;
    };
    let words = draft.words.string().to_string();
    let Some(task) = draft.task.filter(|_| !words.trim().is_empty()) else {
        DRAFTS.with_borrow_mut(|drafts| drafts.insert(label.to_owned(), draft));
        return;
    };
    draft.popover.close();
    let text = browser::note(&draft.target, &words);
    let Some(main) = MainThreadMarker::new() else {
        return;
    };
    let rect = draft.rect;
    let owner = label.to_owned();
    chrome::with_view(label, move |view| {
        driver::snapshot(view, main, Some(rect), move |image| {
            let paths: Vec<String> = image
                .ok()
                .and_then(|image| save(&image.data))
                .into_iter()
                .collect();
            if let Some(app) = crate::window::APP.get() {
                let _ = app.emit_to(
                    crate::window::MAIN,
                    "browser-note",
                    serde_json::json!({ "task_id": task, "text": text, "paths": paths, "temporary": true }),
                );
            }
            chrome::say(&owner, "Note sent to Lead");
        });
    });
}

// The picture goes to a temporary file, as a pasted image does; the page
// imports it as an attachment and the file is removed after import.
fn save(jpeg: &[u8]) -> Option<String> {
    let folder = std::env::temp_dir().join(format!("bremen-note-{}", std::process::id()));
    std::fs::create_dir_all(&folder).ok()?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or_default();
    let file = folder.join(format!("Note-{stamp}.jpg"));
    std::fs::write(&file, jpeg).ok()?;
    Some(file.display().to_string())
}

/// The window closed; an open note goes with it.
pub fn forget(label: &str) {
    if MainThreadMarker::new().is_some() {
        DRAFTS.with_borrow_mut(|drafts| drafts.remove(label));
    }
}
