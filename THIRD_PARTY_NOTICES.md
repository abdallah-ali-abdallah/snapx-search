# Third-party notices

Snapx includes or downloads code and models from the projects listed below.

```
================================================================================
llama.cpp and ggml (https://github.com/ggml-org/llama.cpp), the embedding runtime,
linked into the snapx engine (with one small change, in scripts/llama.cpp-no-logits.patch)
================================================================================

MIT License

Copyright (c) 2023-2026 The ggml authors

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.

================================================================================
Bundled with llama.cpp
================================================================================

stb_image (https://github.com/nothings/stb) by Sean Barrett: public domain
(or MIT, at your choice).

subprocess.h (https://github.com/sheredom/subprocess.h) by Neil Henning:
public domain (The Unlicense, http://unlicense.org).

SHA-256 by Igor Pavlov: public domain.


================================================================================
The model
================================================================================

EmbeddingGemma 2 by Google, in ggml-org's GGUF conversion
(https://huggingface.co/ggml-org/embeddinggemma-2-GGUF), is released under the
Apache License 2.0 (https://www.apache.org/licenses/LICENSE-2.0). Snapx doesn't
include it: it's downloaded from Hugging Face the first time it runs.

================================================================================
On Linux, also
================================================================================

The engine's Rust crates (rusqlite with SQLite, serde, serde_json, regex, half, sha2, base64, uuid, libc,
anyhow, unicode-normalization, unicode-segmentation, unicode-general-category, cc): MIT or Apache License
2.0 (SQLite: public domain). `cargo tree` lists them with their versions.

PaddleOCR's PP-OCR models (https://github.com/PaddlePaddle/PaddleOCR), run through
RapidOCR (https://github.com/RapidAI/RapidOCR) on ONNX Runtime: Apache License 2.0,
MIT and MIT. Installed into a Python environment by scripts/setup-ocr.sh, not shipped.

ffmpeg, poppler, libvips, unzip, catdoc, libarchive's bsdtar, DjVuLibre,
Tesseract (including optional language data), and Calibre's ebook-convert have their
own licenses. Linux uses separately installed tools. The macOS app bundles FFmpeg,
Poppler, libarchive and DjVuLibre, plus GStreamer and its codec plugins. Its
Resources/preview-manifest.json and preview-packages.txt record the exact binary
packages, versions, hashes and source package URLs; Resources/preview-licenses/
contains their upstream license texts. Resources/preview-ffmpeg-build.txt records
FFmpeg's build configuration. The native image/PDF/document renderer uses Apple's
system ImageIO, PDFKit and Quick Look frameworks. GTK 4.24.1, libshumate 1.7.1 and
the protobuf-c 1.5.2 C runtime are built from checksum-verified upstream sources by
scripts/package/macos/preview-runtime.sh; their license texts are also included.
These components retain their individual licenses, including applicable LGPL/GPL
terms. OCR model data and Calibre are not bundled with the preview runtime.
```

Optional managed decision-model downloads:
D3 Lite (https://huggingface.co/ggml-org/vllm-d3-lite-GGUF) uses Apache License 2.0.
D1 Omni 600M (https://huggingface.co/LiquidAI/d1-omni-600M-GGUF) and
D1 Omni 2B (https://huggingface.co/ggml-org/d1-Omni-2B-GGUF) use Liquid AI's LFM1.0 license.
Snapx pins the publisher revision and file checksums for each model.

Bundled GeoNames city and administrative data is © GeoNames contributors, licensed under
[CC BY 4.0](https://creativecommons.org/licenses/by/4.0/). Optional regional maps use
© OpenStreetMap contributors' data under the [ODbL](https://www.openstreetmap.org/copyright).
Sources and checksums are in [assets/geography/NOTICE.txt](assets/geography/NOTICE.txt).

macOS bundles include the [VersaTiles converter](https://github.com/versatiles-org/versatiles-rs)
v5.13.0, © 2023 VersaTiles, under the [MIT license](assets/geography/VersaTiles.LICENSE).
The same pinned converter can be installed separately on macOS and Linux with
`scripts/setup-maps.sh`; archive checksums are in `scripts/versatiles-release.env`.

`osmpbfreader` is licensed under the [WTFPL](https://github.com/TeXitoi/osmpbfreader-rs).
`kamadak-exif` is distributed under the following license:

```
Copyright (c) 2016-2023 KAMADA Ken'ichi.
All rights reserved.

Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions
are met:
1. Redistributions of source code must retain the above copyright
   notice, this list of conditions and the following disclaimer.
2. Redistributions in binary form must reproduce the above copyright
   notice, this list of conditions and the following disclaimer in the
   documentation and/or other materials provided with the distribution.

THIS SOFTWARE IS PROVIDED BY THE AUTHOR AND CONTRIBUTORS ``AS IS'' AND
ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE
IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE
ARE DISCLAIMED.  IN NO EVENT SHALL THE AUTHOR OR CONTRIBUTORS BE LIABLE
FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL
DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS
OR SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION)
HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT
LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY
OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF
SUCH DAMAGE.
```

YuNet (MIT) and SFace (Apache 2.0) ONNX weights from OpenCV Zoo are bundled
in `app/data/faces`, alongside their upstream licenses. The local inference
worker uses OpenCV (Apache 2.0) and NumPy (BSD 3-Clause) through their Python
packages.
