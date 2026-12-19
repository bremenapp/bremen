#!/usr/bin/python3 -S
# An HTTP/2 gRPC peer for the code-mode host handshake. It answers only
# OpenSession with SessionOpened and never evaluates code or contacts a model.
import os, struct, sys, time
from pathlib import Path
root = Path(__file__).parent
(root / 'host-pid').write_text(str(os.getpid()))
mode = (root / 'host-mode').read_text() if (root / 'host-mode').exists() else ''
if mode == 'exit': sys.exit(1)
if mode == 'hang': time.sleep(60)
out, inp = sys.stdout.buffer, sys.stdin.buffer
def header(length, kind, flags, stream):
    return struct.pack('>IBBI', length, kind, flags, stream)[1:]
def frame(kind, flags, stream, payload=b''):
    return header(len(payload), kind, flags, stream) + payload
# The host speaks first, as the real one does.
out.write(frame(4, 0, 0)); out.flush()
assert inp.read(24) == b'PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n'
headers = b''
while True:
    length, kind, flags, stream = struct.unpack('>IBBI', b'\0' + inp.read(9))
    payload = inp.read(length)
    if kind == 1: headers += payload
    if stream == 1 and flags & 1: break
# The client writes the path as a plain literal, so the service version is visible here.
assert b'/codex.code_mode.v1.CodeModeHost/OpenSession' in headers, headers
session = b'session-1'
opened = b'\x0a' + bytes([len(session)]) + session
event = b'\x0a' + bytes([len(opened)]) + opened
message = b'\0' + struct.pack('>I', len(event)) + event
# 0x88 is the indexed `:status 200`; the client does not decode headers.
if mode == 'wrong-version': out.write(frame(1, 0x5, 1, b'\x88'))
elif mode == 'oversized': out.write(frame(1, 0x4, 1, b'\x88') + header(1024*1024, 0, 0, 1))
elif mode == 'partial': out.write(frame(1, 0x4, 1, b'\x88') + frame(0, 0, 1, message)[:-2])
else: out.write(frame(1, 0x4, 1, b'\x88') + frame(0, 0, 1, message))
out.flush()
time.sleep(60)
