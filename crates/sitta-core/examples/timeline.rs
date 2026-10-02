//! A small, read-only viewer for the product journal. The execution host runs
//! separately. Bind only to loopback; never expose this development viewer.
use anyhow::{ensure, Context, Result};
use sitta_core::timeline::{TimelineCursor, TimelineReader, TimelineReference};
use std::{
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    path::Path,
    time::Duration,
};

const HTML: &str = include_str!("timeline/index.html");
fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().collect();
    ensure!(
        args.len() == 3 || args.len() == 4,
        "usage: timeline DATABASE TASK_ID [PORT]"
    );
    let reader = TimelineReader::open(Path::new(&args[1]))?;
    let task_id: i64 = args[2].parse()?;
    reader.page(task_id, None, 1)?;
    let port: u16 = args.get(3).map(|s| s.parse()).transpose()?.unwrap_or(0);
    let listener = TcpListener::bind(("127.0.0.1", port))?;
    let address = listener.local_addr()?;
    eprintln!("Sitta timeline: http://{address}/  (read only; Ctrl-C to stop)");
    for connection in listener.incoming() {
        match connection {
            Ok(mut stream) => {
                if let Err(error) = serve(&mut stream, &reader, task_id, &address.to_string()) {
                    eprintln!("timeline connection: {error:#}");
                }
            }
            Err(error) => eprintln!("timeline accept: {error}"),
        }
    }
    Ok(())
}
fn serve(stream: &mut TcpStream, reader: &TimelineReader, task_id: i64, host: &str) -> Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(2)))?;
    stream.set_write_timeout(Some(Duration::from_secs(2)))?;
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 1024];
    while !bytes.windows(4).any(|w| w == b"\r\n\r\n") {
        let n = stream.read(&mut chunk)?;
        ensure!(n > 0, "request ended early");
        bytes.extend_from_slice(&chunk[..n]);
        ensure!(bytes.len() <= 8192, "request headers too large");
    }
    let request = std::str::from_utf8(&bytes)?;
    let mut lines = request.lines();
    let first = lines.next().context("missing request")?;
    let mut parts = first.split_whitespace();
    let method = parts.next().unwrap_or_default();
    let target = parts.next().unwrap_or_default();
    // Restrict Host as well as binding: a re-bound web origin must not read the DB.
    let actual_host = lines.clone().find_map(|l| {
        l.split_once(':')
            .filter(|(k, _)| k.eq_ignore_ascii_case("host"))
            .map(|(_, v)| v.trim())
    });
    if method != "GET" || actual_host != Some(host) {
        return reply(stream, 403, "text/plain; charset=utf-8", b"Forbidden");
    }
    if target == "/" {
        return reply(stream, 200, "text/html; charset=utf-8", HTML.as_bytes());
    }
    if target == "/app.mjs" || target == "/model.mjs" {
        let script = if target == "/app.mjs" {
            include_str!("timeline/app.mjs")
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
                Some("command") => TimelineReference::Command(id),
                Some("verification") => TimelineReference::Verification(id),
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
        _ => "Bad Request",
    };
    write!(stream,"HTTP/1.1 {status} {reason}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nContent-Security-Policy: default-src 'none'; script-src 'self'; style-src 'unsafe-inline'; connect-src 'self'; img-src 'none'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'\r\n\r\n",body.len())?;
    stream.write_all(body)?;
    Ok(())
}
