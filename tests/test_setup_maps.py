"""Exercise map-helper setup offline with real tar/checksum/install commands.

The fixture manifest pins a tiny executable archive instead of the upstream binary.
Only uname and curl are mocked, so a corrupt download still fails real SHA-256 verification.
"""
import hashlib
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[1]


class SetupMapsTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix="snapx maps setup ")
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        scripts = self.root / "scripts"
        scripts.mkdir()
        self.script = scripts / "setup-maps.sh"
        shutil.copyfile(ROOT / "scripts/setup-maps.sh", self.script)
        assets = self.root / "assets/geography"
        assets.mkdir(parents=True)
        shutil.copyfile(ROOT / "assets/geography/VersaTiles.LICENSE", assets / "VersaTiles.LICENSE")
        executable = self.root / "versatiles"
        executable.write_text("#!/bin/sh\necho 'versatiles 5.13.0'\n")
        executable.chmod(0o755)
        self.archive = self.root / "release.tar.gz"
        with tarfile.open(self.archive, "w:gz") as archive:
            archive.add(executable, arcname="versatiles")
        digest = hashlib.sha256(self.archive.read_bytes()).hexdigest()
        manifest = (ROOT / "scripts/versatiles-release.env").read_text()
        (scripts / "versatiles-release.env").write_text(re.sub(r"(?<==)[a-f0-9]{64}", digest, manifest))
        self.bin = self.root / "bin"
        self.bin.mkdir()
        uname = self.bin / "uname"
        uname.write_text('#!/bin/sh\ncase "$1" in -s) echo "$TEST_OS";; -m) echo "$TEST_ARCH";; *) exit 1;; esac\n')
        uname.chmod(0o755)
        curl = self.bin / "curl"
        curl.write_text(f"#!{sys.executable}\n" + """import os, pathlib, shutil, sys
args = sys.argv[1:]
url = next(a for a in args if a.startswith('https://'))
with open(os.environ['TEST_CURL_LOG'], 'a') as log: log.write(url + '\\n')
shutil.copyfile(os.environ['TEST_ARCHIVE'], args[args.index('-o') + 1])
""")
        curl.chmod(0o755)
        self.home = self.root / "home with spaces"
        self.log = self.root / "downloads.log"
        self.env = {"HOME": str(self.home), "PATH": f"{self.bin}:/usr/bin:/bin",
                    "TEST_OS": "Darwin", "TEST_ARCH": "arm64",
                    "TEST_ARCHIVE": str(self.archive), "TEST_CURL_LOG": str(self.log)}

    def run_setup(self, *args, **environment):
        return subprocess.run(["/bin/bash", str(self.script), *map(str, args)],
                              env=self.env | environment, capture_output=True, text=True, timeout=20)

    def test_native_archives_and_platform_data_paths(self):
        for system, arch, package, data in [
            ("Darwin", "arm64", "macos-aarch64", self.home / "Library/Application Support/Snapx"),
            ("Darwin", "x86_64", "macos-x86_64", self.home / "Library/Application Support/Snapx"),
            ("Linux", "aarch64", "linux-musl-aarch64", self.home / ".local/share/snapx"),
            ("Linux", "x86_64", "linux-musl-x86_64", self.home / ".local/share/snapx"),
        ]:
            with self.subTest(system=system, arch=arch):
                shutil.rmtree(self.home, ignore_errors=True)
                result = self.run_setup(TEST_OS=system, TEST_ARCH=arch)
                self.assertEqual(result.returncode, 0, result.stderr)
                binary = data / "bin/versatiles"
                self.assertTrue(os.access(binary, os.X_OK))
                self.assertTrue((data / "bin/versatiles.LICENSE").is_file())
                self.assertTrue(self.log.read_text().splitlines()[-1].endswith(f"/v5.13.0/versatiles-{package}.tar.gz"))

    def test_macos_ignores_linux_xdg_location(self):
        result = self.run_setup(XDG_DATA_HOME=str(self.root / "xdg"))
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertTrue((self.home / "Library/Application Support/Snapx/bin/versatiles").is_file())
        self.assertFalse((self.root / "xdg").exists())

    def test_linux_xdg_and_snapx_root_match_runtime_paths(self):
        xdg = self.root / "xdg"
        result = self.run_setup(TEST_OS="Linux", XDG_DATA_HOME=str(xdg))
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertTrue((xdg / "snapx/bin/versatiles").is_file())
        isolated = self.root / "isolated"
        result = self.run_setup(SNAPX_ROOT=str(isolated))
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertTrue((isolated / "data/bin/versatiles").is_file())

    def test_bundle_destination_and_cached_install_need_no_download(self):
        binary = self.root / "vendor/bin/versatiles"
        result = self.run_setup("--destination", binary)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.log.unlink()
        result = self.run_setup("--destination", binary)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertFalse(self.log.exists(), "a verified working release should be reused")

    def test_corrupt_download_preserves_previous_converter(self):
        binary = self.root / "vendor/bin/versatiles"
        binary.parent.mkdir(parents=True)
        previous = b"#!/bin/sh\necho 'old converter'\n"
        binary.write_bytes(previous)
        binary.chmod(0o755)
        self.archive.write_bytes(b"corrupt archive")
        result = self.run_setup("--destination", binary)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("checksum mismatch", result.stderr)
        self.assertEqual(binary.read_bytes(), previous)
        self.assertEqual(list(binary.parent.glob(".versatiles-setup.*")), [])

    def test_unsupported_targets_and_relative_destinations_fail_before_download(self):
        for arguments, environment in [([], {"TEST_OS": "Windows"}),
                                       ([], {"TEST_ARCH": "unknown"}),
                                       (["--destination", "relative/path"], {})]:
            with self.subTest(arguments=arguments, environment=environment):
                result = self.run_setup(*arguments, **environment)
                self.assertNotEqual(result.returncode, 0)
                self.assertFalse(self.log.exists())


if __name__ == "__main__":
    unittest.main()
