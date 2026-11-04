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
import argparse
import json
import sqlite3
from pathlib import Path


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
            state = db.execute("SELECT data FROM provider_states WHERE attempt_id=?", (attempt_id,)).fetchone()
            state = json.loads(state[0]) if state else {}
            usage = state.get("usage") or []
            if isinstance(usage, dict):
                usage = [usage]
            attempts.append({
                "attempt_id": attempt_id,
                "lead": attempt.get("parent_attempt") is None,
                "model": attempt["assignment"]["model"]["model"],
                "app_inputs": inputs,
                "usage": [{k: u.get(k) for k in (
                    "input_tokens", "output_tokens", "cached_input_tokens",
                    "cache_creation_input_tokens", "context_tokens"
                )} for u in usage],
            })
    result = {"task_id": task_id, "attempts": attempts}
    if session:
        with open(session) as source:
            result.update(requests(json.loads(line) for line in source if line.strip()))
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
