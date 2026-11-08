#!/usr/bin/env python3
"""Capture/check real CLI text without credentials, network, or model turns (macOS).

Usage: capture.py --codex /absolute/codex --claude /absolute/claude [--write]
Without --write, compare the installed binaries with the committed captures.
On a tested-version change, recapture with that release and review the diff;
never relabel an old capture. Rust tests bind captures to the tested versions.

Sources: https://developers.openai.com/codex/app-server
https://github.com/openai/codex/tree/rust-v0.166.0/codex-rs/app-server
https://code.claude.com/docs/en/cli-reference
Help/version are stdout verbatim. RPC errors are decoded JSON with request IDs
removed; messages, code and data are untouched. Only disposable local threads
are read/deleted/resumed. No turn/start or authentication request is sent.
"""

import argparse
import json
import os
from pathlib import Path
import selectors
import signal
import subprocess
import tempfile
import time


def capture(codex, claude, root):
    env = {"PATH": "/usr/bin:/bin:/usr/sbin:/sbin", "TMPDIR": str(root)}
    env.update(CODEX_HOME=str(root / "codex"), CLAUDE_CONFIG_DIR=str(root / "claude"),
               DISABLE_AUTOUPDATER="1", CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC="1")
    home = root / "codex"
    home.mkdir()
    (root / "claude").mkdir()
    # The OS denies even background network traffic. Keep all CLI writes local.
    profile = '(version 1)(allow default)(deny network*)(deny file-write* (subpath "/Users"))'
    prefix = ["/usr/bin/sandbox-exec", "-p", profile]

    def output(executable, *args):
        return subprocess.run(prefix + [executable, *args], cwd=root, env=env,
                              check=True, capture_output=True, text=True, timeout=30).stdout

    result = {
        "codex": {"version": output(codex, "--version"), "help": output(codex, "--help")},
        "claude": {"version": output(claude, "--version"),
                   "help": output(claude, "auth", "login", "--help")},
    }
    missing = "00000000-0000-4000-8000-000000000001"
    archived = "00000000-0000-4000-8000-000000000002"
    stamp = "2026-10-26T00:00:00Z"
    archive = home / "archived_sessions"
    archive.mkdir()
    payload = {"id": archived, "timestamp": stamp, "cwd": str(root),
               "originator": "cli-contract", "cli_version": result["codex"]["version"].split()[1],
               "source": "cli", "model_provider": "openai"}
    (archive / f"rollout-2026-10-26T00-00-00-{archived}.jsonl").write_text(
        json.dumps({"timestamp": stamp, "type": "session_meta", "payload": payload}) + "\n")
    with tempfile.TemporaryFile() as stderr:
        process = subprocess.Popen(prefix + [codex, "app-server", "--stdio"],
                                   cwd=root, env=env, stdin=subprocess.PIPE,
                                   stdout=subprocess.PIPE, stderr=stderr, start_new_session=True)
        selector = selectors.DefaultSelector()
        selector.register(process.stdout, selectors.EVENT_READ)
        buffer = b""
        request_id = 0

        def rpc(method, params):
            nonlocal buffer, request_id
            request_id += 1
            process.stdin.write((json.dumps({"id": request_id, "method": method,
                                            "params": params}) + "\n").encode())
            process.stdin.flush()
            deadline = time.monotonic() + 30
            while True:
                remaining = deadline - time.monotonic()
                if remaining <= 0:
                    raise RuntimeError(f"Timed out: {method}")
                if b"\n" not in buffer:
                    if not selector.select(remaining):
                        raise RuntimeError(f"Timed out: {method}")
                    chunk = os.read(process.stdout.fileno(), 65536)
                    if not chunk:
                        stderr.seek(0)
                        raise RuntimeError(stderr.read().decode())
                    buffer += chunk
                    continue
                line, buffer = buffer.split(b"\n", 1)
                value = json.loads(line)
                if value.get("id") == request_id and "method" not in value:
                    return value

        try:
            initialized = rpc("initialize", {"clientInfo": {"name": "cli-contract", "version": "1"},
                                             "capabilities": {"experimentalApi": True}})
            assert "result" in initialized, initialized
            process.stdin.write(b'{"method":"initialized"}\n')
            process.stdin.flush()
            errors = []
            for method, params in [
                ("thread/delete", {"threadId": missing}),
                ("thread/read", {"threadId": missing, "includeTurns": True}),
                ("thread/resume", {"threadId": archived}),
            ]:
                response = rpc(method, params)
                assert "error" in response, response
                errors.append({"method": method, "error": response["error"]})
            started = rpc("thread/start", {"model": "gpt-5.4", "modelProvider": "openai",
                                           "cwd": str(root), "ephemeral": True})
            assert "result" in started, started
            response = rpc("turn/interrupt", {"threadId": started["result"]["thread"]["id"],
                                               "turnId": "1"})
            assert "error" in response, response
            errors.append({"method": "turn/interrupt", "error": response["error"]})
            result["codex"]["errors"] = errors
        finally:
            process.stdin.close()
            try:
                process.wait(timeout=10)
            except subprocess.TimeoutExpired:
                os.killpg(process.pid, signal.SIGKILL)
                process.wait()
            process.stdout.close()
            selector.close()
    return result


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--codex", required=True)
    parser.add_argument("--claude", required=True)
    parser.add_argument("--write", action="store_true")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="bremen-cli-contract-", dir="/private/tmp") as directory:
        captured = capture(str(Path(args.codex).resolve()), str(Path(args.claude).resolve()), Path(directory))
    destination = Path(__file__).with_name("output.json")
    if args.write:
        destination.write_text(json.dumps(captured, indent=2) + "\n")
    else:
        assert captured == json.loads(destination.read_text()), "CLI output changed; review and recapture the contract"
    print("CLI output contract verified" if not args.write else "CLI output contract captured")
