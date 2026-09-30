"""Opt-in task-owned state proof. Separate prepare/resume OS processes share SQLite.

The bounded fixture is not a production adapter, quota monitor or general sandbox.
"""
import argparse
import asyncio
import hashlib
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import time

from live import Codex, clean_env, diagnostics, stop, verify


REQUEST = ('Create usage.py: used_percent(remaining) clamps 100-remaining to [0,100]; '
           'at_limit(remaining, limit) returns the boolean used_percent(remaining) >= limit.')


def now():
    return time.time_ns() // 1_000_000


def tokens(data, keys):
    # Unknown or malformed counters stay unknown, never become zero.
    return {dest: data.get(src) if type(data.get(src)) is int and data[src] >= 0 else None
            for dest, src in keys.items()}


class Journal:
    def __init__(self, path):
        self.db = sqlite3.connect(path)
        self.db.row_factory = sqlite3.Row
        self.db.execute('PRAGMA journal_mode=WAL')
        self.db.execute('PRAGMA foreign_keys=ON')
        self.db.executescript('''
          CREATE TABLE IF NOT EXISTS task (
            id INTEGER PRIMARY KEY CHECK(id=1), request TEXT NOT NULL,
            checkpoint TEXT, state TEXT NOT NULL);
          CREATE TABLE IF NOT EXISTS attempt (
            id INTEGER PRIMARY KEY, provider TEXT NOT NULL, model TEXT,
            role TEXT NOT NULL, status TEXT NOT NULL, started_ms INTEGER NOT NULL,
            ended_ms INTEGER, event_seq INTEGER NOT NULL DEFAULT 0,
            usage TEXT, safe INTEGER NOT NULL DEFAULT 0, reason TEXT,
            previous_id INTEGER, previous_seq INTEGER,
            FOREIGN KEY(previous_id) REFERENCES attempt(id));
          CREATE TABLE IF NOT EXISTS checkpoint (
            attempt_id INTEGER PRIMARY KEY REFERENCES attempt(id),
            payload TEXT NOT NULL);
        ''')
        with self.db:
            self.db.execute("INSERT OR IGNORE INTO task VALUES(1,?,NULL,'ready')", (REQUEST,))

    def task(self):
        return dict(self.db.execute('SELECT * FROM task').fetchone())

    def begin(self, provider, reason):
        with self.db:
            # Serializes competing resumptions across processes, not just one UI.
            self.db.execute('BEGIN IMMEDIATE')
            prior = self.db.execute('SELECT * FROM attempt ORDER BY id DESC LIMIT 1').fetchone()
            if prior and not prior['safe']:
                raise RuntimeError('Previous writer termination is unconfirmed; reconciliation required')
            if self.task()['state'] == 'completed':
                raise RuntimeError('Task already completed')
            ident = self.db.execute('''INSERT INTO attempt
                (provider,role,status,started_ms,reason,previous_id,previous_seq)
                VALUES(?,'orchestrator+executor','running',?,?,?,?)''',
                (provider, now(), reason, prior['id'] if prior else None,
                 prior['event_seq'] if prior else None)).lastrowid
            self.db.execute("UPDATE task SET state='running' WHERE id=1")
            return ident

    def observe(self, ident, model=None, usage=None):
        with self.db:
            self.db.execute('''UPDATE attempt SET event_seq=event_seq+1,
                model=COALESCE(?,model),usage=COALESCE(?,usage) WHERE id=? AND status='running' ''',
                (model, json.dumps(usage) if usage is not None else None, ident))

    def finish(self, ident, status, safe, checkpoint):
        with self.db:
            changed = self.db.execute('''UPDATE attempt SET status=?,safe=?,ended_ms=?
                WHERE id=? AND status='running' ''', (status, int(safe), now(), ident)).rowcount
            if changed != 1:
                raise RuntimeError('Attempt is not active')
            self.db.execute('INSERT INTO checkpoint VALUES(?,?)',
                            (ident, json.dumps(checkpoint)))
            state = 'completed' if status == 'completed' and safe else 'paused'
            self.db.execute('UPDATE task SET state=?,checkpoint=? WHERE id=1',
                            (state, json.dumps(checkpoint)))

    def report(self):
        runs = [dict(row) for row in self.db.execute('SELECT * FROM attempt ORDER BY id')]
        for run in runs:
            run['usage'] = json.loads(run['usage']) if run['usage'] else None
            saved = self.db.execute('SELECT payload FROM checkpoint WHERE attempt_id=?',
                                    (run['id'],)).fetchone()
            run['checkpoint'] = json.loads(saved['payload']) if saved else None
            run['cost'] = {'amount': None, 'currency': 'USD',
                           'basis': 'subscription; monetary cost not reported'}
        return {'task': self.task(), 'attempts': runs,
                'scope': 'bounded live fixture; injected switch, no real quota exhaustion'}


def checkpoint(workspace):
    file = workspace / 'usage.py'
    base, full = verify(workspace), verify(workspace, True)
    return {'request': REQUEST, 'file': 'usage.py',
            'sha256': hashlib.sha256(file.read_bytes()).hexdigest() if file.exists() else None,
            'base_check': base, 'full_check': full,
            'remaining': [] if full['passed'] else ['Finish behavior that fails independent checks.']}


async def codex_prepare(journal, workspace, binary):
    ident = journal.begin('codex', 'initial assignment')

    def observe(method, params):
        if method not in {'thread/tokenUsage/updated', 'item/completed', 'turn/completed',
                          'turn/plan/updated', 'turn/diff/updated'}:
            return
        usage = None
        if method == 'thread/tokenUsage/updated':
            usage = tokens(params.get('tokenUsage', {}).get('total', {}), {
                'input': 'inputTokens', 'output': 'outputTokens', 'total': 'totalTokens',
                'cached_input': 'cachedInputTokens', 'reasoning_output': 'reasoningOutputTokens'})
        journal.observe(ident, usage=usage)

    c = Codex(binary, observe)
    safe, status = False, 'failed'
    evidence = {}
    try:
        await c.open(workspace)
        account = (await c.rpc('account/read', {'refreshToken': False})).get('account') or {}
        if account.get('type') != 'chatgpt':
            raise RuntimeError('ChatGPT subscription required')
        started = await c.rpc('thread/start', {
            'cwd': str(workspace), 'ephemeral': True, 'approvalPolicy': 'never',
            'sandbox': 'workspace-write', 'allowProviderModelFallback': False,
            'developerInstructions': 'Bounded integration fixture. No delegation, MCP, network, or files outside this directory.'})
        journal.observe(ident, model=started.get('model'))
        thread = started['thread']['id']
        turn = await c.turn(thread, REQUEST + ' You own planning and implementation for this stage. '
                            'Implement only used_percent now. Leave at_limit for the replacement orchestrator. '
                            'Only edit usage.py. Finish briefly.')
        if await c.completed(turn) != 'completed' or not verify(workspace)['passed']:
            raise RuntimeError('First stage verification failed')
        # Persist independently measured progress before the next call can stop.
        with journal.db:
            journal.db.execute('UPDATE task SET checkpoint=? WHERE id=1',
                               (json.dumps(checkpoint(workspace)),))
        turn = await c.turn(thread, 'Run python3 slow_writer.py in the foreground and wait. '
                            'This is a finite cancellation fixture. Do not edit, detach or retry.')
        marker = workspace / 'heartbeat.txt'
        async with asyncio.timeout(45):
            while not marker.exists():
                if turn in c.completed_turns:
                    raise RuntimeError('Cancellation fixture did not start')
                await asyncio.sleep(.1)
        await c.rpc('turn/interrupt', {'threadId': thread, 'turnId': turn})
        evidence['interrupt_status'] = await c.completed(turn, 15)
        await c.rpc('thread/backgroundTerminals/clean', {'threadId': thread})
        status = 'interrupted'
    except Exception as exc:
        evidence['error_type'] = type(exc).__name__
    finally:
        if hasattr(c, 'p'):
            evidence['process_group_gone'] = await c.close()
        before = {p.name: p.read_bytes() for p in workspace.glob('*.py')}
        marker = workspace / 'heartbeat.txt'
        before['heartbeat.txt'] = marker.read_bytes() if marker.exists() else None
        await asyncio.sleep(1)
        after = {p.name: p.read_bytes() for p in workspace.glob('*.py')}
        after['heartbeat.txt'] = marker.read_bytes() if marker.exists() else None
        evidence['bounded_fixture_unchanged'] = before == after
        safe = bool(evidence.get('process_group_gone') and before == after
                    and evidence.get('interrupt_status') == 'interrupted')
        saved = checkpoint(workspace)
        saved['stop_evidence'] = evidence
        journal.finish(ident, status, safe, saved)
    return safe and status == 'interrupted'


async def gemini_resume(journal, workspace, binary):
    saved = json.loads(journal.task()['checkpoint'] or '{}')
    if not saved.get('base_check', {}).get('passed'):
        raise RuntimeError('No verified partial checkpoint')
    if saved.get('sha256') != checkpoint(workspace)['sha256']:
        raise RuntimeError('Workspace changed since checkpoint; reconciliation required')
    settings_file = Path.home() / '.gemini/antigravity-cli/settings.json'
    settings = json.loads(settings_file.read_text()) if settings_file.exists() else {}
    if settings.get('useG1Credits', False) is not False:
        raise RuntimeError('Credits are enabled or unknown')
    ident = journal.begin('antigravity', 'injected quota boundary; new process and replacement orchestrator')
    process, stderr, safe, status = None, None, False, 'failed'
    evidence = {}
    try:
        process = await asyncio.create_subprocess_exec(
            binary, '--model', 'gemini-3.8-flash-low', '--sandbox', '--mode', 'accept-edits',
            '--output-format', 'stream-json', '--print-timeout', '75s', '-p',
            'You are the replacement orchestrator and implementer for a bounded fixture. '
            'Your only prior context is this task checkpoint and the current file. '
            'Decide the remaining implementation and complete the request. Only edit usage.py; '
            'use file tools, no terminal, network, delegation or outside files. '
            'Preserve correct existing behavior. Checkpoint: ' + json.dumps(saved),
            cwd=workspace, env=clean_env(), start_new_session=True,
            stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.PIPE, limit=4*1024*1024)
        stderr = asyncio.create_task(diagnostics(process.stderr))
        async with asyncio.timeout(85):
            while line := await process.stdout.readline():
                try:
                    event = json.loads(line)
                except json.JSONDecodeError:
                    continue
                kind = event.get('event')
                usage, model = None, None
                if kind == 'init':
                    model = event.get('init', {}).get('model')
                if kind == 'result':
                    result = event.get('result', {})
                    evidence['provider_status'] = result.get('status')
                    usage = tokens(result.get('usage') or {}, {
                        'input': 'input_tokens', 'output': 'output_tokens', 'total': 'total_tokens',
                        'cached_input': 'cache_read_tokens', 'reasoning_output': 'thinking_tokens'})
                journal.observe(ident, model=model, usage=usage)
            evidence['exit_code'] = await process.wait()
        if evidence.get('provider_status') == 'SUCCESS' and evidence['exit_code'] == 0:
            status = 'completed' if verify(workspace, True)['passed'] else 'verification_failed'
    except Exception as exc:
        evidence['error_type'] = type(exc).__name__
    finally:
        if process:
            safe = await stop(process)
            await stderr
        saved = checkpoint(workspace)
        saved['stop_evidence'] = {'process_group_gone': safe, **evidence}
        if status == 'completed' and not saved['full_check']['passed']:
            status = 'verification_failed'
        journal.finish(ident, status, safe, saved)
    return safe and status == 'completed'


async def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('phase', choices=['prepare', 'resume', 'report'])
    parser.add_argument('--run-dir', type=Path, required=True)
    parser.add_argument('--allow-subscription-usage', action='store_true')
    parser.add_argument('--codex-bin', default='codex')
    parser.add_argument('--agy-bin', default='agy')
    parser.add_argument('--crash-after-checkpoint', action='store_true')
    args = parser.parse_args()
    if args.phase != 'report' and not args.allow_subscription_usage:
        parser.error('--allow-subscription-usage is required for live calls')
    root = args.run_dir.resolve()
    if args.phase == 'prepare':
        root.mkdir(parents=True, exist_ok=False)
        workspace = root / 'workspace'
        workspace.mkdir()
        subprocess.run(['git', 'init', '-q', str(workspace)], check=True)
        (workspace / 'slow_writer.py').write_text('import time\nfor i in range(120):\n'
            ' with open("heartbeat.txt", "a") as f: f.write(str(i)+"\\n")\n time.sleep(.25)\n')
    elif not (root / 'journal.sqlite').is_file():
        parser.error('An existing journal is required')
    journal = Journal(root / 'journal.sqlite')
    success, error_type = True, None
    try:
        if args.phase == 'prepare':
            success = await codex_prepare(journal, root / 'workspace', args.codex_bin)
        elif args.phase == 'resume':
            success = await gemini_resume(journal, root / 'workspace', args.agy_bin)
    except Exception as exc:
        success, error_type = False, type(exc).__name__
    report = journal.report()
    if error_type:
        report['error_type'] = error_type
    (root / 'result.json').write_text(json.dumps(report, indent=2) + '\n')
    print(json.dumps(report, indent=2), flush=True)
    if args.crash_after_checkpoint and success and args.phase == 'prepare':
        os._exit(86)  # Deliberate crash after durable checkpoint and writer cleanup.
    journal.db.close()
    raise SystemExit(0 if success else 1)


if __name__ == '__main__':
    asyncio.run(main())
