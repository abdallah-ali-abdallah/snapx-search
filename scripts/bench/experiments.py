"""Run decision-assisted search against a frozen baseline index and corpus.

The model receives the user's query, clock context and actual indexed evidence.
Judgments are used only after inference for evaluation, never for planning.
"""
import argparse
from contextlib import closing
from datetime import datetime, timezone
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import sqlite3
import time
from urllib.request import Request, build_opener, ProxyHandler
from urllib.parse import urlsplit, urlunsplit

from scripts.bench import decision, decision_rerank, decision_select, report, router, runner, storage, temporal

ROUTE_STRATEGIES = tuple('route_' + variant for variant in router.VARIANTS)
NATIVE_ROUTER_VARIANTS = ('rules_status', 'rules_residual_status', 'rules_focus_status',
                          'preplan_compact_rules_status', 'preplan_compact_focus')
NATIVE_ROUTER_STRATEGIES = NATIVE_ROUTER_VARIANTS + tuple('route_' + v for v in NATIVE_ROUTER_VARIANTS)


def clock_context(query, threshold, suite_root):
    original = query.get('context', {})
    context = {k: original[k] for k in ('reference_now', 'reference_time', 'timezone', 'week_start', 'weekstart') if k in original}
    context.update(dev_confidence_threshold=threshold, verification_threshold=threshold,
                   model_timeout_seconds=30, asset_root=str(suite_root / 'assets'))
    return context


def indexed_evidence(connection, hits, limit=5):
    """Read original indexed text, not hidden fixture annotations or source scripts."""
    result = []
    for index, original in enumerate(hits):
        hit = dict(original)
        if index < limit:
            rows = connection.execute('''SELECT COALESCE(fts.original,fts.body)
                FROM files f JOIN segments s ON s.file=f.id JOIN fts ON fts.rowid=s.id
                WHERE f.path=? AND s.kind!='name' ORDER BY (s.id=?) DESC,s.id LIMIT 6''',
                (hit['path'], hit.get('segment_id', -1))).fetchall()
            text = '\n'.join(row[0] for row in rows if row[0])[:6000]
            if text:
                hit['retrieval_excerpt'] = hit.get('excerpt')
                hit['excerpt'] = text
                hit['evidence_source'] = 'indexed_text'
        result.append(hit)
    return result


def frozen_environment(baseline, out):
    env = os.environ.copy()
    for key, value in baseline['run_info']['system']['environment'].items():
        if key.startswith(('SNAPX_', 'TESSDATA_')) and value is not None:
            env[key] = str(value)
    for key in ('CONFIG', 'DATA', 'CACHE', 'STATE', 'RUNTIME'):
        path = out / ('xdg-' + key.lower())
        path.mkdir(parents=True, exist_ok=True, mode=0o700)
        env['XDG_' + key + ('_DIR' if key == 'RUNTIME' else '_HOME')] = str(path)
    env.pop('LLVM_PROFILE_FILE', None)
    return env


def fetch_candidates(server, original_query, plan, fetch='planned', candidate_limit=10):
    """Fetch from original/source-derived text with identical safe constraints.

    Dual retrieval fuses ranks, deduplicating each path within and across lists.
    It reads no judgments and does not inspect unindexed source sidecars.
    """
    if fetch not in ('planned', 'original', 'dual') or candidate_limit not in (10, 20):
        raise ValueError('invalid candidate fetch policy')
    planned = plan['query']
    texts = [original_query] if fetch == 'original' else [planned]
    if fetch == 'dual' and original_query != planned:
        texts.append(original_query)
    replies, calls, total_ms = [], [], 0.
    for text in texts:
        request = {'id': 1, 'op': 'search', 'query': text, 'meaning': True, 'limit': candidate_limit}
        request.update({k: plan['request'][k] for k in ('kinds', 'filters') if k in plan['request']})
        reply, elapsed = server.request(request)
        if reply.get('meaning') is not True:
            raise RuntimeError('semantic search unavailable')
        replies.append(reply)
        total_ms += elapsed
        calls.append({'query': text, 'request': request, 'client_ms': elapsed, 'returned': len(reply.get('hits', []))})
    reply = dict(replies[0])
    fusion = None
    if len(replies) > 1:
        scores, representatives, origins = {}, {}, {}
        for source, item in enumerate(replies):
            seen = set()
            for rank, hit in enumerate(item.get('hits', []), 1):
                path = hit.get('path')
                if not isinstance(path, str) or path in seen:
                    continue
                seen.add(path)
                scores[path] = scores.get(path, 0.) + 1 / (60 + rank)
                representatives.setdefault(path, hit)
                origins.setdefault(path, []).append({'source': source, 'rank': rank})
        paths = sorted(scores, key=lambda path: -scores[path])[:candidate_limit]
        reply['hits'] = [{**representatives[path], 'fusion_score': scores[path]} for path in paths]
        reply['strong'] = len(reply['hits'])
        fusion = {'method': 'reciprocal_rank_fusion', 'rank_constant': 60, 'dedup': 'path',
                  'candidates': [{'path': path, 'score': scores[path], 'origins': origins[path]} for path in paths]}
    return reply, {'policy': fetch, 'candidate_limit': candidate_limit, 'search_client_ms': total_ms,
                   'request_count': len(calls), 'calls': calls, 'fusion': fusion}


def temporal_context(text, context, probe, strategy):
    """Extract only the actual query and clock; semantic field binding stays separate."""
    tick = time.perf_counter()
    language = 'ar' if re.search(r'[\u0600-\u06ff]', text) else 'en'
    extraction = temporal.extract_temporal(text, context, probe, language=language, strategy=strategy)
    binding = temporal.bind_metadata(text, extraction['entities'])
    safe = {'entities': extraction['entities'], 'binding': binding, 'strategy': strategy}
    return safe, {'extraction': extraction, 'binding': binding, 'client_ms': (time.perf_counter() - tick) * 1000}


def main(argv=None, after_sample=None, after_sample_policy=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--baseline', type=Path, required=True)
    parser.add_argument('--out', type=Path, required=True)
    parser.add_argument('--endpoint', default='http://127.0.0.1:8080/v1/systemone')
    parser.add_argument('--model', default='d3-lite-q8')
    parser.add_argument('--strategy', choices=('rules', 'conservative', 'template', 'semantic', 'verify', 'graded', 'strict_verify', 'plan_verify', 'multimodal', 'select', 'select_set', 'rules_select', 'rules_select_calibrated') + ROUTE_STRATEGIES + NATIVE_ROUTER_VARIANTS, required=True)
    parser.add_argument('--split', choices=('dev', 'validation', 'test', 'all'), default='dev')
    parser.add_argument('--threshold', type=float, default=.7)
    parser.add_argument('--routing-threshold', type=float, default=.7)
    parser.add_argument('--selection-threshold', type=float)
    parser.add_argument('--promotion-threshold', type=float)
    parser.add_argument('--abstention-threshold', type=float)
    parser.add_argument('--selector-policy', choices=('conditional', 'always', 'never'), default='conditional')
    parser.add_argument('--fetch', choices=('planned', 'original', 'dual'), default='planned')
    parser.add_argument('--candidate-limit', type=int, choices=(10, 20), default=10)
    parser.add_argument('--status-evidence-limit', type=int, choices=(5, 10, 20), default=5,
                        help='Explicitly expand status verification; selector remains bounded to five')
    parser.add_argument('--temporal', choices=('none', 'native', 'egyptian_aliases'), default='none')
    parser.add_argument('--temporal-binary', type=Path)
    parser.add_argument('--repetitions', type=int, default=1)
    parser.add_argument('--resume', action='store_true')
    parser.add_argument('--native', action='store_true', help='Evaluate the opt-in Rust serve implementation')
    parser.add_argument('--binary', type=Path, help='Required native candidate executable; baseline remains frozen')
    parser.add_argument('--product-settings', type=Path, help='Replay the desktop decision/search_profile settings using the native candidate')
    parser.add_argument('--async-decision', action='store_true', help='Use the desktop bounded decision worker (native only)')
    args = parser.parse_args(argv)
    product_settings = None
    if args.product_settings or args.async_decision:
        if not args.native:
            parser.error('product settings and async decision require --native')
    if args.product_settings:
        supplied = json.loads(args.product_settings.read_text(encoding='utf-8'))
        product_settings = {'decision': supplied.get('decision', {}), 'search_profile': supplied.get('search_profile', 'balanced')}
        config = product_settings['decision']
        expected = 'preplan_compact_rules_status' if config.get('enabled', False) else 'rules_residual_status'
        if args.strategy != expected:
            parser.error('product settings require --strategy ' + expected)
        api = config.get('api', {})
        args.model = api.get('model', 'd3-lite-q8')
        args.routing_threshold = config.get('policy', {}).get('routing_threshold', .7)
        if config.get('source', 'api') == 'api':
            args.endpoint = api.get('base_url', 'http://127.0.0.1:8080')
    native_router = args.native and args.strategy in NATIVE_ROUTER_STRATEGIES
    # Native owns its complete planner/fetch/refinement path. Never double-call
    # the Python planner or hydrate/rerank native results here.
    routing = args.strategy in ROUTE_STRATEGIES and not args.native
    if args.selection_threshold is None:
        args.selection_threshold = args.threshold
    if args.native and (not args.binary or args.strategy not in ('rules', 'semantic', 'select', 'rules_select', 'rules_select_calibrated', 'verify') + NATIVE_ROUTER_STRATEGIES):
        parser.error('--native requires --binary and a supported native strategy')
    if args.strategy in NATIVE_ROUTER_VARIANTS and not args.native:
        parser.error('canonical native router strategies require --native; use route_* for Python')
    if args.native and (args.promotion_threshold is not None or args.abstention_threshold is not None):
        parser.error('--native does not support split promotion/abstention thresholds')
    if args.native and (args.temporal != 'none' or args.fetch == 'dual' or args.status_evidence_limit != 5 or args.candidate_limit != 10):
        parser.error('--native does not support Python temporal extraction, dual fetch, expanded evidence, or expanded candidates')
    if args.binary and not args.native:
        parser.error('--binary requires --native')
    if args.temporal != 'none' and not routing:
        parser.error('--temporal requires a route_* strategy')
    if args.temporal_binary and args.temporal == 'none':
        parser.error('--temporal-binary requires --temporal')
    if args.status_evidence_limit > args.candidate_limit:
        parser.error('--status-evidence-limit cannot exceed --candidate-limit')
    thresholds = (args.threshold, args.routing_threshold, args.selection_threshold, args.promotion_threshold, args.abstention_threshold)
    if not all(0 <= value <= 1 for value in thresholds if value is not None) or args.repetitions < 1:
        parser.error('threshold must be in [0,1] and repetitions positive')
    base_dir, out = args.baseline.resolve(), args.out.resolve()
    baseline = json.loads((base_dir / 'report.json').read_text())
    if baseline['run_status'] != 'completed':
        raise ValueError('a completed baseline is required')
    suite_root = Path(baseline['run_info']['suite_root'])
    suite_file = suite_root / 'suite.json'
    suite = json.loads(suite_file.read_text())
    suite_hash = runner.digest(suite_file)
    if suite_hash != baseline['run_info']['suite_sha256']:
        raise ValueError('the frozen corpus manifest changed')
    runner.verify_suite(suite_root, suite)
    # Including mtime is essential when time filters are evaluated.
    for asset in suite['assets']:
        value = asset.get('metadata', {}).get('modified')
        if value and abs((suite_root / asset['path']).stat().st_mtime - datetime.fromisoformat(value).timestamp()) > 1:
            raise ValueError('fixture modification time changed: ' + asset['id'])
    queries = [q for q in suite['queries'] if args.split == 'all' or q.get('split') == args.split]
    if not queries:
        raise ValueError('no queries in requested split')
    binary = Path(baseline['run_info']['system']['binary'])
    if runner.digest(binary) != baseline['run_info']['system']['binary_sha256']:
        raise ValueError('frozen baseline executable changed')
    if args.native:
        binary = args.binary.resolve(strict=True)
    system = dict(baseline['run_info']['system'])
    if after_sample_policy is not None:
        system['post_sample_policy'] = after_sample_policy
    if product_settings is not None:
        system['product_settings'] = product_settings
    system['async_decision'] = args.async_decision
    system.update(benchmark_sources=runner.benchmark_sources(), evaluation_split=args.split,
                  repetitions=args.repetitions,
                  decision={'strategy': args.strategy, 'model': args.model if args.strategy not in ('rules',) + router.RULE_VARIANTS + tuple('route_' + v for v in router.RULE_VARIANTS) else 'none',
                            'endpoint': runner.endpoint(args.endpoint), 'threshold': args.threshold,
                            'routing_threshold': args.routing_threshold, 'selection_threshold': args.selection_threshold,
                            'promotion_threshold': args.promotion_threshold, 'abstention_threshold': args.abstention_threshold,
                            'selector_policy': args.selector_policy, 'fetch': args.fetch,
                            'candidate_limit': args.candidate_limit, 'status_evidence_limit': args.status_evidence_limit,
                            'temporal': args.temporal,
                            'threshold_origin': 'development_trial' if args.split == 'dev' else 'frozen_before_evaluation',
                            'evidence': 'actual_indexed_text_only_unless_multimodal'})
    if product_settings is not None:
        system['decision'].update(search_profile=product_settings['search_profile'],
                                  source=product_settings['decision'].get('source', 'api'),
                                  async_decision=args.async_decision,
                                  protocol=product_settings['decision'].get('api', {}).get('protocol', 'auto'),
                                  deadline_ms=product_settings['decision'].get('policy', {}).get('deadline_ms', 250))
        if product_settings['decision'].get('source') == 'managed':
            system['decision']['endpoint'] = None
    if routing or native_router:
        system['decision']['router_version'] = router.ROUTER_VERSION
    if args.temporal != 'none':
        temporal_binary = (args.temporal_binary or temporal.BINARY).resolve()
        system['decision'].update(temporal_binary=str(temporal_binary), temporal_binary_sha256=runner.digest(temporal_binary) if temporal_binary.is_file() else None,
                                  temporal_clock='query_reference_now_and_iana_timezone', temporal_field_policy='modified_only_intersection')
    if args.native:
        system.update(binary=str(binary), binary_sha256=runner.digest(binary))
        system['decision']['implementation'] = 'rust_native_router' if native_router else 'rust_serve'
        if native_router:
            system['decision'].update(extraction='builtin_calendar_alias_rules_not_duckling',
                                      temporal_coverage='Native adds month/year and standard Arabic yesterday; exact Python temporal parity is not asserted')
    else:
        system['decision']['implementation'] = 'python_prototype'
    modalities = []
    if (product_settings is None or product_settings['decision'].get('source', 'api') == 'api') and args.strategy not in ('rules',) + router.RULE_VARIANTS + tuple('route_' + v for v in router.RULE_VARIANTS):
        parts = urlsplit(args.endpoint)
        models_url = urlunsplit((parts.scheme, parts.netloc, '/v1/models', '', ''))
        try:
            with build_opener(ProxyHandler({})).open(Request(models_url), timeout=10) as response:
                models = json.load(response).get('data', [])
            observed = next(m for m in models if m.get('id') == args.model)
            system['decision']['observed_model_metadata'] = observed
            modalities = observed.get('architecture', {}).get('input_modalities', [])
        except Exception as exc:
            system['decision']['model_metadata_error'] = type(exc).__name__
    identity = {'suite_sha256': suite_hash, 'system': system}
    fingerprint = hashlib.sha256(storage.encode(identity).encode()).hexdigest()
    run_id = fingerprint[:24]
    out.mkdir(parents=True, exist_ok=True)
    db = storage.runs_db(out / 'runs.sqlite')
    existing = db.execute('SELECT id FROM runs').fetchall()
    if existing and (not args.resume or existing != [(run_id,)]):
        db.close()
        raise ValueError('output already belongs to a run; use matching --resume or fresh output')
    storage.corpus_db(out / 'corpus.sqlite', suite)
    index = out / 'private-index'
    if not index.exists():
        index.mkdir()
        with closing(sqlite3.connect((base_dir / 'private-index' / 'index.sqlite').as_uri() + '?mode=ro', uri=True)) as source:
            with closing(sqlite3.connect(index / 'index.sqlite')) as target:
                source.backup(target)
    info = dict(baseline['run_info'])
    info.update(system=system, index_path=str(index), index_reused_from=str(base_dir),
                expected_samples=len(queries) * args.repetitions, evaluation_split=args.split)
    with db:
        db.execute('INSERT OR IGNORE INTO systems VALUES (?,?)', (run_id, storage.encode(system)))
        db.execute('INSERT OR IGNORE INTO runs VALUES (?,?,?,?,?,?,?,?)',
                   (run_id, fingerprint, run_id, runner.now(), None, 'running', 0, storage.encode(info)))
    evidence = sqlite3.connect((index / 'index.sqlite').as_uri() + '?mode=ro', uri=True)
    environment = frozen_environment(baseline, out)
    for key in list(environment):
        if key.startswith('SNAPX_DECISION_') or key == 'SNAPX_SEARCH_PROFILE':
            environment.pop(key)
    if args.native:
        environment.update(SNAPX_DECISION_URL=args.endpoint, SNAPX_DECISION_MODEL=args.model,
                           SNAPX_DECISION_STRATEGY=args.strategy,
                           SNAPX_DECISION_THRESHOLD=str(args.routing_threshold if native_router else args.threshold), SNAPX_DECISION_TIMEOUT_MS='30000')
        if product_settings is not None:
            saved = dict(product_settings['decision'], search_profile=product_settings['search_profile'])
            environment['SNAPX_DECISION_SETTINGS'] = json.dumps(saved, ensure_ascii=False, allow_nan=False)
            environment['SNAPX_SEARCH_PROFILE'] = product_settings['search_profile']
            # Match the desktop's ownership/diagnostic marker as well as its
            # authoritative settings snapshot; managed PID evidence uses this.
            environment['SNAPX_DECISION_SOURCE'] = saved.get('source', 'api')
    server = runner.Server([str(binary), 'serve', '--idle', '600', '--index', str(index)],
                           environment, out / 'serve.stderr.log', 180)
    existing_samples = set(db.execute('SELECT query_id,repetition FROM results WHERE run_id=?', (run_id,)))
    temporal_probe = None
    temporal_initialization_error = None
    try:
        server.request({'id': 0, 'op': 'configure', 'roots': [str(suite_root / 'assets')], 'skipped': [], 'types': []})
        for repetition in range(args.repetitions):
            for position, query in enumerate(queries):
                if (query['id'], repetition) in existing_samples:
                    continue
                start = time.perf_counter()
                trace, reply, error, status = {}, None, None, 'ok'
                context = clock_context(query, args.threshold, suite_root)
                context['model_input_modalities'] = modalities
                context.update(routing_threshold=args.routing_threshold, selection_threshold=args.selection_threshold,
                               router_selection_policy=args.selector_policy, status_evidence_limit=args.status_evidence_limit)
                context.update({key: value for key, value in (('promotion_threshold', args.promotion_threshold),
                               ('abstention_threshold', args.abstention_threshold)) if value is not None})
                try:
                    if routing and args.temporal != 'none':
                        temporal_tick = time.perf_counter()
                        startup_ms = 0.
                        try:
                            if temporal_initialization_error is not None:
                                raise RuntimeError(temporal_initialization_error)
                            if temporal_probe is None:
                                try:
                                    temporal_probe = temporal.DucklingProbe(temporal_binary)
                                    startup_ms = temporal_probe.startup_ms
                                except Exception as exc:
                                    temporal_initialization_error = type(exc).__name__
                                    raise
                            extracted, temporal_trace = temporal_context(query['text'], context, temporal_probe, args.temporal)
                            context['temporal_candidates'] = extracted
                            temporal_trace['status'] = 'ok'
                        except Exception as exc:
                            temporal_trace = {'status': 'fallback', 'error': type(exc).__name__,
                                              'reason': 'auxiliary temporal extraction failed; retain ordinary routing',
                                              'request_count': 0 if temporal_probe is None else 1}
                        temporal_trace.update(startup_ms=startup_ms, total_client_ms=(time.perf_counter() - temporal_tick) * 1000)
                        trace['temporal'] = temporal_trace
                    planning = not args.native and args.strategy in ('rules', 'conservative', 'template', 'semantic', 'plan_verify', 'rules_select', 'rules_select_calibrated')
                    if routing:
                        plan = router.plan_query(query['text'], context, args.endpoint, args.model, args.strategy.removeprefix('route_'))
                    elif planning:
                        plan = decision.plan_query(query['text'], context, args.endpoint, args.model,
                                                   'semantic' if args.strategy == 'plan_verify' else ('rules' if args.strategy.startswith('rules_select') else args.strategy))
                    else:
                        plan = None
                    if plan:
                        trace['plan'] = plan
                    request = {'id': 1, 'op': 'search', 'query': plan['query'] if plan else query['text'], 'meaning': True, 'limit': 10}
                    if plan:
                        request.update(plan['request'])
                    if args.native:
                        request['decision_context'] = {k: context[k] for k in ('reference_now', 'timezone', 'week_start') if k in context}
                        if args.async_decision:
                            request['decision_async'] = True
                    if routing:
                        reply, trace['fetch'] = fetch_candidates(server, query['text'], plan, args.fetch, args.candidate_limit)
                        trace['search_client_ms'] = trace['fetch']['search_client_ms']
                    else:
                        reply, trace['search_client_ms'] = server.request(request)
                    if args.native:
                        trace['native'] = reply.get('decision_trace')
                    if reply.get('meaning') is not True:
                        raise RuntimeError('semantic search unavailable')
                    if routing:
                        tick = time.perf_counter()
                        enriched = indexed_evidence(evidence, reply.get('hits', []), limit=max(5, args.status_evidence_limit))
                        trace['hydrate_client_ms'] = (time.perf_counter() - tick) * 1000
                        refined = router.apply_evidence(plan, enriched, args.endpoint, args.model, context)
                        trace['refinement'] = {k: v for k, v in refined.items() if k != 'hits'}
                        reply['hits'] = refined['hits'][:10]
                        reply['strong'] = len(reply['hits'])
                    verifying = not args.native and args.strategy in ('verify', 'graded', 'strict_verify', 'plan_verify', 'multimodal', 'select', 'select_set', 'rules_select', 'rules_select_calibrated')
                    if verifying:
                        tick = time.perf_counter()
                        enriched = indexed_evidence(evidence, reply.get('hits', []))
                        trace['hydrate_client_ms'] = (time.perf_counter() - tick) * 1000
                        verify_strategy = 'graded' if args.strategy == 'graded' else ('multimodal' if args.strategy == 'multimodal' else 'verify')
                        if args.strategy in ('select', 'select_set', 'rules_select', 'rules_select_calibrated'):
                            reranked = decision_select.select(query['text'], enriched, args.endpoint, args.model, context, set_mode=args.strategy == 'select_set', calibrated=args.strategy == 'rules_select_calibrated')
                        else:
                            reranked = decision_rerank.rerank(query['text'], enriched, args.endpoint, args.model, verify_strategy, context)
                        trace['rerank'] = {k: v for k, v in reranked.items() if k != 'hits'}
                        hits = reranked['hits']
                        if args.strategy in ('strict_verify', 'plan_verify') and reranked.get('status') == 'ok':
                            # Only a completed verifier can intentionally abstain.
                            # Unverifiable candidates remain explicitly separate.
                            accepted = {d['index'] for d in reranked['decisions'] if d.get('relevance', 0) >= args.threshold}
                            verified = [hit for i, hit in enumerate(enriched[:5]) if i in accepted]
                            if reranked.get('decisions'):
                                reply['unverified_hits'] = [enriched[i] for i in reranked.get('unverified', [])]
                                hits = verified
                        reply['hits'] = hits
                        reply['strong'] = len(hits)
                    trace['end_to_end_ms'] = (time.perf_counter() - start) * 1000
                    reply['decision_trace'] = trace
                except Exception as exc:
                    status, error = 'error', type(exc).__name__ + ': ' + str(exc)
                    trace['end_to_end_ms'] = (time.perf_counter() - start) * 1000
                latency = trace['end_to_end_ms']
                with db:
                    db.execute('INSERT INTO results VALUES (?,?,?,?,?,?,?,?)',
                               (run_id, query['id'], repetition, 'first_seen' if repetition == 0 else 'repeated_input', status, latency, error, storage.encode(reply) if reply is not None else None))
                    if reply:
                        for rank, hit in enumerate(reply.get('hits', []), 1):
                            db.execute('INSERT INTO hits VALUES (?,?,?,?,?)', (run_id, query['id'], repetition, rank, storage.encode(hit)))
                # Benchmark-only observation (for example draining an external
                # CPU inference after the product timed out). Latency and raw
                # result are already frozen above; this is outside the sample.
                if after_sample is not None:
                    after_sample(query, reply, trace)
                if (position + 1) % 20 == 0:
                    print(f'{args.model}/{args.strategy} {args.split}: {position + 1}/{len(queries)}', flush=True)
        errors = db.execute("SELECT COUNT(*) FROM results WHERE run_id=? AND status!='ok'", (run_id,)).fetchone()[0]
        with db:
            db.execute('UPDATE runs SET status=?,finished=? WHERE id=?',
                       ('completed_with_errors' if errors else 'completed', runner.now(), run_id))
    except BaseException:
        with db:
            db.execute("UPDATE runs SET status='failed',finished=? WHERE id=?", (runner.now(), run_id))
        raise
    finally:
        if temporal_probe is not None:
            temporal_probe.close()
        server.close()
        evidence.close()
        report.generate(db, suite, suite_root, out, run_id)
        db.close()
    print('Report:', out / 'report.html')
    return 1 if errors else 0


if __name__ == '__main__':
    raise SystemExit(main())
