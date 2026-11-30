"""Replay saved product settings against frozen indexes, then create Arabic charts.

The cohorts are regression data already used in earlier rounds. This command
does not relabel them as a fresh independent holdout and never reindexes them.
Providers/models run serially, including app-owned llama.cpp executables.
"""
import argparse
import hashlib
import json
from pathlib import Path
import sqlite3
import subprocess
import sys
from contextlib import closing

from scripts.bench import routing_report


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', required=True, type=Path)
    parser.add_argument('--baseline', required=True, type=Path, help='Completed multimodal baseline folder')
    parser.add_argument('--documents-baseline', type=Path)
    parser.add_argument('--configs', required=True, nargs='+', type=Path, help='Saved desktop-settings JSON files')
    parser.add_argument('--out', required=True, type=Path)
    parser.add_argument('--repetitions', type=int, default=1, help='Must match the supplied baseline for paired charts')
    parser.add_argument('--resume', action='store_true')
    args = parser.parse_args(argv)
    binary = args.binary.resolve(strict=True)
    if args.repetitions < 1:
        parser.error('repetitions must be positive')
    configurations = [(p.resolve(strict=True), json.loads(p.read_text(encoding='utf-8'))) for p in args.configs]
    if len({p.stem for p, _ in configurations}) != len(configurations):
        parser.error('configuration filenames must have unique stems')
    cohorts = [('prospective', args.baseline.resolve(strict=True))]
    if args.documents_baseline:
        cohorts.append(('documents', args.documents_baseline.resolve(strict=True)))
    for _, baseline in cohorts:
        document = json.loads((baseline / 'report.json').read_text(encoding='utf-8'))
        repetitions = document['run_info']['system'].get('repetitions', 1)
        if repetitions != args.repetitions:
            parser.error(f'paired charts require baseline repetitions={repetitions}; regenerate a matching baseline before changing repetitions')
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=True)
    matrix = {'purpose': 'product regression on previously observed frozen cohorts; no new holdout claim',
              'binary': str(binary), 'binary_sha256': hashlib.sha256(binary.read_bytes()).hexdigest(),
              'repetitions': args.repetitions, 'runs': []}
    reports = {'prospective': [], 'documents': []}
    for cohort, baseline in cohorts:
        reports[cohort].append(baseline / 'report.json')
        for config_path, config in configurations:
            destination = out / cohort / config_path.stem
            strategy = 'preplan_compact_rules_status' if config.get('decision', {}).get('enabled', False) else 'rules_residual_status'
            command = [sys.executable, '-m', 'scripts.bench.experiments', '--baseline', str(baseline),
                       '--out', str(destination), '--native', '--binary', str(binary), '--strategy', strategy,
                       '--split', 'test', '--product-settings', str(config_path), '--async-decision',
                       '--repetitions', str(args.repetitions)]
            if args.resume:
                command.append('--resume')
            print(f'Running {cohort}/{config_path.stem}', flush=True)
            result = subprocess.run(command, check=False)
            if result.returncode:
                raise RuntimeError(f'Benchmark failed for {cohort}/{config_path.stem}; see {destination}')
            # EOF in Server.close() must let the host reap every managed server.
            pids = set()
            with closing(sqlite3.connect(destination / 'runs.sqlite')) as db:
                for (raw,) in db.execute('SELECT reply_json FROM results WHERE reply_json IS NOT NULL'):
                    trace = json.loads(raw).get('decision_trace', {}).get('native') or {}
                    pid = (trace.get('runtime') or {}).get('pid')
                    if pid:
                        pids.add(pid)
            remaining = [pid for pid in pids if Path(f'/proc/{pid}').exists()]
            managed = config.get('decision', {}).get('enabled', False) and config.get('decision', {}).get('source') == 'managed'
            if managed and not pids:
                raise RuntimeError('Managed mode returned no owned PID evidence; cleanup cannot be verified: ' + str(destination))
            entry = {'cohort': cohort, 'configuration': str(config_path),
                     'configuration_sha256': hashlib.sha256(config_path.read_bytes()).hexdigest(),
                     'report': str(destination / 'report.json'), 'command': command,
                     'managed_pids': sorted(pids), 'managed_pids_remaining': remaining}
            matrix['runs'].append(entry)
            (out / 'matrix.json').write_text(json.dumps(matrix, ensure_ascii=False, indent=2) + '\n', encoding='utf-8')
            if remaining:
                raise RuntimeError('Managed child remained after search-host EOF: ' + str(remaining))
            reports[cohort].append(destination / 'report.json')
    routing_report.build(prospective=reports['prospective'], documents=reports['documents'], out=out, product_regression=True)
    print('Arabic comparison charts: ' + str(out / 'index.html'))
    return 0


if __name__ == '__main__':
    raise SystemExit(main())
