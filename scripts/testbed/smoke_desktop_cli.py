#!/usr/bin/env python3
"""Exercise desktop single-instance commands on a private bus/display and temporary data."""
import argparse
import json
import os
from pathlib import Path
import selectors
import shutil
import subprocess
import sys
import tempfile
import time


def log_tail(path, lines=40):
    """The end of a log the launcher wrote, so a failed run explains itself."""
    try:
        text = Path(path).read_text(errors="replace").splitlines()
    except OSError as error:
        return f"({path} could not be read: {error})"
    return "\n".join(text[-lines:]) or "(empty)"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", required=True, type=Path)
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("--xvfb", default=shutil.which("Xvfb"))
    # A debug build on a cold runner can take a while to acquire its bus name; the measured time is
    # reported either way, so a slow start stays visible without turning into a red build.
    parser.add_argument("--ready-timeout", type=float, default=60)
    parser.add_argument("--private-session", action="store_true", help=argparse.SUPPRESS)
    args = parser.parse_args()
    if not args.xvfb:
        parser.error("Xvfb is required (or supply --xvfb)")
    args.output.mkdir(parents=True, exist_ok=True)
    if not args.private_session:
        # Never send single-instance commands to the user's running launcher.
        command = ["dbus-run-session", "--", sys.executable, str(Path(__file__).resolve()),
                   "--private-session", "--binary", str(args.binary.resolve()),
                   "--output", str(args.output.resolve()), "--xvfb", args.xvfb,
                   "--ready-timeout", str(args.ready_timeout)]
        env = os.environ.copy()
        env.pop("DBUS_SESSION_BUS_ADDRESS", None)
        return subprocess.run(command, env=env, timeout=args.ready_timeout + 60).returncode

    with tempfile.TemporaryDirectory(prefix="snapx-cli-smoke-") as directory:
        root = Path(directory)
        env = os.environ.copy()
        env.pop("SNAPX_ROOT", None)
        for name, part in [("XDG_CONFIG_HOME", "config"), ("XDG_DATA_HOME", "data"),
                           ("XDG_CACHE_HOME", "cache"), ("XDG_RUNTIME_DIR", "runtime")]:
            path = root / part
            path.mkdir(mode=0o700)
            env[name] = str(path)
        config = root / "config/snapx"
        config.mkdir()
        (config / "settings.json").write_text(json.dumps({
            "roots": [], "onboarded": True, "launcher_auto_index": False,
            "embedding_source": "http", "embedding_endpoint": "http://127.0.0.1:9/v1/embeddings",
            "omarchy_integration": False}))
        (config / "clipboard.json").write_text('{"enabled":false}')
        env.update(GDK_BACKEND="x11", GDK_DEBUG="no-portals", GTK_A11Y="none",
                   NO_AT_BRIDGE="1", GIO_USE_VFS="local", XDG_CURRENT_DESKTOP="gtk",
                   SNAPX_EMBED_URL="http://127.0.0.1:9/v1/embeddings")
        env.pop("WAYLAND_DISPLAY", None)
        process = None
        commands = []
        with (args.output / "xvfb.log").open("w") as display_log:
            display = subprocess.Popen([args.xvfb, "-displayfd", "1", "-screen", "0",
                                        "1280x900x24", "-nolisten", "tcp"],
                                       stdout=subprocess.PIPE, stderr=display_log, text=True)
            try:
                with selectors.DefaultSelector() as ready:
                    ready.register(display.stdout, selectors.EVENT_READ)
                    if not ready.select(10):
                        raise RuntimeError(f"Xvfb did not publish a display\n{log_tail(args.output / 'xvfb.log')}")
                    number = display.stdout.readline().strip()
                if not number.isdigit():
                    raise RuntimeError(f"Xvfb could not start\n{log_tail(args.output / 'xvfb.log')}")
                env["DISPLAY"] = ":" + number
                with (args.output / "app.log").open("w") as app_log:
                    started = time.perf_counter()
                    process = subprocess.Popen([str(args.binary.resolve()), "--background"],
                                               env=env, stdout=app_log, stderr=app_log)
                    inspect = ["gdbus", "call", "--session", "--dest",
                               "org.snapxsearch.Snapx", "--object-path",
                               "/org/snapxsearch/Snapx", "--method", "org.gtk.Actions.List"]
                    deadline = time.monotonic() + args.ready_timeout
                    reply = "no probe answered"
                    while True:
                        probe = subprocess.run(inspect, env=env, capture_output=True, text=True, timeout=3)
                        if not probe.returncode:
                            break
                        reply = (probe.stderr or probe.stdout).strip()[-400:]
                        if process.poll() is not None or time.monotonic() > deadline:
                            state = "still running" if process.poll() is None else f"exited {process.poll()}"
                            raise RuntimeError(
                                f"private launcher did not register within {args.ready_timeout:g}s "
                                f"({state}; last probe: {reply})\n"
                                f"--- app.log ---\n{log_tail(args.output / 'app.log')}")
                        time.sleep(.01)
                    ready_ms = (time.perf_counter() - started) * 1000
                    for command, settle in [(["--search", "كتاب migration fixture"], .5),
                                            (["--settings"], .3), (["--toggle"], .2), (["--quit"], 0)]:
                        command_started = time.perf_counter()
                        result = subprocess.run([str(args.binary.resolve()), *command], env=env,
                                                capture_output=True, text=True, timeout=15)
                        commands.append({"command": command[0], "exit": result.returncode,
                                         "ms": (time.perf_counter() - command_started) * 1000,
                                         "stderr": result.stderr[:1000]})
                        if result.returncode:
                            raise RuntimeError(f"desktop command failed: {command[0]}")
                        time.sleep(settle)
                    if process.wait(timeout=10):
                        raise RuntimeError("private launcher did not exit successfully")
                (args.output / "report.json").write_text(json.dumps({"passed": True, "commands": commands,
                    "startup_to_actions_ready_ms": ready_ms,
                    "startup_scope": "fresh process and temporary data; warm OS caches; private Xvfb/D-Bus; readiness sampled with gdbus and 10ms polling"}, indent=2) + "\n")
                print("Private desktop CLI controls passed", flush=True)
            finally:
                if process and process.poll() is None:
                    process.terminate()
                    process.wait(timeout=10)
                display.terminate()
                display.wait(timeout=10)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
