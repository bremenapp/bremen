//! Role steps in the browser. The core calls from a task's worker
//! thread; `WebKit` runs on the main thread, so each step hops there and the
//! worker waits for the answer, checking Stop, Pause Roles and quitting.
use super::{chrome, tab};
use anyhow::{bail, ensure, Context, Result};
use app_desktop::browser::{Action, Driver, Image, Reply, Request};
use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_app_kit::{NSBitmapImageFileType, NSBitmapImageRep, NSImage, NSImageCompressionFactor};
use objc2_foundation::{MainThreadMarker, NSDictionary, NSError, NSNumber, NSRect, NSString};
use objc2_web_kit::{WKContentWorld, WKSnapshotConfiguration, WKWebView};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Manager, Webview};

pub struct ShellDriver {
    app: AppHandle,
    data: PathBuf,
    closed: AtomicBool,
}

impl ShellDriver {
    pub fn new(app: AppHandle, data: PathBuf) -> Self {
        Self {
            app,
            data,
            closed: AtomicBool::new(false),
        }
    }
    /// The app is quitting: steps in progress end now, before the main
    /// thread stops answering them.
    pub fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
    }
}

// Product decision: a page gets 20 seconds to load and a step 10 seconds to answer.
const LOAD: Duration = Duration::from_secs(20);
const STEP: Duration = Duration::from_secs(10);
// Product decision: screenshots are at most 1280 pixels wide, enough to read a
// page without spending a role's context on pixels.
const SHOT_WIDTH: f64 = 1280.0;

struct Step<'a> {
    window: Webview,
    tab: &'a tab::Tab,
    closed: &'a AtomicBool,
    stopped: &'a mut dyn FnMut() -> bool,
}

impl Step<'_> {
    /// Runs `f` on the main thread with the window's web view and waits for
    /// what it sends back.
    fn main<T: Send + 'static>(
        &mut self,
        limit: Duration,
        f: impl FnOnce(&WKWebView, MainThreadMarker, Sender<Result<T>>) + Send + 'static,
    ) -> Result<T> {
        let (reply, answer) = mpsc::channel();
        self.window
            .with_webview(move |webview| {
                let Some(main) = MainThreadMarker::new() else {
                    let _ = reply.send(Err(anyhow::anyhow!(
                        "The browser is not on the main thread"
                    )));
                    return;
                };
                // SAFETY: on macOS the platform web view is Tauri's WKWebView,
                // alive for this call, which runs on the main thread.
                let view = unsafe { &*webview.inner().cast::<WKWebView>() };
                f(view, main, reply);
            })
            .context("The browser closed")?;
        let deadline = Instant::now() + limit;
        loop {
            self.check()?;
            match answer.recv_timeout(Duration::from_millis(50)) {
                Ok(result) => return result,
                Err(RecvTimeoutError::Disconnected) => bail!("The browser closed"),
                Err(RecvTimeoutError::Timeout) if Instant::now() >= deadline => {
                    bail!("The page did not answer within {} seconds", limit.as_secs())
                }
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
    }

    fn check(&mut self) -> Result<()> {
        if (self.stopped)() {
            bail!(app_desktop::browser::STOPPED);
        }
        if self.tab.paused() {
            bail!(tab::PAUSED_ERROR);
        }
        if self.closed.load(Ordering::SeqCst) {
            bail!("Bremen is quitting");
        }
        Ok(())
    }

    /// Runs a function body in a content world and returns its string result.
    fn eval(
        &mut self,
        body: String,
        world: fn(MainThreadMarker) -> Retained<WKContentWorld>,
    ) -> Result<String> {
        self.main(STEP, move |view, main, reply| {
            let block = RcBlock::new(move |value: *mut AnyObject, error: *mut NSError| {
                let _ = reply.send(answer(value, error));
            });
            // SAFETY: WebKit evaluates the body as an async function in the
            // given world; the block lives until WebKit calls it.
            unsafe {
                view.callAsyncJavaScript_arguments_inFrame_inContentWorld_completionHandler(
                    &NSString::from_str(&body),
                    None,
                    None,
                    &world(main),
                    Some(&block),
                );
            }
        })
    }

    /// Runs the page script in the client world, apart from the page's own scripts.
    fn script(&mut self, step: serde_json::Value) -> Result<String> {
        self.eval(page_script(&step), client_world)
    }

    /// The page's console log, kept by console.js in the page's own world.
    fn console(&mut self) -> Result<String> {
        let body = "return (window.__bremenConsole ?? []).join('\\n');".to_owned();
        // SAFETY: the page world is where console.js keeps the log.
        self.eval(body, |main| unsafe { WKContentWorld::pageWorld(main) })
    }

    /// Waits while the page loads, from a click's navigation or an Open.
    fn settle(&mut self, limit: Duration) -> Result<()> {
        let deadline = Instant::now() + limit;
        // A navigation a step started may begin a moment later.
        std::thread::sleep(Duration::from_millis(150));
        while self.main(STEP, |view, _, reply| {
            // SAFETY: isLoading is a plain property read on the main thread.
            let _ = reply.send(Ok(unsafe { view.isLoading() }));
        })? {
            if Instant::now() >= deadline {
                bail!(
                    "The page is still loading after {} seconds",
                    limit.as_secs()
                );
            }
            self.check()?;
            std::thread::sleep(Duration::from_millis(100));
        }
        Ok(())
    }

    fn screenshot(&mut self) -> Result<Image> {
        self.main(STEP, |view, main, reply| {
            snapshot(view, main, None, move |image| {
                let _ = reply.send(image);
            });
        })
    }
}

/// What the browser shows now, as JPEG, for the main window's page to lay in
/// its place while something of the page covers it. Waits on a thread other
/// than the main one, where `WebKit` draws it.
pub fn picture(label: &str) -> Result<Vec<u8>> {
    let (reply, answer) = mpsc::channel();
    chrome::web(label, move |view| {
        let Some(main) = MainThreadMarker::new() else {
            return;
        };
        snapshot(view, main, None, move |image| {
            let _ = reply.send(image);
        });
    });
    let image = answer
        .recv_timeout(STEP)
        .context("The browser didn't draw a picture")??;
    Ok(image.data)
}

/// The page script with one step to run, as a function body.
pub(super) fn page_script(step: &serde_json::Value) -> String {
    format!("{}\nreturn await bremen({step});", include_str!("page.js"))
}

pub(super) fn client_world(main: MainThreadMarker) -> Retained<WKContentWorld> {
    // SAFETY: the client world is WebKit's shared world for app scripts.
    unsafe { WKContentWorld::defaultClientWorld(main) }
}

/// The visible page, or a box of it in view points, as JPEG at most
/// `SHOT_WIDTH` pixels wide.
pub(super) fn snapshot(
    view: &WKWebView,
    main: MainThreadMarker,
    rect: Option<NSRect>,
    done: impl Fn(Result<Image>) + 'static,
) {
    // SAFETY: plain configuration of WebKit objects on the main thread; the
    // block lives until WebKit calls it.
    unsafe {
        let config = WKSnapshotConfiguration::new(main);
        let scale = view
            .window()
            .map_or(2.0, |window| window.backingScaleFactor());
        if let Some(rect) = rect {
            config.setRect(rect);
        }
        let width = rect.map_or_else(|| view.bounds().size.width, |r| r.size.width);
        if width * scale > SHOT_WIDTH {
            config.setSnapshotWidth(Some(&NSNumber::new_f64(SHOT_WIDTH / scale)));
        }
        let block = RcBlock::new(move |image: *mut NSImage, error: *mut NSError| {
            done(match image.as_ref() {
                Some(image) => jpeg(image),
                None => Err(failure(error, "WebKit couldn't take the screenshot")),
            });
        });
        view.takeSnapshotWithConfiguration_completionHandler(Some(&config), &block);
    }
}

fn failure(error: *mut NSError, fallback: &str) -> anyhow::Error {
    // SAFETY: WebKit passes a valid NSError or null.
    let Some(error) = (unsafe { error.as_ref() }) else {
        return anyhow::anyhow!("{fallback}");
    };
    // A script's exception carries its message under this key.
    let message = error
        .userInfo()
        .objectForKey(&NSString::from_str("WKJavaScriptExceptionMessage"))
        .and_then(|m| m.downcast::<NSString>().ok())
        .map(|m| m.to_string());
    anyhow::anyhow!(
        "{}",
        message.unwrap_or_else(|| error.localizedDescription().to_string())
    )
}

fn answer(value: *mut AnyObject, error: *mut NSError) -> Result<String> {
    if !error.is_null() {
        return Err(failure(error, "The page script failed"));
    }
    // SAFETY: WebKit passes the script's result, or null for undefined.
    let value = unsafe { value.as_ref() };
    Ok(value
        .and_then(|v| v.downcast_ref::<NSString>())
        .map(|s| s.to_string())
        .unwrap_or_default())
}

fn jpeg(image: &NSImage) -> Result<Image> {
    let tiff = image
        .TIFFRepresentation()
        .context("The screenshot has no pixels")?;
    let bitmap =
        NSBitmapImageRep::imageRepWithData(&tiff).context("The screenshot has no pixels")?;
    // Product decision: JPEG at 80% quality keeps text readable at a fifth of PNG's size.
    let quality = NSNumber::new_f64(0.8);
    // SAFETY: the key is AppKit's own constant and the value an NSNumber, as it expects.
    let properties = unsafe {
        NSDictionary::from_slices(&[NSImageCompressionFactor], &[&*quality as &AnyObject])
    };
    // SAFETY: the properties hold only the documented compression key.
    let data = unsafe {
        bitmap.representationUsingType_properties(NSBitmapImageFileType::JPEG, &properties)
    }
    .context("Couldn't encode the screenshot")?;
    Ok(Image {
        mime: "image/jpeg",
        data: data.to_vec(),
    })
}

fn verb(action: &Action) -> &'static str {
    match action {
        Action::Open { .. } => "opening a page",
        Action::Read => "reading the page",
        Action::Screenshot => "taking a screenshot",
        Action::Click { .. } => "clicking",
        Action::Type { .. } => "typing",
        Action::Scroll { .. } => "scrolling",
        Action::Console => "reading the console",
    }
}

impl Driver for ShellDriver {
    fn run(&self, request: &Request, stopped: &mut dyn FnMut() -> bool) -> Result<Reply> {
        if self.closed.load(Ordering::SeqCst) {
            bail!("Bremen is quitting");
        }
        let tab = match &request.action {
            Action::Open { .. } => {
                ensure!(!tab::paused(&request.project), tab::PAUSED_ERROR);
                tab::open(&self.app, &request.project, &self.data)?
            }
            _ => tab::existing(&request.project)
                .context("No browser page is open for this project; open one first")?,
        };
        let window = self
            .app
            .get_webview(&tab.label)
            .context("The browser closed")?;
        let _turn = tab
            .busy
            .lock()
            .map_err(|_| anyhow::anyhow!("The browser is unavailable"))?;
        let mut step = Step {
            window: window.clone(),
            tab: &tab,
            closed: &self.closed,
            stopped,
        };
        step.check()?;
        chrome::home(&tab.label, request.home.clone(), request.task_id);
        chrome::acting(
            &tab.label,
            Some(chrome::Acting {
                role: request.actor.clone(),
                task: request.task_id,
                doing: verb(&request.action).into(),
            }),
        );
        let result = act(&mut step, request);
        chrome::acting(&tab.label, None);
        let (text, image) = result?;
        Ok(Reply {
            url: window.url().map(|u| u.to_string()).unwrap_or_default(),
            text,
            image,
        })
    }
}

fn act(step: &mut Step, request: &Request) -> Result<(String, Option<Image>)> {
    let page = |action: &Action| {
        let mut value = serde_json::to_value(action).unwrap_or_default();
        value["actor"] = request.actor.clone().into();
        value
    };
    Ok(match &request.action {
        Action::Open { url } => {
            step.window
                .navigate(url.parse().context("The address is not a URL")?)?;
            step.settle(LOAD)?;
            let title = step.main(STEP, |view, _, reply| {
                // SAFETY: a plain property read on the main thread.
                let title = unsafe { view.title() };
                let _ = reply.send(Ok(title.map(|t| t.to_string()).unwrap_or_default()));
            })?;
            (format!("Opened. Title: {title}"), None)
        }
        Action::Screenshot => (
            "Screenshot of the visible part of the page.".into(),
            Some(step.screenshot()?),
        ),
        Action::Console => {
            let log = step.console()?;
            (
                if log.is_empty() {
                    "No console errors or warnings since the page loaded.".into()
                } else {
                    log
                },
                None,
            )
        }
        Action::Read | Action::Scroll { .. } => (step.script(page(&request.action))?, None),
        Action::Click { .. } | Action::Type { .. } => {
            let text = step.script(page(&request.action))?;
            step.settle(LOAD)?;
            (text, None)
        }
    })
}
