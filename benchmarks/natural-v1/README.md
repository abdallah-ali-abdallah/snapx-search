# Five-language file-search evaluation

This archive contains earlier engine, GTK, and migration results from the original Snapx repository. The Linux runs on `2a05c16` include per-language results for EmbeddingGemma vectors alone and both hybrid settings. [Current five-language results](../search-quality.md#five-language-file-search-on-linux)

This evaluation compares the Linux engine installed before the change with the natural-search implementation. English, Arabic, Chinese, German and French each contribute 200 requests to the full suite. For each language there are 178 answerable requests, 12 requests with no eligible answer and 10 underspecified requests. Hit@1 and Hit@5 count answerable requests that contain at least one relevant file at those ranks. A wrong-extension hit counts each returned file that violates the requested format across the result set.

The 51 synthetic project families contain 726 genuine files. The crawler indexed 675. The remaining 51 are email fixtures with the `.eml` extension. Query judgments include these missing files so an extraction gap remains visible in the results. Queries are authored or generated. Population-level claims would require independent fluent review and searches collected from actual users.

## Engine and launcher comparisons

Both versions completed all 1,000 requests in each engine comparison. The table counts relevant files found within the first result or the first five results for the 890 answerable requests. Host p95 measures one local pass and includes the requested candidate diagnostics.

| Search mode | Hit@1 before → after | Hit@5 before → after | Wrong-extension rows before → after | Host p95 before → after |
|---|---:|---:|---:|---:|
| First Hit, hybrid | 455 → 610 | 604 → 718 | 1,046 → 41 | 48.65 → 39.64 ms |
| First Hit, keywords | 172 → 318 | 195 → 338 | 147 → 0 | 2.44 → 4.12 ms |
| Balanced, keywords | 164 → 306 | 190 → 329 | 161 → 0 | 4.02 → 3.50 ms |

On hybrid search the top-five gain was 12.81 percentage points, with a 95% family-bootstrap interval of +10.48 to +15.11 points. On First Hit keyword search the gain was 16.07 points, with an interval of +14.37 to +17.94 points. All three comparisons had zero folder-scope escapes and zero manual-filter violations on either build. On the 60 no-answer cases, confident false positives fell from 45 to 25 with hybrid search and from 31 to 25 with keywords. [Hybrid results and intervals](hybrid-results.json) · [First Hit lexical results and pilot](lexical-results.json)

| Query language | Answerable | Hybrid Hit@5 before → after | Keyword Hit@5 before → after |
|---|---:|---:|---:|
| English | 178 | 127 → 156 | 43 → 71 |
| Arabic | 178 | 112 → 133 | 37 → 55 |
| Chinese | 178 | 128 → 152 | 34 → 70 |
| German | 178 | 123 → 147 | 37 → 67 |
| French | 178 | 114 → 130 | 44 → 75 |

Seven hybrid requests account for all 41 remaining wrong-extension rows. Five use a bare filename such as `bakery order.pdf`, which the parser preserves for name or content matching. Two start with `عرض`, which can mean “show” or “presentation”. The fixture expects a format restriction in all seven. Explicitly requesting a PDF copy or presentation resolves the format. In the separate legacy English/Arabic continuity suite, keyword Hit@5 rose from 185 to 190 of 438. False positives increased from 9 to 10 of 42 no-answer requests.

The desktop test observed actual GTK rows for 15 same-topic lease requests, three per query language, against English-language target files. First-rendered Hit@5 rose from 9 to 15 and settled Hit@5 rose from 10 to 15. Wrong-format rows fell from 30 to zero at both stages. First-file p95 fell from 277 to 253 ms and settled-file p95 went from 299 to 297 ms. A separate run of an earlier candidate during concurrent indexing had two semantic fallbacks and reached 13 of 15 at settled Hit@5. [GTK measurements and build fingerprints](gtk-results.json)

## What changed

- The planner resolves explicit PDF, Word, PowerPoint, presentation, Excel, spreadsheet and suffix requests into extension sets. It recognizes composed size, folder and modification constraints and records the UTF-8 spans that supplied each one. Manual settings take precedence within their own field.
- The host applies the effective scope before candidate limits and before optional result recovery. A request with only filters uses the metadata browser. Ambiguous indexed folder names produce a clarification. The launcher displays removable query-derived filter chips.
- Chinese character sequences, Arabic clitics, French elisions and selected German compounds get additional lexical evidence from a sparse FTS index. Filename-shaped inputs can promote a matching basename among eligible keyword candidates. First Hit uses indexed passage evidence before marking a requested signed or final copy as strong.
- Existing schema-6 indexes remain searchable while the auxiliary index is populated from existing passages. On a copy containing 48,916 passages and five synthetic probes, migration took 7.49 seconds and added 20.38 MB after checkpoint. On that copy, the previously missed Chinese probe reached rank one, Arabic rank four, German rank one and French rank three. [Migration observations](schema-upgrade.json)

[Run the current benchmark](../running.md#five-language-file-search) · [Archive provenance](../provenance.json)
