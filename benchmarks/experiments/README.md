# Historical research experiments

These experiments explored metadata outside the production search pipeline. Their corpora, candidate pools and judgments differ from the [main search comparison](../search-quality.md). The aggregate JSON files preserve the reported values; [provenance](../provenance.json) lists exactly which fields were retained. No experiments were rerun for this archive.

## Book metadata and decision models

This prototype used 65 books represented by bounded text samples, with 62 files receiving text vectors and three remaining name-only. It evaluated 42 bilingual queries, including 38 answerable and four no-answer cases. Judgments were provisional, based on titles and bibliographic evidence from one reviewer. Constraints were pre-parsed, so the experiment did not test query understanding.

| Arm | Hit@1 | Hit@5 | nDCG@10 |
| --- | ---: | ---: | ---: |
| Native default candidate gate (`B0S_default`) | 81.58% | 94.74% | 0.660 |
| Native fixed candidate pool (`B0S_pool`) | 81.58% | 97.37% | 0.846 |
| Same pool + bibliography + decision metadata (`B2_literal`) | 94.74% | 100.00% | 0.922 |

Changing the candidate pool already raised nDCG; the whole default-to-enriched gain cannot be assigned to metadata. All four no-answer cases still returned results. Adding Otter or GLiNER did not improve nDCG@10 at the report's three-decimal precision. This small, reused text corpus does not establish general search or classification accuracy.

[All aggregate arms and intervals](book-retrieval.json) · [Protocol](retrieval-protocol.json) · [Original report, Arabic](../sources/book-metadata.txt)

## D3 content classification

The classifier evaluated content type, one primary topic, purpose and language across 356 files and 888 reused queries. The primary comparison reused the original top-10 results for 848 queries, of which 480 were answerable. It reranked the existing candidates without retrieving additional files.

| Index policy | Existing D3 + filters Hit@1 / Hit@5 | With guarded classification | Queries with changed order |
| --- | ---: | ---: | ---: |
| Each product's own index | 61.25% / 83.96% | 61.25% / 83.96% | 0 / 848 |
| Shared Recall index | 58.96% / 83.12% | 58.96% / 83.12% | 0 / 848 |

Seven queries in each policy had a qualified category match, but none changed order. The stronger bonus and diagnostic filter also left these headline scores unchanged. This is a null retrieval result, not evidence that the categories were semantically accurate. Raw confidence thresholds were experimental and uncalibrated.

[All primary aggregates and paired comparisons](content-classification.json) · [Protocol](classification-d3-protocol.json) · [Original report, Arabic](../sources/content-classification.txt)

## Expanded-pool metadata enrichment

This separate prototype compared native search, D3 metadata, GLiNER entities and D3 + GLiNER, each with and without an extra ASR retrieval channel. It retained up to 1,000 native candidates, so its scores cannot be merged with the main top-10 comparison. The archive keeps **all 32 runs** across four cohorts.

The table shows the native and D3 arms with the extra ASR channel off; the JSON also includes the entity and ASR controls.

| Cohort | Answerable queries | Native Hit@1 / Hit@5 | D3 metadata Hit@1 / Hit@5 |
| --- | ---: | ---: | ---: |
| Synthetic media | 144 | 47.22% / 63.89% | 47.92% / 63.89% |
| Documents | 96 | 71.88% / 91.67% | 67.71% / 92.71% |
| Hard queries | 240 | 64.58% / 93.33% | 52.92% / 92.50% |
| Small real-media subset | 32 | 62.50% / 62.50% | 62.50% / 62.50% |

The real-media subset contained only 12 source files. Its historical identifier, `independent_real_media`, does not establish an independent holdout: it was reused during development and lacked independent human review. With ASR on, all four arms reached 68.75% Hit@1 / Hit@5 on that subset. Topic agreement was only 4/12, and agreement on present field values was 23/48. Runtime values sum reused component requests rather than measuring one production request.

[All cohort results and original limitations](metadata-enrichment.json)
