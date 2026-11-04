#!/usr/bin/env python3
# Usage: scripts/analyze-claude-context.py DATABASE TASK_ID [--session JSONL]
#        scripts/analyze-claude-context.py --self-test
#
# Read a saved app database and optional official Claude session without running
# a CLI, model or token-count request. Output usage and input-size metadata,
# never prompt text, account details or tool arguments. Input totals sum
# model requests; the context size of one request is a separate measurement.
# Claude can journal thinking, tools and text as separate rows with the same
# message.id and usage. Count that message once, not once per content block.
#
# Attribution answers where an attempt's input bytes come from, so a saving can
# be aimed before it is claimed: app-built pieces (task, messages, replayed role
# reports), the attempt's own command output and subagent results, and the role
# reports the lead received. Claude's Read/Grep/Glob results are not in the
# database; pass the task's official session with --session to size them by
# tool name. Recorded output may be truncated, so those bytes are lower bounds.
import argparse
import json
import sqlite3
from collections import Counter
from pathlib import Path


def size(text):
    return len(text.encode("utf-8")) if isinstance(text, str) else 0


def requests(rows):
    messages = {}
    for row in rows:
        message = row.get("message", {})
        if row.get("type") != "assistant" or not isinstance(message, dict):
            continue
        if not message.get("id"):
            continue
        messages[message["id"]] = None
        usage = message.get("usage")
        if not isinstance(usage, dict):
            continue
        keys = ("input_tokens", "cache_read_input_tokens", "cache_creation_input_tokens")
        counts = [usage.get(k) for k in keys]
        if not all(type(n) is int and n >= 0 for n in counts):
            continue
        messages[message["id"]] = {
            "model": message.get("model"),
            "input_tokens": sum(counts),
            "uncached_tokens": counts[0],
            "cache_read_tokens": counts[1],
            "cache_creation_tokens": counts[2],
        }
    return {
        "claude_requests": [m for m in messages.values() if m is not None],
        "claude_missing_usage_messages": sum(m is None for m in messages.values()),
    }


def tool_results(rows):
    # Size each tool_result by the tool_use it answers. Content is a string or
    # a list of blocks; only text blocks are counted, image blocks are tallied.
    names = {}
    by_tool = {}
    for row in rows:
        message = row.get("message", {})
        content = message.get("content") if isinstance(message, dict) else None
        if not isinstance(content, list):
            continue
        for block in content:
            if not isinstance(block, dict):
                continue
            if block.get("type") == "tool_use" and isinstance(block.get("id"), str):
                names[block["id"]] = block.get("name") or "unknown"
            if block.get("type") != "tool_result":
                continue
            name = names.get(block.get("tool_use_id"), "unknown")
            entry = by_tool.setdefault(name, {"calls": 0, "result_bytes": 0, "errors": 0, "images": 0})
            entry["calls"] += 1
            entry["errors"] += bool(block.get("is_error"))
            result = block.get("content")
            if isinstance(result, list):
                for part in result:
                    if isinstance(part, dict) and part.get("type") == "text":
                        entry["result_bytes"] += size(part.get("text"))
                    elif isinstance(part, dict) and part.get("type") == "image":
                        entry["images"] += 1
            else:
                entry["result_bytes"] += size(result)
    return {
        "claude_tool_results": dict(sorted(by_tool.items())),
        "claude_tool_result_bytes": sum(e["result_bytes"] for e in by_tool.values()),
    }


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


def role_calls(flow):
    calls = []
    for call in (flow or {}).get("calls") or []:
        if call.get("question_for") is not None:
            continue
        calls.append({
            "role": call.get("role"),
            "purpose": call.get("purpose"),
            "attempt_id": call.get("attempt_id"),
            "instructions_bytes": size(call.get("instructions")),
            "report_bytes": size(call.get("report")),
            "reported": isinstance(call.get("report"), str),
        })
    return calls


def lead_sources(attempts, calls):
    # Bytes that reach lead input, by channel. Delivered reports arrive once as
    # a tool result; replayed reports re-enter every new lead session's prompt.
    leads = [a for a in attempts if a["lead"]]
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


def analyze(database, task_id, session):
    uri = Path(database).resolve().as_uri() + "?mode=ro"
    with sqlite3.connect(uri, uri=True) as db:
        db.execute("PRAGMA query_only=ON")
        attempts = []
        for attempt_id, raw in db.execute(
            "SELECT id,data FROM attempts WHERE task_id=? ORDER BY id", (task_id,)
        ):
            attempt = json.loads(raw)
            inputs = [json.loads(data) for (data,) in db.execute(
                "SELECT data FROM prompt_inputs WHERE attempt_id=? ORDER BY turn", (attempt_id,)
            )]
            tools = [json.loads(data) for (data,) in db.execute(
                "SELECT data FROM agent_tools WHERE attempt_id=? ORDER BY id", (attempt_id,)
            )]
            state = db.execute("SELECT data FROM provider_states WHERE attempt_id=?", (attempt_id,)).fetchone()
            state = json.loads(state[0]) if state else {}
            usage = state.get("usage") or []
            if isinstance(usage, dict):
                usage = [usage]
            attempts.append({
                "attempt_id": attempt_id,
                "lead": attempt.get("parent_attempt") is None,
                "role": attempt["assignment"].get("role"),
                "model": attempt["assignment"]["model"]["model"],
                "app_inputs": inputs,
                "input_pieces": piece_sizes(inputs),
                "tools": tool_sizes(tools),
                "usage": [{k: u.get(k) for k in (
                    "input_tokens", "output_tokens", "cached_input_tokens",
                    "cache_creation_input_tokens", "context_tokens"
                )} for u in usage],
            })
        flow = db.execute("SELECT data FROM orchestrations WHERE task_id=?", (task_id,)).fetchone()
        calls = role_calls(json.loads(flow[0]) if flow else None)
    result = {
        "task_id": task_id,
        "attempts": attempts,
        "role_calls": calls,
        "lead_sources": lead_sources(attempts, calls),
    }
    if session:
        with open(session) as source:
            rows = [json.loads(line) for line in source if line.strip()]
        result.update(requests(rows))
        result.update(tool_results(rows))
        result["claude_total_input_tokens"] = sum(r["input_tokens"] for r in result["claude_requests"])
    return result


def self_test():
    # Split content blocks share one API usage record. Distinct requests add up.
    a = {"type": "assistant", "message": {"id": "one", "usage": {
        "input_tokens": 2, "cache_read_input_tokens": 0, "cache_creation_input_tokens": 45837
    }}}
    b = {"type": "assistant", "message": {"id": "two", "usage": {
        "input_tokens": 2, "cache_read_input_tokens": 45837, "cache_creation_input_tokens": 3376
    }}}
    assert [r["input_tokens"] for r in requests([a, a, b, b])["claude_requests"]] == [45839, 49215]
    assert requests([{"type": "user", "message": a["message"]}])["claude_requests"] == []
    assert requests([{"type": "assistant", "message": {"id": "missing"}}])["claude_missing_usage_messages"] == 1

    # Tool results are sized by the tool they answer; strings and text blocks
    # count bytes, images are tallied, unmatched results stay visible.
    use = {"type": "assistant", "message": {"content": [
        {"type": "tool_use", "id": "r1", "name": "Read"},
        {"type": "tool_use", "id": "b1", "name": "Bash"},
    ]}}
    results = {"type": "user", "message": {"content": [
        {"type": "tool_result", "tool_use_id": "r1", "content": "é" * 10},
        {"type": "tool_result", "tool_use_id": "b1", "is_error": True, "content": [
            {"type": "text", "text": "abc"}, {"type": "image", "source": {}}]},
        {"type": "tool_result", "tool_use_id": "zz", "content": "x"},
    ]}}
    sized = tool_results([use, results])
    assert sized["claude_tool_results"]["Read"] == {"calls": 1, "result_bytes": 20, "errors": 0, "images": 0}
    assert sized["claude_tool_results"]["Bash"] == {"calls": 1, "result_bytes": 3, "errors": 1, "images": 1}
    assert sized["claude_tool_results"]["unknown"]["calls"] == 1
    assert sized["claude_tool_result_bytes"] == 24

    # Saved tools: truncated output counts saved bytes plus the truncation.
    tools = tool_sizes([
        {"tool": {"Command": {"output": "1234", "output_truncated": True}}},
        {"tool": {"Command": {"output": None, "output_truncated": False}}},
        {"tool": {"Subagent": {"result": "ab", "result_truncated": False, "reported_tokens": 7}}},
        {"tool": {"FileChange": {"paths": ["a"]}}},
    ])
    assert tools == {"commands": 2, "command_output_bytes": 4, "command_output_truncated": 1,
                     "subagents": 1, "subagent_result_bytes": 2, "subagent_result_truncated": 0,
                     "subagent_reported_tokens": 7, "file_changes": 1}

    # Lead sources: replayed reports come from app pieces, delivered reports
    # from role calls; questions are not role calls.
    calls = role_calls({"calls": [
        {"role": "research", "purpose": "read_only", "attempt_id": 2, "instructions": "ab", "report": "abcd"},
        {"role": "coding", "purpose": "work", "attempt_id": 3, "instructions": "a", "report": None},
        {"role": "coding", "purpose": "work", "attempt_id": 4, "question_for": 3, "report": "ignored"},
    ]})
    assert [c["report_bytes"] for c in calls] == [4, 0] and calls[1]["reported"] is False
    attempts = [
        {"lead": True, "input_pieces": piece_sizes([{"pieces": {"task": 5, "reports": 9}}, {"pieces": {"reports": 1}}]),
         "tools": {"command_output_bytes": 3, "command_output_truncated": 1}},
        {"lead": False, "input_pieces": {"reports": 100}, "tools": {"command_output_bytes": 100}},
    ]
    sources = lead_sources(attempts, calls)
    assert sources["lead_attempts"] == 1 and sources["app_pieces"] == {"task": 5, "reports": 10}
    assert sources["replayed_report_bytes"] == 10 and sources["delivered_report_bytes"] == 4
    assert sources["command_output_bytes"] == 3 and sources["command_output_truncated"] == 1
    print("context report checks passed")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("database", nargs="?")
    parser.add_argument("task_id", nargs="?", type=int)
    parser.add_argument("--session")
    parser.add_argument("--self-test", action="store_true")
    args = parser.parse_args()
    if args.self_test:
        self_test()
    elif args.database is None or args.task_id is None:
        parser.error("DATABASE and TASK_ID are required")
    else:
        print(json.dumps(analyze(args.database, args.task_id, args.session), ensure_ascii=False, indent=2))
