"""Independent interpretation, eligibility and evidence scores for natural-v1."""

from datetime import datetime, timezone
from pathlib import Path
import re
import unicodedata

FIELDS = ('extensions', 'excluded_extensions', 'kinds', 'folders', 'size', 'modified')


def canonical(field, value, root):
    if field in ('extensions', 'excluded_extensions', 'kinds'):
        return sorted({v.lower().lstrip('.') for v in value})
    if field == 'folders':
        return sorted(str((root / p).resolve()) for p in value)
    if field == 'modified':
        return {key: datetime.fromisoformat(point).astimezone(timezone.utc).isoformat()
                for key, point in value.items()}
    return value


def compare(required, optional, forbidden, observed, root):
    keyset = set(required) | set(optional) | set(forbidden)
    fields = {}
    for key in sorted(keyset):
        actual = observed.get(key)
        expected = required.get(key, optional.get(key))
        actual = canonical(key, actual, root) if actual is not None else None
        expected = canonical(key, expected, root) if expected is not None else None
        valid = actual == expected or (actual is None and key in optional)
        fields[key] = {'expected':expected, 'observed':actual, 'exact':valid,
                       'required':key in required, 'optional':key in optional}
    return fields


def trace_plans(reply):
    trace = reply.get('decision_trace') or {}
    plan = trace.get('natural_query') or {}
    target = plan.get('target') or trace.get('explicit_target') or {}
    fallback = (trace.get('plan') or {}).get('request') or {}
    typed = {k: v for k, v in (plan.get('filters') or fallback.get('filters') or {}).items() if k in FIELDS}
    if target.get('extensions') is not None:
        typed['extensions'] = target['extensions']
    elif target.get('kinds'):
        typed['kinds'] = target['kinds']
    elif fallback.get('kinds'):
        typed['kinds'] = fallback['kinds']
    if target.get('excluded_extensions'):
        typed['excluded_extensions'] = target['excluded_extensions']
    effective = {k: v for k, v in (trace.get('effective_filters') or fallback.get('filters') or {}).items()
                 if k in FIELDS}
    for key in ('kinds', 'extensions'):
        value = trace.get('effective_' + key)
        if value is not None:
            effective[key] = value
    if trace.get('excluded_extensions'):
        effective['excluded_extensions'] = trace['excluded_extensions']
        # An evaluated complement is the implementation of a negative predicate.
        # Preserve it separately for inspection and score the predicate itself.
        if 'extensions' not in typed:
            effective.pop('extensions', None)
    return trace, plan, target, typed, effective


def matching_spans(query, plan, target):
    expected = query['interpretation']['source_spans']
    observed = {field:[item['span'] for item in plan.get('evidence', []) if item.get('field') == field]
                for field in FIELDS}
    for key in ('extensions', 'excluded_extensions', 'kinds'):
        if target.get('request_span'):
            observed[key].append(target['request_span'])
    return [{**gold, 'exact':any(span['start'] <= gold['utf8_start'] and span['end'] >= gold['utf8_end']
                                 for span in observed.get(gold['field'], []))} for gold in expected]


def normalize_literal(text):
    return unicodedata.normalize('NFC', text).casefold()


def excerpt_terms(text):
    # Match the complete judged evidence, ignoring search highlighting, case
    # and line-wrap punctuation in an excerpt.
    return ''.join(re.findall(r'[^\W_]+', unicodedata.normalize('NFKC', text).casefold()))


def excerpt_hit(query, hits, id_for_path):
    spans = {r['asset_id']: excerpt_terms(r['evidence']['text']) for r in query['qrels']
             if r['grade'] >= 2 and (r.get('evidence') or {}).get('text')}
    if not spans:
        return None
    for hit in hits[:5]:
        expected = spans.get(id_for_path.get(hit.get('path')))
        if expected and expected in excerpt_terms(hit.get('excerpt') or ''):
            return True
    return False


def browse_scores(hits, relevant, id_for_path):
    returned = {id_for_path.get(h['path'], h['path']) for h in hits if 'path' in h}
    return {'returned_set_precision':len(returned & relevant) / len(returned) if returned else 0.0,
            'set_recall@10':len(returned & relevant) / len(relevant)}


def score(query, reply, status, root, id_for_path, index_ids):
    gold = query['interpretation']
    expected = gold['effective_required']
    outcome = query['expected_outcome']
    manual = query['inputs']['manual']
    hits = reply.get('hits', [])
    paths = [Path(hit['path']).resolve() for hit in hits if 'path' in hit]
    roots = [(root / folder).resolve() for folder in query['inputs']['allowed_roots']]
    extensions = [path.suffix[1:].casefold() for path in paths]
    wrong_extension_hits = sum(('extensions' in expected and ext not in expected['extensions'])
                               or ext in expected.get('excluded_extensions', []) for ext in extensions)
    scope_escapes = sum(not any(path.is_relative_to(folder) for folder in roots) for path in paths)
    wrong_folder_hits = (sum(not any(path.is_relative_to((root / folder).resolve()) for folder in expected['folders'])
                             for path in paths) if 'folders' in expected else 0)
    relevant = {r['asset_id'] for r in query['qrels'] if r['grade'] >= 2}
    trace, plan, target, typed, effective = trace_plans(reply)
    if outcome == 'browse':
        effective['browse'] = reply.get('mode') == 'metadata'
    typed_scores = compare(gold['typed_required'], gold['typed_optional'], gold['forbidden_typed_fields'], typed, root)
    effective_scores = compare(expected, gold.get('effective_optional', {}), gold['forbidden_fields'], effective, root)
    residual = trace.get('effective_search_text', plan.get('residual', target.get('residual')))
    preserve = {literal: isinstance(residual, str) and normalize_literal(literal) in normalize_literal(residual)
                for literal in gold['preserved_literals']}
    protocol_ok = status == 'ok'
    wrong_kind_hits = (sum(hit.get('kind') not in expected['kinds'] for hit in hits)
                       if 'kinds' in expected else 0)
    wrong_size_hits = 0
    if 'size' in expected:
        limits = expected['size']
        wrong_size_hits = sum(not limits.get('min_bytes', 0) <= hit['size'] <= limits.get('max_bytes', float('inf'))
                              for hit in hits if isinstance(hit.get('size'), (int, float)))
    wrong_modified_hits = 0
    if 'modified' in expected:
        limits = {k:datetime.fromisoformat(v).timestamp() for k,v in expected['modified'].items()}
        wrong_modified_hits = sum(not limits.get('from', -float('inf')) <= hit['modified'] < limits.get('before', float('inf'))
                                  for hit in hits if isinstance(hit.get('modified'), (int, float)))
    candidates = trace.get('candidates')
    stages = {}
    if isinstance(candidates, dict) and relevant:
        for name in ('keyword', 'supplemental_keyword', 'semantic', 'ranked'):
            ids = {str(row['file_id'] if isinstance(row, dict) else row) for row in candidates.get(name, [])}
            stages[name] = bool(relevant & {index_ids.get(key, {}).get('asset_id') for key in ids})
        stages['any_candidate'] = any(stages[name] for name in ('keyword', 'supplemental_keyword', 'semantic'))
    first_loss = None
    if stages and not stages['any_candidate']:
        indexed = [record for record in index_ids.values() if record.get('asset_id') in relevant]
        if not any(record['segments'] for record in indexed):
            first_loss = 'no_indexed_evidence'
        elif any(not field['exact'] for field in effective_scores.values()):
            first_loss = 'candidate_recall_with_plan_difference'
        else:
            first_loss = 'candidate_recall_with_matching_plan'
    elif stages and not stages['ranked']:
        first_loss = 'ranking_admission'

    manual_fields = (set(manual) - {'filters'}) | (set(manual.get('filters', {})) - {'version'})
    observable_manual = set(effective) | {key for key in ('extensions', 'kinds') if 'effective_' + key in trace}
    manual_result = (all(effective_scores[field]['exact'] for field in manual_fields)
                     if manual_fields and manual_fields <= observable_manual else None)
    visible_violations = {'extensions':wrong_extension_hits, 'kinds':wrong_kind_hits, 'folders':wrong_folder_hits,
                          'modified':wrong_modified_hits, 'size':wrong_size_hits}
    no_answer = {'status': 'error'} if not protocol_ok else None
    if outcome == 'no_match' and protocol_ok:
        no_answer = {'status':'empty' if not hits else ('confident' if (reply.get('strong') or 0) > 0 else 'leads'),
                     'returned':len(hits)}
    if outcome == 'clarify' and protocol_ok:
        no_answer = {'status':'clarification' if reply.get('clarification') else ('suggestions' if hits else 'empty'),
                     'returned':len(hits)}
    return {'typed':typed_scores, 'effective':effective_scores, 'plan_trace_available':isinstance(residual, str),
            'spans':matching_spans(query, plan, target), 'preserved_literals':preserve, 'residual':residual,
            'manual_choice_won':manual_result, 'manual_input':bool(manual_fields),
            'manual_violation_hits':sum(visible_violations[field] for field in manual_fields),
            'scope_escapes':scope_escapes, 'wrong_folder_hits':wrong_folder_hits,
            'wrong_extension_hits':wrong_extension_hits, 'wrong_kind_hits':wrong_kind_hits,
            'wrong_size_hits':wrong_size_hits, 'wrong_modified_hits':wrong_modified_hits, 'format_constrained':bool({'extensions', 'excluded_extensions'} & expected.keys()),
            'hard_filter_on_control':bool(set(gold['forbidden_fields']) & effective.keys())
                if {'protected_literal', 'underspecified_version'} & set(query['tags']) else None,
            'set':browse_scores(hits, relevant, id_for_path) if protocol_ok and outcome in ('browse', 'find_set') else None,
            'empty_answer':not hits if protocol_ok and outcome in ('find_file', 'find_set', 'find_passage', 'browse') else None,
            'passage_excerpt_hit@5':excerpt_hit(query, hits, id_for_path) if protocol_ok and outcome == 'find_passage' else None,
            'non_retrieval':no_answer if outcome in ('clarify', 'no_match') else None,
            'candidate_stages':stages, 'first_observed_loss':first_loss}


def ratio(numerator, denominator):
    return numerator / denominator if denominator else None


def interpretation_summary(scores, arm):
    fields = [field for score in scores for field in score[arm].values()]
    required = {name for score in scores for name, spec in score[arm].items() if spec['required']}
    correct = sum(field['required'] and field['exact'] for field in fields)
    proposed = sum(field['observed'] is not None and not (field['optional'] and field['exact']) for field in fields)
    expected = sum(field['required'] for field in fields)
    result = {f'{arm}_field_precision':ratio(correct, proposed), f'{arm}_field_recall':ratio(correct, expected),
              f'{arm}_required_fields':expected,
              f'{arm}_exact_plan_rate':ratio(sum(all(field['exact'] for field in score[arm].values()) for score in scores), len(scores))}
    for name in sorted(required):
        values = [score[arm][name] for score in scores if score[arm].get(name, {}).get('required')]
        result[f'{arm}_{name}_exact'] = ratio(sum(field['exact'] for field in values), len(values))
    return result


def summarize(rows):
    scores = [r['natural'] for r in rows if r.get('natural') is not None]
    # The counts remain visible even when every request in a slice fails.
    valid = [r['natural'] for r in rows if r.get('natural') is not None and r['status'] == 'ok']
    plans = [r for r in valid if r['plan_trace_available']]
    format_rows = [r for r in valid if r['format_constrained']]
    manual = [r['manual_choice_won'] for r in valid if r['manual_choice_won'] is not None]
    controls = [r['hard_filter_on_control'] for r in plans if r['hard_filter_on_control'] is not None]
    spans = [item['exact'] for r in valid for item in r['spans']]
    literals = [value for r in valid for value in r['preserved_literals'].values()]
    sets = [r['set'] for r in valid if r['set'] is not None]
    empty = [r['empty_answer'] for r in valid if r['empty_answer'] is not None]
    passages = [r['passage_excerpt_hit@5'] for r in valid if r['passage_excerpt_hit@5'] is not None]
    candidates = [r['candidate_stages'] for r in valid if r['candidate_stages']]
    reporting = {
        'plan_trace_samples':len(plans), 'annotated_span_samples':len(spans), 'protected_literal_samples':len(literals),
        'annotated_span_coverage':ratio(sum(spans), len(spans)),
        'protected_literal_preservation':ratio(sum(literals), len(literals)),
        'scope_escape_hits':sum(r['scope_escapes'] for r in scores),
        **{key:sum(r[key] for r in scores) for key in ('wrong_folder_hits', 'wrong_extension_hits', 'wrong_kind_hits',
                                                      'wrong_size_hits', 'wrong_modified_hits')},
        'manual_input_samples':sum(r['manual_input'] for r in valid),
        'manual_violation_hits':sum(r['manual_violation_hits'] for r in scores),
        'wrong_extension_sample_rate':ratio(sum(r['wrong_extension_hits'] > 0 for r in format_rows), len(format_rows)),
        'manual_choice_samples':len(manual), 'manual_choice_won_rate':ratio(sum(manual), len(manual)),
        'hard_filter_control_samples':len(controls), 'hard_filter_on_control_rate':ratio(sum(controls), len(controls)),
        'returned_set_samples':len(sets),
        'returned_set_precision':ratio(sum(r['returned_set_precision'] for r in sets), len(sets)),
        'set_recall@10':ratio(sum(r['set_recall@10'] for r in sets), len(sets)),
        'false_abstention_rate':ratio(sum(empty), len(empty)),
        'passage_excerpt_samples':len(passages), 'passage_excerpt_hit@5':ratio(sum(passages), len(passages)),
        'candidate_trace_samples':len(candidates),
        'candidate_hit_rate':ratio(sum(r['any_candidate'] for r in candidates), len(candidates)),
    }
    for behavior, values in (('no_answer', ('empty', 'leads', 'confident', 'error')),
                              ('ambiguous', ('empty', 'suggestions', 'clarification', 'error'))):
        outcomes = [r['natural']['non_retrieval']['status'] for r in rows
                    if r['behavior'] == behavior and r.get('natural') is not None]
        reporting.update({f'{behavior}_{value}_count':outcomes.count(value) for value in values})
    return {**reporting, **interpretation_summary(valid, 'typed'), **interpretation_summary(valid, 'effective')}
