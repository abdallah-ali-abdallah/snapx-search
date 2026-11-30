#!/usr/bin/env python3
"""Verify first-run and CLI behavior with a relocated macOS app bundle."""

import argparse
from contextlib import contextmanager
import json
import os
from pathlib import Path
import subprocess
import tempfile
import time


def exercise(binary, output):
    checks = []

    def scenario(name, initial, launch, steps):
        # Darwin's Unix socket paths are limited to 103 bytes. A short root
        # also ensures that commands cannot reach an existing Snapx instance.
        with tempfile.TemporaryDirectory(prefix="snapx-smoke-", dir="/tmp") as directory:
            root = Path(directory)
            config = root / "config"
            config.mkdir()
            settings = config / "settings.json"
            if initial is not None:
                settings.write_text(json.dumps(initial))
            before = settings.read_bytes() if settings.exists() else None
            env = {
                "HOME": os.environ["HOME"],
                "PATH": "/usr/bin:/bin:/usr/sbin:/sbin",
                "SNAPX_ROOT": directory,
            }

            def command(*args):
                return subprocess.run([binary, *args], env=env, capture_output=True,
                                      text=True, check=True, timeout=10).stdout

            def status():
                return json.loads(command("--status", "--json"))

            @contextmanager
            def running():
                with (output / f"{name}.log").open("w") as log:
                    process = subprocess.Popen([binary, *launch], env=env, stdout=log, stderr=log)
                    try:
                        yield process
                        command("--quit")
                        if process.wait(timeout=15) != 0:
                            raise RuntimeError(f"{name} exited with {process.returncode}")
                    finally:
                        if process.poll() is None:
                            process.kill()
                            process.wait(timeout=5)

            def expect(process, shown, panel):
                deadline = time.monotonic() + 20
                while time.monotonic() < deadline and process.poll() is None:
                    info = status()
                    if (info["running"] and info["setup_visible"] == shown
                            and (panel is None or info["panel_visible"] == panel)):
                        if info["macos"].get("activation_policy") != "accessory":
                            raise RuntimeError(f"{name} appeared as a Dock app: {info['macos']}")
                        if not info["macos"]["status_item"]:
                            raise RuntimeError(f"{name} has no menu-bar item")
                        if info["macos"]["hotkey"]:
                            raise RuntimeError(f"{name} registered the hotkey without an explicit choice")
                        return
                    time.sleep(0.15)
                raise RuntimeError(f"{name} did not reach setup_visible={shown}, panel_visible={panel}. See {name}.log")

            if status()["running"]:
                raise RuntimeError("The isolated launcher was already running")
            command("--quit")
            with running() as process:
                for args, shown, panel in steps:
                    if args:
                        command(*args)
                    expect(process, shown, panel)
            after = settings.read_bytes() if settings.exists() else None
            if after != before or (root / "data/Models").exists():
                raise RuntimeError(f"{name} changed setup settings or started model provisioning")
            checks.append(name)

    scenario("foreground", None, [], [(None, True, None)])
    scenario("background", None, ["--background"], [
        (None, False, False),
        (["--search", "fixture query"], False, True),
        (["--onboarding"], True, None),
        (["--onboarding"], True, None),
    ])
    scenario("search", None, ["--search=fixture query"], [(None, False, True)])
    for state in ("deferred", "complete"):
        scenario(state, {"setup": {"status": state, "flow_revision": 2}}, [], [
            (None, False, True), (["--onboarding"], True, None),
        ])
    (output / "result.json").write_text(json.dumps({"passed": True, "scenarios": checks}, indent=2) + "\n")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--app", required=True, type=Path)
    parser.add_argument("--output", required=True, type=Path)
    args = parser.parse_args()
    args.output.mkdir(parents=True, exist_ok=True)
    exercise(args.app.resolve() / "Contents/MacOS/snapx-quick", args.output)
