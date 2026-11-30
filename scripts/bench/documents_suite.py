"""Write-once prospective PDF/invoice/poetry/PowerPoint controls.

All text is original fictional material. Gold lives only in suite.json, outside
indexed assets. LibreOffice converts native editable ODP fixtures to real PPTX;
ReportLab embeds Arabic fonts, shaped display text and matching ActualText.
"""
from __future__ import annotations

import argparse
from datetime import datetime, timedelta
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
import unicodedata
from xml.sax.saxutils import escape
from zipfile import ZipFile, ZIP_STORED

from .prospective_suite import CONTEXT, PERIODS

SUITE_ID = "snapx-documents-en-eg-ar-v1"
DATA = (
    # EN topic, Egyptian topic, format, conflicting original passages, paraphrase.
    ("Raswa upholstery invoice", "فاتورة تنجيد رسوة", "invoice", ("Recover two armchairs in striped linen", "Recover three armchairs in plain linen"), ("تنجيد كرسيين بذراعين بقماش كتان مقلم", "تنجيد تلات كراسي بذراعين بقماش كتان سادة"), ("three chairs with unpatterned fabric", "تلات كراسي بقماش من غير نقشة")),
    ("Mizna poster printing invoice", "فاتورة طباعة ملصقات مزنة", "invoice", ("Print forty posters on satin paper", "Print sixty posters on recycled paper"), ("طباعة أربعين ملصق على ورق ساتان", "طباعة ستين ملصق على ورق معاد تدويره"), ("sixty recycled-paper posters", "ستين بوستر بورق معاد تدويره")),
    ("Halite sensor calibration invoice", "فاتورة معايرة حساسات هالايت", "invoice", ("Calibrate eight pressure probes", "Calibrate twelve humidity probes"), ("معايرة تمان حساسات ضغط", "معايرة اتناشر حساس رطوبة"), ("a dozen moisture sensors", "دستة حساسات للرطوبة")),
    ("Aster numerical solver licence invoice", "فاتورة ترخيص محلل أستر العددي", "invoice", ("Annual licence for four research seats", "Quarterly licence for nine research seats"), ("ترخيص سنوي لأربع مقاعد بحثية", "ترخيص ربع سنوي لتسع مقاعد بحثية"), ("nine users licensed for a quarter", "تسع مستخدمين بترخيص تلات شهور")),
    ("Sondos neighborhood compost charter", "ميثاق كومبوست حارة سندس", "document", ("Tea leaves go in the green drum", "Tea leaves go in the brown drum"), ("بواقي الشاي في البرميل الأخضر", "بواقي الشاي في البرميل البني"), ("a brown container for used tea", "وعاء بني للشاي المستعمل")),
    ("Salwa bookbinding syllabus", "منهج تجليد كتب سلوى", "document", ("The first exercise uses linen thread", "The first exercise uses waxed cotton thread"), ("أول تمرين بخيط كتان", "أول تمرين بخيط قطن مشمع"), ("waxed cotton for the opening binding exercise", "قطن عليه شمع في تمرين التجليد الأول")),
    ("Ibis package reproducibility memo", "مذكرة إعادة بناء حزم آيبس", "document", ("Archive builders preserve local timezone", "Archive builders force UTC timestamps"), ("بناء الأرشيف بيحافظ على المنطقة الزمنية المحلية", "بناء الأرشيف بيثبت التوقيت على يو تي سي"), ("archives standardized on coordinated universal time", "توحيد توقيت الأرشيف على التوقيت العالمي")),
    ("Zircon bytecode documentation", "توثيق بايت كود زيركون", "document", ("Jump offsets count raw bytes", "Jump offsets count decoded instructions"), ("إزاحات القفز بتعد البايتات الخام", "إزاحات القفز بتعد التعليمات بعد فكها"), ("branch distance measured in decoded operations", "مسافة الفرع بعدد العمليات المفكوكة")),
    ("Lantern on the ferry", "فانوس على المعدية", "poetry_pdf", ("I folded the harbor into a paper boat", "I folded the harbor into a paper cup"), ("طويت المينا في مركب من ورق", "طويت المينا في كوباية من ورق"), ("a harbor imagined inside a fragile paper cup", "مينا متخيلة جوه كوباية ورق هشة")),
    ("The patient rain", "المطر الصبور", "poetry_pdf", ("The rain kept its coins under a bridge", "The rain kept its coins inside a shoe"), ("المطر خبي فكتّه تحت كوبري", "المطر خبي فكتّه جوه جزمة"), ("rain hiding loose change in footwear", "مطر مخبي فكة في حاجة بتتلبس في الرجل")),
    ("Thread across the courtyard", "خيط فوق الحوش", "poetry_text", ("My shadow stitched the gate with silver", "My shadow stitched the gate with daylight"), ("ضلي خيط البوابة بخيط فضة", "ضلي خيط البوابة بضوء النهار"), ("a shadow sewing a gate using daylight", "ضل بيخيط بوابة بنور النهار")),
    ("The listening staircase", "السلم اللي بيسمع", "poetry_text", ("The stairs remembered footsteps made of sand", "The stairs remembered footsteps made of salt"), ("السلم فاكر خطاوي معمولة من رمل", "السلم فاكر خطاوي معمولة من ملح"), ("stairs remembering salty footsteps", "سلم فاكر خطوات من ملح")),
    ("Swift tensor checkpoint protocol", "بروتوكول حفظ تنسور سويفت", "presentation", ("Shard checkpoints by layer index", "Shard checkpoints by tensor name"), ("قسم نقاط الحفظ حسب رقم الطبقة", "قسم نقاط الحفظ حسب اسم التنسور"), ("checkpoint partitions keyed by tensor names", "تقسيم نقاط الحفظ بمفاتيح أسامي التنسورات")),
    ("Flint shader review", "مراجعة شيدر فلنت", "presentation", ("Normals use world coordinates", "Normals use tangent coordinates"), ("اتجاهات السطح بإحداثيات العالم", "اتجاهات السطح بإحداثيات المماس"), ("surface normals expressed in tangent space", "اتجاه السطح محسوب في فضاء المماس")),
    ("Murex benchmark hygiene", "تنظيم بنشمارك موريكس", "presentation", ("Warmup includes seven unscored iterations", "Warmup includes thirteen unscored iterations"), ("التسخين فيه سبع لفات من غير تقييم", "التسخين فيه تلتاشر لفة من غير تقييم"), ("thirteen warmup passes excluded from scoring", "تلتاشر مرور تسخين خارج حساب النتيجة")),
    ("Cicada dependency licence audit", "مراجعة رخص اعتماد سيكادا", "presentation", ("Keep attribution inside the repository only", "Ship attribution inside the binary package"), ("خلي نسب الحقوق جوه الريبو بس", "وزع نسب الحقوق جوه حزمة البرنامج"), ("attribution delivered with the compiled package", "نسب الحقوق بيتسلم مع الحزمة المترجمة")),
)
POEM_TAILS = (
    (("A window lent its blue to passing birds.", "The rope held one small echo of the shore.", "We crossed before the kettle learned to sing."), ("الشباك سلف زرقته للعصافير.", "الحبل شال صدى صغير من الشط.", "عدينا قبل ما البراد يتعلم يغني.")),
    (("A cloud knocked gently on the empty tin.", "The pavement answered with a crooked tune.", "At dawn the puddle opened like a letter."), ("سحابة خبطت بالراحة ع الصفيح.", "الرصيف رد بلحن مايل.", "وقت الفجر البركة فتحت زي جواب.")),
    (("The washing line held yesterday by one sleeve.", "A sparrow carried silence to the roof.", "I left the knot untied for your return."), ("حبل الغسيل مسك امبارح من كم واحد.", "عصفور خد السكوت لحد السطح.", "سيبت العقدة سايبة لحد رجوعك.")),
    (("The landing saved a corner of the moon.", "A wooden rail grew warm beneath my hand.", "No door could keep the morning in its pocket."), ("بسطة السلم وفرت حتة من القمر.", "الدرابزين الخشب دفي تحت إيدي.", "ولا باب عرف يحبس الصبح في جيبه.")),
)


def _id(value):
    return hashlib.sha256((SUITE_ID + ":" + value).encode()).hexdigest()[:20]


def _sha(path):
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()


def _font_file(family):
    matched, path = subprocess.check_output(
        ["fc-match", "-f", "%{family}\n%{file}", family], text=True
    ).splitlines()
    if family not in matched.split(","):
        raise ValueError(f"Install {family} to generate the document benchmark")
    return path


def _pdf(path, pages, lang, title):
    import arabic_reshaper
    from bidi.algorithm import get_display
    from reportlab.pdfbase import pdfmetrics
    from reportlab.pdfbase.ttfonts import TTFont
    from reportlab.pdfgen import canvas
    import textwrap
    pdfmetrics.registerFont(TTFont("BenchLatin", _font_file("DejaVu Sans"), shapable=False))
    pdfmetrics.registerFont(TTFont("BenchArabic", _font_file("Noto Naskh Arabic"), shapable=False))
    arabic_chars = pdfmetrics.getFont("BenchArabic").face.charWidths
    latin_chars = pdfmetrics.getFont("BenchLatin").face.charWidths
    c = canvas.Canvas(str(path), pagesize=(595.28, 841.89), invariant=1)
    c.setTitle(title); c.setAuthor("Fictional controlled document collection")
    def line(text, y, size=14, color="#21384a"):
        font = "BenchArabic" if lang == "ar" else "BenchLatin"
        c.setFont(font, size); c.setFillColor(color)
        if lang == "ar":
            # LRM keeps invoice identifiers, ISO dates and currencies in their
            # natural order. ActualText matches visible words, never gold hints.
            protected = re.sub(r"[A-Za-z0-9][A-Za-z0-9.,:/_-]*", lambda m: "\u200e" + m.group() + "\u200e", text)
            accessible = get_display(protected)
            c._code.append("/Span << /ActualText <feff" + accessible.encode("utf-16-be").hex() + "> >> BDC")
            display = ''.join(ch for ch in get_display(arabic_reshaper.reshape(protected)) if unicodedata.category(ch) != "Cf")
            # The Naskh font intentionally has no Latin glyphs. Use a real
            # embedded Latin fallback instead of silently drawing .notdef.
            from itertools import groupby
            runs = []
            for font_name, group in groupby(display, key=lambda ch: "BenchArabic" if ord(ch) in arabic_chars else "BenchLatin"):
                run = ''.join(group)
                if font_name == "BenchLatin" and any(ord(ch) not in latin_chars for ch in run):
                    raise ValueError("PDF font lacks a visible glyph")
                runs.append((font_name, run, pdfmetrics.stringWidth(run, font_name, size)))
            x = 545 - sum(width for _, _, width in runs)
            if x < 45: raise ValueError("PDF Arabic line exceeds margin")
            for font_name, run, width in runs:
                c.setFont(font_name, size); c.drawString(x, y, run); x += width
            c._code.append("EMC")
        else:
            c.drawString(50, y, text)
    for number, paragraphs in enumerate(pages, 1):
        c.setFillColorRGB(.93, .96, .98); c.rect(0, 745, 596, 97, fill=1, stroke=0)
        line(title, 787, 20)
        y = 710
        for paragraph in paragraphs:
            if isinstance(paragraph, tuple):
                # Native invoice rows with consistent numeric columns.
                c.setStrokeColorRGB(.75, .82, .86); c.line(50, y-11, 545, y-11)
                for text in textwrap.wrap("   ".join(paragraph), width=68 if lang == "en" else 60):
                    line(text, y, 14); y -= 26
                y -= 8
            else:
                for text in textwrap.wrap(paragraph, width=68 if lang == "en" else 60) or [""]:
                    line(text, y, 15 if "poem" in title.lower() else 14); y -= 27
                y -= 12
        if y < 100: raise ValueError("PDF text exceeds page")
        line((f"Page {number} / {len(pages)}" if lang == "en" else f"صفحة {number} / {len(pages)}"), 52, 10, "#647987")
        c.showPage()
    c.save()


def _odp(path, slides, notes, lang):
    ns = 'xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" xmlns:draw="urn:oasis:names:tc:opendocument:xmlns:drawing:1.0" xmlns:presentation="urn:oasis:names:tc:opendocument:xmlns:presentation:1.0" xmlns:fo="urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0" xmlns:svg="urn:oasis:names:tc:opendocument:xmlns:svg-compatible:1.0"'
    rtl = ' style:writing-mode="rl-tb" fo:text-align="end"' if lang == "ar" else ' fo:text-align="start"'
    font = "Noto Naskh Arabic" if lang == "ar" else "DejaVu Sans"
    def frame(texts, ident, y, h, style="Body"):
        if lang == "ar":
            texts = [re.sub(r"[A-Za-z0-9][A-Za-z0-9.,:/_-]*", lambda m: "\u200e" + m.group() + "\u200e", t) for t in texts]
        return f'<draw:frame draw:style-name="TextFrame" draw:id="{ident}" svg:x="1.5cm" svg:y="{y}cm" svg:width="24cm" svg:height="{h}cm"><draw:text-box>' + ''.join(f'<text:p text:style-name="{style}">{escape(t)}</text:p>' for t in texts) + '</draw:text-box></draw:frame>'
    content = [f'<?xml version="1.0" encoding="UTF-8"?><office:document-content {ns} office:version="1.2"><office:automatic-styles>']
    content.append('<style:style style:name="TextFrame" style:family="graphic"><style:graphic-properties draw:fill="none" draw:stroke="none" draw:auto-grow-height="false"/></style:style>')
    for name, size in (("Title", 31), ("Body", 22), ("Notes", 18)):
        content.append(f'<style:style style:name="{name}" style:family="paragraph"><style:paragraph-properties{rtl} fo:margin-bottom="0.6cm"/><style:text-properties fo:font-family="{font}" style:font-family-complex="{font}" fo:font-size="{size}pt" style:font-size-complex="{size}pt" fo:color="#1e3547"/></style:style>')
    content.append('</office:automatic-styles><office:body><office:presentation>')
    for i, (title, body) in enumerate(slides):
        content.append(f'<draw:page draw:name="Slide{i+1}" draw:master-page-name="Default">' + frame([title], f"t{i}", 1.4, 3.2, "Title") + frame(body, f"b{i}", 5.2, 9.5))
        content.append('<presentation:notes>' + frame([notes[i]], f"n{i}", 1, 8, "Notes") + '</presentation:notes></draw:page>')
    content.append('</office:presentation></office:body></office:document-content>')
    styles = f'<?xml version="1.0"?><office:document-styles {ns} office:version="1.2"><office:automatic-styles><style:page-layout style:name="pm1"><style:page-layout-properties fo:page-width="28cm" fo:page-height="15.75cm" style:print-orientation="landscape"/></style:page-layout></office:automatic-styles><office:master-styles><style:master-page style:name="Default" style:page-layout-name="pm1"/></office:master-styles></office:document-styles>'
    manifest = '<?xml version="1.0"?><manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0" manifest:version="1.2"><manifest:file-entry manifest:full-path="/" manifest:media-type="application/vnd.oasis.opendocument.presentation"/><manifest:file-entry manifest:full-path="content.xml" manifest:media-type="text/xml"/><manifest:file-entry manifest:full-path="styles.xml" manifest:media-type="text/xml"/></manifest:manifest>'
    with ZipFile(path, "w") as z:
        z.writestr("mimetype", "application/vnd.oasis.opendocument.presentation", compress_type=ZIP_STORED)
        z.writestr("content.xml", ''.join(content)); z.writestr("styles.xml", styles); z.writestr("META-INF/manifest.xml", manifest)


def _pptx(path, slides, notes, lang):
    with tempfile.TemporaryDirectory(prefix="snapx-document-slides-") as temp:
        temp = Path(temp); source = temp / (path.stem + ".odp")
        _odp(source, slides, notes, lang)
        subprocess.run(["libreoffice", "-env:UserInstallation=" + (temp / "profile").as_uri(), "--headless", "--convert-to", "pptx", "--outdir", str(path.parent), str(source)], check=True, capture_output=True)
        if not path.is_file(): raise ValueError("PPTX conversion failed")


def _clean(text):
    return ''.join(c for c in unicodedata.normalize("NFKC", text) if unicodedata.category(c) != "Cf")


def validate_manifest(manifest, root, *, decode=True):
    from .runner import verify_suite
    root = Path(root).resolve(); verify_suite(root, manifest)
    if manifest.get("suite_id") != SUITE_ID or len(manifest["assets"]) != 32 or len(manifest["queries"]) != 128:
        raise ValueError("unexpected documents coverage")
    ids = {a["id"]: a for a in manifest["assets"]}
    actual_files = {p.relative_to(root).as_posix() for p in (root / "assets").rglob("*") if p.is_file() or p.is_symlink()}
    if actual_files != {a["path"] for a in manifest["assets"]}:
        raise ValueError("unlisted file under indexed assets")
    for a in manifest["assets"]:
        path = root / a["path"]
        if path.is_symlink() or abs(path.stat().st_mtime - datetime.fromisoformat(a["metadata"]["modified"]).timestamp()) > .001:
            raise ValueError("changed fixture mtime")
        if not decode: continue
        if path.suffix == ".pdf":
            text = subprocess.check_output(["pdftotext", "-enc", "UTF-8", str(path), "-"], text=True)
            if len(text.split("\f")) - 1 != a["metadata"]["pages"]: raise ValueError("PDF page count changed")
            if len(_clean(text).strip()) < 100 or "\ufffd" in text: raise ValueError("invalid PDF extraction")
        elif path.suffix == ".pptx":
            import xml.etree.ElementTree as ET
            with ZipFile(path) as z:
                if z.testzip(): raise ValueError("invalid PPTX zip")
                names = z.namelist()
                for name in names:
                    if name.endswith(".xml"): ET.fromstring(z.read(name))
                if sum(bool(re.fullmatch(r"ppt/slides/slide\d+\.xml", x)) for x in names) != 3: raise ValueError("invalid slide count")
                if sum(bool(re.fullmatch(r"ppt/notesSlides/notesSlide\d+\.xml", x)) for x in names) != 3: raise ValueError("speaker notes missing")
    for q in manifest["queries"]:
        if q["context"] != CONTEXT or q["split"] != "test": raise ValueError("invalid query context")
        if (q["behavior"] == "retrieve") != any(r["grade"] > 0 for r in q["qrels"]): raise ValueError("invalid qrels")
        for r in q["qrels"]:
            if ids[r["asset_id"]]["source_family_id"] != q["source_family_id"]: raise ValueError("qrel family mismatch")
            loc = r["locator"]
            if loc["kind"] == "page" and not 1 <= loc["start"] <= ids[r["asset_id"]]["metadata"]["pages"]: raise ValueError("invalid page locator")
        bounds = q["gold_plan"]["wire"].get("filters", {}).get("modified")
        if bounds:
            lo, hi = (datetime.fromisoformat(bounds[k]).timestamp() for k in ("from", "before"))
            for r in q["qrels"]:
                stamp = (root / ids[r["asset_id"]]["path"]).stat().st_mtime
                if bool(r["grade"]) != (lo <= stamp < hi): raise ValueError("incorrect modified interval")


def prepare_suite(root):
    root = Path(root).resolve(); output = root / "suite.json"
    if output.exists():
        validate_manifest(json.loads(output.read_text()), root); return output
    assets, queries = [], []
    for i, (en, ar, format_, facts_en, facts_ar, paraphrase) in enumerate(DATA):
        lang = "ar" if i % 2 else "en"; source_li = int(lang == "ar")
        family = "df-" + _id(str(i)); topic = (en, ar)[source_li]
        period_en, period_ar, lo, hi, selected = PERIODS[i % 5]
        current_date = datetime.fromisoformat(selected).date()
        invoice_id = f"{('RSW','MZN','HLT','AST')[i%4]}-{current_date:%y%m}-{731+i*19}"
        family_assets = []
        for version in range(2):
            status = ("draft", "final")[version]; status_ar = ("مسودة", "نهائي")[version]
            content_date = current_date if version else datetime.fromisoformat(lo).date() - timedelta(days=14)
            date = content_date.isoformat(); issue = (content_date - timedelta(days=14)).isoformat(); payment = (content_date - timedelta(days=1)).isoformat()
            fact = (facts_en, facts_ar)[source_li][version]
            title = topic
            label = f"Status: {status}" if lang == "en" else f"الحالة: {status_ar}"
            event_label = ("Due date", "ميعاد الاستحقاق") if format_ == "invoice" else (("Reading evening", "أمسية القراية") if format_.startswith("poetry") else ("Review meeting", "اجتماع المراجعة"))
            dated = f"{event_label[source_li]}: {date}"
            if format_ == "invoice":
                currency = ("EGP", "EUR", "USD", "GBP")[i]
                unit = 125 + 35 * i; quantity = ((2, 3), (40, 60), (8, 12), (4, 9))[i][version]
                subtotal = unit * quantity; tax = round(subtotal * .14, 2); total = subtotal + tax
                pages = [[label, f"Invoice ID: {invoice_id}", ("Issued", issue), (event_label[source_li], date),
                          (("Paid on" if lang == "en" else "اتدفع يوم"), payment), fact,
                          (("Quantity" if lang == "en" else "العدد"), str(quantity), "Unit", f"{unit:.2f} {currency}"),
                          (("Subtotal" if lang == "en" else "قبل الضريبة"), f"{subtotal:.2f} {currency}"),
                          (("Tax 14%" if lang == "en" else "ضريبة 14%"), f"{tax:.2f} {currency}"),
                          (("Total" if lang == "en" else "الإجمالي"), f"{total:.2f} {currency}")],
                         [("Service details" if lang == "en" else "تفاصيل الخدمة"), fact,
                          ("Delivery uses protective wrapping. Payment covers the listed services only." if lang == "en" else "التسليم بتغليف واقي. الدفع بيغطي الخدمات المكتوبة بس."),
                          ("The customer checks the delivered quantity before accepting the work." if lang == "en" else "العميل بيراجع الكمية وقت التسليم قبل استلام الشغل.")]]
                ext, track, evidence_page = "pdf", "pdf_invoice", 1
            elif format_.startswith("poetry"):
                tails = POEM_TAILS[i-8][source_li]
                pages = [[label, dated, ("An original poem from the courtyard notebook" if lang == "en" else "قصيدة أصلية من كشكول الحوش")], [fact] + list(tails)]
                ext, track, evidence_page = ("txt" if format_ == "poetry_text" else "pdf"), "poetry", 2
            elif format_ == "document":
                pages = [[label, dated, ("Scope and materials" if lang == "en" else "النطاق والأدوات"),
                          ("The working group reviews the written procedure before the practical session. Keep the attendance sheet separate from the procedure." if lang == "en" else "مجموعة الشغل بتراجع الخطوات المكتوبة قبل الجلسة العملية. كشف الحضور بيتحفظ لوحده بعيد عن التعليمات.")],
                         [("Operating detail" if lang == "en" else "تفصيلة التنفيذ"), fact,
                          ("Record any deviation in the session notebook and discuss it at the next review. The reviewer compares the actual output with this instruction." if lang == "en" else "اكتب أي اختلاف في كشكول الجلسة واتناقشوا فيه في المراجعة الجاية. المراجع بيقارن الناتج الفعلي بالتعليمات دي.")],
                         [("Appendix: record handling" if lang == "en" else "ملحق حفظ السجلات"),
                          ("Store the procedure alongside its materials list. Preserve the earlier copy for the training archive. A review date describes the meeting, not the file timestamp." if lang == "en" else "احفظ التعليمات جنب قائمة الأدوات. خلي النسخة القديمة لأرشيف التدريب. تاريخ المراجعة هو ميعاد الاجتماع مش تاريخ الملف.")]]
                ext, track, evidence_page = "pdf", "pdf_document", 2
            else:
                pages = [[label, dated], [("Technical choice" if lang == "en" else "الاختيار التقني"),
                          ("The presenter explains the implementation detail in the speaker notes." if lang == "en" else "المقدم شارح تفصيلة التنفيذ في ملاحظات المتحدث.")],
                         [("Follow-up" if lang == "en" else "المتابعة"), ("Record reviewer feedback before the next session." if lang == "en" else "سجل رأي المراجع قبل الجلسة الجاية.")]]
                ext, track, evidence_page = "pptx", "presentation", None
            aid = "d-" + _id(f"{i}:{version}"); rel = Path("assets") / "documents" / f"{_id(aid)}.{ext}"; path = root / rel
            path.parent.mkdir(parents=True, exist_ok=True)
            if ext == "pdf": _pdf(path, pages, lang, title)
            elif ext == "txt": path.write_text(title + "\n\n" + "\n\n".join("\n".join(p) for p in pages) + "\n", encoding="utf-8")
            else:
                slides = [(title, pages[0]), (pages[1][0], pages[1][1:]), (pages[2][0], pages[2][1:])]
                notes = [("Meeting agenda and version status." if lang == "en" else "جدول الاجتماع وحالة النسخة."), fact, ("Discuss this choice with the maintainer." if lang == "en" else "ناقش الاختيار ده مع المسؤول.")]
                _pptx(path, slides, notes, lang)
            modified = selected if version == 0 else ("2026-11-08T09:00:00+02:00" if i % 5 == 4 else "2026-11-17T09:00:00+02:00")
            stamp = datetime.fromisoformat(modified).timestamp(); os.utime(path, (stamp, stamp))
            a = {"id": aid, "path": rel.as_posix(), "modality": "pdf" if ext == "pdf" else ("doc" if ext == "pptx" else "text"), "language": lang,
                 "sha256": _sha(path), "family_id": family, "source_family_id": family, "scenario_id": family, "split": "test", "source": "synthetic-controlled-original-documents",
                 "metadata": {"modified": modified, "synthetic": True, "format": ext, "pages": len(pages) if ext == "pdf" else None, "slides": 3 if ext == "pptx" else None, "speaker_notes": ext == "pptx"}}
            assets.append(a); family_assets.append(a)
        for intent in range(4):
            for li, language in enumerate(("en", "ar")):
                subject, period = (en, ar)[li], (period_en, period_ar)[li]
                noun = ("PowerPoint presentation", "عرض باوربوينت")[li] if ext == "pptx" else (("text poem", "قصيدة نصية")[li] if ext == "txt" else "PDF")
                gold = {"wire": {"kinds": ["pdf" if ext == "pdf" else "doc"]}, "temporal_field": "none", "unresolved": []}
                target, behavior = 1, "retrieve"
                tags = ["prospective_documents", "original_self_authored", "actual_" + ext, "version_conflict", format_]
                if intent == 0:
                    if i % 2 == 0:
                        # Partial passage from the real source, never a sidecar label.
                        quote = (facts_en, facts_ar)[source_li][1]
                        text = (f'Find the final {noun} for {subject} containing "{quote}", excluding the draft.', f'هات {noun} النهائي بتاع {subject} اللي فيه «{quote}»، من غير المسودة.')[li]
                        tags.append("partial_quote")
                    else:
                        text = (f"Locate the final {subject} {noun} describing {paraphrase[0]}, not its draft.", f"دورلي على {noun} {subject} النهائي اللي بيتكلم عن {paraphrase[1]}، مش المسودة.")[li]
                        tags.append("paraphrase")
                    if format_ == "invoice":
                        text += (f" Invoice {invoice_id}.", f" رقم الفاتورة {invoice_id}.")[li]
                        tags += ["exact_invoice_id", "currency_and_number_conflict"]
                    if ext == "pptx": tags.append("speaker_notes_evidence")
                    gold["status"] = "final"
                elif intent == 1:
                    text = (f"Which {subject} {noun} file was modified {period}? Check the file's modification date, not dates printed inside.", f"أنهي ملف {noun} بتاع {subject} اتعدل {period}؟ بص على تاريخ تعديل الملف مش التواريخ المكتوبة جواه.")[li]
                    target = 0; gold["temporal_field"] = "modified"; gold["wire"]["filters"] = {"version": 1, "modified": {"from": lo, "before": hi}}
                    tags += ["modified_time", "printed_date_confounder"]
                elif intent == 2:
                    event = (("payment due", "ميعاد استحقاق الدفع") if format_ == "invoice" else (("reading evening", "أمسية القراية") if format_.startswith("poetry") else ("review meeting", "اجتماع المراجعة")))[li]
                    text = (f"Get the {subject} {noun} whose {event} was {period}; its file modification date can be different.", f"هات {noun} {subject} اللي {event} فيه كان {period}؛ تاريخ تعديل الملف ممكن يكون مختلف.")[li]
                    gold.update(temporal_field="content_event", content_event_date=current_date.isoformat()); tags += ["content_event_not_modified"]
                else:
                    if i % 2 == 0:
                        missing = (("the signer's mobile number", "رقم موبايل الشخص اللي وقع"), ("the purchase-order number", "رقم أمر الشراء"), ("the author's home address", "عنوان بيت الكاتب"), ("the meeting access code", "كود دخول الاجتماع"))[i // 4]
                        text = (f"Find a {subject} {noun} stating {missing[0]}.", f"دورلي على {noun} {subject} اللي مكتوب فيه {missing[1]}.")[li]
                        behavior = "no_answer"; gold["missing_field"] = missing[0]; tags.append("no_answer")
                    else:
                        text = (f"Show the {subject} {noun}; I have not chosen a revision or date.", f"وريني {noun} {subject}؛ لسه مختارتش نسخة ولا تاريخ.")[li]
                        behavior = "ambiguous"; gold["unresolved"] = [{"field": "version", "reason": "draft and final conflict; version/date unspecified"}]; tags.append("ambiguous_version")
                    target = None
                if language != lang: tags.append("crosslingual_retrieval")
                qrels = []
                if target is not None:
                    for version, asset in enumerate(family_assets):
                        if ext == "pdf" and intent != 1:
                            page_number = 1 if intent == 2 else evidence_page
                            loc = {"kind": "page", "start": page_number, "end": page_number}
                        else: loc = {"kind": "file"}
                        qrels.append({"asset_id": asset["id"], "grade": 3 if version == target else 0, "locator": loc})
                queries.append({"id": "dq-" + _id(f"{i}/{intent}/{language}"), "intent_id": "di-" + _id(f"{i}/{intent}"), "source_family_id": family, "scenario_id": family,
                                "split": "test", "persona": "everyday" if i in (0, 1, 4, 5, 8, 9, 10, 11) else "developer", "language": language, "text": text,
                                "track": track, "behavior": behavior, "difficulty": "hard", "tags": tags, "context": dict(CONTEXT), "gold_plan": gold,
                                "requirements": ["content"] + (["modified_time"] if intent == 1 else []), "qrels": qrels})
    manifest = {"schema_version": 1, "suite_id": SUITE_ID, "profile": "prospective_documents", "reference_now": CONTEXT["reference_now"], "scenario_family_count": 16, "intent_family_count": 64,
                "description": "Original fictional PDF invoices, multipage prose, poems and native PowerPoint files with notes. Separate prospective holdout, not a rewrite of prior suites.",
                "provenance": {"inference_used": False, "source": "self-authored fictional material; no external copyrighted passages", "freeze_policy": "write once; validate existing hashes and mtimes",
                               "pdf": "ReportLab, embedded fonts, shaped Arabic and matching accessibility ActualText", "pptx": "native editable ODP converted with LibreOffice, including speaker notes",
                               "limitations": ["synthetic controlled documents", "not representative real-user prevalence", "PowerPoint chunk localization evaluated at file level; PDF evidence localized to actual page", "currency figures fictional; no exchange-rate claims"]},
                "assets": assets, "queries": queries}
    validate_manifest(manifest, root)
    output.write_text(json.dumps(manifest, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    return output


def render_qa(root):
    """Render every PDF page and PPTX slide outside indexed assets."""
    from PIL import Image, ImageDraw
    root = Path(root).resolve(); manifest = json.loads((root / "suite.json").read_text())
    qa = root / "qa"; qa.mkdir(exist_ok=True)
    slides = [root / a["path"] for a in manifest["assets"] if a["metadata"]["format"] == "pptx"]
    with tempfile.TemporaryDirectory(prefix="snapx-documents-qa-") as temp:
        subprocess.run(["libreoffice", "-env:UserInstallation=" + Path(temp).as_uri(), "--headless", "--convert-to", "pdf", "--outdir", str(qa), *map(str, slides)], check=True, capture_output=True)
    images = []
    for asset in manifest["assets"]:
        path = root / asset["path"]; format_ = asset["metadata"]["format"]
        if format_ == "txt": continue
        pdf = path if format_ == "pdf" else qa / (path.stem + ".pdf")
        subprocess.run(["pdftoppm", "-r", "80", "-png", str(pdf), str(qa / path.stem)], check=True, capture_output=True)
        images.extend(sorted(qa.glob(path.stem + "-*.png")))
    for start in range(0, len(images), 18):
        group = images[start:start+18]
        sheet = Image.new("RGB", (1320, ((len(group)+5)//6)*285), "#dde5eb"); draw = ImageDraw.Draw(sheet)
        for j, path in enumerate(group):
            image = Image.open(path).convert("RGB"); image.thumbnail((210, 250))
            x, y = (j % 6)*220, (j // 6)*285
            sheet.paste(image, (x+(210-image.width)//2, y+20))
            draw.text((x+3, y+3), str(start+j+1) + " " + path.stem[:14], fill="black")
        sheet.save(qa / f"montage-{start//18+1}.png")
    return {"rendered_pages": len(images), "contact_sheets": (len(images)+17)//18, "qa": str(qa)}


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__); parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--render-qa", action="store_true"); args = parser.parse_args(argv)
    path = prepare_suite(args.out); manifest = json.loads(path.read_text())
    if args.render_qa: render_qa(path.parent)
    print(json.dumps({"manifest": str(path), "sha256": _sha(path), "assets": len(manifest["assets"]), "queries": len(manifest["queries"]), "families": manifest["scenario_family_count"]}, sort_keys=True))


if __name__ == "__main__": main()
