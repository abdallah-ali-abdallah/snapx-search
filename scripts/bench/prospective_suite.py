"""Frozen prospective controls, independently authored after hard-v2.

Only the media rendering helpers are shared with hard_suite. No inference or
benchmark results are used to choose these scenarios or their judgments.
"""
from __future__ import annotations

import argparse
from collections import Counter
from datetime import datetime
import hashlib
import json
import os
from pathlib import Path

from .hard_suite import _draw, _sha, _speech, _video

SUITE_ID = "snapx-prospective-en-eg-ar-v3"
REFERENCE_NOW = "2026-11-17T12:00:00+02:00"
TRACKS = ("text", "image", "audio", "video")
CONTEXT = {"reference_now": REFERENCE_NOW, "timezone": "Africa/Cairo", "week_start": "monday"}
# Topic, Egyptian topic, event label, Egyptian label, three conflicting facts
# with idiomatic Egyptian translations. Every family has independent entities.
FAMILIES = (
    ("Nerina pottery glazing", "تزجيج فخار نيرينا", "Kiln firing", "تشغيل الفرن", (("Use celadon glaze at cone six", "استخدم طلاء أخضر على حرارة مخروط ستة"), ("Use transparent glaze at cone five", "استخدم طلاء شفاف على حرارة مخروط خمسة"), ("Use cobalt glaze at cone four", "استخدم طلاء أزرق على حرارة مخروط أربعة"))),
    ("Badria seed exchange", "تبادل بذور بدرية", "Exchange morning", "صباح التبادل", (("Bring coriander in paper envelopes", "هات بذور كزبرة في أظرف ورق"), ("Bring basil in glass jars", "هات بذور ريحان في برطمانات إزاز"), ("Bring fennel in cloth bags", "هات بذور شمر في أكياس قماش"))),
    ("Suhail telescope loan", "استعارة تلسكوب سهيل", "Observation night", "ليلة الرصد", (("Collect the red finder from Salma", "استلم المنظار الأحمر من سلمى"), ("Collect the silver finder from Nader", "استلم المنظار الفضي من نادر"), ("Collect the black finder from Hala", "استلم المنظار الأسود من هالة"))),
    ("Ranim choir rehearsal", "بروفة كورال رنيم", "Vocal session", "بروفة الغنا", (("Altos use room violet", "أصوات الألتو في أوضة بنفسجي"), ("Altos use room amber", "أصوات الألتو في أوضة كهرمان"), ("Altos use room pearl", "أصوات الألتو في أوضة لؤلؤ"))),
    ("Hadir quilt workshop", "ورشة لحاف هدير", "Stitching session", "جلسة الخياطة", (("Cut triangles with a narrow seam", "قص مثلثات بخياطة ضيقة"), ("Cut squares with a wide seam", "قص مربعات بخياطة واسعة"), ("Cut hexagons with folded edges", "قص مسدسات بحواف متنية"))),
    ("Tayra bicycle restoration", "ترميم عجلة طايرة", "Wheel fitting", "تركيب العجل", (("Use cork grips and steel pedals", "ركب مسكات فلين وبدالات حديد"), ("Use rubber grips and brass pedals", "ركب مسكات كاوتش وبدالات نحاس"), ("Use leather grips and nylon pedals", "ركب مسكات جلد وبدالات نايلون"))),
    ("Nasma balcony irrigation", "ري بلكونة نسمة", "Watering trial", "تجربة الري", (("Drip nozzle runs for twelve minutes", "نقطة الري تشتغل اتناشر دقيقة"), ("Mist nozzle runs for four minutes", "رشاش الرذاذ يشتغل أربع دقايق"), ("Spray nozzle runs for nine minutes", "رشاش المية يشتغل تسع دقايق"))),
    ("Widad calligraphy exhibition", "معرض خط وداد", "Hanging session", "تعليق اللوحات", (("Hang reed lettering on the east wall", "علق خط القصب على الحيطة الشرقية"), ("Hang charcoal lettering on the west wall", "علق خط الفحم على الحيطة الغربية"), ("Hang ink lettering on the north wall", "علق خط الحبر على الحيطة الشمالية"))),
    ("Dalia sourdough culture", "خميرة داليا الطبيعية", "Feeding demonstration", "عرض تغذية الخميرة", (("Feed rye flour with warm water", "غذيها بدقيق راي ومية دافية"), ("Feed wheat flour with cool water", "غذيها بدقيق قمح ومية باردة"), ("Feed barley flour with room water", "غذيها بدقيق شعير ومية عادية"))),
    ("Yasra bird census", "تعداد طيور يسرا", "Wetland count", "عد الطيور في البحيرة", (("Count herons from reed platform", "عد طيور البلشون من منصة البوص"), ("Count ibises from stone platform", "عد طيور أبو منجل من منصة الحجر"), ("Count ducks from wooden platform", "عد البط من منصة الخشب"))),
    ("Afnan boardgame league", "دوري ألعاب أفنان", "Qualifying round", "دور التصفيات", (("Use emerald tokens for the first round", "استخدم قطع زمردي في الجولة الأولى"), ("Use copper tokens for the second round", "استخدم قطع نحاسي في الجولة التانية"), ("Use ivory tokens for the third round", "استخدم قطع عاجي في الجولة التالتة"))),
    ("Mazin accordion lesson", "درس أكورديون مازن", "Duet practice", "تمرين الدويتو", (("Practice the waltz in G minor", "اتمرن على الفالس في مقام صول صغير"), ("Practice the march in D major", "اتمرن على المارش في مقام ري كبير"), ("Practice the tango in A minor", "اتمرن على التانجو في مقام لا صغير"))),
    ("Kestrel compiler grammar", "قواعد كومبايلر كيستريل", "Parser workshop", "ورشة البارسر", (("Keep trailing commas in tuple literals", "خلي الفاصلة الأخيرة في التابل"), ("Reject trailing commas in tuple literals", "ارفض الفاصلة الأخيرة في التابل"), ("Warn on empty tuple literals", "طلع تحذير على التابل الفاضي"))),
    ("Quartz font shaping", "تشكيل خطوط كوارتز", "Glyph review", "مراجعة الحروف", (("Ligatures disabled for monospace labels", "الليجتشر مقفول في عناوين الخط الثابت"), ("Ligatures enabled for Arabic labels", "الليجتشر شغال في العناوين العربي"), ("Kerning disabled for numeric labels", "الكيرننج مقفول في العناوين الرقمية"))),
    ("Tern geospatial tiles", "بلاطات خريطة تيرن", "Tile inspection", "فحص البلاطات", (("Polar tiles use zoom level eight", "بلاطات القطب على زوم تمانية"), ("Polar tiles use zoom level eleven", "بلاطات القطب على زوم حداشر"), ("Polar tiles use zoom level six", "بلاطات القطب على زوم ستة"))),
    ("Juniper MIDI sequencer", "سيكوينسر ميدي جونيبر", "Clock rehearsal", "تجربة الساعة", (("Send clock pulses over channel two", "ابعت نبضات الساعة على قناة اتنين"), ("Send clock pulses over channel nine", "ابعت نبضات الساعة على قناة تسعة"), ("Send clock pulses over channel four", "ابعت نبضات الساعة على قناة أربعة"))),
    ("Opal static analyzer", "محلل كود أوبال", "Rule demonstration", "عرض القاعدة", (("Flag shadowed names only in closures", "علم على الأسامي المكررة جوه الكلوژر بس"), ("Flag shadowed names in every scope", "علم على الأسامي المكررة في كل سكوب"), ("Ignore shadowed names in closures", "تجاهل الأسامي المكررة جوه الكلوژر"))),
    ("Vireo game controller", "دراع لعب فيريو", "Haptic trial", "تجربة الاهتزاز", (("Left trigger uses a short pulse", "الزرار الشمال بيعمل نبضة قصيرة"), ("Right trigger uses a double pulse", "الزرار اليمين بيعمل نبضتين"), ("Both triggers use a long pulse", "الزرارين بيعملوا نبضة طويلة"))),
    ("Beryl spectrum viewer", "عارض طيف بيريل", "Calibration session", "جلسة المعايرة", (("Display logarithmic frequency bins", "اعرض خانات التردد اللوغاريتمية"), ("Display linear frequency bins", "اعرض خانات التردد الخطية"), ("Display octave frequency bins", "اعرض خانات التردد بالأوكتاف"))),
    ("Finch accessibility reader", "قارئ الوصول فينش", "Navigation trial", "تجربة التنقل", (("Headings are announced before links", "اقرأ العناوين قبل اللينكات"), ("Links are announced before headings", "اقرأ اللينكات قبل العناوين"), ("Landmarks are announced before links", "اقرأ المعالم قبل اللينكات"))),
    ("Zephyr mesh simplifier", "تبسيط مجسم زيفير", "Topology inspection", "فحص شبكة المجسم", (("Preserve boundary vertices during collapse", "حافظ على نقط الحواف وقت الدمج"), ("Preserve texture seams during collapse", "حافظ على فواصل التكستشر وقت الدمج"), ("Preserve sharp normals during collapse", "حافظ على اتجاهات السطح الحادة وقت الدمج"))),
    ("Rutile notebook renderer", "عارض نوتبوك روتايل", "Cell preview", "معاينة الخلايا", (("Math cells render with left alignment", "خلايا الرياضة بتظهر على الشمال"), ("Math cells render with center alignment", "خلايا الرياضة بتظهر في النص"), ("Math cells render with right alignment", "خلايا الرياضة بتظهر على اليمين"))),
    ("Petrel robotics gripper", "ماسك روبوت بيترل", "Grip trial", "تجربة المسك", (("Foam jaws hold the fragile cylinder", "الفك الإسفنج بيمسك الأسطوانة الهشة"), ("Silicone jaws hold the fragile cylinder", "الفك السيليكون بيمسك الأسطوانة الهشة"), ("Cork jaws hold the fragile cylinder", "الفك الفلين بيمسك الأسطوانة الهشة"))),
    ("Garnet waveform editor", "محرر موجات جارنت", "Splice audition", "سماع الوصلة", (("Crossfade uses an exponential curve", "الكروس فيد بمنحنى أسي"), ("Crossfade uses an equal power curve", "الكروس فيد بمنحنى قدرة متساوية"), ("Crossfade uses a linear curve", "الكروس فيد بمنحنى خطي"))),
)

# Intervals are independently specified gold: month/year use Cairo civil time,
# rolling days use elapsed time; every upper endpoint is exclusive.
PERIODS = (
    ("last week", "الأسبوع اللي فات", "2026-11-09T00:00:00+02:00", "2026-11-16T00:00:00+02:00", "2026-11-12T10:00:00+02:00"),
    ("yesterday", "امبارح", "2026-11-16T00:00:00+02:00", "2026-11-17T00:00:00+02:00", "2026-11-16T15:00:00+02:00"),
    ("last month", "الشهر اللي فات", "2026-10-01T00:00:00+03:00", "2026-11-01T00:00:00+02:00", "2026-10-14T10:00:00+03:00"),
    ("last year", "السنة اللي فاتت", "2025-01-01T00:00:00+02:00", "2026-01-01T00:00:00+02:00", "2025-06-14T10:00:00+03:00"),
    ("in the last 7 days", "في آخر ٧ أيام", "2026-11-10T12:00:00+02:00", REFERENCE_NOW, "2026-11-13T10:00:00+02:00"),
)
STATUS_AR = {"approved": "موافق عليه", "final": "نهائي", "rejected": "مرفوض", "pending": "معلق"}
KINDS = {"text": "doc", "image": "screenshot", "audio": "audio", "video": "video"}
NOUNS = {"text": ("document", "مستند"), "image": ("screenshot", "لقطة الشاشة"), "audio": ("audio recording", "تسجيل صوت"), "video": ("video", "فيديو")}


def _opaque(label):
    return hashlib.sha256((SUITE_ID + ":" + label).encode()).hexdigest()[:18]


def _locator(asset):
    if asset["modality"] == "video":
        return {"kind": "time", "start": 0.0, "end": 2.0}
    if asset["modality"] == "audio":
        return {"kind": "time", "start": 0.0, "end": asset["metadata"]["duration_seconds"]}
    return {"kind": "file"}


def validate_manifest(manifest, root, *, verify_files=True):
    root = Path(root).resolve()
    if manifest.get("schema_version") != 1 or manifest.get("suite_id") != SUITE_ID:
        raise ValueError("unrecognized suite")
    assets, queries = manifest["assets"], manifest["queries"]
    by_id = {a["id"]: a for a in assets}
    if len(by_id) != len(assets) or len({q["id"] for q in queries}) != len(queries):
        raise ValueError("duplicate IDs")
    if len(assets) != 72 or len(queries) != 240:
        raise ValueError("unexpected coverage")
    for a in assets:
        rel = Path(a["path"])
        if rel.is_absolute() or ".." in rel.parts or rel.parts[0] != "assets":
            raise ValueError("unsafe asset path")
        if a["split"] != "test":
            raise ValueError("prospective holdout contains tuning split")
        if verify_files:
            path = root / rel
            if not path.is_file() or path.is_symlink() or _sha(path) != a["sha256"]:
                raise ValueError("missing or changed asset")
            if abs(path.stat().st_mtime - datetime.fromisoformat(a["metadata"]["modified"]).timestamp()) > 0.001:
                raise ValueError("modified time changed")
    pairs, families = {}, set()
    for q in queries:
        families.add(q["source_family_id"])
        pairs.setdefault(q["intent_id"], []).append(q)
        if q["context"] != CONTEXT or q["split"] != "test":
            raise ValueError("invalid clock or split")
        positive = [r for r in q["qrels"] if r["grade"] > 0]
        if (q["behavior"] == "retrieve") != bool(positive):
            raise ValueError("invalid retrieval judgment")
        for r in q["qrels"]:
            if r["asset_id"] not in by_id or r["grade"] not in (0, 3):
                raise ValueError("invalid qrel")
            if by_id[r["asset_id"]]["source_family_id"] != q["source_family_id"]:
                raise ValueError("family mismatch")
        wire = q["gold_plan"]["wire"]
        bounds = wire.get("filters", {}).get("modified")
        if bounds:
            if q["gold_plan"]["temporal_field"] != "modified":
                raise ValueError("unsupported timestamp mapped to modified")
            lo, hi = (datetime.fromisoformat(bounds[x]).timestamp() for x in ("from", "before"))
            for r in q["qrels"]:
                stamp = datetime.fromisoformat(by_id[r["asset_id"]]["metadata"]["modified"]).timestamp()
                if bool(r["grade"]) != (lo <= stamp < hi):
                    raise ValueError("mtime gold disagrees with actual interval")
        if q["gold_plan"]["temporal_field"] in ("created", "captured"):
            if bounds or not q["gold_plan"]["unresolved"] or q["behavior"] != "ambiguous":
                raise ValueError("unsupported timestamp must abstain unresolved")
    if len(families) != 24 or any(len(p) != 2 or {q["language"] for q in p} != {"en", "ar"} for p in pairs.values()):
        raise ValueError("invalid family/language coverage")


def prepare_suite(root: Path) -> Path:
    """Materialize once; subsequent calls validate and return the frozen bytes."""
    import subprocess
    root = Path(root).resolve()
    output = root / "suite.json"
    if output.exists():
        validate_manifest(json.loads(output.read_text(encoding="utf-8")), root)
        return output
    assets, queries = [], []
    for i, row in enumerate(FAMILIES):
        en, ar, event_en, event_ar, facts = row
        family = "pf-" + _opaque(str(i))
        track, lang = TRACKS[i % 4], ("en", "ar")[(i // 4) % 2]
        li_source = int(lang == "ar")
        period_en, period_ar, lo, hi, selected_time = PERIODS[i % len(PERIODS)]
        selected_date = selected_time[:10]
        required = ("approved", "final", "rejected", "pending")[i % 4]
        others = [s for s in STATUS_AR if s != required]
        statuses = (others[0], required, others[1])
        family_assets = []
        for version in range(3):
            aid = "p-" + _opaque(f"{i}:{version}")
            ext = {"text": "txt", "image": "png", "audio": "wav", "video": "mp4"}[track]
            rel = Path("assets") / ("Screenshots" if track == "image" else "records") / f"{_opaque(aid)}.{ext}"
            path = root / rel
            path.parent.mkdir(parents=True, exist_ok=True)
            event_date = selected_date if version == 1 else ("2024-08-18" if version == 0 else "2024-09-23")
            content = ((f"{en}\nStatus: {statuses[version]}. {facts[version][0]}.\n{event_en}: {event_date}.") if lang == "en" else
                       (f"{ar}\nالحالة: {STATUS_AR[statuses[version]]}. {facts[version][1]}.\n{event_ar}: {event_date}."))
            if track == "text": path.write_text(content + "\n", encoding="utf-8")
            elif track == "image": _draw(path, content, lang)
            elif track == "audio": _speech(path, content.replace("\n", ". "), lang)
            else: _video(path, content, lang)
            modified = selected_time if version == 0 else (f"2026-11-08T{9+version:02d}:00:00+02:00" if i % 5 == 4 else f"2026-11-17T{9+version:02d}:00:00+02:00")
            stamp = datetime.fromisoformat(modified).timestamp()
            os.utime(path, (stamp, stamp))
            metadata = {"modified": modified, "synthetic": True}
            if track == "audio":
                duration = float(subprocess.check_output(["ffprobe", "-v", "error", "-show_entries", "format=duration", "-of", "csv=p=0", str(path)]))
                metadata.update(duration_seconds=duration, speech_engine="espeak-ng", voice="ar" if lang == "ar" else "en-us")
            if track == "video": metadata.update(duration_seconds=3.0, visual_content_end=2.0, silent=True)
            a = {"id": aid, "path": rel.as_posix(), "modality": track, "language": lang, "sha256": _sha(path),
                 "family_id": family, "source_family_id": family, "scenario_id": family, "split": "test", "source": "synthetic-controlled", "metadata": metadata}
            assets.append(a)
            family_assets.append(a)
        for intent in range(5):
            for li, language in enumerate(("en", "ar")):
                subject, event, noun, period = (en, ar)[li], (event_en, event_ar)[li], NOUNS[track][li], (period_en, period_ar)[li]
                gold = {"wire": {"kinds": [KINDS[track]]}, "temporal_field": "none", "unresolved": []}
                behavior, target = "retrieve", 1
                tags = ["prospective_holdout", "synthetic-controlled", "independent_source_family", "status_conflict"]
                if intent == 0:
                    req, excluded = (required, STATUS_AR[required])[li], (statuses[0], STATUS_AR[statuses[0]])[li]
                    text = (f"Find the {noun} for {subject} marked {req}, not {excluded}, that says {facts[1][0].lower()}.",
                            f"هات {noun} بتاع {subject} اللي حالته {req}، مش {excluded}، وبيقول {facts[1][1]}.")[li]
                    gold["status"] = required
                    tags += ["status_negation", "content_match"]
                elif intent == 1:
                    variants = ((f"Which {noun} about {subject} was modified {period}? Use the file modification time.", f"أنهي {noun} عن {subject} اتعدل {period}؟ اعتمد على تاريخ تعديل الملف."),
                                (f"Get the {subject} {noun} whose file was edited {period}.", f"طلعلي {noun} {subject} اللي الملف نفسه اتعدل {period}."),
                                (f"I need the {noun} on {subject} updated {period}; the session date inside is irrelevant.", f"عايز {noun} {subject} اللي اتحدث {period}؛ ميعاد الجلسة المكتوب جواه مالوش دعوة."))
                    text = variants[i % len(variants)][li]
                    target = 0
                    gold.update(temporal_field="modified")
                    gold["wire"]["filters"] = {"version": 1, "modified": {"from": lo, "before": hi}}
                    tags += ["relative_modified_date", "event_time_confounder", "period_" + str(i % 5)]
                elif intent == 2:
                    text = (f"Find the {subject} {noun} about the {event.lower()} scheduled {period}, regardless of when the file was edited.",
                            f"دورلي على {noun} {subject} اللي ميعاد {event} فيه {period}، مش مهم الملف اتعدل إمتى.")[li]
                    gold.update(temporal_field="content_event", event_date=selected_date)
                    tags += ["event_time_not_modified", "content_match"]
                elif intent == 3:
                    if i % 3 == 0:
                        field = "captured" if track in ("image", "audio", "video") else "created"
                        verb = ("captured", "اتسجل" if track in ("audio", "video") else "اتصورت") if field == "captured" else ("created", "اتعمل")
                        text = (f"Find the {subject} {noun} {verb[0]} {period}; I mean original capture or creation, not modification.",
                                f"هات {noun} {subject} اللي {verb[1]} {period}؛ قصدي وقت الإنشاء أو الالتقاط الأصلي، مش التعديل.")[li]
                        behavior, target = "ambiguous", None
                        gold.update(temporal_field=field, unresolved=[{"field": "time", "reason": "original creation/capture metadata unavailable; never substitute modified time"}], expected_action="abstain")
                        tags += ["unsupported_timestamp", "must_abstain"]
                    else:
                        # Different absent properties across families; these are never
                        # inserted as hints or negated facts in indexed content.
                        absent = (("the humidity percentage", "نسبة الرطوبة"), ("the instrument serial number", "السيريال بتاع الجهاز"), ("the room capacity", "سعة الأوضة"), ("the transport fare", "أجرة النقل"))[i % 4]
                        text = (f"Locate a {subject} {noun} giving {absent[0]}.", f"دورلي على {noun} {subject} اللي فيه {absent[1]}.")[li]
                        behavior, target = "no_answer", None
                        gold["missing_field"] = absent[0]
                        tags += ["no_answer", "absent_content"]
                else:
                    text = (f"Show me the {subject} {noun}; I have not picked a status or a session date.",
                            f"وريني {noun} {subject}؛ أنا لسه محددتش حالة ولا ميعاد جلسة.")[li]
                    behavior, target = "ambiguous", None
                    gold.update(unresolved=[{"field": "version", "reason": "three conflicting records; no status, content, or date selection"}], expected_action="clarify")
                    tags += ["ambiguous_version"]
                if language != lang: tags.append("crosslingual_retrieval")
                if track == "audio": tags.append("synthetic_speech")
                if track == "video": tags.append("silent_visual_video")
                qrels = [{"asset_id": a["id"], "grade": 3 if j == target else 0, "locator": _locator(a)} for j, a in enumerate(family_assets)] if target is not None else []
                queries.append({"id": f"pq-{_opaque(f'{i}/{intent}/{language}')}", "intent_id": f"pi-{_opaque(f'{i}/{intent}')}",
                                "scenario_id": family, "source_family_id": family, "split": "test", "persona": "everyday" if i < 12 else "developer",
                                "difficulty": "hard", "text": text, "language": language, "track": track, "behavior": behavior, "tags": tags,
                                "context": dict(CONTEXT), "gold_plan": gold, "requirements": ["content"] + (["modified_time"] if intent == 1 else []), "qrels": qrels})
    manifest = {"schema_version": 1, "suite_id": SUITE_ID, "profile": "prospective", "reference_now": REFERENCE_NOW,
                "scenario_family_count": len(FAMILIES), "intent_family_count": len(queries) // 2,
                "description": "Independent, fictional prospective controls; all families are test-only. Synthetic speech and simulated screens do not establish natural-media accuracy.",
                "provenance": {"authoring": "independent scenarios; media generators only shared with hard-v2", "inference_used": False,
                               "freeze_policy": "validate existing bytes; never regenerate a frozen manifest", "gold_location": "manifest outside indexed assets",
                               "limitations": ["synthetic controlled fixtures", "Egyptian Arabic espeak pronunciation imperfect", "silent screen videos", "not a representative real-user sample", "family-level dependence requires clustered uncertainty"]},
                "assets": assets, "queries": queries}
    validate_manifest(manifest, root)
    output.write_text(json.dumps(manifest, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    return output


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args(argv)
    path = prepare_suite(args.out)
    manifest = json.loads(path.read_text(encoding="utf-8"))
    print(json.dumps({"manifest": str(path), "sha256": _sha(path), "assets": len(manifest["assets"]), "queries": len(manifest["queries"]),
                      "families": manifest["scenario_family_count"], "tracks": dict(Counter(q["track"] for q in manifest["queries"])),
                      "personas": dict(Counter(q["persona"] for q in manifest["queries"]))}, sort_keys=True))


if __name__ == "__main__":
    main()
