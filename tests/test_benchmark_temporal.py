import unittest

from scripts.bench.temporal import (BINARY, DEFAULT_CONTEXT, DucklingProbe,
                                    bind_metadata, extract_temporal, gold_bounds,
                                    normalize_egyptian, temporal_bounds)


class TemporalPolicyTests(unittest.TestCase):
    def test_calendar_vs_rolling_clock(self):
        self.assertEqual(gold_bounds('previous_calendar_week', DEFAULT_CONTEXT),
                         {'from': '2026-11-09T00:00:00+02:00', 'before': '2026-11-16T00:00:00+02:00'})
        self.assertEqual(gold_bounds('rolling_7_days', DEFAULT_CONTEXT),
                         {'from': '2026-11-10T12:00:00+02:00', 'before': '2026-11-17T12:00:00+02:00'})

    def test_calendar_iana_offset_changes(self):
        self.assertEqual(gold_bounds('previous_calendar_month', DEFAULT_CONTEXT),
                         {'from': '2026-10-01T00:00:00+03:00', 'before': '2026-11-01T00:00:00+02:00'})
        entity = {'value': {'Time': {'Single': {'value': {'Naive': {
            'value': '2026-10-01T00:00:00', 'grain': 'Month'}}}}}}
        self.assertEqual(temporal_bounds(entity, DEFAULT_CONTEXT),
                         gold_bounds('previous_calendar_month', DEFAULT_CONTEXT))

    def test_clock_must_be_deterministic(self):
        with self.assertRaises(ValueError):
            gold_bounds('yesterday', {**DEFAULT_CONTEXT, 'reference_now': '2026-11-17T12:00:00'})
        with self.assertRaises(ValueError):
            gold_bounds('previous_calendar_week', {**DEFAULT_CONTEXT, 'week_start': 'sunday'})

    def test_ambiguous_wall_time_fails_closed(self):
        context = {'reference_now': '2026-11-17T12:00:00+01:00', 'timezone': 'Europe/Berlin'}
        entity = {'value': {'Time': {'Single': {'value': {'Naive': {
            'value': '2026-10-25T02:00:00', 'grain': 'Hour'}}}}}}
        self.assertIsNone(temporal_bounds(entity, context))

    def test_instant_grain_keeps_absolute_time_across_dst_fold(self):
        context = {'reference_now': '2026-11-17T12:00:00+01:00', 'timezone': 'Europe/Berlin'}
        entity = {'value': {'Time': {'Single': {'value': {'Instant': {
            'value': '2026-10-25T02:30:00+01:00', 'grain': 'Minute'}}}}}}
        self.assertEqual(temporal_bounds(entity, context), {
            'from': '2026-10-25T02:30:00+01:00', 'before': '2026-10-25T02:31:00+01:00'})

    def test_alias_origins_do_not_rewrite_source_spans(self):
        text = 'هات تقرير امبارح في الشهر اللي فات'
        normalized, origins = normalize_egyptian(text)
        self.assertEqual(normalized, 'هات تقرير yesterday في last month')
        for word, original in [('yesterday', 'امبارح'), ('last month', 'الشهر اللي فات')]:
            start = normalized.index(word)
            self.assertEqual(text[origins[start][0]:origins[start+len(word)-1][1]], original)
        self.assertEqual(normalize_egyptian('امبارحية')[0], 'امبارحية')


@unittest.skipUnless(BINARY.is_file(), 'Build the isolated release temporal probe for crate integration checks')
class ActualDucklingTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.probe = DucklingProbe()

    @classmethod
    def tearDownClass(cls):
        cls.probe.close()

    def extract(self, text, language='en', **kwargs):
        return extract_temporal(text, DEFAULT_CONTEXT, self.probe, language, **kwargs)

    def test_real_ar_rules_require_explicit_time_dimension(self):
        self.assertEqual(self.extract('أمس', 'ar', dimensions=[])['entities'], [])
        out = self.extract('أمس', 'ar')
        self.assertEqual(out['entities'][0]['bounds'], gold_bounds('yesterday', DEFAULT_CONTEXT))
        self.assertEqual(out['entities'][0]['body'], 'أمس')

    def test_native_spans_are_utf8_bytes_not_python_chars(self):
        text = '📄 ملف اتعدل أمس'
        entity = self.extract(text, 'ar')['entities'][0]
        self.assertEqual(entity['body'], 'أمس')
        self.assertEqual(text[entity['start_char']:entity['end_char']], 'أمس')
        self.assertEqual(text.encode()[entity['start_byte']:entity['end_byte']].decode(), 'أمس')
        self.assertNotEqual(entity['start_byte'], entity['start_char'])

    def test_egyptian_no_match_and_named_ablation(self):
        text = 'هات المستند اللي عدلته الأسبوع اللي فات'
        native = self.extract(text, 'ar', region='EG')
        self.assertFalse(native['matched'])
        self.assertFalse(native['fallback']['apply_hard_filter'])
        aliased = self.extract(text, 'ar', strategy='egyptian_aliases', region='EG')
        entity = aliased['entities'][0]
        self.assertEqual(entity['body'], 'الأسبوع اللي فات')
        self.assertEqual(entity['bounds'], gold_bounds('previous_calendar_week', DEFAULT_CONTEXT))
        self.assertEqual(text.encode()[entity['start_byte']:entity['end_byte']].decode(), entity['body'])
        self.assertIn('normalized_span', entity)
        self.assertEqual(aliased['requested_language'], 'ar')
        self.assertEqual(aliased['language'], 'en')

    def test_native_calendar_interval_differs_from_rolling(self):
        entity = self.extract('past 7 days')['entities'][0]
        self.assertIn('Interval', entity['value']['Time'])
        self.assertEqual(entity['bounds']['from'], '2026-11-10T00:00:00+02:00')
        self.assertNotEqual(entity['bounds'], gold_bounds('rolling_7_days', DEFAULT_CONTEXT))

    def test_created_content_and_negation_never_become_modified(self):
        for text in ('Find document created last week', 'Find report about events last week',
                     'Find modified report about events last week', 'Find document not modified last week'):
            extraction = self.extract(text)
            self.assertTrue(extraction['matched'])
            self.assertEqual(bind_metadata(text, extraction['entities'])['filters'], {})
        text = 'Find document modified last week'
        extraction = self.extract(text)
        self.assertEqual(bind_metadata(text, extraction['entities'])['filters'],
                         {'modified': gold_bounds('previous_calendar_week', DEFAULT_CONTEXT)})

    def test_naive_vs_instant_and_timings(self):
        out = self.extract('in 2 hours', repeats=3)
        entity = out['entities'][0]
        self.assertIn('Instant', entity['value']['Time']['Single']['value'])
        self.assertEqual(entity['bounds']['from'], '2026-11-17T14:00:00+02:00')
        self.assertEqual(len(out['parse_samples_ms']), 3)
        self.assertTrue(all(v >= 0 for v in out['parse_samples_ms']))
        self.assertGreaterEqual(out['ipc_roundtrip_ms'], sum(out['parse_samples_ms']))

    def test_probe_separates_rule_cache_state_from_startup(self):
        with DucklingProbe() as fresh:
            first = extract_temporal('yesterday', DEFAULT_CONTEXT, fresh, repeats=2)
            second = extract_temporal('yesterday', DEFAULT_CONTEXT, fresh)
            self.assertEqual(first['rule_cache_state'], 'first_use')
            self.assertEqual(first['parse_samples_cache_states'], ['first_use', 'warm'])
            self.assertEqual(second['rule_cache_state'], 'warm')
            self.assertGreaterEqual(fresh.startup_ms, 0)

    def test_locale_dates_and_unknown_locale_rejection(self):
        gb = self.extract('11/12/2026', region='GB')['entities'][0]['bounds']['from']
        us = self.extract('11/12/2026', region='US')['entities'][0]['bounds']['from']
        # Crate 0.4.0 has no region overlays: record the real ambiguity.
        self.assertEqual(gb, us)
        self.assertEqual(gb[:10], '2026-11-12')
        with self.assertRaises(ValueError):
            self.extract('yesterday', 'fr')
        # A rejected line must not terminate or desynchronize the persistent process.
        self.assertTrue(self.extract('yesterday')['matched'])


if __name__ == '__main__':
    unittest.main()
