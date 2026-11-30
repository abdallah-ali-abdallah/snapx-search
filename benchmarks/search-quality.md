# Search-quality benchmarks

## What the metrics mean

- **Hit@1** is the share of answerable queries with a relevant file as the first result.
- **Hit@5** is the share of answerable queries with at least one relevant file among the first five results.
- **No-answer false positives** count queries without a relevant answer that still return a result.

## Five-language file search on Linux

The November 30, 2026 runs used Snapx `2a05c16` on x86-64 Linux and the full synthetic `natural-v1` development suite. Each query language contributed 200 queries, including 178 answerable, 12 with no relevant answer, and 10 underspecified. The three configurations shared the same 1,011 segment vectors from 675 indexed files. The corpus also contains 51 `.eml` fixtures that Snapx skipped. Queries with those files as answers still counted. [Tested commit](https://github.com/abdallah-ali-abdallah/snapx-search/commit/2a05c164b61ad862cda0a8255ced4667b3d97c94) · [Suite details](natural-v1/README.md)

- **EmbeddingGemma 2 vectors only.** The offline reference embedded each original query with Snapx's `task: search result | query:` prompt. It ranked eligible files by the highest cosine similarity among their stored segment vectors. It retained authorized folders and explicit fixture filters and returned up to ten eligible files at any similarity.
- **EmbeddingGemma 2 + keywords.** Snapx hybrid search in Balanced mode with D3 Lite and Smart Filters off.
- **Hybrid + D3 Lite + Smart Filters.** Snapx hybrid search in First Hit mode with both features on. D3 Lite used the `systemone_typed` protocol with a 0.7 threshold and a 250 ms deadline.

All three used the same local EmbeddingGemma 2 server. Each cell shows Hit@1 / Hit@5.

| Query language | Answerable queries | EmbeddingGemma 2 vectors only | EmbeddingGemma 2 + keywords | Hybrid + D3 Lite + Smart Filters |
| --- | ---: | ---: | ---: | ---: |
| English | 178 | 53.93% / 82.58% | 75.84% / 85.96% | 79.78% / 88.20% |
| Arabic | 178 | 47.19% / 78.09% | 55.06% / 71.35% | 60.11% / 72.47% |
| Chinese | 178 | 54.49% / 82.02% | 71.91% / 82.58% | 75.84% / 84.27% |
| German | 178 | 47.75% / 82.58% | 66.85% / 81.46% | 70.79% / 82.02% |
| French | 178 | 47.75% / 82.58% | 56.18% / 70.22% | 60.11% / 72.47% |
| **Overall** | **890** | **50.22% / 81.57%** | **65.17% / 78.31%** | **69.33% / 79.89%** |

Overall counts at rank 1 / rank 5 were **447 / 726**, **580 / 697**, and **617 / 711**, respectively. Each configuration completed all 1,000 queries. The vectors-only reference returned files for **45 of 60** no-answer queries. Both hybrid runs returned files for **25 of 60**. Engine reply p95 was **13.37 ms** in Balanced and **39.17 ms** in First Hit.

The run used judgment revision `2026-11-25.2` and manifest SHA-256 `abff3fb9120e30845cf50485152a444922b65595039443620aac68db6f6b5fe7`. [Run the hybrid benchmark](running.md#five-language-file-search)

## English and Arabic multimodal search on Linux

The synthetic `en-ar-v1` suite uses a separate corpus of 576 assets and 480 queries. Snapx `2a05c16` ran hybrid search with the local EmbeddingGemma 2 and D3 Lite servers and Smart Filters on. All 480 queries completed, and Hit@k scored the 438 queries with an answer. Snapx returned files for 40 of 42 no-answer queries. [Run the English/Arabic benchmark](running.md#englisharabic-search)

| Query language | Answerable queries | Hit@1 | Hit@5 |
| --- | ---: | ---: | ---: |
| English | 219 | 96.35% (211/219) | 99.09% (217/219) |
| Arabic | 219 | 95.43% (209/219) | 96.35% (211/219) |
| **Overall** | **438** | **95.89% (420/438)** | **97.72% (428/438)** |

## Historical results from the original Snapx repository

The archived reports give the build, corpus, and settings used in each earlier study. The 848-query English/Arabic development benchmark combines three suites, and the five-language `natural-v1` suite covers a different set of file-search tasks.

### Decision models and Smart Filters: controlled comparison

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

### Later pipeline optimization on the same development suites

A subsequent study changed the date-filter handling to keep event dates out of file-modification filters when the wording permits a different modification date. It also skipped decision-model calls that could not affect retrieval. This is a comparison between two D3 + Smart Filter builds, rather than an on/off comparison of the model.

| Snapx's own index | Hit@1 | Hit@5 | Model calls | No-answer queries returning results |
| --- | ---: | ---: | ---: | ---: |
| Before the pipeline changes | 61.25% | 83.96% | 848 | 162 / 168 |
| After the pipeline changes | 62.29% | 88.33% | 492 | 162 / 168 |

Both arms used 480 answerable queries across 100 families. The paired 95% family-bootstrap intervals reported for the gains are **+0.21 to +2.05 points** at Hit@1 and **+2.79 to +5.94 points** at Hit@5. The study used CPU EmbeddingGemma 2, a warm D3 Lite Q8 server and a newer **b12207** decision runtime. The no-answer result count did not improve.

[Archived pipeline optimization report](sources/pipeline-optimization.txt).

### Separate macOS run: above 90% retrieval

The report dated **23 November 2026** describes the full synthetic **`en-ar-v1`** suite on an Apple M3 Ultra with 512 GiB of memory and macOS 26.7.3. It completed **480 queries**, indexed **576 assets**, and recorded zero search errors. The source gives the total query count. The answerable query count is unspecified. Embeddings ran locally on **Metal**; the search profile was **Balanced** and **decision assistance was disabled**:

```json
{"embedding_source":"local","decision":{"enabled":false},"search_profile":"balanced"}
```

| Hit@1 | Hit@5 | Search p50 | Search p95 | No-answer false positives |
| ---: | ---: | ---: | ---: | ---: |
| 90.18% | 93.38% | 10.65 ms | 11.57 ms | 100% |

This is a different fixture and configuration from the 848-query decision/filter comparison. It is **not** a paired improvement from roughly 40% to 90%, and it does not demonstrate a gain caused by decision models. Every no-answer sample still returned a result. The archived report includes its original reproduction commands and report location; those local artifacts are not part of this public bundle.

[Archived macOS benchmark report](sources/macos-benchmark.txt).

### Source provenance

All three source files were retrieved from the original `abdallah-ali-abdallah/Snapx` repository at snapshot commit **`f4c5c8d0e79bb7e9f375f664032247c9bd948202`**. This identifies the report archive, not a single engine build used for every experiment.

| Original path | Archived range | Original Git blob |
| --- | --- | --- |
| `docs/recall-vs-snapx-results-ar.md` | Lines 1–29 | `b8540e68ed2bda1b98c3939bdfb5fb05da7232c9` |
| `docs/search-quality-optimization.md` | Full report | `30b5ecfc4a6a2b8a25e913d12d720984181ecb77` |
| `docs/macos-benchmarks.md` | Full report | `8d90d7a9bc2d0a6f2d5e049396a0ced66b0e51af` |
