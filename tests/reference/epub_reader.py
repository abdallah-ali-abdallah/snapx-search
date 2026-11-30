"""Read an EPUB without extracting its archive to disk. Development-only compatibility oracle; never executed by the production engine."""
import html.parser
import json
import posixpath
import sys
import urllib.parse
import xml.etree.ElementTree as ET
import zipfile

MAX_ARCHIVE_MEMBERS = 10000
MAX_MEMBER_SIZE = 16 * 1024 * 1024
MAX_TEXT_SIZE = 64 * 1024 * 1024


def local(tag):
    return tag.rsplit('}', 1)[-1]


def safe_xml(data):
    if b'<!DOCTYPE' in data.upper() or b'<!ENTITY' in data.upper():
        raise ValueError('EPUB XML with DTD or entities is not supported')
    return ET.fromstring(data)


def resolve(base, href):
    parsed = urllib.parse.urlsplit(href)
    if parsed.scheme or parsed.netloc:
        raise ValueError('EPUB references an external resource')
    raw = urllib.parse.unquote(parsed.path)
    if '\\' in raw or raw.startswith('/'):
        raise ValueError('unsafe EPUB path')
    name = posixpath.normpath(posixpath.join(posixpath.dirname(base), raw))
    if name == '..' or name.startswith('../'):
        raise ValueError('unsafe EPUB path')
    return name


class Content(html.parser.HTMLParser):
    def __init__(self):
        super().__init__(convert_charrefs=True)
        self.text = []
        self.heading = []
        self.in_heading = False
        self.hidden = 0
        self.anchor = ''
        self.images = []
        self.sections = []

    def finish_section(self):
        text = '\n'.join(' '.join(line.split()) for line in ''.join(self.text).splitlines()).strip()
        title = ' '.join(''.join(self.heading).split())
        if text or self.images:
            self.sections.append((title, self.anchor, text, self.images))
        self.text = []
        self.heading = []
        self.anchor = ''
        self.images = []

    def handle_starttag(self, tag, attrs):
        tag = tag.lower()
        if tag in ('script', 'style', 'head', 'nav'):
            self.hidden += 1
        if not self.hidden and tag in ('img', 'image'):
            attributes = dict(attrs)
            image_href = attributes.get('src') or attributes.get('href') or attributes.get('xlink:href')
            if image_href:
                self.images.append(image_href)
        if not self.hidden and tag in ('h1', 'h2'):
            self.finish_section()
            self.in_heading = True
            self.anchor = dict(attrs).get('id', '')
        if not self.hidden and tag in ('p', 'div', 'br', 'li', 'section', 'h1', 'h2', 'h3', 'h4', 'h5', 'h6'):
            self.text.append('\n')

    def handle_startendtag(self, tag, attrs):
        self.handle_starttag(tag, attrs)
        self.handle_endtag(tag)

    def handle_endtag(self, tag):
        tag = tag.lower()
        if tag in ('script', 'style', 'head', 'nav') and self.hidden:
            self.hidden -= 1
        if tag in ('h1', 'h2'):
            self.in_heading = False
        if not self.hidden and tag in ('p', 'div', 'li', 'section'):
            self.text.append('\n')

    def handle_data(self, data):
        if not self.hidden:
            self.text.append(data)
            if self.in_heading:
                self.heading.append(data)


def main(path):
    with zipfile.ZipFile(path) as book:
        members = book.infolist()
        if len(members) > MAX_ARCHIVE_MEMBERS:
            raise ValueError('EPUB contains too many archive members')
        names = {info.filename: info for info in members}
        if len(names) != len(members):
            raise ValueError('EPUB contains duplicate archive paths')
        def read(name):
            info = names.get(name)
            if info is None:
                raise ValueError('EPUB is missing a referenced file: ' + name)
            if info.flag_bits & 1:
                raise ValueError('EPUB is encrypted or password protected')
            if info.file_size > MAX_MEMBER_SIZE:
                raise ValueError('EPUB member is too large')
            return book.read(info)
        container = safe_xml(read('META-INF/container.xml'))
        roots = [n.get('full-path') for n in container.iter() if local(n.tag) == 'rootfile' and n.get('full-path')]
        if not roots:
            raise ValueError('EPUB has no package document')
        package = roots[0]
        if package.startswith('/') or '..' in package.split('/') or '\\' in package:
            raise ValueError('unsafe EPUB package path')
        root = safe_xml(read(package))
        title = next((' '.join(n.itertext()).strip() for n in root.iter() if local(n.tag) == 'title'), '')
        manifest = {}
        spine = []
        for node in root.iter():
            if local(node.tag) == 'item' and node.get('id') and node.get('href'):
                manifest[node.get('id')] = (resolve(package, node.get('href')), node.get('media-type', ''))
            if local(node.tag) == 'itemref' and node.get('idref'):
                if node.get('linear', 'yes') != 'no':
                    spine.append(node.get('idref'))
        if not spine:
            raise ValueError('EPUB has no reading order')
        encrypted = set()
        if 'META-INF/encryption.xml' in names:
            enc = safe_xml(read('META-INF/encryption.xml'))
            for node in enc.iter():
                if local(node.tag) == 'CipherReference' and node.get('URI'):
                    encrypted.add(urllib.parse.unquote(node.get('URI')))
        parts, total = [], 0
        for item in spine:
            if item not in manifest:
                raise ValueError('EPUB reading order refers to a missing resource')
            href, media = manifest[item]
            if href in encrypted:
                raise ValueError('EPUB content is encrypted or DRM protected')
            if media not in ('application/xhtml+xml', 'text/html'):
                continue
            content = read(href)
            total += len(content)
            if total > MAX_TEXT_SIZE:
                raise ValueError('EPUB text exceeds the safe size limit')
            parser = Content()
            if content.startswith((b'\xff\xfe', b'\xfe\xff')):
                decoded = content.decode('utf-16', errors='replace')
            else:
                decoded = content.decode('utf-8-sig', errors='replace')
            parser.feed(decoded)
            parser.close()
            parser.finish_section()
            for section_title, anchor, text, image_refs in parser.sections:
                location = href + ('#' + urllib.parse.quote(anchor, safe='') if anchor else '')
                images = []
                for reference in image_refs:
                    try:
                        image_name = resolve(href, reference)
                    except ValueError:
                        continue  # Do not access external URLs or paths outside the archive.
                    images.append(image_name)
                parts.append({'title': section_title, 'href': location, 'text': text, 'images': images})
        if not parts:
            raise ValueError('EPUB has no readable text; it may contain only images')
        print(json.dumps({'title': title, 'parts': parts}, ensure_ascii=False))


def image(path, name):
    # Read a single bounded archive member to stdout. No archive paths are written to disk.
    if name.startswith('/') or '..' in name.split('/') or '\\' in name:
        raise ValueError('unsafe EPUB image path')
    with zipfile.ZipFile(path) as book:
        members = book.infolist()
        if len(members) > MAX_ARCHIVE_MEMBERS:
            raise ValueError('EPUB contains too many archive members')
        found = [info for info in members if info.filename == name]
        if len(found) != 1:
            raise ValueError('EPUB image missing or duplicated')
        info = found[0]
        if info.flag_bits & 1 or info.file_size > MAX_MEMBER_SIZE:
            raise ValueError('EPUB image encrypted or too large')
        sys.stdout.buffer.write(book.read(info))


try:
    if len(sys.argv) == 4 and sys.argv[1] == '--image':
        image(sys.argv[2], sys.argv[3])
    else:
        main(sys.argv[1])
except (OSError, ValueError, KeyError, zipfile.BadZipFile, ET.ParseError) as exc:
    print(str(exc), file=sys.stderr)
    sys.exit(1)
