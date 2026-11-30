#!/usr/bin/env python3
"""Benchmark the desktop's current search settings in a private workspace."""
import argparse
import json
import os
from pathlib import Path
import sys
import tempfile

from scripts.bench import runner


def desktop_settings(path):
    try:
        settings = json.loads(path.read_text(encoding='utf-8'))
    except FileNotFoundError:
        return {}
    if not isinstance(settings, dict):
        raise ValueError('Snapx settings must be a JSON object')
    return settings


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', type=Path, default=Path('target/release/snapx'))
    parser.add_argument('--output', type=Path, default=Path('benchmark-output'))
    parser.add_argument('--settings', type=Path, help='desktop settings JSON (defaults to the local Snapx configuration)')
    parser.add_argument('--suite', choices=runner.SUITES, default='en-ar-v1')
    parser.add_argument('--profile', choices=runner.PROFILES, default='full')
    parser.add_argument('--mode', choices=('hybrid', 'lexical'), default='hybrid')
    parser.add_argument('--index-fixed-vectors', action='store_true')
    parser.add_argument('--candidate-trace', action='store_true')
    parser.add_argument('--repetitions', type=int, default=1)
    args = parser.parse_args(argv)
    if args.profile == 'pilot' and args.suite != 'natural-v1':
        parser.error('the pilot profile is available for natural-v1')
    _, config_dir = runner.desktop_directories(os.environ)
    settings_path = args.settings or config_dir / 'settings.json'
    settings = desktop_settings(settings_path)
    args.output.mkdir(parents=True, exist_ok=True)
    run = Path(tempfile.mkdtemp(prefix='run-', dir=args.output.resolve()))
    print(f'Benchmark output: {run}', flush=True)
    print(f'Suite: {args.suite} ({args.profile}); building a private index, then running searches.', flush=True)
    command = ['--binary', str(args.binary), '--workspace', str(run / 'corpus'),
               '--out', str(run / 'results'), '--suite', args.suite, '--mode', args.mode,
               '--profile', args.profile, '--repetitions', str(args.repetitions),
               '--desktop-settings-json', json.dumps(settings, ensure_ascii=False)]
    if args.index_fixed_vectors:
        command.append('--index-fixed-vectors')
    if args.candidate_trace:
        command.append('--candidate-trace')
    return runner.main(command)



if __name__ == '__main__':
    try:
        sys.exit(main())
    except (OSError, ValueError, RuntimeError) as exc:
        print(f'Benchmark failed: {exc}', file=sys.stderr)
        sys.exit(1)
