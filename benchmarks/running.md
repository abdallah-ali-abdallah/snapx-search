# Run a search benchmark

The current harness builds a private fixture corpus and index, then searches it using a copy of the selected desktop settings. Start with the [source installation instructions](../README.md#install). The [Makefile](../Makefile) builds the engine and configures the local llama.cpp library path.

Use a fresh output directory outside the checkout. With no `--settings` argument, the harness reads your current Snapx desktop settings, so record those settings when sharing results. Model selection, backend, filters, suite and search mode must match for a useful comparison.

## English/Arabic search

```sh
make benchmark BENCHMARK_ARGS="--suite en-ar-v1 --profile smoke --output /tmp/snapx-benchmark-smoke"
```

Use `--profile full` for the 480-query fixture. To select a configuration explicitly, add `--settings /path/to/benchmark-settings.json`. The historical macOS study used:

```json
{"embedding_source":"local","decision":{"enabled":false},"search_profile":"balanced"}
```

Local hybrid search requires the configured embedding model. On a supported macOS build, prefix the command with `SNAPX_DEVICE=metal` to select Metal. A new run measures the current build; it does not recreate an old result simply by selecting the same settings.

## Five-language file search

Run the 50-query smoke fixture for English, Arabic, Chinese, German and French:

```sh
make benchmark BENCHMARK_ARGS="--suite natural-v1 --profile smoke --mode lexical --index-fixed-vectors --output /tmp/snapx-natural-smoke"
```

`--profile pilot` selects 100 queries; `--profile full` selects 1,000. Fixed vectors are a fixture aid for **lexical mode only**. To measure hybrid search quality, use real embeddings and omit `--index-fixed-vectors`:

```sh
make benchmark BENCHMARK_ARGS="--suite natural-v1 --profile full --mode hybrid --output /tmp/snapx-natural-hybrid"
```

Fixture generation needs LibreOffice, Pillow with RAQM, Fontconfig with DejaVu Sans, Noto Sans Arabic and Noto Sans CJK SC, DjVuLibre, FFmpeg and eSpeak NG. Generated and authored queries are development fixtures, not an independently reviewed sample of user searches.

## Compare and report

The [current runner](../scripts/bench/current.py) accepts `--binary`, `--settings`, `--candidate-trace` and `--repetitions`. Inspect the supported options without starting a run:

```sh
python3 -m scripts.bench.current --help
python3 -m scripts.bench.runner --help
```

For a paired engine comparison, the lower-level runner supports a shared frozen `--manifest` and `--index-snapshot`. Both builds must use the same corpus, judgments and indexing conditions; the runner copies the index before using it. See the [runner implementation](../scripts/bench/runner.py) and the methods recorded in [the natural-search results](natural-v1/hybrid-results.json).

Report the build and model versions, runtime/backend, settings, corpus identity, answerable denominator, no-answer false positives, errors and latency scope alongside Hit@1 and Hit@5. Host reply timings do not measure when results become visible in the desktop UI; that requires the [GTK launcher harness](../scripts/bench/natural_launcher.py).

No full benchmarks were rerun as part of this documentation migration. Historical metadata/classification prototypes depended on older scripts and private artifacts and are retained as research results, not current reproduction commands.
