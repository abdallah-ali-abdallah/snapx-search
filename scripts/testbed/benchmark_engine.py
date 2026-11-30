#!/usr/bin/env python3
"""Repeatable native-engine control for launcher refactors (synthetic data only).

Fresh processes/models, warm OS cache: this deliberately does not flush the user's
machine caches. Run before/after with the same --workspace, models and repetition
count. Latencies include JSON-lines IPC. Indexing uses a fresh index each time.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import queue
import resource
import statistics
import subprocess
import threading
import time


TOPICS = [
    ("astronomy", "The observatory tracks planets and distant galaxies. A telescope measures starlight and orbital motion."),
    ("garden", "The garden grows tomatoes and basil. Compost improves soil while drip irrigation saves water."),
    ("database", "Database transactions use a write ahead log. An index accelerates queries while backups protect records."),
    ("music", "The orchestra rehearses a symphony. Violins and cellos follow the conductor through a quiet melody."),
    ("travel", "A train crosses the mountains. Passengers carry tickets and luggage to the railway station."),
    ("bread", "Bread dough contains flour and yeast. The baker kneads it, lets it rise, then heats the oven."),
]
QUERIES = ["telescope", "basil", "write ahead", "violins", "railway", "yeast",
           "distant galaxies", "water saving plants", "protecting database records",
           "orchestra melody", "journey by train", "baking dough"]


def distribution(values):
    values = sorted(values)
    return {"n": len(values), "p50_ms": statistics.median(values),
            "p95_ms": values[max(0, int(len(values) * .95 + .999999) - 1)],
            "min_ms": values[0], "max_ms": values[-1]}


def usage():
    value = resource.getrusage(resource.RUSAGE_CHILDREN)
    return value.ru_utime + value.ru_stime


def live_cpu(pid):
    """CPU already consumed by a live engine and its model subprocesses."""
    total = 0
    pending = [pid]
    while pending:
        current = pending.pop()
        try:
            fields = Path(f"/proc/{current}/stat").read_text().rsplit(")", 1)[1].split()
            total += int(fields[11]) + int(fields[12])
            pending.extend(map(int, Path(f"/proc/{current}/task/{current}/children").read_text().split()))
        except (OSError, ValueError, IndexError):
            pass
    return total / os.sysconf("SC_CLK_TCK")


class Process:
    def __init__(self, command, env, log):
        self.cpu_start = usage()
        self.start = time.perf_counter()
        self.log = log.open("w")
        self.child = subprocess.Popen(command, env=env, stdin=subprocess.PIPE,
                                      stdout=subprocess.PIPE, stderr=self.log, text=True, bufsize=1)
        self.lines = queue.Queue()
        self.done = threading.Event()
        self.peak_rss_kib = 0
        self.reader = threading.Thread(target=self._read, daemon=True)
        self.reader.start()
        threading.Thread(target=self._sample, daemon=True).start()

    def _read(self):
        for line in self.child.stdout:
            self.lines.put(line)
        self.lines.put(None)

    def _sample(self):
        while not self.done.is_set():
            pids, pending = set(), [self.child.pid]
            while pending:
                pid = pending.pop()
                if pid in pids:
                    continue
                pids.add(pid)
                try:
                    pending.extend(map(int, Path(f"/proc/{pid}/task/{pid}/children").read_text().split()))
                except (OSError, ValueError):
                    pass
            rss = 0
            for pid in pids:
                try:
                    for line in Path(f"/proc/{pid}/status").read_text().splitlines():
                        if line.startswith("VmRSS:"):
                            rss += int(line.split()[1])
                except (OSError, ValueError):
                    pass
            self.peak_rss_kib = max(self.peak_rss_kib, rss)
            self.done.wait(.01)

    def request(self, value):
        started = time.perf_counter()
        self.child.stdin.write(json.dumps(value) + "\n")
        self.child.stdin.flush()
        while True:
            line = self.lines.get(timeout=180)
            if line is None:
                raise RuntimeError("engine exited before reply")
            result = json.loads(line)
            if result.get("id") == value["id"]:
                if "error" in result:
                    raise RuntimeError(result)
                return result, (time.perf_counter() - started) * 1000

    def finish(self, timeout=300):
        try:
            status = self.child.wait(timeout=timeout)
            self.reader.join(timeout=5)
            if status:
                raise RuntimeError(f"engine exited {status}; see {self.log.name}")
            return {"wall_seconds": time.perf_counter() - self.start,
                    "cpu_seconds": usage() - self.cpu_start,
                    "sampled_peak_tree_rss_kib": self.peak_rss_kib}
        finally:
            self.done.set()
            self.log.close()

    def abort(self):
        if self.child.poll() is None:
            self.child.terminate()
            try:
                self.child.wait(timeout=5)
            except subprocess.TimeoutExpired:
                self.child.kill()
                self.child.wait()
        self.done.set()
        self.log.close()


def signature(reply):
    # Timings, scores and row ids are kept in the raw replies; this identity is
    # independent of regenerated SQLite ids and small floating-point noise.
    hits = [{key: hit.get(key) for key in ("path", "kind", "segment", "loc", "loc_end", "excerpt")}
            for hit in reply.get("hits", [])]
    return {"meaning": reply.get("meaning"), "hits": hits}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", required=True, type=Path)
    parser.add_argument("--models", required=True, type=Path)
    parser.add_argument("--workspace", required=True, type=Path)
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("--label", required=True)
    parser.add_argument("--repetitions", type=int, default=3)
    args = parser.parse_args()
    if args.repetitions < 1:
        parser.error("--repetitions must be positive")
    args.output.mkdir(parents=True, exist_ok=True)
    args.workspace.mkdir(parents=True, exist_ok=True)
    corpus = args.workspace / "corpus"
    corpus.mkdir(exist_ok=True)
    for topic, text in TOPICS:
        for n in range(4):
            (corpus / f"{topic}-{n}.txt").write_text(f"{topic.title()} research note {n}.\n" + text * 3 + f"\nRecord {n}.\n")
    env = os.environ.copy()
    for key in ("SNAPX_EMBED_URL", "SNAPX_EMBED_MODEL", "LLVM_PROFILE_FILE"):
        env.pop(key, None)
    env.update(SNAPX_MODELS=str(args.models.resolve()), SNAPX_DEVICE="cpu")
    env["SNAPX_ROOT"] = str(args.output.resolve() / "profile")
    for key in ("CONFIG", "DATA", "CACHE", "STATE", "RUNTIME"):
        folder = args.output / ("xdg-" + key.lower())
        folder.mkdir(mode=0o700, exist_ok=True)
        env["XDG_" + key + ("_DIR" if key == "RUNTIME" else "_HOME")] = str(folder.resolve())
    binary = str(args.binary.resolve())
    report = {"label": args.label, "binary": binary,
              "binary_sha256": hashlib.sha256(args.binary.read_bytes()).hexdigest(),
              "platform": platform.platform(), "cpu_count": os.cpu_count(),
              "model": str(args.models.resolve()), "corpus_files": 24,
              "method": "fresh process/model; warm OS caches; native CPU model; synthetic corpus; IPC included; tree RSS sampled every 10ms",
              "runs": [], "results": {}}
    report["corpus_sha256"] = hashlib.sha256(b"".join(p.name.encode() + p.read_bytes() for p in sorted(corpus.glob("*.txt")))).hexdigest()
    metrics = {name: [] for name in ("configure", "first_keyword", "first_meaning", "keyword", "meaning", "meaning_uncached", "meaning_cached", "preview_text", "preview_rank")}
    for repetition in range(args.repetitions):
        index = args.output / f"index-{repetition}"
        if index.exists():
            raise RuntimeError(f"fresh output required; index already exists: {index}")
        indexing = Process([binary, "index", str(corpus), "--include-datasets", "--index", str(index)],
                           env, args.output / f"index-{repetition}.stderr.log")
        try:
            resource_result = indexing.finish()
            output = []
            while not indexing.lines.empty():
                line = indexing.lines.get()
                if line is not None:
                    output.append(line)
            (args.output / f"index-{repetition}.stdout.log").write_text("".join(output))
        finally:
            indexing.abort()
        run = {"index": resource_result, "search_replies": []}
        proc = Process([binary, "serve", "--idle", "600", "--index", str(index)], env,
                       args.output / f"serve-{repetition}.stderr.log")
        try:
            ident = 1
            _, latency = proc.request({"id": ident, "op": "configure", "roots": [str(corpus)], "skipped": [], "types": []})
            metrics["configure"].append(latency)
            run["startup_to_configure_ms"] = (time.perf_counter() - proc.start) * 1000
            for meaning in (False, True):
                ident += 1
                reply, latency = proc.request({"id": ident, "op": "search", "query": QUERIES[0], "meaning": meaning, "limit": 12})
                if meaning and not reply.get("meaning"):
                    raise RuntimeError("native model did not run semantic search")
                metrics["first_meaning" if meaning else "first_keyword"].append(latency)
            for cycle in range(2):
                for meaning in (False, True):
                    for query in QUERIES:
                        ident += 1
                        reply, latency = proc.request({"id": ident, "op": "search", "query": query, "meaning": meaning, "limit": 12})
                        if meaning and not reply.get("meaning"):
                            raise RuntimeError(f"missing native semantic search: {query}")
                        metrics["meaning" if meaning else "keyword"].append(latency)
                        if meaning and (cycle or query != QUERIES[0]):
                            metrics["meaning_cached" if cycle else "meaning_uncached"].append(latency)
                        run["search_replies"].append({"query": query, "meaning": meaning, "cycle": cycle, "ms": latency, "reply": reply})
                        key = f"{meaning}:{query}"
                        value = signature(reply)
                        if key in report["results"] and report["results"][key] != value:
                            raise RuntimeError(f"unstable search result {key}")
                        report["results"][key] = value
            ident += 1
            _, latency = proc.request({"id": ident, "op": "rank", "query": "planets in space",
                                       "texts": [text for _, text in TOPICS]})
            metrics["preview_rank"].append(latency)
            # Ask for a real stored passage, using the segment id returned by search.
            hit = run["search_replies"][0]["reply"]["hits"][0]
            segment = hit.get("id", hit.get("segment_id"))
            if isinstance(segment, int):
                ident += 1
                _, latency = proc.request({"id": ident, "op": "text", "segment": segment})
                metrics["preview_text"].append(latency)
            idle_start = live_cpu(proc.child.pid)
            idle_clock = time.perf_counter()
            time.sleep(1)
            idle_wall = time.perf_counter() - idle_clock
            idle_cpu = live_cpu(proc.child.pid) - idle_start
            run["idle"] = {"wall_seconds": idle_wall, "cpu_seconds": idle_cpu,
                           "one_core_percent": idle_cpu / idle_wall * 100}
            ident += 1
            proc.request({"id": ident, "op": "quit"})
            run["serve"] = proc.finish()
        finally:
            proc.abort()
        report["runs"].append(run)
        (args.output / "report.json").write_text(json.dumps(report, indent=2) + "\n")
        print(json.dumps({"label": args.label, "run": repetition + 1, "index_seconds": resource_result["wall_seconds"]}), flush=True)
    report["latency"] = {key: distribution(values) for key, values in metrics.items() if values}
    (args.output / "report.json").write_text(json.dumps(report, indent=2) + "\n")
    print(json.dumps(report["latency"], indent=2), flush=True)


if __name__ == "__main__":
    main()
