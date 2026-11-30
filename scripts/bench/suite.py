"""Reproducible synthetic bilingual corpus for Snapx.

The corpus is controlled and is not representative of real-world speech,
photographs, video or document collections. Gold judgments live in suite.json,
outside assets/. Requires Pillow with RAQM, Noto Sans fonts, espeak-ng and ffmpeg.
"""
from __future__ import annotations

import hashlib
import json
import os
from pathlib import Path
import subprocess
import tempfile
import textwrap

from PIL import Image, ImageDraw, ImageFont, features

try:
    from .content import RECORDS
except ImportError:
    from content import RECORDS

TRACKS = ("text", "image", "audio", "video", "mixed")
REFERENCE_TIME = "2024-01-15T12:00:00Z"
NO_ANSWER = {
    3: ("What is the street address of the community garden?", "ما عنوان الشارع للحديقة المجتمعية؟"),
    15: ("What brand of thermometer did the weather station use?", "ما ماركة ميزان الحرارة الذي استخدمته المحطة؟"),
    23: ("What was the original creation date of the pharmacy schedule document?", "ما تاريخ الإنشاء الأصلي لمستند مواعيد الصيدلية؟"),
    27: ("What is the bicycle race registration fee?", "كم تبلغ رسوم التسجيل في سباق الدراجات؟"),
    39: ("What is the last bus driver's name?", "ما اسم سائق آخر حافلة؟"),
    51: ("How much does the astronomy society trip cost?", "ما تكلفة رحلة جمعية الفلك؟"),
    63: ("Who will drive the vehicle for the farm visit?", "من سيقود مركبة زيارة المزرعة؟"),
    75: ("How heavy is the florist parcel?", "كم يزن طرد بائع الزهور؟"),
    87: ("On which street is the lantern parade?", "في أي شارع يقام موكب الفوانيس؟"),
    99: ("What is the storytellers' meeting agenda?", "ما جدول اجتماع الحكواتية؟"),
    111: ("How many cages does the bird shelter need?", "كم قفصاً يحتاج مأوى الطيور؟"),
    123: ("What is the archaeologist's name?", "ما اسم عالم الآثار؟"),
    135: ("On what date is the postponed science tour?", "في أي تاريخ ستقام جولة العلوم المؤجلة؟"),
    147: ("Where was the quartz specimen collected?", "من أين جُمعت عينة الكوارتز؟"),
    159: ("What is Tarek's phone number?", "ما رقم هاتف طارق؟"),
    171: ("What brand is the water cooler?", "ما ماركة مبرد المياه؟"),
    183: ("How many lanterns are on display?", "كم فانوساً في العرض؟"),
    195: ("What equipment will be used in the canal cleanup?", "ما المعدات المستخدمة لتنظيف القناة؟"),
    207: ("How many pages are in the concert program?", "كم صفحة في برنامج الحفل؟"),
    219: ("How much olive oil did the press produce?", "كم كمية زيت الزيتون التي أنتجتها المعصرة؟"),
    231: ("What is the workshop oven's exact temperature?", "ما درجة حرارة فرن الورشة بالتحديد؟"),
}
PREFIX = {
    "text": ("Find the document: ", "اعثر على المستند: "),
    "image": ("Find the screenshot: ", "اعثر على لقطة الشاشة: "),
    "audio": ("Find the audio recording: ", "اعثر على التسجيل الصوتي: "),
    "video": ("Find the silent video showing: ", "اعثر على الفيديو الصامت الذي يعرض: "),
    "mixed": ("Find the document and screenshot about: ", "اعثر على المستند ولقطة الشاشة عن: "),
}


def _run(*args: str) -> None:
    subprocess.run(args, check=True, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)


def _hash(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def _image(path: Path, content: str, lang: str, n: int) -> None:
    # A simulated application screen, not a photographic image. RAQM handles Arabic shaping.
    img = Image.new("RGB", (1280, 720), "#eef2f7")
    d = ImageDraw.Draw(img)
    d.rectangle((0, 0, 1280, 80), fill="#18344e")
    d.ellipse((30, 28, 54, 52), fill="#f9bb48")
    d.rounded_rectangle((80, 140, 1200, 580), radius=20, fill="white", outline="#c3d1dc", width=3)
    fontfile = "/usr/share/fonts/noto/NotoSansArabic-Regular.ttf" if lang == "ar" else "/usr/share/fonts/TTF/DejaVuSans.ttf"
    if not Path(fontfile).exists():
        fontfile = subprocess.check_output(["fc-match", "-f", "%{file}", "Noto Sans Arabic" if lang == "ar" else "DejaVu Sans"], text=True)
    font = ImageFont.truetype(fontfile, 42, layout_engine=ImageFont.Layout.RAQM)
    lines = textwrap.wrap(content, width=38 if lang == "en" else 35)
    for j, line in enumerate(lines):
        if lang == "ar":
            d.text((1130, 225 + j * 80), line, font=font, fill="#172d40", direction="rtl", anchor="ra", language="ar")
        else:
            d.text((150, 225 + j * 80), line, font=font, fill="#172d40")
    # Decorative graphics are nonsemantic; no answer or filename appears in metadata.
    d.rectangle((150, 480, 150 + (n % 5 + 1) * 95, 500), fill="#43a398")
    img.save(path, optimize=False)


def validate_manifest(manifest: dict, root: Path, *, verify_files: bool = True) -> None:
    """Raise ValueError on broken references, missing files, hashes or coverage."""
    assets, queries = manifest["assets"], manifest["queries"]
    ids = {a["id"] for a in assets}
    if len(ids) != len(assets) or len({q["id"] for q in queries}) != len(queries):
        raise ValueError("duplicate asset or query IDs")
    if {q["track"] for q in queries} != set(TRACKS) or {q["language"] for q in queries} != {"en", "ar"}:
        raise ValueError("missing track or language")
    for a in assets:
        p = Path(a["path"])
        if p.is_absolute() or ".." in p.parts or not p.parts or p.parts[0] != "assets":
            raise ValueError(f"unsafe asset path: {p}")
        if verify_files and (not (root / p).is_file() or _hash(root / p) != a["sha256"]):
            raise ValueError(f"missing or changed asset: {p}")
    for q in queries:
        if q["behavior"] == "retrieve" and not q["qrels"]:
            raise ValueError(f"missing qrels: {q['id']}")
        if q["behavior"] == "no_answer" and q["qrels"]:
            raise ValueError(f"no-answer has positive qrels: {q['id']}")
        if any(r["asset_id"] not in ids or r["grade"] not in (0, 1, 2, 3) for r in q["qrels"]):
            raise ValueError(f"invalid qrels: {q['id']}")
    pairs = {}
    for q in queries:
        pairs.setdefault(q["intent_id"], []).append(q)
    source_families = set()
    for intent, pair in pairs.items():
        if len(pair) != 2 or {q["language"] for q in pair} != {"en", "ar"}:
            raise ValueError(f"intent lacks a bilingual pair: {intent}")
        sources = {q.get("source_family_id") for q in pair}
        if len(sources) != 1 or None in sources or not source_families.isdisjoint(sources):
            raise ValueError(f"source family is shared or inconsistent: {intent}")
        source_families.update(sources)
    expected = 40 if manifest["profile"] == "smoke" else 480
    if len(queries) != expected or len({q["intent_id"] for q in queries}) != expected // 2:
        raise ValueError("incorrect intent/query count")


def prepare_suite(root: Path, profile: str = "full") -> Path:
    root = Path(root).resolve()
    if profile not in ("smoke", "full"):
        raise ValueError("profile must be smoke or full")
    if not features.check("raqm"):
        raise RuntimeError("Pillow must support RAQM for Arabic text")
    if len(RECORDS) != 240:
        raise ValueError("expected 240 bilingual source records")
    previous_path = root / "suite.json"
    previous = json.loads(previous_path.read_text(encoding="utf-8")) if previous_path.exists() else None
    if previous is not None:
        if previous.get("suite_id") != "snapx-en-ar-v1":
            raise ValueError("refusing to replace an unrelated suite")
        validate_manifest(previous, root)
    selected = {track: list(range(i * 48, i * 48 + (48 if profile == "full" else 4))) for i, track in enumerate(TRACKS)}
    needed = sorted({i for indexes in selected.values() for i in indexes})
    assets, queries = [], []
    (root / "assets" / "Screenshots").mkdir(parents=True, exist_ok=True)
    by_key = {}
    for i in needed:
        track_for_source = TRACKS[i // 48]
        source_modalities = ("text", "image") if track_for_source == "mixed" else (track_for_source,)
        for language_idx, lang in enumerate(("en", "ar")):
            statement = RECORDS[i][language_idx]
            for modality in source_modalities:
                ext = {"text": "txt", "image": "png", "audio": "wav", "video": "mp4"}[modality]
                aid = f"a{i:03d}{lang[0]}{modality[0]}"
                rel = Path("assets") / ("Screenshots" if modality == "image" else "media") / f"{aid}.{ext}"
                path = root / rel
                path.parent.mkdir(parents=True, exist_ok=True)
                if modality == "text":
                    path.write_text(statement + "\n", encoding="utf-8")
                elif modality == "image":
                    _image(path, statement, lang, i)
                elif modality == "audio":
                    _run("espeak-ng", "-v", "en-us" if lang == "en" else "ar", "-s", "145", "-w", str(path), statement)
                else:
                    # The frame is temporary and never enters the indexed corpus.
                    with tempfile.TemporaryDirectory(prefix="snapx-bench-frame-") as tmp:
                        image_path = Path(tmp) / "frame.png"
                        _image(image_path, statement, lang, i)
                        _run("ffmpeg", "-hide_banner", "-loglevel", "error", "-y", "-loop", "1", "-i", str(image_path), "-t", "3", "-r", "1", "-vf", "scale=640:360", "-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p", "-an", str(path))
                os.utime(path, (1705320000, 1705320000))
                meta = {"synthetic": True, "reference_time": REFERENCE_TIME}
                if modality == "audio":
                    meta.update({"speech_engine": "espeak-ng", "voice": "en-us" if lang == "en" else "ar", "limitations": "synthetic speech; pronunciation may be imperfect"})
                if modality == "image":
                    meta["classification"] = "screenshot folder cue"
                if modality == "video":
                    meta.update({"silent": True, "duration_seconds": 3, "visual_content": "static simulated screen"})
                asset = {"id": aid, "path": rel.as_posix(), "modality": modality, "language": lang, "sha256": _hash(path), "family_id": f"source-{i:03d}", "source_family_id": f"source-{i:03d}", "source": "synthetic-controlled", "metadata": meta}
                assets.append(asset)
                by_key[i, lang, modality] = aid
    for track, indices in selected.items():
        for i in indices:
            for li, lang in enumerate(("en", "ar")):
                no_answer = i in NO_ANSWER
                question = NO_ANSWER[i][li] if no_answer else RECORDS[i][2 + li]
                modalities = ("text", "image") if track == "mixed" else (track,)
                qrels = [] if no_answer else [{"asset_id": by_key[i, content_lang, modality], "grade": 3, "locator": {"kind": "time", "start": 0.0, "end": 3.0} if modality == "video" else {"kind": "file"}} for modality in modalities for content_lang in ("en", "ar")]
                tags = ["synthetic-controlled", "bilingual", "cross_language", "no_answer" if no_answer else "answerable"]
                if i == 23: tags += ["metadata_unknown", "original_creation_date", "capability_required:document_metadata"]
                if track == "audio": tags += ["hearing_only", "synthetic_speech"]
                if track == "video": tags += ["visual_only", "silent_video", "static_screen"]
                if track == "image": tags += ["screenshot"]
                if track == "mixed": tags += ["multiple_modalities"]
                if i in (0, 1, 7, 9, 11, 15, 21, 29, 34, 38, 39, 42, 43, 47) or 84 <= i <= 95 or 180 <= i <= 191: tags += ["temporal_content"]
                if i in (0, 3, 5, 11, 16, 31, 36, 46): tags += ["negation_or_conflicting_number"]
                if lang == "ar": tags += ["arabic"]
                queries.append({"id": f"q-{track}-{i:03d}-{lang}", "intent_id": f"{track}-{i:03d}", "source_family_id": f"source-{i:03d}", "text": PREFIX[track][li] + question, "language": lang, "track": track, "behavior": "no_answer" if no_answer else "retrieve", "tags": tags, "context": {"modalities": list(modalities), "reference_time": REFERENCE_TIME}, "qrels": qrels})
    manifest = {"schema_version": 1, "suite_id": "snapx-en-ar-v1", "profile": profile, "source_family_count": len(needed), "intent_family_count": len(queries) // 2, "reference_time": REFERENCE_TIME, "description": "Controlled synthetic bilingual text, simulated screenshots, synthetic speech, and silent static-screen video; not a real-world representative dataset.", "assets": assets, "queries": queries}
    # Remove only old, verified suite-owned assets after changing profiles. Unrelated
    # files are never deleted. Refuse symlink escapes or externally changed assets.
    if previous:
        current_paths = {a["path"] for a in assets}
        for old in previous["assets"]:
            if old["path"] not in current_paths:
                old_path = root / old["path"]
                if old_path.is_symlink() or not old_path.resolve().is_relative_to(root):
                    raise ValueError(f"unsafe old asset: {old_path}")
                old_path.unlink()
    validate_manifest(manifest, root)
    output = root / "suite.json"
    output.write_text(json.dumps(manifest, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    return output
