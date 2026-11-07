//! Workspace files as the page previews them: a role's draft page, picture,
//! Markdown or patch. The page asks `allow_preview` for a folder's number,
//! then loads `preview://localhost/<number>/<relative path>`, a page inside a
//! sandboxed frame and the rest as plain reads. Only folders the main frame
//! registered are served, so a previewed page cannot name another folder, and
//! a file outside its folder after links are followed is refused.
//!
//! A previewed page is the role's, not Bremen's. Its frame has no access to
//! the window (no same-origin sandbox flag), the shell never gives frames the
//! IPC key, and the response's CSP lists no IPC address. The script added to
//! each page keeps a click on a link or a form in place, as the Swift preview
//! did, and reports the page's width so the preview can shrink it to fit.
use crate::attachments::{self, refused};
use crate::window::MAIN;
use percent_encoding::percent_decode_str;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use tauri::http::{header, Request, Response, StatusCode};
use tauri::{UriSchemeContext, UriSchemeResponder};

pub const SCHEME: &str = "preview";

// Registered folders, by number. A handful per session; never removed.
static ROOTS: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

// A previewed page may load its own files and web resources, as the Swift
// preview's WebKit view did, but nothing on the IPC addresses.
const PAGE_POLICY: &str = "default-src preview: https: data: blob: 'unsafe-inline' 'unsafe-eval'";

// The main window's page, served by Tauri's own scheme on macOS.
const PAGE_ORIGIN: &str = "tauri://localhost";

const PAGE_SCRIPT: &str = r#"<script>(()=>{
addEventListener("click",e=>{if(e.target instanceof Element&&e.target.closest("a[href]"))e.preventDefault()},true);
addEventListener("submit",e=>e.preventDefault(),true);
addEventListener("load",()=>parent.postMessage({bremenPreviewWidth:document.documentElement.scrollWidth},"*"));
})()</script>"#;

/// The number for a workspace folder, for the page's preview addresses.
pub fn allow(root: &str) -> Result<usize, String> {
    let root = Path::new(root)
        .canonicalize()
        .map_err(|error| error.to_string())?;
    if !root.is_dir() {
        return Err("Not a folder".into());
    }
    let mut roots = ROOTS
        .lock()
        .map_err(|_| "Previews are unavailable".to_string())?;
    if let Some(index) = roots.iter().position(|known| known == &root) {
        return Ok(index);
    }
    roots.push(root);
    Ok(roots.len() - 1)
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
    tauri::async_runtime::spawn_blocking(move || responder.respond(read(&path, page)));
}

fn read(path: &str, page: bool) -> Response<Vec<u8>> {
    let Some(file) = resolve(path) else {
        return refused(StatusCode::NOT_FOUND);
    };
    let Ok(mut bytes) = std::fs::read(&file) else {
        return refused(StatusCode::NOT_FOUND);
    };
    let kind = content_type(&file);
    if kind.starts_with("text/html") {
        bytes.extend_from_slice(PAGE_SCRIPT.as_bytes());
    }
    let mut response = Response::builder();
    if page {
        response = response.header(header::ACCESS_CONTROL_ALLOW_ORIGIN, PAGE_ORIGIN);
    }
    response
        .header(header::CONTENT_TYPE, kind)
        .header("Content-Security-Policy", PAGE_POLICY)
        .header(header::CACHE_CONTROL, "no-store")
        .body(bytes)
        .unwrap_or_else(|_| refused(StatusCode::INTERNAL_SERVER_ERROR))
}

// `/<number>/<relative path>` to a file inside that registered folder.
fn resolve(path: &str) -> Option<PathBuf> {
    let (number, relative) = path.trim_start_matches('/').split_once('/')?;
    let root = ROOTS
        .lock()
        .ok()?
        .get(number.parse::<usize>().ok()?)?
        .clone();
    inside(&root, relative)
}

fn inside(root: &Path, relative: &str) -> Option<PathBuf> {
    let decoded = percent_decode_str(relative).decode_utf8().ok()?;
    let file = root.join(decoded.as_ref()).canonicalize().ok()?;
    (file.starts_with(root) && file.is_file()).then_some(file)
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
    fn only_registered_folders_are_served() {
        let temp = tempfile::tempdir().expect("temp dir");
        std::fs::write(temp.path().join("a.md"), "# A").expect("file");
        let number = allow(&temp.path().display().to_string()).expect("folder");
        assert_eq!(allow(&temp.path().display().to_string()), Ok(number));
        assert!(resolve(&format!("/{number}/a.md")).is_some());
        assert_eq!(resolve(&format!("/{}/a.md", number + 1)), None);
        assert_eq!(resolve("/a.md"), None);
    }
}
