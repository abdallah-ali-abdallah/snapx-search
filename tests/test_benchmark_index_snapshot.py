from contextlib import closing
import json
from pathlib import Path
import sqlite3
import os
import sys
from tempfile import TemporaryDirectory
import unittest

from scripts.bench.runner import Server, copy_benchmark_index, digest


class FrozenIndexTests(unittest.TestCase):
    def test_host_events_and_provisional_rows_do_not_finish_the_measured_request(self):
        program = """import json, sys
for line in sys.stdin:
    req = json.loads(line)
    for reply in [{'event':'location_index_updated'}, {'id':req['id'],'provisional':True,'hits':[]},
                  {'id':req['id'],'hits':[req['query']]}]:
        print(json.dumps(reply), flush=True)
"""
        with TemporaryDirectory() as tmp:
            server = Server([sys.executable, '-u', '-c', program], os.environ,
                            Path(tmp)/'host.log', timeout=2)
            try:
                for query in ('one', 'two'):
                    reply, _ = server.request({'op':'search', 'id':1, 'query':query})
                    self.assertEqual(reply['hits'], [query])
            finally:
                server.close()

    def test_committed_wal_rows_are_copied_and_the_source_stays_independent(self):
        with TemporaryDirectory() as temp:
            root = Path(temp)
            suite = root / 'suite.json'
            suite.write_text('{}')
            database = root / 'run/private-index/index.sqlite'
            database.parent.mkdir(parents=True)
            info = {'suite_sha256': digest(suite), 'suite_root': str(root),
                    'system': {'index_fixed_vectors': True}}
            with closing(sqlite3.connect(root / 'run/runs.sqlite')) as run, run:
                run.execute('CREATE TABLE runs (id, status, info_json)')
                run.execute('INSERT INTO runs VALUES (?, ?, ?)', ('baseline', 'completed', json.dumps(info)))
            with closing(sqlite3.connect(database)) as source:
                source.execute('PRAGMA journal_mode=WAL')
                source.execute('CREATE TABLE files (path)')
                source.execute("INSERT INTO files VALUES ('a.pdf')")
                source.commit()
                with self.assertRaisesRegex(ValueError, 'lexical'):
                    copy_benchmark_index(database, root / 'reject', suite, 'hybrid')
                copied = root / 'copy.sqlite'
                reference = copy_benchmark_index(database, copied, suite, 'lexical')
                self.assertEqual(reference['sqlite_sha256'], digest(copied))
                with closing(sqlite3.connect(copied)) as target, target:
                    self.assertEqual(target.execute('SELECT path FROM files').fetchone(), ('a.pdf',))
                    target.execute('DELETE FROM files')
                self.assertEqual(source.execute('SELECT count(*) FROM files').fetchone(), (1,))
                suite.write_text('{"profile":"different"}')
                with self.assertRaisesRegex(ValueError, 'manifest'):
                    copy_benchmark_index(database, root / 'different', suite, 'lexical')


if __name__ == '__main__':
    unittest.main()
