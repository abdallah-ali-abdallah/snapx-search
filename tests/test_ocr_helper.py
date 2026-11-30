"""The remaining Python runtime helper's model selection and JSON-lines contract.

These tests use fake inference results; native/Python recognition quality is
checked separately by scripts/testbed/benchmark_native_ocr.py with real models.
"""
import contextlib
import importlib.util
import io
import json
from pathlib import Path
import runpy
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch


SOURCE = Path(__file__).resolve().parents[1] / "ocr/snapx_ocr.py"
SPEC = importlib.util.spec_from_file_location("snapx_ocr_contract", SOURCE)
HELPER = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(HELPER)


def probe_modules(providers):
    return {
        "cv2": SimpleNamespace(FONT_HERSHEY_SIMPLEX=0, putText=lambda *_: None),
        "numpy": SimpleNamespace(uint8=int, full=lambda *_: object()),
        "onnxruntime": SimpleNamespace(get_available_providers=lambda: providers),
    }


class HelperTests(unittest.TestCase):
    def model(self, providers, override=None, cpus=8):
        created = []
        fake_ort = SimpleNamespace(get_available_providers=lambda: providers)
        fake_rapid = SimpleNamespace(
            ModelType=SimpleNamespace(MOBILE="mobile"),
            OCRVersion=SimpleNamespace(PPOCRV5="v5", PPOCRV6="v6"),
            RapidOCR=lambda **kwargs: created.append(kwargs) or "inference",
        )
        with patch.dict("sys.modules", onnxruntime=fake_ort, rapidocr=fake_rapid), \
             patch.dict(HELPER.os.environ, {"SNAPX_OCR_MODEL": override} if override else {}, clear=True), \
             patch.object(HELPER.os, "cpu_count", return_value=cpus):
            result = HELPER.engine()
        return result, created[0]["params"]

    def test_cpu_defaults_to_v5_mobile_and_bounded_thread_selection(self):
        result, params = self.model(["CPUExecutionProvider"])
        self.assertEqual(result, ("inference", "PP-OCRv5 (CPU)"))
        self.assertEqual(params["Det.ocr_version"], "v5")
        self.assertEqual(params["Rec.model_type"], "mobile")
        self.assertEqual(params["EngineConfig.onnxruntime.intra_op_num_threads"], 4)
        self.assertNotIn("EngineConfig.onnxruntime.use_cuda", params)
        for cpus in (None, 1, 2):
            self.assertEqual(self.model([], cpus=cpus)[1]["EngineConfig.onnxruntime.intra_op_num_threads"], 2)

    def test_gpu_defaults_and_explicit_model_overrides_are_preserved(self):
        result, params = self.model(["CUDAExecutionProvider"])
        self.assertEqual(result[1], "PP-OCRv6 (CUDA)")
        self.assertEqual(params["Det.ocr_version"], "v6")
        self.assertTrue(params["EngineConfig.onnxruntime.use_cuda"])
        self.assertNotIn("Det.model_type", params)
        self.assertEqual(self.model(["CUDAExecutionProvider"], "v5")[0][1], "PP-OCRv5 (CUDA)")
        self.assertEqual(self.model(["CPUExecutionProvider"], "v6")[0][1], "PP-OCRv6 (CPU)")

    def test_offline_mode_requires_cached_valid_models_without_downloading(self):
        class Download:
            @staticmethod
            def check_file_sha256(path, expected):
                return path.read_bytes() == expected.encode()

            @classmethod
            def run(cls, request):
                raise AssertionError("network download attempted")

        HELPER.require_cached_models(Download)
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "model.onnx"
            request = SimpleNamespace(save_path=path, sha256="good")
            with self.assertRaisesRegex(RuntimeError, "model missing or invalid"):
                Download.run(request)
            path.write_bytes(b"bad")
            with self.assertRaisesRegex(RuntimeError, "model missing or invalid"):
                Download.run(request)
            path.write_bytes(b"good")
            self.assertIsNone(Download.run(request))

    def call_main(self, lines, engine):
        output, errors = io.StringIO(), io.StringIO()
        with patch.object(HELPER, "verified_engine", side_effect=engine), \
             patch.object(HELPER.sys, "stdin", io.StringIO(lines)), \
             contextlib.redirect_stdout(output), contextlib.redirect_stderr(errors):
            status = HELPER.main()
        return status, [json.loads(line) for line in output.getvalue().splitlines()], errors.getvalue()

    def test_auto_tries_second_model_if_first_cannot_read(self):
        for providers, preferred, fallback in [
            (["CPUExecutionProvider"], "v5", "v6"),
            (["CUDAExecutionProvider"], "v6", "v5"),
        ]:
            with self.subTest(preferred=preferred):
                def build(candidate):
                    words = ["Snapx"] if candidate == preferred else ["Snapx", "572"]
                    return lambda _: SimpleNamespace(txts=words), candidate

                with patch.dict("sys.modules", probe_modules(providers)), \
                     patch.dict(HELPER.os.environ, {}, clear=True), \
                     patch.object(HELPER, "engine", side_effect=build) as create:
                    _, name = HELPER.verified_engine()
                self.assertEqual(name, fallback)
                self.assertEqual([c.args[0] for c in create.call_args_list], [preferred, fallback])

    def test_explicit_model_reports_its_startup_error(self):
        with patch.dict("sys.modules", probe_modules(["CPUExecutionProvider"])), \
             patch.dict(HELPER.os.environ, {"SNAPX_OCR_MODEL": "v5"}, clear=True), \
             patch.object(HELPER, "engine", side_effect=RuntimeError("missing model")) as create:
            with self.assertRaisesRegex(RuntimeError, "v5: missing model"):
                HELPER.verified_engine()
            create.assert_called_once_with("v5")

    def test_initialization_failure_is_a_single_bounded_not_ready_reply(self):
        status, replies, _ = self.call_main("", RuntimeError("x" * 900))
        self.assertEqual(status, 1)
        self.assertEqual(replies, [{"ready": False, "error": "x" * 500}])

    def test_empty_input_starts_once_and_exits_cleanly(self):
        status, replies, logs = self.call_main("", lambda: (lambda _: None, "fixture CPU"))
        self.assertEqual(status, 0)
        self.assertEqual(replies, [{"ready": True, "model": "fixture CPU", "languages": ["en", "zh"]}])
        self.assertIn("[ocr] fixture CPU ready", logs)

    def test_unicode_text_and_boxes_preserve_the_wire_contract(self):
        called = []
        def infer(path):
            called.append(path)
            return SimpleNamespace(txts=["مرحبا", "你好"], boxes=[[[8, 9], [2, 3], [8, 3], [2, 9]],
                                                                  [[10, 11], [20, 21], [10, 21], [20, 11]]])
        requests = [{"path": "/fixture/صورة.png", "boxes": True}, {"path": "literal;$(nothing).png"}]
        status, replies, _ = self.call_main("".join(json.dumps(r) + "\n" for r in requests), lambda: (infer, "fixture"))
        self.assertEqual(status, 0)
        self.assertEqual(called, [r["path"] for r in requests])
        self.assertEqual(replies[1], {"text": "مرحبا\n你好", "lines": [
            {"text": "مرحبا", "box": [2.0, 3.0, 8.0, 9.0]},
            {"text": "你好", "box": [10.0, 11.0, 20.0, 21.0]},
        ]})
        self.assertEqual(replies[2], {"text": "مرحبا\n你好"})

    def test_bad_requests_and_inference_errors_do_not_poison_following_requests(self):
        def infer(path):
            if path == "fail":
                raise RuntimeError("x" * 900)
            return SimpleNamespace(txts=None, boxes=None)
        lines = 'not json\n{}\n{"path":"fail"}\n{"path":"ok","boxes":true}\n'
        status, replies, _ = self.call_main(lines, lambda: (infer, "fixture"))
        self.assertEqual(status, 0)
        for reply in replies[1:4]:
            self.assertEqual(reply["text"], "")
            self.assertLessEqual(len(reply["error"]), 300)
        self.assertEqual(replies[4], {"text": "", "lines": []})

    def test_standalone_entry_point_exits_with_a_valid_handshake_and_reply(self):
        fake_rapid = SimpleNamespace(ModelType=SimpleNamespace(MOBILE="mobile"),
            OCRVersion=SimpleNamespace(PPOCRV5="v5", PPOCRV6="v6"),
            RapidOCR=lambda **_: lambda image: SimpleNamespace(
                txts=["entry point" if image == "fixture.png" else "Snapx 572"], boxes=None))
        output = io.StringIO()
        with patch.dict("sys.modules", probe_modules(["CPUExecutionProvider"]), rapidocr=fake_rapid), \
             patch.dict(HELPER.os.environ, {"SNAPX_OCR_MODEL": "v5"}, clear=True), \
             patch.object(HELPER.sys, "stdin", io.StringIO('{"path":"fixture.png"}\n')), \
             contextlib.redirect_stdout(output), contextlib.redirect_stderr(io.StringIO()), \
             self.assertRaises(SystemExit) as ended:
            runpy.run_path(str(SOURCE), run_name="__main__")
        self.assertEqual(ended.exception.code, 0)
        replies = [json.loads(line) for line in output.getvalue().splitlines()]
        self.assertTrue(replies[0]["ready"])
        self.assertEqual(replies[1], {"text": "entry point"})


if __name__ == "__main__":
    unittest.main()
