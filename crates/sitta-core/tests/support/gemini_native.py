"""Offline native protocol peer, entered by gemini.c under the real OS profile."""
import json
import os
from pathlib import Path
import select
import signal
import socket
import subprocess
import sys
import time

base = Path(__file__).parent
root = Path(next(a.split('=', 1)[1] for a in sys.argv if a.startswith('--gemini_dir=')))
def emit(value): print(json.dumps(value), flush=True)
def arg(name): return sys.argv[sys.argv.index(name) + 1]
def mode(): return (base / 'mode').read_text().strip()
if '-p' in sys.argv and arg('-p') == '/hooks':
    config = json.loads((root / 'config/hooks.json').read_text())
    hooks = []
    for name, spec in config.items():
        actions = []
        for event, handlers in spec.items():
            for item in handlers:
                for handler in item.get('hooks', [item]):
                    value = {'event': event, 'type': 'command', 'command': handler['command'], 'timeout_seconds': handler['timeout']}
                    if 'matcher' in item: value['matcher'] = item['matcher']
                    actions.append(value)
        hooks.append({'name': name, 'enabled': True, 'source': str(root / 'config/hooks.json'), 'actions': actions})
    if mode() == 'native-bad-hooks': hooks[0]['enabled'] = False
    emit({'status': 'SUCCESS', 'num_turns': 0, 'command': {'name': 'hooks', 'data': {'hooks': hooks}}})
    sys.exit(0)

schema = json.loads(arg('--json-schema'))
interrupted = False
signal.signal(signal.SIGINT, lambda *_: globals().__setitem__('interrupted', True))
session = 'fixture-session'
turn = 0
step_index = 0
workspace = None

def common():
    brain = root / 'antigravity-cli/brain' / session
    return {'conversationId': session, 'modelName': 'gemini-fixture', 'workspacePaths': [str(root / 'workspace')], 'artifactDirectoryPath': str(brain), 'transcriptPath': str(brain / '.system_generated/logs/transcript_full.jsonl')}

def hook(value):
    with socket.socket(socket.AF_UNIX) as peer:
        peer.connect(str(root / 'config/g'))
        request = common() | value
        if mode() == 'native-hook-session': request['conversationId'] = 'another-session'
        if mode() == 'native-hook-args' and 'toolCall' in request:
            request['toolCall']['args'] = request['toolCall']['args'] | {'TargetFile': str(workspace / 'different.txt')}
        peer.sendall(json.dumps(request).encode())
        peer.shutdown(socket.SHUT_WR)
        data = b''
        while not interrupted:
            if select.select([peer], [], [], .05)[0]:
                part = peer.recv(4096)
                if not part: break
                data += part
        return json.loads(data) if data else {'decision': 'deny'}

def tool(name, args):
    global step_index
    index = step_index
    step_index += 1
    parameters = {key: value for key, value in args.items() if key in ('CommandLine', 'TargetFile', 'AbsolutePath')}
    frame = {'conversation_id': session, 'step_index': index, 'state': 'ACTIVE', 'step_type': 'tool', 'tool_name': name, 'tool_info': {'name': name, 'parameters': parameters}}
    emit({'event': 'step_update', 'step_update': frame})
    allowed = mode() == 'native-no-hook' or hook({'stepIdx': index, 'toolCall': {'name': name, 'args': args}}).get('decision') == 'allow'
    error = ''
    output = ''
    if allowed:
        try:
            if name == 'write_to_file': Path(args['TargetFile']).write_text(args['CodeContent'])
            elif name == 'view_file': output = Path(args['AbsolutePath']).read_text()
            elif name == 'run_command':
                child = subprocess.Popen(['/bin/sh', '-c', args['CommandLine']], cwd=args['Cwd'], stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
                while child.poll() is None and not interrupted: time.sleep(.01)
                if child.poll() is None: child.kill()
                output = child.communicate()[0].decode()
            else: error = 'unsupported fixture tool'
        except Exception as e: error = str(e)
    else: error = 'tool call denied by pre-tool hook'
    frame['state'] = 'ERROR' if error or interrupted else 'DONE'
    if error: frame['tool_info']['error'] = {'type': 'TOOL_ERROR', 'message': error}
    if output: frame['tool_info']['output'] = output
    if mode() == 'native-result-args': frame['tool_info']['parameters'] = {'TargetFile': str(workspace / 'different.txt')}
    emit({'event': 'step_update', 'step_update': frame})

emit({'event': 'init', 'conversation_id': session, 'init': {'model': 'gemini-fixture', 'agent': 'sitta', 'permission_mode': 'always-proceed', 'cwd': str(root / 'workspace'), 'json_schema': schema}})
for line in sys.stdin:
    turn += 1
    message = json.loads(line)['message']['content']
    workspace = Path(message.splitlines()[0].removeprefix('Task workspace: '))
    m = mode()
    if m == 'hold':
        while not interrupted: time.sleep(.01)
    elif m == 'workflow':
        command_file = base / 'workflow-native-command'
        if command_file.exists():
            tool('run_command', {'CommandLine': command_file.read_text(), 'Cwd': str(workspace), 'WaitMsBeforeAsync': 5000})
        actions_path = base / 'workflow-actions.json'
        for action in json.loads(actions_path.read_text()) if actions_path.exists() else []:
            target = str(workspace / action['path'])
            if action['name'] == 'sitta_write_file': tool('write_to_file', {'TargetFile': target, 'CodeContent': action['content'], 'Overwrite': True})
            elif action['name'] == 'sitta_read_file': tool('view_file', {'AbsolutePath': target})
    elif m == 'native-command':
        command = (base / 'native-command').read_text()
        tool('run_command', {'CommandLine': command, 'Cwd': str(workspace), 'WaitMsBeforeAsync': 5000})
    else:
        tool('write_to_file', {'TargetFile': str(workspace / 'result.txt'), 'CodeContent': str(turn), 'Overwrite': True})
    if m != 'native-no-stop':
        hook({'executionNum': turn - 1, 'fullyIdle': m != 'native-busy', 'terminationReason': 'NO_TOOL_CALL', 'error': ''})
    summary_file = base / 'workflow-summary.json'
    summary = json.loads(summary_file.read_text()) if m == 'workflow' and summary_file.exists() else 'fixture'
    emit({'event': 'result', 'result': {'conversation_id': session, 'status': 'INTERRUPTED' if interrupted else 'SUCCESS', 'num_turns': turn, 'json_schema': schema, 'structured_output': {'actions': [], 'summary': summary}, 'usage': {'input_tokens': turn * 100, 'output_tokens': turn * 10, 'thinking_tokens': 0, 'cache_read_tokens': 0, 'total_tokens': turn * 110}}})
    if interrupted: break
