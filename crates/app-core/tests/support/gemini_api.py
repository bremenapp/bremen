"""Run the installed Antigravity CLI against a scripted local Gemini API, so its
real run_command executes inside the app's sandbox without a subscription.

stdin: {"program", "args", "env", "cwd", "command"}
stdout: {"output": the run_command result text, "requests": [paths], "hosts": [real hosts]}
The CLI is stopped once the command's result reaches the API.
The model asks run_command once with `command`, then answers "done". The
profile must select `modelProvider: gemini`; the caller's sandbox should deny
non-localhost network so a misconfigured profile cannot reach a real account.
"""
import http.server, json, os, socketserver, subprocess, sys, threading

job = json.load(sys.stdin)
lock = threading.Lock()
log = {"output": None, "requests": []}
reported = threading.Event()
main_calls = [0]


class Api(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_GET(self):
        self.send_response(200)
        self.send_header("content-type", "application/json")
        self.end_headers()
        self.wfile.write(b"{}")

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers.get("content-length", 0))) or b"{}")
        with lock:
            log["requests"].append(self.path.split("?")[0])
            for content in (body.get("contents") or [])[-1:]:
                for part in content.get("parts", []):
                    if "functionResponse" in part:
                        log["output"] = part["functionResponse"].get("response", {}).get("output")
                        reported.set()
            # Auxiliary models (titles, summaries) get text; the main model
            # asks for the command once.
            main = ":streamGenerateContent" in self.path and "flash-lite" not in self.path
            main_calls[0] += main
            if main and main_calls[0] == 1:
                part = {"functionCall": {"name": "run_command", "args": {
                    "CommandLine": job["command"], "toolSummary": "fixture", "WaitMsBeforeAsync": 5000}}}
            else:
                part = {"text": "done"}
        reply = {"candidates": [{"content": {"role": "model", "parts": [part]}, "finishReason": "STOP", "index": 0}],
                 "usageMetadata": {"promptTokenCount": 1, "candidatesTokenCount": 1, "totalTokenCount": 2}}
        if "GenerateContent" in self.path:
            data, kind = f"data: {json.dumps(reply)}\n\n".encode(), "text/event-stream"
        else:
            data, kind = b"{}", "application/json"
        self.send_response(200)
        self.send_header("content-type", kind)
        self.end_headers()
        self.wfile.write(data)


class Server(socketserver.ThreadingMixIn, http.server.HTTPServer):
    daemon_threads = True


server = Server(("127.0.0.1", 0), Api)
threading.Thread(target=server.serve_forever, daemon=True).start()
env = {k: v for k, v in os.environ.items() if not k.startswith(("GOOGLE_", "GEMINI_", "AGY_", "ANTIGRAVITY_"))}
env.update(job["env"])
env.update({"GEMINI_API_KEY": "fixture-key", "GOOGLE_GEMINI_BASE_URL": f"http://127.0.0.1:{server.server_address[1]}",
            "AGY_CLI_DISABLE_AUTO_UPDATE": "true"})
cli = subprocess.Popen([job["program"]] + job["args"], cwd=job["cwd"], env=env, stdin=subprocess.PIPE,
                       stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
stderr = []
drain = threading.Thread(target=lambda: stderr.extend(cli.stderr), daemon=True)
drain.start()


def read():
    for line in cli.stdout:
        try:
            if json.loads(line).get("event") == "result":
                reported.set()
        except ValueError:
            pass


cli.stdin.write(json.dumps({"event": "user", "message": {"content": "run the fixture command"}}) + "\n")
cli.stdin.flush()
threading.Thread(target=read, daemon=True).start()
# The command's result is all the fixture needs; the CLI may keep the turn open.
reported.wait(60)
cli.stdin.close()
try:
    cli.wait(3)
except subprocess.TimeoutExpired:
    cli.kill()
    cli.wait()
drain.join(5)
log["hosts"] = sorted({l.split("URL: ")[1].split("?")[0].split(" ")[0] for l in stderr if "URL: https://" in l})
json.dump(log, sys.stdout)
