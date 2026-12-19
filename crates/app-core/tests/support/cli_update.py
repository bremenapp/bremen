"""Local peer for the official self-update command; never contacts a service."""
from pathlib import Path
import sys, time
root = Path(__file__).parent
with (root/'update-invocations').open('a') as log:
    log.write('update\n')
mode = (root/'update-mode').read_text() if (root/'update-mode').exists() else ''
print('Checking for updates.', flush=True)
print('Updater stderr.', file=sys.stderr, flush=True)
(root/'update-ready').touch()
if mode == 'wait':
    while not (root/'update-release').exists():
        time.sleep(.02)
if mode == 'child':
    import subprocess
    subprocess.Popen([sys.executable, '-c', "import time;from pathlib import Path;p=Path(__import__('sys').argv[1]);\nwhile True:p.write_text(str(time.time_ns()));time.sleep(.01)", str(root/'update-writes')])
    while True:
        time.sleep(.02)
if mode == 'large':
    print('x' * 100000, flush=True)
if mode == 'fail':
    print('This installation cannot update itself.', file=sys.stderr, flush=True)
    sys.exit(7)
(root/'mode').write_text('handoff')
print('Update complete.', flush=True)
