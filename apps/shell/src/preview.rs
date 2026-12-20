//! Workspace files as the page previews them: a role's draft page, picture,
//! Markdown or patch. The page asks `allow_preview` for a folder's token,
//! then loads `preview://localhost/<token>/<relative path>`, a page inside a
//! sandboxed frame and the rest as plain reads. The line-number view adds
//! `?lines` to request a smaller text response. Only folders the main frame
//! registered are served, and each token is random, so a previewed page cannot
//! guess another task's folder. A file outside its folder after links are
//! followed is refused.
//!
//! A previewed page is the role's, not Bremen's. Its frame has no access to
//! the window (no same-origin sandbox flag), the shell never gives frames the
//! IPC key, and the response's CSP lists no IPC address. The script added to
//! each page keeps a click on a link or a form in place and reports the page's width so the preview can shrink it to fit.
use crate::attachments::{self, refused};
use crate::window::MAIN;
use percent_encoding::percent_decode_str;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use tauri::http::{header, Request, Response, StatusCode};
use tauri::{UriSchemeContext, UriSchemeResponder};

pub const SCHEME: &str = "preview";

// Registered folders and their tokens. A handful per session; never removed.
static ROOTS: Mutex<Vec<(String, PathBuf)>> = Mutex::new(Vec::new());

// A previewed page may load its own files and web resources, but nothing on
// the IPC addresses.
const PAGE_POLICY: &str = "default-src preview: https: data: blob: 'unsafe-inline' 'unsafe-eval'";

// The main window's page, served by Tauri's own scheme on macOS.
const PAGE_ORIGIN: &str = "tauri://localhost";

const PAGE_SCRIPT: &str = r#"<script>(()=>{
addEventListener("click",e=>{if(e.target instanceof Element&&e.target.closest("a[href]"))e.preventDefault()},true);
addEventListener("submit",e=>e.preventDefault(),true);
addEventListener("load",()=>parent.postMessage({bremenPreviewWidth:document.documentElement.scrollWidth},"*"));
})()</script>"#;

/// The token for a workspace folder, for the page's preview addresses.
pub fn allow(root: &str) -> Result<String, String> {
    let root = folder(root)?;
    let mut roots = ROOTS
        .lock()
        .map_err(|_| "Previews are unavailable".to_string())?;
    if let Some((token, _)) = roots.iter().find(|(_, known)| known == &root) {
        return Ok(token.clone());
    }
    let token = app_desktop::identity::fresh().map_err(|error| error.to_string())?;
    roots.push((token.clone(), root));
    Ok(token)
}

/// The real folder behind `path`, after links. `open_path` opens only these in
/// an app: Terminal runs a `.command` file it opens.
pub fn folder(path: &str) -> Result<PathBuf, String> {
    let real = Path::new(path)
        .canonicalize()
        .map_err(|error| error.to_string())?;
    if real.is_dir() {
        Ok(real)
    } else {
        Err("Not a folder".into())
    }
}

/// Open on a role's preview, checked when the user clicks, as the role may
/// have swapped the file for a link or another kind since it asked: the real
/// file in the folder `token` names, and whether it is a page. A browser would
/// run a page's scripts outside both sandboxes, so pages go to the editor.
pub fn to_open(token: &str, relative: &str) -> Result<(PathBuf, bool), String> {
    let root = root(token).ok_or("Unknown preview folder")?;
    let file = app_desktop::preview::resolve(&root, relative).map_err(|error| error.to_string())?;
    let page = app_desktop::preview::has_extension(&file, app_desktop::preview::PAGES);
    Ok((file, page))
}

fn root(token: &str) -> Option<PathBuf> {
    let roots = ROOTS.lock().ok()?;
    let (_, root) = roots.iter().find(|(known, _)| known == token)?;
    Some(root.clone())
}

// Product decision: the line-number view accepts at most 2 MiB.
const LINE_LIMIT: u64 = 2 << 20;

#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    Head,
    Lines,
    Preview,
}

pub fn serve(
    context: UriSchemeContext<'_, tauri::Wry>,
    request: Request<Vec<u8>>,
    responder: UriSchemeResponder,
) {
    if context.webview_label() != MAIN {
        responder.respond(refused(StatusCode::FORBIDDEN));
        return;
    }
    let path = request.uri().path().to_owned();
    // The window's own page reads Markdown and patches as text, across origins;
    // a previewed page has an opaque origin and gets no such permission.
    let page = request
        .headers()
        .get(header::ORIGIN)
        .is_some_and(|origin| origin == PAGE_ORIGIN);
    let view = if request.method() == tauri::http::Method::HEAD {
        View::Head
    } else if page && request.uri().query() == Some("lines") {
        View::Lines
    } else {
        View::Preview
    };
    tauri::async_runtime::spawn_blocking(move || responder.respond(read(&path, page, view)));
}

fn read(path: &str, page: bool, view: View) -> Response<Vec<u8>> {
    let mut response = serve_file(path, view);
    if page {
        response.headers_mut().insert(
            header::ACCESS_CONTROL_ALLOW_ORIGIN,
            header::HeaderValue::from_static(PAGE_ORIGIN),
        );
    }
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    response
}

fn serve_file(path: &str, view: View) -> Response<Vec<u8>> {
    let Some(file) = resolve(path) else {
        return refused(StatusCode::NOT_FOUND);
    };
    // Check a frame or image without copying its contents into the parent.
    if view == View::Head {
        return match attachments::open_capped(&file, attachments::LARGEST) {
            Ok(_) => Response::new(Vec::new()),
            Err(status) => refused(status),
        };
    }
    let (limit, kind) = if view == View::Lines {
        (LINE_LIMIT, "text/plain; charset=utf-8")
    } else {
        (attachments::LARGEST, content_type(&file))
    };
    let mut bytes = match attachments::read_capped(&file, limit) {
        Ok(bytes) => bytes,
        Err(status) => return refused(status),
    };
    if kind.starts_with("text/html") {
        bytes.extend_from_slice(PAGE_SCRIPT.as_bytes());
    }
    Response::builder()
        .header(header::CONTENT_TYPE, kind)
        .header("Content-Security-Policy", PAGE_POLICY)
        .body(bytes)
        .unwrap_or_else(|_| refused(StatusCode::INTERNAL_SERVER_ERROR))
}

// `/<token>/<relative path>` to a file inside that registered folder.
fn resolve(path: &str) -> Option<PathBuf> {
    let (token, relative) = path.trim_start_matches('/').split_once('/')?;
    inside(&root(token)?, relative)
}

fn inside(root: &Path, relative: &str) -> Option<PathBuf> {
    let decoded = percent_decode_str(relative).decode_utf8().ok()?;
    app_desktop::preview::inside(root, Path::new(decoded.as_ref()))
}

// A preview's own kinds, then the pictures attachments also serve.
fn content_type(file: &Path) -> &'static str {
    let extension = file
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    match extension.as_deref() {
        Some("html" | "htm") => "text/html; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("css") => "text/css; charset=utf-8",
        Some("js" | "mjs") => "text/javascript; charset=utf-8",
        Some("json") => "application/json",
        Some("woff2") => "font/woff2",
        Some("woff") => "font/woff",
        Some("ttf") => "font/ttf",
        Some("otf") => "font/otf",
        Some("md" | "markdown" | "patch" | "diff" | "txt") => "text/plain; charset=utf-8",
        _ => attachments::content_type(file),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_files_inside_the_folder_are_served() {
        let temp = tempfile::tempdir().expect("temp dir");
        let root = temp.path().join("work");
        std::fs::create_dir_all(root.join("site")).expect("folders");
        std::fs::write(root.join("site/index.html"), "<p>").expect("file");
        std::fs::write(temp.path().join("secret.txt"), "no").expect("file");
        std::os::unix::fs::symlink(temp.path().join("secret.txt"), root.join("link.txt"))
            .expect("link");
        let root = root.canonicalize().expect("real path");
        assert_eq!(
            inside(&root, "site/index%2Ehtml"),
            Some(root.join("site/index.html"))
        );
        // Out through `..` or a link, a folder, or missing: refused.
        assert_eq!(inside(&root, "../secret.txt"), None);
        assert_eq!(inside(&root, "link.txt"), None);
        assert_eq!(inside(&root, "site"), None);
        assert_eq!(inside(&root, "gone.html"), None);
    }

    #[test]
    fn a_file_past_the_limit_is_refused() {
        let temp = tempfile::tempdir().expect("temp dir");
        let token = allow(&temp.path().display().to_string()).expect("folder");
        for (name, size, status) in [
            ("fits.txt", attachments::LARGEST, StatusCode::OK),
            (
                "large.txt",
                attachments::LARGEST + 1,
                StatusCode::PAYLOAD_TOO_LARGE,
            ),
        ] {
            // Sparse, so the test writes no data.
            std::fs::File::create(temp.path().join(name))
                .and_then(|file| file.set_len(size))
                .expect("file");
            let path = format!("/{token}/{name}");
            assert_eq!(read(&path, false, View::Preview).status(), status);
            let check = read(&path, true, View::Head);
            assert_eq!(check.status(), status);
            assert!(check.body().is_empty());
            assert_eq!(
                check.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN],
                PAGE_ORIGIN
            );
            assert!(!read(&path, false, View::Head)
                .headers()
                .contains_key(header::ACCESS_CONTROL_ALLOW_ORIGIN));
        }
    }

    #[test]
    fn line_view_caps_the_source_before_rendering() {
        let temp = tempfile::tempdir().expect("temp dir");
        let token = allow(&temp.path().display().to_string()).expect("folder");
        let path = format!("/{token}/large.html");
        let file = std::fs::File::create(temp.path().join("large.html")).expect("file");
        file.set_len(LINE_LIMIT).expect("at limit");
        let source = read(&path, true, View::Lines);
        assert_eq!(source.status(), StatusCode::OK);
        assert_eq!(source.body().len() as u64, LINE_LIMIT);
        file.set_len(LINE_LIMIT + 1).expect("above limit");
        let refused = read(&path, true, View::Lines);
        assert_eq!(refused.status(), StatusCode::PAYLOAD_TOO_LARGE);
        assert!(refused.body().is_empty());
        let preview = read(&path, true, View::Preview);
        assert!(preview.body().ends_with(PAGE_SCRIPT.as_bytes()));
    }

    #[test]
    fn only_registered_folders_are_served() {
        let temp = tempfile::tempdir().expect("temp dir");
        let other = tempfile::tempdir().expect("temp dir");
        std::fs::write(temp.path().join("a.md"), "# A").expect("file");
        let token = allow(&temp.path().display().to_string()).expect("folder");
        assert_eq!(allow(&temp.path().display().to_string()), Ok(token.clone()));
        let second = allow(&other.path().display().to_string()).expect("folder");
        // Tokens are random, not a count another page could guess.
        assert_eq!(token.len(), 64);
        assert_ne!(token, second);
        assert!(resolve(&format!("/{token}/a.md")).is_some());
        assert_eq!(resolve("/0/a.md"), None);
        assert_eq!(resolve("/a.md"), None);
    }

    #[test]
    fn open_checks_the_preview_again() {
        let temp = tempfile::tempdir().expect("temp dir");
        let work = temp.path().join("work");
        std::fs::create_dir_all(&work).expect("folder");
        std::fs::write(work.join("draft.html"), "<p>").expect("file");
        std::fs::write(work.join("choice.command"), "#!/bin/sh").expect("file");
        std::fs::write(temp.path().join("elsewhere.html"), "<p>").expect("file");
        std::os::unix::fs::symlink(
            temp.path().join("elsewhere.html"),
            work.join("swapped.html"),
        )
        .expect("link");
        std::fs::write(work.join("shot.png"), "x").expect("file");
        let token = allow(&work.display().to_string()).expect("folder");
        let real = work.canonicalize().expect("real path");
        // A page goes to the editor; a picture to its default app.
        assert_eq!(
            to_open(&token, "draft.html"),
            Ok((real.join("draft.html"), true))
        );
        assert_eq!(
            to_open(&token, "shot.png"),
            Ok((real.join("shot.png"), false))
        );
        // A kind that would run, a link swapped in to a file outside, or a
        // folder the page did not register: refused.
        assert!(to_open(&token, "choice.command").is_err());
        assert!(to_open(&token, "swapped.html").is_err());
        assert!(to_open("0", "draft.html").is_err());
    }

    #[test]
    fn only_folders_open_by_path() {
        let temp = tempfile::tempdir().expect("temp dir");
        let script = temp.path().join("run.command");
        std::fs::write(&script, "#!/bin/sh").expect("file");
        let link = temp.path().join("work");
        std::os::unix::fs::symlink(&script, &link).expect("link");
        let real = temp.path().canonicalize().expect("real path");
        assert_eq!(folder(&temp.path().display().to_string()), Ok(real));
        // A file, a link to one, or nothing at all: refused.
        for path in [&script, &link, &temp.path().join("gone")] {
            assert!(
                folder(&path.display().to_string()).is_err(),
                "{}",
                path.display()
            );
        }
    }
}
