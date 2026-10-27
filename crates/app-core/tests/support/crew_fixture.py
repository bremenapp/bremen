"""Scripted role calls through each provider's real host-tool protocol."""
import json
import sqlite3
from pathlib import Path

def plan(base):
    db = sqlite3.connect('file:' + str(base / 'tasks.sqlite') + '?mode=ro', uri=True)
    attempt = json.loads(db.execute('SELECT data FROM attempts ORDER BY id DESC LIMIT 1').fetchone()[0])
    role = attempt['assignment']['role']
    index = db.execute("SELECT count(*) FROM attempts WHERE json_extract(data,'$.assignment.role')=?", (role,)).fetchone()[0] - 1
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
