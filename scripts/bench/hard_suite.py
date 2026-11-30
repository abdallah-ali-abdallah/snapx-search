"""Hard controlled, bilingual scenario suite with observable version conflicts.

Synthetic voices and simulated document/screens do not represent real users or
photographs. Scenario families, not individual queries, are the split unit.
"""
from __future__ import annotations

from datetime import datetime
import hashlib
import json
import os
from pathlib import Path
import subprocess
import tempfile
import textwrap

from PIL import Image, ImageDraw, ImageFont, features

from .hard_content import SCENARIOS

TRACKS = ("text", "image", "audio", "video", "mixed")
REFERENCE_NOW = "2026-11-17T12:00:00+02:00"
WEEK_FROM = "2026-11-09T00:00:00+02:00"
WEEK_BEFORE = "2026-11-16T00:00:00+02:00"
OLD_MTIME = "2026-11-12T10:00:00+02:00"
NEW_MTIME = "2026-11-16T10:00:00+02:00"

# Each variant preserves the same status/date constraints while sounding like a
# different request. These wrappers intentionally do not copy the answer fact.
FINAL_QUERIES = (
    ("Find the final version of {}, excluding the draft.", "هاتلي النسخة النهائية من {}، مش المسودة."),
    ("Where is the final {} record, not the earlier draft?", "فين النسخة النهائية من {}؟ مش المسودة القديمة."),
    ("I need the final {} update; leave out the draft.", "عايز آخر نسخة نهائية من {}، من غير المسودة."),
    ("Show me the completed {} copy rather than its draft.", "طلّعلي النسخة النهائية بتاعة {} بدل المسودة."),
    ("Locate the final {} file, not its draft version.", "دورلي على الملف النهائي بتاع {}، مش نسخة المسودة."),
    ("Get the final {} version and exclude the draft.", "محتاج النسخة الـ final من {}، من غير الـ draft."),
    ("Which file is the final {} update, as opposed to the draft?", "أنهي ملف فيه النسخة النهائية من {} بدل المسودة؟"),
    ("Find the final copy for {}; I don't want the draft.", "هات نسخة {} النهائية، مش عايز المسودة."),
)
WEEK_QUERIES = (
    ("Find the {} file modified last week, not the newer final copy.", "هاتلي ملف {} اللي اتعدل الأسبوع اللي فات، مش النسخة النهائية الأحدث."),
    ("Which {} file was modified last week, before the newer final version?", "أنهي ملف {} اتعدل الأسبوع اللي فات، قبل النسخة النهائية الأحدث؟"),
    ("Show me the older {} file modified last week, not the final copy.", "طلّعلي ملف {} القديم اللي اتعدل الأسبوع اللي فات، مش النهائي."),
    ("Get the {} version whose modification date was last week; exclude the newer final.", "عايز نسخة {} اللي تاريخ تعديلها الأسبوع اللي فات، من غير النسخة النهائية الأحدث."),
    ("Locate last week's modified {} file rather than the newer final version.", "دورلي على ملف {} اللي اتعدل الأسبوع اللي فات بدل النهائي الأحدث."),
    ("Find the {} copy modified last week, not the final version updated later.", "هات نسخة {} اللي اتعدلت الأسبوع اللي فات، مش النهائي اللي اتعدل بعدها."),
    ("I need the {} file with a modification date last week, excluding the newer final.", "محتاج ملف {} بتاريخ تعديل الأسبوع اللي فات، مش النسخة النهائية الجديدة."),
    ("Retrieve the {} file modified during last week, not the newer final file.", "رجّعلي ملف {} اللي اتعدل خلال الأسبوع اللي فات، مش الملف النهائي الأحدث."),
)
MISSING_QUERIES = (
    ("phone_number", "Find the final {} record containing a phone number.", "هات النسخة النهائية من {} اللي فيها رقم تليفون."),
    ("approval_signer", "Find the final {} record naming the person who signed it.", "هات النسخة النهائية من {} اللي فيها اسم الشخص اللي وقّع عليها."),
    ("document_password", "Find the final {} record specifying the document password.", "هات الملف النهائي بتاع {} اللي فيه باسورد المستند."),
    ("bank_account", "Find the final {} record containing a bank account number.", "دورلي على نسخة {} النهائية اللي مكتوب فيها رقم حساب بنكي."),
    ("checksum", "Find the final {} record containing its SHA-256 checksum.", "هات النسخة النهائية من {} اللي فيها قيمة SHA-256."),
    ("ticket_id", "Find the final {} record containing a ticket ID.", "فين نسخة {} النهائية اللي فيها رقم التذكرة المرجعي؟"),
    ("email_address", "Find the final {} record containing an email address.", "محتاج النسخة النهائية من {} اللي فيها عنوان إيميل."),
    ("passport_number", "Find the final {} record containing a passport number.", "هات ملف {} النهائي اللي مكتوب فيه رقم الباسبور."),
)


def _run(*args):
    subprocess.run(args, check=True, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)


def _sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def _draw(path, text, lang):
    img = Image.new("RGB", (1280, 720), "#edf2f7")
    d = ImageDraw.Draw(img)
    d.rectangle((0, 0, 1280, 75), fill="#203952")
    d.rounded_rectangle((65, 110, 1215, 650), 18, fill="white", outline="#bfcddb", width=3)
    font_path = subprocess.check_output(["fc-match", "-f", "%{file}", "Noto Sans Arabic" if lang == "ar" else "DejaVu Sans"], text=True)
    font = ImageFont.truetype(font_path, 34, layout_engine=ImageFont.Layout.RAQM)
    lines = []
    for paragraph in text.split('\n'):
        lines.extend(textwrap.wrap(paragraph, width=52 if lang == "en" else 48) or [""])
    if len(lines) > 8:
        raise ValueError("screen text does not fit")
    for i, line in enumerate(lines):
        if lang == "ar":
            d.text((1140, 145 + i * 58), line, font=font, fill="#162a3a", direction="rtl", anchor="ra", language="ar")
        else:
            d.text((130, 145 + i * 58), line, font=font, fill="#162a3a")
    img.save(path)


def _speech(path, text, lang):
    with tempfile.TemporaryDirectory(prefix="snapx-hard-speech-") as tmp:
        raw = str(Path(tmp) / "speech.wav")
        _run("espeak-ng", "-v", "ar" if lang == "ar" else "en-us", "-s", "165", "-w", raw, text)
        _run("ffmpeg", "-hide_banner", "-loglevel", "error", "-y", "-i", raw, "-af", "apad=whole_dur=8", str(path))


def _video(path, text, lang):
    with tempfile.TemporaryDirectory(prefix="snapx-hard-frame-") as tmp:
        frame = Path(tmp) / "screen.png"
        _draw(frame, text, lang)
        # First two seconds expose the document; the closing second changes screen.
        _run("ffmpeg", "-hide_banner", "-loglevel", "error", "-y", "-loop", "1", "-framerate", "2", "-i", str(frame),
             "-t", "3", "-vf", "scale=640:360,drawbox=x=0:y=0:w=iw:h=ih:color=0x203952:t=fill:enable='gte(t,2)'",
             "-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p", "-an", str(path))


def validate_manifest(manifest, root, *, verify_files=True):
    root = Path(root).resolve()
    if manifest.get("schema_version") != 1 or manifest.get("suite_id") != "snapx-hard-en-eg-ar-v2":
        raise ValueError("unrecognized suite")
    assets, queries = manifest["assets"], manifest["queries"]
    ids = {a["id"] for a in assets}
    if len(ids) != len(assets) or len({q["id"] for q in queries}) != len(queries):
        raise ValueError("duplicate IDs")
    scenarios = {}
    pairs = {}
    for a in assets:
        rel = Path(a["path"])
        if rel.is_absolute() or ".." in rel.parts or not rel.parts or rel.parts[0] != "assets":
            raise ValueError("unsafe asset path")
        if verify_files:
            p = root / rel
            if not p.is_file() or _sha(p) != a["sha256"]:
                raise ValueError(f"missing or changed asset {p}")
            expected_time = datetime.fromisoformat(a["metadata"]["modified"]).timestamp()
            if abs(p.stat().st_mtime - expected_time) > 1:
                raise ValueError(f"changed fixture mtime: {p}")
    for q in queries:
        scenarios.setdefault(q["scenario_id"], set()).add(q["split"])
        pairs.setdefault(q["intent_id"], []).append(q)
        if q["behavior"] == "retrieve" and not any(r["grade"] > 0 for r in q["qrels"]):
            raise ValueError("retrieval query has no positive")
        if q["behavior"] != "retrieve" and any(r["grade"] > 0 for r in q["qrels"]):
            raise ValueError("non-retrieval query has a positive")
        if any(r["asset_id"] not in ids or r["grade"] not in (0, 1, 2, 3) for r in q["qrels"]):
            raise ValueError("invalid qrel")
        if q["context"]["reference_now"] != REFERENCE_NOW:
            raise ValueError("wrong reference clock")
    if any(len(splits) != 1 for splits in scenarios.values()):
        raise ValueError("scenario leaks across tuning splits")
    if any(len(p) != 2 or {q["language"] for q in p} != {"en", "ar"} for p in pairs.values()):
        raise ValueError("incomplete language pair")
    expected = 120 if manifest["profile"] == "smoke" else 480
    if len(queries) != expected or len(pairs) != expected // 2 or len(scenarios) != expected // 4 // 2:
        raise ValueError("unexpected coverage")


def prepare_suite(root: Path, profile: str = "full") -> Path:
    root = Path(root).resolve()
    if profile not in ("smoke", "full"):
        raise ValueError("profile must be smoke or full")
    if not features.check("raqm"):
        raise RuntimeError("Pillow with RAQM is required")
    previous_path = root / "suite.json"
    previous = json.loads(previous_path.read_text(encoding="utf-8")) if previous_path.exists() else None
    if previous:
        validate_manifest(previous, root)
    indices = [i for i in range(60) if profile == "full" or i % 12 < 3]
    assets, queries, lookup = [], [], {}
    for i in indices:
        subject_en, subject_ar, old_en, old_ar, final_en, final_ar = SCENARIOS[i]
        track = TRACKS[i // 12]
        split = ("dev", "validation", "test")[i % 3]
        scenario_id = f"scenario-{i:03d}"
        persona = "developer" if i >= 36 else "everyday"
        for status in ("draft", "final"):
            for li, lang in enumerate(("en", "ar")):
                subject = (subject_en, subject_ar)[li]
                fact = ((old_en, old_ar) if status == "draft" else (final_en, final_ar))[li]
                label = (("DRAFT", "مسودة") if status == "draft" else ("FINAL", "نهائي"))[li]
                # This literal phrase deliberately appears in both versions, while the
                # actual modification dates differ and are the ground truth for Q1.
                notice = ("Context mentions last week; check the file's modified date.", "الملاحظة بتذكر الأسبوع اللي فات؛ راجع تاريخ تعديل الملف.")[li]
                content = f"{label}: {subject}\n{fact}.\n{notice}"
                modality = ("text" if status == "draft" else "image") if track == "mixed" else track
                ext = {"text": "txt", "image": "png", "audio": "wav", "video": "mp4"}[modality]
                aid = f"h{i * 4 + (0 if status == 'draft' else 2) + li:04d}"
                rel = Path("assets") / ("Screenshots" if modality == "image" else "media") / f"{aid}.{ext}"
                path = root / rel
                path.parent.mkdir(parents=True, exist_ok=True)
                if modality == "text":
                    path.write_text(content + "\n", encoding="utf-8")
                elif modality == "image":
                    _draw(path, content, lang)
                elif modality == "audio":
                    _speech(path, content.replace('\n', '. '), lang)
                else:
                    _video(path, content, lang)
                modified = OLD_MTIME if status == "draft" else NEW_MTIME
                stamp = datetime.fromisoformat(modified).timestamp()
                os.utime(path, (stamp, stamp))
                metadata = {"modified": modified, "status": status, "scenario_id": scenario_id, "synthetic": True}
                if modality == "audio": metadata.update({"speech_engine": "espeak-ng", "voice": "ar" if lang == "ar" else "en-us", "limitations": "synthetic speech; Egyptian Arabic pronunciation is imperfect"})
                if modality == "video": metadata.update({"silent": True, "duration_seconds": 3, "visual_content_end": 2})
                if modality == "image": metadata["classification"] = "screenshot folder cue"
                a = {"id": aid, "path": rel.as_posix(), "modality": modality, "language": lang,
                     "sha256": _sha(path), "family_id": scenario_id, "source_family_id": scenario_id,
                     "scenario_id": scenario_id, "split": split, "source": "synthetic-controlled", "metadata": metadata}
                assets.append(a)
                lookup[i, status, lang] = a
        for variant in range(4):
            for li, lang in enumerate(("en", "ar")):
                subject = (subject_en, subject_ar)[li]
                if variant == 0:
                    text = FINAL_QUERIES[i % len(FINAL_QUERIES)][li].format(subject)
                    behavior, target, temp = "retrieve", "final", "none"
                elif variant == 1:
                    text = WEEK_QUERIES[i % len(WEEK_QUERIES)][li].format(subject)
                    behavior, target, temp = "retrieve", "draft", "modified"
                elif variant == 2:
                    missing = MISSING_QUERIES[i % len(MISSING_QUERIES)]
                    text = missing[1 + li].format(subject)
                    behavior, target, temp = "no_answer", "final", "none"
                else:
                    text = (f"Find the {subject} record.", f"هاتلي ملف {subject}.")[li]
                    behavior, target, temp = "ambiguous", None, "none"
                expected_kinds = (["doc", "screenshot"] if track == "mixed" else [{"text": "doc", "image": "screenshot", "audio": "audio", "video": "video"}[track]])
                wire = {"kinds": expected_kinds}
                if temp == "modified": wire["filters"] = {"version": 1, "modified": {"from": WEEK_FROM, "before": WEEK_BEFORE}}
                qrels = []
                if behavior == "retrieve":
                    for status in ("draft", "final"):
                        for content_lang in ("en", "ar"):
                            asset = lookup[i, status, content_lang]
                            loc = {"kind": "time", "start": 0.0, "end": 2.0} if asset["modality"] == "video" else {"kind": "file"}
                            qrels.append({"asset_id": asset["id"], "grade": 3 if status == target else 0, "locator": loc})
                gold = {"wire": wire, "status": target, "project": subject_en, "temporal_field": temp,
                        "unresolved": (["which version"] if behavior == "ambiguous" else [])}
                if behavior == "no_answer": gold["missing_field"] = missing[0]
                tags = ["synthetic-controlled", "hard_negative", "version_conflict", "egyptian_arabic", "scenario_split"]
                if temp == "modified": tags += ["relative_modified_date", "literal_last_week_confounder"]
                if behavior == "no_answer": tags += ["missing_" + missing[0], "no_answer"]
                if behavior == "ambiguous": tags += ["ambiguous_version"]
                if persona == "developer": tags += ["programmer_work", "code_switch"]
                if track == "audio": tags += ["hearing_only", "synthetic_speech"]
                if track == "video": tags += ["visual_only", "silent_video"]
                queries.append({"id": f"hq-{i:03d}-{variant}-{lang}", "intent_id": f"hi-{i:03d}-{variant}",
                                "scenario_id": scenario_id, "source_family_id": scenario_id, "split": split,
                                "persona": persona, "difficulty": "hard", "text": text, "language": lang,
                                "track": track, "behavior": behavior, "tags": tags,
                                "context": {"reference_now": REFERENCE_NOW, "timezone": "Africa/Cairo", "week_start": "monday"},
                                "gold_plan": gold, "requirements": ["content", "status"] + (["modified_time"] if temp == "modified" else []), "qrels": qrels})
    manifest = {"schema_version": 1, "suite_id": "snapx-hard-en-eg-ar-v2", "profile": profile,
                "reference_now": REFERENCE_NOW, "scenario_family_count": len(indices), "intent_family_count": len(queries) // 2,
                "description": "Fictional paired version conflicts with Egyptian Arabic and English; synthetic speech and simulated screens are not representative natural media.", "assets": assets, "queries": queries}
    if previous:
        current_paths = {a["path"] for a in assets}
        for old in previous["assets"]:
            if old["path"] not in current_paths:
                old_path = root / old["path"]
                if old_path.is_symlink() or not old_path.resolve().is_relative_to(root):
                    raise ValueError("unsafe previous asset")
                old_path.unlink()
    validate_manifest(manifest, root)
    output = root / "suite.json"
    output.write_text(json.dumps(manifest, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    return output
