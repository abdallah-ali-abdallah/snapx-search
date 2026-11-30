# Snapx benchmarks

**Hit@1** and **Hit@5** measure how often a relevant file appears first or within the first five results on queries with an answer. This page links to the Linux runs on `2a05c16` and the earlier studies from the original Snapx repository.

## Five-language file search on Linux

The full `natural-v1` suite has 890 answerable queries across English, Arabic, Chinese, German, and French. On the same index, EmbeddingGemma 2 vectors alone scored **50.22% Hit@1 / 81.57% Hit@5**. Snapx hybrid search in Balanced, with D3 Lite and Smart Filters off, scored **65.17% / 78.31%**. First Hit with both features enabled scored **69.33% / 79.89%**. [Results by language, setup, and file coverage](search-quality.md#five-language-file-search-on-linux)

## What D3 Lite and Smart Filters change

This earlier study uses **EmbeddingGemma 2 Q8 vectors plus keyword search** on the same Snapx build and index. The first row has D3 Lite and Smart Filters off. The English/Arabic development suite contained 848 queries, and the scores below use its **480 answerable queries**.

| D3 Lite decision model | Smart Filters | Hit@1 | Hit@5 |
| --- | --- | ---: | ---: |
| Off (baseline) | Off | 39.79% | 87.71% |
| On | Off | 43.96% | **88.12%** |
| Off | On | 58.75% | 83.75% |
| On | On | **61.25%** | 83.96% |

- **Enable D3 Lite with filters off.** Hit@1 rises from 39.79% to 43.96%, and Hit@5 rises from 87.71% to 88.12%.
- **Enable Smart Filters with D3 Lite off.** Hit@1 rises to 58.75%, and Hit@5 drops to 83.75%. The benchmark uses Balanced with filters off and First Hit with filters on.
- **Enable D3 Lite with filters already on.** Hit@1 rises from 58.75% to 61.25%, and Hit@5 rises from 83.75% to 83.96%.

[Full comparison with model settings, latency and false positives](search-quality.md#decision-models-and-smart-filters-controlled-comparison)

## Later pipeline optimization

With D3 Lite and Smart Filters enabled in both builds, the later optimization raised Hit@1 from **61.25% to 62.29%** and Hit@5 from **83.96% to 88.33%** on the same development suites. D3 calls fell from 848 to 492. Both builds returned results for 162 of 168 queries without a relevant answer. [Pipeline optimization report](search-quality.md#later-pipeline-optimization-on-the-same-development-suites)

## Results on other suites

- **Linux English/Arabic multimodal search.** The 480-query synthetic `en-ar-v1` run on `2a05c16` reached **95.89% Hit@1 / 97.72% Hit@5** with D3 Lite and Smart Filters enabled. [Results by language](search-quality.md#english-and-arabic-multimodal-search-on-linux)
- **macOS Metal.** The 480-query synthetic `en-ar-v1` run reached **90.18% Hit@1** and **93.38% Hit@5** using local embeddings in Balanced with D3 Lite off. Every query without a relevant answer still returned a result. [macOS benchmark details](search-quality.md#separate-macos-run-above-90-retrieval)
- **Earlier five-language evaluation.** Changes to query planning and retrieval raised Hit@1 from **51.12% to 68.54%** and Hit@5 from **67.87% to 80.67%** across 890 answerable queries using hybrid First Hit. [Archived five-language results](natural-v1/README.md)

## Browse the archive

- [Search quality](search-quality.md): settings, model/filter ablations, pipeline changes and macOS results.
- [Five-language evaluation](natural-v1/README.md): engine, GTK and index-migration results, with the original four JSON summaries.
- [Research experiments](experiments/README.md): book metadata, content classification and expanded-pool metadata enrichment. These external prototypes are separate from production search results.
- [Run a benchmark](running.md): commands supported by this repository's current harness.
- [Source provenance](provenance.json): original paths, pinned Git blobs, SHA-256 checksums and transformations for each migrated artifact.

## What was cleaned up

The original `docs/benchmarks` tree contained 178 files totaling 91.8 MB. This archive keeps compact reports and aggregate data, including results that showed no improvement. Original JSON values are retained; projections are explicitly recorded in the provenance manifest. Historical Markdown excerpts are stored as `.txt` so their old local links and commands remain source text rather than misleading navigation.

| Original material | Published treatment |
| --- | --- |
| `natural-v1` | Report and all four result JSON files; report links updated |
| `book-metadata-2026-11-17` | Retrieval aggregates, protocol and original wave summary |
| `content-classification-2026-11-17` | All primary index/profile/policy aggregates, protocol and original report |
| `metadata-enrichment-2026-11-17` | All 32 cohort/arm/ASR aggregate results and limitations |
| `desktop-review-2026-11-23`, `search-review-2026-11-25` | Machine-specific probes and per-query diagnostics omitted; the current [desktop review harness](../scripts/bench/desktop_mcp_review.py) remains in `scripts/bench` |
| Duplicate HTML/CSV, raw model responses, per-query rankings, extracted content, run logs and temporary-state manifests | Omitted from this public summary archive |

The three main search-quality reports came from the original repository's `docs` directory. The source snapshot is `f4c5c8d0e79bb7e9f375f664032247c9bd948202`; it identifies the archive, not one engine build shared by every study. Raw traces, private indexes, corpora and older binaries are not bundled, so this archive supports inspection of reported results rather than a complete replay of every historical run.
