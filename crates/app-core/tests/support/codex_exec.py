"""Run one shell command through the installed Codex CLI's own command tool,
driven by a scripted local Responses API, without a subscription or model.

stdin: {"program", "args", "env", "cwd", "command"}; `args` go before the
prompt of `codex exec`. stdout: {"output"}, the tool output the CLI returned.
"""
import http.server, json, os, socketserver, subprocess, sys, threading, uuid

job = json.load(sys.stdin)
state = {"called": False, "output": None}


class Api(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers.get("content-length", 0))) or b"{}")
        for item in body.get("input", []):
            if item.get("type") == "function_call_output":
                state["output"] = item.get("output")
        if state["called"]:
            item = {"type": "message", "id": "msg_1", "role": "assistant", "content": [{"type": "output_text", "text": "done"}]}
        else:
            state["called"] = True
            tools = {t.get("name") for t in body.get("tools", [])}
            name, arguments = ("exec_command", {"cmd": job["command"]}) if "exec_command" in tools else ("shell_command", {"command": job["command"]})
            item = {"type": "function_call", "id": "fc_1", "call_id": "call_1", "name": name, "arguments": json.dumps(arguments)}
        rid = "resp_" + uuid.uuid4().hex
        events = [
            {"type": "response.created", "response": {"id": rid}},
            {"type": "response.output_item.done", "output_index": 0, "item": item},
            {"type": "response.completed", "response": {"id": rid, "usage": {"input_tokens": 1, "output_tokens": 1, "total_tokens": 2}}},
        ]
        data = "".join(f"event: {e['type']}\ndata: {json.dumps(e)}\n\n" for e in events).encode()
        self.send_response(200)
        self.send_header("content-type", "text/event-stream")
        self.end_headers()
        self.wfile.write(data)


class Server(socketserver.ThreadingMixIn, http.server.HTTPServer):
    daemon_threads = True


server = Server(("127.0.0.1", 0), Api)
threading.Thread(target=server.serve_forever, daemon=True).start()
env = dict(os.environ)
env.update(job["env"])
env["OPENAI_API_KEY"] = "sk-fixture"
provider = 'model_providers.fixture={name="fixture", base_url="http://127.0.0.1:%d/v1", wire_api="responses", env_key="OPENAI_API_KEY"}' % server.server_address[1]
args = [job["program"], "exec", "--skip-git-repo-check", "-C", job["cwd"], "-s", "workspace-write",
        "-c", 'model_provider="fixture"', "-c", provider, "-c", 'model="fixture"'] + job["args"] + ["run the command"]
subprocess.run(args, env=env, stdin=subprocess.DEVNULL, capture_output=True, timeout=120, check=True)
json.dump({"output": state["output"]}, sys.stdout)
