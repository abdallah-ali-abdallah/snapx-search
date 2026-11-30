#!/usr/bin/env python3
"""Strict supplemental test gate, without changing the comparable coverage scope.

Runs both ordinary Cargo matrices, every discovered ignored fixture, optimized
benchmarks, Python tests, and doctests. Missing fixtures, warnings, or an omitted
ignored test fail the final manifest.
"""
import argparse
import contextlib
import datetime
import hashlib
import json
import os
from pathlib import Path
import re
import selectors
import signal
import subprocess
import sys
import tempfile
import time


SUMMARY = re.compile(r"test result: (ok|FAILED)\. (\d+) passed; (\d+) failed; (\d+) ignored;")
DIAGNOSTIC = re.compile(r"(?:^|\s)(?:warning\s*:|(?:[\w.-]+-)?(?:WARNING|CRITICAL|ERROR)\s*\*\*|Fatal server error|FATAL:|Traceback \(most recent call last\))", re.I)
SKIPPED = re.compile(r"(?:^|\n)\s*skipped\s*:|\bOK\s*\(skipped=\d+\)|\.\.\.\s+skipped\s", re.I)


def http_desktop_flags(project):
    metadata = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--offline", "--no-deps", "--format-version", "1"], cwd=project,
    ))
    flags = ["--no-default-features"]
    if any(package["name"] == "snapx-app" and "desktop" in package["features"] for package in metadata["packages"]):
        flags += ["--features", "desktop"]
    return flags


def sha256(path):
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()


def source_files(project):
    folders = ('src', 'tests', 'apps', 'crates', 'csrc', 'assets')
    suffixes = {'.rs', '.c', '.h', '.m', '.toml', '.css', '.tsv', '.txt', '.json', '.zip'}
    files = [file for folder in folders for file in (project / folder).rglob('*')
             if file.is_file() and file.suffix in suffixes]
    files += [project / name for name in ('Cargo.toml', 'Cargo.lock', 'build.rs', 'rust-toolchain.toml')
              if (project / name).is_file()]
    return {str(path.relative_to(project)): sha256(path) for path in sorted(files)}


def python_source_files(project):
    return {str(path.relative_to(project)): sha256(path)
            for folder in ('ocr', 'scripts', 'tests') for path in sorted((project / folder).rglob('*.py'))}


def inspect_log(text):
    artifacts, warnings, errors, runtime, skips = {}, [], [], [], []
    for line in text.splitlines():
        try:
            event = json.loads(line)
        except (ValueError, TypeError):
            event = None
        if isinstance(event, dict) and event.get('reason') == 'compiler-message':
            message = event.get('message', {})
            if message.get('level') == 'warning':
                warnings.append(message.get('message', 'compiler warning'))
            if message.get('level') in ('error', 'ice'):
                errors.append(message.get('message', 'compiler error'))
        elif isinstance(event, dict) and event.get('reason') == 'compiler-artifact':
            if event.get('profile', {}).get('test') and event.get('executable'):
                target = event['target']
                key = target['kind'][0] + ':' + target['name']
                artifacts[key] = {'target': key, 'executable': event['executable']}
        elif DIAGNOSTIC.search(line):
            runtime.append(line[:1000])
        if SKIPPED.search(line):
            skips.append(line[:1000])
    return {'artifacts': list(artifacts.values()), 'compiler_warnings': warnings,
            'compiler_errors': errors, 'runtime_diagnostics': runtime, 'implicit_skips': skips}


def listed_tests(text):
    return sorted(line.removesuffix(': test') for line in text.splitlines() if line.endswith(': test'))


def explicit_success(text):
    summaries = SUMMARY.findall(text)
    # A fixture may explicitly run a child libtest process. Its final parent
    # result must execute this exact case, and every nested summary must pass.
    return bool(summaries) and summaries[-1] == ('ok', '1', '0', '0') and all(state == 'ok' and failed == '0' and ignored == '0' for state, _, failed, ignored in summaries)


def ignored_key(target, name):
    return target + '::' + name


def registry_omissions(registry):
    return sorted(key for key, value in registry.items() if not any(item.get('passed') for item in value['executions']))


def manifest_counts(record, registry):
    omitted = registry_omissions(registry)
    return {'omitted_ignored_tests': omitted, 'declared_ignored_count': len(registry),
            'executed_ignored_count': len(registry) - len(omitted),
            'warning_count': sum(len(stage['compiler_warnings']) + len(stage['runtime_diagnostics']) for stage in record['stages'])
                + len(record.get('display_diagnostics', []))
                + sum(len(values) for values in record.get('auxiliary_diagnostics', {}).values()),
            'error_count': sum(len(stage['compiler_errors']) for stage in record['stages']),
            'failed_stage_count': sum(not stage['passed'] for stage in record['stages'])}


def private_environment(root, models, original_ocr=None):
    env = os.environ.copy()
    for key in ('DISPLAY', 'WAYLAND_DISPLAY', 'DBUS_SESSION_BUS_ADDRESS', 'SNAPX_WRITE_REFERENCE',
                'LLVM_PROFILE_FILE', 'RUST_TEST_NOCAPTURE', 'SNAPX_EMBED_MODEL', 'SNAPX_ROOT'):
        env.pop(key, None)
    for variable, leaf in [('XDG_CONFIG_HOME', 'config'), ('XDG_DATA_HOME', 'data'),
                           ('XDG_CACHE_HOME', 'cache'), ('XDG_STATE_HOME', 'state'), ('XDG_RUNTIME_DIR', 'runtime')]:
        directory = root / leaf
        directory.mkdir(parents=True, exist_ok=True, mode=0o700)
        env[variable] = str(directory)
    if original_ocr and original_ocr.is_dir():
        linked = root / 'data/snapx/ocr'
        linked.parent.mkdir(parents=True, exist_ok=True)
        if not linked.exists():
            linked.symlink_to(original_ocr, target_is_directory=True)
    env.update(SNAPX_MODELS=str(models), SNAPX_DEVICE='cpu', PYTHONDONTWRITEBYTECODE='1',
               SNAPX_EMBED_URL='http://127.0.0.1:9/v1/embeddings',
               GDK_DISABLE='gl,vulkan', GSK_RENDERER='cairo', GDK_BACKEND='x11',
               GTK_A11Y='none', NO_AT_BRIDGE='1', GIO_USE_VFS='local',
               XDG_CURRENT_DESKTOP='gtk', GDK_DEBUG='no-portals', GSETTINGS_BACKEND='memory')
    return env


@contextlib.contextmanager
def display(executable, output):
    log = output / 'xvfb.log'
    with log.open('w') as stream:
        child = subprocess.Popen([str(executable), '-displayfd', '1', '-screen', '0', '1280x900x24', '-nolisten', 'tcp'],
                                 stdout=subprocess.PIPE, stderr=stream, text=True)
        try:
            with selectors.DefaultSelector() as ready:
                ready.register(child.stdout, selectors.EVENT_READ)
                if not ready.select(10):
                    raise RuntimeError('Private Xvfb did not publish its display; inspect xvfb.log')
                number = child.stdout.readline().strip()
            if not number.isdigit():
                raise RuntimeError('Private Xvfb failed; inspect xvfb.log')
            yield ':' + number
        finally:
            child.terminate()
            try:
                child.wait(timeout=10)
            except subprocess.TimeoutExpired:
                child.kill()
                child.wait()


class Runner:
    def __init__(self, args):
        self.args = args
        self.project = args.project.resolve()
        self.output = args.output.resolve()
        self.output.mkdir(parents=True, exist_ok=True)
        self.registry = {}
        self.record = {'schema_version': 1, 'started_utc': datetime.datetime.now(datetime.timezone.utc).isoformat(),
                       'scope': 'ordinary HTTP/native all-targets; all ignored test union; optimized benchmarks; doctests including ignored; Python; private desktop CLI',
                       'coverage_scope_unchanged': True, 'inventory_complete': False,
                       'stages': [], 'ignored_inventory': self.registry}
        self.record['runner_sha256'] = sha256(Path(__file__))
        self.record['python_source_files'] = python_source_files(self.project)
        self.record['source_commit'] = subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=self.project, text=True).strip()
        self.record['source_files'] = source_files(self.project)
        self.record['source_sha256'] = hashlib.sha256(json.dumps(self.record['source_files'], sort_keys=True, separators=(',', ':')).encode()).hexdigest()
        self.record['source_status'] = subprocess.check_output(['git', 'status', '--porcelain=v1'], cwd=self.project, text=True).splitlines()
        self.original_ocr = Path(os.environ.get('XDG_DATA_HOME', str(Path.home() / '.local/share'))) / 'snapx/ocr'

    def execute(self, name, command, env, timeout=1800, exact=False):
        log = self.output / (name + '.log')
        started = time.monotonic()
        with log.open('w') as stream:
            child = subprocess.Popen(command, cwd=self.project, env=env, stdout=stream,
                                     stderr=subprocess.STDOUT, start_new_session=True)
            try:
                code = child.wait(timeout=timeout)
            except subprocess.TimeoutExpired:
                os.killpg(child.pid, signal.SIGKILL)
                child.wait()
                code = 124
                stream.write('\nStrict test stage exceeded its deadline.\n')
            except BaseException:
                # Interactive interruption must not leave a Cargo/test subprocess
                # writing to the reused target after the gate has stopped.
                if child.poll() is None:
                    os.killpg(child.pid, signal.SIGKILL)
                    child.wait()
                raise
        text = log.read_text(errors='replace')
        details = inspect_log(text)
        passed = code == 0 and not any(details[key] for key in ('compiler_warnings', 'compiler_errors', 'runtime_diagnostics', 'implicit_skips'))
        if exact:
            passed = passed and explicit_success(text)
        stage = {'name': name, 'command': list(map(str, command)), 'exit': code, 'passed': passed,
                 'seconds': time.monotonic() - started, 'log': str(log), **details}
        self.record['stages'].append(stage)
        self.save()
        print(f"{name}: {'PASS' if passed else 'FAIL'}", flush=True)
        return stage

    def save(self):
        self.record.update(manifest_counts(self.record, self.registry))
        (self.output / 'manifest.json').write_text(json.dumps(self.record, indent=2) + '\n')

    def inventory(self, artifact, backend, env):
        binary = artifact['executable']
        suffix = hashlib.sha256((backend + artifact['target']).encode()).hexdigest()[:12]
        stage = self.execute('inventory-' + suffix, [binary, '--list', '--ignored'], env, timeout=30)
        if not stage['passed']:
            raise RuntimeError('Ignored-test discovery failed or emitted a diagnostic')
        text = Path(stage['log']).read_text()
        for name in listed_tests(text):
            key = ignored_key(artifact['target'], name)
            entry = self.registry.setdefault(key, {'target': artifact['target'], 'test': name,
                'declared_ignored': True, 'available_backends': [], 'executions': []})
            entry['available_backends'].append(backend)
        self.save()
        return listed_tests(text)

    def explicit(self, artifact, name, backend, env, phase, prefix=(), timeout=180):
        command = [*prefix, artifact['executable'], name, '--ignored', '--exact', '--nocapture', '--test-threads=1']
        stage = self.execute(phase, command, env, timeout=timeout, exact=True)
        self.registry[ignored_key(artifact['target'], name)]['executions'].append({
            'backend': backend, 'phase': phase, 'passed': stage['passed'],
            'binary_sha256': sha256(artifact['executable'])})
        self.save()
        return stage

    def import_library_benchmarks(self, path):
        evidence = json.loads(path.read_text())
        if evidence.get('source_files') != self.record['source_files']:
            raise RuntimeError('Optimized benchmark evidence does not match the final Rust source snapshot')
        if not evidence.get('ok') or evidence.get('build_warning_count') or evidence.get('build_error_count'):
            raise RuntimeError('Optimized benchmark evidence reports a failed or warning-producing build')
        for item in evidence['tests']:
            name = item.get('name', item.get('test'))
            key = ignored_key('lib:snapx', name)
            if key not in self.registry:
                raise RuntimeError('Optimized benchmark evidence contains an undiscovered ignored test')
            if item.get('exit_code') != 0 or item.get('passed') != 1 or item.get('failed') or item.get('ignored') or sha256(item['executable']) != item['executable_sha256']:
                raise RuntimeError('Optimized benchmark executable/result proof is invalid')
            log = Path(item.get('log', item.get('log_path', '')))
            details = inspect_log(log.read_text())
            if not explicit_success(log.read_text()) or any(details[k] for k in ('compiler_warnings', 'compiler_errors', 'runtime_diagnostics', 'implicit_skips')):
                raise RuntimeError('Optimized benchmark evidence is not a clean explicit single-test execution')
            self.registry[key]['executions'].append({'backend': 'optimized-http', 'phase': 'external-optimized-library',
                'passed': True, 'evidence_manifest': str(path), 'log': str(log)})
        self.record['optimized_library_evidence'] = str(path)
        self.save()

    def run(self):
        flags = (os.environ.get('RUSTFLAGS', '') + ' ' + os.environ.get('CARGO_ENCODED_RUSTFLAGS', '').replace('\x1f', ' '))
        if re.search(r'(?:^|\s)-A(?:\s|[A-Za-z_])|--cap-lints', flags):
            raise RuntimeError('Inherited lint-suppression flags are incompatible with the strict warning gate')
        models = self.args.models.resolve()
        for name in ('embeddinggemma-2-Q8_0.gguf', 'mmproj-embeddinggemma-2-Q8_0.gguf'):
            if not (models / name).is_file():
                raise RuntimeError('Both installed native model resources are required; no prerequisite skips are allowed')
        http_flags = http_desktop_flags(self.project)
        with display(self.args.xvfb, self.output) as screen:
            for backend, flags in [('http', http_flags), ('native', ['--features', 'native_epub'])]:
                env = private_environment(self.output / ('sandbox-' + backend), models, self.original_ocr)
                env['CARGO_TARGET_DIR'] = str(self.args.target_dir.resolve())
                env.setdefault('CARGO_BUILD_JOBS', '8')
                # Ordinary unit contracts include the untouched environment's
                # feature-dependent defaults. Endpoint isolation belongs to the
                # GUI fixtures, not a global override of those contracts.
                env.pop('SNAPX_EMBED_URL', None)
                stage = self.execute(backend + '-ordinary', ['cargo', 'test', '--workspace', '--locked', '--offline', '--all-targets', '--message-format=json', *flags, '--', '--test-threads=4', '--show-output'], env)
                if not stage['passed']:
                    raise RuntimeError('Ordinary matrix failed the strict warning/error/skip gate; inspect its log')
                for artifact in stage['artifacts']:
                    for index, name in enumerate(self.inventory(artifact, backend, env)):
                        key = ignored_key(artifact['target'], name)
                        if artifact['target'] == 'lib:snapx' or name.startswith('performance_bench::'):
                            continue  # Explicit optimized stages below must account for these entries.
                        if artifact['target'] == 'bin:snapx-quick':
                            gui = private_environment(self.output / f'gtk-{backend}-{index}', models, self.original_ocr)
                            gui['DISPLAY'] = screen
                            gui['SNAPX_UI_CAPTURE_DIR'] = str(self.output / 'screenshots')
                            self.explicit(artifact, name, backend, gui, f'gtk-{backend}-{index}', prefix=['dbus-run-session', '--'])
                        elif artifact['target'] in {'test:decision_managed_real', 'test:decision_search_real'}:
                            if any(item.get('passed') for item in self.registry[key]['executions']):
                                continue
                            self.explicit(artifact, name, backend, env, 'managed-' + artifact['target'].split(':')[1], timeout=600)
                        elif artifact['target'] == 'lib:snapx_app':
                            if any(item.get('passed') for item in self.registry[key]['executions']):
                                continue
                            self.explicit(artifact, name, backend, env, f'app-live-{backend}-{index}', timeout=240)
                        else:
                            raise RuntimeError('An ignored integration test has no explicit safe fixture adapter: ' + artifact['target'])
                self.execute(backend + '-doctests', ['cargo', 'test', '--workspace', '--doc', '--locked', '--offline', '--message-format=json', *flags, '--', '--include-ignored'], env)
            if self.args.lib_bench_manifest:
                self.import_library_benchmarks(self.args.lib_bench_manifest.resolve())
            else:
                release = self.execute('optimized-library-build', ['cargo', 'test', '--lib', '--release', '--locked', '--offline', *http_flags, '--no-run', '--message-format=json'], env)
                if not release['passed']:
                    raise RuntimeError('Optimized library build failed the strict gate')
                artifact = next(item for item in release['artifacts'] if item['target'] == 'lib:snapx')
                for index, name in enumerate(self.inventory(artifact, 'optimized-http', env)):
                    self.explicit(artifact, name, 'optimized-http', env, f'optimized-library-{index}', timeout=180)
            release = self.execute('optimized-launcher-build', ['cargo', 'test', '-p', 'snapx-gtk', '--bin', 'snapx-quick', '--release', '--locked', '--offline', '--no-default-features', '--no-run', '--message-format=json'], env)
            if not release['passed']:
                raise RuntimeError('Optimized launcher build failed the strict gate')
            artifact = next(item for item in release['artifacts'] if item['target'] == 'bin:snapx-quick')
            name = 'performance_bench::launcher_replay'
            key = ignored_key(artifact['target'], name)
            if key not in self.registry:
                raise RuntimeError('The opt-in launcher benchmark was not discovered in the ordinary matrix')
            with tempfile.TemporaryDirectory(prefix='snapx-strict-bench-') as temporary:
                bench = private_environment(Path(temporary), models)
                config = Path(bench['XDG_CONFIG_HOME']) / 'snapx'
                config.mkdir()
                (config / 'settings.json').write_text(json.dumps({'roots': [], 'onboarded': True, 'launcher_auto_index': False, 'omarchy_integration': False}))
                (config / 'clipboard.json').write_text('{"enabled":false}')
                bench.update(DISPLAY=screen, SNAPX_BENCH_ISOLATED='1', SNAPX_BENCH_OUTPUT=str(self.output / 'launcher-replay.json'))
                self.explicit(artifact, name, 'optimized-http', bench, 'optimized-launcher-replay', prefix=['dbus-run-session', '--'], timeout=240)
            launcher = self.execute('desktop-cli-build', ['cargo', 'build', '-p', 'snapx-gtk', '--bin', 'snapx-quick', '--locked', '--offline', '--no-default-features', '--message-format=json'], env)
            if not launcher['passed']:
                raise RuntimeError('Desktop CLI build failed the strict gate')
            self.execute('desktop-cli', [self.args.python, str(self.project / 'scripts/testbed/smoke_desktop_cli.py'), '--binary', str(self.args.target_dir.resolve() / 'debug/snapx-quick'), '--output', str(self.output / 'desktop-cli'), '--xvfb', str(self.args.xvfb)], env, timeout=100)
        experimental = self.execute('experimental-ocr-units', ['cargo', 'test', '--features', 'native_ocr', '--bin', 'snapx-ocr-line-experimental', '--locked', '--offline', '--message-format=json', '--', '--show-output'], env)
        for artifact in experimental['artifacts']:
            if self.inventory(artifact, 'native_ocr', env):
                raise RuntimeError('An experimental ignored test requires an explicit safe fixture adapter')
        self.record['inventory_complete'] = True
        server = inspect_log((self.output / 'xvfb.log').read_text())
        self.record['display_diagnostics'] = server['runtime_diagnostics']
        self.record['auxiliary_diagnostics'] = {}
        for leaf in ('xvfb.log', 'app.log'):
            path = self.output / 'desktop-cli' / leaf
            if path.is_file():
                diagnostics = inspect_log(path.read_text(errors='replace'))['runtime_diagnostics']
                self.record['auxiliary_diagnostics'][str(path.relative_to(self.output))] = diagnostics
        pyenv = private_environment(self.output / 'python-sandbox', models)
        self.execute('python-tests', [self.args.python, '-m', 'unittest', 'discover', '-s', 'tests', '-p', 'test_*.py', '-v'], pyenv, timeout=180)
        self.execute('installer-fixture', ['bash', 'tests/install_rust.sh'], pyenv, timeout=180)
        self.record['source_unchanged'] = source_files(self.project) == self.record['source_files']
        self.record['python_source_unchanged'] = python_source_files(self.project) == self.record['python_source_files']
        self.record['omitted_ignored_tests'] = registry_omissions(self.registry)
        self.record['declared_ignored_count'] = len(self.registry)
        self.record['executed_ignored_count'] = len(self.registry) - len(self.record['omitted_ignored_tests'])
        self.record['warning_count'] = sum(len(stage['compiler_warnings']) + len(stage['runtime_diagnostics']) for stage in self.record['stages']) + len(self.record['display_diagnostics']) + sum(len(values) for values in self.record['auxiliary_diagnostics'].values())
        self.record['error_count'] = sum(len(stage['compiler_errors']) for stage in self.record['stages'])
        self.record['passed'] = self.record['inventory_complete'] and self.record['source_unchanged'] and self.record['python_source_unchanged'] and not self.record['omitted_ignored_tests'] and not self.record['warning_count'] and not self.record['error_count'] and all(stage['passed'] for stage in self.record['stages'])
        self.record['finished_utc'] = datetime.datetime.now(datetime.timezone.utc).isoformat()
        self.save()
        return 0 if self.record['passed'] else 1


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--project', type=Path, default=Path(__file__).resolve().parents[2])
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--target-dir', type=Path, required=True)
    parser.add_argument('--models', type=Path, required=True)
    parser.add_argument('--xvfb', type=Path, required=True, help='Xvfb or a private fixture wrapper; its diagnostics also fail the gate')
    parser.add_argument('--python', default=sys.executable)
    parser.add_argument('--lib-bench-manifest', type=Path)
    args = parser.parse_args()
    runner = Runner(args)
    try:
        return runner.run()
    except Exception as error:
        runner.record['passed'] = False
        runner.record['failure'] = str(error)
        runner.save()
        print('Strict test gate failed; inspect manifest.json and stage logs.', file=sys.stderr)
        return 1


if __name__ == '__main__':
    raise SystemExit(main())
