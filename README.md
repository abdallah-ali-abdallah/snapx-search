# Snapx — find it in a snap

<p align="center">
  <img src="app/data/snapx-logo.png" width="96" alt="Snapx">
</p>

<p align="center">
  <a href="README.md">English</a> ·
  <a href="README.ar.md">العربية</a> ·
  <a href="README.zh-CN.md">简体中文</a> ·
  <a href="README.de.md">Deutsch</a> ·
  <a href="README.fr.md">Français</a>
</p>

**Turn your intent into a search pipeline.**

Snapx combines **decision-model-guided filtering** with **EmbeddingGemma 2 vector search** to find files, pages and media moments on Linux and macOS. With decision assistance enabled, **D3 Lite Q8_0** helps interpret your request and refine candidates. **Smart Filters** can apply supported constraints such as file type and modification date, while keyword and embedding matches rank the relevant content.

For example: `budget report PDF modified last week` → PDF files + modification-date filter + semantic search for the budget report. Enable **Apply semantic filters** to apply inferred constraints; Balanced mode keeps them as suggestions.

**Search with an image, too.** Paste a picture into the search box and choose **Similar images** for reverse image search with EmbeddingGemma 2. With face indexing enabled, choose **People** for face matching or **Both** for both kinds of results. Face recognition uses **YuNet + SFace** in a separate local index.

[Example Use Cases](#example-use-cases) · [Benchmarks](#benchmarks) · [Install](#install) · [Inside the search engine](#architecture) · [Launcher commands](#commands) · [Compare tools](#compare)

<a id="example-use-cases"></a>

## Example Use Cases

<a id="search"></a>

### Find the page, the moment, or the person

Search by filename, exact words, or a description. Pick a category or narrow by file type, date, and folder.

| Search | Try it | What you get |
| --- | --- | --- |
| **Documents & scans** | `reset the greenhouse timer` · `DEMO-014` | A matching passage in a document or OCR text from a scan. Open the matching PDF page. |
| **Photos & screenshots** | `a yellow bicycle beside a brick wall` or paste an image | Photos, PDF pages, or video frames with similar visuals. Search words visible in screenshots with OCR. |
| **Audio** | `piano followed by applause` | A matching stretch of audio. Preview and play near the timestamp. |
| **Video** | `a train pulling into a station` | A matching scene or audio segment. Play and seek from the preview. |
| **People** | Attach a face photo and select **People**, or search a name you assigned | Find the same face across indexed photos, PDF pages, and video frames. Enable **Settings → Face indexing** and name or merge face groups in **People**. |
| **Places & maps** | `location: Cairo` · `photos in Cairo` | Find indexed photos taken near a place using GPS metadata. Enter coordinates such as `30.0444, 31.2357` to open a map you can pan, zoom, or export as an image. |

**Take maps offline.** Open **Settings → Offline maps** to download country maps and place data. Browse the downloaded map without a connection. You can also download a smaller area from the map preview.

Use `code:` for selected source folders and `note:` for Obsidian and Joplin. The launcher opens installed apps and searches clipboard history. Agents can search the configured folders using `snapx mcp`. Manage access under **Settings → MCP & coding agents**.

<p align="center">
<a href="assets/brand/document-search.png"><img src="assets/brand/document-search.png" width="48%" alt="Snapx opening page two of a fictional greenhouse manual with the matching words highlighted."></a>
<a href="assets/brand/offline-map.png"><img src="assets/brand/offline-map.png" width="48%" alt="Snapx previews a public place on its built-in offline map."></a>
</p>

### From search to action

Type a command in **All** and pick a result with the keyboard.

| Check or do | Try it |
| --- | --- |
| Clock, countdown, calendar | `time: Europe/London` · `timer 5m tea` · `calendar 2026-11` |
| CPU, memory, disk, network | `cpu:` · `ram:` · `disk:` · `net:` |
| Find or terminate a process | `kill:` · `kill:cpu` · `kill: example-app` |
| Inspect containers, view logs, open a shell | `docker: web` · `podman: web` · `pd:` |
| Look up stocks, indices, and metals | `st: NASDAQ:AAPL 1W` · `stocks: gold` |
| Calculate, convert, or graph | `2^8 + 64` · `5 km to miles` · `100 USD to EGP` · `graph x^2 - 4 = 0` |

<p align="center">
<a href="assets/brand/world-clock.png"><img src="assets/brand/world-clock.png" width="48%" alt="Snapx answers a world-clock query for London."></a>
<a href="assets/brand/quick-search.png"><img src="assets/brand/quick-search.png" width="48%" alt="The real Snapx launcher evaluating a keyboard expression on Linux."></a>
</p>

[Browse all Quick Search commands](#commands) · [Desktop examples](#desktop-actions)

<a id="graphing"></a>

### Graph equations and 3D surfaces

Type `graph x^2 - 4 = 0` to plot the curve and find its numerical roots near −2 and 2. Drag to pan and scroll to zoom.

Type `z = x^2 + y^2` to plot a 3D surface. Drag to rotate it. Use **Copy graph** or **Save graph** to export either plot as a PNG.

<p align="center">
<a href="assets/brand/graph-2d.png"><img src="assets/brand/graph-2d.png" width="48%" alt="Snapx plots x squared minus four and marks the roots at minus two and two."></a>
<a href="assets/brand/graph-3d.png"><img src="assets/brand/graph-3d.png" width="48%" alt="Snapx shows a rotatable three-dimensional surface for z equals x squared plus y squared."></a>
</p>

### Currency conversion and market tracking

Type `100 USD to EGP` to convert US dollars to Egyptian pounds with the available exchange rate. Type `stocks: gold` for the spot gold chart or `st: NASDAQ:AAPL 1W` to open Apple’s weekly chart. Switch between **1D**, **1W**, and **1M** to compare price moves.

<p align="center">
<a href="assets/brand/currency-conversion.png"><img src="assets/brand/currency-conversion.png" width="48%" alt="Snapx converts 100 US dollars to Egyptian pounds with a sample rate."></a>
<a href="assets/brand/market-tracking.png"><img src="assets/brand/market-tracking.png" width="48%" alt="Snapx shows a Gold Spot chart with sample prices."></a>
</p>

*The exchange rate and market prices shown here are sample data.*

<a id="desktop-actions"></a>

### Find a setting, open an app, or run an action

Type `DNS` in **All** to find the Network pane in macOS System Settings. Use **Apps** to find and open an installed app. Type `restart` to find the restart action, which asks for confirmation.

<p align="center">
<a href="assets/brand/system-settings.png"><img src="assets/brand/system-settings.png" width="48%" alt="DNS search showing System Settings → Network → DNS"></a>
<a href="assets/brand/app-search.png"><img src="assets/brand/app-search.png" width="48%" alt="Apps tab showing fictional Alder apps"></a>
</p>

<p align="center">
<a href="assets/brand/system-actions.png"><img src="assets/brand/system-actions.png" width="48%" alt="Restart action showing that confirmation is required"></a>
</p>

Use `kill:` to find running apps and switch between RAM and CPU rankings. Use `ram:` to inspect memory by app.

<p align="center">
<a href="assets/brand/process-search.png"><img src="assets/brand/process-search.png" width="48%" alt="kill: listing fictional apps and a CPU sort option"></a>
<a href="assets/brand/memory-monitor.png"><img src="assets/brand/memory-monitor.png" width="48%" alt="ram: showing sample memory use for fictional apps"></a>
</p>

*These screenshots use fictional apps and sample process data.*

<a id="benchmarks"></a>

## Search benchmarks

**Hit@1** and **Hit@5** measure how often a relevant file ranks first or in the first five results on queries with an answer.

### Five-language file search on Linux

On Snapx `2a05c16`, all three configurations scored the same 890 answerable queries in the 1,000-query `natural-v1` suite. Each cell shows **Hit@1 / Hit@5**.

| Query language | EmbeddingGemma 2 vectors only | EmbeddingGemma 2 + keywords | Hybrid + D3 Lite + Smart Filters |
| --- | ---: | ---: | ---: |
| English | 53.93% / 82.58% | 75.84% / 85.96% | 79.78% / 88.20% |
| Arabic | 47.19% / 78.09% | 55.06% / 71.35% | 60.11% / 72.47% |
| Chinese | 54.49% / 82.02% | 71.91% / 82.58% | 75.84% / 84.27% |
| German | 47.75% / 82.58% | 66.85% / 81.46% | 70.79% / 82.02% |
| French | 47.75% / 82.58% | 56.18% / 70.22% | 60.11% / 72.47% |
| **Overall** | **50.22% / 81.57%** | **65.17% / 78.31%** | **69.33% / 79.89%** |

The vectors-only reference ranks files by cosine similarity. The middle column uses Snapx's Balanced hybrid search with D3 Lite and Smart Filters off. The last column enables both in First Hit. All three use the same 675 indexed fixtures, and the scores still include queries targeting the 51 skipped `.eml` files. [Five-language setup and counts](benchmarks/search-quality.md#five-language-file-search-on-linux)

### English and Arabic benchmarks

The earlier 848-query English/Arabic development suite combined media, documents, and hard scenarios. These four rows use **EmbeddingGemma 2 Q8 vectors plus keyword search** and score the same **480 answerable queries** on the same build and index.

| D3 Lite decision model | Smart Filters | Hit@1 | Hit@5 |
| --- | --- | ---: | ---: |
| Off (baseline) | Off | 39.79% | 87.71% |
| On | Off | 43.96% | **88.12%** |
| Off | On | 58.75% | 83.75% |
| On | On | **61.25%** | 83.96% |

**D3 Lite with filters off** raised Hit@1 from 39.79% to 43.96%. **Smart Filters with D3 Lite off** raised it to 58.75%, with a lower Hit@5. Turning on both gave the highest Hit@1 in this comparison at 61.25%.

**Later pipeline optimization.** With D3 Lite and Smart Filters enabled in both builds, Hit@1 rose from **61.25% to 62.29%** and Hit@5 from **83.96% to 88.33%**. Both builds returned results for 162 of 168 queries without a relevant answer.

The separate **480-query synthetic `en-ar-v1` suite** reached **95.89% Hit@1 / 97.72% Hit@5** on Linux with D3 Lite and Smart Filters. The macOS run reached **90.18% / 93.38%** with local Metal embeddings in Balanced mode and D3 Lite off. [Linux results by language](benchmarks/search-quality.md#english-and-arabic-multimodal-search-on-linux) · [macOS setup](benchmarks/search-quality.md#separate-macos-run-above-90-retrieval)

[Browse the benchmark archive](benchmarks/README.md) · [Settings and source reports](benchmarks/search-quality.md) · [Run a benchmark](benchmarks/running.md)

<a id="install"></a>

## Install from source

Get the source with **Code → Download ZIP**, extract it, and open a terminal in the folder containing the Makefile. You can also clone the HTTPS URL from the **Code** menu.

Use the commands from the root of your checkout. Install Rust through rustup so it can select the version pinned in [rust-toolchain.toml](rust-toolchain.toml).

### Linux

For Debian and Ubuntu, install the build tools and desktop dependencies below. Other distributions use their equivalent packages.

```sh
sudo apt install build-essential git cmake ninja-build pkg-config libgtk-4-dev libshumate-dev \
  ffmpeg poppler-utils unzip catdoc libvips-tools libarchive-tools
scripts/build-llama.sh
make install
```

### macOS 13+ on Apple Silicon

Install the Xcode Command Line Tools, CMake, Ninja, pkg-config and conda (Miniconda or Anaconda). Then run:

```sh
make macos-gtk
scripts/build-llama.sh
make install
```

On first launch, choose the folders and features you want in the setup wizard, then let Snapx index your files. Setup may download models and helpers. On Linux, open **Snapx** from the applications menu. On macOS the source installer places **Snapx.app** in `~/Applications`. Use `make uninstall` to remove the application while keeping your settings and index.

For OCR and face indexing, install [uv](https://docs.astral.sh/uv/getting-started/installation/) before enabling those features in the setup wizard. On Debian and Ubuntu, add `libgtk-4-media-gstreamer` and `gstreamer1.0-libav` for in-app media playback.

<a id="architecture"></a>

## Inside the search engine

```mermaid
flowchart TB
  subgraph indexing["Indexing selected folders"]
    F["Read changed files"] --> E["Text, OCR, pages and media segments"]
    E --> V["EmbeddingGemma 2 via llama.cpp"]
    E --> I[("SQLite full text and vectors")]
    V --> I
    E -.-> D["YuNet + SFace"]
    D --> G[("Local face groups")]
  end
  subgraph search["As you type"]
    Q["Launcher or CLI"] --> P["Command provider"]
    Q --> H["File query and filters"]
    API["MCP"] --> H
    H -.-> VQ["Query embedding or cache"]
    VQ --> R
    Q -.-> FQ["Face search"]
    FQ --> FH["Face matches"]
    H -.-> M["Decision model<br/>D3 Lite Q8_0"]
    H --> R["Rank and locate matches"]
    M --> SF["Smart Filters<br/>File type · Modified date"]
    SF -.->|"Apply or suggest"| R
    M -.->|"Refine candidates"| R
    R --> O["Result, preview or action"]
    P --> O
    FH --> O
  end
  I --> R
  G --> FH
```

**Index once, search many times.** Snapx queues new and changed files. Moving an unchanged file updates its path. SQLite FTS5 indexes names and text, including OCR output. EmbeddingGemma 2 gives passages, images, video frames and audio segments vectors that a text or image query can match. Snapx retains the page, code line or media time alongside the result.

**Follow the shortest applicable path.** A calculation goes straight to its provider. For a file query, the engine applies eligible file filters, combines keyword and vector matches, and reuses compatible query embeddings and search snapshots.

**D3 Lite Q8_0** interprets search intent and can refine the candidate results. It proposes **Smart Filters** from your wording. For example, “budget report PDF modified last week” supplies a file type and a date range. **Apply semantic filters** lets Snapx use those inferred constraints to focus the search. In Balanced mode, the inferred constraints stay as suggestions and other potential matches remain eligible.

**Find people locally.** With face indexing enabled, YuNet detects faces and SFace encodes aligned crops. Snapx groups similar faces in a separate local index. Name a group yourself or search with a face image to revisit matching photos, document pages or video frames.

## Privacy

With local models, indexing and search run on your device. Snapx requires no account and collects no telemetry. An embedding server on your private network receives the queries and file content it processes. If configured, a remote decision model can receive queries and excerpts from the index. Connected MCP clients can also send results to their own providers.

Stock quotes, exchange rates and web shortcuts use their respective online services when requested.

<a id="commands"></a>

## Quick Search reference

Start in **All** for launcher commands. For files, search by filename or content, paste an image, or browse a path such as `~/Documents/`. Category chips and the file-filter controls narrow results by type, extension, folder, size or dates. A phrase like `PDFs modified last week` describes file filters. Select a result to see its preview and actions. Enter opens, copies or runs the selected action.

| Type this | What it does |
| --- | --- |
| `code: retry` · `note: meeting` · `notes:` · `nt:` | Search indexed code or configured Obsidian and Joplin sources. The Notes and Code categories offer the same scopes. |
| `location: Cairo` · `photos-in:` · `photos in:` · `موقع:` · `الموقع:` · `صور-في:` · `صور في:` | Find a place or search photos with GPS metadata. Add a place after the prefix, or use the photo phrases with a space before the place. |
| `tm: Cairo` · `time: Europe/London` · `tm` · `time` | Look up a city, region or IANA time zone. Enter copies the displayed time. |
| `2 + 2` · `= 10 / 2` · `calc 10 / 2` · `5 km to miles` · `100 USD to EGP` · `base 255 to hex` · `graph x^2 - 4 = 0` · `z = x^2 + y^2` | Calculate, convert units or currencies, change integer base, and plot 2D graphs or 3D surfaces. The calculator takes a bare expression, a leading equals sign or `calc` followed by a space. Currency conversion needs available rates. |
| `cpu:` · `ram:` · `disk:` · `net:` | Show CPU, memory, disk activity or network usage. macOS exposes visible TCP/UDP connections and live rates. Linux per-process network rates need NetHogs and capture permissions. |
| `kill:` · `kill` · `kill:ram` · `kill:cpu` · `kill example-app` · `kill 1234` | Find a process by name or PID, or rank by RAM or CPU. `ram`, `--ram`, `-r` and `cpu`, `--cpu`, `-c` work after `kill` with a space or colon. Activating a termination row sends SIGTERM. |
| `docker: web` · `dk:` · `podman: web` · `pd:` | List running containers, optionally matching name, image or ID. Enable Docker or Podman separately in Settings → Containers, and make its CLI and running engine available to Snapx. The preview shows status, ports and available CPU/RAM samples. Row actions view logs, open a shell, stop or restart the container. |
| `stocks: AAPL` · `stock: US:AAPL` · `st: NASDAQ:AAPL 1W` · `stocks: gold` | Look up equities, indices and spot metals. Use a ticker, `VENUE:TICKER` for a specific exchange, or `COUNTRY:TICKER` to scope exchange lookup. The chart shows prices and percentage changes when market data is available. Select `1D` / `day` / `today`, `1W` / `week` / `weekly`, or `1M` / `month` / `monthly`. |
| `:smile` · `emoji heart` · `emoji recent` · `symbol` · `symbols` · `emoticon` · `emoticons` | Find or copy an emoji, symbol or emoticon. The leading `:` is followed by a keyword. |
| `cb` · `clipboard` · `cb recent` · `cb pause` · `cb resume` · `cb status` | Search, browse or control local clipboard history when enabled. The long and short forms take the same words. |
| `notes` · `notes meeting` · `note new Check the greenhouse` · `snip` · `snippet` · `snippets edit` · `links` · `links edit` · `buffer` | Search or create local Snapx notes, search snippets or quicklinks by adding words, edit them, or open the current file buffer. `Ctrl+B` adds or removes a selected file. |
| `timer 5m tea` · `timer status` · `timer cancel tea` · `calendar 2026-11` · `date in 2 days` · `events` · `event add 2026-11-30 Demo` · `reminders` | Start, inspect or cancel a session timer. Browse a calendar, calculate a date, list or add events, or review reminders. Add a reminder from an event. |
| `g` · `ddg` · `yt` · `gh` · `wiki` · `maps` · `define` | Follow a web shortcut with a space and search terms, such as `wiki greenhouse`. You can configure additional shortcuts. |
| `sh: echo hello` · `ag: Explain this example` · `agent: Explain this example` | Open a shell command in a terminal, or send a prompt to the default Omarchy agent when that integration is available. These queries are saved in local history. |
| `backup export /tmp/demo.zip` · `backup restore /tmp/demo.zip` | Export launcher data or review a backup before restoring. Supply an absolute path. |

Confirmation is required for backup restore, event or quicklink deletion, deleting or clearing clipboard history, and the system actions for logging out, restarting, shutting down or closing a window. Process termination and container Stop/Restart run when you activate their rows or buttons.

<a id="compare"></a>

## How it compares

**✅** documented, including optional features · **—** not confirmed in the linked docs. **Photos** means visual search. **Audio / video** includes searchable scenes, sound, or transcripts. **Faces** means face grouping and search.

### Search features

| Tool | Platforms | Names / paths | File text | Meaning | OCR | Photos | Audio / video | Faces | Offline maps | MCP |
| --- | --- | :---: | :---: | :---: | :---: | :---: | :---: | :---: | :---: | :---: |
| **Snapx** | Linux, macOS | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ |
| [DigUp](https://github.com/ARahim3/DigUp) | macOS, Linux, Windows | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | — | — | — |
| [Kensaku](https://github.com/yjid/kensaku) | Linux, macOS, Windows | ✅ | ✅ | ✅ | ✅ | — | — | — | — | ✅ |
| [Sift](https://github.com/itstheraj/sift-search) | Linux | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | — | — | — |
| [Magpie](https://github.com/newdee/magpie) | Linux, macOS, Windows | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | — | — | ✅ |
| [JustSearch](https://github.com/justsearch-app/justsearch) | Windows, Linux | — | ✅ | ✅ | ✅ | — | — | — | — | ✅ |
| [LocalSearch](https://github.com/neural-koala/LocalSearch) | Linux, macOS, Windows | ✅ | ✅ | ✅ | — | — | — | — | — | — |
| [Recoll](https://recoll.org/usermanual/usermanual.html) | Linux, macOS, Windows | ✅ | ✅ | — | ✅ | — | ✅ | — | — | — |
| [DocFetcher](https://docfetcher.sourceforge.io/) | Linux, macOS, Windows | ✅ | ✅ | — | — | — | — | — | — | — |
| [Catfish](https://docs.xfce.org/apps/catfish/start) | Linux | ✅ | ✅ | — | — | — | — | — | — | — |
| [FSearch](https://github.com/cboxdoerfer/fsearch) | Linux | ✅ | — | — | — | — | — | — | — | — |
| [Albert](https://albertlauncher.github.io/) | Linux, macOS | ✅ | — | — | — | — | — | — | — | — |
| [Ulauncher](https://ulauncher.io/) | Linux | ✅ | — | — | — | — | — | — | — | — |
| [KRunner](https://userbase.kde.org/Plasma/Krunner) | Linux | ✅ | ✅ | — | — | — | — | — | — | — |
| [Vicinae](https://docs.vicinae.com/) | Linux, macOS, Windows | ✅ | — | — | — | — | — | — | — | — |
| [Flow Launcher](https://www.flowlauncher.com/) | Windows | ✅ | ✅ | — | — | — | — | — | — | — |

### Launcher actions

| Tool | Open apps | Clipboard | Calculator | End processes | Containers |
| --- | :---: | :---: | :---: | :---: | :---: |
| **Snapx** | ✅ | ✅ | ✅ | ✅ | ✅ |
| [Magpie](https://github.com/newdee/magpie) | ✅ | ✅ | ✅ | ✅ | — |
| [Albert](https://albertlauncher.github.io/) | ✅ | ✅ | ✅ | — | — |
| [KRunner](https://userbase.kde.org/Plasma/Krunner) | ✅ | — | ✅ | ✅ | — |
| [Vicinae](https://docs.vicinae.com/) | ✅ | ✅ | ✅ | — | — |
| [Flow Launcher](https://www.flowlauncher.com/) | ✅ | — | ✅ | — | — |
| [Ulauncher](https://ulauncher.io/) | ✅ | — | — | — | — |

DigUp documents OCR on macOS. Recoll’s audio search uses optional speech-to-text. KRunner uses Baloo for file text. Flow Launcher depends on its configured search backend. The tables cover documented features and first-party integrations.

[MIT license](LICENSE) · [Third-party notices](THIRD_PARTY_NOTICES.md)

## Special thanks

Special thanks to the **Recall** maintainers and contributors. Their open-source project laid the foundation for Snapx and made this work possible. [Recall on GitHub](https://github.com/pdstn12/Recall)
