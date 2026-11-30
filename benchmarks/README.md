# Snapx benchmarks

Search-quality results from the original Snapx repository, organized by experiment. These are **historical measurements**, not a fresh evaluation of the current release. Each study keeps its own corpus, settings and limitations.

## Results at a glance

| Study | Answerable queries | Hit@1 | Hit@5 | What was compared |
| --- | ---: | ---: | ---: | --- |
| [Decision models + Smart Filters](search-quality.md#decision-models-and-smart-filters-controlled-comparison) | 480 | 39.79% → 61.25% | 87.71% → 83.96% | Balanced, model/filters off → D3 Lite + First Hit filters |
| [Pipeline optimization](search-quality.md#later-pipeline-optimization-on-the-same-development-suites) | 480 | 61.25% → 62.29% | 83.96% → 88.33% | Two D3 + Smart Filters builds on the same development suites |
| [Five-language file search](natural-v1/README.md) | 890 | 51.12% → 68.54% | 67.87% → 80.67% | Before/after natural-query planning and retrieval changes, hybrid First Hit |
| [macOS / Metal](search-quality.md#separate-macos-run-above-90-retrieval) | See source report¹ | 90.18% | 93.38% | Standalone `en-ar-v1` run, Balanced, decision assistance off |

¹ The macOS report records 480 total queries but does not give the answerable-query count. The displayed Hit@k values are preserved as reported.

Hit@1/Hit@5 measure whether an answerable query finds a relevant file first/within five results. Different suites are not interchangeable: the macOS result does **not** establish a 40% → 90% gain from decision models. These studies do not measure face-recognition accuracy or isolate pasted-image search quality. No-answer handling remains a limitation; the individual reports include false-positive counts or rates.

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
