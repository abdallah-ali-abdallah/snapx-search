"""Synthetic five-language natural-search regression benchmark (natural-v1)."""

import argparse
from collections import Counter
from datetime import datetime, timedelta
import hashlib
import json
from pathlib import Path
import shutil
from tempfile import TemporaryDirectory
import wave

from . import natural_assets as media
from .natural_content import EXTRA, LANGUAGES, PILOT, PROSE, TOPICS

SUITE_ID = 'snapx-natural-v1'
PROFILES = {'smoke': 50, 'pilot': 100, 'full': 1000}
CONTEXT = {'reference_now': '2026-11-25T12:00:00+02:00', 'timezone': 'Africa/Cairo', 'week_start': 'monday'}
LAST_WEEK = {'from': '2026-11-16T00:00:00+02:00', 'before': '2026-11-23T00:00:00+02:00'}
MANUAL_WEEK = {'from': '2026-11-23T00:00:00+02:00', 'before': '2026-11-30T00:00:00+02:00'}
WORD = ('doc', 'docm', 'docx', 'dot', 'dotm', 'dotx')
SLIDES = ('odp', 'otp', 'pot', 'potm', 'potx', 'pps', 'ppsm', 'ppsx', 'ppt', 'pptm', 'pptx', 'sti', 'sxi')
NAMES = dict(zip(LANGUAGES, ('Morgan', 'مريم', '小林', 'Jana', 'Nora')))
DOWNLOADS = dict(zip(LANGUAGES, ('Downloads', 'التنزيلات', '下载', 'Downloads', 'Téléchargements')))
TOPIC_GROUP = ('household', 'school', 'school', 'personal', 'work', 'work', 'personal',
               'school', 'school', 'household', 'school', 'work')
BUCKETS = ('formats', 'names', 'remembered', 'browse', 'version', 'routing')
QUOTAS = dict(zip(BUCKETS, (50, 35, 35, 30, 25, 25)))
PILOT_BUCKETS = (['formats'] * 5 + ['names'] * 3 + ['remembered'] * 4 +
                 ['browse'] * 3 + ['version'] * 3 + ['routing'] * 2)
SMOKE_CASES = {0, 1, 2, 4, 6, 10, 12, 14, 16, 18}
SPANS = {
    'en': {'folders':'in Downloads', 'size':'under 2 MB', 'modified':'edited last week'},
    'ar': {'folders':'في التنزيلات', 'size':'أقل من ٢ ميجا', 'modified':'اتعدل الأسبوع اللي فات'},
    'zh': {'folders':'下载文件夹', 'size':'不到2MB', 'modified':'上周改过的'},
    'de': {'folders':'in Downloads', 'size':'unter 2 MB', 'modified':'letzte Woche geändert'},
    'fr': {'folders':'dans Téléchargements', 'size':'moins de 2 Mo', 'modified':'modifié la semaine dernière'},
}
LEASE_SUBJECTS = {
    'en': ('lease', 'lease', 'renewing the lease'),
    'ar': ('عقد الإيجار', 'عقد الإيجار', 'تجديد عقد الإيجار'),
    'zh': ('租房合同', '租房合同', '续租'),
    'de': ('Mietvertrag', 'Mietvertrag', 'Mietvertragsverlängerung'),
    'fr': ('bail', 'bail', 'renouvellement du bail'),
}
SUFFIXES = {
    'pdf': 'pdf', 'word': 'docx', 'draft': 'docx', 'legacy': 'doc', 'deck': 'pptx', 'open_deck': 'odp',
    'export': 'pdf', 'sheet': 'xlsx', 'notes': 'txt', 'near': 'txt', 'mail': 'eml', 'scan': 'png',
    'outside': 'pdf', 'size_border': 'pdf', 'djvu': 'djvu', 'audio': 'wav', 'video': 'mp4',
    'word_template': 'dotx', 'macro_deck': 'pptm',
}
FORMATS = dict(zip(('pdf', 'docx', 'doc', 'pptx', 'odp', 'xlsx', 'txt', 'eml', 'png', 'djvu', 'wav', 'mp4'),
                   ('pdf', 'word', 'word', 'presentation', 'presentation', 'spreadsheet',
                    'text', 'email', 'image', 'djvu', 'audio', 'video')))
FORMATS.update(dotx='word', pptm='presentation')


def token(text):
    return hashlib.sha256(f'{SUITE_ID}/{text}'.encode()).hexdigest()[:14]


def checksum(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def arabic_digits(text):
    return str(text).translate(str.maketrans('0123456789', '٠١٢٣٤٥٦٧٨٩'))


def split_for(stage):
    if stage < 5:
        return 'development'
    return 'validation' if stage % 2 else 'holdout'


class Workspace:
    def __init__(self, topic, language, stage, query_language=None):
        self.topic = topic
        self.language = language
        self.query_language = query_language
        self.nickname = 'lease-control' if query_language is None else f'{query_language}-{topic:02}'
        self.path = Path('assets') / self.nickname
        self.active = self.path / 'Active'
        self.downloads = self.active / DOWNLOADS[query_language or 'en']
        self.archive = self.path / 'Archive'
        self.family_id = 'nf-' + token(self.nickname)
        self.stage = stage
        self.split = split_for(stage)
        serial = 0 if query_language is None else LANGUAGES.index(query_language) * 12 + topic
        self.n = 17 + serial * 3
        self.record_id = f'RX-{7127 + serial * 19}'
        self.title = TOPICS[language][topic]
        self.filename = self.title.replace(' ', '-').lower() + '-memo'
        self.edit = 'word' if serial % 2 == 0 else 'draft'
        self.initial_date = datetime.fromisoformat('2026-11-24T00:00:00') - timedelta(days=(topic - 1) % 3)
        self.person = NAMES[language]
        self.assets = {}

    def params(self, query_language):
        person = self.person
        template_subject = TOPICS[query_language][self.topic]
        return {'topic':template_subject, 'person':person, 'n':self.n, 'n_ar':arabic_digits(self.n),
                'name':self.filename, 'typo':self.filename.replace('-memo', '-meom'),
                'id':self.record_id, 'id_ar':arabic_digits(self.record_id)}

    def write(self, root, native, used_roles):
        prose = PROSE[self.language]
        values = self.params(self.language) | {'name': self.person, 'date': self.initial_date.date().isoformat()}
        heading = self.title.capitalize()
        lease_roles = {'legacy', 'djvu', 'word_template', 'macro_deck'}
        roles = [role for role in SUFFIXES if (self.topic == 0 or role not in lease_roles)
                 and (self.topic != 0 or role != 'size_border')]
        if not used_roles.intersection({'audio', 'video'}):
            roles = [role for role in roles if role not in ('audio', 'video')]
        for role in roles:
            folder = self.downloads if role in ('pdf', 'djvu', 'size_border') else self.active
            if role in ('outside', 'near'):
                folder = self.archive
            stem = self.filename if role in ('notes', 'near') else f'f-{token(self.nickname + role)[:8]}'
            if role in ('pdf', 'draft', 'export') and self.n % 2:
                stem = self.title.replace(' ', '-').lower() + '-' + role
            rel = folder / (stem + '.' + SUFFIXES[role])
            path = root / rel
            path.parent.mkdir(parents=True, exist_ok=True)
            locator = {'kind': 'file'}
            if role in ('pdf', 'word', 'draft', 'legacy', 'outside', 'size_border', 'word_template'):
                source_role = {'outside':'pdf', 'legacy':'word', 'size_border':'near', 'word_template':'draft'}.get(role, role)
                body = prose[source_role].format(**values)
                native.office(path, (heading, body), self.language)
                if path.suffix == '.pdf':
                    locator = {'kind': 'page', 'start': 1, 'end': 1}
            elif role in ('deck', 'open_deck', 'export', 'macro_deck'):
                body = prose['open_deck' if role in ('open_deck', 'macro_deck') else 'deck'].format(**values)
                notes = prose['speaker'].format(**values) if role == 'deck' else ''
                native.office(path, (heading, body, self.initial_date.date().isoformat()),
                              self.language, notes=notes, presentation=True)
                locator = {'kind': 'page', 'start': 2 if role != 'export' else 1, 'end': 2 if role != 'export' else 1}
            elif role == 'sheet':
                body = prose['sheet'][2]
                native.office(path, (), self.language, table=(
                    (heading, prose['sheet'][1], prose['sheet'][0]),
                    (body, self.n * 13, self.record_id),
                    (self.initial_date.date().isoformat(), 19, 'CK-65'),
                ))
                locator = {'kind': 'cell', 'sheet': 'Records', 'range': 'A2:C2'}
            elif role in ('notes', 'near'):
                body = prose[role]
                path.write_text(f'{heading}\n\n{body}\n', encoding='utf-8')
            elif role == 'mail':
                body = prose[role].format(**values)
                media.email(path, heading, body, self.person)
            elif role == 'scan':
                body = prose[role].format(**values)
                media.picture(path, (heading, body), self.language)
            elif role == 'djvu':
                body = prose['pdf'].format(**values)
                media.djvu(path, self.language, (heading, body))
                locator = {'kind': 'page', 'start': 1, 'end': 1}
            else:
                body = prose[role].format(**values)
                media.media(path, self.language, heading, body)
                if role == 'audio':
                    with wave.open(str(path)) as sound:
                        duration = sound.getnframes() / sound.getframerate()
                else:
                    duration = float(media.command('ffprobe', '-v', 'error', '-show_entries', 'format=duration',
                                                   '-of', 'default=noprint_wrappers=1:nokey=1', path))
                locator = {'kind': 'time', 'start': 0., 'end': round(duration, 3)}
            modified = ('2026-11-19T13:00:00' if role == self.edit else
                        '2026-11-24T13:00:00' if role == 'sheet' else
                        f'2026-11-{6 + (self.n + len(role)) % 8:02}T13:00:00')
            self.assets[role] = {'id': 'na-' + token(self.nickname + '/' + role), 'path': rel.as_posix(),
                                 'modality': FORMATS[SUFFIXES[role]], 'language': self.language,
                                 'family_id': self.family_id, 'source': 'purpose-built synthetic fixture',
                                 'metadata': {'role':role, 'modified_utc':modified + 'Z', 'evidence':body,
                                              'speaker_notes':notes if role == 'deck' else None,
                                              'locator':locator, 'split':self.split}}

    def finalize(self, root):
        for asset in self.assets.values():
            path = root / asset['path']
            if asset['metadata']['role'] == 'size_border':
                media.pdf_size_boundary(path, 2_000_000)
            media.stamp(path, asset['metadata']['modified_utc'].removesuffix('Z'))
            asset['sha256'] = checksum(path)
            asset['metadata']['size_bytes'] = path.stat().st_size


def filters(**kwargs):
    return {'version': 1, **kwargs}


def make_query(workspace, language, key, bucket, text, positives, *, typed=None, optional=None, manual=None,
               protected=(), span=None, outcome='find_file', tags=(), authorized=None,
               relevant_leads=(), alternatives=(), source_spans=None, content_constraints=None):
    """The reader's gold and request inputs are independent of the generated files."""
    typed = dict(typed or {})
    optional = dict(optional or {})
    manual = dict(manual or {})
    effective = dict(typed)
    effective_optional = dict(optional)
    if 'extensions' in manual or 'kinds' in manual:
        for field in ('extensions', 'excluded_extensions', 'kinds'):
            effective.pop(field, None)
            effective_optional.pop(field, None)
    effective.update({field: value for field, value in manual.items() if field != 'filters'})
    effective.update({field: value for field, value in manual.get('filters', {}).items() if field != 'version'})
    if outcome == 'browse':
        effective['browse'] = True
    for field in effective:
        effective_optional.pop(field, None)
    chosen_subject = [word for word in protected if word in text]
    annotated = dict(source_spans or {})
    if span:
        annotated['excluded_extensions' if 'excluded_extensions' in typed else 'extensions'] = span
    offsets = []
    for field, phrase in annotated.items():
        # Enumerate actual source slices so case-fold expansions cannot shift the
        # offset of a later token in German or French.
        start = next((i for i in range(len(text)) if text[i:i + len(phrase)].casefold() == phrase.casefold()), None)
        if start is None:
            raise ValueError(f'missing annotated filter expression {phrase!r} in {text!r}')
        surface = text[start:start + len(phrase)]
        offsets.append({'field':field, 'text':surface, 'utf8_start':len(text[:start].encode()),
                        'utf8_end':len(text[:start + len(phrase)].encode())})
    typed_fields = ('extensions', 'excluded_extensions', 'kinds', 'folders', 'size', 'modified')
    if workspace.language != language and positives:
        tags = (*tags, 'cross_language')
    qid = 'nq-' + token(f'{workspace.nickname}/{language}/{key}')
    return {'id':qid, 'intent_id':'ni-' + token(f'{workspace.nickname}/{key}'),
            'source_family_id':workspace.family_id, 'text':text, 'language':language, 'track':bucket,
            'persona':TOPIC_GROUP[workspace.topic], 'split':workspace.split,
            'provenance':{'query': ('agent_authored' if workspace.stage == 0 else 'synthetic_expansion'),
                          'participant_entered':False, 'fluent_reviewer':False,
                          'parallel_group': 'lease_control' if workspace.topic == 0 else None},
            'behavior':{'clarify':'ambiguous', 'no_match':'no_answer'}.get(outcome, 'retrieve'),
            'expected_outcome':outcome,
            'tags':list(tags), 'context':dict(CONTEXT),
            'inputs':{'manual':manual, 'allowed_roots':[str(authorized or workspace.active)]},
            'interpretation':{'typed_required':typed, 'typed_optional':optional, 'effective_required':effective,
                              'effective_optional':effective_optional,
                              'forbidden_fields':[field for field in typed_fields
                                                  if field not in effective and field not in effective_optional],
                              'forbidden_typed_fields':[field for field in typed_fields if field not in typed and field not in optional],
                              'source_spans':offsets, 'preserved_literals':chosen_subject,
                              'content_constraints':content_constraints or {},
                              'permitted_alternatives':list(alternatives)},
            '_positives':dict(positives), '_leads':list(relevant_leads)}


def roles(*names):
    return {name:3 if i == 0 else 2 for i, name in enumerate(names)}


def workspace_queries(workspace, language, lease, profile):
    stage = workspace.stage
    params = workspace.params(language)
    topic = params['topic']
    p = [query.format(**params) for query in PILOT[language]]
    x = [options[stage % len(options)].format(**params) for options in EXTRA[language]]
    rows = []

    def add(key, bucket, text, positives, **kwargs):
        return rows.append(make_query(workspace, language, key, bucket, text, positives, **kwargs))

    if stage == 0:
        for key, target, accept, surface in zip((0, 1, 2), (roles('pdf'), roles('word', 'legacy'), roles('deck', 'open_deck', 'macro_deck')),
                                                (('pdf',), WORD, SLIDES),
                                                ('PDF', {'en':'word', 'ar':'الوورد', 'zh':'Word', 'de':'Word', 'fr':'Word'}[language],
                                                 {'en':'slides', 'ar':'سلايدات', 'zh':'幻灯片', 'de':'Folien', 'fr':'diapos'}[language])):
            rows.append(make_query(lease, language, key, 'formats', PILOT[language][key], target,
                                   typed={'extensions':list(accept)}, span=surface, protected=(LEASE_SUBJECTS[language][key],),
                                   tags=('matched_lease_control', ('exact_pdf', 'word_family', 'presentation_family')[key])))
    else:
        add(0, 'formats', x[0], roles('pdf'), typed={'extensions':['pdf']}, span='PDF', protected=(topic,))
        add(1, 'formats', x[1], roles('word'), typed={'extensions':list(WORD)}, protected=(topic,))
        add(2, 'formats', x[2], roles('deck', 'open_deck'), typed={'extensions':list(SLIDES)}, protected=(topic,))

    is_sheet = stage and stage % 2 == 1
    add(3, 'formats', x[3] if is_sheet else p[3], roles('sheet' if is_sheet else 'deck'),
        typed={'extensions':['xlsx' if is_sheet else 'pptx']}, span='xlsx' if is_sheet else '.pptx', protected=(topic,))
    if stage and stage % 3 == 0:
        add(4, 'formats', x[4], roles('pdf', 'word'), typed={'extensions':sorted((*WORD, 'pdf'))},
            outcome='find_set', protected=(topic,), tags=('format_union',))
    elif stage and stage % 3 == 1:
        add(4, 'formats', x[4], roles('word', 'draft', 'deck', 'open_deck', 'sheet', 'notes', 'mail', 'scan', 'audio', 'video'),
            typed={'excluded_extensions':['pdf']}, outcome='find_set', protected=(topic,), tags=('format_exclusion',))
    else:
        add(4, 'formats', p[4] if not stage else x[4], {}, typed={'extensions':['docm']}, span='docm',
            outcome='no_match', protected=(topic,), tags=('wrong_format_only',))

    add(5, 'names', p[5], roles('notes'), protected=(p[5],), tags=('known_filename',))
    add(6, 'names', p[6], roles('sheet'), protected=(p[6],), tags=('identifier',))
    add(7, 'names', p[7], roles('notes'), protected=(p[7],), tags=('typo',))
    add(8, 'remembered', p[8], roles('sheet'), protected=(topic,), outcome='find_passage', tags=('spreadsheet_cell',))
    add(9, 'remembered', p[9], roles('deck'), protected=(params['person'],), outcome='find_passage', tags=('speaker_notes',))
    add(10, 'remembered', p[10] if not stage or stage % 2 == 0 else x[7], roles('scan'),
        outcome='find_passage', tags=('ocr',))
    if stage >= 5:
        code = p[6].replace(params['id_ar'][-1], '٩') if language == 'ar' else p[6] + '-Q'
        if code == p[6]:
            code += '-Q'
        add(11, 'names', code, {}, protected=(code,), outcome='no_match', tags=('absent_identifier',))
    elif stage % 2:
        add(11, 'remembered', x[6], roles('video'), outcome='find_passage', tags=('video_speech',))
    else:
        add(11, 'remembered', p[11], roles('audio'), typed={} if language == 'ar' else {'kinds':['audio']},
            optional={'kinds':['audio','video']} if language == 'ar' else {}, outcome='find_passage', tags=('speech',),
            alternatives=('audio or video recording',) if language == 'ar' else ())

    add(12, 'browse', p[12], roles('pdf', 'export', 'size_border'), typed={'extensions':['pdf']},
        span='PDF', outcome='browse', tags=('format_only',))
    add(13, 'browse', p[13], roles('pdf'), typed={'extensions':['pdf'], 'folders':[str(workspace.downloads)],
        'size':{'max_bytes':1999999}}, span='PDF', outcome='browse', tags=('typed_folder_size',),
        source_spans={field:SPANS[language][field] for field in ('folders', 'size')})
    if stage % 3 == 2:
        add(14, 'browse', p[14], {}, typed={'extensions':['pdf']}, span='PDF', protected=(topic,),
            manual={'filters':filters(folders=[str(workspace.archive)])}, outcome='no_match', tags=('scope_escape_control',))
    else:
        modified = MANUAL_WEEK if stage and stage % 2 else None
        manual = {'extensions':['xlsx'], 'filters':filters(folders=[str(workspace.active)], **({'modified':modified} if modified else {}))}
        add(14, 'browse', p[14], roles('sheet'), typed={'extensions':['pdf']}, span='PDF',
            manual=manual, protected=(topic,), tags=('manual_override',))

    add(15, 'version', p[15], roles('pdf'), protected=(topic,), tags=('signed_vs_draft',), relevant_leads=('word',),
        content_constraints={'required_status':['signed'], 'excluded_status':['draft']})
    add(16, 'version', p[16], roles(workspace.edit), typed={'modified':LAST_WEEK}, protected=(topic,),
        tags=('edited_date',), manual={'filters':filters(size={'max_bytes':2_000_000})} if stage % 2 else None,
        source_spans={'modified':SPANS[language]['modified']})
    if stage < 5:
        if workspace.topic != 1:
            times = {'en':'yesterday', 'ar':'امبارح', 'zh':'昨天', 'de':'gestern', 'fr':'hier'}
            p[17] = p[17].replace(times[language], workspace.initial_date.date().isoformat())
        add(17, 'version', p[17], roles('pdf', 'word'), protected=(topic,), tags=('content_date',),
            content_constraints={'renewal_date':workspace.initial_date.date().isoformat()})
    elif stage % 2:
        add(17, 'routing', x[5], roles('mail'), protected=(topic,), tags=('email',))
    else:
        add(17, 'routing', EXTRA[language][8][0].format(**params), roles('deck', 'sheet'),
            protected=(topic,), outcome='find_set', tags=('multi_file',))

    quoted = dict(zip(LANGUAGES, ('“lease”', '«الإيجار»', '“租约”', '„Miete“', '« bail »')))
    if stage:
        add(18, 'routing', x[9], roles('notes'), protected=('PowerPoint',), tags=('protected_literal',))
    else:
        add(18, 'routing', p[18], roles('notes'), protected=(quoted[language],), tags=('protected_literal',))
    add(19, 'routing', p[19], {}, protected=(topic,), outcome='clarify', tags=('underspecified_version',),
        alternatives=('browse matching material', 'clarify which artifact'), relevant_leads=('pdf', 'word', 'draft'))
    if profile == 'smoke':
        rows = [row for i, row in enumerate(rows) if i in SMOKE_CASES]
    return rows


def attach_qrels(query, workspace):
    allowed = Path(query['inputs']['allowed_roots'][0])
    wanted, leads = query.pop('_positives'), query.pop('_leads')
    required = query['interpretation']['effective_required']
    qrels = []
    for role, asset in workspace.assets.items():
        path = Path(asset['path'])
        tag = path.suffix[1:].casefold()
        grade = wanted.get(role, int(role in leads))
        reasons = []
        if not path.is_relative_to(allowed) or ('folders' in required and not any(path.is_relative_to(f) for f in required['folders'])):
            reasons.append('outside_scope')
        if ('extensions' in required and tag not in required['extensions']) or tag in required.get('excluded_extensions', []):
            reasons.append('wrong_format')
        metadata = asset['metadata']
        if 'size' in required:
            bounds = required['size']
            if not bounds.get('min_bytes', 0) <= metadata['size_bytes'] <= bounds.get('max_bytes', float('inf')):
                reasons.append('outside_size')
        if 'modified' in required:
            bounds = required['modified']
            date = datetime.fromisoformat(metadata['modified_utc'])
            if not datetime.fromisoformat(bounds['from']) <= date < datetime.fromisoformat(bounds['before']):
                reasons.append('outside_modified')
        if reasons and grade >= 2:
            raise ValueError(f'positive {role} violates gold {reasons} for {query["text"]}')
        evidence = {'location':metadata['locator']}
        if grade and query['expected_outcome'] == 'find_passage':
            if 'speaker_notes' in query['tags']:
                evidence.update(text=metadata['speaker_notes'], container='slide speaker notes')
            else:
                evidence['text'] = metadata['evidence']
        qrels.append({'asset_id':asset['id'], 'grade':grade, 'locator':metadata['locator'] if grade else {'kind':'file'},
                      'reasons':reasons, 'evidence':evidence if grade else None})
    query['qrels'] = qrels


def verify_profile(suite, root):
    from .runner import verify_suite
    verify_suite(root, suite)
    profile = suite['profile']
    if suite['suite_id'] != SUITE_ID or len(suite['queries']) != PROFILES[profile]:
        raise ValueError('natural-v1 profile mismatch')
    qids = Counter(q['language'] for q in suite['queries'])
    if qids != {language: PROFILES[profile] // len(LANGUAGES) for language in LANGUAGES}:
        raise ValueError('incorrect language balance')
    seen = set()
    assignments = {}
    for q in suite['queries']:
        identity = (q['language'], q['text'])
        # Type-only and very short ambiguous prompts can repeat independently in
        # separate workspaces. A trial is identified by text and authorized scope.
        scoped = identity + (json.dumps(q['inputs'], sort_keys=True),)
        if scoped in seen:
            raise ValueError(f'duplicate query under the same scope: {q["text"]}')
        seen.add(scoped)
        family = q['source_family_id']
        if assignments.setdefault(family, q['split']) != q['split']:
            raise ValueError('workspace leaked across splits')
        positive = any(rel['grade'] >= 2 for rel in q['qrels'])
        if positive != (q['behavior'] == 'retrieve'):
            raise ValueError(f'inconsistent judgement: {q["id"]}')
    if profile == 'full':
        for language in LANGUAGES:
            counts = Counter(q['track'] for q in suite['queries'] if q['language'] == language)
            if counts != QUOTAS:
                raise ValueError(f'incorrect bucket totals for {language}: {counts}')
    assets = {a['id']: a for a in suite['assets']}
    for q in suite['queries']:
        for root_path in q['inputs']['allowed_roots']:
            if not (root / root_path).is_dir():
                raise ValueError(f'unknown authorized root: {root_path}')
        rules = q['interpretation']['effective_required']
        for rel in q['qrels']:
            if rel['grade'] < 2:
                continue
            meta = assets[rel['asset_id']]['metadata']
            if 'size' in rules:
                limits = rules['size']
                if not limits.get('min_bytes', 0) <= meta['size_bytes'] <= limits.get('max_bytes', float('inf')):
                    raise ValueError(f'positive violates size constraint: {q["id"]}')
            if 'modified' in rules:
                bounds = rules['modified']
                date = datetime.fromisoformat(meta['modified_utc'])
                if not datetime.fromisoformat(bounds['from']) <= date < datetime.fromisoformat(bounds['before']):
                    raise ValueError(f'positive violates modified constraint: {q["id"]}')
    for asset in assets.values():
        path = root / asset['path']
        if path.stat().st_mtime != datetime.fromisoformat(asset['metadata']['modified_utc']).timestamp():
            raise ValueError(f'fixture mtime changed: {path}')


def prepare_suite(root, profile='full'):
    root = Path(root).resolve()
    if profile not in PROFILES:
        raise ValueError('natural-v1 profiles are smoke, pilot and full')
    manifest = root / 'suite.json'
    if manifest.exists():
        suite = json.loads(manifest.read_text(encoding='utf-8'))
        if suite.get('profile') != profile:
            raise ValueError('this workspace already contains a different natural-v1 profile')
        verify_profile(suite, root)
        return manifest
    root.mkdir(parents=True, exist_ok=True)
    if (root / 'assets').exists():
        raise ValueError('asset directory already exists without a frozen manifest; use a fresh workspace')
    lease = Workspace(0, 'en', 0)
    workspaces = {lease.family_id:lease}
    queries = []
    for stage in range(10 if profile == 'full' else 1):
        for i, language in enumerate(LANGUAGES):
            workspace = Workspace(stage + 1, LANGUAGES[(i + stage) % len(LANGUAGES)], stage, language)
            workspaces[workspace.family_id] = workspace
            queries.extend(workspace_queries(workspace, language, lease, profile))
    needed = {family:set() for family in workspaces}
    for query in queries:
        needed[query['source_family_id']].update(query['_positives'])
    with TemporaryDirectory(prefix='.natural-build-', dir=root) as temp:
        stage = Path(temp)
        native = media.NativeAssets(stage)
        for family, workspace in workspaces.items():
            workspace.write(stage, native, needed[family])
        native.finish()
        for workspace in workspaces.values():
            workspace.finalize(stage)
        for query in queries:
            attach_qrels(query, workspaces[query['source_family_id']])
        suite = {'schema_version':1, 'suite_id':SUITE_ID, 'profile':profile, 'languages':list(LANGUAGES),
                 'judgment_revision':'2026-11-25.2',
                 'description':'Synthetic search tasks over native, same-topic files for EN, AR, ZH, DE and FR.',
                 'provenance':{'human_participants':0, 'independent_fluent_reviewers':0, 'sealed':False,
                               'pilot':'Agent-authored wordings, including the review’s five-language lease controls.',
                               'full':'The pilot plus generator-authored coverage expansions. Holdout labels reserve families; source code and judgments are public.',
                               'evidence':'Fictional native office files and PDFs, emulated scans, email and synthetic speech/video. Qrels and expected plans are separate from indexed assets.'},
                 'split_policy':'Workspace clusters are indivisible. Approximate development/validation/holdout targets. Shared lease translations stay together.',
                 'assets':[a for workspace in workspaces.values() for a in workspace.assets.values()], 'queries':queries}
        verify_profile(suite, stage)
        staged_manifest = stage / 'suite.json'
        staged_manifest.write_text(json.dumps(suite, ensure_ascii=False, indent=2) + '\n', encoding='utf-8')
        shutil.move(stage / 'assets', root / 'assets')
        staged_manifest.replace(manifest)
    return manifest


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--workspace', type=Path, required=True)
    parser.add_argument('--profile', choices=PROFILES, default='full')
    args = parser.parse_args()
    print(prepare_suite(args.workspace, args.profile))


if __name__ == '__main__':
    main()
