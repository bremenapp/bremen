"""Opt-in subscription integration probe, Python 3.11+, macOS/POSIX.

Creates a fresh fixture, spends a small amount of subscription quota, and records
only allowlisted metadata. This is a feasibility probe, not the product adapter.
No credentials are copied, no global configuration is changed.
"""
import argparse
import asyncio
import collections
import datetime as dt
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import time
import tomllib


def clean_env():
    return {k: v for k, v in os.environ.items()
            if not k.startswith(('OPENAI_', 'ANTHROPIC_', 'GEMINI_API_',
                                 'GOOGLE_API_', 'CLAUDE_CODE_USE_', 'CODEX_API_'))}


def group_members(pgid):
    result = subprocess.check_output(['ps', '-axo', 'pid=,pgid='], text=True)
    return [int(p) for p, g in (line.split() for line in result.splitlines())
            if int(g) == pgid]


async def stop(p):
    # Check the group even if the original process has already exited.
    for sig, delay in [(signal.SIGTERM, 2), (signal.SIGKILL, 2)]:
        if not group_members(p.pid):
            break
        try:
            os.killpg(p.pid, sig)
        except ProcessLookupError:
            pass
        end = time.monotonic() + delay
        while group_members(p.pid) and time.monotonic() < end:
            await asyncio.sleep(.1)
    await asyncio.wait_for(p.wait(), 3)
    return not group_members(p.pid)


async def diagnostics(stream):
    # Drain stderr without retaining its contents in the report or a debug log.
    byte_count = 0
    while chunk := await stream.read(65536):
        byte_count += len(chunk)
    return {'stderr_bytes': byte_count}


def quota_summary(result):
    def window(w):
        if not isinstance(w, dict):
            return None
        return {k: w[k] for k in ['usedPercent', 'windowDurationMins', 'resetsAt'] if k in w}
    def bucket(b):
        return {k: window(b.get(k)) for k in ['primary', 'secondary']}
    mapped = result.get('rateLimitsByLimitId')
    return ({k: bucket(v) for k, v in mapped.items()} if mapped
            else {'legacy': bucket(result.get('rateLimits', {}))})


class Codex:
    def __init__(self, binary='codex', observer=None):
        self.binary = binary
        self.observer = observer
        self.pending = {}
        self.seq = 0
        self.event_counts = collections.Counter()
        self.completed_turns = {}
        self.completion_changed = asyncio.Condition()
        self.closed = False

    async def open(self, cwd):
        cfg = tomllib.loads((Path.home() / '.codex/config.toml').read_text())
        args = [self.binary, 'app-server', '--listen', 'stdio://',
                '-c', 'forced_login_method="chatgpt"',
                '-c', 'model_provider="openai"']
        for name in cfg.get('mcp_servers', {}):
            args += ['-c', f'mcp_servers.{name}.enabled=false']
        self.p = await asyncio.create_subprocess_exec(
            *args, cwd=cwd, env=clean_env(), start_new_session=True,
            stdin=asyncio.subprocess.PIPE, stdout=asyncio.subprocess.PIPE,
            stderr=asyncio.subprocess.PIPE, limit=4*1024*1024)
        self.reader = asyncio.create_task(self.read())
        self.stderr = asyncio.create_task(diagnostics(self.p.stderr))
        await self.rpc('initialize', {'clientInfo': {'name': 'sitta_probe', 'version': '0.1'},
                                      'capabilities': {'experimentalApi': True}})
        self.p.stdin.write(b'{"method":"initialized"}\n')
        await self.p.stdin.drain()

    async def read(self):
        try:
            while line := await self.p.stdout.readline():
                try:
                    msg = json.loads(line)
                except json.JSONDecodeError:
                    continue
                if 'id' in msg and ('result' in msg or 'error' in msg):
                    f = self.pending.get(msg['id'])
                    if f and not f.done():
                        f.set_result(msg)
                elif 'id' in msg:
                    # The probe grants no dynamic approvals or tools.
                    reply = {'id': msg['id'], 'error': {'code': -32601, 'message': 'Probe denies client request'}}
                    self.p.stdin.write((json.dumps(reply) + '\n').encode())
                    await self.p.stdin.drain()
                else:
                    method = msg.get('method')
                    self.event_counts[method] += 1
                    if self.observer:
                        self.observer(method, msg.get('params', {}))
                    if method == 'turn/completed':
                        turn = msg['params']['turn']
                        async with self.completion_changed:
                            self.completed_turns[turn['id']] = turn['status']
                            self.completion_changed.notify_all()
        finally:
            self.closed = True
            for f in self.pending.values():
                if not f.done():
                    f.set_exception(ConnectionError('Codex event stream closed'))
            async with self.completion_changed:
                self.completion_changed.notify_all()

    async def rpc(self, method, params, timeout=30):
        if self.closed:
            raise ConnectionError('Codex event stream closed')
        self.seq += 1
        ident = self.seq
        f = asyncio.get_running_loop().create_future()
        self.pending[ident] = f
        self.p.stdin.write((json.dumps({'id': ident, 'method': method, 'params': params}) + '\n').encode())
        await self.p.stdin.drain()
        try:
            msg = await asyncio.wait_for(f, timeout)
        finally:
            self.pending.pop(ident, None)
        if 'error' in msg:
            raise RuntimeError(f"{method}: RPC error {msg['error'].get('code')}")
        return msg['result']

    async def completed(self, turn_id, timeout=80):
        async with asyncio.timeout(timeout):
            async with self.completion_changed:
                await self.completion_changed.wait_for(
                    lambda: turn_id in self.completed_turns or self.closed)
                if turn_id not in self.completed_turns:
                    raise ConnectionError('Codex event stream closed before turn completion')
                return self.completed_turns[turn_id]

    async def turn(self, thread, prompt):
        result = await self.rpc('turn/start', {'threadId': thread,
            'input': [{'type': 'text', 'text': prompt}], 'effort': 'low'})
        return result['turn']['id']

    async def close(self):
        gone = await stop(self.p)
        await asyncio.gather(self.reader, self.stderr, return_exceptions=True)
        return gone


def verify(cwd, fallback=False):
    code = ('from usage import used_percent\n'
            'if [used_percent(x) for x in [100,84,20,0,-5,105]] != [0,16,80,100,100,0]:\n'
            ' raise SystemExit(1)\n')
    if fallback:
        code += ('from usage import at_limit\n'
                 'if at_limit(20,80) is not True or at_limit(21,80) is not False or at_limit(0,80) is not True:\n'
                 ' raise SystemExit(1)\n')
    result = subprocess.run([sys.executable, '-c', code], cwd=cwd,
                            env=clean_env(), capture_output=True, timeout=5)
    return {'passed': result.returncode == 0, 'cases': 9 if fallback else 6}


async def codex_probe(cwd, report):
    c = Codex()
    r = report['codex'] = {}
    try:
        r['stage'] = 'initialize'
        await c.open(cwd)
        r['stage'] = 'account'
        a = await c.rpc('account/read', {'refreshToken': False})
        account = a.get('account') or {}
        r['auth'] = {k: account.get(k) for k in ['type', 'planType']}
        if account.get('type') != 'chatgpt':
            raise RuntimeError('Subscription authentication required')
        r['stage'] = 'quota'
        r['quota_before'] = quota_summary(await c.rpc('account/rateLimits/read', {}))
        models = await c.rpc('model/list', {})
        r['available_models'] = [m.get('model') for m in models.get('data', [])]
        r['stage'] = 'thread_start'
        t = await c.rpc('thread/start', {
            'cwd': str(cwd), 'ephemeral': True, 'approvalPolicy': 'never',
            'sandbox': 'workspace-write', 'allowProviderModelFallback': False,
            'developerInstructions': 'This is a tiny integration fixture. Do not delegate, use MCP, network, or modify anything outside this directory.'})
        thread = t['thread']['id']
        r['model'] = t.get('model')
        r['stage'] = 'write'
        start = time.monotonic()
        turn = await c.turn(thread, 'Create usage.py with only used_percent(remaining), returning max(0, min(100, 100-remaining)) for numeric input. No tests or other changes. Finish briefly.')
        r['write_status'] = await c.completed(turn)
        r['write_seconds'] = round(time.monotonic()-start, 3)
        r['verification'] = verify(cwd)
        r['stage'] = 'interrupt'
        # Interrupt an actual provider turn while its local command is writing.
        turn = await c.turn(thread, 'For this cancellation test, run python3 slow_writer.py in the foreground and wait for it. Do not edit any files or launch it detached. Do not retry if interrupted.')
        marker = cwd / 'heartbeat.txt'
        async with asyncio.timeout(45):
            while not marker.exists():
                if turn in c.completed_turns:
                    break
                await asyncio.sleep(.1)
        r['interrupt_worker_started'] = marker.exists()
        start = time.monotonic()
        await c.rpc('turn/interrupt', {'threadId': thread, 'turnId': turn})
        r['interrupt_status'] = await c.completed(turn, 15)
        r['interrupt_seconds'] = round(time.monotonic()-start, 3)
        before = marker.read_bytes() if marker.exists() else None
        await asyncio.sleep(1)
        r['writes_stopped_after_interrupt'] = before is not None and marker.read_bytes() == before
        # An interrupted turn can leave a background terminal running.
        if not r['writes_stopped_after_interrupt']:
            r['background_terminal_cleanup'] = await c.rpc('thread/backgroundTerminals/clean', {'threadId': thread})
            await asyncio.sleep(.5)
            before = marker.read_bytes() if marker.exists() else None
            await asyncio.sleep(1)
            r['writes_stopped_after_terminal_cleanup'] = before is not None and marker.read_bytes() == before
        r['quota_after'] = quota_summary(await c.rpc('account/rateLimits/read', {}))
        r['event_counts'] = dict(c.event_counts)
        r['stage'] = 'complete'
    except Exception as e:
        r['error_type'] = type(e).__name__
        # Exception strings can contain personal paths; retain only type.
    finally:
        if hasattr(c, 'p'):
            r['process_group_gone'] = await c.close()
            if r.get('error_type'):
                r['diagnostics'] = c.stderr.result()
        marker = cwd / 'heartbeat.txt'
        before = marker.read_bytes() if marker.exists() else None
        await asyncio.sleep(.5)
        r['writes_stopped_after_cleanup'] = before is not None and marker.read_bytes() == before


async def agy_probe(cwd, report):
    r = report['gemini'] = {}
    settings_path = Path.home() / '.gemini/antigravity-cli/settings.json'
    settings = json.loads(settings_path.read_text()) if settings_path.exists() else {}
    r['credits_setting'] = settings.get('useG1Credits', 'unset_documented_default_false')
    if settings.get('useG1Credits', False) is not False:
        r['blocked'] = 'Personal credits are not explicitly disabled or default-disabled'
        return
    # No paid env auth and no permission bypass. --sandbox confines shell tools.
    start = time.monotonic()
    p = await asyncio.create_subprocess_exec(
        'agy', '--model', 'gemini-3.8-flash-low', '--sandbox', '--mode', 'accept-edits',
        '--output-format', 'stream-json', '--print-timeout', '75s', '-p',
        'This is a tiny local integration fixture. Do not delegate, use network, run terminal commands, or touch files outside this directory. Read usage.py. Keep used_percent unchanged and add at_limit(remaining, limit) returning used_percent(remaining) >= limit. Only edit usage.py, then finish briefly. Use file tools directly.',
        cwd=cwd, env=clean_env(), start_new_session=True,
        stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.PIPE,
        limit=4*1024*1024)
    errors = asyncio.create_task(diagnostics(p.stderr))
    kinds, tool_names = collections.Counter(), set()
    try:
        async with asyncio.timeout(85):
            while line := await p.stdout.readline():
                try:
                    event = json.loads(line)
                except json.JSONDecodeError:
                    r['non_json_lines'] = r.get('non_json_lines', 0) + 1
                    continue
                kinds[event.get('event', 'unknown')] += 1
                if event.get('event') == 'init':
                    r['init'] = {k: event['init'].get(k) for k in ['model', 'permission_mode']}
                if event.get('event') == 'step_update':
                    s = event['step_update']
                    if s.get('tool_name'):
                        tool_names.add(s['tool_name'])
                if event.get('event') == 'result':
                    result = event['result']
                    r['result'] = {k: result.get(k) for k in ['status', 'duration_seconds', 'num_turns', 'usage']}
            r['exit_code'] = await p.wait()
        r['verification'] = verify(cwd, fallback=True)
    except Exception as e:
        r['error_type'] = type(e).__name__
    finally:
        r['process_group_gone'] = await stop(p)
        await errors
        if not r.get('verification', {}).get('passed'):
            r['diagnostics'] = errors.result()
        r['wall_seconds'] = round(time.monotonic()-start, 3)
        r['event_counts'] = dict(kinds)
        r['tools_seen'] = sorted(tool_names)


async def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--allow-subscription-usage', action='store_true')
    args = parser.parse_args()
    if not args.allow_subscription_usage:
        parser.error('Explicit --allow-subscription-usage required; consumes real quota')
    root = Path(__file__).resolve().parents[2]
    stamp = dt.datetime.now(dt.timezone.utc).strftime('%Y%m%dT%H%M%SZ')
    cwd = root / '.probe-runs' / stamp
    cwd.mkdir(parents=True)
    subprocess.run(['git', 'init', '-q', str(cwd)], check=True)
    (cwd / 'slow_writer.py').write_text(
        'import time\nfor i in range(120):\n'
        ' with open("heartbeat.txt", "a") as f: f.write(str(i)+"\\n")\n'
        ' time.sleep(.25)\n')
    report = {'observed_at': stamp, 'scope': 'Live subscription fixture; manual cancellation trigger, no real quota exhaustion',
              'claude': {'status': 'not_tested', 'reason': 'User has no Claude subscription'}}
    await codex_probe(cwd, report)
    c = report['codex']
    # Handoff cannot start until the old process group and fixture writes stopped.
    if c.get('process_group_gone') and c.get('writes_stopped_after_cleanup') and c.get('verification', {}).get('passed'):
        await agy_probe(cwd, report)
    else:
        report['gemini'] = {'status': 'blocked_by_codex_handoff_precondition'}
    (cwd / 'result.json').write_text(json.dumps(report, indent=2) + '\n')
    print(json.dumps(report, indent=2), flush=True)


if __name__ == '__main__':
    asyncio.run(main())
