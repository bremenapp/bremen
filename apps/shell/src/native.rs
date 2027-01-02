//! macOS services the shell calls through objc2: the sleep assertion, user
//! defaults, the pasteboard, the source editor, app icons for the Open menu,
//! the Dock icon, the saved appearance, notifications and their permission,
//! the login item, and the confirmation every quit goes through.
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

    /// The first window close showed its notice.
    pub const CLOSE_NOTICE_SHOWN: &str = "closeNoticeShown";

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
        NSBitmapImageFileType, NSBitmapImageRep, NSPasteboard, NSPasteboardNameDrag,
        NSPasteboardTypeFileURL, NSPasteboardTypePNG, NSPasteboardTypeString, NSPasteboardTypeTIFF,
    };
    use objc2_foundation::{NSDictionary, NSString, NSURL};

    pub fn write_string(text: &str) -> bool {
        let board = NSPasteboard::generalPasteboard();
        board.clearContents();
        // SAFETY: the type is AppKit's own string type constant.
        unsafe { board.setString_forType(&NSString::from_str(text), NSPasteboardTypeString) }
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
        // SAFETY: the type is AppKit's own string type constant.
        if unsafe { board.stringForType(NSPasteboardTypeString) }.is_some() {
            return None;
        }
        png(&board)
    }
    /// A dragged picture that is not a file, such as one from a web page, as PNG.
    pub fn dragged_png() -> Option<Vec<u8>> {
        // SAFETY: the name is AppKit's own drag pasteboard constant.
        png(&NSPasteboard::pasteboardWithName(unsafe {
            NSPasteboardNameDrag
        }))
    }
    fn png(board: &NSPasteboard) -> Option<Vec<u8>> {
        // SAFETY: the types are AppKit's own pasteboard type constants.
        unsafe {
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

/// Sets the Dock icon for an appearance: porcelain in the light one, ink in the
/// dark one. The bundle has one AppIcon.icns, the ink tile, so Finder and a quit
/// app's Dock tile keep it; a running Bremen follows its window. Tauri also sets
/// the Dock icon from icons/icon.png when the app is ready, so call this after.
/// The running bundle's ID, which a source build changes from Tauri's
/// config; none for a bare executable.
pub fn bundle_id() -> Option<String> {
    objc2_foundation::NSBundle::mainBundle()
        .bundleIdentifier()
        .map(|id| id.to_string())
}

pub fn dock_icon(theme: tauri::Theme) {
    use objc2::AnyThread;
    use objc2_app_kit::{NSApplication, NSImage};
    use objc2_foundation::{MainThreadMarker, NSData};
    static LIGHT: &[u8] = include_bytes!("../icons/icon-light.png");
    static DARK: &[u8] = include_bytes!("../icons/icon.png");
    let Some(main) = MainThreadMarker::new() else {
        return;
    };
    let png = if matches!(theme, tauri::Theme::Light) {
        LIGHT
    } else {
        DARK
    };
    let Some(image) = NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(png)) else {
        return;
    };
    // SAFETY: on the main thread, with an image that lives for the call.
    unsafe { NSApplication::sharedApplication(main).setApplicationIconImage(Some(&image)) };
}

/// The app the page names "finder", "editor" or "terminal", as an app path:
/// what Open uses and whose icon its menu shows.
pub fn named_app(which: &str) -> Option<String> {
    match which {
        "finder" => Some("/System/Library/CoreServices/Finder.app".to_owned()),
        "terminal" => Some("/System/Applications/Utilities/Terminal.app".to_owned()),
        "editor" => source_editor(),
        _ => None,
    }
}

/// An app's own icon for a menu item, by the name the page uses for it. Each
/// app path is drawn once; the default editor can change, so the key is the path.
pub fn app_icon(which: &str) -> Option<tauri::image::Image<'static>> {
    use std::collections::HashMap;
    use std::sync::OnceLock;
    type Icons = Mutex<HashMap<String, Option<tauri::image::Image<'static>>>>;
    static ICONS: OnceLock<Icons> = OnceLock::new();
    let path = named_app(which)?;
    let icons = ICONS.get_or_init(Icons::default);
    if let Some(icon) = icons.lock().ok()?.get(&path) {
        return icon.clone();
    }
    let icon = draw_icon(&path);
    icons.lock().ok()?.insert(path, icon.clone());
    icon
}

fn draw_icon(path: &str) -> Option<tauri::image::Image<'static>> {
    use objc2::AnyThread;
    use objc2_app_kit::{NSBitmapImageFileType, NSBitmapImageRep, NSWorkspace};
    use objc2_foundation::{NSDictionary, NSPoint, NSRect, NSSize};
    let image = NSWorkspace::sharedWorkspace().iconForFile(&NSString::from_str(path));
    // Product decision: menu icons are 16pt, drawn from the 32px representation.
    let mut rect = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(32.0, 32.0));
    // SAFETY: the rect lives for the call; no context or hints are passed.
    let picture = unsafe { image.CGImageForProposedRect_context_hints(&mut rect, None, None) }?;
    let bitmap = NSBitmapImageRep::initWithCGImage(NSBitmapImageRep::alloc(), &picture);
    // SAFETY: PNG with no properties is a valid representation request.
    let png = unsafe {
        bitmap.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new())
    }?
    .to_vec();
    let mut decoder = png::Decoder::new(std::io::Cursor::new(png));
    decoder.set_transformations(
        png::Transformations::EXPAND | png::Transformations::STRIP_16 | png::Transformations::ALPHA,
    );
    let mut reader = decoder.read_info().ok()?;
    let mut rgba = vec![0; reader.output_buffer_size()?];
    let frame = reader.next_frame(&mut rgba).ok()?;
    if frame.color_type != png::ColorType::Rgba {
        return None;
    }
    rgba.truncate(frame.buffer_size());
    Some(tauri::image::Image::new_owned(
        rgba,
        frame.width,
        frame.height,
    ))
}

/// The Mac's default source code editor, as an app path.
pub fn source_editor() -> Option<String> {
    use objc2_app_kit::NSWorkspace;
    use objc2_uniform_type_identifiers::UTType;
    let kind = UTType::typeWithIdentifier(&NSString::from_str("public.source-code"))?;
    let app = NSWorkspace::sharedWorkspace().URLForApplicationToOpenContentType(&kind)?;
    Some(app.path()?.to_string())
}

/// Task notifications through the system's notification center, so a click
/// opens the task and banners show while the app is in front, as before.
pub mod notifications {
    use crate::window::{open_task, APP};
    use block2::{DynBlock, RcBlock};
    use objc2::rc::Retained;
    use objc2::runtime::{Bool, NSObject, NSObjectProtocol, ProtocolObject};
    use objc2::{define_class, msg_send, MainThreadOnly};
    use objc2_foundation::{MainThreadMarker, NSArray, NSError, NSString};
    use objc2_user_notifications::{
        UNAuthorizationOptions, UNAuthorizationStatus, UNMutableNotificationContent,
        UNNotification, UNNotificationPresentationOptions, UNNotificationRequest,
        UNNotificationResponse, UNNotificationSettings, UNNotificationSound,
        UNUserNotificationCenter, UNUserNotificationCenterDelegate,
    };
    use std::ptr::NonNull;
    use std::sync::atomic::{AtomicBool, Ordering};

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
                    open_task(app, task);
                }
                handler.call(());
            }
        }
    );

    // A bare executable has no bundle, and the center refuses to exist without one.
    fn center() -> Option<Retained<UNUserNotificationCenter>> {
        super::bundle_id()?;
        Some(UNUserNotificationCenter::currentNotificationCenter())
    }

    pub fn start() {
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

    /// Bremen's own notification sounds, in the app's Resources
    /// (apps/shell/sounds/make.py). macOS plays its default sound when the file
    /// is missing.
    #[derive(Clone, Copy, serde::Deserialize)]
    #[serde(rename_all = "lowercase")]
    pub enum Sound {
        /// A task that needs the user.
        Turn,
        /// A finished task.
        Done,
    }

    impl Sound {
        fn file(self) -> &'static str {
            match self {
                Sound::Turn => "bremen-turn.wav",
                Sound::Done => "bremen-done.wav",
            }
        }
    }

    /// Settings › Notifications: whether macOS lets Bremen post. None when
    /// there is no notification center (a bare executable has no bundle).
    #[derive(Clone, Copy, serde::Serialize)]
    #[serde(rename_all = "snake_case")]
    pub enum Permission {
        Allowed,
        Denied,
        NotAsked,
    }

    /// Calls `done` once, on a thread of the center's choosing.
    pub fn permission(done: impl FnOnce(Option<Permission>) + Send + 'static) {
        let Some(center) = center() else {
            return done(None);
        };
        let once = std::sync::Mutex::new(Some(done));
        let block = RcBlock::new(move |settings: NonNull<UNNotificationSettings>| {
            // SAFETY: the center passes a settings object that lives for the call.
            let status = unsafe { settings.as_ref() }.authorizationStatus();
            let state = match status {
                UNAuthorizationStatus::NotDetermined => Permission::NotAsked,
                UNAuthorizationStatus::Denied => Permission::Denied,
                _ => Permission::Allowed,
            };
            if let Some(done) = once.lock().ok().and_then(|mut done| done.take()) {
                done(Some(state));
            }
        });
        center.getNotificationSettingsWithCompletionHandler(&block);
    }

    /// Asks macOS now, as the first task that needs the user would, then
    /// reports the answer.
    pub fn ask(done: impl FnOnce(Option<Permission>) + Send + 'static) {
        let Some(center) = center() else {
            return done(None);
        };
        ASKED.store(true, Ordering::Relaxed);
        let once = std::sync::Mutex::new(Some(done));
        let block = RcBlock::new(move |_: Bool, _: *mut NSError| {
            if let Some(done) = once.lock().ok().and_then(|mut done| done.take()) {
                permission(done);
            }
        });
        center.requestAuthorizationWithOptions_completionHandler(
            UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound,
            &block,
        );
    }

    pub fn post(task: i64, title: &str, body: &str, sound: Option<Sound>) {
        let Some(center) = center() else { return };
        let content = UNMutableNotificationContent::new();
        content.setTitle(&NSString::from_str(title));
        content.setBody(&NSString::from_str(body));
        if let Some(sound) = sound {
            let file = NSString::from_str(sound.file());
            content.setSound(Some(&UNNotificationSound::soundNamed(&file)));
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
    pub fn seen(tasks: &[i64], ask: bool) {
        let Some(center) = center() else { return };
        if ask && !ASKED.swap(true, Ordering::Relaxed) {
            let done = RcBlock::new(|_: Bool, _: *mut NSError| {});
            center.requestAuthorizationWithOptions_completionHandler(
                UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound,
                &done,
            );
        }
        if !tasks.is_empty() {
            let identifiers: Vec<_> = tasks.iter().map(|task| identifier(*task)).collect();
            center.removeDeliveredNotificationsWithIdentifiers(&NSArray::from_retained_slice(
                &identifiers,
            ));
        }
    }
}

/// Settings › Appearance: light, dark, or the Mac's own. Kept in user
/// defaults and set for the whole app, so the window, the browser and the menus
/// follow it. `BREMEN_APPEARANCE=light` or `dark` pins one for a launch, to check
/// both without changing the setting.
pub mod appearance {
    use super::defaults;
    use tauri::Theme;

    const KEY: &str = "appearance";

    /// "light", "dark" or "system".
    pub fn saved() -> &'static str {
        match defaults::data(KEY).as_deref() {
            Some("light") => "light",
            Some("dark") => "dark",
            _ => "system",
        }
    }

    pub fn save(value: &str) {
        defaults::set_data(KEY, value);
    }

    pub fn theme(value: &str) -> Option<Theme> {
        match value {
            "light" => Some(Theme::Light),
            "dark" => Some(Theme::Dark),
            _ => None,
        }
    }

    pub fn pinned() -> bool {
        theme(std::env::var("BREMEN_APPEARANCE").as_deref().unwrap_or("")).is_some()
    }

    /// What the app shows at launch: the pinned one, else the saved one.
    pub fn current() -> Option<Theme> {
        theme(&std::env::var("BREMEN_APPEARANCE").unwrap_or_default()).or_else(|| theme(saved()))
    }
}

/// Settings › Open at login: the app's own login item through `ServiceManagement`
/// (`SMAppService.mainAppService`, macOS 13), which macOS lists under Login
/// Items. Called by name, as objc2 has no `ServiceManagement` crate in the tree.
pub mod login_item {
    use objc2::msg_send;
    use objc2::rc::Retained;
    use objc2::runtime::{AnyClass, AnyObject};
    use objc2_foundation::NSError;

    #[link(name = "ServiceManagement", kind = "framework")]
    unsafe extern "C" {}

    fn service() -> Option<Retained<AnyObject>> {
        let class = AnyClass::get(c"SMAppService")?;
        // SAFETY: +mainAppService takes no arguments and returns the app's service.
        Some(unsafe { msg_send![class, mainAppService] })
    }

    /// `SMAppServiceStatus`: enabled (1), or waiting for the user's approval in
    /// System Settings (2), which macOS asks for itself.
    pub fn on() -> bool {
        service().is_some_and(|service| {
            // SAFETY: -status takes no arguments and returns an NSInteger.
            let status: isize = unsafe { msg_send![&*service, status] };
            matches!(status, 1 | 2)
        })
    }

    pub fn set(on: bool) -> Result<(), String> {
        let service = service().ok_or("Open at login needs macOS 13 or later")?;
        // SAFETY: both methods take an NSError out-parameter and return BOOL.
        let done: Result<(), Retained<NSError>> = unsafe {
            if on {
                msg_send![&*service, registerAndReturnError: _]
            } else {
                msg_send![&*service, unregisterAndReturnError: _]
            }
        };
        done.map_err(|error| error.localizedDescription().to_string())
    }
}

/// Quitting from the Dock, by logging out or by any other quit request asks
/// first while work runs, as the menu's Quit does. tao, under Tauri, does not
/// answer `applicationShouldTerminate:`, so the shell adds it to tao's app
/// delegate: an unconfirmed quit is answered later and handed to the page.
/// With nothing to ask, the page stops the core and answers yes; with work
/// running, it answers no first, then asks, and a yes quits again. Answering
/// later rather than cancelling lets a logout or restart go on once the app
/// agreed to quit.
pub mod terminate {
    use crate::window::{APP, MAIN};
    use objc2::runtime::{AnyClass, AnyObject, Imp, Sel};
    use objc2::{ffi, sel};
    use objc2_app_kit::NSApplication;
    use objc2_foundation::MainThreadMarker;
    use std::sync::atomic::{AtomicBool, Ordering};
    use tauri::Emitter;

    static CONFIRMED: AtomicBool = AtomicBool::new(false);
    // macOS waits for the page's answer to a termination request.
    static WAITING: AtomicBool = AtomicBool::new(false);

    // NSApplicationTerminateReply: now, later.
    const NOW: usize = 1;
    const LATER: usize = 2;

    extern "C-unwind" fn should_terminate(
        _this: *mut AnyObject,
        _cmd: Sel,
        _sender: *mut AnyObject,
    ) -> usize {
        if CONFIRMED.load(Ordering::Relaxed) {
            return NOW;
        }
        WAITING.store(true, Ordering::Relaxed);
        crate::update::quit_requested();
        // The page shows the window only if it has something to ask.
        if let Some(app) = APP.get() {
            let _ = app.emit_to(MAIN, "command", "quit");
        }
        LATER
    }

    /// The page's answer to a quit request. A yes after macOS stopped
    /// waiting, once the page asked the user, quits again, now confirmed.
    pub fn answer(quit: bool) {
        if quit {
            CONFIRMED.store(true, Ordering::Relaxed);
        }
        let Some(main) = MainThreadMarker::new() else {
            return;
        };
        let app = NSApplication::sharedApplication(main);
        if WAITING.swap(false, Ordering::Relaxed) {
            app.replyToApplicationShouldTerminate(quit);
        } else if quit {
            app.terminate(None);
        }
    }

    pub fn install() {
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
