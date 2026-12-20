//! Attached pictures, shown from Bremen's own copies. The `attachment` scheme
//! answers the main window only: every web view in the app sees the scheme,
//! and the browser's tabs show other people's pages. It serves files inside
//! the data folder's attachments and nothing else. The URL's path is the
//! file's absolute path, percent-encoded by the page's `convertFileSrc`.
//! Tauri's asset protocol is not used, since it cannot be held to one window.
use crate::commands::data_directory;
use crate::window::MAIN;
use percent_encoding::percent_decode_str;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use tauri::http::{header, Request, Response, StatusCode};
use tauri::{AppHandle, UriSchemeContext, UriSchemeResponder};

pub const SCHEME: &str = "attachment";

pub fn serve(
    context: UriSchemeContext<'_, tauri::Wry>,
    request: Request<Vec<u8>>,
    responder: UriSchemeResponder,
) {
    if context.webview_label() != MAIN {
        responder.respond(refused(StatusCode::FORBIDDEN));
        return;
    }
    let app = context.app_handle().clone();
    // Off the main thread, in the shared pool: a large picture takes a while to read.
    tauri::async_runtime::spawn_blocking(move || {
        responder.respond(read(&app, request.uri().path()))
    });
}

fn read(app: &AppHandle, path: &str) -> Response<Vec<u8>> {
    let root = data_directory(app).map(|data| data.join("attachments"));
    let Some(file) = root.ok().and_then(|root| inside(&root, path)) else {
        return refused(StatusCode::NOT_FOUND);
    };
    match read_capped(&file, LARGEST) {
        Ok(bytes) => Response::builder()
            .header(header::CONTENT_TYPE, content_type(&file))
            .body(bytes)
            .unwrap_or_else(|_| refused(StatusCode::INTERNAL_SERVER_ERROR)),
        Err(status) => refused(status),
    }
}

/// Product decision: the page is served a file up to this size, an attached
/// picture or a preview. A larger one would be read whole into memory and
/// copied into the web process, which can stall or end it; no picture, draft
/// page, Markdown or patch needs more.
pub const LARGEST: u64 = 64 << 20;

/// The open file and its size, or the status that refuses it: missing, not a regular
/// file (opening a named pipe would wait forever), or larger than the requested view allows.
pub fn open_capped(file: &Path, limit: u64) -> Result<(File, u64), StatusCode> {
    if !std::fs::metadata(file).is_ok_and(|m| m.is_file()) {
        return Err(StatusCode::NOT_FOUND);
    }
    let opened = File::open(file).map_err(|e| {
        if e.kind() == std::io::ErrorKind::PermissionDenied {
            StatusCode::FORBIDDEN
        } else {
            StatusCode::NOT_FOUND
        }
    })?;
    let size = opened.metadata().map_err(|_| StatusCode::NOT_FOUND)?.len();
    if size > limit {
        return Err(StatusCode::PAYLOAD_TOO_LARGE);
    }
    Ok((opened, size))
}

/// Check the actual length too, in case the file grows after opening.
pub fn read_capped(file: &Path, limit: u64) -> Result<Vec<u8>, StatusCode> {
    let (opened, size) = open_capped(file, limit)?;
    let mut bytes = Vec::with_capacity(size as usize);
    opened
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| StatusCode::NOT_FOUND)?;
    if bytes.len() as u64 > limit {
        return Err(StatusCode::PAYLOAD_TOO_LARGE);
    }
    Ok(bytes)
}

// The requested file, after links are followed, if it is in the attachments folder.
fn inside(root: &Path, path: &str) -> Option<PathBuf> {
    let decoded = percent_decode_str(path.trim_start_matches('/'))
        .decode_utf8()
        .ok()?;
    let root = root.canonicalize().ok()?;
    let file = Path::new(decoded.as_ref()).canonicalize().ok()?;
    file.starts_with(&root).then_some(file)
}

pub fn content_type(file: &Path) -> &'static str {
    let extension = file
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    match extension.as_deref() {
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("heic") => "image/heic",
        Some("bmp") => "image/bmp",
        Some("tif" | "tiff") => "image/tiff",
        _ => "application/octet-stream",
    }
}

pub fn refused(status: StatusCode) -> Response<Vec<u8>> {
    let mut response = Response::new(Vec::new());
    *response.status_mut() = status;
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_files_inside_the_attachments_folder_are_served() {
        let data = tempfile::tempdir().expect("temp dir");
        let root = data.path().join("attachments");
        std::fs::create_dir_all(root.join("a")).expect("folders");
        std::fs::write(root.join("a/Image.png"), "png").expect("file");
        std::fs::write(data.path().join("tasks.sqlite"), "db").expect("file");
        let encode = |path: &Path| {
            format!(
                "/{}",
                percent_encoding::utf8_percent_encode(
                    &path.display().to_string(),
                    percent_encoding::NON_ALPHANUMERIC
                )
            )
        };
        let picture = root.join("a/Image.png");
        assert_eq!(
            inside(&root, &encode(&picture)),
            Some(picture.canonicalize().expect("real path"))
        );
        // Next to the attachments, through `..`, or missing: refused.
        assert_eq!(
            inside(&root, &encode(&data.path().join("tasks.sqlite"))),
            None
        );
        assert_eq!(
            inside(&root, &encode(&root.join("a/../../tasks.sqlite"))),
            None
        );
        assert_eq!(inside(&root, &encode(&root.join("gone.png"))), None);
    }
}
