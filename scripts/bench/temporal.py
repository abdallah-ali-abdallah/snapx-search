"""Duckling 0.4.0 temporal probe; no inference and no production changes.

Build: cargo build --release --locked --manifest-path tools/temporal-probe/Cargo.toml --target-dir target/temporal-probe
Run: python -m scripts.bench.temporal --repeats 30 --output /tmp/temporal.json
The subprocess persists. Native parse, IPC roundtrip, cold rule compilation and
process startup are reported separately. Egyptian aliases are a named, opt-in
ablation; they are not advertised as Duckling language coverage.
"""
from __future__ import annotations

import argparse
import calendar
from datetime import datetime, timedelta, timezone
import json
import math
from pathlib import Path
import re
import select
import statistics
import subprocess
import time
from zoneinfo import ZoneInfo

ROOT = Path(__file__).resolve().parents[2]
MANIFEST = ROOT / 'tools/temporal-probe/Cargo.toml'
TARGET = ROOT / 'target/temporal-probe'
BINARY = TARGET / 'release/snapx-temporal-probe'
PRIMARY_SOURCES = {
    'crate_api': 'https://docs.rs/duckling/0.4.0/duckling/index.html',
    'value_types': 'https://docs.rs/duckling/0.4.0/src/duckling/types.rs.html',
    'arabic_time_rules': 'https://raw.githubusercontent.com/wafer-inc/duckling/c96b0681ab9a097712b20fe838786a2c65efc537/src/dimensions/time/ar.rs',
    'language_defaults_and_rule_cache': 'https://raw.githubusercontent.com/wafer-inc/duckling/c96b0681ab9a097712b20fe838786a2c65efc537/src/lang/mod.rs',
    'english_region_overlays': 'https://raw.githubusercontent.com/wafer-inc/duckling/c96b0681ab9a097712b20fe838786a2c65efc537/src/lang/en.rs',
}
DEFAULT_CONTEXT = {'reference_now': '2026-11-17T12:00:00+02:00',
                   'timezone': 'Africa/Cairo', 'week_start': 'monday'}
# Narrow aliases only; preserve original source spans through every replacement.
_EGYPTIAN_ALIASES = {
    'الأسبوع اللي فات': 'last week', 'الاسبوع اللي فات': 'last week',
    'السنة اللي فاتت': 'last year', 'السنه اللي فاتت': 'last year',
    'الشهر اللي فات': 'last month', 'امبارح': 'yesterday', 'إمبارح': 'yesterday',
    'آخر ٧ أيام': 'past 7 days', 'اخر ٧ ايام': 'past 7 days',
    'آخر 7 أيام': 'past 7 days', 'اخر 7 ايام': 'past 7 days',
}
_ALIAS_RE = re.compile('|'.join(re.escape(k) for k in sorted(_EGYPTIAN_ALIASES, key=len, reverse=True)))


def percentiles(values):
    """Nearest rank p95, with median; no interpolation or zero filler."""
    if not values:
        return {'n': 0, 'median_ms': None, 'p95_ms': None}
    ordered = sorted(values)
    return {'n': len(values), 'median_ms': statistics.median(ordered),
            'p95_ms': ordered[math.ceil(.95 * len(ordered)) - 1]}


class DucklingProbe:
    """Persistent JSONL process. Missing binary and protocol failures are explicit."""
    def __init__(self, binary=BINARY, timeout=30):
        self.timeout = timeout
        self._seen_rule_cache_keys = set()
        started = time.perf_counter()
        self.process = subprocess.Popen([str(binary)], stdin=subprocess.PIPE,
                                        stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                        text=True, encoding='utf-8', bufsize=1)
        ready = self.request({'op': 'ready'})
        self.startup_ms = (time.perf_counter() - started) * 1000
        if not ready.get('ready') or ready.get('version') != '0.4.0':
            self.close()
            raise RuntimeError('Unexpected temporal probe version/protocol')

    def request(self, request):
        started = time.perf_counter()
        self.process.stdin.write(json.dumps(request, ensure_ascii=False) + '\n')
        self.process.stdin.flush()
        readable, _, _ = select.select([self.process.stdout], [], [], self.timeout)
        if not readable:
            self.close()
            raise TimeoutError('Duckling probe did not respond within deadline')
        line = self.process.stdout.readline()
        if not line:
            raise RuntimeError('Duckling probe exited without a JSONL response')
        result = json.loads(line)
        result['ipc_roundtrip_ms'] = (time.perf_counter() - started) * 1000
        if 'error' in result:
            raise ValueError(result['error'])
        if request.get('op') != 'ready':
            key = (result.get('language'), result.get('region'),
                   tuple(sorted(set(result.get('dimensions', [])))))
            state = 'warm' if key in self._seen_rule_cache_keys else 'first_use'
            result['rule_cache_state'] = state
            result['parse_samples_cache_states'] = [state] + ['warm'] * (len(result.get('parse_samples_ms', [])) - 1)
            self._seen_rule_cache_keys.add(key)
        return result

    def close(self):
        if self.process.poll() is None:
            self.process.terminate()
            try:
                self.process.wait(timeout=2)
            except subprocess.TimeoutExpired:
                self.process.kill()
                self.process.wait()
        for stream in (self.process.stdin, self.process.stdout, self.process.stderr):
            if stream:
                stream.close()

    def __enter__(self):
        return self

    def __exit__(self, *exc):
        self.close()


def _clock(context):
    """Validate the IANA zone and convert supplied instant to that local clock."""
    zone = ZoneInfo(context['timezone'])
    reference = datetime.fromisoformat(context['reference_now'].replace('Z', '+00:00'))
    if reference.tzinfo is None:
        raise ValueError('reference_now must carry an offset')
    return reference.astimezone(zone), zone


def normalize_egyptian(text):
    """Return normalized text and character-origin ranges for source remapping."""
    out, origins, end = [], [], 0
    for match in _ALIAS_RE.finditer(text):
        # Require phrase boundaries: avoid aliases embedded in Arabic words.
        if ((match.start() and text[match.start()-1].isalnum()) or
                (match.end() < len(text) and text[match.end()].isalnum())):
            continue
        out.append(text[end:match.start()])
        origins.extend((i, i+1) for i in range(end, match.start()))
        replacement = _EGYPTIAN_ALIASES[match.group()]
        out.append(replacement)
        origins.extend([(match.start(), match.end())] * len(replacement))
        end = match.end()
    out.append(text[end:])
    origins.extend((i, i+1) for i in range(end, len(text)))
    return ''.join(out), origins


def _local_point(point, zone):
    kind, payload = next(iter(point.items()))
    dt = datetime.fromisoformat(payload['value'])
    if kind == 'Naive':
        dt = dt.replace(tzinfo=zone)
    else:
        dt = dt.astimezone(zone)
    return dt, payload['grain'], kind


def _advance(dt, grain, kind='Naive'):
    small = {'Second': timedelta(seconds=1), 'Minute': timedelta(minutes=1),
             'Hour': timedelta(hours=1), 'Day': timedelta(days=1), 'Week': timedelta(weeks=1)}
    if grain in small:
        if kind == 'Instant' and grain in ('Second', 'Minute', 'Hour'):
            return (dt.astimezone(timezone.utc) + small[grain]).astimezone(dt.tzinfo)
        return dt + small[grain]
    months = {'Month': 1, 'Quarter': 3, 'Year': 12}.get(grain)
    if months is None:
        raise ValueError('unsupported time grain: ' + str(grain))
    year, month = divmod(dt.year * 12 + dt.month - 1 + months, 12)
    month += 1
    return dt.replace(year=year, month=month,
                      day=min(dt.day, calendar.monthrange(year, month)[1]))


def temporal_bounds(entity, context):
    """Map a time entity to [from,before), preserving crate interval endpoints.

    Single values are expanded by their grain in the caller's IANA zone. This
    conversion is explicit adapter policy; Duckling itself emits single points.
    Ambiguous DST wall times fail closed rather than picking an arbitrary fold.
    """
    _, zone = _clock(context)
    value = entity.get('value', {}).get('Time')
    if not value:
        return None
    if 'Single' in value:
        start, grain, kind = _local_point(value['Single']['value'], zone)
        if kind == 'Naive' and start.replace(fold=0).utcoffset() != start.replace(fold=1).utcoffset():
            return None
        return {'from': start.isoformat(), 'before': _advance(start, grain, kind).isoformat()}
    interval = value.get('Interval', {})
    if not interval.get('from') or not interval.get('to'):
        return None
    endpoints = [_local_point(interval[k], zone) for k in ('from', 'to')]
    for dt, _, kind in endpoints:
        if kind == 'Naive' and dt.replace(fold=0).utcoffset() != dt.replace(fold=1).utcoffset():
            return None
    if endpoints[0][0].astimezone(timezone.utc) >= endpoints[1][0].astimezone(timezone.utc):
        return None
    return {'from': endpoints[0][0].isoformat(), 'before': endpoints[1][0].isoformat()}


def extract_temporal(text, context, probe, language='en', strategy='native', repeats=1, dimensions=None, region=None):
    if strategy not in ('native', 'egyptian_aliases'):
        raise ValueError('strategy must be native or egyptian_aliases')
    reference, _ = _clock(context)
    normalized, origins = (normalize_egyptian(text) if strategy == 'egyptian_aliases'
                           else (text, [(i, i+1) for i in range(len(text))]))
    changed = normalized != text
    # AR rules include EN time rules; use explicit EN for the alias ablation so
    # its language switch and cached-rule timings are inspectable.
    request = {'text': normalized, 'reference_now': reference.isoformat(),
               'language': 'en' if changed else language, 'region': None if changed else region, 'with_latent': False,
               'repeats': repeats, 'dimensions': ['time'] if dimensions is None else dimensions}
    result = probe.request(request)
    result.update({'original_text': text, 'strategy': strategy, 'normalized': changed,
                   'requested_language': language, 'requested_region': region, 'timezone': context['timezone'],
                   'week_start': context.get('week_start'), 'fallback': None})
    for entity in result['entities']:
        if changed:
            start, end = entity['start_char'], entity['end_char']
            entity['normalized_span'] = {k: entity[k] for k in ('body', 'start_byte', 'end_byte', 'start_char', 'end_char')}
            original_start, original_end = origins[start][0], origins[end-1][1]
            entity.update({'body': text[original_start:original_end],
                           'start_char': original_start, 'end_char': original_end,
                           'start_byte': len(text[:original_start].encode()),
                           'end_byte': len(text[:original_end].encode())})
        entity['bounds'] = temporal_bounds(entity, context)
    if not result['matched']:
        result['fallback'] = {'reason': 'no temporal match; retain original semantic query',
                              'apply_hard_filter': False}
    return result


_MODIFIED = re.compile(r'(?:\b(?:modified|updated|edited|changed)\b|اتعدل(?:ت)?|عد[ّ]?لت(?:ه|ها)?|تعديله|عُدّل|تعديلها)\s*$', re.I)
_CREATED = re.compile(r'\b(?:created|made|taken|captured|recorded)\b|اتعمل|اتصورت|اتصور|إنشاء|انشاء|أُنشئ|إنشاؤه|التقطت', re.I)
_CONTENT = re.compile(r'\b(?:about|mention(?:ing|s)?|describ(?:ing|es)|events?|dated|reporting)\b|عن|بيتكلم|بتتكلم|يتحدث|أحداث|بتاريخ', re.I)
_NEGATED = re.compile(r'\b(?:not|without|except|excluding)\b|مش|بدون|غير', re.I)


def bind_metadata(text, entities, supported_fields=('modified',)):
    """Conservative baseline, not a semantic classifier.

    Temporal extraction alone cannot determine metadata vs content. The baseline
    only binds an immediate, explicit modified verb to a unique time span and
    abstains around content, creation and negation cues. A semantic model can
    separately select the field, but creation must never become modified.
    """
    times = [e for e in entities if e.get('dimension') == 'time']
    out = {'filters': {}, 'date_field': 'unspecified', 'reason': 'timestamp field ambiguous',
           'source': 'explicit_adjacent_verb_baseline'}
    if _CREATED.search(text):
        return {**out, 'date_field': 'created', 'reason': 'creation/capture field unsupported'}
    if _CONTENT.search(text) or _NEGATED.search(text):
        return {**out, 'reason': 'content mention or negation requires semantic disambiguation'}
    if len(times) != 1:
        return {**out, 'reason': 'requires exactly one temporal entity'}
    entity = times[0]
    if _MODIFIED.search(text[:entity['start_char']]) and entity.get('bounds'):
        if 'modified' in supported_fields:
            return {**out, 'date_field': 'modified', 'filters': {'modified': entity['bounds']},
                    'reason': 'explicit modified verb adjacent to time span'}
    return out


_PERIOD_EXPRESSIONS = {
    'en': ['last week', 'last year', 'yesterday', 'last month', 'past 7 days'],
    'ar': ['الأسبوع الماضي', 'السنة الماضية', 'أمس', 'الشهر الماضي', 'آخر ٧ أيام'],
    'ar-EG': ['الأسبوع اللي فات', 'السنة اللي فاتت', 'امبارح', 'الشهر اللي فات', 'اخر 7 ايام'],
}
_PERIODS = ['previous_calendar_week', 'previous_calendar_year', 'yesterday',
            'previous_calendar_month', 'rolling_7_days']


def gold_bounds(period, context):
    dt, zone = _clock(context)
    midnight = dt.replace(hour=0, minute=0, second=0, microsecond=0)
    if period == 'previous_calendar_week':
        week_start = context.get('week_start')
        if week_start != 'monday':
            raise ValueError('probe gold requires explicit Monday week_start')
        end = midnight - timedelta(days=dt.weekday())
        start = end - timedelta(weeks=1)
    elif period == 'previous_calendar_year':
        end = midnight.replace(month=1, day=1)
        start = end.replace(year=end.year - 1)
    elif period == 'yesterday':
        end, start = midnight, midnight - timedelta(days=1)
    elif period == 'previous_calendar_month':
        end = midnight.replace(day=1)
        start = (end - timedelta(days=1)).replace(day=1)
    elif period == 'rolling_7_days':
        end = dt
        start = (dt.astimezone(timezone.utc) - timedelta(days=7)).astimezone(zone)
    else:
        raise ValueError('unknown period')
    return {'from': start.isoformat(), 'before': end.isoformat()}


def benchmark(probe, context=None, repeats=30):
    context = dict(DEFAULT_CONTEXT if context is None else context)
    rows, cold, warm_native, ipc, single_ipc = [], [], [], [], []
    # Independent process startup measurement; first parse for each locale+dim
    # cache is explicitly recorded, then every timed case is warm.
    for language, region in (('en', None), ('ar', None), ('ar', 'EG')):
        result = extract_temporal('yesterday' if language == 'en' else 'أمس', context, probe, language, region=region)
        cold.append({'language': language, 'region': region, 'native_first_parse_ms': result['parse_samples_ms'][0],
                     'ipc_roundtrip_ms': result['ipc_roundtrip_ms']})
    for strategy in ('native', 'egyptian_aliases'):
        for locale, expressions in _PERIOD_EXPRESSIONS.items():
            for period, expression in zip(_PERIODS, expressions):
                result = extract_temporal(expression, context, probe, locale[:2], strategy, repeats, region='EG' if locale == 'ar-EG' else None)
                expected = gold_bounds(period, context)
                correct = any(e['body'] == expression and e['bounds'] == expected for e in result['entities'])
                exact_span = any(e['body'] == expression for e in result['entities'])
                single_samples = []
                for _ in range(min(repeats, 30)):
                    single = extract_temporal(expression, context, probe, locale[:2], strategy, region='EG' if locale == 'ar-EG' else None)
                    single_samples.append(single['ipc_roundtrip_ms'])
                single_ipc.extend(single_samples)
                rows.append({'locale': locale, 'period': period, 'text': expression,
                             'ipc_single_request_ms': percentiles(single_samples),
                             'gold_bounds': expected, 'exact_span_match': exact_span,
                             'correct_bounds': correct,
                             'correct_value_bounds': any(e['bounds'] == expected for e in result['entities']),
                             'extraction': result})
                warm_native.extend(result['parse_samples_ms'])
                ipc.append(result['ipc_roundtrip_ms'])
    metadata = []
    cases = [
        ('en', 'Find document modified last week', 'modified'),
        ('en', 'Find document created last week', 'created'),
        ('en', 'Find report about events last week', 'unspecified'),
        ('en', 'Find modified report about events last week', 'unspecified'),
        ('en', 'Find document not modified last week', 'unspecified'),
        ('ar', 'هات المستند اللي عدلته الأسبوع اللي فات', 'modified'),
        ('ar', 'هات المستند اللي اتعمل الأسبوع اللي فات', 'created'),
        ('ar', 'هات تقرير عن أحداث الأسبوع اللي فات', 'unspecified'),
    ]
    for language, text, field in cases:
        result = extract_temporal(text, context, probe, language, 'egyptian_aliases')
        binding = bind_metadata(text, result['entities'])
        expected = ({'modified': gold_bounds('previous_calendar_week', context)}
                    if field == 'modified' else {})
        metadata.append({'text': text, 'gold_date_field': field, 'gold_filters': expected,
                         'binding': binding, 'correct': binding['filters'] == expected,
                         'extraction': result})
    coverage = []
    for strategy in ('native', 'egyptian_aliases'):
        for locale in _PERIOD_EXPRESSIONS:
            subset = [r for r in rows if r['locale'] == locale and r['extraction']['strategy'] == strategy]
            coverage.append({'strategy': strategy, 'locale': locale, 'n': len(subset),
                             'exact_spans': sum(r['exact_span_match'] for r in subset),
                             'correct_bounds': sum(r['correct_bounds'] for r in subset),
                             'correct_value_bounds': sum(r['correct_value_bounds'] for r in subset),
                             'native_parse_ms': percentiles([v for r in subset for v in r['extraction']['parse_samples_ms']]),
                             'ipc_roundtrip_per_batch_ms': percentiles([r['extraction']['ipc_roundtrip_ms'] for r in subset])})
    supplemental = []
    for text, language, region, dimensions in [
        ('📄 ملف اتعدل أمس', 'ar', 'EG', ['time']),
        ('in 2 hours', 'en', None, ['time']),
        ('tomorrow at 3pm CET', 'en', None, ['time']),
        ('from 3pm to 5pm', 'en', None, ['time']),
        ('11/12/2026', 'en', 'GB', ['time']),
        ('11/12/2026', 'en', 'US', ['time']),
        ('ثلاثة أيام', 'ar', 'EG', ['duration']),
        ('$42.50 user@example.com', 'en', None, ['amount-of-money', 'email']),
    ]:
        supplemental.append(extract_temporal(text, context, probe, language,
                                             dimensions=dimensions, region=region))
    default_ar = extract_temporal('أمس', context, probe, 'ar', dimensions=[])
    explicit_ar = extract_temporal('أمس', context, probe, 'ar', dimensions=['time'])
    return {'version': 1, 'crate': 'duckling', 'crate_version': '0.4.0',
            'primary_sources': dict(PRIMARY_SOURCES),
            'context': context, 'reference_weekday': _clock(context)[0].strftime('%A'),
            'repeats': repeats, 'process_startup_ms': probe.startup_ms,
            'first_parse_per_rule_cache': cold, 'warm_native_parse_ms': percentiles(warm_native),
            'ipc_roundtrip_per_batch_ms': percentiles(ipc),
            'ipc_single_request_ms': percentiles(single_ipc), 'coverage': coverage,
            'rows': rows, 'metadata_cases': metadata, 'supplemental_probes': supplemental,
            'ar_default_dimensions_probe': default_ar, 'ar_explicit_time_probe': explicit_ar,
            'limitations': ['small fixed capability probe, not search Hit@1 evaluation',
                            'IPC roundtrip batches include all repeated parses plus serialization',
                            'cold rule cache timings are separate from steady state',
                            'Duckling has fixed-offset context; adapter applies IANA zone to wall times',
                            'metadata binding is a conservative regex baseline, not semantic understanding',
                            'Egyptian aliases are a separate opt-in preprocessing ablation',
                            'region enums do not guarantee date-order overrides; en-GB numeric ambiguity is measured explicitly']}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--build', action='store_true')
    parser.add_argument('--binary', type=Path, default=BINARY)
    parser.add_argument('--repeats', type=int, default=30)
    parser.add_argument('--output', type=Path)
    args = parser.parse_args()
    if not 1 <= args.repeats <= 10000:
        parser.error('--repeats must be 1..10000')
    if args.build:
        subprocess.run(['cargo', 'build', '--release', '--locked', '--manifest-path', str(MANIFEST),
                        '--target-dir', str(TARGET)], check=True)
    with DucklingProbe(args.binary) as probe:
        report = benchmark(probe, repeats=args.repeats)
    if args.output:
        args.output.parent.mkdir(parents=True, exist_ok=True)
        args.output.write_text(json.dumps(report, ensure_ascii=False, indent=2) + '\n')
    print(json.dumps({k: v for k, v in report.items() if k not in ('rows', 'metadata_cases', 'supplemental_probes', 'ar_default_dimensions_probe', 'ar_explicit_time_probe')}, ensure_ascii=False, indent=2))


if __name__ == '__main__':
    main()
