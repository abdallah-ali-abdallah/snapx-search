"""Turn a frozen benchmark manifest into a name-lane harness input."""
import json
import sys
from pathlib import Path
suite=json.loads(Path(sys.argv[1]).read_text())
Path(sys.argv[2]).write_text(json.dumps([
    {'query': q['text'], 'id': q['id'], 'expected': None, 'class': 'replay'}
    for q in suite['queries']
], ensure_ascii=False, indent=2))
