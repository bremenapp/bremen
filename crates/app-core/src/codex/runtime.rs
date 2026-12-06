//! Local, model-free startup checks for the selected Codex executable. It also
//! turns Codex subagents and the shell off for the Task Lead and checks that
//! before input.
use super::{
    ensure, json, rpc_wait, Command, CommandExt, Context, Duration, Instant, MetadataProcess, Path,
    PathBuf, Result, Stdio, Value, Wire, DISABLED,
};
use crate::codex::protocol;
use crate::provider_io;
use std::ffi::OsString;
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStringExt;

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Home {
    pub logical: PathBuf,
    resolved: PathBuf,
}

pub(super) fn home(initialized: &Value) -> Result<Home> {
    let home = Path::new(protocol::text(initialized, "codexHome")?);
    ensure!(home.is_absolute(), "Codex home must be absolute");
    Ok(Home {
        logical: home.to_owned(),
        resolved: home.canonicalize().context("cannot resolve Codex home")?,
    })
}

pub(super) struct Runtime {
    pub version: String,
    pub pid: i32,
    pub rehearsal: crate::providers::Rehearsal,
}

pub(super) fn process_id(wire: &mut Wire) -> Result<i32> {
    let diagnostics = wire
        .call("server/diagnostics", json!({}), super::metadata_event)
        .context("Codex runtime check could not locate the running app-server")?;
    diagnostics
        .pointer("/process/id")
        .and_then(Value::as_u64)
        .and_then(|v| v.try_into().ok())
        .filter(|v| *v > 0)
        .context("Codex runtime check received no app-server process ID")
}

pub(super) fn check(wire: &mut Wire, initialized: &Value, workspace: &Path) -> Result<Runtime> {
    check_with_rehearsal(wire, initialized, workspace, None, None)
}

pub(super) fn check_with_rehearsal(
    wire: &mut Wire,
    initialized: &Value,
    workspace: &Path,
    launcher: Option<&Path>,
    saved: Option<&crate::providers::Rehearsal>,
) -> Result<Runtime> {
    let (runtime, host) = identity(wire, initialized, launcher)?;
    // The host handshake depends only on these resolved executables and their version.
    if saved != Some(&runtime.rehearsal) {
        handshake(&host, workspace, rpc_wait()).with_context(|| format!(
            "Codex runtime check failed for {}. Reinstall the complete Codex release, including codex-code-mode-host", host.display()))?;
    }
    Ok(runtime)
}

pub(super) fn identity(
    wire: &mut Wire,
    initialized: &Value,
    launcher: Option<&Path>,
) -> Result<(Runtime, PathBuf)> {
    let version = initialized
        .get("userAgent")
        .and_then(Value::as_str)
        .and_then(|s| s.split_once(" (").map(|(prefix, _)| prefix))
        .and_then(|s| s.rsplit_once('/'))
        .map(|(_, version)| version)
        .filter(|version| !version.is_empty())
        .context("Codex version metadata is unavailable")?;
    // Query the server's PID, not the launcher's: npm and shell wrappers may
    // start a binary from an entirely different installation directory.
    let pid = process_id(wire)?;
    let mut buffer = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: buffer is a writable byte allocation of the supplied length.
    // libproc writes only within it; std has no process executable lookup.
    let n = unsafe { libc::proc_pidpath(pid, buffer.as_mut_ptr().cast(), buffer.len() as u32) };
    ensure!(
        n > 0,
        "Codex runtime check could not resolve the app-server executable"
    );
    buffer.truncate(buffer.iter().position(|b| *b == 0).unwrap_or(buffer.len()));
    let executable = PathBuf::from(OsString::from_vec(buffer));
    let home = initialized
        .get("codexHome")
        .and_then(Value::as_str)
        .map(Path::new)
        .context("Codex runtime check received no Codex home directory")?;
    let managed = [
        "CODEX_MANAGED_BY_VITE_PLUS",
        "CODEX_MANAGED_BY_PNPM",
        "CODEX_MANAGED_BY_NPM",
        "CODEX_MANAGED_BY_BUN",
    ]
    .iter()
    .any(|name| std::env::var_os(name).is_some());
    let host = host_program(&executable, home, managed)?;
    let receipt = crate::providers::Rehearsal::read(
        version,
        &[launcher.unwrap_or(&executable), &executable, &host],
    )?;
    Ok((
        Runtime {
            version: version.to_owned(),
            pid,
            rehearsal: receipt,
        },
        host,
    ))
}

// Mirrors install-context's Unix resolution in the validated releases. Resolve
// symlinks before recognizing packaged, standalone and CodexCLI.app layouts.
fn host_program(executable: &Path, home: &Path, managed: bool) -> Result<PathBuf> {
    let executable = executable
        .canonicalize()
        .context("cannot resolve Codex executable")?;
    let dir = executable
        .parent()
        .context("Codex executable has no parent directory")?;
    let package = match dir.file_name().and_then(|s| s.to_str()) {
        Some("bin" | "codex-resources") => dir.parent(),
        Some("MacOS") => dir
            .parent()
            .filter(|p| p.file_name().is_some_and(|s| s == "Contents"))
            .and_then(Path::parent)
            .filter(|p| p.file_name().is_some_and(|s| s == "CodexCLI.app"))
            .and_then(Path::parent),
        _ => None,
    }
    .filter(|p| p.join("bin").is_dir() && p.join("codex-package.json").is_file());
    // Inherited package-manager flags override standalone ancestry, but do
    // not change resource priority for an installation with package metadata.
    let standalone = !managed
        && home
            .canonicalize()
            .ok()
            .map(|p| p.join("packages/standalone/releases"))
            .is_some_and(|p| package.unwrap_or(dir).starts_with(p));
    if let Some(root) = package.or_else(|| standalone.then_some(dir)) {
        let resource = root.join("codex-resources/codex-code-mode-host");
        if resource.is_file() {
            return Ok(resource);
        }
    }
    if let Some(root) = package {
        let legacy = root.join("bin/codex-code-mode-host");
        if legacy.is_file() {
            return Ok(legacy);
        }
    }
    Ok(dir.join("codex-code-mode-host"))
}

/// The host serves one HTTP/2 gRPC connection on its stdin and stdout. The
/// check opens a session on `codex.code_mode.v1.CodeModeHost`: the first event
/// of that stream is always `SessionOpened`, so a reply proves the transport,
/// the service version and a working host. The client writes HPACK literals and
/// never decodes the host's headers, so it needs no HTTP/2 or gRPC library.
const OPEN_SESSION: &str = "/codex.code_mode.v1.CodeModeHost/OpenSession";
/// HTTP/2's default frame size. This client never advertises a larger one.
const MAX_FRAME: usize = 16 * 1024;
const DATA: u8 = 0;
const HEADERS: u8 = 1;
const RST_STREAM: u8 = 3;
const SETTINGS: u8 = 4;
const GOAWAY: u8 = 7;
const END_STREAM: u8 = 0x1;
const ACK: u8 = 0x1;
const END_HEADERS: u8 = 0x4;
const PADDED: u8 = 0x8;

fn handshake(host: &Path, workspace: &Path, timeout: Duration) -> Result<()> {
    ensure!(host.is_file(), "codex-code-mode-host is missing");
    let mut cmd = Command::new(host);
    cmd.current_dir(workspace)
        .process_group(0)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    for name in ["OPENAI_API_KEY", "CODEX_API_KEY", "OPENAI_BASE_URL"] {
        cmd.env_remove(name);
    }
    let mut child = crate::providers::metadata_probe::spawn(&mut cmd)
        .context("cannot start codex-code-mode-host")?;
    let (stdin, stdout) = (child.stdin.take(), child.stdout.take());
    // Own the process before a missing pipe can return early.
    let guard = MetadataProcess::new(child);
    let mut stdin = stdin.context("missing host input")?;
    let mut stdout = stdout.context("missing host output")?;
    // This fixed, small request fits in a fresh pipe even if the host never reads.
    stdin.write_all(&open_session_request())?;
    let deadline = Instant::now() + timeout;
    let mut message = Vec::new();
    loop {
        let mut header = [0u8; 9];
        read_frame_bytes(&mut stdout, &mut header, deadline)?;
        let length = u32::from_be_bytes([0, header[0], header[1], header[2]]) as usize;
        let (kind, flags) = (header[3], header[4]);
        let stream = u32::from_be_bytes([header[5], header[6], header[7], header[8]]) & 0x7fff_ffff;
        ensure!(
            length <= MAX_FRAME,
            "code-mode host handshake exceeds the size limit"
        );
        let mut payload = vec![0u8; length];
        read_frame_bytes(&mut stdout, &mut payload, deadline)?;
        match (kind, stream) {
            (SETTINGS, 0) if flags & ACK == 0 => stdin.write_all(&frame(SETTINGS, ACK, 0, &[]))?,
            (GOAWAY, _) => {
                anyhow::bail!("code-mode host closed the connection during its handshake")
            }
            (RST_STREAM, 1) => anyhow::bail!("code-mode host reset its handshake"),
            // Trailers before any session event: an unknown service or method.
            (HEADERS, 1) if flags & END_STREAM != 0 => {
                anyhow::bail!("code-mode host did not accept the supported protocol")
            }
            (DATA, 1) => {
                message.extend_from_slice(unpadded(flags, &payload)?);
                ensure!(
                    message.len() <= MAX_FRAME,
                    "code-mode host handshake exceeds the size limit"
                );
                if session_opened(&message)? {
                    return guard.stop();
                }
            }
            _ => {}
        }
    }
}

fn frame(kind: u8, flags: u8, stream: u32, payload: &[u8]) -> Vec<u8> {
    let mut frame = (payload.len() as u32).to_be_bytes()[1..].to_vec();
    frame.extend([kind, flags]);
    frame.extend(stream.to_be_bytes());
    frame.extend(payload);
    frame
}

/// The client preface, empty settings, and one unary-to-stream gRPC call with
/// an empty `OpenSessionRequest`.
fn open_session_request() -> Vec<u8> {
    // Indexed :method POST and :scheme http, then literals without indexing.
    let mut headers = vec![0x83, 0x86, 0x04, OPEN_SESSION.len() as u8];
    headers.extend(OPEN_SESSION.as_bytes());
    for (name, value) in [("content-type", "application/grpc"), ("te", "trailers")] {
        headers.extend([0x00, name.len() as u8]);
        headers.extend(name.as_bytes());
        headers.push(value.len() as u8);
        headers.extend(value.as_bytes());
    }
    let mut request = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n".to_vec();
    request.extend(frame(SETTINGS, 0, 0, &[]));
    request.extend(frame(HEADERS, END_HEADERS, 1, &headers));
    // An uncompressed, empty gRPC message.
    request.extend(frame(DATA, END_STREAM, 1, &[0; 5]));
    request
}

fn unpadded(flags: u8, payload: &[u8]) -> Result<&[u8]> {
    if flags & PADDED == 0 {
        return Ok(payload);
    }
    let (&pad, rest) = payload
        .split_first()
        .context("invalid code-mode host frame")?;
    rest.get(..rest.len().saturating_sub(pad as usize))
        .filter(|_| pad as usize <= rest.len())
        .context("invalid code-mode host frame")
}

/// Whether `message` holds a complete first gRPC message, and that message is
/// a `SessionEvent` whose `opened` event carries a session ID.
fn session_opened(message: &[u8]) -> Result<bool> {
    let Some((&compressed, rest)) = message.split_first() else {
        return Ok(false);
    };
    let Some(length) = rest.get(..4) else {
        return Ok(false);
    };
    ensure!(compressed == 0, "invalid code-mode host handshake");
    let length = u32::from_be_bytes(length.try_into().expect("four bytes")) as usize;
    let Some(event) = rest[4..].get(..length) else {
        return Ok(false);
    };
    let opened = field(event, 1)?.context("code-mode host did not open a session")?;
    field(opened, 1)?
        .filter(|id| !id.is_empty() && std::str::from_utf8(id).is_ok())
        .context("code-mode host opened a session without an ID")?;
    Ok(true)
}

/// The first length-delimited protobuf field numbered `number`.
fn field(mut message: &[u8], number: u64) -> Result<Option<&[u8]>> {
    while !message.is_empty() {
        let key = varint(&mut message)?;
        let length = match key & 7 {
            0 => {
                varint(&mut message)?;
                0
            }
            1 => 8,
            2 => usize::try_from(varint(&mut message)?)?,
            5 => 4,
            _ => anyhow::bail!("invalid code-mode host handshake"),
        };
        ensure!(length <= message.len(), "invalid code-mode host handshake");
        let (value, rest) = message.split_at(length);
        if key == number << 3 | 2 {
            return Ok(Some(value));
        }
        message = rest;
    }
    Ok(None)
}

fn varint(message: &mut &[u8]) -> Result<u64> {
    let mut value = 0u64;
    for shift in (0..64).step_by(7) {
        let (&byte, rest) = message
            .split_first()
            .context("invalid code-mode host handshake")?;
        *message = rest;
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Ok(value);
        }
    }
    anyhow::bail!("invalid code-mode host handshake")
}

fn read_frame_bytes(
    stdout: &mut std::process::ChildStdout,
    mut bytes: &mut [u8],
    deadline: Instant,
) -> Result<()> {
    while !bytes.is_empty() {
        if Instant::now() >= deadline {
            return Err(provider_io::timeout("code-mode host handshake timed out"));
        }
        let mut fd = libc::pollfd {
            fd: stdout.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: the poll descriptor buffer is live and writable for the
        // reported element count. poll does not retain it; std has no pipe polling API.
        let ready = unsafe {
            libc::poll(
                &mut fd,
                1,
                deadline
                    .saturating_duration_since(Instant::now())
                    .as_millis()
                    .min(i32::MAX as u128) as i32,
            )
        };
        if ready < 0 {
            let error = std::io::Error::last_os_error();
            if error.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return Err(error).context("cannot wait for code-mode host");
        }
        if ready == 0 {
            continue;
        }
        match stdout.read(bytes) {
            Ok(0) => anyhow::bail!("code-mode host closed before completing its handshake"),
            Ok(n) => bytes = &mut bytes[n..],
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e).context("cannot read code-mode host handshake"),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;

pub(super) fn feature_off(config: &Value, feature: &str) -> bool {
    config
        .pointer(&format!("/features/{feature}"))
        .and_then(Value::as_bool)
        == Some(false)
}

pub(super) fn feature_on(config: &Value, feature: &str) -> bool {
    config
        .pointer(&format!("/features/{feature}"))
        .and_then(Value::as_bool)
        == Some(true)
}

/// Metadata discovery has no thread and cannot execute configured MCP tools.
/// A metadata probe must show every optional feature, delegation, notification
/// and web search disabled. An execution keeps the profile and disables only
/// screen tools.
pub(super) fn settings(config: &Value, probe: bool) -> Result<()> {
    ensure!(
        config.get("forced_login_method").and_then(Value::as_str) == Some("chatgpt")
            && config.get("model_provider").and_then(Value::as_str) == Some("openai"),
        "Codex subscription authentication isolation was not applied"
    );
    if !probe {
        for feature in ["browser_use", "browser_use_external", "computer_use"] {
            ensure!(
                feature_off(config, feature),
                "Codex Computer Use isolation was not applied: {feature}"
            );
        }
        return Ok(());
    }
    ensure!(
        config.pointer("/agents/enabled").and_then(Value::as_bool) == Some(false),
        "Codex subagent isolation was not applied"
    );
    for feature in DISABLED {
        ensure!(
            feature_off(config, feature),
            "Codex feature isolation was not applied: {feature}"
        );
    }
    ensure!(
        config
            .get("notify")
            .and_then(Value::as_array)
            .is_some_and(Vec::is_empty),
        "Codex external notification command is still enabled"
    );
    Ok(())
}

/// The Task Lead delegates through Bremen's roles, so it runs without Codex
/// subagents, as the Claude Lead runs without `Agent`. A model's own
/// multi-agent version wins over the `multi_agent` feature, so only
/// `agents.enabled=false` removes the tools; `multi_agent_v2` is turned off
/// too because it would select v2 again.
///
/// It also leaves builds and tests to `work` roles and reads their saved
/// commands, exit codes and output through `team_history`, so it runs without
/// `shell_tool` and `unified_exec`, as the Claude Lead runs without Bash.
/// Codex has no other tool that runs a command or reads a file.
const LEAD_DISABLED: [&str; 4] = [
    "multi_agent",
    "multi_agent_v2",
    "shell_tool",
    "unified_exec",
];

pub(super) fn restrict_lead(spec: &mut crate::supervisor::ProcessCommand) {
    spec.args
        .extend(["-c".into(), "agents.enabled=false".into()]);
    for feature in LEAD_DISABLED {
        spec.args.extend(["--disable".into(), feature.into()]);
    }
}

pub(super) fn lead_settings(config: &Value) -> Result<()> {
    ensure!(
        config.pointer("/agents/enabled").and_then(Value::as_bool) == Some(false),
        "Codex subagents were not turned off for the Task Lead"
    );
    for feature in LEAD_DISABLED {
        ensure!(
            feature_off(config, feature),
            "Codex did not turn off {feature} for the Task Lead"
        );
    }
    Ok(())
}
