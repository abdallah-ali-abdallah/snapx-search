#!/usr/bin/env python3
"""Run the identical opt-in launcher benchmark on baseline/candidate checkouts.

Example (run each source after compilation is quiet):
  python scripts/testbed/benchmark_launcher.py --source /tmp/snapx-baseline \
    --inject-harness-from . --output target/performance/launcher-before --runs 3

The optimized Rust test harness uses generated apps/history and a private Xvfb/D-Bus session.
Timings exclude strace; a separate trace records fixture-file operations. This measures the
launcher frontend and UI-thread blocking, not model/server/network or real-index latency.
"""
import argparse
import contextlib
import json
import hashlib
import datetime
import platform
import os
from pathlib import Path
import re
import selectors
import shutil
import subprocess
import tempfile
import time


def http_desktop_flags(source):
    metadata = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--offline", "--no-deps", "--format-version", "1"], cwd=source,
    ))
    flags = ["--no-default-features"]
    if any(package["name"] == "snapx" and "desktop" in package["features"] for package in metadata["packages"]):
        flags += ["--features", "desktop"]
    return flags


def run(command, **kwargs):
    result = subprocess.run(command, **kwargs)
    if result.returncode:
        raise RuntimeError(f"Command failed ({result.returncode}): {command[0]}")
    return result


def inject(source, donor):
    target = source / "apps/snapx-gtk/src/bin/snapx-quick/performance_bench.rs"
    content = (donor / "apps/snapx-gtk/src/bin/snapx-quick/performance_bench.rs").read_bytes()
    target.write_bytes(content)
    main = source / "apps/snapx-gtk/src/bin/snapx-quick.rs"
    text = main.read_text()
    if "mod performance_bench;" not in text:
        main.write_text(text + '\n#[cfg(test)]\n#[path = "snapx-quick/performance_bench.rs"]\nmod performance_bench;\n')


def build(source, target, output):
    # Cargo fingerprints can alias equal package names in separate worktrees when a target directory is shared.
    # Keep per-checkout root artifacts; optionally seed ordinary dependency artifacts from the cache parent.
    cache_parent = target
    checkout = "checkout-" + hashlib.sha256(str(source.resolve()).encode()).hexdigest()[:12]
    target = cache_parent / checkout
    marker = target / ".benchmark-checkout-ready"
    first = not marker.exists()
    target.mkdir(parents=True, exist_ok=True)
    if first and (cache_parent / "release").is_dir():
        (target / "release").mkdir(exist_ok=True)
        run(["cp", "-a", "--reflink=auto", str(cache_parent / "release") + "/.", str(target / "release")])
        (target / "CACHEDIR.TAG").write_text("Signature: 8a477f597d28d172789f06886806bc55\n")
        run(["cargo", "clean", "--manifest-path", str(source / "Cargo.toml"), "--target-dir", str(target),
             "--release", "--package", "snapx", "--offline"], stdout=subprocess.DEVNULL)
    marker.touch()
    env = os.environ.copy()
    env["CARGO_TARGET_DIR"] = str(target)
    command = ["cargo", "test", "--manifest-path", str(source / "Cargo.toml"),
               "--release", "--locked", "--offline", *http_desktop_flags(source), "--bin", "snapx-quick",
               "--no-run", "--message-format=json"]
    started = time.monotonic()
    with (output / "build.log").open("w") as log:
        result = run(command, env=env, cwd=source, stdout=subprocess.PIPE, stderr=log, text=True)
    artifacts = [json.loads(line) for line in result.stdout.splitlines() if line.startswith("{")]
    executable = next(Path(item["executable"]) for item in reversed(artifacts)
                      if item.get("reason") == "compiler-artifact" and item.get("executable")
                      and item.get("target", {}).get("name") == "snapx-quick")
    saved = output / "launcher-benchmark"
    shutil.copy2(executable, saved)
    return saved, time.monotonic() - started


@contextlib.contextmanager
def display(executable, output):
    with (output / "xvfb.log").open("w") as log:
        process = subprocess.Popen([str(executable), "-displayfd", "1", "-screen", "0", "1280x800x24", "-nolisten", "tcp"],
                                   stdout=subprocess.PIPE, stderr=log, text=True)
        try:
            selector = selectors.DefaultSelector()
            selector.register(process.stdout, selectors.EVENT_READ)
            if not selector.select(10):
                raise RuntimeError("Xvfb did not publish a display number")
            number = process.stdout.readline().strip()
            if not number.isdigit():
                raise RuntimeError("Xvfb failed; inspect xvfb.log")
            yield ":" + number
        finally:
            process.terminate()
            try:
                process.wait(timeout=5)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()


def environment(root, screen, report):
    env = os.environ.copy()
    env.pop("SNAPX_ROOT", None)
    for key, name in [("XDG_CONFIG_HOME", "config"), ("XDG_DATA_HOME", "data"),
                      ("XDG_CACHE_HOME", "cache"), ("XDG_RUNTIME_DIR", "runtime")]:
        path = root / name
        path.mkdir(mode=0o700)
        env[key] = str(path)
    config = root / "config/snapx"
    config.mkdir()
    (config / "settings.json").write_text(json.dumps({"roots": [], "onboarded": True, "launcher_auto_index": False,
                                                    "omarchy_integration": False}))
    (config / "clipboard.json").write_text('{"enabled":false}')
    env.update(DISPLAY=screen, GDK_BACKEND="x11", GSK_RENDERER="cairo", GDK_DEBUG="no-portals",
               GTK_THEME="Adwaita:dark", GTK_A11Y="none", NO_AT_BRIDGE="1", GSETTINGS_BACKEND="memory",
               SNAPX_BENCH_ISOLATED="1", SNAPX_BENCH_OUTPUT=str(report))
    env.pop("WAYLAND_DISPLAY", None)
    env.pop("DBUS_SESSION_BUS_ADDRESS", None)
    return env


def invoke(executable, env, log, trace=None):
    command = ["dbus-run-session", "--", str(executable), "performance_bench::launcher_replay", "--ignored", "--exact",
               "--nocapture", "--test-threads=1"]
    if trace:
        command = [str(trace), "-f", "-qq", "-o", str(log.with_suffix(".strace")),
                   "-e", "trace=openat,newfstatat,statx,getdents64,read,pread64,execve", *command]
    with log.open("w") as file:
        run(command, env=env, stdout=file, stderr=subprocess.STDOUT, timeout=240)


def trace_counts(path):
    text = path.read_text(errors="replace")
    names = ["usage.json", "settings.json", "snippets.json", "quicklinks.json", "clipboard.sqlite"]
    return {"note": "whole isolated query-only process including fixture setup; traced run excluded from latency metrics",
            "fixture_file_open_calls": {name: len(re.findall(r'openat\([^\n]*' + re.escape(name) + r'[^\n]*\)\s*=', text)) for name in names},
            "syscall_calls": {name: len(re.findall(r'\b' + name + r'\(', text))
                              for name in ["openat", "newfstatat", "statx", "getdents64", "read", "pread64", "execve"]}}


def flatten(value, prefix=""):
    found = {}
    if isinstance(value, dict):
        for key, child in value.items():
            path = prefix + "/" + str(key)
            if isinstance(child, (float, int)) and not isinstance(child, bool):
                found[path] = child
            else:
                found.update(flatten(child, path))
    elif isinstance(value, list):
        for index, child in enumerate(value):
            found.update(flatten(child, prefix + f"/{index}"))
    return found


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--source", type=Path, default=Path(__file__).resolve().parents[2])
    parser.add_argument("--inject-harness-from", type=Path)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--target-dir", type=Path, default=Path(__file__).resolve().parents[2] / "target/session-benchmark")
    parser.add_argument("--xvfb", type=Path, default=Path(shutil.which("Xvfb")) if shutil.which("Xvfb") else None)
    parser.add_argument("--strace", type=Path, default=Path(shutil.which("strace")) if shutil.which("strace") else None)
    parser.add_argument("--runs", type=int, default=3)
    parser.add_argument("--reuse-executable", type=Path)
    parser.add_argument("--compare", type=Path, help="Optional baseline summary.json; reject mismatched harness/profile")
    args = parser.parse_args()
    source = args.source.resolve()
    if args.xvfb is None:
        parser.error("Xvfb is required: put it on PATH or pass --xvfb /path/to/Xvfb")
    if args.runs < 1:
        parser.error("--runs must be positive")
    output = args.output.resolve()
    output.mkdir(parents=True, exist_ok=True)
    if args.inject_harness_from:
        inject(source, args.inject_harness_from.resolve())
    executable, build_seconds = ((args.reuse_executable.resolve(), None) if args.reuse_executable
                                 else build(source, args.target_dir.resolve(), output))
    reports = []
    run_metadata = []
    with display(args.xvfb, output) as screen:
        for index in range(args.runs):
            report = output / f"run-{index}.json"
            started = datetime.datetime.now(datetime.timezone.utc).isoformat()
            load_start = os.getloadavg()
            with tempfile.TemporaryDirectory(prefix="snapx-benchmark-") as name:
                invoke(executable, environment(Path(name), screen, report), output / f"run-{index}.log")
            reports.append(json.loads(report.read_text()))
            run_metadata.append({"started_utc": started, "loadavg_start": load_start, "loadavg_end": os.getloadavg()})
        traced = None
        if args.strace is not None and args.strace.is_file():
            with tempfile.TemporaryDirectory(prefix="snapx-benchmark-trace-") as name:
                env = environment(Path(name), screen, output / "trace-run.json")
                env["SNAPX_BENCH_MODE"] = "queries"
                invoke(executable, env, output / "query-trace.log", trace=args.strace)
                traced = trace_counts(output / "query-trace.strace")
    flattened = [flatten(report) for report in reports]
    medians = {key: sorted(report[key] for report in flattened)[len(flattened)//2]
               for key in flattened[0] if all(key in report for report in flattened)}
    digest = lambda path: hashlib.sha256(path.read_bytes()).hexdigest()
    tree_hash = hashlib.sha256()
    for path in sorted([*source.joinpath("src").rglob("*.rs"), source / "Cargo.toml", source / "Cargo.lock", source / "build.rs"]):
        tree_hash.update(str(path.relative_to(source)).encode() + b"\0" + path.read_bytes() + b"\0")
    cpu_model = next((line.split(":", 1)[1].strip() for line in Path("/proc/cpuinfo").read_text().splitlines()
                      if line.startswith("model name")), "unknown")
    status = subprocess.check_output(["git", "status", "--porcelain=v1"], cwd=source, text=True)
    result = {"schema": 1,
              "harness_sha256": digest(source / "apps/snapx-gtk/src/bin/snapx-quick/performance_bench.rs"),
              "binary_sha256": digest(executable), "production_and_harness_tree_sha256": tree_hash.hexdigest(),
              "git_status_porcelain": status,
              "host": {"platform": platform.platform(), "cpu_model": cpu_model, "logical_cpus": os.cpu_count()},
              "run_metadata": run_metadata,
              "source_commit": subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=source, text=True).strip(),
              "profile": "release; no-default-features; GSK_RENDERER=cairo; animations-disabled; caret-disabled; Xvfb1280x800", "runs": reports,
              "build_seconds": build_seconds, "median_across_runs": medians, "file_operations": traced,
              "limitations": ["Frontend fixture timings do not measure model inference, network, or production indexing.",
                              "Render time is synchronous GTK work; main-loop resume measures responsiveness, not GPU frame completion.",
                              "Fixture UI build excludes process launch and GTK initialization; not advertised as real application cold-start.",
                              "Trace totals include fixture setup and are separate from untraced latency measurements.",
                              "Package catalog requests are cancelled before timer polling; external package/network discovery is not benchmarked.",
                              "Caret blinking is disabled only in the benchmark fixture to equalize GTK timeout age; production behavior is unchanged.",
                              "Idle CPU uses a fixed one-second settling pump, three consecutive visible two-second windows, then a hidden two-second control.",
                              "Discovery freshness is API-visible availability with five-millisecond polling, not UI frame presentation."]}
    (output / "summary.json").write_text(json.dumps(result, indent=2) + "\n")
    if args.compare:
        before = json.loads(args.compare.read_text())
        for key in ["harness_sha256", "profile"]:
            if before.get(key) != result.get(key):
                raise RuntimeError(f"Cannot compare different {key}")
        metrics = {}
        for key, after_value in medians.items():
            before_value = before["median_across_runs"].get(key)
            if before_value is not None and before_value > 0 and key.endswith(("_us", "_kib", "cpu_seconds")):
                metrics[key] = {"before": before_value, "after": after_value,
                                "change_percent": (after_value / before_value - 1) * 100}
        counts = {key: {"before": value, "after": traced["fixture_file_open_calls"].get(key)}
                  for key, value in (before.get("file_operations") or {}).get("fixture_file_open_calls", {}).items()} if traced else {}
        (output / "comparison.json").write_text(json.dumps({"note": "Percent change: negative means less time/memory; per-run quantiles are aggregated by median.",
            "metrics": metrics, "fixture_file_open_calls": counts}, indent=2) + "\n")
    print(json.dumps({"summary": str(output / "summary.json"), "runs": len(reports)}))


if __name__ == "__main__":
    main()
