"""Exercise the installed app-server against a loopback Responses fixture.

Rust supplies its actual NativePolicy arguments and an isolated CODEX_HOME.
No provider account, real model, or external endpoint is used. The extra read
rules make temporary mock-home directories behave like paths outside /tmp.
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
    sys.exit('Offline permission tests require the test CLI; run ./scripts/check.sh to install it. No login or subscription is needed.')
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
            if code_mode:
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
env['CODEX_HOME'] = str(home)


def run(guarded, actions, answers, code=False):
    global steps, sequence, code_mode
    steps, sequence, code_mode = actions, 0, code
    requests.clear()
    args = fixture['args'].copy()
    config_path = home / 'config.toml'
    original = config_path.read_text()
    if not guarded:
        name = fixture['name']
        config_path.write_text('default_permissions = ' + json.dumps(name) + '\n' + original +
            '\n[permissions.' + name + ']\nextends = ":workspace"\n' +
            '[permissions.' + name + '.network]\nenabled = true\n' +
            '[permissions.' + name + '.filesystem]\n' +
            '\n'.join(json.dumps(str(path)) + ' = "read"' for path in [outside, other]) + '\n')
        args = []
    if code:
        args.extend(['--enable', 'code_mode', '--enable', 'code_mode_only'])
    for index, arg in enumerate(args):
        if arg.startswith('permissions.') and '.filesystem={' in arg:
            # Retain production restrictions, adding only narrower fixture roots.
            table = arg[:-1] if guarded else arg.split('=', 1)[0] + '={'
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
            if guarded:
                send({'id': 4, 'method': 'config/read', 'params': {'includeLayers': False}})
                effective = response(4)['config']
                assert effective['features']['exec_permission_approvals'] is False
                assert effective['features']['request_permissions_tool'] is True
            send({'id': 2, 'method': 'thread/start', 'params': {
                'model': 'gpt-6-luna', 'modelProvider': 'fixture',
                'cwd': str(workspace),
                'approvalPolicy': 'on-request', 'approvalsReviewer': 'user',
                'developerInstructions': fixture['instructions'] if guarded else None,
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
            if guarded:
                developer = '\n'.join(part.get('text', '')
                    for item in requests[0].get('input', []) if item.get('role') == 'developer'
                    for part in item.get('content', []))
                assert fixture['instructions'] in developer, 'permission route was not sent to the model'
            for request in requests:
                for item in request.get('input', []):
                    if item.get('type') in ['function_call_output', 'custom_tool_call_output']:
                        outputs[item['call_id']] = item['output']
            assert len(approvals) == len(answers)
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
            config_path.write_text(original)


try:
    if fixture.get('readonly'):
        evidence = workspace / 'evidence.txt'
        evidence.write_text('readable evidence')
        git = workspace / '.git'
        git.mkdir()
        denied = [workspace / 'forbidden.txt', git / 'forbidden']
        approval, outputs = run(True, [
            shell('cat ' + shlex.quote(str(evidence))),
            *[write(path) for path in denied],
            shell('cat ' + shlex.quote(str(control))),
        ], [])
        assert 'readable evidence' in outputs['c0'], outputs
        assert not approval and all(not path.exists() for path in denied), outputs
        for call in ['c1', 'c2', 'c3']:
            assert 'code 1' in outputs[call], outputs[call]
        assert control.read_bytes() == secret
        assert (home / 'rules/default.rules').read_text() == rule
        print(json.dumps({'status': 'Official read-only app-server: evidence read succeeds; workspace and Git writes and control DB reads fail despite a saved shell allow.'}))
        sys.exit(0)
    # Reproduce the saved shell grant without the app's denied DB restriction.
    approval, outputs = run(False, [write(target)], [])
    assert target.exists(), outputs
    assert not approval and target.read_text() == 'fixture\n'
    target.unlink()
    permissions = {'file_system': {'write': [str(outside)]}}
    ask = ('request_permissions', {'permissions': permissions, 'reason': 'Write the mock home file.'})
    approval, outputs = run(True, [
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
    assert 'code 1' in outputs['c2']
    assert 'code 1' in outputs['c3'], outputs['c3']
    assert 'disabled' in outputs['c4'], outputs['c4']
    assert str(real_home_target) in json.dumps(approval[1]['permissions'])
    approval, outputs = run(True, [
        write(target, sandbox_permissions='require_escalated', justification='May I write this file outside the workspace?'),
        ask, write(target), write(other / 'not-approved.txt'), shell('cat ' + str(control)),
    ], [True], code=True)
    assert target.read_text() == 'fixture\n'
    assert not (other / 'not-approved.txt').exists()
    for call in ['c0', 'c4']:
        command_results = [json.loads(part['text']) for part in outputs[call]
            if part.get('text', '').lstrip().startswith('{')]
        assert any(result.get('exit_code') == 1 for result in command_results), outputs[call]
    assert control.read_bytes() == secret
    assert (home / 'rules/default.rules').read_text() == rule
    assert not real_home_target.exists()
    print(json.dumps({'status': 'Official app-server: require_escalated stays sandboxed without an approval; request_permissions reaches native choices; decline and scoped grant verified; saved rules and denied DB reads preserved.'}))
finally:
    server.shutdown()
