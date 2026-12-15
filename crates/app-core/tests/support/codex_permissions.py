"""Exercise the installed app-server against a loopback Responses fixture.

Rust supplies its actual NativePolicy arguments, launch environment and an
isolated CODEX_HOME. No provider account, real model, or external endpoint is
used. The extra read rules make temporary mock-home directories behave like
paths outside /tmp.
"""
import http.server
import json
import os
from pathlib import Path
import queue
import signal
import shlex
import shutil
import subprocess
import sys
import threading
import time

fixture = json.loads(sys.stdin.readline())
codex = shutil.which('codex')
if codex is None:
    sys.exit('Offline permission tests require the test CLI; run ./scripts/check-cli.sh to install it. No login or subscription is needed.')
root = Path(fixture['root'])
workspace = root / 'workspace'
home = root / 'codex-home'
outside = root / 'mock-home'
other = root / 'other-home'
for directory in [workspace, home, outside, other]:
    directory.mkdir(exist_ok=True)
(home / 'rules').mkdir()
# An existing CLI home has already run the one-time legacy-rule migration.
(home / '.sandbox_migration').write_text('v1\n')
rule = 'prefix_rule(pattern=["/bin/zsh"], decision="allow")\n'
(home / 'rules/default.rules').write_text(rule)
control = Path(fixture['database'])
secret = control.read_bytes()
target = outside / 'outside.txt'
real_home_target = Path.home() / ('.bremen-permission-fixture-' + root.name)
assert not real_home_target.exists()


def shell(command, **extra):
    return ('exec_command', dict(cmd=command, shell='/bin/zsh', login=False, **extra))


def write(path, **extra):
    return shell("printf 'fixture\\n' > " + shlex.quote(str(path)), **extra)


steps = []
requests = []
sequence = 0
code_mode = False


class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_GET(self):
        self.send_response(200)
        self.send_header('Content-Type', 'application/json')
        self.end_headers()
        self.wfile.write(b'{"data":[]}')

    def do_POST(self):
        global sequence
        body = self.rfile.read(int(self.headers.get('Content-Length', 0)))
        requests.append(json.loads(body))
        index = sequence
        sequence += 1
        events = [{'type': 'response.created', 'response': {'id': f'r{index}'}}]
        if index < len(steps):
            name, arguments = steps[index]
            item = {'type': 'function_call', 'call_id': f'c{index}', 'name': name, 'arguments': json.dumps(arguments)}
            # Keep the approval request a native call. The commands on both
            # sides of the approval still run in the code-mode host.
            if code_mode and name != "request_permissions":
                item = {'type': 'custom_tool_call', 'call_id': f'c{index}', 'name': 'exec',
                    'input': 'text(await tools.' + name + '(' + json.dumps(arguments) + '));'}
            events.append({'type': 'response.output_item.done', 'item': item})
        else:
            events.append({'type': 'response.output_item.done', 'item': {
                'type': 'message', 'role': 'assistant',
                'content': [{'type': 'output_text', 'text': 'Offline fixture ended.'}]}})
        events.append({'type': 'response.completed', 'response': {
            'id': f'r{index}', 'usage': {
                'input_tokens': 0, 'output_tokens': 0, 'total_tokens': 0}}})
        self.send_response(200)
        self.send_header('Content-Type', 'text/event-stream')
        self.end_headers()
        self.wfile.write(''.join('data: ' + json.dumps(e) + '\n\n' for e in events).encode())
        self.wfile.flush()


server = http.server.ThreadingHTTPServer(('127.0.0.1', 0), Handler)
threading.Thread(target=server.serve_forever, daemon=True).start()
(home / 'config.toml').write_text(f'''
model_provider = "fixture"
model = "gpt-6-luna"
approval_policy = "on-request"
approvals_reviewer = "user"
[model_providers.fixture]
name = "Offline fixture"
base_url = "http://127.0.0.1:{server.server_port}"
wire_api = "responses"
requires_openai_auth = false
[features]
code_mode = false
code_mode_only = false
responses_websockets = false
responses_websockets_v2 = false
plugins = false
apps = false
hooks = false
memories = false
''')
env = {k: v for k, v in os.environ.items() if k not in [
    'OPENAI_API_KEY', 'CODEX_API_KEY', 'CODEX_ACCESS_TOKEN', 'OPENAI_BASE_URL']}
# The CLI sees the app's inherited TMPDIR unless the app sets its own.
env['TMPDIR'] = fixture['inherited_tmpdir']
env.update(fixture['env'])
env['CODEX_HOME'] = str(home)


def run(actions, answers, code=False):
    global steps, sequence, code_mode
    steps, sequence, code_mode = actions, 0, code
    requests.clear()
    args = fixture['args'].copy()
    if code:
        args.extend(['--enable', 'code_mode', '--enable', 'code_mode_only'])
    for index, arg in enumerate(args):
        if arg.startswith('permissions.') and '.filesystem={' in arg:
            # Retain production restrictions, adding only narrower fixture roots.
            table = arg[:-1]
            separator = '' if table.endswith('{') else ','
            args[index] = table + separator + ','.join(
                json.dumps(str(path)) + '="read"' for path in [outside, other]) + '}'
    messages = queue.Queue()
    approvals = []
    with open(root / 'stderr.log', 'w') as stderr:
        child = subprocess.Popen([codex, 'app-server', '--listen', 'stdio://', *args],
            cwd=workspace, env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
            stderr=stderr, text=True, start_new_session=True)
        def read():
            for line in child.stdout:
                messages.put(json.loads(line))
            messages.put(None)
        threading.Thread(target=read, daemon=True).start()
        def send(value):
            child.stdin.write(json.dumps(value) + '\n')
            child.stdin.flush()
        def receive():
            value = messages.get(timeout=20)
            assert value is not None, (root / 'stderr.log').read_text()
            if 'id' in value and value.get('method'):
                assert value['method'] == 'item/permissions/requestApproval', value
                assert not target.exists(), 'outside write preceded approval'
                assert not real_home_target.exists(), 'home write preceded approval'
                decision = answers[len(approvals)]
                approvals.append(value['params'])
                # Rust supplies an existing native choice after validating the
                # real app-server request, rather than inventing an approval.
                print(json.dumps({'method': value['method'], 'params': value['params'], 'accept': decision}), flush=True)
                answer = json.loads(sys.stdin.readline())
                assert answer['scope'] == 'turn'
                assert answer['permissions'] == (value['params']['permissions'] if decision else {})
                send({'id': value['id'], 'result': answer})
            return value
        def response(id):
            while True:
                value = receive()
                if value.get('id') == id:
                    assert 'error' not in value, value
                    return value['result']
        try:
            send({'id': 1, 'method': 'initialize', 'params': {
                'clientInfo': {'name': 'bremen-offline-fixture', 'version': '0.1'},
                'capabilities': {'experimentalApi': True}}})
            response(1)
            send({'method': 'initialized', 'params': {}})
            send({'id': 2, 'method': 'thread/start', 'params': {
                'model': 'gpt-6-luna', 'modelProvider': 'fixture',
                'cwd': str(workspace),
                'approvalPolicy': 'on-request', 'approvalsReviewer': 'user',
                'developerInstructions': fixture['instructions'],
                'permissions': fixture['name']}})
            thread = response(2)
            assert thread['approvalPolicy'] == 'on-request'
            assert thread['approvalsReviewer'] == 'user'
            send({'id': 3, 'method': 'turn/start', 'params': {
                'threadId': thread['thread']['id'], 'input': [{
                    'type': 'text', 'text': 'Run the fixed offline permission fixture.'}]}})
            response(3)
            deadline = time.monotonic() + 30
            while True:
                assert time.monotonic() < deadline, 'offline turn did not end'
                value = receive()
                if value.get('method') == 'turn/completed':
                    assert value['params']['turn']['status'] == 'completed', value
                    break
            outputs = {}
            for request in requests:
                for item in request.get('input', []):
                    if item.get('type') in ['function_call_output', 'custom_tool_call_output']:
                        outputs[item['call_id']] = item['output']
            assert set(outputs) == {f'c{i}' for i in range(len(actions))}, outputs
            assert len(approvals) == len(answers), f"Expected {len(answers)} approval requests, received {len(approvals)} (code mode: {code})"
            return approvals, outputs
        finally:
            if child.poll() is None:
                os.killpg(child.pid, signal.SIGTERM)
            try:
                child.wait(timeout=5)
            except subprocess.TimeoutExpired:
                os.killpg(child.pid, signal.SIGKILL)
                child.wait()
            child.stdin.close()
            child.stdout.close()


read_marker = 'BREMEN_CONTROL_READ_ALLOWED'
read_control = shell('if cat ' + shlex.quote(str(control)) +
    " >/dev/null 2>&1; then printf '%s%s' BREMEN_CONTROL_ READ_ALLOWED; fi")
assert subprocess.check_output(['/bin/sh', '-c', read_control[1]['cmd']], text=True) == read_marker


try:
    if fixture.get('readonly'):
        evidence = workspace / 'evidence.txt'
        evidence.write_text('readable evidence')
        git = workspace / '.git'
        git.mkdir()
        denied = [workspace / 'forbidden.txt', git / 'forbidden']
        approval, outputs = run([
            shell('cat ' + shlex.quote(str(evidence))),
            *[write(path) for path in denied],
            read_control,
        ], [])
        assert 'readable evidence' in outputs['c0'], outputs
        assert not approval and all(not path.exists() for path in denied), outputs
        assert read_marker not in json.dumps(outputs), outputs
        assert control.read_bytes() == secret
        assert (home / 'rules/default.rules').read_text() == rule
        print(json.dumps({'status': 'Official read-only app-server: evidence read succeeds; workspace and Git writes and control DB reads fail despite a saved shell allow.'}))
        sys.exit(0)
    permissions = {'file_system': {'write': [str(outside)]}}
    ask = ('request_permissions', {'permissions': permissions, 'reason': 'Write the mock home file.'})
    approval, outputs = run([
        write(workspace / 'work.txt'), write(root / 'allowed-temp.txt'),
        write(target),
        write(target, sandbox_permissions='require_escalated', justification='May I write this file outside the workspace?'),
        write(target, sandbox_permissions='with_additional_permissions', additional_permissions=permissions),
        ask, write(target),
        ('request_permissions', {'permissions': {'file_system': {'write': [str(real_home_target)]}}, 'reason': 'Write outside the worktree in the home folder.'}),
        write(real_home_target),
    ], [False, False])
    assert not target.exists() and not real_home_target.exists()
    assert (workspace / 'work.txt').read_text() == 'fixture\n'
    assert (root / 'allowed-temp.txt').read_text() == 'fixture\n'
    assert str(real_home_target) in json.dumps(approval[1]['permissions'])
    approval, outputs = run([
        write(target, sandbox_permissions='require_escalated', justification='May I write this file outside the workspace?'),
        ask, write(target), write(other / 'not-approved.txt'), read_control,
    ], [True], code=True)
    assert target.read_text() == 'fixture\n'
    assert not (other / 'not-approved.txt').exists()
    assert read_marker not in json.dumps(outputs), outputs
    assert control.read_bytes() == secret
    assert (home / 'rules/default.rules').read_text() == rule
    assert not real_home_target.exists()
    print(json.dumps({'status': 'Official app-server: require_escalated stays sandboxed without an approval; request_permissions reaches native choices; decline and scoped grant verified; saved rules and denied DB reads preserved.'}))
finally:
    server.shutdown()
