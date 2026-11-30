"""Build readable native-format files for the fictional natural search fixtures."""

from datetime import datetime, timezone
from email.message import EmailMessage
from functools import lru_cache
from pathlib import Path
from subprocess import run
from tempfile import TemporaryDirectory
from xml.sax.saxutils import escape
from zipfile import ZipFile, ZipInfo

from .documents_suite import _odp

ODF = "urn:oasis:names:tc:opendocument:xmlns:"
OFFICE = f'xmlns:office="{ODF}office:1.0" office:version="1.2"'
TEXT = f'xmlns:text="{ODF}text:1.0"'
STYLE = f'xmlns:style="{ODF}style:1.0"'
TABLE = f'xmlns:table="{ODF}table:1.0"'
FO = 'xmlns:fo="urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0"'
FONTS = {"en": "DejaVu Sans", "ar": "Noto Sans Arabic", "zh": "Noto Sans CJK SC"}
VOICES = {"en": "en-us", "ar": "ar", "zh": "cmn", "de": "de", "fr": "fr"}


def command(*args, **kwargs):
    return run(list(map(str, args)), check=True, capture_output=True, **kwargs).stdout


def odf(path, kind, content):
    mimetype = f'application/vnd.oasis.opendocument.{kind}'
    manifest = f'<manifest:manifest xmlns:manifest="{ODF}manifest:1.0"><manifest:file-entry manifest:full-path="/" manifest:media-type="{mimetype}"/><manifest:file-entry manifest:full-path="content.xml" manifest:media-type="text/xml"/></manifest:manifest>'
    with ZipFile(path, 'w') as package:
        for name, body in [('mimetype', mimetype), ('content.xml', content), ('META-INF/manifest.xml', manifest)]:
            package.writestr(ZipInfo(name), body)


def odt(path, paragraphs, language):
    font = FONTS.get(language, FONTS['en'])
    direction = 'rl-tb' if language == 'ar' else 'lr-tb'
    style = f'<style:style style:name="Body" style:family="paragraph"><style:paragraph-properties style:writing-mode="{direction}" fo:margin-bottom="0.4cm"/><style:text-properties fo:font-family="{font}" style:font-family-asian="{font}" style:font-family-complex="{font}" fo:font-size="14pt" style:font-size-complex="14pt"/></style:style>'
    body = ''.join(f'<text:p text:style-name="Body">{escape(line)}</text:p>' for line in paragraphs)
    odf(path, 'text', f'<office:document-content {OFFICE} {TEXT} {STYLE} {FO}><office:automatic-styles>{style}</office:automatic-styles><office:body><office:text>{body}</office:text></office:body></office:document-content>')


def ods(path, rows):
    def cell(value):
        if isinstance(value, int):
            return f'<table:table-cell office:value-type="float" office:value="{value}"><text:p>{value}</text:p></table:table-cell>'
        return f'<table:table-cell office:value-type="string"><text:p>{escape(value)}</text:p></table:table-cell>'
    body = ''.join('<table:table-row>' + ''.join(map(cell, row)) + '</table:table-row>' for row in rows)
    odf(path, 'spreadsheet', f'<office:document-content {OFFICE} {TEXT} {TABLE}><office:body><office:spreadsheet><table:table table:name="Records">{body}</table:table></office:spreadsheet></office:body></office:document-content>')


@lru_cache
def font(language, size):
    from PIL import ImageFont, features
    if not features.check('raqm'):
        raise RuntimeError('natural-v1 needs Pillow with RAQM to render Arabic pages')
    output = command('fc-match', '-f', '%{file}\n%{index}', FONTS.get(language, FONTS['en']), text=True)
    file, index = output.splitlines()
    return ImageFont.truetype(file, size, index=int(index), layout_engine=ImageFont.Layout.RAQM)


def picture(path, lines, language):
    from PIL import Image, ImageDraw
    image = Image.new('RGB', (960, 540), '#f4efe4')
    draw = ImageDraw.Draw(image)
    draw.rectangle((35, 30, 925, 510), outline='#464b48', width=2)
    draw.line((80, 142, 880, 142), fill='#77857d', width=3)
    rtl = language == 'ar'
    for i, line in enumerate(lines):
        draw.text((870 if rtl else 90, 83 + i * 95), line, fill='#1f2925', font=font(language, 31),
                  anchor='ra' if rtl else 'la', direction='rtl' if rtl else 'ltr', language=language)
    image.save(path)


def email(path, topic, body, name):
    message = EmailMessage()
    message['From'] = f'{name} <reminders@example.invalid>'
    message['To'] = 'project@example.invalid'
    message['Subject'] = topic
    message['Date'] = 'Wed, 25 Nov 2026 12:00:00 +0000'
    message.set_content(body)
    path.write_bytes(message.as_bytes())


OFFICE_FAMILY_PACKAGE = {
    'dotx': ('docx', b'wordprocessingml.document.main+xml', b'wordprocessingml.template.main+xml'),
    'pptm': ('pptx', b'vnd.openxmlformats-officedocument.presentationml.presentation.main+xml',
             b'vnd.ms-powerpoint.presentation.macroEnabled.main+xml'),
}


def export_package(source, destination, original_type, new_type):
    # The output is an OOXML template or macro-capable package. It contains no
    # executable VBA project. Preserve the converter's relationships and XML.
    with ZipFile(source) as original, ZipFile(destination, 'w') as result:
        for entry in original.infolist():
            body = original.read(entry)
            if entry.filename == '[Content_Types].xml':
                if original_type not in body:
                    raise RuntimeError(f'missing Office main content type in {source}')
                body = body.replace(original_type, new_type)
            result.writestr(entry, body)


def pdf_size_boundary(path, size):
    # A legal PDF comment before startxref keeps every original object offset.
    data = path.read_bytes()
    offset = data.rindex(b'\nstartxref')
    remaining = size - len(data)
    if remaining < 2:
        raise ValueError('PDF fixture exceeds size boundary')
    line = b'% controlled size boundary\n'
    full_lines, remainder = divmod(remaining - 2, len(line))
    padding = b'\n' + line * full_lines + b'%' + b' ' * remainder
    path.write_bytes(data[:offset] + padding + data[offset:])


class NativeAssets:
    """Queue typed Office conversions so each format uses one isolated LO invocation."""

    def __init__(self, stage):
        self.stage = stage
        self.jobs = {}

    def office(self, path, lines, language, *, table=None, notes=None, presentation=False):
        suffix = path.suffix[1:]
        stem = 'source-' + str(sum(map(len, self.jobs.values())))
        if presentation:
            source = path if suffix == 'odp' else self.stage / (stem + '.odp')
            _odp(source, [(lines[0], [lines[1]]), (lines[0], [lines[2]])], ["", notes or ""], language)
            if suffix == 'odp':
                return
        elif suffix == 'xlsx':
            source = self.stage / (stem + '.ods')
            ods(source, table)
        else:
            source = self.stage / (stem + '.odt')
            odt(source, lines, language)
        conversion = OFFICE_FAMILY_PACKAGE[suffix][0] if suffix in OFFICE_FAMILY_PACKAGE else suffix
        self.jobs.setdefault(conversion, []).append((source, path))

    def finish(self):
        output = self.stage / 'converted'
        output.mkdir()
        filters = {'doc': 'doc:MS Word 97'}
        profile = (self.stage / 'office-profile').as_uri()
        for suffix, jobs in self.jobs.items():
            command('libreoffice', f'-env:UserInstallation={profile}', '--headless', '--convert-to',
                    filters.get(suffix, suffix), '--outdir', output, *(source for source, _ in jobs))
            for source, destination in jobs:
                converted = output / (source.stem + '.' + suffix)
                if not converted.is_file():
                    raise RuntimeError(f'LibreOffice could not create {destination.name}')
                family = OFFICE_FAMILY_PACKAGE.get(destination.suffix[1:])
                if family is None:
                    converted.replace(destination)
                else:
                    export_package(converted, destination, family[1], family[2])


def media(path, language, title, sentence):
    if path.suffix == '.wav':
        command('espeak-ng', '-s', 145, '-v', VOICES[language], '-w', path, sentence)
        return
    with TemporaryDirectory(prefix='snapx-natural-clip-') as temp:
        poster = Path(temp) / 'frame.png'
        audio = Path(temp) / 'voice.wav'
        # The evidence is spoken; the frame merely indicates which session this is.
        picture(poster, (title,), language)
        media(audio, language, title, sentence)
        command('ffmpeg', '-v', 'error', '-y', '-loop', '1', '-framerate', '8', '-i', poster,
                '-i', audio, '-shortest', '-c:v', 'libx264', '-pix_fmt', 'yuv420p', '-c:a', 'aac',
                '-threads', '1', '-metadata', 'title=', path)


def djvu(path, language, lines):
    from PIL import Image
    with TemporaryDirectory(prefix='snapx-natural-scan-') as temp:
        stage = Path(temp)
        png, ppm = stage / 'scan.png', stage / 'scan.ppm'
        picture(png, lines, language)
        with Image.open(png) as img:
            img.save(ppm)
        command('c44', ppm, path)
        text = stage / 'text.djvu-script'
        visible = ' '.join(lines).replace('\\', '\\\\').replace('"', '\\"')
        text.write_text(f'(page 0 0 960 540 "{visible}")\n', encoding='utf-8')
        command('djvused', '-e', f'select 1; set-txt {text}; save', path)


def stamp(path, date):
    import os
    when = datetime.fromisoformat(date).replace(tzinfo=timezone.utc).timestamp()
    os.utime(path, (when, when))
