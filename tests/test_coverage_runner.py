"""Regression tests for selecting libtest artifacts and reporting subprocess failures."""
import importlib.util
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch


SOURCE = Path(__file__).resolve().parents[1] / "scripts/coverage.py"
SPEC = importlib.util.spec_from_file_location("snapx_coverage_runner", SOURCE)
RUNNER = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(RUNNER)


class CoverageRunnerTests(unittest.TestCase):
    def artifact(self, root, suffix, *, test=True, executable=True, time=1):
        debug = root / "llvm-cov-target/debug"
        binary = debug / "deps" / ("snapx_quick-" + suffix)
        binary.parent.mkdir(parents=True, exist_ok=True)
        binary.write_text("fixture")
        binary.chmod(0o700 if executable else 0o600)
        os.utime(binary, ns=(time, time))
        marker = debug / ".fingerprint" / ("snapx-gtk-" + suffix)
        marker.mkdir(parents=True, exist_ok=True)
        (marker / ("test-bin-snapx-quick.json" if test else "bin-snapx-quick.json")).write_text("{}")
        return binary

    def test_newer_application_executable_cannot_replace_the_test_binary(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            expected = self.artifact(root, "tests", time=10)
            self.artifact(root, "application", test=False, time=20)
            self.assertEqual(RUNNER.launcher_test_binary(root), expected)

    def test_most_recent_executable_test_artifact_is_selected(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            self.artifact(root, "old", time=10)
            expected = self.artifact(root, "current", time=20)
            self.artifact(root, "not-executable", executable=False, time=30)
            self.assertEqual(RUNNER.launcher_test_binary(root), expected)

    def test_missing_test_artifact_has_an_actionable_error(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            self.artifact(root, "application", test=False)
            with self.assertRaisesRegex(RuntimeError, "No instrumented launcher test binary"):
                RUNNER.launcher_test_binary(root)

    def test_graphical_sandbox_does_not_inherit_desktop_scale(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            env = {"GDK_SCALE": "2", "WAYLAND_DISPLAY": "wayland-1"}
            gui = RUNNER.gtk_environment(env, root / "private", root, root / "target", "42")
            self.assertEqual(gui["GDK_SCALE"], "1")
            self.assertEqual(gui["DISPLAY"], ":42")
            self.assertNotIn("WAYLAND_DISPLAY", gui)
            self.assertEqual(env["GDK_SCALE"], "2")

    def test_timeout_is_recorded_in_the_log_and_returns_a_failure_code(self):
        with tempfile.TemporaryDirectory() as temporary:
            log = Path(temporary) / "test.log"
            with patch.object(RUNNER.subprocess, "run", side_effect=subprocess.TimeoutExpired(["fixture"], 1)):
                code = RUNNER.run(["fixture"], project=Path(temporary), env={}, log=log, timeout=1)
            self.assertEqual(code, 124)
            self.assertIn("exceeded its timeout", log.read_text())


if __name__ == "__main__":
    unittest.main()
