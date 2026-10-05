//! Local task history, with optional explicit execution controls.
//! Bind only to loopback; never expose this development host.
use anyhow::{ensure, Context, Result};
use sitta_core::{
    interactive::{RuntimeConfig, TaskController, TaskRuntime},
    timeline::{TimelineCursor, TimelineReader, TimelineReference},
};
#[path = "timeline/http.rs"]
mod http;
use std::{
    io::Write,
    net::{TcpListener, TcpStream},
    path::Path,
    time::Duration,
};

const HTML: &str = include_str!("timeline/index.html");
fn main() -> Result<()> {
    let mut args: Vec<_> = std::env::args().collect();
    let config = if let Some(index) = args.iter().position(|s| s == "--control") {
        ensure!(
            index >= 3 && index + 2 == args.len(),
            "--control requires a final runtime JSON path"
        );
        let config: RuntimeConfig = serde_json::from_slice(&std::fs::read(&args[index + 1])?)?;
        args.truncate(index);
        Some(config)
    } else {
        None
    };
    ensure!(
        args.len() == 3 || args.len() == 4,
        "usage: timeline DATABASE TASK_ID [PORT] [--control RUNTIME_JSON]"
    );
    let reader = TimelineReader::open(Path::new(&args[1]))?;
    let task_id: i64 = args[2].parse()?;
    reader.page(task_id, None, 1)?;
    let mut runtime = config
        .map(|config| TaskRuntime::new(Path::new(&args[1]), config))
        .transpose()?;
    let mut control = runtime
        .as_mut()
        .map(|runtime| -> Result<_> {
            Ok(http::Control {
                controller: runtime.open_task(task_id)?,
                token: http::token()?,
            })
        })
        .transpose()?;
    let page_id = http::token()?;
    let port: u16 = args.get(3).map(|s| s.parse()).transpose()?.unwrap_or(0);
    let listener = TcpListener::bind(("127.0.0.1", port))?;
    let address = listener.local_addr()?;
    eprintln!(
        "Sitta timeline: http://{address}/  ({}; Ctrl-C to stop)",
        if control.is_some() {
            "execution controls enabled"
        } else {
            "read only"
        }
    );
    for connection in listener.incoming() {
        match connection {
            Ok(mut stream) => {
                if let Err(error) = serve(
                    &mut stream,
                    &reader,
                    task_id,
                    &address.to_string(),
                    control.as_mut(),
                    &page_id,
                ) {
                    eprintln!("timeline connection: {error:#}");
                }
            }
            Err(error) => eprintln!("timeline accept: {error}"),
        }
    }
    if let Some(runtime) = &mut runtime {
        runtime.shutdown()?;
    }
    Ok(())
}
fn serve(
    stream: &mut TcpStream,
    reader: &TimelineReader,
    task_id: i64,
    host: &str,
    control: Option<&mut http::Control>,
    page_id: &str,
) -> Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(2)))?;
    stream.set_write_timeout(Some(Duration::from_secs(2)))?;
    let request = http::Request::read(stream)?;
    if !request.allowed(host) {
        return reply(stream, 403, "text/plain; charset=utf-8", b"Forbidden");
    }
    let target = request.target.as_str();
    if target.starts_with("/api/") && !request.matches_page(page_id) {
        return reply(
            stream,
            412,
            "application/json; charset=utf-8",
            br#"{"error":"The server changed. Reload the page to check the task."}"#,
        );
    }
    if target == "/api/control" {
        return match http::control(&request, host, control) {
            Ok(data) => reply(
                stream,
                200,
                "application/json; charset=utf-8",
                &serde_json::to_vec(&data)?,
            ),
            Err(error) => reply(
                stream,
                409,
                "application/json; charset=utf-8",
                &serde_json::to_vec(&serde_json::json!({"error":error.to_string(),
                    "stale_question":error.is::<sitta_core::StaleMessageQuestion>()}))?,
            ),
        };
    }
    if request.method != "GET" {
        return reply(stream, 403, "text/plain; charset=utf-8", b"Forbidden");
    }
    if target == "/" {
        return reply(
            stream,
            200,
            "text/html; charset=utf-8",
            HTML.replace("__SITTA_PAGE_ID__", page_id).as_bytes(),
        );
    }
    if matches!(target, "/app.mjs" | "/model.mjs" | "/controls.mjs") {
        let script = if target == "/app.mjs" {
            include_str!("timeline/app.mjs")
        } else if target == "/controls.mjs" {
            include_str!("timeline/controls.mjs")
        } else {
            include_str!("timeline/model.mjs")
        };
        return reply(
            stream,
            200,
            "text/javascript; charset=utf-8",
            script.as_bytes(),
        );
    }
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let param = |name: &str| {
        query
            .split('&')
            .filter_map(|s| s.split_once('='))
            .find(|(k, _)| *k == name)
            .map(|(_, v)| v)
    };
    let data = (|| -> Result<Vec<u8>> {
        if path == "/api/timeline" {
            let cursor = if let Some(seq) = param("after") {
                Some(TimelineCursor {
                    journal: param("journal").context("missing journal")?.into(),
                    task_id,
                    seq: seq.parse()?,
                })
            } else {
                None
            };
            Ok(serde_json::to_vec(&reader.page(
                task_id,
                cursor.as_ref(),
                100,
            )?)?)
        } else if path == "/api/reference" {
            let id: i64 = param("id").context("missing identity")?.parse()?;
            let reference = match param("kind") {
                Some("tool") => TimelineReference::Tool(id),
                Some("message") => TimelineReference::Message(id),
                Some("command") => TimelineReference::Command(id),
                Some("verification") => TimelineReference::Verification(id),
                Some("publication") => TimelineReference::Publication(id),
                _ => anyhow::bail!("unknown reference"),
            };
            Ok(serde_json::to_vec(&reader.reference(task_id, &reference)?)?)
        } else {
            anyhow::bail!("unknown route")
        }
    })();
    match data {
        Ok(bytes) => reply(stream, 200, "application/json; charset=utf-8", &bytes),
        Err(_) => reply(
            stream,
            400,
            "application/json; charset=utf-8",
            br#"{"error":"Cannot read the requested history. Reconnect from the beginning."}"#,
        ),
    }
}
fn reply(stream: &mut TcpStream, status: u16, kind: &str, body: &[u8]) -> Result<()> {
    let reason = match status {
        200 => "OK",
        403 => "Forbidden",
        409 => "Conflict",
        412 => "Precondition Failed",
        _ => "Bad Request",
    };
    write!(stream,"HTTP/1.1 {status} {reason}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nContent-Security-Policy: default-src 'none'; script-src 'self'; style-src 'unsafe-inline'; connect-src 'self'; img-src 'none'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'\r\n\r\n",body.len())?;
    stream.write_all(body)?;
    Ok(())
}
