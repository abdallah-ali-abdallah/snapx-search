#!/usr/bin/env python3
"""Compare launcher presentation on a real display with an isolated Snapx profile.

Run with `dbus-run-session -- python3 scripts/testbed/benchmark_motion.py ...`.
The launcher is opened on the current desktop for each trial.
"""

import argparse
import json
import math
import os
from pathlib import Path
import statistics
import subprocess
import tempfile
import time


def now_us():
    return time.monotonic_ns() // 1000


def wait_for(predicate, process, seconds=8):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        if value := predicate():
            return value
        if process.poll() is not None:
            raise RuntimeError(f"Launcher exited with status {process.returncode}")
        time.sleep(0.004)
    raise RuntimeError("Launcher did not finish the trial")


def trial_trace(path, process, sequence):
    def ready():
        if not path.exists():
            return None
        lines = path.read_text().splitlines()
        if len(lines) >= sequence:
            try:
                return json.loads(lines[sequence - 1])
            except json.JSONDecodeError:
                pass
        return None

    return wait_for(ready, process)


def run_trials(args, binary, trace, log, env):
    def command(arg):
        subprocess.run([binary, arg], env=env, stdout=log, stderr=log, check=True, timeout=8)

    def start(arg):
        trace.unlink(missing_ok=True)
        start_us = now_us()
        process = subprocess.Popen([binary, arg], env=env, stdout=log, stderr=log)
        return process, start_us

    def stop(process):
        if process.poll() is None:
            try:
                command("--quit")
                process.wait(timeout=8)
            finally:
                if process.poll() is None:
                    process.kill()
                    process.wait()

    process, _ = start("--background")
    try:
        time.sleep(0.35)
        warm = []
        for sequence in range(1, args.warm + 1):
            start_us = now_us()
            command("--toggle")
            sample = trial_trace(trace, process, sequence)
            sample["command_us"] = start_us
            warm.append(sample)
            command("--toggle")
            time.sleep(0.16)
    finally:
        stop(process)

    cold = []
    for _ in range(args.cold):
        process, start_us = start("--toggle")
        try:
            sample = trial_trace(trace, process, 1)
            sample["command_us"] = start_us
            cold.append(sample)
        finally:
            stop(process)
    return warm, cold


def distribution(values):
    if not values:
        return None
    values = sorted(values)
    return {"count": len(values), "median": round(statistics.median(values), 2),
            "p95": round(values[math.ceil(0.95 * len(values)) - 1], 2)}


def summarize(samples, refresh_hz):
    buckets = {"presentation": [], "gtk_snapshot": []}
    for sample in samples:
        frames = sample["frames"]
        presented = [frame["presented_us"] for frame in frames if frame["presented_us"] is not None]
        if not presented or any(frames[i]["presented_us"] is None for i in (0, -1)):
            buckets["gtk_snapshot"].append((sample, [frame["snapshot_us"] for frame in frames]))
        else:
            buckets["presentation"].append((sample, presented))

    refresh_ms = 1000 / refresh_hz
    result = {"trials": len(samples), "activation_to_focus_ms": distribution([
        (sample["focus_us"] - sample["activate_us"]) / 1000 for sample in samples if sample["focus_us"] is not None]),
        "focus_timestamp_missing": sum(sample["focus_us"] is None for sample in samples)}
    for source, trials in buckets.items():
        if not trials:
            continue
        intervals = [(end - start) / 1000 for _, times in trials for start, end in zip(times, times[1:]) if end > start]
        result[source] = {
            "activation_to_first_ms": distribution([(times[0] - sample["activate_us"]) / 1000 for sample, times in trials]),
            "command_to_first_ms": distribution([(times[0] - sample["command_us"]) / 1000 for sample, times in trials]),
            "activation_to_settled_ms": distribution([(times[-1] - sample["activate_us"]) / 1000 for sample, times in trials]),
            "frame_interval_ms": distribution(intervals),
            "intervals_within_1_2_refresh_pct": round(100 * sum(ms <= 1.2 * refresh_ms for ms in intervals) / len(intervals), 2) if intervals else None,
            "missed_refreshes": sum(max(0, round(ms / refresh_ms) - 1) for ms in intervals),
        }
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--warm", type=int, default=100)
    parser.add_argument("--cold", type=int, default=20)
    parser.add_argument("--refresh-hz", type=float, default=60.0)
    parser.add_argument("--transparency", type=int)
    args = parser.parse_args()
    if os.environ.get("DBUS_SESSION_BUS_ADDRESS", "").startswith(f"unix:path=/run/user/{os.getuid()}/bus") or not os.environ.get("DBUS_SESSION_BUS_ADDRESS"):
        parser.error("Run inside dbus-run-session to isolate the GTK application instance")
    if min(args.warm, args.cold) < 0 or args.refresh_hz <= 0:
        parser.error("Trial counts must be nonnegative and refresh rate positive")
    env = os.environ.copy()
    env.pop("SNAPX_ROOT", None)
    env.update(GDK_BACKEND=env.get("GDK_BACKEND", "wayland"), GTK_A11Y="none", GSETTINGS_BACKEND="memory", GIO_USE_VFS="local")
    args.output.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="snapx-motion-") as directory, args.output.with_suffix(".log").open("wb") as log:
        root = Path(directory)
        for name in ("CONFIG", "DATA", "CACHE"):
            path = root / name.lower()
            path.mkdir()
            env[f"XDG_{name}_HOME"] = str(path)
        config = root / "config" / "snapx"
        config.mkdir()
        settings = {"roots": [], "onboarded": True, "launcher_auto_index": False, "omarchy_integration": False}
        if args.transparency is not None:
            settings["launcher_transparency"] = args.transparency
        (config / "settings.json").write_text(json.dumps(settings))
        (config / "clipboard.json").write_text('{"enabled":false}')
        trace = root / "trace.jsonl"
        env["SNAPX_MOTION_TRACE"] = str(trace)
        warm, cold = run_trials(args, args.binary.resolve(), trace, log, env)
    report = {"backend": env["GDK_BACKEND"], "refresh_hz": args.refresh_hz, "transparency": args.transparency,
              "warm": summarize(warm, args.refresh_hz), "cold": summarize(cold, args.refresh_hz),
              "samples": {"warm": warm, "cold": cold}}
    args.output.write_text(json.dumps(report, indent=2) + "\n")
    print(json.dumps({name: report[name] for name in ("warm", "cold")}, indent=2))


if __name__ == "__main__":
    main()
