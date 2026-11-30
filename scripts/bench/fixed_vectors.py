"""Private fixed-vector ingest fixture for lexical benchmarks without a model."""

from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import threading

DIMENSION = 768
MODEL = 'snapx-benchmark-fixed-vector'
VECTOR = [1.0] + [0.0] * (DIMENSION - 1)


class Handler(BaseHTTPRequestHandler):
    def log_message(self, _format, *_args):
        pass

    def do_POST(self):
        if self.path != '/v1/embeddings':
            self.send_error(404)
            return
        try:
            size = int(self.headers['Content-Length'])
            if size < 0 or size > 128 * 1024 * 1024:
                raise ValueError('unexpected request size')
            inputs = json.loads(self.rfile.read(size))['input']
            if not isinstance(inputs, list):
                raise ValueError('expected an input batch')
        except (KeyError, ValueError, TypeError):
            self.send_error(400)
            return
        response = json.dumps({'data':[{'index':i, 'embedding':VECTOR} for i in range(len(inputs))]}).encode()
        self.send_response(200)
        self.send_header('Content-Type', 'application/json')
        self.send_header('Content-Length', str(len(response)))
        self.end_headers()
        self.wfile.write(response)


@contextmanager
def indexing_environment(environment):
    with ThreadingHTTPServer(('127.0.0.1', 0), Handler) as server:
        thread = threading.Thread(target=server.serve_forever, kwargs={'poll_interval':.05}, daemon=True)
        thread.start()
        try:
            yield dict(environment, SNAPX_EMBED_URL=f'http://127.0.0.1:{server.server_port}/v1/embeddings',
                       SNAPX_EMBED_MODEL=MODEL)
        finally:
            server.shutdown()
            thread.join()
