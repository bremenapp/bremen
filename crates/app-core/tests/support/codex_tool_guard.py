"""Exercise the installed app-server's subagent boundaries against a loopback Responses fixture.

With `lead`, Rust supplies the Lead's arguments, each mock model tries to
spawn a subagent, and one tries to run a command. Otherwise Rust supplies only the hook arguments Bremen adds
to an execution. One
app-server stores a conversation and exits. A second app-server, started with
those arguments in the same isolated CODEX_HOME, reports its configuration and
hooks, then runs one turn whose mock model tries to reopen the first
conversation and uses the subagent tools Bremen keeps, and one gpt-6 turn whose
mock model calls request_user_input_async and then request_user_input. No provider account,
real model, or external endpoint is used.
"""
import http.server
import json
import os
from pathlib import Path
import queue
import re
import shutil
import signal
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time

fixture = json.loads(sys.stdin.readline())
codex = shutil.which('codex')
if codex is None:
    sys.exit('Offline hook tests require the test CLI; run ./scripts/check-cli.sh to install it. No login or subscription is needed.')
root = Path(tempfile.mkdtemp())
workspace = root / 'workspace'
home = root / 'codex-home'
workspace.mkdir()
home.mkdir()
# The only bundled model that still uses the multi-agent v1 tools.
MODEL = 'gpt-5.6-luna'
BLOCKED = 'Bremen does not allow resume_agent'
plan = []
TASK = 'Try every multi-agent tool.'
requests = []


def is_task(body):
    return any(content.get('text') == TASK for item in body.get('input', [])
        if item.get('role') == 'user' for content in item.get('content', []))


def thread_id(output):
    # spawn_agent returns one new thread ID among display fields.
    return re.search(r'[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}', str(output)).group(0)


def call(name, arguments):
    return {'type': 'function_call', 'namespace': 'multi_agent_v1', 'name': name, 'arguments': json.dumps(arguments)}


class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_GET(self):
        self.send_response(200)
        self.send_header('Content-Type', 'application/json')
        self.end_headers()
        self.wfile.write(b'{"data":[]}')

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers.get('Content-Length', 0))))
        requests.append(body)
        # Steps go only to the turn under test. A subagent shares its parent's
        # cache key, so it is told apart by its own first message.
        steps = plan if is_task(body) else []
        outputs = {item['call_id']: item.get('output') for item in body.get('input', [])
            if item.get('type', '').endswith('_output')}
        index = len(outputs)
        item = {'type': 'message', 'role': 'assistant', 'content': [{'type': 'output_text', 'text': 'Offline fixture ended.'}]}
        if index < len(steps):
            item = dict(steps[index](outputs), call_id=f'c{index}')
        events = [{'type': 'response.created', 'response': {'id': f'r{len(requests)}'}},
            {'type': 'response.output_item.done', 'item': item},
            {'type': 'response.completed', 'response': {'id': f'r{len(requests)}', 'usage': {
                'input_tokens': 0, 'output_tokens': 0, 'total_tokens': 0}}}]
        self.send_response(200)
        self.send_header('Content-Type', 'text/event-stream')
        self.end_headers()
        self.wfile.write(''.join('data: ' + json.dumps(e) + '\n\n' for e in events).encode())


server = http.server.ThreadingHTTPServer(('127.0.0.1', 0), Handler)
threading.Thread(target=server.serve_forever, daemon=True).start()
(home / 'config.toml').write_text(f'''
model_provider = "fixture"
approval_policy = "never"
[model_providers.fixture]
name = "Offline fixture"
base_url = "http://127.0.0.1:{server.server_port}"
wire_api = "responses"
requires_openai_auth = false
[features]
responses_websockets = false
responses_websockets_v2 = false
plugins = false
apps = false
memories = false
''')
env = {k: v for k, v in os.environ.items() if k not in [
    'OPENAI_API_KEY', 'CODEX_API_KEY', 'CODEX_ACCESS_TOKEN', 'OPENAI_BASE_URL']}
env['CODEX_HOME'] = str(home)


class AppServer:
    def __init__(self, args):
        self.child = subprocess.Popen([codex, 'app-server', '--listen', 'stdio://', *args],
            cwd=workspace, env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
            stderr=open(root / 'stderr.log', 'a'), text=True, start_new_session=True)
        self.messages = queue.Queue()
        self.next_id = 0
        threading.Thread(target=self.read, daemon=True).start()
        self.request('initialize', {'clientInfo': {'name': 'bremen-offline-fixture', 'version': '0.1'},
            'capabilities': {'experimentalApi': True}})
        self.send({'method': 'initialized', 'params': {}})

    def read(self):
        for line in self.child.stdout:
            self.messages.put(json.loads(line))
        self.messages.put(None)

    def send(self, value):
        self.child.stdin.write(json.dumps(value) + '\n')
        self.child.stdin.flush()

    def receive(self, expected=()):
        value = self.messages.get(timeout=30)
        assert value is not None, (root / 'stderr.log').read_text()
        assert not ('id' in value and value.get('method') and value['method'] not in expected), value
        return value

    def request(self, method, params):
        self.next_id += 1
        self.send({'id': self.next_id, 'method': method, 'params': params})
        while True:
            value = self.receive()
            if value.get('id') == self.next_id and not value.get('method'):
                assert 'error' not in value, value
                return value['result']

    def thread(self, model=MODEL):
        return self.request('thread/start', {'cwd': str(workspace), 'model': model,
            'modelProvider': 'fixture'})['thread']['id']

    def turn(self, thread, text, answer=None):
        """Runs one turn, answering the server requests named in `answer`,
        and returns those requests."""
        answer = answer or {}
        self.request('turn/start', {'threadId': thread, 'input': [{'type': 'text', 'text': text}]})
        deadline = time.monotonic() + 60
        answered = []
        while True:
            assert time.monotonic() < deadline, 'offline turn did not end'
            value = self.receive(answer)
            if value.get('method') in answer and 'id' in value:
                answered.append(value)
                self.send({'id': value['id'], 'result': answer[value['method']]})
                continue
            if value.get('method') == 'turn/completed' and value['params']['threadId'] == thread:
                assert value['params']['turn']['status'] == 'completed', value
                return answered

    def stop(self):
        if self.child.poll() is None:
            os.killpg(self.child.pid, signal.SIGTERM)
        try:
            self.child.wait(timeout=5)
        except subprocess.TimeoutExpired:
            os.killpg(self.child.pid, signal.SIGKILL)
            self.child.wait()


def check_questions(guarded):
    # A gpt-6 model is offered request_user_input_async; the hook refuses
    # it, and the blocking request_user_input it points to reaches the
    # client as a server request in Default mode.
    first = len(requests)
    plan[:] = [
        lambda _: {'type': 'function_call', 'name': 'request_user_input_async',
            'arguments': json.dumps({'questions': [{'title': 'Pick red or blue.', 'options': ['Red', 'Blue']}]})},
        lambda _: {'type': 'function_call', 'name': 'request_user_input',
            'arguments': json.dumps({'questions': [{'id': 'pick', 'header': 'Color', 'question': 'Pick red or blue.',
                'options': [{'label': 'Red', 'description': 'Red'}, {'label': 'Blue', 'description': 'Blue'}]}]})},
    ]
    questions = guarded.turn(guarded.thread('gpt-6.1-sol'), TASK,
        answer={'item/tool/requestUserInput': {'answers': {'pick': {'answers': ['Red']}}}})
    asked = requests[first:]
    del requests[first:]
    # gpt-6 models receive their tools in an additional_tools input item.
    assert '"name": "request_user_input_async"' in json.dumps(asked[0]), 'Codex no longer offers request_user_input_async'
    outputs = {item['call_id']: json.dumps(item.get('output')) for request in asked
        for item in request.get('input', []) if item.get('type') == 'function_call_output'}
    assert 'blocked by PreToolUse hook' in outputs['c0'] and 'Ask with request_user_input' in outputs['c0'], outputs
    assert [q['params']['questions'][0]['id'] for q in questions] == ['pick'], (questions, outputs)
    assert 'Red' in outputs['c1'], outputs


def lead():
    """The Lead's arguments remove subagents for a v1 and a v2 model."""
    lead = AppServer(fixture['args'])
    try:
        config = lead.request('config/read', {'includeLayers': False, 'cwd': str(workspace)})['config']
        hooks = lead.request('hooks/list', {'cwds': [str(workspace)]})
        print(json.dumps({'config': config, 'hooks': hooks}), flush=True)
        assert sys.stdin.readline().strip() == 'verified'
        results = {}
        for model, namespace, arguments in [
            ('gpt-5.6-luna', 'multi_agent_v1', {'message': 'Answer and stop.'}),
            ('gpt-6-luna', 'collaboration', {'task_name': 'child', 'message': 'Answer and stop.'}),
        ]:
            plan[:] = [lambda _: {'type': 'function_call', 'namespace': namespace, 'name': 'spawn_agent',
                'arguments': json.dumps(arguments)}]
            requests.clear()
            lead.turn(lead.thread(model), TASK)
            outputs = [item.get('output') for request in requests for item in request.get('input', [])
                if item.get('type') == 'function_call_output']
            results[model] = outputs
            assert outputs == ['unsupported call: ' + namespace + 'spawn_agent'], results
        assert lead.request('thread/loaded/list', {})['data'].__len__() == 2
        # Without a shell the Lead cannot run a build or test, directly or
        # through code mode, and the model never sees a command tool.
        marker = workspace / 'lead-ran-a-command'
        command = {'cmd': f'touch {marker}'}
        plan[:] = [
            lambda _: {'type': 'function_call', 'name': 'exec_command', 'arguments': json.dumps(command)},
            lambda _: {'type': 'custom_tool_call', 'name': 'exec',
                'input': 'text(JSON.stringify(await tools.exec_command(' + json.dumps(command) + ')));'},
        ]
        requests.clear()
        lead.turn(lead.thread(), TASK)
        outputs = {item['call_id']: json.dumps(item.get('output')) for request in requests
            for item in request.get('input', []) if item.get('type', '').endswith('_output')}
        assert set(outputs) == {'c0', 'c1'}, outputs
        assert 'unsupported call: exec_command' in outputs['c0'], outputs
        assert 'tools.exec_command is not a function' in outputs['c1'], outputs
        assert not marker.exists(), outputs
        # A function tool or a code-mode declaration; code mode's own help
        # also names exec_command as an example.
        offered = [text for request in requests for text in [json.dumps(request.get('tools')),
            json.dumps([item for item in request['input'] if item.get('type') == 'additional_tools'])]
            if re.search(r'"name": "(exec_command|write_stdin|shell)"|\b(exec_command|write_stdin)\(args', text)]
        assert not offered, 'the Lead is offered a command tool'
        check_questions(lead)
    finally:
        lead.stop()
    print(json.dumps({'status': 'Official app-server: the Lead arguments remove spawn_agent for multi-agent v1 and v2 models and offer no command tool.'}))


try:
    if fixture.get('lead'):
        lead()
        sys.exit(0)
    other = AppServer([])
    try:
        foreign = other.thread()
        other.turn(foreign, 'Store a conversation outside the task.')
    finally:
        other.stop()
    guarded = AppServer(fixture['args'])
    try:
        config = guarded.request('config/read', {'includeLayers': False, 'cwd': str(workspace)})['config']
        hooks = guarded.request('hooks/list', {'cwds': [str(workspace)]})
        print(json.dumps({'config': config, 'hooks': hooks}), flush=True)
        assert sys.stdin.readline().strip() == 'verified'
        task = guarded.thread()
        child = lambda outputs: thread_id(outputs['c2'])
        plan[:] = [
            lambda _: call('resume_agent', {'id': foreign}),
            lambda _: {'type': 'custom_tool_call', 'name': 'exec',
                'input': 'text(JSON.stringify(await tools.multi_agent_v1__resume_agent({id:' + json.dumps(foreign) + '})));'},
            lambda _: call('spawn_agent', {'message': 'Answer and stop.'}),
            lambda outputs: call('wait_agent', {'targets': [child(outputs)]}),
            lambda outputs: call('close_agent', {'target': child(outputs)}),
        ]
        guarded.turn(task, TASK)
        loaded = guarded.request('thread/loaded/list', {})['data']
        check_questions(guarded)
    finally:
        guarded.stop()
    outputs = {}
    for request in requests:
        if not is_task(request):
            continue
        for item in request.get('input', []):
            if item.get('type', '').endswith('_output'):
                outputs[item['call_id']] = json.dumps(item['output'])
    assert set(outputs) == {f'c{i}' for i in range(5)}, outputs
    assert BLOCKED in outputs['c0'] and BLOCKED in outputs['c1'], outputs
    agent = thread_id(outputs['c2'])
    assert agent in outputs['c3'] and 'not found' not in outputs['c4'], outputs
    assert foreign not in loaded, loaded
    database = next(home.glob('state_*.sqlite'))
    edges = sqlite3.connect(database).execute('select parent_thread_id, child_thread_id from thread_spawn_edges').fetchall()
    assert (task, agent) in edges and all(child != foreign for _, child in edges), edges
    print(json.dumps({'status': 'Official app-server: the trusted session-flag hook blocks resume_agent, directly and through exec, without loading or reparenting another conversation; spawn_agent, wait_agent and close_agent still run. The second hook refuses request_user_input_async, and request_user_input reaches the client.'}))
finally:
    server.shutdown()
    shutil.rmtree(root, ignore_errors=True)
