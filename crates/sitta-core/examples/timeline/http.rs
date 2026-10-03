use super::*;
use sitta_core::interactive::Action;
use std::{collections::HashMap, io::Read};

pub struct Control {
    pub controller: TaskController,
    pub token: String,
}
pub fn token() -> Result<String> {
    let mut bytes = [0u8; 32];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}
pub struct Request {
    pub method: String,
    pub target: String,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}
impl Request {
    pub fn read(input: &mut impl Read) -> Result<Self> {
        let mut bytes = Vec::new();
        let mut chunk = [0u8; 1024];
        let end = loop {
            let n = input.read(&mut chunk)?;
            ensure!(n > 0, "request ended early");
            bytes.extend_from_slice(&chunk[..n]);
            if let Some(end) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
                ensure!(end <= 8192, "request headers too large");
                break end + 4;
            }
            ensure!(bytes.len() <= 8192, "request headers too large");
        };
        let header = std::str::from_utf8(&bytes[..end])?;
        let mut lines = header.split("\r\n");
        let parts: Vec<_> = lines
            .next()
            .context("missing request")?
            .split_whitespace()
            .collect();
        ensure!(
            parts.len() == 3 && parts[2] == "HTTP/1.1",
            "invalid request line"
        );
        let method = parts[0].to_owned();
        let target = parts[1].to_owned();
        let mut headers = HashMap::new();
        for line in lines.filter(|l| !l.is_empty()) {
            let (key, value) = line.split_once(':').context("invalid header")?;
            ensure!(
                !key.is_empty() && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'),
                "invalid header name"
            );
            ensure!(
                headers
                    .insert(key.to_ascii_lowercase(), value.trim().to_owned())
                    .is_none(),
                "duplicate header"
            );
        }
        ensure!(
            !headers.contains_key("transfer-encoding"),
            "transfer encoding is unsupported"
        );
        let length: usize = headers
            .get("content-length")
            .map(|n| n.parse())
            .transpose()?
            .unwrap_or(0);
        ensure!(length <= 64 * 1024, "request body too large");
        let mut body = bytes[end..].to_vec();
        ensure!(body.len() <= length, "unexpected request body");
        let received = body.len();
        body.resize(length, 0);
        input.read_exact(&mut body[received..])?;
        Ok(Self {
            method,
            target,
            headers,
            body,
        })
    }
    pub fn matches_page(&self, page_id: &str) -> bool {
        self.headers.get("x-sitta-page").map(String::as_str) == Some(page_id)
    }
    fn authorized(&self, host: &str, token: &str) -> bool {
        self.allowed(host)
            && self.method == "POST"
            && self.headers.get("origin") == Some(&format!("http://{host}"))
            && self
                .headers
                .get("content-type")
                .is_some_and(|v| v == "application/json")
            && self
                .headers
                .get("x-sitta-token")
                .is_some_and(|v| v == token)
    }
    pub fn allowed(&self, host: &str) -> bool {
        self.headers.get("host").map(String::as_str) == Some(host)
            && self
                .headers
                .get("origin")
                .is_none_or(|v| v == &format!("http://{host}"))
            && self
                .headers
                .get("sec-fetch-site")
                .is_none_or(|v| v != "cross-site")
    }
}
pub fn control(
    request: &Request,
    host: &str,
    control: Option<&mut Control>,
) -> Result<serde_json::Value> {
    ensure!(
        request.allowed(host),
        "다른 주소에서 보낸 요청은 처리할 수 없습니다"
    );
    if request.method == "GET" {
        return match control {
            None => Ok(serde_json::json!({"enabled":false})),
            Some(control) => Ok(
                serde_json::json!({"enabled":true,"token":control.token,"state":control.controller.snapshot()?}),
            ),
        };
    }
    let control = control.context("이 화면은 기록 조회만 지원합니다")?;
    ensure!(
        request.authorized(host, &control.token),
        "요청을 확인할 수 없습니다. 화면을 새로고침하세요"
    );
    let action: Action = serde_json::from_slice(&request.body)?;
    control.controller.apply(action)?;
    Ok(serde_json::json!({"ok":true}))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn parse(raw: &str) -> Result<Request> {
        Request::read(&mut raw.as_bytes())
    }
    #[test]
    fn page_identity_binds_html_and_every_api_route() -> Result<()> {
        let root = tempfile::tempdir()?;
        let database = root.path().join("tasks.sqlite");
        let mut store = sitta_core::Store::open(&database)?;
        let workspace = root.path().join("workspace");
        std::fs::create_dir(&workspace)?;
        let task = store.create_task("Task A", &workspace)?;
        drop(store);
        let reader = TimelineReader::open(&database)?;
        let page_id = token()?;
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let host = listener.local_addr()?.to_string();
        let exchange = |method: &str, target: &str, identity: Option<&str>| -> Result<String> {
            let header = identity
                .map(|id| format!("X-Sitta-Page: {id}\r\n"))
                .unwrap_or_default();
            let raw = format!("{method} {target} HTTP/1.1\r\nHost: {host}\r\n{header}\r\n");
            std::thread::scope(|scope| {
                let client = scope.spawn(|| -> Result<String> {
                    let mut stream = TcpStream::connect(&host)?;
                    stream.set_read_timeout(Some(Duration::from_secs(2)))?;
                    stream.write_all(raw.as_bytes())?;
                    let mut response = String::new();
                    stream.read_to_string(&mut response)?;
                    Ok(response)
                });
                let (mut stream, _) = listener.accept()?;
                serve(&mut stream, &reader, task.id, &host, None, &page_id)?;
                drop(stream);
                client.join().unwrap()
            })
        };
        let html = exchange("GET", "/", None)?;
        assert!(html.starts_with("HTTP/1.1 200"));
        assert!(html.contains(&format!("content=\"{page_id}\"")));
        assert!(!html.contains("__SITTA_PAGE_ID__"));
        for (method, target) in [
            ("GET", "/api/control"),
            ("POST", "/api/control"),
            ("GET", "/api/timeline"),
            ("GET", "/api/reference?kind=tool&id=1"),
        ] {
            for identity in [None, Some("previous-server")] {
                assert!(exchange(method, target, identity)?.starts_with("HTTP/1.1 412"));
            }
        }
        let timeline = exchange("GET", "/api/timeline", Some(&page_id))?;
        assert!(timeline.starts_with("HTTP/1.1 200"));
        assert!(timeline.contains("Task A"));
        let control = exchange("GET", "/api/control", Some(&page_id))?;
        assert!(control.starts_with("HTTP/1.1 200"));
        assert!(control.contains("\"enabled\":false"));
        Ok(())
    }
    #[test]
    fn mutations_require_current_token_json_and_exact_origin() -> Result<()> {
        let raw = "POST /api/control HTTP/1.1\r\nHost: 127.0.0.1:9\r\nOrigin: http://127.0.0.1:9\r\nContent-Type: application/json\r\nX-Sitta-Token: secret\r\nContent-Length: 2\r\n\r\n{}";
        assert!(parse(raw)?.authorized("127.0.0.1:9", "secret"));
        assert!(!parse(raw)?.authorized("127.0.0.1:9", "restarted-host"));
        for (from, to) in [
            ("POST", "PUT"),
            ("Origin: http://127.0.0.1:9\r\n", ""),
            ("http://127.0.0.1:9", "null"),
            ("application/json", "text/plain"),
            ("X-Sitta-Token: secret\r\n", ""),
        ] {
            assert!(!parse(&raw.replace(from, to))?.authorized("127.0.0.1:9", "secret"));
        }
        Ok(())
    }
    #[test]
    fn rejects_ambiguous_or_unbounded_requests() {
        for tail in [
            "Host: evil\r\n",
            "Content-Length: 100000\r\n",
            "Transfer-Encoding: chunked\r\n",
            "Content-Length: 3\r\nContent-Length: 3\r\n",
        ] {
            assert!(parse(&format!(
                "POST /api/control HTTP/1.1\r\nHost: 127.0.0.1:9\r\n{tail}\r\n"
            ))
            .is_err());
        }
        assert!(parse("POST / HTTP/1.1\r\nHost: x\r\nContent-Length: 3\r\n\r\nx").is_err());
        assert!(parse(&format!(
            "GET / HTTP/1.1\r\nHost: {}\r\n\r\n",
            "x".repeat(9000)
        ))
        .is_err());
    }
    #[test]
    fn same_origin_read_only_requests_have_no_execution_capability() -> Result<()> {
        for extra in ["", "Origin: http://127.0.0.1:9\r\n"] {
            let r = parse(&format!(
                "GET /api/control HTTP/1.1\r\nHost: 127.0.0.1:9\r\n{extra}\r\n"
            ))?;
            assert!(r.allowed("127.0.0.1:9"));
            assert_eq!(control(&r, "127.0.0.1:9", None)?["enabled"], false);
        }
        for extra in ["Origin: http://evil\r\n", "Sec-Fetch-Site: cross-site\r\n"] {
            let r = parse(&format!(
                "GET /api/control HTTP/1.1\r\nHost: 127.0.0.1:9\r\n{extra}\r\n"
            ))?;
            assert!(!r.allowed("127.0.0.1:9"));
        }
        assert!(!parse("GET / HTTP/1.1\r\nHost: evil\r\n\r\n")?.allowed("127.0.0.1:9"));
        let r = parse("POST /api/control HTTP/1.1\r\nHost: 127.0.0.1:9\r\n\r\n")?;
        assert!(control(&r, "127.0.0.1:9", None).is_err());
        assert_ne!(token()?, token()?);
        Ok(())
    }
}
