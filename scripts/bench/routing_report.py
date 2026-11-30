"""Arabic, corpus-separated routing dashboard; read-only and inference-free.

Example: python -m scripts.bench.routing_report --dev BASE/report.json RUN/report.json
  --validation BASE/report.json CHECK/report.json --out target/bench/routing-v3
Prospective reports must be supplied explicitly after the configuration freeze.
"""
from __future__ import annotations

import argparse
import hashlib
import html
import json
import math
from pathlib import Path
import re
import sqlite3
import unicodedata
from zipfile import ZipFile
import xml.etree.ElementTree as ET

from scripts.bench import compare

COLORS = ("#1d7894", "#c26226", "#7754a1", "#278665", "#bd4768", "#556c98", "#9a7b21")
PARAMS = ("model", "strategy", "implementation", "search_profile", "source", "async_decision", "fetch", "candidate_limit", "routing_threshold", "selection_threshold", "promotion_threshold", "abstention_threshold", "selector_policy", "temporal", "status_evidence_limit", "extraction", "temporal_coverage")


def _sha(path):
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()


def _number(value):
    return isinstance(value, (int, float)) and not isinstance(value, bool) and math.isfinite(value)


def _usage_records(part):
    usage = part.get("usage")
    if isinstance(usage, dict):
        return [usage]
    return [u for u in usage if isinstance(u, dict)] if isinstance(usage, list) else []


def telemetry(rows):
    """Count aggregate parents once; expose nested selector stage separately.

    Router rerank.request_count and usage already contain its nested selection.
    The nested selection contributes stage statistics, never a second total.
    """
    parts, plan_parts, rerank_parts, selection_parts = [], [], [], []
    status_calls, selection_triggers, selections = 0, 0, 0
    for row in rows:
        trace = row.get("decision_trace") or {}
        if not isinstance(trace, dict):
            continue
        # Existing parser understands router plan.protocol, Python rerank, and
        # native plans/refinements/error attempts, without recursively counting.
        parts.extend(compare._decisions(row))
        plan = trace.get("plan")
        if isinstance(plan, dict) and isinstance(plan.get("protocol"), dict):
            plan_parts.append(plan["protocol"])
        post_parts = [trace.get("refinement", trace.get("rerank"))]
        native = trace.get("native")
        if isinstance(native, dict):
            native_plan = native.get("plan")
            if isinstance(native_plan, dict): plan_parts.append(native_plan.get("trace", native_plan))
            native_post = native.get("refinement")
            if isinstance(native_post, dict): post_parts.append(native_post.get("trace", native_post))
        for rerank in post_parts:
            if not isinstance(rerank, dict): continue
            rerank_parts.append(rerank)
            selected = rerank.get("selection")
            if isinstance(selected, dict):
                selections += 1
                if "request_count" in selected:
                    selection_parts.append(selected)
                elif rerank.get("strategy") in ("select", "rules_select", "rules_select_calibrated"):
                    # Native selector exposes decision data under selection and
                    # the call/usage on its parent; this is a stage view only.
                    selection_parts.append(rerank)
            elif "status_evidence_limit" not in rerank and "decisions" in rerank and rerank.get("strategy") in ("select", "rules_select", "rules_select_calibrated"):
                selection_parts.append(rerank)
            selection_triggers += bool(rerank.get("selection_trigger", isinstance(selected, dict)))
            if "status_evidence_limit" in rerank:
                total = rerank.get("request_count")
                nested = selected.get("request_count", 0) if isinstance(selected, dict) else 0
                if _number(total) and _number(nested): status_calls += max(0, total - nested)
    records = [u for p in parts for u in _usage_records(p)]
    def total(field):
        vals = [u[field] for u in records if _number(u.get(field))]
        return sum(vals) if vals else None
    def calls(ps):
        vals = [p.get("request_count", p.get("calls")) for p in ps]
        vals = [v for v in vals if _number(v)]
        return sum(vals) if vals else None
    return {"model_requests": calls(parts), "model_input_tokens": total("input_tokens"), "model_output_tokens": total("output_tokens"),
            "model_usage_records": len(records), "model_cost_reported": total("cost"), "currency": "provider-defined; no price inferred",
            "plan_model_requests": calls(plan_parts), "post_fetch_model_requests": calls(rerank_parts),
            "router_status_model_requests": status_calls if rerank_parts else None,
            "selector_model_requests": calls(selection_parts), "selector_trigger_queries": selection_triggers,
            "selector_executed_queries": selections, "stage_totals_overlap": "post_fetch includes status and selector; never sum these stage columns",
            "call_count_unknown_events": sum(bool(p.get("call_count_unknown")) for p in parts),
            "model_error_or_fallback_events": sum(bool(p.get("model_failed") or p.get("error")) or p.get("status") == "fallback" for p in parts),
            "failed_request_attempts": sum(p.get("request_count_attempted") or 0 for p in parts),
            "token_coverage": "reported records only; totals may be partial"}


def _summary(rows):
    out = compare._summary(rows)
    out.update(telemetry(rows))
    retrieval = [r for r in rows if r.get("behavior") == "retrieve"]
    completed = [r for r in retrieval if r.get("status") == "ok"]
    no_answer = [r for r in rows if r.get("behavior") == "no_answer" and r.get("status") == "ok"]
    ambiguous = [r for r in rows if r.get("behavior") == "ambiguous" and r.get("status") == "ok"]
    out.update(retrieval_denominator=len(retrieval),
               hit1_successes=sum(compare._metric(r, "hit@1") or 0 for r in retrieval),
               hit5_successes=sum(compare._metric(r, "hit@5") or 0 for r in retrieval),
               no_answer_false_positives=sum(bool(r.get("hits")) for r in no_answer),
               no_answer_completed_denominator=len(no_answer),
               false_abstention_count=sum(not bool(r.get("hits")) for r in completed),
               false_abstention_completed_denominator=len(completed),
               ambiguous_completed_denominator=len(ambiguous),
               ambiguous_returned_count=sum(bool(r.get("hits")) for r in ambiguous))
    return out


def _paired_ci(pairs):
    intervals = {metric: compare._bootstrap(pairs, metric) for metric in ("hit@1", "hit@5", "recall@10")}
    for key, behavior, answer in (("no_answer_false_positive_rate", "no_answer", True), ("answerable_abstention_rate", "retrieve", False)):
        selected = []
        for family, a, b in pairs:
            if a.get("behavior") != behavior or a.get("status") != "ok" or b.get("status") != "ok": continue
            def artificial(row):
                return {"behavior": "retrieve", "status": "ok", "metrics": {key: float(bool(row.get("hits")) == answer)}}
            selected.append((family, artificial(a), artificial(b)))
        intervals[key] = compare._bootstrap(selected, key)
    return intervals


def _slices(rows):
    slices = {f"{dim}:{value}": _summary([r for r in rows if r.get(dim) == value]) for dim in ("language", "persona", "track") for value in sorted({r.get(dim) for r in rows if r.get(dim) is not None})}
    tags = ("partial_quote", "paraphrase", "exact_invoice_id", "speaker_notes_evidence", "crosslingual_retrieval", "invoice", "document", "poetry_pdf", "poetry_text", "presentation", "unsupported_timestamp", "event_time_not_modified", "content_event_not_modified")
    for tag in tags:
        selected = [r for r in rows if tag in r.get("tags", [])]
        if selected: slices["tag:" + tag] = _summary(selected)
    return slices


def _audit_dataset(doc):
    """Read source/index integrity without changing scores or judgments."""
    info = doc.get("run_info", {}); root_name = info.get("suite_root")
    if not root_name: return {"status": "unavailable", "reason": "suite root absent"}
    root = Path(root_name); manifest_path = root / "suite.json"
    if not manifest_path.is_file(): return {"status": "unavailable", "reason": "source manifest absent"}
    manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
    expected = {str((root/a["path"]).resolve()) for a in manifest["assets"]}
    actual = {str(p.resolve()) for p in (root/"assets").rglob("*") if p.is_file() or p.is_symlink()}
    checksum_ok = all(_sha(root/a["path"]) == a["sha256"] for a in manifest["assets"])
    from datetime import datetime
    mtime_ok = all(abs((root/a["path"]).stat().st_mtime-datetime.fromisoformat(a["metadata"]["modified"]).timestamp()) < .001 for a in manifest["assets"])
    index_path = Path(info.get("index_path", "")) / "index.sqlite"
    if not index_path.is_file(): index_path = Path(info.get("index_path", ""))
    out = {"status": "source_verified", "manifest_sha256": _sha(manifest_path), "manifest_matches_report": _sha(manifest_path) == info.get("suite_sha256"),
           "manifest_assets": len(expected), "actual_asset_files": len(actual), "indexed_root_has_exact_manifest_files": actual == expected,
           "asset_hashes_match": checksum_ok, "asset_mtimes_match": mtime_ok, "recorded_index_coverage": info.get("index_coverage"),
           "synthetic_controls": True, "gold_and_qa_location": "outside assets; only listed files admitted to indexed root"}
    if not index_path.is_file(): return out
    db = sqlite3.connect(index_path.resolve().as_uri()+"?mode=ro", uri=True)
    try:
        indexed = db.execute("SELECT id,path,state FROM files").fetchall()
        indexed_paths = {str(Path(p).resolve()) for _, p, _ in indexed}
        out.update(status="source_and_index_verified", indexed_files=len(indexed), indexed_paths_exact=indexed_paths == expected,
                   done_files=sum(state == "done" for _, _, state in indexed), non_done_files=sum(state != "done" for _, _, state in indexed))
        text_by_path = {}
        for path, text in db.execute("SELECT files.path,coalesce(fts.original,fts.body,'') FROM fts JOIN segments ON segments.id=fts.rowid JOIN files ON files.id=segments.file"):
            text_by_path.setdefault(str(Path(path).resolve()), []).append(text)
        all_text = "\n".join(t for texts in text_by_path.values() for t in texts)
        markers = ("gold_plan", "source_family_id", "qrels", "expected_action", "gold_location")
        out["gold_marker_occurrences"] = {marker: all_text.count(marker) for marker in markers}
        clean = lambda s: ' '.join(''.join(c for c in unicodedata.normalize("NFKC", s) if unicodedata.category(c) != "Cf").casefold().split())
        notes_expected = notes_present = 0
        for asset in manifest["assets"]:
            if not asset["path"].endswith(".pptx"): continue
            with ZipFile(root/asset["path"]) as z:
                # The second slide contains the deliberately notes-only evidence.
                xml = ET.fromstring(z.read("ppt/notesSlides/notesSlide2.xml"))
                ns = {"a": "http://schemas.openxmlformats.org/drawingml/2006/main"}
                phrases = [''.join(p.itertext()).strip() for p in xml.findall(".//a:p", ns)]
                phrase = max(phrases, key=len)
                notes_expected += 1
                text = ' '.join(text_by_path.get(str((root/asset["path"]).resolve()), []))
                notes_present += clean(phrase) in clean(text)
        if notes_expected: out.update(notes_only_evidence_assets=notes_expected, notes_only_evidence_indexed=notes_present)
    finally:
        db.close()
    return out


def _config(doc):
    info = doc.get("run_info", {})
    config = dict(info.get("system", {}).get("decision", {}))
    if not config:
        config = {"model": "none", "strategy": "original_hybrid", "implementation": "native baseline", "fetch": "original"}
    if "selection_threshold" not in config:
        config["selection_threshold"] = config.get("threshold")
    return {k: config.get(k) for k in PARAMS}


def _label(config):
    fmt = lambda v: "default" if v is None else str(v)
    product = (f" [{config['search_profile']}; {config['source']}]" if config.get('search_profile') else '')
    return " | ".join([f"{config['model']} / {config['strategy']}{product}", f"fetch={fmt(config['fetch'])}",
                       f"router={fmt(config['routing_threshold'])}", f"selection={fmt(config['selection_threshold'])}",
                       f"promote={fmt(config['promotion_threshold'])}", f"none={fmt(config['abstention_threshold'])}",
                       f"temporal={fmt(config['temporal'])}", f"status_pool={fmt(config['status_evidence_limit'])}"])


def build_section(paths, split, kind):
    paths = [Path(p).resolve() for p in paths]
    if len(paths) != len(set(paths)):
        raise ValueError("duplicate report path")
    entries, suite_hash = [], None
    late_reference = next((p for p in paths if p.parent.name in ("native-late-t07", "native-late-t7")), None)
    audit = None
    for path in paths:
        _, docs, hashes, queries, pairs = compare._load_pairs(paths[0], path, split)
        doc = docs[1]
        if doc.get("run_status") != "completed":
            raise ValueError("dashboard accepts completed reports only")
        declared = doc.get("run_info", {}).get("evaluation_split")
        if declared is not None and declared != split:
            raise ValueError("declared evaluation split mismatch")
        rows = [p[2] for p in pairs]
        config = _config(doc)
        suite_hash = hashes[0]
        raw_hash = _sha(path)
        run_id = doc.get("run_id") or doc.get("run_info", {}).get("run_id") or raw_hash[:24]
        # Never use a short display name as identity: preserve recorded run/query IDs.
        late_ci = None
        if late_reference:
            late_pairs = compare._load_pairs(late_reference, path, split)[4]
            late_ci = _paired_ci(late_pairs)
        entries.append({"id": str(run_id), "name": path.parent.name, "report_sha256": raw_hash, "report": str(path), "config": config,
                        "label": _label(config), "summary": _summary(rows),
                        "slices": _slices(rows),
                        "planner_diagnostics": compare.planner_diagnostics(rows, queries),
                        "vs_baseline": _paired_ci(pairs), "vs_late_t07": late_ci,
                        "samples": [{"query_id": r["query_id"], "repetition": r.get("repetition", 0), "source_family_id": family,
                                     "status": r.get("status"), "metrics": r.get("metrics"), "returned": len(r.get("hits", []))} for family, _, r in pairs],
                        "provenance": {"scoring": doc.get("scoring_provenance"), "system": doc.get("run_info", {}).get("system"), "evaluation_split": declared}})
        if audit is None: audit = _audit_dataset(docs[0])
    # A Pareto flag is local to this one corpus and one split only.
    for entry in entries:
        s = entry["summary"]
        hit, latency = s["hit@1"], s["latency_p95_ms"]
        entry["pareto_hit1_p95"] = None if hit is None or latency is None else not any(
            other["summary"]["hit@1"] is not None and other["summary"]["latency_p95_ms"] is not None
            and other["summary"]["hit@1"] >= hit and other["summary"]["latency_p95_ms"] <= latency
            and (other["summary"]["hit@1"] > hit or other["summary"]["latency_p95_ms"] < latency)
            for other in entries)
    threshold_pair = None
    low = next((p for p in paths if p.parent.name in ("native-late-t06", "native-late-t6")), None)
    if low and late_reference:
        pairs = compare._load_pairs(late_reference, low, split)[4]
        threshold_pair = {"reference": str(late_reference), "candidate": str(low), "reference_threshold": .7, "candidate_threshold": .6,
                          "paired_ci": _paired_ci(pairs), "reference_summary": _summary([p[1] for p in pairs]), "candidate_summary": _summary([p[2] for p in pairs]),
                          "interpretation": "Two actual matched runs with fresh inference; p95 belongs to each measured run. Unlike replay, independent predictions/runtime state may also differ."}
    return {"kind": kind, "split": split, "suite_sha256": suite_hash, "baseline": str(paths[0]) if paths else None, "late_t07_reference": str(late_reference) if late_reference else None,
            "runs": entries, "threshold_pair": threshold_pair, "dataset_audit": audit,
            "slice_limits": "Quote/paraphrase slices are observational and confounded with topic and source language; they are not a causal format comparison.",
            "comparison_scope": "same frozen corpus, matched query IDs/repetitions, split, qrels and scoring provenance"}


def build(*, dev=(), validation=(), prospective=(), documents=(), validation_split="validation", sweep=None, freeze_plan=None, native_plan=None, out=Path("target/bench/routing-v3"), product_regression=False):
    sections = [build_section(dev, "dev", "development"), build_section(validation, validation_split, "reused_validation"), build_section(prospective, "test", "prospective_confirmation"), build_section(documents, "test", "documents_confirmation")]
    # Prospective confirmation must actually be a different source corpus.
    prior = {s["suite_sha256"] for s in sections[:2] if s["runs"]}
    if any(s["runs"] and s["suite_sha256"] in prior for s in sections[2:]):
        raise ValueError("prospective confirmation cannot reuse the development/validation corpus")
    if all(s["runs"] for s in sections[2:]) and sections[2]["suite_sha256"] == sections[3]["suite_sha256"]:
        raise ValueError("document confirmation must remain a separate corpus")
    replay = None
    if sweep:
        replay_path = Path(sweep).resolve()
        replay = {"path": str(replay_path), "sha256": _sha(replay_path), "data": json.loads(replay_path.read_text(encoding="utf-8")),
                  "claim": "offline development replay only; no fresh inference and no latency measurement"}
    freeze = None
    if freeze_plan:
        freeze_path = Path(freeze_plan).resolve()
        freeze = {"path": str(freeze_path), "sha256": _sha(freeze_path), "data": json.loads(freeze_path.read_text())}
        for section, key in ((sections[2], "prospective_manifest_sha256"), (sections[3], "documents_manifest_sha256")):
            if section["runs"] and section["suite_sha256"] != freeze["data"].get(key):
                raise ValueError("confirmation corpus differs from frozen selection plan")
    native_freeze = None
    if native_plan:
        native_path = Path(native_plan).resolve()
        native_freeze = {"path": str(native_path), "sha256": _sha(native_path), "data": json.loads(native_path.read_text())}
    result = {"schema_version": 2, "sections": sections, "threshold_replay": replay, "confirmation_freeze": freeze, "native_confirmation_freeze": native_freeze,
              "purpose": "product_regression" if product_regression else "architecture_research",
              "method": "No cross-corpus ranking. Paired comparisons use compare._load_pairs; source-family bootstrap uses 2,000 draws, seed 42. Retrieval errors count zero; no-answer FP and false abstention exclude errors. p95 is recorded end-to-end latency. Model calls count aggregate parents once; selector substage is included in post-fetch totals. Provider usage may be partial; no financial cost or calibration is inferred.",
              "limitations": ["hard-v2 validation/test are reused evidence, not unseen confirmation", "prospective controls are synthetic and do not establish natural-media accuracy", "Pareto flags ignore uncertainty; inspect paired confidence intervals", "replay thresholds do not measure speed or new model predictions"]}
    out = Path(out); out.mkdir(parents=True, exist_ok=True)
    (out / "routing-dashboard.json").write_text(json.dumps(result, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    render(result, out / "index.html")
    return result


def _fmt(value, percent=False):
    if value is None:
        return "—"
    if isinstance(value, float):
        return f"{value * 100:.1f}%" if percent else f"{value:.2f}"
    return str(value)


def _table(headers, rows):
    esc = lambda x: html.escape(str(x))
    return '<div class="scroll"><table><thead><tr>' + ''.join('<th>' + esc(x) + '</th>' for x in headers) + '</tr></thead><tbody>' + ''.join('<tr>' + ''.join('<td>' + str(v) + '</td>' for v in row) + '</tr>' for row in rows) + '</tbody></table></div>'


def _count(summary, numerator, denominator):
    a, b = summary.get(numerator), summary.get(denominator)
    return "—" if a is None or not b else f"{a:g}/{b:g}"


def _interval(ci):
    return "—" if ci is None else f"{ci['difference']*100:+.1f} [{ci['low']*100:+.1f}, {ci['high']*100:+.1f}] pp"


def _findings(data):
    esc = lambda x: html.escape(str(x))
    if data.get('purpose') == 'product_regression':
        pieces = ['<section id="findings"><h2>نتائج قبول النسخة المنفّذة</h2><p>هذه إعادة قياس على مجموعات مجمدة سبق رصدها. ليست اختبارًا مستقلًا جديدًا. لا تُجمع نسب مجموعات مختلفة، وتبقى الثقة والتغطية والامتناع والزمن مقاييس منفصلة.</p>']
        for section in data['sections']:
            measured = [r for r in section['runs'] if _number(r['summary'].get('hit@1')) and _number(r['summary'].get('latency_p95_ms'))]
            if not measured:
                continue
            best = max(measured, key=lambda r: (r['summary']['hit@1'], -r['summary']['latency_p95_ms']))
            score = best['summary']
            name = 'الوسائط' if section['kind'] == 'prospective_confirmation' else 'المستندات'
            pieces.append(f'<p><b>{name}:</b> أعلى Hit@1 مرصود هو <bdi>{_fmt(score["hit@1"],True)}</bdi> للملف <bdi>{esc(best["name"])}</bdi>، مع <bdi>Hit@5 {_fmt(score["hit@5"],True)}</bdi> و<bdi>p95 {score["latency_p95_ms"]:.1f} ms</bdi>. راجع الجدول لفواصل الثقة ومقايضات التغطية؛ ترتيب النقاط لا يثبت وحده تفوقًا إحصائيًا.</p>')
        pieces.append('<p>قِيس التشغيل المحلي المُدار والخادم بنفس السياسة. ملفات الإعدادات وبصمات الثنائيات محفوظة مع كل تشغيل. نجاح الاتصال أو التصنيف المصطنع منفصل عن جودة استرجاع الملفات.</p></section>')
        return ''.join(pieces)
    pieces = ['<section id="findings"><h2>ماذا تدعم النتائج الفعلية؟</h2><p>هذه قراءة وصفية للإعدادات التي جُمّدت قبل فتح النتائج الجديدة. لا يُختار تعديل جديد من أخطاء التأكيد. مسارات Python تجارب أولية، وقياساتها منفصلة عن تنفيذ Rust الأصلي.</p>']
    for section in data["sections"]:
        if section["kind"] not in ("prospective_confirmation", "documents_confirmation") or not section["runs"]: continue
        by_name = {r.get("name"): r for r in section["runs"]}
        best = by_name.get("compact-status-duckling-eg"); fast = by_name.get("rules-status-duckling-eg"); late = by_name.get("native-late-t07")
        if not (best and fast and late): continue
        b, f, old, original = best["summary"], fast["summary"], late["summary"], section["runs"][0]["summary"]
        name = "المجموعة متعددة الوسائط الجديدة" if section["kind"] == "prospective_confirmation" else "مجموعة المستندات الجديدة"
        native = by_name.get("native-rules_residual_status")
        if native:
            n = native["summary"]
            pieces.append(f'<h3>{name}: تنفيذ Rust بلا نموذج قرار</h3><p>المسار الأصلي <bdi>native-rules_residual_status</bdi> سجل <bdi>Hit@1 {_count(n,"hit1_successes","retrieval_denominator")} ({_fmt(n["hit@1"],True)})</bdi> و<bdi>p95 {n["latency_p95_ms"]:.1f} ms</bdi> دون طلبات نموذج قرار. الفرق مقابل المحدد المتأخر 0.7: <bdi>{esc(_interval((native.get("vs_late_t07") or {}).get("hit@1")))}</bdi>. هذه النتيجة لا تدعم فرضية أن البدء بنموذج هو الأفضل دائمًا.</p>')
            pieces.append(f'<p>تغطية أول خمس نتائج <bdi>{_count(n,"hit5_successes","retrieval_denominator")}</bdi> مقابل <bdi>{_count(original,"hit5_successes","retrieval_denominator")}</bdi> للأصل. الإيجابيات الكاذبة لأسئلة عدم وجود إجابة <bdi>{_count(n,"no_answer_false_positives","no_answer_completed_denominator")}</bdi>، مقابل <bdi>{_count(old,"no_answer_false_positives","no_answer_completed_denominator")}</bdi> للمحدد المتأخر. استخراج الوقت هنا <bdi>builtin_calendar_alias_rules_not_duckling</bdi>، مع امتدادات قواعد أصلية؛ لا نفترض تطابقه مع Python أو Duckling.</p>')
        prototype_values = [r["summary"]["hit@1"] for r in section["runs"] if r["config"].get("implementation") == "python_prototype" and r["summary"].get("hit@1") is not None]
        qualifier = "أعلى إصابة أولى مرصودة بين نماذج Python الأولية المجمدة: " if prototype_values and b["hit@1"] == max(prototype_values) else "المسار الأولي "
        pieces.append(f'<h3>{name}</h3><p>{qualifier}<bdi>compact-status-duckling-eg</bdi> سجل <bdi>Hit@1 {_count(b,"hit1_successes","retrieval_denominator")} ({_fmt(b["hit@1"],True)})</bdi>، مقابل <bdi>{_count(old,"hit1_successes","retrieval_denominator")}</bdi> للمحدد المتأخر عند 0.7. فرق الإصابة الأولى مع فاصل الثقة الزوجي: <bdi>{esc(_interval((best.get("vs_late_t07") or {}).get("hit@1")))}</bdi>.</p>')
        pieces.append(f'<p>هذا تحسن نقطي مع مقايضة: <bdi>Hit@5 {_count(b,"hit5_successes","retrieval_denominator")}</bdi> مقابل <bdi>{_count(original,"hit5_successes","retrieval_denominator")}</bdi> للأصل. وأعاد نتائج على <bdi>{_count(b,"no_answer_false_positives","no_answer_completed_denominator")}</bdi> من أسئلة عدم وجود إجابة، مقابل <bdi>{_count(old,"no_answer_false_positives","no_answer_completed_denominator")}</bdi> للمحدد المتأخر. لذلك لا يثبت فوزًا في كل مقاييس الجودة.</p>')
        pieces.append(f'<p>المسار السريع بلا طلبات نموذج <bdi>rules-status-duckling-eg</bdi> سجل <bdi>Hit@1 {_count(f,"hit1_successes","retrieval_denominator")}</bdi> و<bdi>p95 {f["latency_p95_ms"]:.1f} ms</bdi>، بينما المسار الأولي أعلاه سجل <bdi>{b["latency_p95_ms"]:.1f} ms</bdi>، والأصل <bdi>{original["latency_p95_ms"]:.1f} ms</bdi>. هذه أزمنة تشغيل مرصودة، وليست ضمانًا لزمن جهاز آخر.</p>')
    if len(pieces) == 1: pieces.append('<p class="muted">الاستنتاجات التأكيدية تنتظر تقارير المجموعة الجديدة.</p>')
    pieces.append('<p>المقامات وفواصل الثقة واللغة ونوع المستند والاقتباسات مذكورة تحت كل مجموعة. شرائح الاقتباس وإعادة الصياغة مرتبطة بالموضوع ولغة المصدر، فلا تثبت سببية لطريقة صياغة السؤال. لا توجد أمثلة منتقاة من أسئلة النجاح أو الفشل.</p></section>')
    return ''.join(pieces)


def _scatter(runs):
    esc = lambda x: html.escape(str(x))
    xmax = max([r["summary"]["latency_p95_ms"] or 0 for r in runs] + [1])
    parts = ['<svg viewBox="0 0 850 330" role="img" aria-label="Hit@1 مقابل زمن الاستجابة p95"><path d="M65 25V275H790" fill="none" stroke="#637787"/>']
    for tick in range(6):
        y = 275 - 240 * tick / 5
        parts.append(f'<path d="M65 {y}H790" stroke="#dce5e9"/><text x="52" y="{y+4}" text-anchor="end">{tick*20}%</text>')
        x = 65 + 700 * tick / 5
        parts.append(f'<text x="{x}" y="295" text-anchor="middle">{xmax*tick/5:.0f}</text>')
    parts.append('<text x="400" y="323" text-anchor="middle">p95 end-to-end (ms) ↓</text><text x="75" y="18">Hit@1 ↑</text>')
    frontier = sorted([r for r in runs if r.get("pareto_hit1_p95")], key=lambda r:r["summary"]["latency_p95_ms"])
    coords = ' '.join(f'{65+700*r["summary"]["latency_p95_ms"]/xmax:.1f},{275-240*r["summary"]["hit@1"]:.1f}' for r in frontier)
    parts.append(f'<polyline points="{coords}" fill="none" stroke="#247e67" stroke-dasharray="5 5"/>')
    label_boxes = []
    for i, run in enumerate(runs):
        latency, quality = run["summary"]["latency_p95_ms"], run["summary"]["hit@1"]
        if latency is None or quality is None:
            continue
        x, y = 65 + 700 * latency / xmax, 275 - 240 * quality
        label_x, label_y = x+10, y-8
        for radius in range(0, 110, 15):
            found = False
            for dx, dy in ((10+radius, -8), (10+radius, 12+radius), (10, -8-radius), (10+radius, -8-radius), (10, 12+radius)):
                lx, ly = min(800, max(70, x+dx)), min(265, max(30, y+dy))
                box = (lx-2, ly-12, lx+21, ly+3)
                if not any(box[0] < b[2] and b[0] < box[2] and box[1] < b[3] and b[1] < box[3] for b in label_boxes):
                    label_x, label_y = lx, ly; label_boxes.append(box); found = True; break
            if found: break
        if abs(label_x-x) + abs(label_y-y) > 25:
            parts.append(f'<path d="M{x:.1f} {y:.1f}L{label_x:.1f} {label_y-4:.1f}" stroke="#96a7b2" stroke-width=".6"/>')
        parts.append(f'<circle cx="{x:.1f}" cy="{y:.1f}" r="7" fill="{COLORS[i%len(COLORS)]}" stroke="white" stroke-width="2"><title>#{i+1} {esc(run["label"])}; Hit@1={quality:.3f}; p95={latency:.1f}ms</title></circle><text x="{label_x:.1f}" y="{label_y:.1f}">{i+1}</text>')
    return '<div class="plot-scroll">' + ''.join(parts) + '</svg></div>'


def _bars(runs):
    keys = (("hit@1", "Hit@1 ↑"), ("hit@5", "Hit@5 ↑"), ("recall@10", "Recall@10 ↑"), ("no_answer_false_positive_rate", "No-answer FP ↓"), ("answerable_abstention_rate", "False abstention ↓"))
    cells = []
    for key, label in keys:
        height = len(runs) * 27 + 25
        marks = [f'<div class="chart"><h3>{label}</h3><svg viewBox="0 0 480 {height}" role="img" aria-label="{label}">']
        for i, run in enumerate(runs):
            value, y = run["summary"].get(key), i * 27 + 10
            marks.append(f'<text x="5" y="{y+12}">{i+1}</text>')
            if value is not None:
                marks.append(f'<rect x="35" y="{y}" width="{max(0,min(1,value))*360:.1f}" height="16" rx="3" fill="{COLORS[i%len(COLORS)]}"><title>{html.escape(run["label"])}: {value:.4f}</title></rect><text x="{40+max(0,min(1,value))*360:.1f}" y="{y+12}">{value*100:.1f}%</text>')
            else:
                marks.append(f'<text x="40" y="{y+12}">—</text>')
        cells.append(''.join(marks) + '</svg></div>')
    return '<div class="charts">' + ''.join(cells) + '</div>'


def render(data, path):
    esc = lambda x: html.escape(str(x))
    pct = lambda x: esc(_fmt(x, True))
    fmt = lambda x: esc(_fmt(x))
    names = {"development": "التطوير واختيار الإعدادات", "reused_validation": "التحقق المعاد استخدامه — ليس اختبارًا غير مرئي", "prospective_confirmation": "التأكيد المستقبلي على عائلات جديدة", "documents_confirmation": "تأكيد مستقل للمستندات والفواتير والشعر وPowerPoint"}
    pieces = ['<!doctype html><html lang="ar" dir="rtl"><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>مقارنة معماريات توجيه البحث</title><style>body{font:16px/1.75 system-ui;background:#f2f6f8;color:#1d3344;margin:0}main{max-width:1450px;margin:auto;padding:2rem}h1,h2,h3{line-height:1.4}section,.notice{background:white;padding:1.4rem;margin:1.5rem 0;border:1px solid #dce5ea;border-radius:14px}.notice{border-right:5px solid #247e67}p{max-width:1050px}.scroll{overflow:auto}table{border-collapse:collapse;width:100%;font-size:13px}th,td{padding:.6rem;border-bottom:1px solid #d4e0e5;text-align:right;white-space:nowrap}th{background:#eaf2f5;position:sticky;top:0}td:first-child{font-weight:600}svg{width:100%;max-height:620px;direction:ltr;font:12px system-ui}.charts{display:grid;grid-template-columns:repeat(auto-fit,minmax(380px,1fr));gap:1rem}.chart{border:1px solid #e2e9ed;border-radius:8px;padding:.6rem}.config,code{direction:ltr;unicode-bidi:isolate}.config{display:block;white-space:normal;min-width:440px;font-size:12px}summary{cursor:pointer;font-weight:600}a{color:#176c90}.muted{color:#5e727f}.tag{background:#e3f2eb;padding:.2rem .5rem;border-radius:6px}pre{direction:ltr;text-align:left;overflow:auto;font-size:12px}nav a{margin-left:1.2rem}@media(max-width:700px){main{padding:.8rem}.charts{display:block}}</style><main><h1>مقارنة معماريات توجيه البحث</h1><p>الهدف: إصابة أولى أعلى مع زمن استجابة أسرع، مع إظهار تكلفة الطلبات والامتناع الخاطئ. كل رسم ومقارنة أدناه يخصان مجموعة مصادر وجزء بيانات واحدًا.</p><div class="notice">لا تُرتَّب النسب بين مجموعات مصادر مختلفة. بيانات hard-v2 التي سبق استخدامها دليل تطوير أو تحقق معاد الاستخدام؛ التأكيد المستقل يخص المجموعة المستقبلية الجديدة وحدها. الأرقام ليست تقديرًا لجودة الوسائط الطبيعية.</div><nav><a href="#development">التطوير</a><a href="#reused_validation">التحقق المعاد</a><a href="#prospective_confirmation">التأكيد المستقبلي</a><a href="#thresholds">حد 0.6 مقابل 0.7</a><a href="routing-dashboard.json">JSON كامل بمعرّفات ثابتة</a></nav>']
    pieces[0] = pieces[0].replace('</style>', 'code{overflow-wrap:anywhere}bdi{direction:ltr;unicode-bidi:isolate}nav{display:flex;flex-wrap:wrap;gap:.7rem}nav a{margin:0}details{margin:1rem 0}details[open]{padding-bottom:.5rem}.runname{font-weight:650;min-width:200px}.plot-scroll,.chart{overflow:auto;direction:ltr}.chart h3{direction:rtl}.plot-scroll svg{min-width:680px}.chart svg{min-width:360px}@media(max-width:700px){section{padding:1rem}.config{min-width:300px}}</style>')
    pieces[0] = pieces[0].replace('</nav>', '<a href="#documents_confirmation">المستندات والقصائد</a><a href="#findings">الاستنتاجات</a></nav>')
    if data.get('purpose') == 'product_regression':
        names = dict(names, prospective_confirmation='إعادة اختبار المنتج — الوسائط', documents_confirmation='إعادة اختبار المنتج — المستندات والقصائد')
        pieces[0] = pieces[0].replace('مقارنة معماريات توجيه البحث', 'قبول إعدادات البحث ونموذج القرار')
        start = pieces[0].index('<div class="notice">')
        end = pieces[0].index('</nav>', start) + len('</nav>')
        pieces[0] = pieces[0][:start] + '<div class="notice">إعادة اختبار للمنتج على بيانات مجمدة استُخدمت سابقًا؛ لا تدّعي تأكيدًا مستقلًا جديدًا. العينات اصطناعية، ولا تمثل انتشار الحالات في الاستخدام الطبيعي. تُقارن الإعدادات داخل كل مجموعة فقط.</div><nav><a href="#findings">النتائج</a><a href="#prospective_confirmation">الوسائط</a><a href="#documents_confirmation">المستندات</a><a href="routing-dashboard.json">كل القياسات ومعرّفات التشغيل</a></nav>' + pieces[0][end:]
    pieces.append(_findings(data))
    freeze = data.get("confirmation_freeze")
    if freeze:
        pieces.append(f'<p class="muted">الإعدادات التأكيدية جُمّدت وفق <a href="{esc(Path(freeze["path"]).as_uri())}">خطة الاختيار</a> بتاريخ <bdi>{esc(freeze["data"].get("frozen_at"))}</bdi>. بصمة الخطة: <code>{esc(freeze["sha256"])}</code>.</p>')
    native_freeze = data.get("native_confirmation_freeze")
    if native_freeze:
        pieces.append(f'<p class="muted"><a href="{esc(Path(native_freeze["path"]).as_uri())}">خطة التنفيذ الأصلي التي جُمّدت قبل قياساته</a> · <code>{esc(native_freeze["sha256"])}</code>. تتضمن بصمات المصدر والثنائي وسياسات الوقت الأصلية.</p>')
    for section in data["sections"]:
        runs, kind = section["runs"], section["kind"]
        if data.get('purpose') == 'product_regression' and not runs:
            continue
        pieces.append(f'<section id="{kind}"><h2>{names[kind]}</h2>')
        if not runs:
            pieces.append('<p class="muted">لا توجد تقارير مكتملة مختارة لهذا القسم بعد. لا تُستنتج نتائج أو قياسات زمن.</p></section>')
            continue
        pieces.append(f'<p>الجزء: <code>{esc(section["split"])}</code> · بصمة المصادر: <code>{esc(section["suite_sha256"])}</code>. أول تشغيل هو المرجع؛ المقارنات تتحقق من تطابق الأسئلة والتكرارات والأحكام وبصمة التقييم.</p>')
        if kind == "reused_validation":
            pieces.append('<p><strong>هذه بيانات سبق استخدامها، فلا تُسمى تأكيدًا مستقلاً أو اختبارًا غير مرئي.</strong></p>')
        pieces.append('<h3>Hit@1 مقابل p95 — حد باريتو داخل هذا القسم</h3><p class="muted">أعلى وأقرب لليسار أفضل. الخط المتقطع يربط الإعدادات غير المُهيمَن عليها بالنقاط فقط؛ عدم اليقين قد يغير الاختيار. الأرقام تربط النقاط بصفوف الجدول.</p>' + _scatter(runs) + _bars(runs))
        rows, costs, configs, slices, diagnostics, paired = [], [], [], [], [], []
        for i, run in enumerate(runs, 1):
            s = run["summary"]
            ci = run["vs_baseline"]["hit@1"]
            interval = '—' if ci is None else f'{ci["difference"]*100:+.1f} [{ci["low"]*100:+.1f}, {ci["high"]*100:+.1f}] pp; {ci["families"]} families'
            raw = Path(run["report"]).as_uri()
            title = f'<span class="runname"><bdi>{esc(run.get("name", "run"))}</bdi></span><br><bdi>{esc(run["config"].get("implementation"))}</bdi><details><summary>المعاملات</summary><span class="config">{esc(run["label"])}</span></details>'
            ratio = lambda key, n, d: pct(s[key]) + '<br><bdi>' + _count(s,n,d) + '</bdi>'
            rows.append([str(i), title, fmt(s["samples"]), ratio("hit@1","hit1_successes","retrieval_denominator"), ratio("hit@5","hit5_successes","retrieval_denominator"), pct(s["recall@10"]), ratio("no_answer_false_positive_rate","no_answer_false_positives","no_answer_completed_denominator"), ratio("answerable_abstention_rate","false_abstention_count","false_abstention_completed_denominator"), fmt(s["latency_p50_ms"]), fmt(s["latency_p95_ms"]), esc(interval), fmt(s["errors"]), '<span class="tag">باريتو</span>' if run["pareto_hit1_p95"] else '', f'<a href="{esc(raw)}">JSON المصدر</a>'])
            costs.append([str(i)] + [fmt(s.get(k)) for k in ("model_requests", "plan_model_requests", "post_fetch_model_requests", "router_status_model_requests", "selector_model_requests", "selector_trigger_queries", "selector_executed_queries", "model_input_tokens", "model_output_tokens", "model_usage_records", "model_cost_reported", "model_error_or_fallback_events", "call_count_unknown_events", "failed_request_attempts")])
            configs.append([str(i)] + [esc(_fmt(run["config"].get(k))) for k in PARAMS])
            for name, sub in run["slices"].items():
                slices.append([str(i), '<bdi>'+esc(name)+'</bdi>', fmt(sub["samples"]), pct(sub.get("hit@1"))+'<br><bdi>'+_count(sub,"hit1_successes","retrieval_denominator")+'</bdi>', pct(sub.get("hit@5"))+'<br><bdi>'+_count(sub,"hit5_successes","retrieval_denominator")+'</bdi>', pct(sub.get("recall@10")), pct(sub.get("no_answer_false_positive_rate"))+'<br><bdi>'+_count(sub,"no_answer_false_positives","no_answer_completed_denominator")+'</bdi>', pct(sub.get("answerable_abstention_rate"))+'<br><bdi>'+_count(sub,"false_abstention_count","false_abstention_completed_denominator")+'</bdi>', fmt(sub["latency_p95_ms"]), fmt(sub["model_requests"])])
            for reference, values in (("الأصل", run["vs_baseline"]), ("المحدد المتأخر 0.7", run.get("vs_late_t07"))):
                for metric, value in (values or {}).items():
                    paired.append([str(i), esc(reference), '<bdi>'+esc(metric)+'</bdi>', '<bdi>'+esc(_interval(value))+'</bdi>', fmt(value.get("families") if value else None), fmt(value.get("samples") if value else None)])
            d = run["planner_diagnostics"]
            diagnostics.append([str(i)] + [fmt(d.get(k)) for k in ("with_gold_and_plan", "gold_modified", "modified_precision", "modified_recall", "false_added_modified_rate", "exact_bounds_recall", "kinds_exact_accuracy", "status_candidate_accuracy", "model_errors")])
        pieces.append(_table(["#", "الإعداد الكامل", "N", "Hit@1 ↑", "Hit@5 ↑", "Recall@10 ↑", "No-answer FP ↓", "الامتناع الخاطئ ↓", "p50 ms", "p95 ms", "Δ Hit@1 [95% CI]", "الأخطاء", "باريتو", "البيانات"], rows))
        pieces.append('<details open><summary>مقارنة زوجية مع الأصل ومع الطريقة المتأخرة السابقة</summary><p>الفروق هي المرشح ناقص المرجع، بالنقاط المئوية. الإيجابيات الكاذبة والامتناع الخاطئ أفضل عندما ينخفضان. فاصل يشمل الصفر لا يحسم اتجاه الفرق. فواصل وصفية دون تصحيح لتعدد المقارنات.</p>' + _table(["#", "المرجع", "المقياس", "Δ [95% CI]", "العائلات", "المشاهدات الزوجية"], paired) + '</details>')
        pieces.append('<p class="muted">فاصل الثقة يعيد سحب عائلات المصادر كاملةً، 2000 مرة ببذرة 42. أخطاء البحث تُحسب صفرًا في مقاييس الاسترجاع الأساسية. الإيجابيات الكاذبة والامتناع الخاطئ يشملان الاستجابات المكتملة فقط؛ المقامات محفوظة في JSON.</p><details open><summary>الطلبات والتكلفة المرصودة</summary><p>عمود ما بعد الجلب يشمل مرحلتي الحالة والاختيار؛ لا تجمع أعمدة المراحل. طلب الاختيار المتداخل يُحسب مرة واحدة. الشرطتان تعنيان غياب القياس. التوكنات قد تكون جزئية؛ لا نُحوّلها إلى سعر مالي مفترض.</p>')
        pieces.append(_table(["#", "إجمالي طلبات النموذج", "خطة", "بعد الجلب شاملًا", "حالة", "اختيار", "تفعيل الاختيار", "تنفيذ الاختيار", "توكنات دخول", "توكنات خروج", "سجلات الاستخدام", "تكلفة مبلغ عنها", "خطأ/رجوع", "أعداد مجهولة", "محاولات فاشلة"], costs) + '</details>')
        pieces.append('<details><summary>اللغة والشخصية والوسائط وفئات المستند والاقتباسات</summary><p>كل القيم تضم المقامات الفعلية. شرائح الاقتباس وإعادة الصياغة وصفية ومختلفة في الموضوع ولغة المصدر؛ لا تقارنها كاختبار سببي. لا نجمع النسب عبر مجموعات المصادر.</p>' + _table(["#", "الشريحة", "N", "Hit@1", "Hit@5", "Recall@10", "No-answer FP", "الامتناع الخاطئ", "p95 ms", "طلبات النموذج"], slices) + '</details>')
        pieces.append('<details><summary>الإعدادات الدقيقة وبوابات القرار</summary>' + _table(["#"] + list(PARAMS), configs) + '<p>القيمة — تعني إعدادًا غير مصرح به في التقرير؛ راجع بيانات المصدر. لا نفترض أن الثقة معايرة.</p></details>')
        pieces.append('<details><summary>تشخيص تفسير الوقت والحالة بعد التقييم</summary>' + _table(["#", "خطة+gold", "وقت تعديل gold", "دقة التعديل", "تغطية التعديل", "إضافة تعديل خطأ", "حدود زمن صحيحة", "نوع صحيح", "حالة صحيحة عند وجود مرشح", "خطأ نموذج"], diagnostics) + '</details>')
        audit = section.get("dataset_audit")
        if audit:
            pieces.append('<details><summary>تدقيق سلامة المصادر واكتمال الفهرسة وملاحظات المتحدث</summary><p>يتحقق التدقيق من قائمة الملفات الحقيقية والبصمات وأوقات التعديل وتطابق مسارات الفهرس وحالات الاكتمال. البحث عن حقول gold في النص المفهرس فحص محدد، وليس برهانًا عامًا على غياب كل أنواع التسرب. لملفات PowerPoint تُراجع أدلة الشريحة الثانية الموجودة في ملاحظات المتحدث.</p><pre>'+esc(json.dumps(audit,ensure_ascii=False,indent=2))+'</pre></details>')
        pieces.append('</section>')
    pieces.append('<section id="thresholds"><h2>حد 0.6 مقابل 0.7 وبوابتا التقديم وnone</h2><p>إعادة تشغيل القرارات المسجلة على بيانات التطوير فقط: <strong>لا استدلال جديد ولا قياس جديد للزمن</strong>. خفض حد تقديم نتيجة وخفض حد none قراران مختلفان. نتائج التشغيل الفعلي تبقى في أقسامها أعلاه.</p>')
    actual_rows = []
    for section in data["sections"]:
        pair = section.get("threshold_pair")
        if not pair: continue
        for label, summary in (("0.7", pair["reference_summary"]), ("0.6", pair["candidate_summary"])):
            actual_rows.append([esc(names[section["kind"]]), label, pct(summary["hit@1"])+"<br><bdi>"+_count(summary,"hit1_successes","retrieval_denominator")+"</bdi>", pct(summary["hit@5"]), pct(summary["no_answer_false_positive_rate"])+"<br><bdi>"+_count(summary,"no_answer_false_positives","no_answer_completed_denominator")+"</bdi>", pct(summary["answerable_abstention_rate"])+"<br><bdi>"+_count(summary,"false_abstention_count","false_abstention_completed_denominator")+"</bdi>", fmt(summary["latency_p95_ms"]), '<bdi>'+esc(_interval(pair["paired_ci"]["hit@1"]))+'</bdi>' if label=="0.6" else "المرجع"])
    if actual_rows:
        pieces.append('<h3>تشغيلات فعلية زوجية عند 0.6 و0.7</h3><p>هذه تشغيلات فعلية مستقلة على الأسئلة نفسها. خفض الحد لم يضمن ارتفاع Hit@1 أو انخفاض الزمن؛ قد تختلف تنبؤات النموذج وحالة التشغيل بين القياسين. الجدول التالي منفصل عن إعادة استخدام القرارات المسجلة.</p>'+_table(["المجموعة", "الحد", "Hit@1", "Hit@5", "No-answer FP", "امتناع خاطئ", "p95 ms", "Δ Hit@1: 0.6 − 0.7 [95% CI]"], actual_rows)+'<h3>إعادة تشغيل سياسة الحد على التطوير</h3>')
    replay = data.get("threshold_replay")
    if replay:
        payload = replay["data"]
        chosen = [x for x in payload.get("shared", []) if x.get("promotion_threshold") in (.6, .7)]
        sweep_rows = []
        for item in chosen + payload.get("split", []):
            s = item["summary"]
            sweep_rows.append([fmt(item.get("promotion_threshold")), fmt(item.get("abstention_threshold"))] + [pct(s.get(k)) for k in ("hit@1", "hit@5", "recall@10", "no_answer_false_positive_rate", "answerable_false_abstention")] + [fmt(item.get("promotions")), fmt(item.get("empty_primary"))])
        pieces.append(_table(["حد التقديم", "حد none", "Hit@1", "Hit@5", "Recall@10", "No-answer FP", "امتناع خاطئ", "تقديمات", "إفراغات"], sweep_rows))
        pieces.append(f'<p><a href="{esc(Path(replay["path"]).as_uri())}">JSON إعادة التشغيل</a> · <code>{esc(replay["sha256"])}</code></p>')
    else:
        pieces.append('<p class="muted">لم يُرفق ملف إعادة تشغيل بعد. لا تُختلق مقارنة بين الحدين.</p>')
    pieces.append('</section><section><h2>حدود الاستنتاج والمنهج</h2><p>التحقق يعزل كل مجموعة مصادر وجزء بيانات. لا توجد مقارنة زوجية بين hard-v2 والمجموعة المستقبلية. الوسائط الاصطناعية والصوت المركب والفيديو الصامت ضوابط تجريبية، وليست عينة ممثلة لاستخدام الناس. زمن الاستجابة هو الزمن الكلي المسجل، والاستخدام هو القياس المتاح فقط. إعادة التشغيل تختبر سياسة القرار دون تغيير توقعات النموذج.</p><p><a href="routing-dashboard.json">كل الملخصات، الإعدادات، البصمات، معرّفات التشغيل والأسئلة، وفواصل الثقة</a></p></section></main></html>')
    Path(path).write_text(''.join(pieces), encoding="utf-8")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    for flag in ("dev", "validation", "prospective", "documents"):
        parser.add_argument("--" + flag, nargs="+", type=Path, default=[])
    parser.add_argument("--validation-split", choices=("validation", "test"), default="validation")
    parser.add_argument("--sweep", type=Path)
    parser.add_argument("--freeze-plan", type=Path)
    parser.add_argument("--native-plan", type=Path)
    parser.add_argument("--out", type=Path, default=Path("target/bench/routing-v3"))
    args = parser.parse_args(argv)
    result = build(dev=args.dev, validation=args.validation, prospective=args.prospective, documents=args.documents, validation_split=args.validation_split, sweep=args.sweep, freeze_plan=args.freeze_plan, native_plan=args.native_plan, out=args.out)
    print(json.dumps({"html": str((args.out / "index.html").resolve()), "sections": {s["kind"]: len(s["runs"]) for s in result["sections"]}}, sort_keys=True))


if __name__ == "__main__":
    main()
