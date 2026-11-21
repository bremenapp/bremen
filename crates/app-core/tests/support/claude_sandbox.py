"""Run the installed Claude CLI as The app launches it, against a scripted local
Messages API, so its real sandbox and permission handling execute tool calls
without a subscription or model.

stdin: {"program", "args", "env", "remove", "cwd", "config", "calls": [tool_use input...], "session"?: {"id", "resume"}}
stdout: {"dialog", "rules", "permissions", "results", "init_tools", "api_tools", "sandbox_notices"}; only Write requests
for paths in "approve" receive an approval. Every other request is denied. A "session" is saved, and resumed when
"resume" is set; "sandbox_notices" counts the sandbox notices in the last request's messages.
"""
import http.server, json, os, signal, socketserver, subprocess, sys, tempfile, threading, uuid

job = json.load(sys.stdin)
calls = list(job["calls"])
expected_results = {call["id"] for call in calls}
lock = threading.Lock()
results = {}
init_tools = []
api_tools = set()
last_messages = []


def events(blocks, stop):
    yield "message_start", {"type": "message_start", "message": {"id": "msg_" + uuid.uuid4().hex, "type": "message", "role": "assistant", "model": "fixture", "content": [], "stop_reason": None, "stop_sequence": None, "usage": {"input_tokens": 1, "output_tokens": 1}}}
    for i, b in enumerate(blocks):
        if b["type"] == "text":
            yield "content_block_start", {"type": "content_block_start", "index": i, "content_block": {"type": "text", "text": ""}}
            yield "content_block_delta", {"type": "content_block_delta", "index": i, "delta": {"type": "text_delta", "text": b["text"]}}
        else:
            yield "content_block_start", {"type": "content_block_start", "index": i, "content_block": {"type": "tool_use", "id": b["id"], "name": b["name"], "input": {}}}
            yield "content_block_delta", {"type": "content_block_delta", "index": i, "delta": {"type": "input_json_delta", "partial_json": json.dumps(b["input"])}}
        yield "content_block_stop", {"type": "content_block_stop", "index": i}
    yield "message_delta", {"type": "message_delta", "delta": {"stop_reason": stop, "stop_sequence": None}, "usage": {"output_tokens": 1}}
    yield "message_stop", {"type": "message_stop"}


class Api(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers.get("content-length", 0))) or b"{}")
        with lock:
            for message in body.get("messages", [])[-1:]:
                for c in message.get("content") if isinstance(message.get("content"), list) else []:
                    if c.get("type") == "tool_result":
                        content = c["content"] if isinstance(c["content"], str) else " ".join(x.get("text", "") for x in c["content"])
                        results[c["tool_use_id"]] = {"error": bool(c.get("is_error")), "content": content}
            # The Task Lead has no Bash; every main request offers Read.
            main = any(t.get("name") == "Read" for t in body.get("tools") or [])
            if main:
                api_tools.update(t["name"] for t in body["tools"] if "name" in t)
                last_messages[:] = body.get("messages", [])
            if main and calls:
                call = calls.pop(0)
                blocks, stop = [{"type": "tool_use", "id": call["id"], "name": call["name"], "input": call["input"]}], "tool_use"
            else:
                blocks, stop = [{"type": "text", "text": "done"}], "end_turn"
        if "count_tokens" in self.path:
            data, kind = json.dumps({"input_tokens": 1}).encode(), "application/json"
        elif body.get("stream"):
            data, kind = "".join(f"event: {e}\ndata: {json.dumps(d)}\n\n" for e, d in events(blocks, stop)).encode(), "text/event-stream"
        else:
            content = [{"type": "text", "text": b["text"]} if b["type"] == "text" else {k: b[k] for k in ("type", "id", "name", "input")} for b in blocks]
            data, kind = json.dumps({"id": "msg", "type": "message", "role": "assistant", "model": "fixture", "content": content, "stop_reason": stop, "usage": {"input_tokens": 1, "output_tokens": 1}}).encode(), "application/json"
        self.send_response(200)
        self.send_header("content-type", kind)
        self.end_headers()
        self.wfile.write(data)


class Server(socketserver.ThreadingMixIn, http.server.HTTPServer):
    daemon_threads = True


server = Server(("127.0.0.1", 0), Api)
threading.Thread(target=server.serve_forever, daemon=True).start()
env = {k: v for k, v in os.environ.items() if k not in job["remove"]}
env.update(job["env"])
env.update({"ANTHROPIC_API_KEY": "sk-ant-fixture", "ANTHROPIC_BASE_URL": f"http://127.0.0.1:{server.server_address[1]}", "CLAUDE_CONFIG_DIR": job["config"], "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1"})
args = job["args"]
if job.get("session"):
    args = [a for a in args if a != "--no-session-persistence"]
    args += ["--resume" if job["session"]["resume"] else "--session-id", job["session"]["id"]]
stderr = tempfile.TemporaryFile(mode="w+t")
cli = subprocess.Popen([job["program"]] + args, cwd=job["cwd"], env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=stderr, text=True, start_new_session=True)
replies, permissions, finished = {}, [], threading.Event()


def send(value):
    cli.stdin.write(json.dumps(value) + "\n")
    cli.stdin.flush()


def read():
    for line in cli.stdout:
        try:
            m = json.loads(line)
        except ValueError:
            continue
        if m.get("type") == "control_response":
            r = m["response"]
            if r.get("request_id") in replies:
                replies[r["request_id"]][1] = r
                replies[r["request_id"]][0].set()
        elif m.get("type") == "control_request":
            request = m["request"]
            answer = {}
            if request.get("subtype") == "can_use_tool":
                allowed = (request.get("tool_name") == "Write" and
                    request.get("input", {}).get("file_path") in job.get("approve", []))
                permissions.append({"tool": request.get("tool_name"), "input": request.get("input"), "allowed": allowed})
                answer = ({"behavior": "allow", "updatedInput": request["input"]} if allowed
                    else {"behavior": "deny", "message": "Denied by fixture"})
            send({"type": "control_response", "response": {"subtype": "success", "request_id": m["request_id"], "response": answer}})
        elif m.get("type") == "result":
            finished.set()
        elif m.get("type") == "system" and m.get("subtype") == "init":
            init_tools.extend(m["tools"])
    finished.set()


def control(subtype):
    rid = uuid.uuid4().hex
    replies[rid] = [threading.Event(), None]
    send({"type": "control_request", "request_id": rid, "request": {"subtype": subtype}})
    assert replies[rid][0].wait(30), f"No response to {subtype}"
    assert replies[rid][1] is not None, f"Missing response to {subtype}"
    return replies[rid][1]


try:
    threading.Thread(target=read, daemon=True).start()
    control("initialize")
    dialog = control("get_sandbox_dialog")
    rules = control("list_permission_rules")
    send({"type": "user", "message": {"role": "user", "content": "run the fixture calls"}})
    assert finished.wait(120), 'The offline Claude turn did not finish'
    assert not calls and set(results) == expected_results, {"unsubmitted": calls, "results": results}
    json.dump({"dialog": (dialog or {}).get("response"), "rules": (rules or {}).get("response"), "permissions": permissions, "results": results, "init_tools": init_tools, "api_tools": sorted(api_tools), "sandbox_notices": sum(json.dumps(m).count("## Bash command sandbox") for m in last_messages)}, sys.stdout)
except BaseException:
    stderr.seek(0)
    sys.stderr.write(stderr.read())
    raise
finally:
    cli.stdin.close()
    try:
        cli.wait(15)
    except subprocess.TimeoutExpired:
        os.killpg(cli.pid, signal.SIGKILL)
        cli.wait()
    cli.stdout.close()
    stderr.close()
    server.shutdown()
