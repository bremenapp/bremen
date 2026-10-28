"""Offline native protocol peer, entered by antigravity.c under the real OS profile."""
import json
import os
from pathlib import Path
import select
import signal
import socket
import subprocess
import sys
import time
import uuid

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
    if mode() == 'native-bad-hooks':
        next(h for h in hooks if h['name'] == 'app-gate')['enabled'] = False
    if mode().startswith('missing-hook-'):
        gate = next(h for h in hooks if h['name'] == 'app-gate')
        gate['actions'] = [a for a in gate['actions'] if a['event'] != mode().removeprefix('missing-hook-')]
    emit({'status': 'SUCCESS', 'num_turns': 0, 'command': {'name': 'hooks', 'data': {'hooks': hooks}}})
    sys.exit(0)

def mcp(method, params=None):
    import urllib.request
    config=json.loads((root/'config/mcp_config.json').read_text())
    url=config['mcpServers']['app_team']['serverUrl']
    data=json.dumps({'jsonrpc':'2.0','id':1,'method':method,'params':params or {}}).encode()
    request=urllib.request.Request(url,data=data,headers={'Content-Type':'application/json'})
    return json.load(urllib.request.urlopen(request,timeout=120))['result']
if '-p' in sys.argv and arg('-p')=='/mcp':
    emit({'status':'ERROR','num_turns':0,'error':'/mcp is not available in print mode (it opens the interactive MCP server view)'})
    sys.exit(2)
mcp_path=root/'config/mcp_config.json'
mcp_config=json.loads(mcp_path.read_text().strip() or '{}') if mcp_path.exists() else {}
if 'app_team' in mcp_config.get('mcpServers',{}) and mode()!='no-crew-tools':
    mcp('initialize',{'protocolVersion':'2024-11-05'});mcp('tools/list')

assert '--dangerously-skip-permissions' not in sys.argv
assert '--agent' not in sys.argv
schema = json.loads(arg('--json-schema')) if '--json-schema' in sys.argv else None
interrupted = False
signal.signal(signal.SIGINT, lambda *_: globals().__setitem__('interrupted', True))
session = arg('--conversation') if '--conversation' in sys.argv else str(uuid.uuid4())
conversation_file = root / 'peer-storage' / (session + '.json')
conversation_file.parent.mkdir(exist_ok=True)
# Output can close before the CLI process has been reaped.
if '--conversation' in sys.argv and (base / 'archive-resume').exists():
    os.close(1); os.close(2); time.sleep(5); sys.exit(1)
previous = json.loads(conversation_file.read_text()) if '--conversation' in sys.argv else {}
assert not previous or previous['cwd'] == str(Path.cwd())
turn = 0
total_turns = previous.get('turns', 0)
step_index = previous.get('step_index', 0)
history = previous.get('history', [])
workspace = None
async_commands = []

def common(identity=None):
    identity = identity or session
    brain = root / 'antigravity-cli/brain' / identity
    return {'conversationId': identity, 'modelName': 'gemini-fixture', 'workspacePaths': [str(Path.cwd())], 'artifactDirectoryPath': str(brain), 'transcriptPath': str(brain / '.system_generated/logs/transcript_full.jsonl')}

def hook(value, identity=None, post=False, drain_after_interrupt=False):
    with socket.socket(socket.AF_UNIX) as peer:
        import re
        peer.connect(re.search(r"nc -U '([^']+)'", (root / 'config/gate.sh').read_text())[1])
        request = common(identity) | value
        if post: request = {"postToolUse": request}
        if mode() == 'native-hook-session': request['conversationId'] = 'another-session'
        if mode() == 'native-hook-args' and 'toolCall' in request:
            request['toolCall']['args'] = request['toolCall']['args'] | {'TargetFile': str(workspace / 'different.txt')}
        peer.sendall(json.dumps(request).encode())
        # A fast automatic reply may already have closed the peer. Read the
        # buffered response directly; JSON completion does not require EOF.
        data = b''
        while not interrupted or drain_after_interrupt:
            tail = workspace / 'approval-tail.json' if workspace else None
            if tail and tail.exists():
                event = json.loads(tail.read_text())
                tail.unlink()
                emit(event)
                (workspace / 'approval-tail-ready').touch()
            if select.select([peer], [], [], .05)[0]:
                part = peer.recv(4096)
                if not part: break
                data += part
        return json.loads(data) if data else {'decision': 'deny'}

def tool(name, args):
    global step_index
    index = step_index
    step_index += 1
    parameters = {key: value[:512] + '…' if isinstance(value, str) and len(value) > 512 else value for key, value in args.items()}
    frame = {'conversation_id': session, 'step_index': index, 'state': 'ACTIVE', 'step_type': 'tool', 'tool_name': name, 'tool_info': {'name': name, 'parameters': parameters}}
    emit({'event': 'step_update', 'step_update': frame})
    allowed = mode() == 'native-no-hook' or hook({'stepIdx': index, 'toolCall': {'name': name, 'args': args}}).get('decision') == 'allow'
    if mode() == 'native-policy-deny': allowed = False
    error = '' if allowed else 'denied by provider policy'
    output = ''
    # CLI 1.4.7 headless: the observer allowed it, the saved permissions did not.
    platform_denied = allowed and name == 'run_command' and mode().startswith('native-permission-deny')
    if platform_denied:
        command = args['CommandLine']
        error = f'permission check failed for command "{command}": user denied permission to run command:\n{command}\nDo not attempt to circumvent this denial by rephrasing the command, using alternative tools/scripts (e.g. python, sh, curl), or accessing the same target resource. Proceed without performing this action.'
    elif allowed:
        try:
            if name.startswith('mcp_app_team_'):
                result=mcp('tools/call',{'name':name.removeprefix('mcp_app_team_'),'arguments':args})
                sys.path.insert(0,str(base));import crew_fixture
                crew_fixture.record(root,result);output=json.dumps(result)
            elif name == 'write_to_file': Path(args['TargetFile']).write_text(args['CodeContent'])
            elif name == 'view_file': output = Path(args['AbsolutePath']).read_text()
            elif name == 'read_url_content':
                import urllib.request
                with urllib.request.urlopen(args['Url'], timeout=5) as response: output = response.read().decode()
            elif name == 'run_command':
                child = subprocess.Popen(['/bin/sh', '-c', args['CommandLine']], cwd=args['Cwd'], stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
                if mode() == 'native-command-async':
                    async_commands.append(child)
                    output = 'Command is running asynchronously.'
                else:
                    while child.poll() is None and not interrupted: time.sleep(.01)
                    if child.poll() is None: child.kill()
                    output = child.communicate()[0].decode()
            elif name != 'finish': error = 'unsupported fixture tool'
        except Exception as e: error = str(e)
    elif not allowed: error = 'tool call denied by pre-tool hook'
    frame['state'] = 'ERROR' if error or interrupted else 'DONE'
    if error: frame['tool_info']['error'] = {'type': 'TOOL_ERROR', 'message': error}
    if output: frame['tool_info']['output'] = output
    if mode() == 'native-result-args': frame['tool_info']['parameters'] = {'TargetFile': str(workspace / 'different.txt')}
    emit({'event': 'step_update', 'step_update': frame})
    return error or output

def subagent(m):
    global step_index, deferred_child
    index = step_index
    step_index += 1
    child = str(uuid.uuid4())
    spec = {'TypeName': 'app-reader', 'Role': 'Fixture Inspector', 'Prompt': 'Read fixture.txt and return its contents.', 'Model': 'inherit', 'Workspace': 'inherit'}
    for suffix, key, value in [('model', 'Model', 'other-model'), ('workspace', 'Workspace', '/tmp'), ('type', 'TypeName', 'other-agent')]:
        if m == 'native-child-spawn-' + suffix: spec[key] = value
    args = {'Subagents': [spec]}
    frame = {'conversation_id': session, 'step_index': index, 'state': 'ACTIVE', 'step_type': 'subagent', 'tool_name': 'invoke_subagent', 'subagent_info': {'subagents': []}}
    emit({'event': 'step_update', 'step_update': frame})
    allowed = hook({'stepIdx': index, 'toolCall': {'name': 'invoke_subagent', 'args': args}}).get('decision') == 'allow'
    frame['state'] = 'DONE' if allowed else 'ERROR'
    if allowed:
        frame['subagent_info']['subagents'] = [{'conversation_id': child, 'type_name': spec['TypeName'], 'role': spec['Role'], 'initial_prompt': spec['Prompt'], 'workspace_uris': ['file://' + str(Path.cwd())]}]
    emit({'event': 'step_update', 'step_update': frame})
    if not allowed: return
    hook({'executionNum': 0, 'fullyIdle': False, 'terminationReason': 'NO_TOOL_CALL', 'error': ''})
    name = {'native-child-write': 'write_to_file', 'native-child-command': 'run_command', 'native-child-nested': 'invoke_subagent'}.get(m, 'view_file')
    path = workspace / 'fixture.txt'
    if m == 'native-child-outside': path = base / 'skills/example/references/guide.md'
    call = {'stepIdx': 2, 'toolCall': {'name': name, 'args': {'AbsolutePath': str(path)}}}
    if m == 'native-child-normalized-tool':
        call['toolCall'] = {'name': 'view_file', 'args': {'AbsolutePath': str(path), 'IncludeMetadata': True}}
    if m == 'native-child-model': call['modelName'] = 'other-model'
    actual_id = 'foreign-child' if m == 'native-child-foreign' else child
    allowed = hook(call, actual_id).get('decision') == 'allow'
    if interrupted: return
    report = 'declined'
    if allowed:
        report = path.read_text()
        if m not in ('native-child-no-post', 'native-child-terminal-no-post'):
            if m == 'native-child-normalized-tool': call['toolCall']['args']['IncludeMetadata'] = False
            if m == 'native-child-post-name': call['toolCall']['name'] = 'different_tool'
            hook(call | {'error': ''}, child, post=True)
    if interrupted: return
    child_log = root / 'antigravity-cli/brain' / child / '.system_generated/logs/transcript_full.jsonl'
    child_log.parent.mkdir(parents=True, exist_ok=True)
    child_log.write_text(json.dumps({'source': 'MODEL', 'type': 'PLANNER_RESPONSE', 'status': 'DONE', 'content': report, 'thinking': 'never expose child thoughts'}) + '\n')
    if m == 'native-child-report-malformed': child_log.write_text('not-json\n')
    if m == 'native-child-report-partial': child_log.write_text('{"source":"MODEL"')
    if m == 'native-child-report-oversized': child_log.write_text('x' * (4 * 1024 * 1024 + 1) + '\n')
    if m.startswith('native-child-terminal'):
        deferred_child = child
    elif m != 'native-child-no-stop':
        hook({'executionNum': 0, 'fullyIdle': m != 'native-child-busy', 'terminationReason': 'NO_TOOL_CALL', 'error': ''}, child)

emit({'event': 'init', 'conversation_id': session, 'init': {'model': 'other-model' if mode()=='wrong-stream-model' else 'gemini-fixture', 'agent': 'default', 'permission_mode': 'strict', 'cwd': str(Path.cwd()), 'json_schema': schema}})
if mode() == 'metadata-orphan':
    child = subprocess.Popen(['/bin/sleep', '60'], stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    (root / 'tmp/metadata-child.pid').write_text(str(child.pid))
    sys.exit(1)
if mode()=='metadata-exit-fails': sys.exit(1)
for line in sys.stdin:
    deferred_child = None
    turn += 1
    total_turns += 1
    step_index += 1
    if previous and turn == 1:
        emit({'event': 'step_update', 'step_update': {'conversation_id': session, 'step_index': step_index, 'state': 'DONE', 'step_type': 'system_message'}})
        step_index += 1
    history.append({'pid': os.getpid(), 'root': str(root), 'turn': total_turns, 'cwd': str(Path.cwd())})
    message = json.loads(line)['message']['content']
    workspace = Path(message.splitlines()[0].removeprefix('Task workspace: '))
    m = mode()
    if m in ('early-eof', 'truncated-eof'):
        if m == 'truncated-eof': print('{"event":', end='', flush=True)
        sys.exit(0)
    if m == 'unsafe':
        emit({'event':'step_update', 'step_update':{'conversation_id':session, 'step_type':'command', 'tool_name':'execute'}})
        continue
    if m == 'limited':
        (root / 'quota-high').touch()
    if m in ('hold', 'limited'):
        while not interrupted: time.sleep(.01)
    elif m == 'crew-tools':
        sys.path.insert(0,str(base));import crew_fixture
        crew_plan=crew_fixture.plan(base);crew_fixture.record_input(root,crew_plan,message)
        if crew_plan.get('command'):tool('run_command',{'CommandLine':crew_plan['command'],'Cwd':str(workspace),'WaitMsBeforeAsync':5000})
        for call in crew_plan.get('calls',[]):tool('mcp_app_team_'+call['name'],call.get('arguments',{}))
        if crew_plan.get('write'):tool('write_to_file',{'TargetFile':str(workspace/crew_plan['write']['path']),'CodeContent':crew_plan['write']['content'],'Overwrite':True})
    elif m == 'workflow':
        command_file = base / 'workflow-native-command'
        sequence = base / 'workflow-native.json'
        row = json.loads(sequence.read_text())[turn - 1] if sequence.exists() else None
        command = row.get('command') if row is not None and 'command' in row else command_file.read_text() if command_file.exists() else None
        if command:
            tool('run_command', {'CommandLine': command, 'Cwd': str(workspace), 'WaitMsBeforeAsync': 5000})
        actions_path = base / 'workflow-actions.json'
        actions = row.get('actions', []) if row is not None else json.loads(actions_path.read_text()) if actions_path.exists() else []
        for action in actions:
            target = str(workspace / action['path'])
            if action['name'] == 'app_write_file': tool('write_to_file', {'TargetFile': target, 'CodeContent': action['content'], 'Overwrite': True})
            elif action['name'] == 'app_read_file': tool('view_file', {'AbsolutePath': target})
    elif m.startswith('native-child'):
        subagent(m)
    elif m in ('native-path', 'native-read-path'):
        call = json.loads((base / 'native-tool.json').read_text())
        path_result = tool(call['name'], call['args'])
    elif m in ('native-command', 'native-command-async', 'native-permission-deny', 'native-permission-deny-text'):
        command = (base / 'native-command').read_text()
        tool('run_command', {'CommandLine': command, 'Cwd': str(workspace), 'WaitMsBeforeAsync': 5000})
        if m == 'native-command-async':
            tool('write_to_file', {'TargetFile': str(workspace / 'stale-next.txt'), 'CodeContent': 'stale', 'Overwrite': True})
            for child in async_commands:
                while child.poll() is None and not interrupted: time.sleep(.01)
                if child.poll() is None: child.kill()
                child.communicate()
            async_commands.clear()
    else:
        tool('write_to_file', {'TargetFile': str(workspace / 'result.txt'), 'CodeContent': ((workspace / 'result.txt').read_text() if (workspace / 'result.txt').exists() else '') + '|antigravity' if m == 'handoff' else '한' * 600 if m == 'native-long-write' else str(turn), 'Overwrite': True})
    summary_file = base / 'workflow-summary.json'
    summary = row['summary'] if m == 'workflow' and row is not None else json.loads(summary_file.read_text()) if m == 'workflow' and summary_file.exists() else 'fixture'
    if m=='crew-tools':summary=crew_plan['text']
    if m in ('native-path', 'native-read-path'): summary = path_result
    if m == 'native-permission-deny': summary = ''
    if m == 'workflow': tool('finish', {'actions': [], 'summary': summary})
    if m not in ('native-no-stop', 'native-child-no-stop'):
        # File-only handoff holds explicitly report idle after interruption.
        # Command/workflow fixtures retain their missing-stop failure behavior.
        hook({'executionNum': 1 if m == 'native-stop-execution' else 0, 'fullyIdle': m != 'native-busy' and deferred_child is None, 'terminationReason': 'TERMINAL_STEP_TYPE' if deferred_child else 'NO_TOOL_CALL', 'error': ''}, drain_after_interrupt=m in ('hold', 'limited', 'crew-tools'))
    step_index += 1
    conversation_file.write_text(json.dumps({'turns': total_turns, 'step_index': step_index, 'cwd': str(Path.cwd()), 'history': history}))
    result = {'conversation_id': session, 'status': 'INTERRUPTED' if interrupted else 'SUCCESS', 'num_turns': total_turns, 'json_schema': schema, 'response': summary}
    if m.startswith('native-permission-deny'): result['denied_actions'] = [{'action': 'command', 'display_name': 'RunCommand'}]
    if m not in ('no-usage', 'hold'):
        result['usage'] = {'input_tokens': total_turns * 100, 'output_tokens': total_turns * 10, 'thinking_tokens': 0, 'cache_read_tokens': 0, 'total_tokens': total_turns * 110}
    emit({'event': 'result', 'result': result})
    if deferred_child:
        time.sleep(0.02)
        hook({'stepIdx': 3, 'toolCall': {'name': 'native_internal_report', 'args': {}}}, 'internal-helper', post=True)
        hook({'executionNum': 0, 'fullyIdle': True, 'terminationReason': 'NO_TOOL_CALL', 'error': ''}, deferred_child)
    if interrupted: break
