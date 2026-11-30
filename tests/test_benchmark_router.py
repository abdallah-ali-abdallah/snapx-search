import json
from contextlib import closing, redirect_stderr, redirect_stdout
import io
from pathlib import Path
import sqlite3
import tempfile
import unittest
from unittest.mock import patch

from scripts.bench import experiments, router, runner


def answers(**changes):
    values = {'target_type': 'doc', 'date_field': 'modified',
              'required_status': 'unspecified', 'excluded_status': 'unspecified',
              'intent': 'lookup', 'residual': 'original'}
    values.update(changes)
    return {'answers': {**{k: {'type': 'choice', 'choice': v, 'confidence': .95}
                          for k, v in values.items()},
                        'selection_need': {'type': 'noul', 'noul': .1}}}


class RouterTests(unittest.TestCase):
    def setUp(self):
        self.context = {'reference_now': '2024-05-15T12:00:00+03:00',
                        'timezone': 'Africa/Cairo', 'week_start': 'monday',
                        'routing_threshold': .7, 'selection_threshold': .7}

    def plan(self, query, payload=None, variant='preplan', context=None):
        with patch.object(router, '_call', return_value=(payload or answers(), 1.)):
            return router.plan_query(query, context or self.context, 'http://unused', 'stub', variant)

    def test_model_changes_retrieval_and_only_selects_original_residual(self):
        query = 'Find document tax statement modified last week'
        plan = self.plan(query, answers(residual='time_removed'))
        self.assertEqual(plan['query'], 'document tax statement')
        self.assertEqual(plan['request']['kinds'], ['doc'])
        self.assertEqual(plan['request']['filters']['modified'],
                         {'from': '2024-05-06T00:00:00+03:00', 'before': '2024-05-13T00:00:00+03:00'})
        self.assertEqual(plan['protocol']['request_count'], 1)
        for token in plan['query'].split():
            self.assertIn(token, query)
        plan = self.plan(query, answers(residual='invented new words'))
        self.assertEqual(plan['query'], query)

    def test_uncertain_preserves_rules_and_model_only_ablation_drops_them(self):
        payload = answers()
        for value in payload['answers'].values():
            if 'confidence' in value:
                value['confidence'] = .65
        q = 'Find document edited last week'
        preserved = self.plan(q, payload)
        self.assertIn('filters', preserved['request'])
        self.assertIn('kinds', preserved['request'])
        model_only = self.plan(q, payload, 'preplan_model_only')
        self.assertEqual(model_only['request'], {})
        active = self.plan('Can you get document edited last week', payload,
                           context={**self.context, 'routing_threshold': .6})
        self.assertEqual(active['request']['kinds'], ['doc'])

    def test_content_dates_veto_and_unsupported_creation_never_becomes_modified(self):
        content = self.plan('Find document modified report about events last week', answers(date_field='content', residual='time_removed'))
        self.assertNotIn('filters', content['request'])
        self.assertEqual(content['query'], content['original_query'])
        created = self.plan('Find document created last week', answers(date_field='modified'))
        self.assertNotIn('filters', created['request'])
        self.assertNotIn('created', created['request'])
        self.assertNotIn('gps', created['request'])

    def test_morphology_today_and_missing_clock(self):
        plan = self.plan('هات المستند اللي عدّلته الأسبوع اللي فات')
        self.assertEqual(plan['request']['filters']['modified']['from'], '2024-05-06T00:00:00+03:00')
        today = self.plan('Find document edited today')
        self.assertEqual(today['request']['filters']['modified']['from'], '2024-05-15T00:00:00+03:00')
        missing = self.plan('Find document edited yesterday', context={'routing_threshold': .7})
        self.assertNotIn('filters', missing['request'])
        self.assertTrue(missing['unresolved'])

    def test_status_negation_does_not_require_excluded_status(self):
        plan = self.plan('Find draft document not approved', answers(required_status='draft', excluded_status='approved'))
        self.assertEqual(plan['constraints']['required_status'], ['draft'])
        self.assertEqual(plan['constraints']['excluded_status'], ['approved'])
        arabic = self.plan('هات مستند مش معتمد', answers(required_status='unspecified', excluded_status='approved'))
        self.assertEqual(arabic['constraints']['required_status'], [])
        self.assertEqual(arabic['constraints']['excluded_status'], ['approved'])
        invented = self.plan('Find document about budget', answers(required_status='final'))
        self.assertEqual(invented['constraints']['required_status'], [])

    def test_target_negation_does_not_block_positive_kind(self):
        plan = self.plan('Can you get video but not audio', answers(target_type='video'))
        self.assertEqual(plan['request']['kinds'], ['video'])
        no_video = self.plan('Find document not video', answers(target_type='video'))
        self.assertEqual(no_video['request']['kinds'], ['doc'])

    def test_failure_and_exact_quotation_preserve_query(self):
        query = 'Find document "edited last week"'
        plan = self.plan(query, answers(intent='exact_phrase', residual='command_removed'))
        self.assertEqual(plan['query'], query)
        self.assertNotIn('filters', plan['request'])
        with patch.object(router, '_call', side_effect=ValueError('bad response')):
            failed = router.plan_query('Find video edited last week', self.context, 'bad', 'stub')
        self.assertIn('filters', failed['request'])
        self.assertTrue(any(u['field'] == 'model' for u in failed['unresolved']))
        self.assertGreaterEqual(failed['timings']['model_client_ms'], 0)

    def test_evidence_rerank_uses_fetched_excerpt_only_and_keeps_unknown(self):
        plan = self.plan('Find approved document', answers(required_status='approved'), 'preplan_status')
        hits = [{'excerpt': 'Budget draft', 'gold': 'approved', 'scenario': 'do not send'},
                {'excerpt': 'Status: approved', 'kind': 'doc', 'hidden_transcript': 'do not send'},
                {'kind': 'doc', 'path': '/hidden/gold/approved.txt'}]
        reply = {'answers': {'c0': {'choice': 'contradicts', 'confidence': .9},
                             'c1': {'choice': 'satisfies', 'confidence': .9}}}
        with patch.object(router, '_call', return_value=(reply, 1.)) as call:
            result = router.apply_evidence(plan, hits, 'http://unused', 'stub', self.context)
        self.assertEqual(result['hits'], [hits[1], hits[2], hits[0]])
        self.assertEqual(len(result['hits']), 3)
        sent = json.dumps(call.call_args.args[2])
        self.assertNotIn('do not send', sent)
        self.assertNotIn('/hidden', sent)
        self.assertIn('Status: approved', sent)
        self.assertIn('candidate c0', call.call_args.args[3]['c0']['instructions'])

    def test_rules_status_control_and_absence_is_unknown(self):
        plan = self.plan('Find approved document', answers(required_status='approved'), 'preplan_rules_status')
        hits = [{'excerpt': 'Not approved'}, {'excerpt': 'Status approved'}, {'excerpt': 'Budget only'}]
        with patch.object(router, '_call') as call:
            result = router.apply_evidence(plan, hits, '', '', self.context)
        call.assert_not_called()
        self.assertEqual(result['hits'], [hits[1], hits[2], hits[0]])
        self.assertEqual(router._rule_status('Budget only', [], ['approved']), 'unknown')

    def test_conditional_selector_skips_simple_lookup_and_status_resolved(self):
        hits = [{'excerpt': 'First topic', 'score': .9}, {'excerpt': 'Second topic', 'score': .5}]
        simple = self.plan('Find document budget', variant='preplan_select')
        with patch.object(router.decision_select, 'select') as select:
            result = router.apply_evidence(simple, hits, '', '', self.context)
        select.assert_not_called()
        self.assertFalse(result['selection_trigger'])
        status = self.plan('Find approved document', answers(required_status='approved'), 'preplan_status_select')
        reply = {'answers': {'c0': {'choice': 'satisfies', 'confidence': .9}, 'c1': {'choice': 'unknown', 'confidence': .9}}}
        with patch.object(router, '_call', return_value=(reply, 1.)), patch.object(router.decision_select, 'select') as select:
            router.apply_evidence(status, hits, '', '', self.context)
        select.assert_not_called()

    def test_selection_threshold_independent_of_routing_threshold(self):
        plan = self.plan('Find document not approved', answers(excluded_status='approved'), 'preplan_select')
        hits = [{'excerpt': 'Budget document'}]
        reply = {'hits': hits, 'request_count': 1, 'usage': [], 'status': 'ok'}
        with patch.object(router.decision_select, 'select', return_value=reply) as select:
            result = router.apply_evidence(plan, hits, '', '', {**self.context, 'routing_threshold': .9, 'selection_threshold': .6})
        self.assertTrue(result['selection_trigger'])
        self.assertEqual(select.call_args.args[4]['dev_confidence_threshold'], .6)

    def test_rules_zero_calls_and_empty_evidence(self):
        with patch.object(router, '_call') as call:
            plan = router.plan_query('Find document edited last week', self.context, '', '', 'rules')
            result = router.apply_evidence(plan, [], '', '', self.context)
        call.assert_not_called()
        self.assertEqual(plan['protocol']['request_count'], 0)
        self.assertEqual(result['request_count'], 0)

    def test_temporal_binding_intersection_conflict_and_semantic_field(self):
        bounds = {'from': '2024-05-07T00:00:00+03:00', 'before': '2024-05-12T00:00:00+03:00'}
        extracted = {'entities': [{'dimension': 'time', 'bounds': bounds}],
                     'binding': {'date_field': 'modified', 'filters': {'modified': bounds}}}
        context = {**self.context, 'temporal_candidates': extracted}
        intersected = self.plan('Find document edited last week', context=context)
        self.assertEqual(intersected['request']['filters']['modified']['from'], '2024-05-06T00:00:00+03:00')
        self.assertTrue(any('conflict' in u['reason'] for u in intersected['unresolved']))
        content = self.plan('Find document about events last month', answers(date_field='content'), context=context)
        self.assertNotIn('filters', content['request'])
        created = self.plan('Find document created last month', context=context)
        self.assertNotIn('filters', created['request'])
        # Model field binding can use a Duckling interval outside the tiny local
        # period grammar, without relying on metadata/scenario annotations.
        no_rule = {**context, 'temporal_candidates': {**extracted, 'binding': {'date_field': 'unspecified'}}}
        last_month = self.plan('Find document edited last month', context=no_rule)
        self.assertEqual(last_month['request']['filters']['modified'], bounds)
        conflict_bounds = {'from': '2024-01-01T00:00:00+02:00', 'before': '2024-01-02T00:00:00+02:00'}
        conflict = self.plan('Find document edited last week', context={**context, 'temporal_candidates': {'entities': [{'dimension': 'time', 'bounds': conflict_bounds}]}})
        self.assertEqual(conflict['request']['filters']['modified']['from'], '2024-05-06T00:00:00+03:00')
        self.assertTrue(any('conflict' in u['reason'] for u in conflict['unresolved']))

    def test_status_evidence_expansion_is_explicit_and_selector_stays_five(self):
        plan = self.plan('Find approved document', answers(required_status='approved'), 'preplan_rules_status')
        hits = [{'excerpt': 'Budget only', 'path': str(i)} for i in range(7)]
        hits[6]['excerpt'] = 'Status: approved'
        default = router.apply_evidence(plan, hits, '', '', self.context)
        expanded = router.apply_evidence(plan, hits, '', '', {**self.context, 'status_evidence_limit': 10})
        self.assertEqual(default['hits'][0], hits[0])
        self.assertEqual(expanded['hits'][0], hits[6])

    def test_rule_controls_are_model_free_and_residuals_need_safe_date_filter(self):
        for variant in router.RULE_VARIANTS:
            with patch.object(router, '_call') as call:
                plan = router.plan_query('Find approved document edited last week', self.context, '', '', variant)
                result = router.apply_evidence(plan, [{'excerpt': 'Status: approved'}], '', '', self.context)
            call.assert_not_called()
            self.assertEqual(plan['protocol']['request_count'], 0)
            self.assertEqual(result['request_count'], 0)
        plan = router.plan_query('Find approved document edited last week', self.context, '', '', 'rules_residual_status')
        self.assertEqual(plan['query'], 'approved document')
        unsafe = router.plan_query('Find modified report about events last week', self.context, '', '', 'rules_residual_status')
        self.assertEqual(unsafe['query'], 'modified report about events last week')

    def test_negated_content_and_quoted_dates_never_gain_positive_time_filters(self):
        for query in ('Find document not modified last week', 'Find modified report about events last week', 'Find document "edited last week"',
                      "Find document wasn't modified last week", "Find document hasn't been modified last week", "Find document didn't change last week", "Find document 'edited last week'"):
            for variant in ('rules', 'preplan', 'preplan_model_only'):
                with self.subTest(query=query, variant=variant):
                    plan = self.plan(query, answers(date_field='modified'), variant)
                    self.assertNotIn('filters', plan['request'])
        valid = self.plan('Find document about taxes edited last week')
        self.assertIn('filters', valid['request'])

    def test_compact_planner_uses_one_choice_and_rule_status_no_late_call(self):
        payload = {'answers': {'route': {'type': 'choice', 'choice': 'modified_time', 'confidence': .9}}}
        with patch.object(router, '_call', return_value=(payload, 1.)) as call:
            plan = router.plan_query('Find approved document edited last week', self.context, '', '', 'preplan_compact_rules_status')
            result = router.apply_evidence(plan, [{'excerpt': 'Status: approved'}], '', '', self.context)
        self.assertEqual(call.call_count, 1)
        self.assertEqual(list(call.call_args.args[3]), ['route'])
        self.assertEqual(plan['query'], 'approved document')
        self.assertIn('filters', plan['request'])
        self.assertEqual(result['request_count'], 0)
        uncertain = {'answers': {'route': {'choice': 'content_date', 'confidence': .6}}}
        original = 'Find document edited last week'
        fallback = self.plan(original, uncertain, 'preplan_compact_rules_status')
        self.assertEqual(fallback['query'], original)
        self.assertIn('filters', fallback['request'])
        veto = self.plan(original, {'answers': {'route': {'choice': 'content_date', 'confidence': .9}}}, 'preplan_compact_rules_status')
        self.assertNotIn('filters', veto['request'])

    def test_bilingual_status_polarity_definite_articles_and_final_spellings(self):
        cases = [
            ('final not draft', ['final'], ['draft']),
            ('draft not final', ['draft'], ['final']),
            ('final, not the draft', ['final'], ['draft']),
            ('هات النسخة النهائية، مش المسودة', ['final'], ['draft']),
            ('هات المسودة مش النهائية', ['draft'], ['final']),
            ('هات النسخه النهائيه ومشالمسودة', ['final'], ['draft']),
            ('هات المسودة، مش النسخة النهائيه', ['draft'], ['final']),
            ('هات النهائيه من غير المسودة', ['final'], ['draft']),
        ]
        for query, required, excluded in cases:
            with self.subTest(query=query):
                self.assertEqual(router._status(query), (required, excluded))
                self.assertEqual(router._rule_status(query, required, excluded), 'satisfies')
        self.assertEqual(router._status('هات النسخة النهائية والمسودة'), (['draft', 'final'], []))

    def test_focus_deletes_only_negated_status_preserves_topic_quotes_ids_and_other_negation(self):
        query = 'Find final report 5521 "budget  ledger" not draft but without GPS edited last week'
        plan = router.plan_query(query, self.context, '', '', 'rules_focus_status')
        self.assertEqual(plan['query'], 'Find final report 5521 "budget  ledger" but without GPS')
        self.assertEqual(plan['constraints']['excluded_status'], ['draft'])
        self.assertIn('filters', plan['request'])
        self.assertEqual(plan['protocol']['router_version'], 2)
        for original in ('Find draft report not final', 'هات النسخة النهائية، مش المسودة', 'هات المسودة مش النهائية'):
            focused = router.plan_query(original, self.context, '', '', 'rules_focus_status')
            self.assertNotEqual(focused['query'], original)
        for original in ('Find document not draft', 'Find final report without GPS', 'Find "final not draft" report 5521'):
            untouched = router.plan_query(original, self.context, '', '', 'rules_focus_status')
            self.assertEqual(untouched['query'], original)
        ordinary = self.plan('Find final report not draft', variant='rules_status')
        self.assertEqual(ordinary['query'], 'Find final report not draft')

    def test_compact_focus_requires_confident_appropriate_route_and_one_question(self):
        query = 'Find final budget 5521 report not draft'
        payload = {'answers': {'route': {'choice': 'version_status', 'confidence': .9}}}
        with patch.object(router, '_call', return_value=(payload, 1.)) as call:
            plan = router.plan_query(query, self.context, '', '', 'preplan_compact_focus')
            router.apply_evidence(plan, [{'excerpt': 'Status final'}], '', '', self.context)
        self.assertEqual(plan['query'], 'Find final budget 5521 report')
        self.assertEqual(call.call_count, 1)
        self.assertEqual(list(call.call_args.args[3]), ['route'])
        for route, confidence in (('version_status', .6), ('default_semantic', .9), ('exact_lookup', .9)):
            untouched = self.plan(query, {'answers': {'route': {'choice': route, 'confidence': confidence}}}, 'preplan_compact_focus')
            self.assertEqual(untouched['query'], query)


class RouterExperimentTests(unittest.TestCase):
    def test_native_router_bridge_preserves_original_query_context_and_never_plans_in_python(self):
        from tests.test_benchmark_experiments import PreflightTests
        with tempfile.TemporaryDirectory() as temp:
            base, suite_file, asset, binary = PreflightTests().make_fixture(temp)
            suite = json.loads(suite_file.read_text())
            original = 'هات النسخة النهائية، مش المسودة، اللي اتعدلت الشهر اللي فات'
            clock = {'reference_now': '2026-11-17T12:00:00+02:00', 'timezone': 'Africa/Cairo', 'week_start': 'monday'}
            suite['queries'][0].update(intent_id='intent', language='ar', track='text', behavior='retrieve',
                text=original, context={**clock, 'hidden': 'PRIVATE_CONTEXT'}, gold_plan={'secret': 'PRIVATE_GOLD'})
            suite_file.write_text(json.dumps(suite))
            baseline = json.loads((base / 'report.json').read_text())
            baseline['run_info']['suite_sha256'] = runner.digest(suite_file)
            (base / 'report.json').write_text(json.dumps(baseline))
            index = base / 'private-index'
            index.mkdir()
            sqlite3.connect(index / 'index.sqlite').close()
            calls, environments = [], []
            class FakeServer:
                def __init__(self, command, environment, *args): environments.append(environment)
                def request(self, request):
                    if request['op'] == 'configure': return {'ok': True}, 0.
                    calls.append(request)
                    return {'meaning': True, 'hits': [{'path': str(asset), 'kind': 'doc'}],
                            'decision_trace': {'router_version': 2, 'request_count': 1}}, 2.
                def close(self): pass
            out = Path(temp) / 'native-out'
            with patch.object(runner, 'Server', FakeServer), \
                 patch.object(router, '_call') as model_call, patch.object(router, 'plan_query') as plan, \
                 patch.object(router, 'apply_evidence') as refine, patch.object(experiments, 'indexed_evidence') as hydrate, \
                 patch.object(experiments, 'temporal_context') as extract, \
                 patch.object(experiments, 'build_opener', side_effect=ValueError('offline metadata probe')), \
                 patch.object(experiments.report, 'generate'), redirect_stdout(io.StringIO()):
                status = experiments.main(['--baseline', str(base), '--out', str(out), '--native', '--binary', str(binary),
                    '--strategy', 'route_preplan_compact_rules_status', '--routing-threshold', '.6'])
            self.assertEqual(status, 0)
            for python_stage in (model_call, plan, refine, hydrate, extract):
                python_stage.assert_not_called()
            self.assertEqual(calls, [{'id': 1, 'op': 'search', 'query': original, 'meaning': True,
                                      'limit': 10, 'decision_context': clock}])
            self.assertNotIn('PRIVATE', json.dumps(calls))
            self.assertEqual(environments[0]['SNAPX_DECISION_STRATEGY'], 'route_preplan_compact_rules_status')
            self.assertEqual(environments[0]['SNAPX_DECISION_THRESHOLD'], '0.6')
            with closing(sqlite3.connect(out / 'runs.sqlite')) as db:
                identity = json.loads(db.execute('SELECT info_json FROM runs').fetchone()[0])
                trace = json.loads(db.execute('SELECT reply_json FROM results').fetchone()[0])['decision_trace']
            self.assertEqual(identity['system']['decision']['implementation'], 'rust_native_router')
            self.assertEqual(identity['system']['decision']['extraction'], 'builtin_calendar_alias_rules_not_duckling')
            self.assertEqual(trace['native']['request_count'], 1)
            self.assertNotIn('plan', trace)
            self.assertNotIn('refinement', trace)

    def test_native_router_rejects_unsupported_python_flags_before_io(self):
        base = ['--baseline', '/absent', '--out', '/absent', '--native', '--binary', '/fake',
                '--strategy', 'route_preplan_compact_rules_status']
        for extra in (['--temporal', 'native'], ['--fetch', 'dual'], ['--candidate-limit', '20'],
                      ['--status-evidence-limit', '10'], ['--promotion-threshold', '.6'], ['--abstention-threshold', '.8']):
            with self.subTest(extra=extra), redirect_stderr(io.StringIO()), self.assertRaises(SystemExit) as error:
                experiments.main(base + extra)
            self.assertEqual(error.exception.code, 2)

    def test_dual_fetch_same_safe_filters_path_dedup_and_duplicate_skip(self):
        class FakeServer:
            def __init__(self): self.calls = []
            def request(self, request):
                self.calls.append(request)
                hits = [{'path': '/a', 'excerpt': 'first'}, {'path': '/a', 'excerpt': 'duplicate'}, {'path': '/b', 'excerpt': 'second'}] if len(self.calls) == 1 else [{'path': '/b'}, {'path': '/c'}]
                return {'meaning': True, 'hits': hits}, 2.
        filters = {'version': 1, 'modified': {'from': '2024-05-06T00:00:00+03:00', 'before': '2024-05-13T00:00:00+03:00'}}
        plan = {'query': 'budget', 'request': {'kinds': ['doc'], 'filters': filters, 'gold_plan': 'DO NOT SEND'}}
        server = FakeServer()
        reply, trace = experiments.fetch_candidates(server, 'Find budget edited last week', plan, 'dual', 20)
        self.assertEqual(len(server.calls), 2)
        self.assertTrue(all(c['filters'] == filters and c['kinds'] == ['doc'] and c['limit'] == 20 for c in server.calls))
        self.assertNotIn('DO NOT SEND', json.dumps(server.calls))
        self.assertEqual([h['path'] for h in reply['hits']], ['/b', '/a', '/c'])
        self.assertEqual(trace['search_client_ms'], 4.)
        self.assertEqual(len(trace['fusion']['candidates'][1]['origins']), 1)
        same = FakeServer()
        experiments.fetch_candidates(same, 'budget', plan, 'dual')
        self.assertEqual(len(same.calls), 1)

    def test_route_cli_hydrates_index_without_exposing_judgments(self):
        from tests.test_benchmark_experiments import PreflightTests
        with tempfile.TemporaryDirectory() as temp:
            base, suite_file, asset, _ = PreflightTests().make_fixture(temp)
            suite = json.loads(suite_file.read_text())
            suite['queries'][0].update(intent_id='intent', language='en', track='text', behavior='retrieve', text='Find approved document edited last week', gold_plan={'secret': 'GOLD_SECRET'},
                context={'reference_now': '2024-05-15T12:00:00+03:00', 'timezone': 'Africa/Cairo', 'week_start': 'monday', 'hidden': 'CONTEXT_SECRET'})
            suite_file.write_text(json.dumps(suite))
            baseline = json.loads((base / 'report.json').read_text())
            baseline['run_info']['suite_sha256'] = runner.digest(suite_file)
            (base / 'report.json').write_text(json.dumps(baseline))
            index = base / 'private-index'
            index.mkdir()
            with closing(sqlite3.connect(index / 'index.sqlite')) as db:
                db.executescript('CREATE TABLE files(id INTEGER PRIMARY KEY,path TEXT); CREATE TABLE segments(id INTEGER PRIMARY KEY,file INTEGER,kind TEXT); CREATE TABLE fts(body TEXT,original TEXT);')
                db.execute('INSERT INTO files VALUES(1,?)', (str(asset),))
                db.execute("INSERT INTO segments VALUES(1,1,'text')")
                db.execute("INSERT INTO fts(rowid,body,original) VALUES(1,'normalized','ACTUAL INDEX STATUS APPROVED')")
                db.commit()
            calls, sent = [], []
            class FakeServer:
                def __init__(self, *args): pass
                def request(self, request):
                    if request['op'] == 'configure': return {'ok': True}, 0.
                    calls.append(request)
                    return {'meaning': True, 'hits': [{'path': str(asset), 'kind': 'doc', 'segment_id': 1, 'excerpt': 'old snippet'}]}, 1.
                def close(self): pass
            def fake_call(endpoint, model, state, questions, context):
                sent.append({'state': state, 'questions': questions})
                if isinstance(state, str):
                    return answers(required_status='approved', residual='command_removed'), 1.
                return {'answers': {'c0': {'choice': 'satisfies', 'confidence': .9}}}, 1.
            out = Path(temp) / 'out'
            with patch.object(runner, 'Server', FakeServer), patch.object(router, '_call', side_effect=fake_call), \
                 patch.object(experiments, 'build_opener', side_effect=ValueError('offline metadata probe')), \
                 patch.object(experiments.report, 'generate'), redirect_stdout(io.StringIO()):
                status = experiments.main(['--baseline', str(base), '--out', str(out), '--strategy', 'route_preplan_status',
                    '--fetch', 'dual', '--candidate-limit', '20', '--routing-threshold', '.6', '--selection-threshold', '.7',
                    '--promotion-threshold', '.6', '--abstention-threshold', '.8'])
            self.assertEqual(status, 0)
            self.assertEqual(len(calls), 2)
            self.assertEqual(calls[0]['filters'], calls[1]['filters'])
            self.assertIn('ACTUAL INDEX STATUS APPROVED', json.dumps(sent))
            for private in ('GOLD_SECRET', 'CONTEXT_SECRET', 'qrels', 'old snippet'):
                self.assertNotIn(private, json.dumps(sent))
            with closing(sqlite3.connect(out / 'runs.sqlite')) as db:
                identity = json.loads(db.execute('SELECT info_json FROM runs').fetchone()[0])
            self.assertEqual(identity['system']['decision']['promotion_threshold'], .6)
            self.assertEqual(identity['system']['decision']['abstention_threshold'], .8)
            self.assertEqual(identity['system']['decision']['router_version'], 2)
            temporal_out = Path(temp) / 'out-temporal-fallback'
            class FakeProbe:
                startup_ms = 2.
                def __init__(self, *args): pass
                def close(self): pass
            with patch.object(runner, 'Server', FakeServer), patch.object(experiments.temporal, 'DucklingProbe', FakeProbe), \
                 patch.object(experiments, 'temporal_context', side_effect=ValueError('missing clock or parse failure')), \
                 patch.object(experiments.report, 'generate'), redirect_stdout(io.StringIO()):
                fallback_status = experiments.main(['--baseline', str(base), '--out', str(temporal_out), '--strategy', 'route_rules',
                    '--temporal', 'native', '--temporal-binary', str(Path(temp) / 'missing-optional-binary')])
            self.assertEqual(fallback_status, 0)
            with closing(sqlite3.connect(temporal_out / 'runs.sqlite')) as db:
                row = db.execute('SELECT status,reply_json FROM results').fetchone()
            self.assertEqual(row[0], 'ok')
            self.assertEqual(json.loads(row[1])['decision_trace']['temporal']['status'], 'fallback')


if __name__ == '__main__':
    unittest.main()
