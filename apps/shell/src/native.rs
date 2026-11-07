//! macOS services the shell calls through objc2: the sleep assertion, user
//! defaults, the pasteboard, the source editor and notifications.
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_foundation::{NSActivityOptions, NSObjectProtocol, NSProcessInfo, NSString};
use std::sync::Mutex;

struct Token(Retained<ProtocolObject<dyn NSObjectProtocol>>);
// SAFETY: the activity token is an immutable Foundation object; it is only
// passed back to NSProcessInfo, which is thread-safe.
unsafe impl Send for Token {}

/// Keeps the Mac from idle sleep while tasks run, as the native app did.
#[derive(Default)]
pub struct Activity(Mutex<Option<Token>>);
impl Activity {
    pub fn set(&self, working: bool) {
        let Ok(mut token) = self.0.lock() else { return };
        let info = NSProcessInfo::processInfo();
        match (working, token.is_some()) {
            (true, false) => {
                let reason = NSString::from_str("Bremen tasks are running");
                *token = Some(Token(info.beginActivityWithOptions_reason(
                    NSActivityOptions::IdleSystemSleepDisabled,
                    &reason,
                )));
            }
            (false, true) => {
                if let Some(Token(activity)) = token.take() {
                    // SAFETY: the token came from beginActivity on this process info and ends once.
                    unsafe { info.endActivity(&activity) };
                }
            }
            _ => {}
        }
    }
}

/// The keys the native app kept in user defaults, under the same names.
pub mod defaults {
    use objc2_foundation::{NSData, NSString, NSUserDefaults};

    pub fn flag(key: &str) -> bool {
        NSUserDefaults::standardUserDefaults().boolForKey(&NSString::from_str(key))
    }
    pub fn set_flag(key: &str, value: bool) {
        NSUserDefaults::standardUserDefaults().setBool_forKey(value, &NSString::from_str(key));
    }
    // The sidebar's saved choices are JSON stored as data.
    pub fn data(key: &str) -> Option<String> {
        let data = NSUserDefaults::standardUserDefaults().dataForKey(&NSString::from_str(key))?;
        String::from_utf8(data.to_vec()).ok()
    }
    pub fn set_data(key: &str, value: &str) {
        let data = NSData::with_bytes(value.as_bytes());
        // SAFETY: NSData is a property-list object, which user defaults store.
        unsafe {
            NSUserDefaults::standardUserDefaults()
                .setObject_forKey(Some(&data), &NSString::from_str(key))
        };
    }
}

pub mod pasteboard {
    use objc2_app_kit::{
        NSBitmapImageFileType, NSBitmapImageRep, NSPasteboard, NSPasteboardTypeFileURL,
        NSPasteboardTypePNG, NSPasteboardTypeString, NSPasteboardTypeTIFF,
    };
    use objc2_foundation::{NSDictionary, NSString, NSURL};

    pub fn write_string(text: &str) {
        let board = NSPasteboard::generalPasteboard();
        board.clearContents();
        // SAFETY: the type is AppKit's own string type constant.
        unsafe { board.setString_forType(&NSString::from_str(text), NSPasteboardTypeString) };
    }
    /// Copied files, as absolute paths.
    pub fn file_paths() -> Vec<String> {
        let board = NSPasteboard::generalPasteboard();
        let Some(items) = board.pasteboardItems() else {
            return Vec::new();
        };
        items
            .iter()
            .filter_map(|item| {
                // SAFETY: the type is AppKit's own file URL type constant.
                let text = unsafe { item.stringForType(NSPasteboardTypeFileURL) }?;
                let url = NSURL::URLWithString(&text)?;
                url.isFileURL()
                    .then(|| url.path())
                    .flatten()
                    .map(|path| path.to_string())
            })
            .collect()
    }
    /// A copied picture as PNG, unless text was copied too.
    pub fn image_png() -> Option<Vec<u8>> {
        let board = NSPasteboard::generalPasteboard();
        // SAFETY: the types are AppKit's own pasteboard type constants.
        unsafe {
            if board.stringForType(NSPasteboardTypeString).is_some() {
                return None;
            }
            if let Some(png) = board.dataForType(NSPasteboardTypePNG) {
                return Some(png.to_vec());
            }
            let tiff = board.dataForType(NSPasteboardTypeTIFF)?;
            let image = NSBitmapImageRep::imageRepWithData(&tiff)?;
            image
                .representationUsingType_properties(
                    NSBitmapImageFileType::PNG,
                    &NSDictionary::new(),
                )
                .map(|d| d.to_vec())
        }
    }
}

/// Opens a folder in the Mac's default source code editor.
pub fn open_with_editor(path: &str) -> Result<(), String> {
    use objc2_app_kit::NSWorkspace;
    use objc2_uniform_type_identifiers::UTType;
    let kind = UTType::typeWithIdentifier(&NSString::from_str("public.source-code"))
        .ok_or("No source code type")?;
    let app = NSWorkspace::sharedWorkspace()
        .URLForApplicationToOpenContentType(&kind)
        .ok_or("No source code editor")?;
    let app = app.path().ok_or("No source code editor")?.to_string();
    std::process::Command::new("/usr/bin/open")
        .args(["-a", &app, path])
        .status()
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// Task notifications through the system's notification center, so a click
/// opens the task and banners show while the app is in front, as before.
pub mod notifications {
    use crate::window::{show, MAIN};
    use block2::{DynBlock, RcBlock};
    use objc2::rc::Retained;
    use objc2::runtime::{Bool, NSObject, NSObjectProtocol, ProtocolObject};
    use objc2::{define_class, msg_send, MainThreadOnly};
    use objc2_foundation::{MainThreadMarker, NSArray, NSError, NSString};
    use objc2_user_notifications::{
        UNAuthorizationOptions, UNMutableNotificationContent, UNNotification,
        UNNotificationPresentationOptions, UNNotificationRequest, UNNotificationResponse,
        UNNotificationSound, UNUserNotificationCenter, UNUserNotificationCenterDelegate,
    };
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::OnceLock;
    use tauri::{AppHandle, Emitter};

    static APP: OnceLock<AppHandle> = OnceLock::new();
    static ASKED: AtomicBool = AtomicBool::new(false);

    define_class!(
        #[unsafe(super(NSObject))]
        #[thread_kind = MainThreadOnly]
        #[name = "BremenNotificationDelegate"]
        struct Delegate;

        unsafe impl NSObjectProtocol for Delegate {}

        unsafe impl UNUserNotificationCenterDelegate for Delegate {
            // While the app is in front, other tasks' changes still show as banners.
            #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
            fn will_present(
                &self,
                _center: &UNUserNotificationCenter,
                _notification: &UNNotification,
                handler: &DynBlock<dyn Fn(UNNotificationPresentationOptions)>,
            ) {
                handler.call((UNNotificationPresentationOptions::Banner
                    | UNNotificationPresentationOptions::List
                    | UNNotificationPresentationOptions::Sound,));
            }
            // A click opens its task.
            #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
            fn did_receive(
                &self,
                _center: &UNUserNotificationCenter,
                response: &UNNotificationResponse,
                handler: &DynBlock<dyn Fn()>,
            ) {
                let id = response.notification().request().identifier().to_string();
                if let (Some(app), Some(task)) = (
                    APP.get(),
                    id.strip_prefix("task-").and_then(|t| t.parse::<i64>().ok()),
                ) {
                    show(app);
                    let _ = app.emit_to(MAIN, "open-task", task);
                }
                handler.call(());
            }
        }
    );

    // A bare executable has no bundle, and the center refuses to exist without one.
    fn center() -> Option<Retained<UNUserNotificationCenter>> {
        objc2_foundation::NSBundle::mainBundle().bundleIdentifier()?;
        Some(UNUserNotificationCenter::currentNotificationCenter())
    }

    pub fn start(app: &AppHandle) {
        let _ = APP.set(app.clone());
        let (Some(center), Some(main)) = (center(), MainThreadMarker::new()) else {
            return;
        };
        // SAFETY: Delegate is an NSObject subclass whose plain init needs no arguments.
        let delegate: Retained<Delegate> = unsafe { msg_send![Delegate::alloc(main), init] };
        center.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        // The center holds its delegate weakly; this one lives as long as the app.
        std::mem::forget(delegate);
    }

    fn identifier(task: i64) -> Retained<NSString> {
        NSString::from_str(&format!("task-{task}"))
    }

    pub fn post(task: i64, title: &str, body: &str, sound: bool) {
        let Some(center) = center() else { return };
        let content = UNMutableNotificationContent::new();
        content.setTitle(&NSString::from_str(title));
        content.setBody(&NSString::from_str(body));
        if sound {
            content.setSound(Some(&UNNotificationSound::defaultSound()));
        }
        content.setThreadIdentifier(&identifier(task));
        // One notification per task: a newer state replaces the last.
        let request = UNNotificationRequest::requestWithIdentifier_content_trigger(
            &identifier(task),
            &content,
            None,
        );
        center.addNotificationRequest_withCompletionHandler(&request, None);
    }

    /// Asks for permission once the user has work to hear about, not on an
    /// empty first run, and clears the shown task's notification.
    pub fn seen(task: Option<i64>, ask: bool) {
        let Some(center) = center() else { return };
        if ask && !ASKED.swap(true, Ordering::Relaxed) {
            let done = RcBlock::new(|_: Bool, _: *mut NSError| {});
            center.requestAuthorizationWithOptions_completionHandler(
                UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound,
                &done,
            );
        }
        if let Some(task) = task {
            center.removeDeliveredNotificationsWithIdentifiers(&NSArray::from_retained_slice(&[
                identifier(task),
            ]));
        }
    }
}

/// Quitting from the Dock, by logging out or by any other quit request asks
/// first while work runs, as the menu's Quit does. tao, under Tauri, does not
/// answer `applicationShouldTerminate:`, so the shell adds it to tao's app
/// delegate: an unconfirmed quit is cancelled and handed to the page, which
/// asks, stops the core and then exits for real.
pub mod terminate {
    use crate::window::{show, MAIN};
    use objc2::runtime::{AnyClass, AnyObject, Imp, Sel};
    use objc2::{ffi, sel};
    use objc2_app_kit::NSApplication;
    use objc2_foundation::MainThreadMarker;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::OnceLock;
    use tauri::{AppHandle, Emitter};

    static APP: OnceLock<AppHandle> = OnceLock::new();
    static CONFIRMED: AtomicBool = AtomicBool::new(false);

    // NSApplicationTerminateReply: cancel, now.
    const CANCEL: usize = 0;
    const NOW: usize = 1;

    extern "C-unwind" fn should_terminate(
        _this: *mut AnyObject,
        _cmd: Sel,
        _sender: *mut AnyObject,
    ) -> usize {
        if CONFIRMED.load(Ordering::Relaxed) {
            return NOW;
        }
        if let Some(app) = APP.get() {
            show(app);
            let _ = app.emit_to(MAIN, "command", "quit");
        }
        CANCEL
    }

    /// The page decided to quit; the next termination request goes through.
    pub fn confirm() {
        CONFIRMED.store(true, Ordering::Relaxed);
    }

    pub fn install(app: &AppHandle) {
        let _ = APP.set(app.clone());
        let Some(main) = MainThreadMarker::new() else {
            return;
        };
        let Some(delegate) = NSApplication::sharedApplication(main).delegate() else {
            return;
        };
        let object: &AnyObject = (*delegate).as_ref();
        let class: &AnyClass = object.class();
        let method: unsafe extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject) -> usize =
            should_terminate;
        // SAFETY: the function matches applicationShouldTerminate:'s signature
        // (NSUInteger from self, _cmd and an NSApplication), described by the
        // type encoding "Q@:@". Replacing only adds or overrides that method on
        // the delegate's own class.
        unsafe {
            let imp: Imp = std::mem::transmute(method);
            ffi::class_replaceMethod(
                std::ptr::from_ref(class).cast_mut(),
                sel!(applicationShouldTerminate:),
                imp,
                c"Q@:@".as_ptr(),
            );
        }
    }
}
