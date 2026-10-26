//! A connection-owned loopback MCP endpoint. Pending role calls retain sockets,
//! not processes or a thread per call; dropping the connection closes them all.
use super::{ensure, json, Call, Result, Value, VecDeque};
use anyhow::Context;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
const LIMIT: usize = 1024 * 1024;
struct State {
    specs: Vec<Value>,
    permitted: Vec<(String, Value)>,
    calls: VecDeque<Call>,
    replies: std::collections::BTreeMap<u64, mpsc::Sender<Value>>,
    next: u64,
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
    pub fn bind(specs: Vec<Value>) -> Result<Self> {
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        let address = listener.local_addr()?;
        let path = format!("/{}/mcp", crate::identity::fresh()?);
        let state = Arc::new(Mutex::new(State {
            specs,
            permitted: vec![],
            calls: VecDeque::new(),
            replies: Default::default(),
            next: 0,
        }));
        let listed = Arc::new(AtomicBool::new(false));
        let stopped = Arc::new(AtomicBool::new(false));
        let (shared, seen, stop, route) =
            (state.clone(), listed.clone(), stopped.clone(), path.clone());
        let thread = std::thread::Builder::new()
            .name("sitta-crew-mcp".into())
            .spawn(move || {
                let mut pending: Vec<(TcpStream, Value, mpsc::Receiver<Value>)> = vec![];
                while !stop.load(Ordering::Acquire) {
                    if let Ok((mut stream, _)) = listener.accept() {
                        if let Ok(Some((id, receive))) =
                            serve(&mut stream, &route, address, &shared, &seen)
                        {
                            pending.push((stream, id, receive));
                        }
                    }
                    let mut index = 0;
                    while index < pending.len() {
                        match pending[index].2.try_recv() {
                            Ok(result) => {
                                let (mut stream, id, _) = pending.swap_remove(index);
                                let _ = reply(
                                    &mut stream,
                                    "200 OK",
                                    Some(json!({"jsonrpc":"2.0","id":id,"result":result})),
                                );
                            }
                            Err(mpsc::TryRecvError::Disconnected) => {
                                pending.swap_remove(index);
                            }
                            Err(mpsc::TryRecvError::Empty) => {
                                index += 1;
                            }
                        }
                    }
                    std::thread::sleep(Duration::from_millis(50));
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
    pub fn contains(&self, name: &str) -> bool {
        self.state
            .lock()
            .expect("MCP server state must not be poisoned")
            .specs
            .iter()
            .any(|s| s["name"] == name)
    }
    pub fn permit(&self, name: &str, arguments: &Value) {
        self.state
            .lock()
            .expect("MCP server state must not be poisoned")
            .permitted
            .push((name.into(), arguments.clone()));
    }
    pub fn take(&self) -> Option<Call> {
        self.state
            .lock()
            .expect("MCP server state must not be poisoned")
            .calls
            .pop_front()
    }
    pub fn respond(&self, receipt: &Value, text: &str, success: bool) -> Result<()> {
        let id = receipt.as_u64().context("Invalid MCP call receipt")?;
        let channel = self
            .state
            .lock()
            .expect("MCP server state must not be poisoned")
            .replies
            .remove(&id)
            .context("MCP call is no longer pending")?;
        channel.send(super::result(text, success))?;
        Ok(())
    }
    pub fn disarm(&self) {
        let mut state = self
            .state
            .lock()
            .expect("MCP server state must not be poisoned");
        state.permitted.clear();
        state.calls.clear();
        for (_, reply) in std::mem::take(&mut state.replies) {
            let _ = reply.send(super::result("The lead session stopped", false));
        }
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Release);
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
) -> Result<Option<(Value, std::sync::mpsc::Receiver<Value>)>> {
    // macOS accepts inherit O_NONBLOCK from the listener. These bounded reads
    // must wait for later header/body fragments rather than close on WouldBlock.
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_secs(2)))?;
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
                reply(stream, "404 Not Found", None)?;
                return Ok(None);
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
                            reply(stream, "403 Forbidden", None)?;
                            return Ok(None);
                        }
                    }
                    "transfer-encoding" => anyhow::bail!("Transfer encoding is unsupported"),
                    _ => {}
                }
            }
            if !host {
                reply(stream, "403 Forbidden", None)?;
                return Ok(None);
            }
            if method != "POST" {
                reply(stream, "405 Method Not Allowed", None)?;
                return Ok(None);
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
        reply(stream, "202 Accepted", None)?;
        return Ok(None);
    };
    let mut state = state.lock().expect("MCP server state must not be poisoned");
    let result = if let Some(result) = super::metadata(&request, &state.specs) {
        if request["method"] == "tools/list" {
            listed.store(true, Ordering::Release);
        }
        result
    } else if request["method"] == "tools/call" {
        let params = &request["params"];
        let name = params["name"].as_str().unwrap_or_default();
        let allowed = state
            .permitted
            .iter()
            .position(|(n, a)| n == name && a == &params["arguments"]);
        if let Some(index) = allowed {
            state.permitted.remove(index);
            state.next += 1;
            let receipt = state.next;
            let (send, receive) = mpsc::channel();
            state.replies.insert(receipt, send);
            state.calls.push_back(Call {
                receipt: json!(receipt),
                name: name.into(),
                arguments: params["arguments"].clone(),
            });
            return Ok(Some((id.clone(), receive)));
        }
        super::result("This call has no matching primary lead request", false)
    } else {
        drop(state);
        reply(
            stream,
            "200 OK",
            Some(
                json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"Method not found"}}),
            ),
        )?;
        return Ok(None);
    };
    drop(state);
    reply(
        stream,
        "200 OK",
        Some(json!({"jsonrpc":"2.0","id":id,"result":result})),
    )?;
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fragmented_request(request: Value, split: usize) -> Result<(String, bool, VecDeque<Call>)> {
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))?;
        let address = listener.local_addr()?;
        let mut client = TcpStream::connect(address)?;
        let (mut stream, _) = listener.accept()?;
        // macOS accepts inherit the listener's nonblocking mode. Exercise that
        // mode explicitly so delayed packet delivery is reproducible elsewhere.
        stream.set_nonblocking(true)?;
        client.set_read_timeout(Some(Duration::from_secs(3)))?;
        let body = request.to_string();
        let header = format!(
            "POST /mcp HTTP/1.1\r\nHost: {address}\r\nContent-Length: {}\r\n\r\n",
            body.len()
        );
        let bytes = format!("{header}{body}").into_bytes();
        let split = match split {
            0 => 0,
            1 => header.len() / 2,
            _ => header.len() + body.len() / 2,
        };
        client.write_all(&bytes[..split])?;
        let state = Mutex::new(State {
            specs: vec![],
            permitted: vec![("sitta_finish".into(), json!({}))],
            calls: VecDeque::new(),
            replies: Default::default(),
            next: 0,
        });
        let listed = AtomicBool::new(false);
        let result = std::thread::scope(|scope| -> Result<String> {
            let writer = scope.spawn(move || -> Result<String> {
                std::thread::sleep(Duration::from_millis(50));
                client.write_all(&bytes[split..])?;
                let mut response = String::new();
                client.read_to_string(&mut response)?;
                Ok(response)
            });
            let result = super::serve(&mut stream, "/mcp", address, &state, &listed);
            if let Ok(Some((id, _receive))) = &result {
                super::reply(
                    &mut stream,
                    "200 OK",
                    Some(
                        json!({"jsonrpc":"2.0","id":id,"result":super::super::result("Done", true)}),
                    ),
                )?;
            }
            drop(stream);
            let response = writer.join().unwrap();
            result?;
            response
        })?;
        Ok((
            result,
            listed.load(Ordering::Acquire),
            state.into_inner().unwrap().calls,
        ))
    }

    #[test]
    fn metadata_accepts_delayed_headers_and_body() -> Result<()> {
        for split in 0..3 {
            let (response, listed, calls) =
                fragmented_request(json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}), split)?;
            assert!(response.contains("200 OK") && response.contains("\"tools\":[]"));
            assert!(listed && calls.is_empty());
        }
        Ok(())
    }

    #[test]
    fn tool_calls_accept_delayed_headers_and_body() -> Result<()> {
        for split in 0..3 {
            let (response, listed, calls) = fragmented_request(
                json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"sitta_finish","arguments":{}}}),
                split,
            )?;
            assert!(response.contains("200 OK") && response.contains("\"isError\":false"));
            assert!(!listed);
            assert_eq!(calls.len(), 1);
            assert_eq!(calls[0].name, "sitta_finish");
            assert_eq!(calls[0].arguments, json!({}));
        }
        Ok(())
    }
}
