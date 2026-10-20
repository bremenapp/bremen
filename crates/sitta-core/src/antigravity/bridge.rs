//! A protected Unix socket carries one hook invocation and one exact response.
//! The provider and its children cannot replace the socket or its shell wrapper.
use anyhow::{ensure, Context, Result};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    io::{ErrorKind, Read, Write},
    os::{
        fd::{AsRawFd, RawFd},
        unix::net::{UnixListener, UnixStream},
    },
    path::Path,
    time::{Duration, Instant},
};

const MAX_PENDING: usize = 64;
const MAX_INPUT: usize = 256 * 1024;

pub(super) struct Bridge {
    listener: UnixListener,
    peers: BTreeMap<u64, Peer>,
    next: u64,
    poll_fds: Vec<RawFd>,
}
struct Peer {
    socket: UnixStream,
    bytes: Vec<u8>,
    complete: bool,
    input_closed: bool,
    since: Instant,
}
impl Bridge {
    pub fn bind(path: &Path) -> Result<Self> {
        let listener = UnixListener::bind(path)
            .context("Could not create the Antigravity approval channel")?;
        listener.set_nonblocking(true)?;
        Ok(Self {
            listener,
            peers: BTreeMap::new(),
            next: 0,
            poll_fds: Vec::with_capacity(1),
        })
    }
    pub fn fds(&mut self) -> &[RawFd] {
        self.poll_fds.clear();
        self.poll_fds.push(self.listener.as_raw_fd());
        self.poll_fds.extend(
            self.peers
                .values()
                .filter(|p| !p.input_closed)
                .map(|p| p.socket.as_raw_fd()),
        );
        &self.poll_fds
    }
    pub fn drain(&mut self) -> Result<Vec<(u64, Value)>> {
        loop {
            match self.listener.accept() {
                Ok((socket, _)) => {
                    ensure!(
                        self.peers.len() < MAX_PENDING,
                        "Too many Antigravity approval channels"
                    );
                    socket.set_nonblocking(true)?;
                    self.next = self
                        .next
                        .checked_add(1)
                        .context("The Antigravity approval counter overflowed")?;
                    self.peers.insert(
                        self.next,
                        Peer {
                            socket,
                            bytes: Vec::new(),
                            complete: false,
                            input_closed: false,
                            since: Instant::now(),
                        },
                    );
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) => return Err(e.into()),
            }
        }
        let mut requests = Vec::new();
        let mut buffer = [0; 8192];
        for (id, peer) in &mut self.peers {
            if peer.input_closed {
                continue;
            }
            loop {
                match peer.socket.read(&mut buffer) {
                    Ok(0) => {
                        ensure!(
                            peer.complete,
                            "Antigravity hook input closed before completion"
                        );
                        // macOS nc half-closes its sending side after hook stdin
                        // reaches EOF, while still waiting for the host reply.
                        peer.input_closed = true;
                        break;
                    }
                    Ok(count) => {
                        if peer.complete {
                            ensure!(
                                buffer[..count]
                                    .iter()
                                    .all(|b| matches!(*b, b' ' | b'\t' | b'\r' | b'\n')),
                                "The Antigravity approval request contains extra input"
                            );
                            continue;
                        }
                        ensure!(
                            peer.bytes.len() + count <= MAX_INPUT,
                            "Antigravity tool arguments are too large"
                        );
                        peer.bytes.extend_from_slice(&buffer[..count]);
                        match serde_json::from_slice::<Value>(&peer.bytes) {
                            Ok(value) => {
                                ensure!(
                                    value.is_object(),
                                    "Invalid Antigravity hook request format"
                                );
                                requests.push((*id, value));
                                peer.complete = true;
                                peer.bytes.clear();
                            }
                            Err(e) if e.is_eof() => {}
                            Err(_) => anyhow::bail!("Could not read the Antigravity hook request"),
                        }
                    }
                    Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                    Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                    Err(e) => return Err(e.into()),
                }
            }
            // This limits only incomplete transport input, never human review.
            ensure!(
                peer.complete || peer.since.elapsed() < Duration::from_secs(20),
                "Antigravity hook input is incomplete"
            );
        }
        Ok(requests)
    }
    pub fn reply(&mut self, id: u64, response: &'static [u8]) -> Result<()> {
        let mut peer = self
            .peers
            .remove(&id)
            .context("The Antigravity approval channel is missing")?;
        ensure!(peer.complete, "Antigravity hook input is incomplete");
        // Responses are fixed, at most 21 bytes. A stalled peer fails closed.
        peer.socket
            .write_all(response)
            .context("Could not send the Antigravity approval response")
    }
    pub fn empty(&self) -> bool {
        self.peers.is_empty()
    }
}

pub(super) const ALLOW: &[u8] = br#"{"decision":"allow"}"#;
pub(super) const DENY: &[u8] = br#"{"decision":"deny"}"#;
pub(super) const STOP: &[u8] = br#"{"decision":"stop"}"#;
pub(super) const OBSERVED: &[u8] = b"{}";

pub(super) fn script(socket: &Path) -> Result<String> {
    let path = socket
        .to_str()
        .context("The Antigravity approval path must be UTF-8")?;
    ensure!(
        !path.chars().any(char::is_control),
        "The Antigravity approval path contains control characters"
    );
    let quoted = format!("'{}'", path.replace('\'', "'\\''"));
    // nc transports stdin unchanged. A disconnect, blank or malformed reply must
    // return nonzero: the pinned CLI rejects a failed PreToolUse hook.
    Ok(format!(
        r#"#!/bin/sh
if [ "${{1-}}" = post ]; then
  reply=$({{ printf '{{"postToolUse":'; /bin/cat; printf '}}'; }} | /usr/bin/nc -U {quoted}) || exit 1
  [ "$reply" = '{{}}' ] || exit 1
  printf %s "$reply"
  exit
fi
[ -z "${{1-}}" ] || exit 1
reply=$(/usr/bin/nc -U {quoted}) || exit 1
case "$reply" in
  '{{"decision":"allow"}}'|'{{"decision":"deny"}}'|'{{"decision":"stop"}}') printf %s "$reply";;
  *) exit 1;;
esac
"#
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        process::{Command, Stdio},
    };

    #[test]
    fn wrapper_accepts_only_exact_host_responses_and_fails_on_disconnect() {
        for post in [false, true] {
            for response in [
                ALLOW,
                DENY,
                STOP,
                b"",
                b"{}",
                b"not-json",
                b"{\"decision\":\"allow\",\"extra\":true}",
            ] {
                let root = tempfile::tempdir().unwrap();
                let path = root.path().join("g");
                let listener = UnixListener::bind(&path).unwrap();
                let script_path = root.path().join("gate.sh");
                fs::write(&script_path, script(&path).unwrap()).unwrap();
                let mut command = Command::new("/bin/sh");
                command.arg(script_path);
                if post {
                    command.arg("post");
                }
                let mut child = command
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .spawn()
                    .unwrap();
                child
                    .stdin
                    .take()
                    .unwrap()
                    .write_all(b"{\"toolCall\":{\"name\":\"write_to_file\"}}")
                    .unwrap();
                let (mut peer, _) = listener.accept().unwrap();
                let mut bytes = [0; 512];
                let mut input = Vec::new();
                loop {
                    let count = peer.read(&mut bytes).unwrap();
                    assert!(count > 0);
                    input.extend_from_slice(&bytes[..count]);
                    if serde_json::from_slice::<Value>(&input).is_ok() {
                        break;
                    }
                }
                let request: Value = serde_json::from_slice(&input).unwrap();
                assert_eq!(request.get("postToolUse").is_some(), post);
                peer.write_all(response).unwrap();
                drop(peer);
                let output = child.wait_with_output().unwrap();
                assert_eq!(
                    output.status.success(),
                    if post {
                        response == OBSERVED
                    } else {
                        [ALLOW, DENY, STOP].contains(&response)
                    }
                );
                if output.status.success() {
                    assert_eq!(output.stdout, response);
                }
            }
        }
    }
    #[test]
    fn bridge_waits_for_complete_input_and_rejects_extra_or_closed_requests() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("g");
        let mut bridge = Bridge::bind(&path).unwrap();
        let mut peer = UnixStream::connect(&path).unwrap();
        peer.write_all(b"{\"toolCall\":").unwrap();
        assert!(bridge.drain().unwrap().is_empty());
        peer.write_all(b"{\"name\":\"view_file\"}}").unwrap();
        peer.shutdown(std::net::Shutdown::Write).unwrap();
        let requests = bridge.drain().unwrap();
        assert_eq!(requests.len(), 1);
        bridge.reply(requests[0].0, DENY).unwrap();
        let mut output = String::new();
        peer.read_to_string(&mut output).unwrap();
        assert_eq!(output.as_bytes(), DENY);
        assert!(bridge.reply(requests[0].0, ALLOW).is_err());
        let mut peer = UnixStream::connect(&path).unwrap();
        peer.write_all(b"{}").unwrap();
        assert_eq!(bridge.drain().unwrap().len(), 1);
        peer.write_all(b" \n").unwrap();
        assert!(bridge.drain().unwrap().is_empty());
        peer.write_all(b"{}").unwrap();
        assert!(bridge.drain().is_err());
        drop(peer);
        let path = root.path().join("empty");
        let mut bridge = Bridge::bind(&path).unwrap();
        drop(UnixStream::connect(&path).unwrap());
        assert!(bridge.drain().is_err());
    }
}
