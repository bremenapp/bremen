//! A connection-local MCP endpoint. The core owns the listener and its thread;
//! there is no server child process or persistent daemon. Only arguments from
//! an observed primary-role PreToolUse hook can enter the decision inbox.
use super::*;
use anyhow::Context;
use std::{
    io::{Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

#[derive(Default)]
struct State {
    inbox: Inbox,
    permitted: Option<Value>,
}
pub(crate) struct Server {
    address: SocketAddr,
    path: String,
    state: Arc<Mutex<State>>,
    listed: Arc<AtomicBool>,
    stopped: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}
impl Server {
    pub fn bind() -> Result<Self> {
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))?;
        let address = listener.local_addr()?;
        let path = format!("/{}/mcp", crate::identity::fresh()?);
        let state = Arc::new(Mutex::new(State::default()));
        let listed = Arc::new(AtomicBool::new(false));
        let stopped = Arc::new(AtomicBool::new(false));
        let (shared, seen, stop, route) =
            (state.clone(), listed.clone(), stopped.clone(), path.clone());
        let thread = std::thread::Builder::new()
            .name("sitta-decision-mcp".into())
            .spawn(move || {
                for stream in listener.incoming() {
                    if stop.load(Ordering::Acquire) {
                        break;
                    }
                    let Ok(mut stream) = stream else {
                        break;
                    };
                    // Each request is bounded; malformed local connections cannot
                    // retain a thread or allocate an unbounded request buffer.
                    let _ = serve(&mut stream, &route, address, &shared, &seen);
                }
            })?;
        Ok(Self {
            address,
            path,
            state,
            listed,
            stopped,
            thread: Some(thread),
        })
    }
    pub fn url(&self) -> String {
        format!("http://{}{}", self.address, self.path)
    }
    pub fn listed(&self) -> bool {
        self.listed.load(Ordering::Acquire)
    }
    pub fn clear(&self) {
        *self.state.lock().unwrap() = State::default();
    }
    pub fn permit(&self, arguments: &Value) {
        self.state.lock().unwrap().permitted = Some(arguments.clone());
    }
    pub fn arguments(&self) -> Option<Value> {
        self.state.lock().unwrap().inbox.arguments()
    }
    pub fn exhausted(&self) -> bool {
        self.state.lock().unwrap().inbox.exhausted()
    }
    pub fn disarm(&self) {
        self.state.lock().unwrap().permitted = None;
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Release);
        let _ = TcpStream::connect(self.address);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn reply(stream: &mut TcpStream, status: &str, value: Option<Value>) -> Result<()> {
    let body = value.map(|v| v.to_string()).unwrap_or_default();
    write!(stream, "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())?;
    Ok(())
}
fn serve(
    stream: &mut TcpStream,
    path: &str,
    address: SocketAddr,
    state: &Mutex<State>,
    listed: &AtomicBool,
) -> Result<()> {
    stream.set_read_timeout(Some(Duration::from_millis(200)))?;
    stream.set_write_timeout(Some(Duration::from_millis(200)))?;
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut bytes = Vec::new();
    let mut buffer = [0; 8192];
    let (end, length) = loop {
        ensure!(
            Instant::now() < deadline && bytes.len() <= LIMIT + 16384,
            "MCP request limit exceeded"
        );
        let n = stream.read(&mut buffer)?;
        ensure!(n != 0, "Incomplete MCP request");
        bytes.extend_from_slice(&buffer[..n]);
        if let Some(end) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
            ensure!(end <= 16384, "MCP header limit exceeded");
            let header = std::str::from_utf8(&bytes[..end])?;
            let mut lines = header.split("\r\n");
            let request = lines.next().unwrap_or_default();
            let mut parts = request.split_whitespace();
            let method = parts.next().unwrap_or_default();
            if parts.next() != Some(path) {
                return reply(stream, "404 Not Found", None);
            }
            let mut length = None;
            let mut host = false;
            for line in lines {
                let Some((key, value)) = line.split_once(':') else {
                    anyhow::bail!("Invalid MCP header")
                };
                let value = value.trim();
                match key.to_ascii_lowercase().as_str() {
                    "content-length" => {
                        ensure!(length.is_none(), "Duplicate content length");
                        length = Some(value.parse::<usize>()?);
                    }
                    "host" => host = value == address.to_string(),
                    "origin" => {
                        if value != format!("http://{address}") {
                            return reply(stream, "403 Forbidden", None);
                        }
                    }
                    "transfer-encoding" => anyhow::bail!("Transfer encoding is unsupported"),
                    _ => {}
                }
            }
            if !host {
                return reply(stream, "403 Forbidden", None);
            }
            if method != "POST" {
                return reply(stream, "405 Method Not Allowed", None);
            }
            let length = length.context("Missing content length")?;
            ensure!(length <= LIMIT + 4096, "MCP body limit exceeded");
            break (end + 4, length);
        }
    };
    while bytes.len() < end + length {
        ensure!(Instant::now() < deadline, "Incomplete MCP request");
        let n = stream.read(&mut buffer)?;
        ensure!(n != 0, "Incomplete MCP body");
        bytes.extend_from_slice(&buffer[..n]);
    }
    let request: Value = serde_json::from_slice(&bytes[end..end + length])?;
    ensure!(request["jsonrpc"] == "2.0", "Invalid MCP envelope");
    let Some(id) = request.get("id") else {
        return reply(stream, "202 Accepted", None);
    };
    let result = match request["method"].as_str() {
        Some("initialize") => {
            json!({"protocolVersion":request["params"]["protocolVersion"],"capabilities":{"tools":{}},"serverInfo":{"name":SERVER,"version":env!("CARGO_PKG_VERSION")}})
        }
        Some("tools/list") => {
            listed.store(true, Ordering::Release);
            json!({"tools":[spec()]})
        }
        Some("ping") => json!({}),
        Some("tools/call") => {
            let params = &request["params"];
            result((|| {
                ensure!(params["name"] == NAME, "Unknown Sitta tool");
                let mut state = state.lock().unwrap();
                ensure!(
                    state.permitted.as_ref() == Some(&params["arguments"]),
                    "The primary role did not request these arguments in its active turn"
                );
                state.permitted = None;
                state.inbox.submit(&params["arguments"])
            })())
        }
        _ => {
            return reply(
                stream,
                "200 OK",
                Some(
                    json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"Method not found"}}),
                ),
            )
        }
    };
    reply(
        stream,
        "200 OK",
        Some(json!({"jsonrpc":"2.0","id":id,"result":result})),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    fn request(server: &Server, path: &str, body: Value, origin: &str) -> String {
        let mut stream = TcpStream::connect(server.address).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let body = body.to_string();
        write!(stream, "POST {path} HTTP/1.1\r\nHost: {}\r\nContent-Length: {}\r\nOrigin: {origin}\r\n\r\n{body}", server.address, body.len()).unwrap();
        // Read the declared HTTP body, not connection EOF: an early 403/404
        // may reset a socket whose request body is still arriving.
        use std::io::{BufRead, BufReader};
        let mut stream = BufReader::new(stream);
        let mut response = String::new();
        let mut length = None;
        loop {
            let mut line = String::new();
            assert!(stream.read_line(&mut line).unwrap() > 0);
            response.push_str(&line);
            if line == "\r\n" {
                break;
            }
            if let Some(value) = line.strip_prefix("Content-Length: ") {
                length = Some(value.trim().parse::<usize>().unwrap());
            }
        }
        let mut body = vec![0; length.unwrap()];
        stream.read_exact(&mut body).unwrap();
        response.push_str(std::str::from_utf8(&body).unwrap());
        response
    }
    #[test]
    fn decision_endpoint_requires_the_primary_hook_and_closes_with_its_owner() -> Result<()> {
        let server = Server::bind()?;
        let address = server.address;
        let origin = format!("http://{address}");
        let arguments = json!({"progress":{"completed":[],"remaining":[],"constraints":[]},"action":{"kind":"ask","question":"Which scope?"}});
        let call = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":NAME,"arguments":arguments}});
        assert!(request(&server, "/wrong", call.clone(), &origin).starts_with("HTTP/1.1 404"));
        assert!(request(
            &server,
            &server.path,
            call.clone(),
            "https://unrelated.invalid"
        )
        .starts_with("HTTP/1.1 403"));
        assert!(request(&server, &server.path, call.clone(), &origin).contains("isError"));
        assert!(server.arguments().is_none());
        server.permit(&arguments);
        assert!(!request(&server, &server.path, call.clone(), &origin).contains("isError"));
        assert_eq!(server.arguments(), Some(arguments.clone()));
        server.clear();
        assert!(request(&server, &server.path, call.clone(), &origin).contains("isError"));
        server.permit(&arguments);
        server.disarm();
        assert!(request(&server, &server.path, call, &origin).contains("isError"));
        drop(server);
        assert!(TcpStream::connect(address).is_err());
        Ok(())
    }
}
