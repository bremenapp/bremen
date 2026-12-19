#!/usr/bin/env python3
"""Capture/check real CLI text without credentials, network, or model turns (macOS).

Usage: capture.py --codex /absolute/codex --claude /absolute/claude [--write]
Use --check-versions alone for an offline manifest check on any OS.
Without --write, compare the installed binaries with the committed captures.
--write records the observed output, package versions and native binary hashes.
On a tested-version change, recapture with that release and review the diff;
never relabel an old capture. Rust tests bind captures to the tested versions.

Sources: sources.json beside this script, pinned to the tested releases.
Help/version are stdout verbatim. RPC errors are decoded JSON with request IDs
removed; messages, code and data are untouched. Only disposable local threads
are read/deleted/resumed. No turn/start or authentication request is sent.
Account answers come from sign-ins that need no account: none, a placeholder
API key, and Claude's Bedrock switch. Each runs in its own empty configuration
directory, and the network stays denied.
"""

import argparse
import difflib
import hashlib
import json
import os
from pathlib import Path
import selectors
import signal
import subprocess
import tempfile
import time

# The OS denies even background network traffic. Keep all CLI writes local.
SANDBOX = ["/usr/bin/sandbox-exec", "-p",
           '(version 1)(allow default)(deny network*)(deny file-write* (subpath "/Users"))']
PLACEHOLDER_KEY = "sk-cli-contract-placeholder"


class Lines:
    """One JSON-lines process; `ask` writes a request and returns its answer."""

    def __init__(self, argv, cwd, env):
        self.stderr = tempfile.TemporaryFile()
        self.process = subprocess.Popen(SANDBOX + argv, cwd=cwd, env=env, stdin=subprocess.PIPE,
                                        stdout=subprocess.PIPE, stderr=self.stderr,
                                        start_new_session=True)
        self.selector = selectors.DefaultSelector()
        self.selector.register(self.process.stdout, selectors.EVENT_READ)
        self.buffer = b""

    def send(self, value):
        self.process.stdin.write((json.dumps(value) + "\n").encode())
        self.process.stdin.flush()

    def ask(self, value, is_answer):
        self.send(value)
        deadline = time.monotonic() + 30
        while True:
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise RuntimeError(f"Timed out: {value}")
            if b"\n" not in self.buffer:
                if not self.selector.select(remaining):
                    raise RuntimeError(f"Timed out: {value}")
                chunk = os.read(self.process.stdout.fileno(), 65536)
                if not chunk:
                    self.stderr.seek(0)
                    raise RuntimeError(self.stderr.read().decode())
                self.buffer += chunk
                continue
            line, self.buffer = self.buffer.split(b"\n", 1)
            answer = json.loads(line)
            if is_answer(answer):
                return answer

    def __enter__(self):
        return self

    def __exit__(self, *_):
        self.process.stdin.close()
        try:
            self.process.wait(timeout=10)
        except subprocess.TimeoutExpired:
            os.killpg(self.process.pid, signal.SIGKILL)
            self.process.wait()
        self.process.stdout.close()
        self.selector.close()
        self.stderr.close()


class Codex(Lines):
    def __init__(self, codex, cwd, env):
        super().__init__([codex, "app-server", "--stdio"], cwd, env)
        self.request_id = 0

    def rpc(self, method, params):
        self.request_id += 1
        request_id = self.request_id
        answer = self.ask({"id": request_id, "method": method, "params": params},
                          lambda v: v.get("id") == request_id and "method" not in v)
        answer.pop("id")
        return answer

    def initialize(self):
        initialized = self.rpc("initialize", {"clientInfo": {"name": "cli-contract", "version": "1"},
                                              "capabilities": {"experimentalApi": True}})
        assert "result" in initialized, initialized
        self.send({"method": "initialized"})

    def account(self):
        return {"account/read": self.rpc("account/read", {"refreshToken": False}),
                "account/rateLimits/read": self.rpc("account/rateLimits/read", {})}


def claude_account(claude, root, env):
    """The account in Claude's initialize answer and the usage availability fields."""
    with Lines([claude, "-p", "--input-format", "stream-json",
                "--output-format", "stream-json", "--verbose"], root, env) as session:
        def control(request_id, request):
            answer = session.ask({"type": "control_request", "request_id": request_id,
                                  "request": request},
                                 lambda v: v.get("type") == "control_response")
            assert answer["response"]["subtype"] == "success", answer
            return answer["response"]["response"]
        initialized = control("1", {"subtype": "initialize", "sdkMcpServers": [], "hooks": {}})
        usage = control("2", {"subtype": "get_usage", "skip_behaviors": True})
        return {"account": initialized["account"],
                "usage": {key: usage[key] for key in
                          ["subscription_type", "rate_limits_available", "rate_limits"]}}


def capture(codex, claude, root):
    env = {"PATH": "/usr/bin:/bin:/usr/sbin:/sbin", "TMPDIR": str(root)}
    env.update(CODEX_HOME=str(root / "codex"), CLAUDE_CONFIG_DIR=str(root / "claude"),
               DISABLE_AUTOUPDATER="1", CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC="1")
    home = root / "codex"
    home.mkdir()
    (root / "claude").mkdir()

    def output(executable, *args, environment=env, stdin=None):
        return subprocess.run(SANDBOX + [executable, *args], cwd=root, env=environment,
                              input=stdin, check=True, capture_output=True,
                              text=True, timeout=30).stdout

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
    with Codex(codex, root, env) as session:
        session.initialize()
        errors = []
        for method, params in [
            ("thread/delete", {"threadId": missing}),
            ("thread/read", {"threadId": missing, "includeTurns": True}),
            ("thread/resume", {"threadId": archived}),
        ]:
            response = session.rpc(method, params)
            assert "error" in response, response
            errors.append({"method": method, "error": response["error"]})
        started = session.rpc("thread/start", {"model": "gpt-5.4", "modelProvider": "openai",
                                               "cwd": str(root), "ephemeral": True})
        assert "result" in started, started
        response = session.rpc("turn/interrupt", {"threadId": started["result"]["thread"]["id"],
                                                  "turnId": "1"})
        assert "error" in response, response
        errors.append({"method": "turn/interrupt", "error": response["error"]})
        result["codex"]["errors"] = errors
        result["codex"]["accounts"] = {"signed-out": session.account()}

    api_key_home = root / "codex-api-key"
    api_key_home.mkdir()
    api_key_env = {**env, "CODEX_HOME": str(api_key_home)}
    output(codex, "login", "--with-api-key", environment=api_key_env, stdin=PLACEHOLDER_KEY + "\n")
    with Codex(codex, root, api_key_env) as session:
        session.initialize()
        result["codex"]["accounts"]["api-key"] = session.account()

    result["claude"]["accounts"] = {}
    for name, extra in [("signed-out", {}), ("api-key", {"ANTHROPIC_API_KEY": PLACEHOLDER_KEY}),
                        ("bedrock", {"CLAUDE_CODE_USE_BEDROCK": "1", "AWS_REGION": "us-east-1"})]:
        directory = root / f"claude-{name}"
        directory.mkdir()
        result["claude"]["accounts"][name] = claude_account(
            claude, root, {**env, "CLAUDE_CONFIG_DIR": str(directory), **extra})
    return result


def differences(expected, actual):
    """Compare each field separately so multiline help stays readable in CI."""
    def lines(value):
        return (value if isinstance(value, str) else json.dumps(value, indent=2, sort_keys=True)).split("\n")

    for provider in sorted(expected.keys() | actual.keys()):
        before, after = expected.get(provider, {}), actual.get(provider, {})
        for field in sorted(before.keys() | after.keys()):
            label = f"{provider}.{field}"
            if field not in before or field not in after:
                yield f"{label}: " + ("added" if field in after else "removed")
            elif before[field] != after[field]:
                yield from difflib.unified_diff(lines(before[field]), lines(after[field]),
                                                f"saved/{label}", f"observed/{label}", lineterm="", n=1)


PACKAGES = {"codex": "@openai/codex", "claude": "@anthropic-ai/claude-code"}
CONTRACTS = Path(__file__).resolve().parent
CLI = CONTRACTS.parents[3] / "tools/test-cli"


def check_versions():
    manifest = json.loads((CLI / "package.json").read_text())["dependencies"]
    locked = json.loads((CLI / "package-lock.json").read_text())["packages"]
    sources = json.loads((CONTRACTS / "sources.json").read_text())
    output = json.loads((CONTRACTS / "output.json").read_text())
    errors = []
    for name, package in PACKAGES.items():
        version = manifest[package]
        if version != locked[""]["dependencies"][package] or version != locked["node_modules/" + package]["version"]:
            errors.append(f"{package}: package-lock.json must match {version}")
        if version != sources[name]["captured_version"] or version not in output[name]["version"].split():
            errors.append(f"{package}: review {version} and run ./scripts/check-cli.sh --recapture")
    if errors:
        raise SystemExit("\n".join(errors))


def record_sources(captured, codex, claude):
    path = Path(__file__).with_name("sources.json")
    sources = json.loads(path.read_text())
    locked = json.loads((CLI / "package.json").read_text())["dependencies"]
    for name, executable in [("codex", codex), ("claude", claude)]:
        version = locked[PACKAGES[name]]
        if version not in captured[name]["version"].split():
            raise SystemExit(f"{name}: expected {version}, got {captured[name]['version'].strip()}")
        source = sources[name]
        old = source["captured_version"]
        source["captured_version"] = version
        source["sources"] = [url.replace(f"/rust-v{old}/", f"/rust-v{version}/") for url in source["sources"]]
        with open(executable, "rb") as binary:
            digest = hashlib.sha256()
            for chunk in iter(lambda: binary.read(1024 * 1024), b""):
                digest.update(chunk)
            source["binary_sha256"] = digest.hexdigest()
    path.write_text(json.dumps(sources, indent=2) + "\n")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check-versions", action="store_true")
    parser.add_argument("--codex")
    parser.add_argument("--claude")
    modes = parser.add_mutually_exclusive_group()
    modes.add_argument("--write", action="store_true")
    modes.add_argument("--stdout", action="store_true", help="Emit observations for the offline Rust checks")
    args = parser.parse_args()
    if args.check_versions:
        check_versions()
        raise SystemExit(0)
    if not args.codex or not args.claude:
        parser.error("--codex and --claude are required for capture")
    with tempfile.TemporaryDirectory(prefix="bremen-cli-contract-", dir="/private/tmp") as directory:
        captured = capture(str(Path(args.codex).resolve()), str(Path(args.claude).resolve()), Path(directory))
    if args.stdout:
        print(json.dumps(captured))
        raise SystemExit(0)
    destination = Path(__file__).with_name("output.json")
    expected = json.loads(destination.read_text())
    if captured != expected:
        print("\n".join(differences(expected, captured)))
        if not args.write:
            raise SystemExit("CLI output changed. Review the diff, then run ./scripts/check-cli.sh --recapture.")
    if args.write:
        record_sources(captured, args.codex, args.claude)
        destination.write_text(json.dumps(captured, indent=2) + "\n")
    print("CLI output contract verified" if not args.write else "CLI output contract captured")
