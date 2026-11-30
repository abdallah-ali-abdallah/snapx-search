#!/usr/bin/env python3
"""Measure both supported Rust backends and the production OCR helper in isolated data directories.

Requires cargo-llvm-cov, matching llvm-cov/llvm-profdata, and Python coverage.py.
Set LLVM_COV/LLVM_PROFDATA for a non-rustup toolchain. Optional Xvfb adds the
existing ignored GTK tests, each in its own process and private D-Bus session.
"""
import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys


def http_desktop_flags(project):
    metadata = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--offline", "--no-deps", "--format-version", "1"], cwd=project,
    ))
    flags = ["--no-default-features"]
    if any(package["name"] == "snapx-app" and "desktop" in package["features"] for package in metadata["packages"]):
        flags += ["--features", "desktop"]
    return flags


def run(command, *, project, env, log, timeout=None):
    with log.open("w") as output:
        try:
            return subprocess.run(command, cwd=project, env=env, stdout=output,
                                  stderr=subprocess.STDOUT, timeout=timeout).returncode
        except subprocess.TimeoutExpired:
            output.write("\nCoverage test exceeded its timeout.\n")
            return 124


def launcher_test_binary(target):
    """Cargo builds both the application and libtest with the same executable prefix."""
    instrumented = target / "llvm-cov-target"
    fingerprints = (instrumented / "debug/.fingerprint").glob("snapx-gtk-*/test-bin-snapx-quick.json")
    candidates = [instrumented / "debug/deps" / ("snapx_quick-" + p.parent.name.removeprefix("snapx-gtk-"))
                  for p in fingerprints]
    candidates = [p for p in candidates if p.is_file() and os.access(p, os.X_OK)]
    if not candidates:
        raise RuntimeError("No instrumented launcher test binary was built")
    return max(candidates, key=lambda p: p.stat().st_mtime_ns)


def gtk_environment(env, private, output, instrumented, number):
    gui = env.copy()
    for variable, leaf in [("XDG_CONFIG_HOME", "config"), ("XDG_DATA_HOME", "data"),
                           ("XDG_CACHE_HOME", "cache"), ("XDG_RUNTIME_DIR", "runtime")]:
        directory = private / leaf
        directory.mkdir(parents=True, exist_ok=True, mode=0o700)
        gui[variable] = str(directory)
    gui.update(DISPLAY=":" + number, GDK_BACKEND="x11", GDK_SCALE="1", GSK_RENDERER="cairo",
               GTK_A11Y="none", NO_AT_BRIDGE="1", GIO_USE_VFS="local",
               XDG_CURRENT_DESKTOP="gtk", GDK_DEBUG="no-portals",
               SNAPX_UI_CAPTURE_DIR=str(output / "screenshots"),
               LLVM_PROFILE_FILE=str(instrumented / "snapx-gui-%p-%32m.profraw"))
    gui.pop("WAYLAND_DISPLAY", None)
    return gui


def gtk_tests(project, output, target, env, xvfb):
    instrumented = target / "llvm-cov-target"
    binary = launcher_test_binary(target)
    listing_env = env.copy()
    listing_env["LLVM_PROFILE_FILE"] = str(instrumented / "snapx-list-%p-%32m.profraw")
    tests = subprocess.check_output([str(binary), "--list", "--ignored"], cwd=project, env=listing_env, text=True)
    # Performance replays have their own opt-in runner and are not correctness
    # tests. Keep the same exclusion for both sides of a coverage comparison.
    names = [line.removesuffix(": test") for line in tests.splitlines()
             if line.endswith(": test") and not line.startswith("performance_bench::")]
    results = []
    read_fd, write_fd = os.pipe()
    with (output / "xvfb.log").open("w") as log:
        server = subprocess.Popen([xvfb, "-displayfd", str(write_fd), "-screen", "0",
                                   "1280x900x24", "-nolisten", "tcp"],
                                  pass_fds=(write_fd,), stdout=log, stderr=log)
        os.close(write_fd)
        try:
            with os.fdopen(read_fd) as display:
                number = display.readline().strip()
            if not number:
                raise RuntimeError("Xvfb did not create a display; see xvfb.log")
            for index, name in enumerate(names):
                private = output / "gtk-sandbox" / str(index)
                gui = gtk_environment(env, private, output, instrumented, number)
                command = ["dbus-run-session", "--", str(binary), name, "--ignored", "--exact", "--test-threads=1"]
                code = run(command, project=project, env=gui, log=output / f"gtk-{index}.log", timeout=180)
                results.append({"test": name, "exit": code})
                print(f"GTK {name}: {code}", flush=True)
        finally:
            server.terminate()
            server.wait(timeout=10)
    return results


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--project", type=Path, default=Path(__file__).resolve().parents[1])
    parser.add_argument("--output-dir", type=Path, required=True)
    parser.add_argument("--target-dir", type=Path, required=True)
    parser.add_argument("--python", default=sys.executable, help="Interpreter with coverage.py and Pillow for the OCR gate tests")
    parser.add_argument("--xvfb", help="Optional Xvfb executable for isolated GTK coverage")
    parser.add_argument("--models", type=Path, help="Existing native model directory; enables reference-vector validation")
    parser.add_argument("--gui-only", action="store_true", help="Add GTK profiles to an existing measurement")
    args = parser.parse_args()
    project, output, target = (p.resolve() for p in (args.project, args.output_dir, args.target_dir))
    output.mkdir(parents=True, exist_ok=True)
    env = os.environ.copy()
    original_data = Path(env.get("XDG_DATA_HOME", str(Path.home() / ".local/share")))
    env.update(CARGO_TARGET_DIR=str(target), SNAPX_DEVICE="cpu")
    if args.models:
        env["SNAPX_MODELS"] = str(args.models.resolve())
    env.setdefault("CARGO_BUILD_JOBS", "8")
    for variable, leaf in [("XDG_CONFIG_HOME", "config"), ("XDG_DATA_HOME", "data"), ("XDG_CACHE_HOME", "cache")]:
        directory = output / "sandbox" / leaf
        directory.mkdir(parents=True, exist_ok=True)
        env[variable] = str(directory)
    ocr = Path(env["XDG_DATA_HOME"]) / "snapx/ocr"
    installed_ocr = original_data / "snapx/ocr"
    if installed_ocr.is_dir() and not ocr.exists():
        ocr.parent.mkdir(parents=True, exist_ok=True)
        ocr.symlink_to(installed_ocr, target_is_directory=True)
    record = {"revision": subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=project, text=True).strip(),
              "project": str(project), "commands": [], "gtk": [],
              "scope": "All compiled project production files; integration test files, the opt-in performance_bench.rs harness, build.rs, and inlined system Rust sources excluded. Inline correctness tests included.",
              "python_scope": "Production OCR helper; EPUB Python oracle and fixture/benchmark tools are development-only."}
    if not args.gui_only:
        command = ["cargo", "llvm-cov", "clean", "--workspace"]
        code = run(command, project=project, env=env, log=output / "clean.log")
        record["commands"].append({"command": command, "exit": code})
        if code:
            raise RuntimeError("Could not clear old profiles; see clean.log")
        base = ["cargo", "llvm-cov", "--locked", "--offline", "--all-targets", "--no-fail-fast", "--no-report"]
        commands = [base + http_desktop_flags(project) + ["--", "--test-threads=4"],
                    base + ["--features", "native_epub", "--", "--test-threads=4"]]
        for index, command in enumerate(commands):
            code = run(command, project=project, env=env, log=output / f"rust-{index}.log")
            record["commands"].append({"command": command, "exit": code})
            print(f"Rust matrix {index}: {code}", flush=True)
        pyenv = env.copy()
        pyenv.update(COVERAGE_FILE=str(output / "python.coverage"), PYTHONDONTWRITEBYTECODE="1")
        command = [args.python, "-m", "coverage", "run", "--branch", "--source", str(project / "ocr"),
                   "-m", "unittest", "discover", "-s", str(project / "tests"), "-p", "test_*.py", "-v"]
        code = run(command, project=project, env=pyenv, log=output / "python-tests.log")
        record["commands"].append({"command": command, "exit": code})
        subprocess.run([args.python, "-m", "coverage", "json", "-o", str(output / "python.json")],
                       cwd=project, env=pyenv, check=True)
    if args.xvfb:
        record["gtk"] = gtk_tests(project, output, target, env, args.xvfb)
        command = [sys.executable, str(project / "scripts/testbed/smoke_desktop_cli.py"),
                   "--binary", str(target / "llvm-cov-target/debug/snapx-quick"),
                   "--output", str(output / "desktop-cli"), "--xvfb", args.xvfb]
        smoke_env = env.copy()
        smoke_env["LLVM_PROFILE_FILE"] = str(target / "llvm-cov-target/snapx-cli-%p-%32m.profraw")
        code = run(command, project=project, env=smoke_env, log=output / "desktop-cli.log", timeout=100)
        record["commands"].append({"command": command, "exit": code})
    # Some subprocess fixtures intentionally clear their environment. Their
    # instrumented children then write LLVM's default profile in the project cwd.
    # Merge those executions too, instead of silently losing their coverage.
    record["collected_child_profiles"] = []
    instrumented = target / "llvm-cov-target"
    for profile in project.glob("default_*.profraw"):
        shutil.move(str(profile), instrumented / profile.name)
        record["collected_child_profiles"].append(profile.name)
    ignore = r"(^|/)(tests/|build\.rs$|performance_bench\.rs$)|^/usr/"
    for fmt, name, option in [("--json", "rust.json", "--output-path"), ("--html", "html", "--output-dir")]:
        command = ["cargo", "llvm-cov", "report", fmt, "--ignore-filename-regex", ignore, option, str(output / name)]
        code = run(command, project=project, env=env, log=output / f"report-{name}.log")
        record["commands"].append({"command": command, "exit": code})
    path = output / ("gui-run.json" if args.gui_only else "run.json")
    path.write_text(json.dumps(record, indent=2) + "\n")
    return int(any(item["exit"] for item in record["commands"] + record["gtk"]))


if __name__ == "__main__":
    raise SystemExit(main())
