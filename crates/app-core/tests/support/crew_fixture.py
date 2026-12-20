"""Scripted role calls through each provider's real host-tool protocol."""
import json
import os
import sqlite3
import sys
import time
from pathlib import Path

def own_attempt(db):
    """This process's attempt: roles run in parallel, so the newest attempt
    may belong to another process. The supervisor records the group leader."""
    group = os.getpgid(0)
    for (data,) in db.execute("SELECT a.data FROM processes p JOIN attempts a ON a.id=p.attempt_id WHERE json_extract(p.data,'$.leader.pid')=? ORDER BY a.id DESC", (group,)):
        return json.loads(data)
    return json.loads(db.execute('SELECT data FROM attempts ORDER BY id DESC LIMIT 1').fetchone()[0])

def plan(base):
    db = sqlite3.connect('file:' + str(base / 'tasks.sqlite') + '?mode=ro', uri=True)
    attempt = own_attempt(db)
    role = attempt['assignment']['role']
    index = db.execute("SELECT count(*) FROM attempts WHERE json_extract(data,'$.assignment.role')=? AND id<=?", (role, attempt['id'])).fetchone()[0] - 1
    db.close()
    rows = json.loads((base / 'crew-workflow.json').read_text())[role]
    return rows[min(index, len(rows)-1)]

def record(base, result):
    with (base / 'crew-results').open('a') as stream:
        stream.write(json.dumps(result) + '\n')


def record_input(base, plan, text):
    if not plan.get('record_input'): return
    with (base / 'crew-inputs').open('a') as stream:
        stream.write(json.dumps(text) + '\n')


def outside_edit(plan):
    """Changes a file the way the user would outside Bremen: no tool call,
    so nothing tells the host which execution, if any, made the change."""
    edit = plan.get('outside_edit')
    if edit: Path(edit['path']).write_text(edit['content'])


def hold(base, plan):
    """Keeps the turn quiet, writing nothing, until the test creates the file
    the row names. The same path with a `.held` suffix tells the test the
    hold began."""
    gate = plan.get('hold')
    if not gate: return
    gate = base / gate
    gate.with_suffix('.held').touch()
    while not gate.exists(): time.sleep(.001)


def leave_process(base, plan):
    """Ends the CLI mid-turn and leaves a detached process in the folder the
    row names."""
    folder = plan.get('leave_process')
    if not folder: return
    import subprocess
    left = subprocess.Popen(['/bin/sleep', '60'], cwd=folder, start_new_session=True,
        stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    (base / 'left-process').write_text(str(left.pid))
    sys.exit(1)
