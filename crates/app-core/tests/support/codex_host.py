#!/usr/bin/python3
# A framed protocol peer. It never evaluates code or contacts a model.
import json, os, struct, sys, time
from pathlib import Path
root = Path(__file__).parent
(root / 'host-pid').write_text(str(os.getpid()))
mode = (root / 'host-mode').read_text() if (root / 'host-mode').exists() else ''
if mode == 'exit': sys.exit(1)
if mode == 'hang': time.sleep(60)
length = struct.unpack('<I', sys.stdin.buffer.read(4))[0]
hello = json.loads(sys.stdin.buffer.read(length))
assert hello == {'type':'connection/hello', 'supportedVersions':[1], 'requiredCapabilities':[], 'optionalCapabilities':[]}
reply = json.dumps({'type':'connection/ready','selectedVersion':2 if mode == 'wrong-version' else 1,'capabilities':[]}).encode()
if mode == 'oversized': sys.stdout.buffer.write(struct.pack('<I', 1024*1024))
elif mode == 'partial': sys.stdout.buffer.write(struct.pack('<I', len(reply)) + reply[:2])
else: sys.stdout.buffer.write(struct.pack('<I', len(reply)) + reply)
sys.stdout.buffer.flush()
time.sleep(60)
