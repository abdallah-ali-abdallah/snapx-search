"""Optional, observable OpenAI-compatible embedding endpoint preflight."""
import json
import math
import time
from urllib.parse import urlsplit, urlunsplit
from urllib.request import Request, build_opener, ProxyHandler


def safe_url(url):
    parts = urlsplit(url)
    host = parts.hostname or ''
    if ':' in host and not host.startswith('['):
        host = '[' + host + ']'
    if parts.port:
        host += ':' + str(parts.port)
    return urlunsplit((parts.scheme, host, parts.path, '', ''))


def observe(url, model, timeout=180, api_key=None):
    """Observe only the requested model and validate one text vector; do not store it."""
    if not url or not model:
        raise ValueError('endpoint preflight needs SNAPX_EMBED_URL and SNAPX_EMBED_MODEL')
    parts = urlsplit(url)
    if parts.scheme not in ('http', 'https') or not parts.hostname:
        raise ValueError('embedding endpoint must be an HTTP(S) URL')
    models_path = parts.path.rsplit('/', 1)[0] + '/models'
    models_url = urlunsplit((parts.scheme,parts.netloc,models_path,'',''))
    opener = build_opener(ProxyHandler({}))
    headers = {'Content-Type':'application/json'}
    if api_key:
        headers['Authorization'] = 'Bearer ' + api_key
    result = {'endpoint':safe_url(url), 'requested_model':model, 'model_metadata':None,
              'metadata_status':'unknown', 'revision':'unknown', 'dtype':'unknown'}
    start = time.perf_counter()
    try:
        with opener.open(Request(models_url, headers=headers), timeout=timeout) as response:
            data = json.load(response)
        matches = [row for row in data.get('data', []) if isinstance(row, dict) and row.get('id') == model]
        if matches:
            result['model_metadata'] = matches[0]
            result['metadata_status'] = 'observed'
            # Only explicit provider fields count as revision or dtype evidence.
            for key in ('revision', 'dtype'):
                if isinstance(matches[0].get(key), str): result[key] = matches[0][key]
        else:
            result['metadata_status'] = 'requested_model_not_listed'
    except Exception as exc:
        # Metadata endpoints can be absent; the actual embedding check remains mandatory.
        result['metadata_status'] = 'unavailable:' + type(exc).__name__
    request = Request(url, data=json.dumps({'model':model, 'input':['Snapx benchmark preflight']}).encode(), headers=headers, method='POST')
    with opener.open(request, timeout=timeout) as response:
        reply = json.load(response)
    rows = reply.get('data', [])
    if not isinstance(rows, list) or len(rows) != 1 or not isinstance(rows[0], dict):
        raise ValueError('endpoint did not return exactly one embedding')
    vector = rows[0].get('embedding')
    if not isinstance(vector, list) or len(vector) != 768 or not all(isinstance(x, (float,int)) and not isinstance(x,bool) and math.isfinite(x) for x in vector):
        raise ValueError('endpoint returned a non-finite or non-768-dimensional embedding')
    norm = math.sqrt(sum(x*x for x in vector))
    if not math.isfinite(norm) or norm == 0:
        raise ValueError('endpoint returned a zero or invalid embedding norm')
    result.update(dimension=len(vector), norm=norm, response_model=reply.get('model'), preflight_ms=(time.perf_counter()-start)*1000)
    return result
