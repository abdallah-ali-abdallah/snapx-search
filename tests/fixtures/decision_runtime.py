#!/usr/bin/python3
"""Synthetic HTTP runtime fixture. Never imports/loads an ML model."""
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

mode = Path(__file__).stem.removeprefix('runtime-')
args = sys.argv[1:]
def arg(key): return args[args.index(key)+1]
model = Path(arg('--model'))
port = int(arg('--port'))
alias = arg('--alias')
counter = model.with_suffix('.starts')
starts = int(counter.read_text())+1 if counter.exists() else 1
counter.write_text(str(starts))
model.with_suffix('.argv').write_text(json.dumps(args))
if mode == 'portconflict' and starts < 3:
    print('bind failed: address already in use', file=sys.stderr, flush=True)
    sys.exit(48)
if mode == 'fail':
    sys.exit(9)
if mode == 'child':
    child = subprocess.Popen(['/usr/bin/python3', '-c', 'import signal,time;signal.signal(signal.SIGTERM,signal.SIG_IGN);time.sleep(1000)'])
    model.with_suffix('.child').write_text(str(child.pid))
if mode == 'logs':
    for i in range(100): print('normal runtime diagnostic '+str(i), file=sys.stderr)
    print('x'*20000, file=sys.stderr)
    print('Authorization: Bearer SUPERSECRET', file=sys.stderr)
    print('prompt: PRIVATE_QUERY', file=sys.stderr, flush=True)
    threading.Timer(.25, lambda: print('POST_READY_PRIVATE_QUERY', file=sys.stderr, flush=True)).start()
if mode == 'crash' and starts == 1:
    threading.Timer(.35, lambda: os._exit(9)).start()
health_calls = 0
class Handler(BaseHTTPRequestHandler):
    def log_message(self, *args): pass
    def do_GET(self):
        global health_calls
        if self.path == '/health':
            health_calls += 1
            if mode == 'slow': time.sleep(.4)
            if mode == 'ready503' and health_calls < 3:
                self.send_response(503); self.end_headers(); self.wfile.write(b'{"status":"loading"}'); return
            self.send_response(200)
            self.end_headers()
            self.wfile.write(b'OK' if mode == 'plain' else b'{"status":"ok"}')
        elif self.path == '/v1/models':
            self.send_response(200); self.end_headers()
            self.wfile.write(json.dumps({'data':[{'id':'wrong' if mode=='wrongalias' else alias}]}).encode())
        else:
            self.send_response(404); self.end_headers()
server = ThreadingHTTPServer(('127.0.0.1',port),Handler)
server.daemon_threads = True
server.serve_forever()
