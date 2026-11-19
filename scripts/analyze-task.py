#!/usr/bin/env python3
# Usage: scripts/analyze-task.py DATABASE TASK_ID [--claude-config DIR]...
#        scripts/analyze-task.py --compare DATABASE:TASK_ID DATABASE:TASK_ID...
#        scripts/analyze-task.py --self-test
#
# Find wasted work in one saved task, for a developer or a development agent to
# judge. Runs no CLI, model or token-count request, so it adds no model call to
# Bremen. Copy a live app database with its -wal and -shm files, or read it
# after the app quits.
#
# Sources, the same shape for Claude and Codex:
# - The app database: attempts, input pieces, role calls, provider usage, and
#   the provider-observed tools in agent_tools (commands, file changes,
#   subagents).
# - Each attempt's official transcript, found by its saved session or thread
#   id. Claude: <config>/projects/*/<session_id>.jsonl, where config is each
#   --claude-config, $CLAUDE_CONFIG_DIR and ~/.claude. Codex:
#   <saved CODEX_HOME>/{sessions,archived_sessions}/**/rollout-*-<thread_id>
#   .jsonl[.zst]; .zst needs zstdcat on PATH. Only rows inside the attempt's
#   clock count, since a resumed session holds earlier attempts. A transcript
#   adds per-request usage and the request behind each call; for Claude it
#   also adds Read/Grep/Glob, so a Claude attempt with a transcript takes all
#   its calls from it instead of agent_tools. A missing transcript is reported
#   under "transcripts".
#
# Output is JSON. "attempts" summarizes each attempt and lists its calls as
# "seq r<request> tool bytes: target". "findings" are candidates, not verdicts:
# - read_again: a file range read again in the same attempt with no write to
#   it in between. read_again_by_other_attempt: the same, by a later attempt.
# - command_again[_by_other_attempt]: the same command with no write anywhere
#   in between.
# - failed_call: a failed call and the call after it in the same attempt.
# - serial_single_calls: three or more consecutive model requests that each
#   made one read-only call; every request re-sends the context.
# - report_growth: a woken Lead attempt's first request, which carries the
#   finished role reports, grew by at least a quarter of its input over the
#   last request of the Lead attempt it resumed. replayed_reports: replayed
#   role reports were at least half of an attempt's app-built input.
# - cache_break: a request read at least 1024 tokens and a tenth less from
#   the cache than the previous request of the same session or thread sent,
#   across resumed attempts too. gap_ms is the time between the two requests,
#   to compare with the cache lifetime.
# - large_output: one call returned at least 16 KB.
# - failed_attempt: an attempt that did not succeed, with what it consumed.
# Claude requests split cache writes into 5-minute and 1-hour lifetimes,
# which cost differently and expire after different idle gaps.
# Byte counts are measured from saved text and tokens from provider usage;
# the tool never converts bytes to tokens. Recorded output may be truncated,
# so output bytes are lower bounds.
#
# Privacy: prints commands, file paths and the last line of a failed call's
# output, with the task workspace as . and the home folder as ~. Never prints
# prompt text, other tool output, or account details.
#
# Input attribution answers where an attempt's input bytes come from:
# app-built pieces (task, messages, replayed role reports), command output and
# subagent results, and the role reports the lead received.
#
# Role call latency comes from saved clocks only: the lead's role_call timeline
# entry, and the role attempt's start and end. spin_up_ms is request to role
# start, run_ms the role's own run, wait_ms request to role end.
#
# --compare prints one summary per run, numbered in argument order, and, for
# two runs, the second minus the first. Compare only runs of the same request, fixture, team, models and
# build; report uncached tokens apart from cached ones.
import argparse
import glob
import json
import os
import re
import shlex
import sqlite3
import subprocess
from collections import Counter
from datetime import datetime
from functools import lru_cache
from pathlib import Path

ALL = None  # A write whose paths are unknown: forget every earlier read.
LARGE_OUTPUT = 16_000
READERS = {"cat", "nl", "head", "tail", "sed", "less", "more", "bat"}
GIT_WRITES = {"checkout", "restore", "apply", "reset", "stash", "switch", "merge",
              "rebase", "pull", "am", "cherry-pick", "revert"}


def size(text):
    return len(text.encode("utf-8")) if isinstance(text, str) else 0


def first_line(text, n=160):
    return (text or "").strip().split("\n")[0][:n]


def last_line(text, n=160):
    # A failure's last line names it (FAILED, a denial); the first is often
    # a test's dots or a traceback's file content.
    return ([line for line in (text or "").splitlines() if line.strip()] or [""])[-1].strip()[:n]


@lru_cache(maxsize=None)
def ms(stamp):
    try:
        return int(datetime.fromisoformat(stamp.replace("Z", "+00:00")).timestamp() * 1000)
    except (AttributeError, ValueError):
        return None


# Paths and shell commands.

def scrub(text, workspace):
    # Printed commands and errors: the workspace as ., the home folder as ~.
    if workspace:
        text = text.replace(workspace.rstrip("/"), ".")
    return text.replace(str(Path.home()), "~")


def show_path(path, workspace):
    path = os.path.normpath(os.path.join(workspace or "/", path))
    if workspace and (path == workspace or path.startswith(workspace.rstrip("/") + "/")):
        return os.path.relpath(path, workspace)
    home = str(Path.home())
    return "~" + path[len(home):] if path.startswith(home + "/") else path


def unwrap(command):
    # Codex wraps commands as `/bin/zsh -lc '...'`; analyze the inner script.
    try:
        argv = shlex.split(command)
    except ValueError:
        return command
    if len(argv) == 3 and argv[0].rsplit("/", 1)[-1] in ("sh", "bash", "zsh") and argv[1] in ("-c", "-lc"):
        return argv[2]
    return command


def segments(script):
    # Simple commands of a script, skipping heredoc bodies. Quoting is left to
    # shlex; a segment it cannot split is ignored.
    lines, out, end = script.split("\n"), [], None
    for line in lines:
        if end is not None:
            end = None if line.strip() == end else end
            continue
        heredoc = re.search(r"<<-?\s*['\"]?(\w+)['\"]?", line)
        if heredoc:
            end = heredoc.group(1)
        try:
            lexer = shlex.shlex(re.sub(r"\d*>&\d+", " ", line), posix=True, punctuation_chars=";&|")
            lexer.whitespace_split = True
            tokens = list(lexer)
        except ValueError:
            continue
        current = []
        for token in tokens:
            if token and set(token) <= set(";&|"):
                out.append(current)
                current = []
            else:
                current.append(token)
        out.append(current)
    return [s for s in out if s]


def shell_effects(command, workspace):
    # (read keys, written paths or ALL) of a shell command. A read key is a
    # path plus the range the reader shows, so paging through a file is not a
    # repeat. Unknown programs neither read nor write; git and patch commands
    # that change the tree write ALL.
    reads, writes = [], []
    for argv in segments(unwrap(command)):
        while argv and re.fullmatch(r"\w+=.*", argv[0]):
            argv = argv[1:]
        if not argv:
            continue
        args, redirect, files = argv[1:], False, []
        for token in args:
            if redirect:
                writes.append(show_path(token, workspace))
                redirect = False
            elif re.fullmatch(r">>?", token):
                redirect = True
            elif re.fullmatch(r">>?\S+", token):
                writes.append(show_path(token.lstrip(">"), workspace))
            elif not re.match(r"\d*>|<", token):
                files.append(token)
        name = argv[0].rsplit("/", 1)[-1]
        if name == "git" and files and files[0] in GIT_WRITES or name in ("patch", "apply_patch"):
            return reads, ALL
        if name in ("tee", "touch", "rm"):
            writes += [show_path(f, workspace) for f in files if not f.startswith("-")]
        elif name in ("mv", "cp") and files:
            writes += [show_path(f, workspace) for f in files[-1 if name == "cp" else 0:] if not f.startswith("-")]
        elif name in READERS:
            span, paths, script_seen, skip = [], [], name != "sed", False
            # macOS `sed -i ''` passes an empty backup suffix, not a script.
            for f in filter(None, files):
                if skip:
                    span.append(f)
                    skip = False
                elif f in ("-n", "-c", "-e") and name != "sed" or f == "-e":
                    span.append(f)
                    skip = True
                elif f.startswith("-"):
                    span.append(f)
                elif not script_seen:
                    span.append(f)
                    script_seen = True
                else:
                    paths.append(show_path(f, workspace))
            if name == "sed" and any(f.startswith("-i") for f in files):
                writes += paths
            else:
                key = " ".join(span) if name != "cat" else ""
                reads += [f"{p} [{name} {key}]".replace(" ]", "]") if key else p for p in paths]
    return reads, writes


# Transcripts.

@lru_cache(maxsize=None)
def read_jsonl(path, keep=""):
    # Cached: attempts of a resumed session share one file. `keep` skips
    # lines without that text before parsing, since Codex rollouts are large
    # and only their usage rows are read.
    if path.endswith(".zst"):
        text = subprocess.run(["zstdcat", path], check=True, capture_output=True, text=True).stdout
    else:
        text = Path(path).read_text()
    return tuple(json.loads(line) for line in text.splitlines() if line.strip() and keep in line)


def find_transcript(state, claude_configs):
    if state.get("session_id"):
        for config in claude_configs:
            hits = glob.glob(os.path.join(config, "projects", "*", state["session_id"] + ".jsonl"))
            if hits:
                return "claude", hits[0]
        return "claude", None
    if state.get("thread_id"):
        home = (state.get("storage") or {}).get("home") or os.path.expanduser("~/.codex")
        name = f"rollout-*-{state['thread_id']}.jsonl*"
        for pattern in (("sessions", "*", "*", "*", name), ("archived_sessions", name)):
            hits = glob.glob(os.path.join(home, *pattern))
            if hits:
                return "codex", sorted(hits)[0]
        return "codex", None
    return None, None


def claude_requests(rows):
    # Claude can journal thinking, tools and text as separate rows with the
    # same message.id and usage. Count that message once.
    messages = {}
    for row in rows:
        message = row.get("message", {})
        if row.get("type") != "assistant" or not isinstance(message, dict) or not message.get("id"):
            continue
        entry = messages.setdefault(message["id"], {"id": message["id"], "at_ms": ms(row.get("timestamp"))})
        usage = message.get("usage")
        keys = ("input_tokens", "cache_read_input_tokens", "cache_creation_input_tokens")
        counts = [usage.get(k) for k in keys] if isinstance(usage, dict) else []
        if counts and all(type(n) is int and n >= 0 for n in counts) and type(usage.get("output_tokens")) is int:
            entry.update(input_tokens=sum(counts), uncached_tokens=counts[0] + counts[2],
                         cached_tokens=counts[1], output_tokens=usage["output_tokens"])
            written = usage.get("cache_creation")
            if isinstance(written, dict):
                entry.update(cache_write_5m_tokens=written.get("ephemeral_5m_input_tokens") or 0,
                             cache_write_1h_tokens=written.get("ephemeral_1h_input_tokens") or 0)
    return list(messages.values())


def new_call(at_ms, tool, **given):
    return {"at_ms": at_ms, "tool": tool, "target": "", "reads": [], "writes": [], "bytes": 0,
            "failed": False, "error": None, **given}


def claude_calls(rows, workspace):
    uses, calls = {}, []
    for row in rows:
        message = row.get("message", {})
        content = message.get("content") if isinstance(message, dict) else None
        if not isinstance(content, list):
            continue
        for block in content:
            if not isinstance(block, dict):
                continue
            if block.get("type") == "tool_use" and isinstance(block.get("id"), str):
                name, given = block.get("name") or "unknown", block.get("input") or {}
                call = new_call(ms(row.get("timestamp")), name, message=message.get("id"))
                path = given.get("file_path") or given.get("notebook_path")
                if name == "Bash":
                    call["target"] = given.get("command") or ""
                    call["reads"], call["writes"] = shell_effects(call["target"], workspace)
                elif name == "Read" and path:
                    span = " ".join(f"{k}={given[k]}" for k in ("offset", "limit", "pages") if given.get(k) is not None)
                    call["target"] = show_path(path, workspace)
                    call["reads"] = [f"{call['target']} [Read {span}]" if span else call["target"]]
                elif name in ("Edit", "Write", "MultiEdit", "NotebookEdit") and path:
                    call["target"] = show_path(path, workspace)
                    call["writes"] = [call["target"]]
                else:
                    call["target"] = given.get("pattern") or given.get("description") or given.get("url") or ""
                uses[block["id"]] = call
                calls.append(call)
            elif block.get("type") == "tool_result" and block.get("tool_use_id") in uses:
                call = uses[block["tool_use_id"]]
                result = block.get("content")
                texts = [p.get("text") for p in result if isinstance(p, dict) and p.get("type") == "text"] \
                    if isinstance(result, list) else [result]
                call["bytes"] = sum(size(t) for t in texts)
                if block.get("is_error"):
                    call["failed"] = True
                    call["error"] = last_line(next((t for t in texts if isinstance(t, str)), ""))
    return calls


def codex_requests(rows):
    # One token_usage_record per model response. input_tokens includes cached
    # input.
    responses = {}
    for row in rows:
        payload = row.get("payload") or {}
        if row.get("type") == "token_usage_record":
            usage = payload.get("usage") or {}
            key = payload.get("response_id") or len(responses)
            entry = responses.setdefault(key, {"id": key, "at_ms": ms(row.get("timestamp"))})
            if type(usage.get("input_tokens")) is int:
                cached = usage.get("cached_input_tokens") or 0
                entry.update(input_tokens=usage["input_tokens"], uncached_tokens=usage["input_tokens"] - cached,
                             cached_tokens=cached, output_tokens=usage.get("output_tokens") or 0)
    return list(responses.values())


def attach(requests, calls):
    # Number each call's model request: Claude names it by message id; a saved
    # Codex call belongs to the last response recorded before it started.
    index = {r["id"]: i for i, r in enumerate(requests, 1)}
    times = [(r["at_ms"], i) for i, r in enumerate(requests, 1) if r.get("at_ms")]
    for call in calls:
        if call.get("message") in index:
            call["request"] = index[call["message"]]
        elif call.get("at_ms"):
            call["request"] = max((i for at, i in times if at <= call["at_ms"]), default=None)


def within(rows, attempt):
    # A resumed session or thread holds earlier attempts too.
    start, end = attempt.get("started_ms") or 0, attempt.get("ended_ms") or float("inf")
    return [r for r in rows if ms(r.get("timestamp")) is None or start <= ms(r["timestamp"]) <= end]


def db_calls(tools, workspace):
    calls = []
    for run in tools:
        tool = run.get("tool") or {}
        call = new_call(run.get("started_ms"), "unknown", failed=run.get("status") == "Failed")
        if "Command" in tool:
            command = tool["Command"]
            call.update(tool="command", target=unwrap(command.get("command") or ""),
                        bytes=size(command.get("output")))
            call["reads"], call["writes"] = shell_effects(command.get("command") or "", workspace)
            if command.get("exit_code") not in (0, None):
                call["failed"] = True
            if call["failed"]:
                call["error"] = last_line(command.get("output"))
        elif "FileChange" in tool:
            paths = [show_path(p, workspace) for p in tool["FileChange"].get("paths") or []]
            call.update(tool="edit", target=" ".join(paths), writes=paths or ALL)
        elif "Subagent" in tool:
            call.update(tool="subagent", bytes=size(tool["Subagent"].get("result")))
        calls.append(call)
    return calls


# App database.

def tool_sizes(tools):
    # Provider-observed tools saved by the app; Claude's Read/Grep/Glob are not
    # among them. Truncated output counts the saved bytes and the truncation.
    total = Counter()
    for run in tools:
        tool = run.get("tool") or {}
        if "Command" in tool:
            command = tool["Command"]
            total["commands"] += 1
            total["command_output_bytes"] += size(command.get("output"))
            total["command_output_truncated"] += bool(command.get("output_truncated"))
        elif "Subagent" in tool:
            child = tool["Subagent"]
            total["subagents"] += 1
            total["subagent_result_bytes"] += size(child.get("result"))
            total["subagent_result_truncated"] += bool(child.get("result_truncated"))
            if type(child.get("reported_tokens")) is int:
                total["subagent_reported_tokens"] += child["reported_tokens"]
        elif "FileChange" in tool:
            total["file_changes"] += 1
    return dict(total)


def piece_sizes(inputs):
    total = Counter()
    for item in inputs:
        pieces = item.get("pieces")
        if isinstance(pieces, dict):
            total.update({k: v for k, v in pieces.items() if type(v) is int})
    return dict(total)


def provider_usage(state):
    # Provider-neutral totals the app saved: Claude keeps a list of meters,
    # Codex one record. input_tokens includes cached input for both.
    usage = state.get("usage") or []
    usage = [usage] if isinstance(usage, dict) else usage
    total = Counter()
    for u in usage:
        for k in ("input_tokens", "cached_input_tokens", "cache_creation_input_tokens", "output_tokens"):
            if type(u.get(k)) is int:
                total[k] += u[k]
    return dict(total)


def role_calls(flow, attempts=(), requests_at=()):
    # requests_at: (lead attempt_id, at_ms) of saved role_call timeline entries.
    # A call matches the latest request its lead made before the role started.
    clocks = {a["attempt_id"]: a for a in attempts}
    calls = []
    for call in (flow or {}).get("calls") or []:
        if call.get("question_for") is not None:
            continue
        entry = {
            "role": call.get("role"),
            "purpose": call.get("purpose"),
            "attempt_id": call.get("attempt_id"),
            "instructions_bytes": size(call.get("instructions")),
            "report_bytes": size(call.get("report")),
            "reported": isinstance(call.get("report"), str),
        }
        child = clocks.get(call.get("attempt_id"))
        if child and type(child.get("started_ms")) is int:
            started, ended = child["started_ms"], child.get("ended_ms")
            requested = max((at for lead, at in requests_at
                             if lead == child.get("parent_attempt") and at <= started), default=None)
            entry["spin_up_ms"] = None if requested is None else started - requested
            entry["run_ms"] = None if type(ended) is not int else ended - started
            entry["wait_ms"] = None if requested is None or type(ended) is not int else ended - requested
        calls.append(entry)
    return calls


def latency(calls):
    timed = [c for c in calls if c.get("wait_ms") is not None]
    return {
        "timed_calls": len(timed),
        "untimed_calls": len(calls) - len(timed),
        "spin_up_ms_total": sum(c["spin_up_ms"] for c in timed),
        "spin_up_ms_max": max((c["spin_up_ms"] for c in timed), default=None),
        "run_ms_total": sum(c["run_ms"] for c in timed),
        "wait_ms_total": sum(c["wait_ms"] for c in timed),
        "wait_ms_max": max((c["wait_ms"] for c in timed), default=None),
    }


def lead_sources(attempts, calls):
    # Bytes that reach lead input, by channel. Delivered reports arrive once in
    # the woken Lead's input; replayed reports re-enter every new lead
    # session's prompt.
    leads = [a for a in attempts if a["parent_attempt"] is None]
    pieces = Counter()
    tools = Counter()
    for attempt in leads:
        pieces.update(attempt["input_pieces"])
        tools.update(attempt["tools"])
    return {
        "lead_attempts": len(leads),
        "app_pieces": dict(pieces),
        "replayed_report_bytes": pieces.get("reports", 0),
        "delivered_report_bytes": sum(c["report_bytes"] for c in calls),
        "command_output_bytes": tools.get("command_output_bytes", 0),
        "command_output_truncated": tools.get("command_output_truncated", 0),
        "subagent_result_bytes": tools.get("subagent_result_bytes", 0),
    }


def load(database, task_id, claude_configs):
    uri = Path(database).resolve().as_uri() + "?mode=ro"
    with sqlite3.connect(uri, uri=True) as db:
        db.execute("PRAGMA query_only=ON")
        task = db.execute("SELECT workspace,state FROM tasks WHERE id=?", (task_id,)).fetchone()
        if task is None:
            raise SystemExit(f"task {task_id} is not in {database}")
        workspace, state = task[0], json.loads(task[1])
        attempts = []
        for attempt_id, raw in db.execute("SELECT id,data FROM attempts WHERE task_id=? ORDER BY id", (task_id,)):
            attempt = json.loads(raw)
            inputs = [json.loads(d) for (d,) in db.execute(
                "SELECT data FROM prompt_inputs WHERE attempt_id=? ORDER BY turn", (attempt_id,))]
            tools = [json.loads(d) for (d,) in db.execute(
                "SELECT data FROM agent_tools WHERE attempt_id=? ORDER BY id", (attempt_id,))]
            saved = db.execute("SELECT data FROM provider_states WHERE attempt_id=?", (attempt_id,)).fetchone()
            saved = json.loads(saved[0]) if saved else {}
            provider, path = find_transcript(saved, claude_configs)
            rows = within(read_jsonl(path, "" if provider == "claude" else "token_usage_record"), attempt) \
                if path else []
            if provider == "claude" and path:
                requests, calls = claude_requests(rows), claude_calls(rows, workspace)
            else:
                requests = codex_requests(rows) if path else []
                calls = db_calls(tools, workspace)
            attach(requests, calls)
            # Records before call clocks were saved order such calls after
            # the attempt's previous clocked event.
            order = attempt.get("started_ms") or 0
            for seq, call in enumerate(calls, 1):
                call["target"] = scrub(call["target"], workspace)
                call["error"] = call["error"] and scrub(call["error"], workspace)
                order = call["at_ms"] or order
                call.update(attempt=attempt_id, seq=seq, order=order)
            attempts.append({
                "attempt_id": attempt_id,
                "parent_attempt": attempt.get("parent_attempt"),
                "started_ms": attempt.get("started_ms"),
                "ended_ms": attempt.get("ended_ms"),
                "outcome": attempt.get("outcome"),
                "role": attempt["assignment"].get("role"),
                "provider": provider,
                "session": saved.get("session_id") or saved.get("thread_id"),
                "model": attempt["assignment"]["model"]["model"],
                "transcript": "found" if path else ("missing" if provider else "none"),
                "input_pieces": piece_sizes(inputs),
                "tools": tool_sizes(tools),
                "usage": provider_usage(saved),
                "requests": requests,
                "calls": calls,
            })
        flow = db.execute("SELECT data FROM orchestrations WHERE task_id=?", (task_id,)).fetchone()
        requests_at = [(lead, at) for lead, at in db.execute(
            "SELECT json_extract(data,'$.source.attempt_id'), at_ms FROM timeline_entries "
            "WHERE task_id=? AND json_extract(data,'$.payload.kind')='role_call'", (task_id,)
        ) if type(lead) is int and type(at) is int]
    return {"task_id": task_id, "state": state, "attempts": attempts,
            "role_calls": role_calls(json.loads(flow[0]) if flow else None, attempts, requests_at)}


# Findings.

def repeats(calls):
    # One pass in time order. A read repeats an earlier read of the same key
    # unless something wrote that path in between; a command repeats an
    # earlier identical command unless anything was written in between.
    reads, commands, found = {}, {}, {}

    def note(seen, key, call, kind, field):
        first = seen.get(key)
        if first:
            kind += "" if first["attempt"] == call["attempt"] else "_by_other_attempt"
            entry = found.setdefault((kind, key, call["attempt"]), {
                "kind": kind, field: key[:160], "first": [first["attempt"], first["seq"]],
                "attempt": call["attempt"], "calls": [], "output_bytes": 0})
            entry["calls"].append(call["seq"])
            entry["output_bytes"] += call["bytes"]
        seen[key] = call

    for call in calls:
        if call["tool"] in ("command", "Bash"):
            note(commands, " ".join(call["target"].split()), call, "command_again", "command")
        for key in call["reads"]:
            note(reads, key, call, "read_again", "path")
        if call["writes"] is ALL:
            reads.clear()
        else:
            for key in [k for k in reads if k.split(" [")[0] in call["writes"]]:
                del reads[key]
        if call["writes"] is ALL or call["writes"]:
            commands.clear()
    return list(found.values())


def per_attempt(attempt):
    found = []
    calls = attempt["calls"]
    for i, call in enumerate(calls):
        if call["failed"]:
            after = calls[i + 1] if i + 1 < len(calls) else None
            found.append({"kind": "failed_call", "attempt": attempt["attempt_id"], "call": call["seq"],
                          "target": first_line(call["target"]), "error": call["error"],
                          "next": after and f"{after['seq']} {after['tool']}: {first_line(after['target'], 120)}"})
        if call["bytes"] >= LARGE_OUTPUT:
            found.append({"kind": "large_output", "attempt": attempt["attempt_id"], "call": call["seq"],
                          "target": first_line(call["target"]), "output_bytes": call["bytes"]})
    # Requests that each made one read-only call: candidates for one batch.
    made = Counter(c.get("request") for c in calls)
    probes = {c.get("request") for c in calls if c.get("request") and made[c["request"]] == 1
              and not c["failed"] and c["writes"] == [] and c["tool"] in ("command", "Bash", "Read", "Grep", "Glob")}
    run = []
    for i, request in enumerate(attempt["requests"] + [{}], 1):
        if i in probes:
            run.append(request)
            continue
        if len(run) >= 3:
            resent = run[1:]
            found.append({"kind": "serial_single_calls", "attempt": attempt["attempt_id"], "requests": len(run),
                          "resent_input_tokens": sum(r.get("input_tokens", 0) for r in resent),
                          "resent_uncached_tokens": sum(r.get("uncached_tokens", 0) for r in resent)})
        run = []
    reports, app_input = attempt["input_pieces"].get("reports", 0), sum(attempt["input_pieces"].values())
    if reports and reports * 2 >= app_input:
        found.append({"kind": "replayed_reports", "attempt": attempt["attempt_id"],
                      "report_bytes": reports, "app_input_bytes": app_input})
    if attempt["outcome"] not in ("Succeeded", None):
        found.append({"kind": "failed_attempt", "attempt": attempt["attempt_id"], "outcome": attempt["outcome"],
                      "app_input_bytes": app_input, "usage": attempt["usage"]})
    return found


def counted(attempt):
    return [r for r in attempt["requests"] if "input_tokens" in r]


def report_growth(attempts):
    # Role reports reach a woken Lead attempt as its role_reports piece; that
    # attempt resumes the session the previous Lead attempt ended.
    last, found = {}, []
    for attempt in attempts:
        requests, session = counted(attempt), attempt.get("session")
        if attempt["parent_attempt"] is not None or not requests or not session:
            continue
        before = last.get(session)
        reports = attempt["input_pieces"].get("role_reports")
        if before and reports:
            growth = requests[0]["input_tokens"] - before[1]["input_tokens"]
            if growth * 4 >= requests[0]["input_tokens"]:
                found.append({"kind": "report_growth", "attempt": attempt["attempt_id"], "previous_attempt": before[0],
                              "report_bytes": reports, "input_growth_tokens": growth,
                              "next_input_tokens": requests[0]["input_tokens"]})
        last[session] = (attempt["attempt_id"], requests[-1])
    return found


def cache_breaks(attempts):
    # Each request of a session resends the previous request's input, so it
    # should read nearly all of it from the cache. gap_ms shows whether the
    # cache lifetime ran out.
    last, found = {}, []
    for attempt in attempts:
        key = attempt.get("session") or ("attempt", attempt["attempt_id"])
        for i, request in enumerate(counted(attempt), 1):
            before = last.get(key)
            last[key] = (attempt["attempt_id"], i, request)
            if not before:
                continue
            lost = before[2]["input_tokens"] - request["cached_tokens"]
            if lost >= 1024 and lost * 10 >= before[2]["input_tokens"]:
                at, then = request.get("at_ms"), before[2].get("at_ms")
                found.append({"kind": "cache_break", "attempt": attempt["attempt_id"], "request": i,
                              "previous": [before[0], before[1]], "gap_ms": None if at is None or then is None
                              else at - then, "cached_tokens": request["cached_tokens"], "lost_tokens": lost})
    return found


def findings(task):
    calls = sorted((c for a in task["attempts"] for c in a["calls"]),
                   key=lambda c: (c["order"], c["attempt"], c["seq"]))
    found = repeats(calls)
    for attempt in task["attempts"]:
        found += per_attempt(attempt)
    return found + report_growth(task["attempts"]) + cache_breaks(task["attempts"])


# Output.

def summary(attempt):
    requests = counted(attempt)
    out = {k: attempt[k] for k in ("attempt_id", "parent_attempt", "role", "provider", "model", "outcome",
                                   "transcript", "input_pieces", "tools", "usage")}
    if requests:
        out["requests"] = {
            "count": len(attempt["requests"]),
            "input_tokens": sum(r["input_tokens"] for r in requests),
            "uncached_tokens": sum(r["uncached_tokens"] for r in requests),
            "cached_tokens": sum(r["cached_tokens"] for r in requests),
            "output_tokens": sum(r["output_tokens"] for r in requests),
            "max_input_tokens": max(r["input_tokens"] for r in requests),
        }
        for key in ("cache_write_5m_tokens", "cache_write_1h_tokens"):
            if any(key in r for r in requests):
                out["requests"][key] = sum(r.get(key, 0) for r in requests)
    out["calls"] = [f"{c['seq']} r{c.get('request') or '?'} {c['tool']}{' FAILED' if c['failed'] else ''} {c['bytes']}B: "
                    f"{first_line(c['target'])}" for c in attempt["calls"]]
    return out


def analyze(database, task_id, claude_configs):
    task = load(database, task_id, claude_configs)
    return {
        "task_id": task_id,
        "state": task["state"],
        "transcripts": {a["attempt_id"]: a["transcript"] for a in task["attempts"]},
        "findings": findings(task),
        "attempts": [summary(a) for a in task["attempts"]],
        "role_calls": task["role_calls"],
        "lead_sources": lead_sources(task["attempts"], task["role_calls"]),
        "role_call_latency": latency(task["role_calls"]),
    }


def run_summary(run, database, task_id, claude_configs):
    task = load(database, task_id, claude_configs)
    attempts = task["attempts"]
    usage = Counter()
    for a in attempts:
        usage.update(a["usage"])
    clocks = [(a["started_ms"], a["ended_ms"]) for a in attempts if type(a["ended_ms"]) is int]
    kinds = Counter(f["kind"] for f in findings(task))
    return {
        "run": run,
        "state": task["state"],
        "attempts": len(attempts),
        "failed_attempts": sum(a["outcome"] not in ("Succeeded", None) for a in attempts),
        "transcripts_missing": sum(a["transcript"] == "missing" for a in attempts),
        "model_requests": sum(len(a["requests"]) for a in attempts),
        "input_tokens": usage.get("input_tokens", 0),
        "uncached_input_tokens": usage.get("input_tokens", 0) - usage.get("cached_input_tokens", 0),
        "cached_input_tokens": usage.get("cached_input_tokens", 0),
        "output_tokens": usage.get("output_tokens", 0),
        "tool_calls": sum(len(a["calls"]) for a in attempts),
        "failed_calls": sum(c["failed"] for a in attempts for c in a["calls"]),
        "findings": dict(sorted(kinds.items())),
        "wall_ms": max(e for _, e in clocks) - min(s for s, _ in clocks) if clocks else None,
    }


def compare(runs, claude_configs):
    rows = []
    for i, run in enumerate(runs, 1):
        database, _, task_id = run.rpartition(":")
        rows.append(run_summary(i, database, int(task_id), claude_configs))
    out = {"runs": rows}
    if len(rows) == 2:
        out["second_minus_first"] = {k: rows[1][k] - rows[0][k] for k in rows[0]
                                     if type(rows[0][k]) is int and type(rows[1][k]) is int}
    return out


def self_test():
    # Claude: split content blocks share one usage record and count once;
    # cache creation is uncached input.
    a = {"type": "assistant", "timestamp": "2026-01-01T00:00:00Z", "message": {"id": "one", "content": [
        {"type": "tool_use", "id": "r1", "name": "Read", "input": {"file_path": "/w/a.py"}}], "usage": {
        "input_tokens": 2, "cache_read_input_tokens": 0, "cache_creation_input_tokens": 45837, "output_tokens": 5}}}
    b = {"type": "assistant", "timestamp": "2026-01-01T00:00:01Z", "message": {"id": "two", "content": [
        {"type": "tool_use", "id": "b1", "name": "Bash", "input": {"command": "cat a.py; sed -n '1,9p' b.py"}},
        {"type": "tool_use", "id": "e1", "name": "Edit", "input": {"file_path": "/w/a.py"}}], "usage": {
        "input_tokens": 2, "cache_read_input_tokens": 45837, "cache_creation_input_tokens": 3376, "output_tokens": 5}}}
    results = {"type": "user", "timestamp": "2026-01-01T00:00:02Z", "message": {"content": [
        {"type": "tool_result", "tool_use_id": "r1", "content": "é" * 10},
        {"type": "tool_result", "tool_use_id": "b1", "is_error": True, "content": [
            {"type": "text", "text": "warning\ndenied\n"}, {"type": "image", "source": {}}]},
    ]}}
    requests = claude_requests([a, a, b, results])
    assert [(r["input_tokens"], r["uncached_tokens"]) for r in requests] == [(45839, 45839), (49215, 3378)]
    calls = claude_calls([a, b, results], "/w")
    attach(requests, calls)
    assert [c["request"] for c in calls] == [1, 2, 2]
    assert [(c["tool"], c["reads"], c["writes"], c["bytes"], c["failed"]) for c in calls] == [
        ("Read", ["a.py"], [], 20, False),
        ("Bash", ["a.py", "b.py [sed -n 1,9p]"], [], 15, True),
        ("Edit", [], ["a.py"], 0, False)]
    assert calls[1]["error"] == "denied"
    home = str(Path.home())
    assert scrub(f"cat /w/a {home}/AGENTS.md", "/w") == "cat ./a ~/AGENTS.md"

    # Codex: usage per response, calls counted before their record, cached
    # input inside input_tokens.
    rollout = [
        {"type": "token_usage_record", "timestamp": "2026-01-01T00:00:00Z", "payload": {
            "response_id": "r1", "usage": {"input_tokens": 100, "cached_input_tokens": 60, "output_tokens": 3}}},
        {"type": "token_usage_record", "payload": {
            "response_id": "r2", "usage": {"input_tokens": 120, "cached_input_tokens": 100, "output_tokens": 4}}},
    ]
    requests = codex_requests(rollout)
    assert [r["uncached_tokens"] for r in requests] == [40, 20]

    # A saved call belongs to the last response before it; rows outside the
    # attempt's clock are another attempt's.
    requests[1]["at_ms"] = 1767225600000 + 500
    saved = [{"at_ms": 1767225600000 + 100}, {"at_ms": 1767225600000 + 900}, {"at_ms": 1}]
    attach(requests, saved)
    assert [c["request"] for c in saved] == [1, 2, None]
    assert within(rollout, {"started_ms": 1767225600001}) == rollout[1:]

    # Shell effects: the zsh wrapper is removed, heredoc bodies are not
    # commands, ranges are part of a read, redirects and sed -i write, git
    # commands that change the tree write everything.
    assert shell_effects("/bin/zsh -lc 'cat a b | head -n 5; nl -ba c'", "/w") == (["a", "b", "c [nl -ba]"], [])
    assert shell_effects("cat > a.py <<'EOF'\ncat b.py\nEOF\npython3 -m unittest", "/w") == ([], ["a.py"])
    assert shell_effects("sed -i '' 's/a/b/' a.py; tail -20 /w/x/b.py 2>&1", "/w") == (["x/b.py [tail -20]"], ["a.py"])
    assert shell_effects("git status; git checkout -- a.py", "/w") == ([], ALL)
    assert shell_effects("FOO=1 cat '/w/a b.py' >> log", "/w") == (["a b.py"], ["log"])

    # Repeats: same attempt and later attempt, reset by a write to that path
    # or, for commands, any write.
    def call(attempt, seq, tool, target="", reads=(), writes=(), size=0):
        return {"attempt": attempt, "seq": seq, "tool": tool, "target": target, "reads": list(reads),
                "writes": writes if writes is ALL else list(writes), "bytes": size, "at_ms": seq}
    found = repeats([
        call(1, 1, "command", "cat a", ["a"], size=10),
        call(1, 2, "command", "cat a", ["a"], size=10),
        call(2, 3, "command", "cat a  ", ["a"], size=10),
        call(2, 4, "edit", writes=["a"]),
        call(2, 5, "command", "cat a", ["a"], size=10),
        call(2, 6, "Read", reads=["a"], size=7),
        call(2, 7, "edit", writes=ALL),
        call(2, 8, "Read", reads=["a"], size=7),
    ])
    assert sorted((f["kind"], f["attempt"], f["calls"], f["output_bytes"]) for f in found) == [
        ("command_again", 1, [2], 10), ("command_again_by_other_attempt", 2, [3], 10),
        ("read_again", 1, [2], 10), ("read_again", 2, [6], 7), ("read_again_by_other_attempt", 2, [3], 10)]

    # Per attempt: failures with the next call, large output, three serial
    # single-call requests, replayed reports and a failed attempt.
    attempt = {"attempt_id": 4, "outcome": "Failed", "usage": {}, "input_pieces": {"task": 10, "reports": 30},
               "calls": [{**call(4, 1, "command", "x\ny"), "failed": True, "error": "no"},
                         {**call(4, 2, "command", "z", size=LARGE_OUTPUT), "failed": False}],
               "requests": [{"input_tokens": 9, "uncached_tokens": 1}] * 4}
    for seq, request, tool, writes in [(3, 1, "Read", []), (4, 2, "command", []), (5, 3, "Grep", []),
                                       (6, 4, "Read", []), (7, 4, "Read", [])]:
        attempt["calls"].append({**call(4, seq, tool, writes=writes), "failed": False, "request": request})
    kinds = {f["kind"]: f for f in per_attempt(attempt)}
    assert kinds["failed_call"]["target"] == "x" and kinds["failed_call"]["next"] == "2 command: z"
    assert kinds["large_output"]["output_bytes"] == LARGE_OUTPUT
    assert (kinds["serial_single_calls"]["requests"], kinds["serial_single_calls"]["resent_input_tokens"]) == (3, 18)
    assert kinds["replayed_reports"]["report_bytes"] == 30 and "failed_attempt" in kinds

    # Report growth: a woken Lead attempt's first request, compared with the
    # last request of the Lead attempt it resumed. A new session is not
    # compared.
    attempts = [
        {"attempt_id": 1, "parent_attempt": None, "session": "s", "input_pieces": {},
         "requests": [{"at_ms": 10, "input_tokens": 100}, {"at_ms": 30, "input_tokens": 120}]},
        {"attempt_id": 2, "parent_attempt": 1, "session": "r", "input_pieces": {},
         "requests": [{"at_ms": 40, "input_tokens": 900}]},
        {"attempt_id": 3, "parent_attempt": None, "session": "s", "input_pieces": {"role_reports": 200},
         "requests": [{"at_ms": 50, "input_tokens": 170}]},
        {"attempt_id": 4, "parent_attempt": None, "session": "t", "input_pieces": {"role_reports": 50},
         "requests": [{"at_ms": 60, "input_tokens": 1000}]},
    ]
    assert report_growth(attempts) == [{"kind": "report_growth", "attempt": 3, "previous_attempt": 1,
                                        "report_bytes": 200, "input_growth_tokens": 50,
                                        "next_input_tokens": 170}]

    # Cache breaks: a request that read far less from the cache than the
    # previous request of the same session sent, across attempts too.
    def request(at, total, cached):
        return {"at_ms": at, "input_tokens": total, "cached_tokens": cached}
    attempts = [
        {"attempt_id": 1, "session": "s", "requests": [request(0, 20000, 0), request(1000, 21000, 19990)]},
        {"attempt_id": 2, "session": "r", "requests": [request(1500, 30000, 0)]},
        {"attempt_id": 3, "session": "s", "requests": [request(400000, 22000, 8000)]},
        {"attempt_id": 4, "session": None, "requests": [request(0, 5000, 0), request(9, 5100, 100)]},
    ]
    assert cache_breaks(attempts) == [
        {"kind": "cache_break", "attempt": 3, "request": 1, "previous": [1, 2], "gap_ms": 399000,
         "cached_tokens": 8000, "lost_tokens": 13000},
        {"kind": "cache_break", "attempt": 4, "request": 2, "previous": [4, 1], "gap_ms": 9,
         "cached_tokens": 100, "lost_tokens": 4900}]

    # Claude cache writes keep their lifetime: 5-minute and 1-hour writes
    # cost differently and expire after different idle gaps.
    timed = {"type": "assistant", "timestamp": "2026-01-01T00:00:00Z", "message": {"id": "w", "content": [],
             "usage": {"input_tokens": 2, "cache_read_input_tokens": 10, "cache_creation_input_tokens": 7,
                       "cache_creation": {"ephemeral_5m_input_tokens": 3, "ephemeral_1h_input_tokens": 4},
                       "output_tokens": 1}}}
    [written] = claude_requests([timed])
    assert (written["cache_write_5m_tokens"], written["cache_write_1h_tokens"]) == (3, 4)

    # Provider usage: Claude meters add up, Codex is one record.
    assert provider_usage({"usage": [{"input_tokens": 5, "output_tokens": 1}, {"input_tokens": 2}]}) == {
        "input_tokens": 7, "output_tokens": 1}
    assert provider_usage({"usage": {"input_tokens": 3, "cached_input_tokens": 2}}) == {
        "input_tokens": 3, "cached_input_tokens": 2}

    # Saved tools: truncated output counts saved bytes plus the truncation;
    # a nonzero exit fails a command.
    rows = [
        {"tool": {"Command": {"command": "/bin/zsh -lc 'cat a'", "output": "1234\n", "output_truncated": True,
                              "exit_code": 2}}},
        {"tool": {"Subagent": {"result": "ab", "result_truncated": False, "reported_tokens": 7}}},
        {"tool": {"FileChange": {"paths": ["/w/a"]}}},
    ]
    assert tool_sizes(rows) == {"commands": 1, "command_output_bytes": 5, "command_output_truncated": 1,
                                "subagents": 1, "subagent_result_bytes": 2, "subagent_result_truncated": 0,
                                "subagent_reported_tokens": 7, "file_changes": 1}
    saved = db_calls(rows, "/w")
    assert [(c["tool"], c["target"], c["reads"], c["writes"], c["failed"]) for c in saved] == [
        ("command", "cat a", ["a"], [], True), ("subagent", "", [], [], False), ("edit", "a", [], ["a"], False)]
    assert saved[0]["error"] == "1234"

    # Role calls and latency use saved clocks only: the lead's latest request
    # before the role started, the role's start and end. Questions are not
    # role calls; an unfinished or unmatched role stays untimed.
    timed = role_calls(
        {"calls": [
            {"role": "research", "purpose": "read_only", "attempt_id": 2, "instructions": "ab", "report": "ok"},
            {"role": "coding", "purpose": "work", "attempt_id": 3, "report": None},
            {"role": "review", "purpose": "review", "attempt_id": 5, "report": "ok"},
            {"role": "coding", "purpose": "work", "attempt_id": 6, "question_for": 3, "report": "ignored"},
        ]},
        [
            {"attempt_id": 1, "parent_attempt": None, "started_ms": 0, "ended_ms": 900},
            {"attempt_id": 2, "parent_attempt": 1, "started_ms": 103, "ended_ms": 500},
            {"attempt_id": 3, "parent_attempt": 1, "started_ms": 620, "ended_ms": None},
            {"attempt_id": 5, "parent_attempt": 4, "started_ms": 700, "ended_ms": 750},
        ],
        [(1, 50), (1, 100), (1, 600), (9, 650)],
    )
    assert [c["report_bytes"] for c in timed] == [2, 0, 2] and timed[1]["reported"] is False
    assert (timed[0]["spin_up_ms"], timed[0]["run_ms"], timed[0]["wait_ms"]) == (3, 397, 400)
    assert (timed[1]["spin_up_ms"], timed[1]["run_ms"], timed[1]["wait_ms"]) == (20, None, None)
    assert (timed[2]["spin_up_ms"], timed[2]["run_ms"], timed[2]["wait_ms"]) == (None, 50, None)
    assert latency(timed) == {"timed_calls": 1, "untimed_calls": 2, "spin_up_ms_total": 3, "spin_up_ms_max": 3,
                              "run_ms_total": 397, "wait_ms_total": 400, "wait_ms_max": 400}
    leads = [
        {"parent_attempt": None, "input_pieces": piece_sizes([{"pieces": {"task": 5, "reports": 9}}, {"pieces": {"reports": 1}}]),
         "tools": {"command_output_bytes": 3, "command_output_truncated": 1}},
        {"parent_attempt": 1, "input_pieces": {"reports": 100}, "tools": {"command_output_bytes": 100}},
    ]
    sources = lead_sources(leads, timed)
    assert sources["lead_attempts"] == 1 and sources["app_pieces"] == {"task": 5, "reports": 10}
    assert sources["replayed_report_bytes"] == 10 and sources["delivered_report_bytes"] == 4
    assert sources["command_output_bytes"] == 3 and sources["command_output_truncated"] == 1
    print("task record checks passed")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description="Find wasted work in a saved Bremen task.")
    parser.add_argument("database", nargs="?")
    parser.add_argument("task_id", nargs="?", type=int)
    parser.add_argument("--claude-config", action="append", default=[])
    parser.add_argument("--compare", nargs="+", metavar="DATABASE:TASK_ID")
    parser.add_argument("--self-test", action="store_true")
    args = parser.parse_args()
    configs = args.claude_config + [p for p in (os.environ.get("CLAUDE_CONFIG_DIR"),
                                                os.path.expanduser("~/.claude")) if p]
    if args.self_test:
        self_test()
    elif args.compare:
        print(json.dumps(compare(args.compare, configs), ensure_ascii=False, indent=1))
    elif args.database is None or args.task_id is None:
        parser.error("DATABASE and TASK_ID are required")
    else:
        print(json.dumps(analyze(args.database, args.task_id, configs), ensure_ascii=False, indent=1))
