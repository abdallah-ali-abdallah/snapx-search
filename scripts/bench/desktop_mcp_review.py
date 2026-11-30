"""Reproduce MCP retention, cancellation, and parent-exit behavior on disposable indexes.

Usage: python3 scripts/bench/desktop_mcp_review.py /absolute/path/to/snapx
Build with --no-default-features for the same keyword-only review conditions.
The probe never edits the user's profile. Signals target only processes it starts.
Output is a JSON observation, not a release acceptance gate. RSS is reported in KiB.
"""
import hashlib
import fcntl
import json
import os
from pathlib import Path
import queue
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time

BINARY = Path(sys.argv[1]).resolve()
EXPECT_FIXED = "--expect-fixed" in sys.argv[2:]
REPORT = {"platform": sys.platform, "binary": str(BINARY), "sha256": hashlib.sha256(BINARY.read_bytes()).hexdigest(), "cases": []}

def children(pid):
    rows = subprocess.check_output(["ps", "-axo", "pid=,ppid="], text=True)
    return [int(a) for a, b in (line.split() for line in rows.splitlines()) if int(b) == pid]

def alive(pid):
    try:
        os.kill(pid, 0)
        status = subprocess.check_output(["ps", "-o", "stat=", "-p", str(pid)], text=True).strip()
        return bool(status) and not status.startswith("Z")
    except (ProcessLookupError, subprocess.CalledProcessError):
        return False

def rss(pid):
    return int(subprocess.check_output(["ps", "-o", "rss=", "-p", str(pid)], text=True).strip())

def maintenance_available(directory):
    path = directory / "profile/state/index-access.lock"
    with path.open("a+") as lock:
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
            fcntl.flock(lock, fcntl.LOCK_UN)
            return True
        except BlockingIOError:
            return False

class Server:
    def __init__(self, directory):
        self.p = subprocess.Popen([str(BINARY), "mcp", "--index", str(directory)],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True,
            env=dict(os.environ, SNAPX_ROOT=str(directory / "profile")))
        self.q = queue.Queue()
        self.counter = 0
        def read():
            for line in self.p.stdout:
                self.q.put(json.loads(line))
        threading.Thread(target=read, daemon=True).start()
        self.ask("initialize", {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "review", "version": "1"}})

    def send(self, method, params, request_id=None):
        message = {"jsonrpc": "2.0", "method": method, "params": params}
        if request_id is not None:
            message["id"] = request_id
        self.p.stdin.write(json.dumps(message) + "\n")
        self.p.stdin.flush()

    def ask(self, method, params):
        self.counter += 1
        self.send(method, params, self.counter)
        response = self.q.get(timeout=12)
        assert response["id"] == self.counter, response
        return response["result"]

    def close(self):
        if self.p.poll() is None:
            self.p.stdin.close()
            try:
                self.p.wait(timeout=4)
            except subprocess.TimeoutExpired:
                self.p.kill()
                self.p.wait()

def seed(directory):
    (directory / "profile/config").mkdir(parents=True)
    files = directory / "files"
    files.mkdir()
    (directory / "profile/config/settings.json").write_text(json.dumps({"roots": [str(files)]}))
    requests = '\n'.join(json.dumps({"op": "roots", "id": i + 1, "code": code}) for i, code in enumerate([False, True])) + '\n{"op":"quit"}\n'
    p = subprocess.run([str(BINARY), "serve", "--index", str(directory)], input=requests,
        capture_output=True, text=True, env=dict(os.environ, SNAPX_ROOT=str(directory / "profile")), timeout=15)
    assert p.returncode == 0, p.stderr
    db = sqlite3.connect(directory / "index.sqlite")
    db.execute("PRAGMA journal_mode=DELETE")
    for i in range(50):
        path = files / ("sample-" + str(i) + ".pdf")
        path.write_text("needle drawing tutorial")
        db.execute("INSERT INTO files(id,path,kind,size,mtime,inode,device,state) VALUES(?,?,'pdf',23,1,1,1,'done')", (i+1, str(path)))
        db.execute("INSERT INTO segments(id,file,kind,modality,loc,excerpt) VALUES(?,?,'page','text',1,'needle drawing tutorial')", (i+1,i+1))
        db.execute("INSERT INTO fts(rowid,name,body,original) VALUES(?,?,'needle drawing tutorial','needle drawing tutorial')", (i+1,path.name))
    db.commit()
    db.close()

with tempfile.TemporaryDirectory(prefix="snapx-mcp-review-") as name:
    directory = Path(name).resolve()
    seed(directory)
    s = Server(directory)
    try:
        # Let index-opening/WAL initialization finish before the retention measurement.
        for _ in range(3):
            s.ask("tools/call", {"name": "search", "arguments": {"query": "needle", "limit": 50}})
            time.sleep(1)
        times = []
        handles = []
        snapshots = []
        first_handle = None
        start = time.monotonic()
        for i in range(1000):
            before = time.monotonic()
            result = s.ask("tools/call", {"name": "search", "arguments": {"query": "needle", "limit": 50}})
            assert not result.get("isError"), result
            rows = result["structuredContent"]["results"]
            assert len(rows) == 50, result
            times.append((time.monotonic()-before)*1000)
            if first_handle is None:
                first_handle = rows[0]["segment_id"]
            handles.extend(row["segment_id"] for row in rows)
            if i in (0, 99, 499, 999):
                snapshots.append({"searches": i+1, "rss_kib": rss(s.p.pid), "last_handle": rows[-1]["segment_id"]})
        result = s.ask("tools/call", {"name":"read_passage", "arguments":{"segment_id":first_handle}})
        REPORT["cases"].append({"name":"handles", "unique_handles":len(set(handles)), "first_handle_still_valid":not result.get("isError",False),
            "snapshots":snapshots,"elapsed_seconds":time.monotonic()-start,
            "search_p50_ms":sorted(times)[len(times)//2]})
    finally:
        s.close()

for case in ("cancel_and_ping", "parent_exit"):
    with tempfile.TemporaryDirectory(prefix="snapx-mcp-review-") as name:
        directory = Path(name).resolve()
        seed(directory)
        db = sqlite3.connect(directory / "index.sqlite")
        db.execute("PRAGMA journal_mode=DELETE")
        db.execute("BEGIN EXCLUSIVE")
        s = Server(directory)
        owned = []
        try:
            s.send("tools/call", {"name":"search", "arguments":{"query":"needle"}}, 100)
            deadline = time.monotonic()+3
            while time.monotonic()<deadline and not owned:
                owned = children(s.p.pid)
                time.sleep(.05)
            assert owned, "serve child did not start"
            time.sleep(.25)
            if case == "cancel_and_ping":
                started = time.monotonic()
                s.send("notifications/cancelled", {"requestId":100,"reason":"review cancellation"})
                s.send("ping", {}, 101)
                try:
                    early = s.q.get(timeout=1)
                except queue.Empty:
                    early = None
                db.rollback()
                if early is not None:
                    assert early["id"] == 101, early
                    ping_seconds = time.monotonic() - started
                    recovered = s.ask("tools/call", {"name":"indexed_folders", "arguments":{}})
                    assert not recovered.get("isError"), recovered
                    observation = {"name":case, "ping_seconds":ping_seconds,
                        "cancelled_call_completed":False, "next_call_succeeded":True}
                else:
                    responses = [s.q.get(timeout=12),s.q.get(timeout=12)]
                    observation = {"name":case,"reply_ids_after_unlock":[r["id"] for r in responses],
                        "cancelled_call_completed":not responses[0].get("result",{}).get("isError"),
                        "no_ping_response_for_at_least_seconds":1,
                        "until_both_responses_seconds":time.monotonic()-started}
                REPORT["cases"].append(observation)
            else:
                s.p.kill()
                s.p.wait()
                time.sleep(1)
                survivors = [pid for pid in owned if alive(pid)]
                REPORT["cases"].append({"name":case,"owned_children":len(owned),"children_alive_one_second_after_parent_kill":len(survivors),
                    "maintenance_lock_available_after_parent_kill":maintenance_available(directory)})
                db.rollback()
        finally:
            db.rollback()
            db.close()
            s.close()
            for pid in owned:
                if alive(pid):
                    try:
                        os.kill(pid, 15)
                    except ProcessLookupError:
                        pass

if EXPECT_FIXED:
    handles, cancel, parent = REPORT["cases"]
    assert handles["unique_handles"] == 50 and handles["first_handle_still_valid"], handles
    assert cancel.get("next_call_succeeded") and cancel["ping_seconds"] < .25, cancel
    assert parent["children_alive_one_second_after_parent_kill"] == 0, parent
    assert parent["maintenance_lock_available_after_parent_kill"], parent
print(json.dumps(REPORT, indent=2))
