"""SQLite persistence for benchmark corpus and observations."""
from contextlib import closing
import hashlib
import json
import sqlite3


def encode(value):
    return json.dumps(value, ensure_ascii=False, sort_keys=True, separators=(',', ':'))


def logical_index(path):
    """Hash searchable index content independently of SQLite page layout."""
    digest = hashlib.sha256()
    tables = (
        'select id,path,kind,size,mtime,state,info from files order by id',
        'select id,file,kind,modality,loc,loc_end,excerpt,hex(vec) from segments order by id',
        'select rowid,name,body,original from fts order by rowid',
        "select key,value from meta where key in ('vector_source','fingerprint') order by key",
    )
    with closing(sqlite3.connect(path.resolve().as_uri() + '?mode=ro', uri=True)) as db:
        if db.execute("select count(*) from files where state!='done'").fetchone()[0]:
            raise ValueError('unfinished indexed files')
        for sql in tables:
            for row in db.execute(sql):
                digest.update(json.dumps(row, ensure_ascii=False).encode())
                digest.update(b'\n')
    return digest.hexdigest()


def corpus_db(path, suite):
    db = sqlite3.connect(path)
    db.executescript('''CREATE TABLE IF NOT EXISTS metadata(key TEXT PRIMARY KEY, value TEXT NOT NULL);
    CREATE TABLE IF NOT EXISTS assets(id TEXT PRIMARY KEY, path TEXT NOT NULL, modality TEXT, language TEXT, sha256 TEXT, family_id TEXT, source TEXT, metadata TEXT, raw_json TEXT);
    CREATE TABLE IF NOT EXISTS intents(id TEXT PRIMARY KEY);
    CREATE TABLE IF NOT EXISTS queries(id TEXT PRIMARY KEY, intent_id TEXT, text TEXT, language TEXT, track TEXT, behavior TEXT, tags TEXT, context TEXT, raw_json TEXT);
    CREATE TABLE IF NOT EXISTS qrels(query_id TEXT, asset_id TEXT, grade INTEGER, locator TEXT, PRIMARY KEY(query_id,asset_id,locator));''')
    with db:
        for table in ('metadata', 'assets', 'intents', 'queries', 'qrels'):
            db.execute('DELETE FROM ' + table)
        db.executemany('INSERT INTO metadata VALUES (?,?)', [(k, encode(v)) for k,v in suite.items() if k not in ('assets','queries')])
        for a in suite['assets']:
            db.execute('INSERT INTO assets VALUES (?,?,?,?,?,?,?,?,?)', (a['id'], a['path'], a.get('modality'), a.get('language'), a['sha256'], a.get('family_id'), a.get('source'), encode(a.get('metadata',{})), encode(a)))
        for q in suite['queries']:
            db.execute('INSERT OR IGNORE INTO intents VALUES (?)', (q['intent_id'],))
            db.execute('INSERT INTO queries VALUES (?,?,?,?,?,?,?,?,?)', (q['id'],q['intent_id'],q['text'],q['language'],q['track'],q['behavior'],encode(q.get('tags',[])),encode(q.get('context',{})),encode(q)))
            for rel in q['qrels']:
                db.execute('INSERT INTO qrels VALUES (?,?,?,?)', (q['id'],rel['asset_id'],rel['grade'],encode(rel.get('locator',{}))))
    db.close()


def runs_db(path):
    db = sqlite3.connect(path)
    db.executescript('''PRAGMA journal_mode=WAL;
    CREATE TABLE IF NOT EXISTS systems(id TEXT PRIMARY KEY, config_json TEXT NOT NULL);
    CREATE TABLE IF NOT EXISTS runs(id TEXT PRIMARY KEY, fingerprint TEXT NOT NULL, system_id TEXT NOT NULL, started TEXT NOT NULL, finished TEXT, status TEXT NOT NULL, indexing_ms REAL, info_json TEXT NOT NULL);
    CREATE TABLE IF NOT EXISTS results(run_id TEXT NOT NULL, query_id TEXT NOT NULL, repetition INTEGER NOT NULL, cache_condition TEXT NOT NULL, status TEXT NOT NULL, latency_ms REAL, error TEXT, reply_json TEXT, PRIMARY KEY(run_id,query_id,repetition));
    CREATE TABLE IF NOT EXISTS hits(run_id TEXT NOT NULL, query_id TEXT NOT NULL, repetition INTEGER NOT NULL, rank INTEGER NOT NULL, raw_json TEXT NOT NULL, PRIMARY KEY(run_id,query_id,repetition,rank));''')
    return db
