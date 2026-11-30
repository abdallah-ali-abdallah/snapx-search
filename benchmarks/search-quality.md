# Historical search-quality benchmarks

These results are transcribed from reports in the original Snapx repository. They were not rerun for this README update. The archived report excerpts below preserve the figures and their qualifications; query-level traces and private indexes are not included in this public evidence bundle.

## What the metrics mean

- **Hit@1:** the proportion of answerable queries with a relevant file as the first result.
- **Hit@5:** the proportion of answerable queries with at least one relevant file among the first five results.
- **No-answer false positives:** queries without a relevant answer that still return a result. A high Hit@k does not establish reliable abstention.

These are file-retrieval measurements. They do not measure face-recognition accuracy, and the text-search experiments do not isolate reverse-image search quality.

## Decision models and Smart Filters: controlled comparison

The report dated **17 November 2026** uses three frozen English/Arabic development suites: media, documents and hard scenarios. Together they contain 848 queries: **480 answerable**, 168 with no answer and 200 ambiguous. Hit@k uses only the 480 answerable queries and the first pass. These fixtures had already been used during development; they are not a fresh holdout or a representative sample of personal files.

All rows use Snapx’s own index and the same hybrid search with **EmbeddingGemma 2 Q8 vectors plus keyword search**. The vector runtime was local CPU with llama.cpp **b11461**, and the frozen Snapx build was `a7421c0`. The baseline has both D3 Lite and Smart Filters off. When enabled, D3 Lite Q8 ran through llama-swap with `systemone_typed`, a 0.7 threshold and a 250 ms deadline.

| D3 Lite | Smart Filters | Hit@1 | Hit@5 | Search p95 | No-answer false positives |
| --- | --- | ---: | ---: | ---: | ---: |
| Off (baseline) | Off (Balanced) | 39.79% | 87.71% | 46.12 ms | 95.83% |
| On | Off (Balanced) | 43.96% | **88.12%** | 90.07 ms | 95.83% |
| Off | On (First Hit) | 58.75% | 83.75% | 43.60 ms | 97.02% |
| On | On (First Hit) | **61.25%** | 83.96% | 84.49 ms | 96.43% |

With Smart Filters off, enabling D3 Lite returns a relevant file first for **20 more** queries (191 → 211 out of 480) and in the top five for **2 more** queries. With Smart Filters on, enabling D3 Lite adds **12** first-place hits and **1** top-five hit. Search p95 rises from 43.60 ms to 84.49 ms in that filtered comparison.

Enabling Smart Filters with D3 Lite off adds **91** first-place hits and lowers Hit@5 from 87.71% to 83.75%. Enabling both features gives the highest Hit@1 in this comparison. Its Hit@5 is 3.75 percentage points below the hybrid baseline.

[Archived original comparison excerpt, in Arabic](sources/decision-filter-comparison.txt).

## Later pipeline optimization on the same development suites

A subsequent study changed the date-filter handling to keep event dates out of file-modification filters when the wording permits a different modification date. It also skipped decision-model calls that could not affect retrieval. This is a comparison between two D3 + Smart Filter builds, rather than an on/off comparison of the model.

| Snapx's own index | Hit@1 | Hit@5 | Model calls | No-answer queries returning results |
| --- | ---: | ---: | ---: | ---: |
| Before the pipeline changes | 61.25% | 83.96% | 848 | 162 / 168 |
| After the pipeline changes | 62.29% | 88.33% | 492 | 162 / 168 |

Both arms used 480 answerable queries across 100 families. The paired 95% family-bootstrap intervals reported for the gains are **+0.21 to +2.05 points** at Hit@1 and **+2.79 to +5.94 points** at Hit@5. The study used CPU EmbeddingGemma 2, a warm D3 Lite Q8 server and a newer **b12207** decision runtime. The no-answer result count did not improve.

[Archived pipeline optimization report](sources/pipeline-optimization.txt).

## Separate macOS run: above 90% retrieval

The report dated **23 November 2026** describes the full synthetic **`en-ar-v1`** suite on an Apple M3 Ultra with 512 GiB of memory and macOS 26.7.3. It completed **480 queries**, indexed **576 assets**, and recorded zero search errors. The source gives the total query count. The answerable query count is unspecified. Embeddings ran locally on **Metal**; the search profile was **Balanced** and **decision assistance was disabled**:

```json
{"embedding_source":"local","decision":{"enabled":false},"search_profile":"balanced"}
```

| Hit@1 | Hit@5 | Search p50 | Search p95 | No-answer false positives |
| ---: | ---: | ---: | ---: | ---: |
| 90.18% | 93.38% | 10.65 ms | 11.57 ms | 100% |

This is a different fixture and configuration from the 848-query decision/filter comparison. It is **not** a paired improvement from roughly 40% to 90%, and it does not demonstrate a gain caused by decision models. Every no-answer sample still returned a result. The archived report includes its original reproduction commands and report location; those local artifacts are not part of this public bundle.

[Archived macOS benchmark report](sources/macos-benchmark.txt).

## Source provenance

All three source files were retrieved from the original `abdallah-ali-abdallah/Snapx` repository at snapshot commit **`f4c5c8d0e79bb7e9f375f664032247c9bd948202`**. This identifies the report archive, not a single engine build used for every experiment.

| Original path | Archived range | Original Git blob |
| --- | --- | --- |
| `docs/recall-vs-snapx-results-ar.md` | Lines 1–29 | `b8540e68ed2bda1b98c3939bdfb5fb05da7232c9` |
| `docs/search-quality-optimization.md` | Full report | `30b5ecfc4a6a2b8a25e913d12d720984181ecb77` |
| `docs/macos-benchmarks.md` | Full report | `8d90d7a9bc2d0a6f2d5e049396a0ced66b0e51af` |
