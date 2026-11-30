"""Freeze a fresh bilingual desktop-search corpus before measuring results."""
import argparse
from datetime import datetime, timedelta
import json
import os
from pathlib import Path
import random
import subprocess
import textwrap
from zoneinfo import ZoneInfo

from scripts.bench.documents_suite import _pdf
from scripts.bench.runner import digest

FAMILIES = Path(__file__).with_name('fixtures') / 'launcher_quality_v1.json'
ZONE = ZoneInfo('Africa/Cairo')
KINDS = {'png': ('screenshot', 'لقطة شاشة'),
         'pdf': ('PDF', 'ملف PDF'),
         'txt': ('document', 'مستند')}


def screenshot(path, title, paragraphs, language):
    from PIL import Image, ImageDraw, ImageFont
    family = 'Noto Sans Arabic' if language == 'ar' else 'DejaVu Sans'
    font = subprocess.check_output(['fc-match', '-f', '%{file}', family], text=True)
    image = Image.new('RGB', (1200, 720), '#f6f9fc')
    draw = ImageDraw.Draw(image)
    draw.rectangle((0, 0, 1200, 105), fill='#113054')
    direction = 'rtl' if language == 'ar' else 'ltr'
    x, anchor = (1150, 'ra') if language == 'ar' else (50, 'la')
    draw.text((x, 20), title, font=ImageFont.truetype(font, 35), direction=direction,
              anchor=anchor, fill='#ffffff')
    body = ImageFont.truetype(font, 32)
    y = 145
    for paragraph in paragraphs:
        for line in textwrap.wrap(paragraph, width=54):
            draw.text((x, y), line, font=body, direction=direction, anchor=anchor, fill='#113054')
            y += 60
        y += 24
    image.save(path)


def queries(family):
    en, ar = family['topic']
    kind_en, kind_ar = KINDS[family['format']]
    detail_en, detail_ar = family['detail']
    missing_en, missing_ar = family['missing']
    return {
        'event': (family['event'], 'record'),
        'modified': ([f'Which {kind_en} for {en} was modified last week? Use the file modification date.',
                      f'هات {kind_ar} {ar} اللي اتعدل الأسبوع اللي فات. اقصد تاريخ تعديل الملف.'], 'draft'),
        'version': ([f'Find the final {kind_en} for {en} saying {detail_en}, excluding the draft.',
                     f'عايز {kind_ar} {ar} النهائي اللي فيه إن {detail_ar}، مش المسودة.'], 'record'),
        'missing': ([f'Which {kind_en} for {en} includes {missing_en}?',
                     f'أنهي {kind_ar} بتاع {ar} فيه {missing_ar}؟'], None),
    }


def freeze(root):
    root.mkdir(parents=True)
    now = datetime.now(ZONE)
    monday = (now - timedelta(days=now.weekday())).replace(hour=12, minute=0, second=0, microsecond=0)
    last_week = monday - timedelta(days=5)
    earlier = last_week - timedelta(days=7)
    assets, questions = [], []
    for family in json.loads(FAMILIES.read_text()):
        family_id, extension, language = (family[name] for name in ('id', 'format', 'language'))
        language_index = int(language == 'ar')
        folder = {'png': 'Screenshots', 'pdf': 'PDFs', 'txt': 'Work notes'}[extension]
        variants = [
            ('record', 'Session record', last_week, earlier, ['Final', 'نهائي'], family['detail']),
            ('draft', 'Working draft', earlier, last_week, ['Draft', 'مسودة'], family['older']),
            ('memo', 'Planning memo', earlier, earlier, ['Pending', 'قيد المراجعة'], family['older']),
        ]
        for key, filename, event, modified, statuses, details in variants:
            path = root / 'assets' / folder / f'{family_id} - {filename}.{extension}'
            path.parent.mkdir(parents=True, exist_ok=True)
            title = family['topic'][language_index]
            status = ('Status', 'الحالة')[language_index]
            date = ('Session date', 'تاريخ الجلسة')[language_index]
            lines = [f'{status}: {statuses[language_index]}', f'{date}: {event.date()}',
                     details[language_index]]
            if extension == 'png':
                screenshot(path, title, lines, language)
            elif extension == 'pdf':
                _pdf(path, [lines], language, title)
            else:
                path.write_text('\n'.join([title, *lines]) + '\n', encoding='utf-8')
            stamp = modified.timestamp()
            os.utime(path, (stamp, stamp))
            assets.append({'id': f'{family_id}/{key}', 'path': str(path.relative_to(root)),
                           'sha256': digest(path), 'modified': stamp, 'format': extension,
                           'language': language})
        for intent, (texts, positive) in queries(family).items():
            for lang, text in zip(('en', 'ar'), texts, strict=True):
                questions.append({'id': f'{family_id}/{intent}/{lang}', 'text': text, 'language': lang,
                                  'source_family_id': family_id, 'intent': intent, 'format': extension,
                                  'behavior': 'retrieve' if positive else 'no_answer',
                                  'qrels': [{'asset_id': f'{family_id}/{positive}', 'grade': 3}] if positive else []})
    random.Random(1721).shuffle(questions)
    suite = {'schema_version': 1, 'suite_id': 'launcher-quality-v1', 'timezone': str(ZONE),
             'clock_date': now.date().isoformat(), 'family_source_sha256': digest(FAMILIES),
             'assets': assets, 'queries': questions}
    path = root / 'suite.json'
    path.write_text(json.dumps(suite, ensure_ascii=False, indent=2) + '\n', encoding='utf-8')
    print(f'{digest(path)}  {path}', flush=True)
    return path


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('output', type=Path)
    freeze(parser.parse_args().output.resolve())
