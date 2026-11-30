#!/usr/bin/env python3
"""Bounded, synthetic native/legacy OCR comparison; never reads the user's index.

Requires Pillow with libraqm, the repository reference screenshot, and explicitly
provided existing OCR executables/models. Outputs JSON; writes fixtures only to a
temporary directory. One cold native process is timed per image; the legacy helper
is started once and its separate startup time is reported.
"""
import argparse
import json
import os
import select
import subprocess
import tempfile
import time
import unicodedata
from pathlib import Path
from PIL import Image, ImageDraw, ImageFont, features

ROOT = Path(__file__).resolve().parents[2]

def distance(a, b):
    a = unicodedata.normalize("NFC", a).strip()
    b = unicodedata.normalize("NFC", b).strip()
    previous = list(range(len(b) + 1))
    for i, x in enumerate(a, 1):
        row = [i]
        for j, y in enumerate(b, 1):
            row.append(min(row[-1] + 1, previous[j] + 1, previous[j-1] + (x != y)))
        previous = row
    return previous[-1] / max(1, len(a))

def line_with_deadline(proc, timeout):
    deadline = time.monotonic() + timeout
    buffer = getattr(proc, "_pending_output", b"")
    while b"\n" not in buffer:
        remaining = deadline - time.monotonic()
        if remaining <= 0 or not select.select([proc.stdout], [], [], remaining)[0]:
            proc.kill(); proc.wait(); raise TimeoutError("OCR helper timed out")
        chunk = os.read(proc.stdout.fileno(), 4096)
        if not chunk: raise RuntimeError("OCR helper exited")
        buffer += chunk
        if len(buffer) > 1024 * 1024: raise RuntimeError("OCR helper reply exceeds 1 MiB")
    line, proc._pending_output = buffer.split(b"\n", 1)
    return json.loads(line)

def generate(directory, reference=None):
    if not features.check("raqm"):
        raise RuntimeError("Pillow libraqm support is required for Arabic shaping")
    reference = Path(reference) if reference else ROOT / "tests/reference/screen.png"
    if not reference.is_file():
        raise RuntimeError(f"Reference image is missing: {reference}; provide --reference IMAGE")
    screenshot = Image.open(reference).convert("RGB")
    if screenshot.width < 1400 or screenshot.height < 650:
        raise RuntimeError("Reference image must be at least 1400 by 650 pixels for bounded overlays")
    fonts = {
        "latin": "/usr/share/fonts/liberation/LiberationSans-Regular.ttf",
        "chinese": "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
        "arabic": "/usr/share/fonts/noto/NotoNaskhArabic-Regular.ttf",
    }
    cases = [
        ("english", "Snapx search 123", "latin", False),
        ("chinese", "你好世界", "chinese", False),
        ("arabic", "مرحبا بالعالم", "arabic", False),
        ("rotated_english", "Rotate 123", "latin", True),
    ]
    output = []
    for name, expected, language, rotated in cases:
        image = screenshot.copy()
        draw = ImageDraw.Draw(image)
        draw.rectangle((270, 70, 1380, 590), fill="white")
        font = ImageFont.truetype(fonts[language], 54)
        if rotated:
            strip = Image.new("RGB", (620, 90), "white")
            ImageDraw.Draw(strip).text((12, 10), expected, font=font, fill="black")
            image.paste(strip.rotate(90, expand=True), (420, 100))
        else:
            draw.text((300, 120), expected, font=font, fill="black", direction="rtl" if language == "arabic" else None)
        path = directory / (name + ".png")
        image.save(path)
        output.append((name, path, expected))
    output.append(("redacted_reference", reference, ""))
    return output

def parity_gate(cases):
    """Conservative gate: never replace a functioning OCR backend on a quality regression.

    Cold/warm timings are reported, but cannot establish a speedup because their
    process lifetimes differ. Passing this small corpus is necessary, not broad parity.
    """
    failures = []
    for case in cases:
        reasons = []
        if case["native"] is None:
            reasons.append("native process failed")
        elif case.get("native_truncated"):
            reasons.append("native output truncated")
        elif case["expected"]:
            if case["native_cer"] > case["legacy_cer"]:
                reasons.append("character error rate regressed")
            expected = "".join(case["expected"].split())
            actual = "".join(case["native"].split())
            if expected not in actual:
                reasons.append("expected text missing")
        elif case["native"] != case["legacy"]:
            reasons.append("reference text differs; manual quality review required")
        if reasons:
            failures.append({"case": case["case"], "reasons": reasons})
    return {"passed": not failures, "failures": failures,
            "criteria": ["native exits successfully without truncation", "known text remains present",
                         "native CER does not exceed legacy CER", "reference text stays equal"],
            "replacement_authorized": False,
            "limitation": "Passing this synthetic corpus is necessary but does not establish broad document or OCR-box parity."}

def main():
    parser=argparse.ArgumentParser()
    for key in ("native", "helper", "runtime", "detector", "recognizer"):
        parser.add_argument("--" + key, required=True)
    parser.add_argument("--tessdata", help="optional directory containing ara.traineddata")
    parser.add_argument("--native-arabic", action="store_true", help="also pass tessdata to the experimental native command")
    parser.add_argument("--reference", help="redacted reference image, at least 1400 by 650 pixels")
    parser.add_argument("--output", type=Path, help="also write the machine-readable report here")
    parser.add_argument("--require-parity", action="store_true", help="exit nonzero if any conservative quality gate fails")
    args=parser.parse_args()
    if args.native_arabic and not args.tessdata: parser.error("--native-arabic requires --tessdata")
    with tempfile.TemporaryDirectory(prefix="snapx-ocr-benchmark-") as tmp:
        tmp = Path(tmp)
        env = os.environ.copy()
        env["SNAPX_ROOT"] = str(tmp / "profile")
        env.update({"XDG_CONFIG_HOME":str(tmp / "config"), "XDG_DATA_HOME":str(tmp / "data"), "XDG_CACHE_HOME":str(tmp / "cache"), "SNAPX_OCR_MODEL":"v5",
                    "HTTP_PROXY":"http://127.0.0.1:9", "HTTPS_PROXY":"http://127.0.0.1:9", "ALL_PROXY":"http://127.0.0.1:9", "NO_PROXY":""})
        cases = generate(tmp, args.reference)
        start=time.monotonic()
        helper=subprocess.Popen([args.helper], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, bufsize=0, env=env)
        try:
            ready=line_with_deadline(helper, 30)
            if not ready.get("ready"): raise RuntimeError("legacy OCR helper failed to start")
            startup=time.monotonic()-start
            results=[]
            for name,path,expected in cases:
                start=time.monotonic()
                try:
                    command=[args.native,"--page"]
                    if args.native_arabic: command += ["--arabic-tessdata",args.tessdata]
                    command += [args.runtime,args.detector,args.recognizer,str(path)]
                    native=subprocess.run(command, capture_output=True,text=True,timeout=25,env=env)
                    native_result=json.loads(native.stdout).get("result", {}) if native.returncode == 0 else {}
                    native_text=native_result.get("text")
                    native_truncated=native_result.get("truncated", False)
                    native_lines=native_result.get("lines", [])
                    native_error=native.stderr[-300:] if native.returncode else None
                except (subprocess.TimeoutExpired, ValueError, KeyError) as error:
                    native_text=None; native_error=str(error)[-300:]; native_truncated=False; native_lines=[]
                native_seconds=time.monotonic()-start
                start=time.monotonic()
                helper.stdin.write((json.dumps({"path":str(path),"boxes":True})+"\n").encode()); helper.stdin.flush()
                legacy_reply=line_with_deadline(helper,30)
                legacy=legacy_reply.get("text","")
                if args.tessdata:
                    try:
                        tess=subprocess.run(["tesseract",str(path),"stdout","--tessdata-dir",args.tessdata,"-l","ara","--psm","3"],capture_output=True,text=True,timeout=20,env=env)
                        arabic=tess.stdout.strip() if tess.returncode == 0 else ""
                        if sum(0x621 <= ord(ch) <= 0x63a or 0x641 <= ord(ch) <= 0x64a for ch in arabic) >= 3:
                            legacy = (legacy + "\n" + arabic).strip()
                    except subprocess.TimeoutExpired: pass
                legacy_seconds=time.monotonic()-start
                results.append({"case":name,"expected":expected,"native":native_text,"native_seconds":round(native_seconds,3),"native_cer":None if native_text is None or not expected else round(distance(expected,native_text),3),"native_error":native_error,"native_truncated":native_truncated,"native_lines":len(native_lines),"legacy":legacy,"legacy_seconds":round(legacy_seconds,3),"legacy_cer":None if not expected else round(distance(expected,legacy),3)})
            report={"schema_version":1,"native_backend":"experimental axis-aligned PP-OCRv5 page pipeline",
                    "legacy_backend":ready.get("model"),"arabic_tesseract_enabled":bool(args.tessdata),
                    "native_arabic_tesseract_enabled":args.native_arabic,
                    "timing_scope":"One cold native process per image; persistent legacy helper, startup reported separately. Not directly comparable.",
                    "legacy_startup_seconds":round(startup,3),"cases":results,"parity_gate":parity_gate(results)}
            output=json.dumps(report,ensure_ascii=False,indent=2)+"\n"
            if args.output:
                args.output.parent.mkdir(parents=True,exist_ok=True);args.output.write_text(output)
            print(output,end="")
            if args.require_parity and not report["parity_gate"]["passed"]:
                return 1
            return 0
        finally:
            helper.kill(); helper.wait()
if __name__ == "__main__": raise SystemExit(main())
